//! Core dot-path traversal for get/set operations.

use crate::document::{
    DocumentError, DocumentResult, Value,
    keyed::{Addressing, KeyedList},
    path::{PathStep, PatternSegment, join_path, parse_path, parse_path_pattern},
};

/// Resolve one non-numeric segment against `array`, returning the index of the
/// single element it names.
///
/// Shared by the read and write walks so both answer a given address the same
/// way — and so the refusals stay in one place: an array nothing claims is
/// [`DocumentError::UnregisteredArray`], no match is
/// [`DocumentError::SlugNotFound`], and several matches is
/// [`DocumentError::AmbiguousMatch`] rather than the first one.
/// `-` is not a name but the append position, which only `set` writes to,
/// and only as the last segment of its path. It is reserved on every array
/// and in every verb, so an element whose slug happens to be `-` is reached by
/// index instead: were it a name anywhere, `get a.-` would read an element
/// that `set a.-` then appends beside. Reporting it as an unnamed element
/// would send the caller looking for a naming rule.
pub(crate) fn append_position_refused(prefix: &[String], last: bool) -> DocumentError {
    let detail = if last {
        format!(
            "`-` names the append position after the last element of `{}`, which is only \
             valid as the last segment of a `set` path; address an existing element by index",
            join_path(prefix)
        )
    } else {
        format!(
            "`-` names the append position of `{}` and can only be the last segment of a \
             path; address an existing element by index",
            join_path(prefix)
        )
    };
    DocumentError::PathSyntax { detail }
}

/// `-` was written under a path that does not exist yet. Appending needs an
/// array to append to, and inventing one would mean guessing the container
/// type, so the caller creates it first.
fn append_target_missing(prefix: &[String]) -> DocumentError {
    let path = join_path(prefix);
    DocumentError::PathSyntax {
        detail: format!(
            "`-` appends to an existing array and `{path}` does not exist; create it first \
             (set `{path}` to `[]` with `--value-type json`), then append"
        ),
    }
}

fn resolve_named_element(
    array: &[Value],
    segment: &str,
    prefix: &[String],
    last: bool,
    addressing: Addressing<'_>,
) -> DocumentResult<usize> {
    if segment == "-" {
        return Err(append_position_refused(prefix, last));
    }
    // A caller's explicit declaration outranks a format-wide rule: it names one
    // array on purpose, so it is the more specific statement about this one.
    if let Some(registration) = addressing
        .keyed_lists
        .iter()
        .find(|list| keyed_prefix_matches(list, prefix))
    {
        let hits = array
            .iter()
            .enumerate()
            .filter(|(_, element)| {
                element.get(registration.slug_field).and_then(Value::as_str) == Some(segment)
            })
            .map(|(index, _)| index)
            .collect();
        return resolve_unique_hit(hits, segment, &join_path(prefix));
    }

    let Some(rule) = addressing.array_rule else {
        return Err(DocumentError::UnregisteredArray {
            path: join_path(prefix),
        });
    };

    let hits: Vec<usize> = array
        .iter()
        .enumerate()
        .filter(|(_, element)| rule.matches(element, segment))
        .map(|(index, _)| index)
        .collect();
    resolve_unique_hit(hits, segment, &join_path(prefix))
}

fn resolve_unique_hit(hits: Vec<usize>, segment: &str, prefix: &str) -> DocumentResult<usize> {
    match hits.as_slice() {
        [] => Err(DocumentError::SlugNotFound {
            prefix: prefix.to_string(),
            slug: segment.to_string(),
        }),
        [only] => Ok(*only),
        several => Err(DocumentError::AmbiguousMatch {
            prefix: prefix.to_string(),
            segment: segment.to_string(),
            indices: several.to_vec(),
        }),
    }
}

fn index_with_slug_check(
    array: &[Value],
    segment: &str,
    prefix: &[String],
    addressing: Addressing<'_>,
) -> DocumentResult<Option<usize>> {
    let Some(index) = array_index(segment)? else {
        return Ok(None);
    };
    let field = addressing
        .keyed_lists
        .iter()
        .find(|list| keyed_prefix_matches(list, prefix))
        .map(|list| list.slug_field)
        .or_else(|| {
            addressing
                .array_rule
                .filter(|rule| rule.match_kind == super::MatchKind::Exact)
                .map(|rule| rule.field)
        });
    if let Some(field) = field {
        let mut indices: Vec<_> = array
            .iter()
            .enumerate()
            .filter(|(_, element)| element.get(field).and_then(Value::as_str) == Some(segment))
            .map(|(index, _)| index)
            .collect();
        if indices.iter().any(|hit| *hit != index) {
            if index < array.len() && !indices.contains(&index) {
                indices.push(index);
                indices.sort_unstable();
            }
            return Err(DocumentError::AmbiguousMatch {
                prefix: join_path(prefix),
                segment: segment.to_string(),
                indices,
            });
        }
    }
    Ok(Some(index))
}

/// Parse an array index without letting decimal overflow fall through to named
/// lookup.
///
/// `str::parse::<usize>()` alone cannot distinguish "not a number" from "a
/// number too large for this platform". The former may be a slug; the latter
/// is still lexically an index and must fail as one rather than unexpectedly
/// matching document content.
pub(super) fn array_index(segment: &str) -> DocumentResult<Option<usize>> {
    if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    segment
        .parse::<usize>()
        .map(Some)
        .map_err(|_| DocumentError::PathSyntax {
            detail: "array index exceeds the platform index range".to_string(),
        })
}

/// A node a path resolved to, with the structural route that reached it.
#[derive(Debug, Clone, PartialEq)]
pub struct Located<'a> {
    /// Object keys and array levels from the root to `value`.
    pub steps: Vec<PathStep>,
    /// The node itself.
    pub value: &'a Value,
}

/// Resolve a document path and return its node and structural route.
pub fn locate<'a>(
    root: &'a Value,
    path: &str,
    addressing: Addressing<'_>,
) -> DocumentResult<Located<'a>> {
    let (steps, value) = locate_with_route(root, path, addressing)?;
    Ok(Located {
        steps,
        value: value?,
    })
}

/// Resolve a path, retaining structural steps even when the target is absent.
///
/// After a missing field or an unexpected scalar, the unresolved suffix is
/// judged conservatively as field names. A segment addressing a known array
/// is always an element, even when no matching element exists.
pub fn locate_with_route<'a>(
    root: &'a Value,
    path: &str,
    addressing: Addressing<'_>,
) -> DocumentResult<(Vec<PathStep>, DocumentResult<&'a Value>)> {
    let segments = parse_path(path)?;
    let mut steps = Vec::with_capacity(segments.len());
    let target = traverse_route(root, path, &segments, addressing, &mut steps);
    steps.extend(segments[steps.len()..].iter().cloned().map(PathStep::Field));
    Ok((steps, target))
}

fn traverse_route<'a>(
    root: &'a Value,
    path: &str,
    segments: &[String],
    addressing: Addressing<'_>,
    steps: &mut Vec<PathStep>,
) -> DocumentResult<&'a Value> {
    let mut current = root;
    // The caller's own segments so far: what a keyed-list registration and
    // every error message are written against.
    let mut accumulated_prefix: Vec<String> = Vec::new();

    for (seg_idx, current_seg) in segments.iter().enumerate() {
        match current {
            Value::Object(obj) => {
                steps.push(PathStep::Field(current_seg.clone()));
                let Some(next) = obj.get(current_seg.as_str()) else {
                    return Err(DocumentError::UnknownSegment {
                        path: path.to_string(),
                        segment: current_seg.clone(),
                    });
                };
                current = next;
            }
            Value::Array(arr) => {
                steps.push(PathStep::Element);
                let index =
                    match index_with_slug_check(arr, current_seg, &accumulated_prefix, addressing)?
                    {
                        Some(index) => {
                            if index >= arr.len() {
                                return Err(DocumentError::IndexOutOfBounds {
                                    path: join_path(&accumulated_prefix),
                                    index,
                                    len: arr.len(),
                                });
                            }
                            index
                        }
                        None => resolve_named_element(
                            arr,
                            current_seg,
                            &accumulated_prefix,
                            seg_idx + 1 == segments.len(),
                            addressing,
                        )?,
                    };
                current = &arr[index];
            }
            _ => {
                return Err(DocumentError::NotTraversable {
                    path: join_path(&accumulated_prefix),
                    got: current.kind_name().to_string(),
                });
            }
        }
        accumulated_prefix.push(current_seg.clone());
    }

    Ok(current)
}

/// Get a value at the given dot-path: [`locate`] without the route.
pub fn get_path_ref<'a>(
    root: &'a Value,
    path: &str,
    addressing: Addressing<'_>,
) -> DocumentResult<&'a Value> {
    Ok(locate(root, path, addressing)?.value)
}

/// Get a cloned value at the given dot-path.
pub fn get_path(root: &Value, path: &str, addressing: Addressing<'_>) -> DocumentResult<Value> {
    Ok(get_path_ref(root, path, addressing)?.clone())
}

/// Rewrite `path` into the equivalent index-only address for `root`.
///
/// Content addressing is something only the parsed value can answer, and the
/// source-preserving writers never see it: each backend re-walks the original
/// text by path, and nothing in `identities.me` tells a TOML editor which
/// element `me` is. So a write resolves the address once, here, where the whole
/// document is in hand, and hands the backends the canonical `identities.0`.
/// The alternative — teaching six backends to match on content — would give
/// each its own chance to disagree with the read walk about what an address
/// means.
///
/// Resolution stops at the first segment the document does not have and copies
/// the rest verbatim, because `set` creates missing object parents and a node
/// that does not exist yet cannot be addressed by its content anyway. Whatever
/// is wrong with the tail is then the writer's error to report, unchanged.
///
/// Two prefixes are tracked because they answer different questions: the
/// *semantic* one (the caller's own segments) is what a [`KeyedList`]
/// registration is matched against, so a registration keeps meaning what it
/// meant on the read path, while the *canonical* one (resolved indices) is what
/// gets returned.
pub fn resolve_path(
    root: &Value,
    path: &str,
    addressing: Addressing<'_>,
) -> DocumentResult<String> {
    if path.is_empty() {
        return Ok(String::new());
    }

    let segments = parse_path(path)?;
    let mut current = root;
    let mut semantic: Vec<String> = Vec::new();
    let mut canonical: Vec<String> = Vec::with_capacity(segments.len());

    for (idx, segment) in segments.iter().enumerate() {
        let copy_rest = |canonical: &mut Vec<String>| {
            canonical.extend(segments[idx..].iter().cloned());
        };
        match current {
            Value::Object(object) => match object.get(segment.as_str()) {
                Some(next) => {
                    canonical.push(segment.clone());
                    semantic.push(segment.clone());
                    current = next;
                }
                None => {
                    copy_rest(&mut canonical);
                    break;
                }
            },
            Value::Array(array) => {
                if segment == "-" && idx + 1 == segments.len() {
                    canonical.push(segment.clone());
                    break;
                }
                let index = match index_with_slug_check(array, segment, &semantic, addressing)? {
                    Some(index) => index,
                    None => resolve_named_element(
                        array,
                        segment,
                        &semantic,
                        idx + 1 == segments.len(),
                        addressing,
                    )?,
                };
                let Some(next) = array.get(index) else {
                    copy_rest(&mut canonical);
                    break;
                };
                canonical.push(index.to_string());
                semantic.push(segment.clone());
                current = next;
            }
            _ => {
                copy_rest(&mut canonical);
                break;
            }
        }
    }

    Ok(join_path(&canonical))
}

/// What [`expand_path_pattern`] does when the container a wildcard stands in
/// is not there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MissingContainer {
    /// Fail: an absent container (or any segment before it) is the lookup's
    /// own miss, and a `null` one is [`DocumentError::NullContainer`].
    #[default]
    Error,
    /// Expand to nothing. Covers exactly what [`DocumentError::is_address_miss`]
    /// covers, plus a `null` container; a scalar where a container is needed is
    /// still [`DocumentError::NotContainer`].
    Empty,
}

/// Resolve a path pattern against `root` into the concrete paths it names.
///
/// A bare `*` segment (see [`parse_path_pattern`]) stands for every child of
/// the container at that point: an object's keys in document order, or an
/// array's indices. The results are ordinary paths in the one grammar — a star
/// key in one comes back escaped as `\*` — so each reads back through
/// [`locate`] or [`get_path`]. A pattern without a wildcard is returned exactly
/// as written, one path.
///
/// Only the containers a wildcard expands are resolved here. Segments after
/// the last wildcard are copied, not checked, so a child that lacks the field
/// the pattern goes on to name still yields its path, and reading that path is
/// where the miss is reported — with any fallback the caller has for it.
pub fn expand_path_pattern(
    root: &Value,
    pattern: &str,
    addressing: Addressing<'_>,
    missing: MissingContainer,
) -> DocumentResult<Vec<String>> {
    let segments = parse_path_pattern(pattern)?;
    if !segments
        .iter()
        .any(|segment| matches!(segment, PatternSegment::Wildcard))
    {
        return Ok(vec![pattern.to_string()]);
    }
    let skip_missing = missing == MissingContainer::Empty;
    let mut frontier = vec![Vec::<String>::new()];
    for segment in &segments {
        let mut next = Vec::new();
        for mut prefix in frontier {
            if let PatternSegment::Key(key) = segment {
                prefix.push(key.clone());
                next.push(prefix);
                continue;
            }
            let here = join_path(&prefix);
            let target = if prefix.is_empty() {
                root
            } else {
                match get_path_ref(root, &here, addressing) {
                    Ok(target) => target,
                    Err(err) if skip_missing && err.is_address_miss() => continue,
                    Err(err) => return Err(err),
                }
            };
            let children: Vec<String> = match target {
                Value::Null if skip_missing => continue,
                Value::Null => return Err(DocumentError::NullContainer { path: here }),
                Value::Object(map) => map.keys().cloned().collect(),
                Value::Array(items) => (0..items.len()).map(|index| index.to_string()).collect(),
                scalar => {
                    return Err(DocumentError::NotContainer {
                        path: here,
                        got: scalar.kind_name().to_string(),
                    });
                }
            };
            for child in children {
                let mut extended = prefix.clone();
                extended.push(child);
                next.push(extended);
            }
        }
        frontier = next;
    }
    Ok(frontier
        .iter()
        .map(|segments| join_path(segments))
        .collect())
}

/// Set a value at the given dot-path. `value` is inserted as-is at the leaf —
/// no coercion happens here; callers that accept CLI strings (e.g. the
/// `afdata` binary) construct the typed `Value` first, via
/// [`crate::document::coerce::value_from_type`] (an explicit `--value-type`)
/// or a bare `Value::String` (zero coercion), before calling this.
pub fn set_path(
    root: &mut Value,
    path: &str,
    value: &Value,
    addressing: Addressing<'_>,
) -> DocumentResult<()> {
    if path.is_empty() {
        return Err(DocumentError::EmptyPath);
    }

    let segments = parse_path(path)?;
    set_path_recursive(root, &segments, 0, &mut Vec::new(), addressing, value)
}

fn set_path_recursive(
    current: &mut Value,
    segments: &[String],
    idx: usize,
    accumulated_prefix: &mut Vec<String>,
    addressing: Addressing<'_>,
    value: &Value,
) -> DocumentResult<()> {
    if idx >= segments.len() {
        return Err(DocumentError::EmptyPath);
    }

    let current_seg = segments[idx].as_str();
    let is_last = idx == segments.len() - 1;

    match current {
        Value::Object(obj) => {
            // Path parsing makes dotted keys explicit via `\\.`.
            let key_to_use = current_seg.to_string();

            let segments_to_consume = 1;

            if is_last {
                // At leaf: insert the typed value directly.
                obj.insert(key_to_use, value.clone());
                Ok(())
            } else {
                // Not at leaf: ensure key exists and recurse
                let next_idx = idx + segments_to_consume;
                if next_idx >= segments.len() {
                    return Err(DocumentError::EmptyPath);
                }

                accumulated_prefix.push(key_to_use.clone());

                // Use entry API to avoid double borrow
                use std::collections::btree_map::Entry;
                match obj.entry(key_to_use) {
                    Entry::Occupied(mut ent) => set_path_recursive(
                        ent.get_mut(),
                        segments,
                        next_idx,
                        accumulated_prefix,
                        addressing,
                        value,
                    ),
                    Entry::Vacant(ent) => {
                        // `-` appends to an array that exists. A container this call
                        // would invent is an object, and an object holding a literal
                        // `-` key is not what the caller asked for.
                        if segments[next_idx] == "-" {
                            return Err(append_target_missing(accumulated_prefix));
                        }
                        let mut new_obj = Value::Object(Default::default());
                        let result = set_path_recursive(
                            &mut new_obj,
                            segments,
                            next_idx,
                            accumulated_prefix,
                            addressing,
                            value,
                        );
                        if result.is_ok() {
                            ent.insert(new_obj);
                        }
                        result
                    }
                }
            }
        }
        Value::Array(arr) => {
            if current_seg == "-" && is_last {
                arr.push(value.clone());
                return Ok(());
            }
            if let Some(arr_idx) =
                index_with_slug_check(arr, current_seg, accumulated_prefix, addressing)?
            {
                if arr_idx >= arr.len() {
                    return Err(DocumentError::IndexOutOfBounds {
                        path: join_path(accumulated_prefix),
                        index: arr_idx,
                        len: arr.len(),
                    });
                }
                if is_last {
                    arr[arr_idx] = value.clone();
                    Ok(())
                } else {
                    accumulated_prefix.push(current_seg.to_string());
                    set_path_recursive(
                        &mut arr[arr_idx],
                        segments,
                        idx + 1,
                        accumulated_prefix,
                        addressing,
                        value,
                    )
                }
            } else {
                let elem_idx = resolve_named_element(
                    arr,
                    current_seg,
                    accumulated_prefix,
                    is_last,
                    addressing,
                )?;
                if is_last {
                    Err(DocumentError::UnsupportedOperation {
                        format: "keyed list".to_string(),
                        operation: "set".to_string(),
                        detail:
                            "a keyed-list slug resolves to an element; set a child field instead"
                                .to_string(),
                    })
                } else {
                    accumulated_prefix.push(current_seg.to_string());
                    set_path_recursive(
                        &mut arr[elem_idx],
                        segments,
                        idx + 1,
                        accumulated_prefix,
                        addressing,
                        value,
                    )
                }
            }
        }
        _ => Err(DocumentError::NotTraversable {
            path: join_path(accumulated_prefix),
            got: current.kind_name().to_string(),
        }),
    }
}

pub(crate) fn keyed_prefix_matches(
    registration: &KeyedList<'_>,
    semantic_prefix: &[String],
) -> bool {
    if registration.prefix.is_empty() {
        return semantic_prefix.is_empty();
    }
    crate::document::parse_path(registration.prefix)
        .ok()
        .is_some_and(|segments| segments == semantic_prefix)
}

/// Remove the key at the given dot-path from its parent object.
///
/// This is the free-fn "remove a key" verb (paired with keyed-element removal
/// via [`crate::document::remove_keyed`]).
pub fn unset_path(root: &mut Value, path: &str) -> DocumentResult<()> {
    if path.is_empty() {
        return Err(DocumentError::EmptyPath);
    }
    let segments = parse_path(path)?;
    unset_path_recursive(root, &segments, 0, &mut Vec::new())
}

fn unset_path_recursive(
    current: &mut Value,
    segments: &[String],
    idx: usize,
    accumulated_prefix: &mut Vec<String>,
) -> DocumentResult<()> {
    if idx >= segments.len() {
        return Err(DocumentError::EmptyPath);
    }
    let current_seg = segments[idx].as_str();
    let is_last = idx == segments.len() - 1;

    match current {
        Value::Object(obj) => {
            let key_to_use = current_seg.to_string();
            let segments_to_consume = 1;

            if is_last {
                if obj.remove(&key_to_use).is_none() {
                    return Err(DocumentError::PathNotFound { path: key_to_use });
                }
                Ok(())
            } else {
                let next_idx = idx + segments_to_consume;
                accumulated_prefix.push(key_to_use.clone());
                if let Some(next) = obj.get_mut(&key_to_use) {
                    unset_path_recursive(next, segments, next_idx, accumulated_prefix)
                } else {
                    Err(DocumentError::PathNotFound {
                        path: join_path(accumulated_prefix),
                    })
                }
            }
        }
        Value::Array(arr) => {
            if let Some(arr_idx) = array_index(current_seg)? {
                if arr_idx >= arr.len() {
                    return Err(DocumentError::IndexOutOfBounds {
                        path: join_path(accumulated_prefix),
                        index: arr_idx,
                        len: arr.len(),
                    });
                }
                if is_last {
                    arr.remove(arr_idx);
                    Ok(())
                } else {
                    accumulated_prefix.push(current_seg.to_string());
                    unset_path_recursive(&mut arr[arr_idx], segments, idx + 1, accumulated_prefix)
                }
            } else if current_seg == "-" {
                Err(append_position_refused(accumulated_prefix, is_last))
            } else {
                Err(DocumentError::UnregisteredArray {
                    path: join_path(accumulated_prefix),
                })
            }
        }
        _ => Err(DocumentError::NotTraversable {
            path: join_path(accumulated_prefix),
            got: current.kind_name().to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::panic,
        clippy::expect_used,
        clippy::bool_assert_comparison
    )]
    use super::*;

    fn make_test_object() -> Value {
        let mut root = Value::Object(Default::default());
        let mut imap = Value::Object(Default::default());
        imap.as_object_mut().unwrap().insert(
            "host".to_string(),
            Value::String("mail.example.com".to_string()),
        );
        imap.as_object_mut()
            .unwrap()
            .insert("port".to_string(), Value::Integer(993));

        root.as_object_mut()
            .unwrap()
            .insert("imap".to_string(), imap);

        root
    }

    #[test]
    fn test_get_path_simple() {
        let root = make_test_object();
        let result = get_path(&root, "imap.host", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(result.as_str().unwrap(), "mail.example.com");
    }

    #[test]
    fn test_get_path_integer() {
        let root = make_test_object();
        let result = get_path(&root, "imap.port", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(result.as_integer().unwrap(), 993);
    }

    #[test]
    fn test_set_path_new_key() {
        let mut root = make_test_object();
        set_path(
            &mut root,
            "imap.tls",
            &Value::Bool(true),
            Addressing::INDEX_ONLY,
        )
        .unwrap();

        let result = get_path(&root, "imap.tls", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(result.as_bool().unwrap(), true);
    }

    #[test]
    fn test_set_path_overwrite() {
        let mut root = make_test_object();
        set_path(
            &mut root,
            "imap.port",
            &Value::Integer(587),
            Addressing::INDEX_ONLY,
        )
        .unwrap();

        let result = get_path(&root, "imap.port", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(result.as_integer().unwrap(), 587);
    }

    #[test]
    fn test_set_path_array_value() {
        let mut root = Value::Object(Default::default());
        let value = Value::Array(vec![
            Value::String("dev".to_string()),
            Value::String("staging".to_string()),
        ]);
        set_path(&mut root, "tags", &value, Addressing::INDEX_ONLY).unwrap();

        let result = get_path(&root, "tags", Addressing::INDEX_ONLY).unwrap();
        let arr = result.as_array().unwrap();
        assert_eq!(arr.len(), 2);
    }

    fn make_steps_object() -> Value {
        // { "steps": [{"name": "a", "port": 1}, {"name": "b", "port": 2}] }
        let mut root = Value::Object(Default::default());
        let mut s0 = Value::Object(Default::default());
        s0.as_object_mut()
            .unwrap()
            .insert("name".to_string(), Value::String("a".to_string()));
        s0.as_object_mut()
            .unwrap()
            .insert("port".to_string(), Value::Integer(1));
        let mut s1 = Value::Object(Default::default());
        s1.as_object_mut()
            .unwrap()
            .insert("name".to_string(), Value::String("b".to_string()));
        s1.as_object_mut()
            .unwrap()
            .insert("port".to_string(), Value::Integer(2));
        root.as_object_mut()
            .unwrap()
            .insert("steps".to_string(), Value::Array(vec![s0, s1]));
        root
    }

    #[test]
    fn test_get_path_numeric_index() {
        let root = make_steps_object();
        let name = get_path(&root, "steps.0.name", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(name.as_str().unwrap(), "a");
        let port = get_path(&root, "steps.1.port", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(port.as_integer().unwrap(), 2);
    }

    #[test]
    fn test_set_path_numeric_index() {
        let mut root = make_steps_object();
        set_path(
            &mut root,
            "steps.0.port",
            &Value::Integer(99),
            Addressing::INDEX_ONLY,
        )
        .unwrap();
        let result = get_path(&root, "steps.0.port", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(result.as_integer().unwrap(), 99);
        // other element unchanged
        let other = get_path(&root, "steps.1.port", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(other.as_integer().unwrap(), 2);
    }

    #[test]
    fn test_get_path_index_out_of_bounds() {
        let root = make_steps_object();
        let err = get_path(&root, "steps.5.name", Addressing::INDEX_ONLY).unwrap_err();
        assert!(matches!(
            err,
            DocumentError::IndexOutOfBounds {
                index: 5,
                len: 2,
                ..
            }
        ));
    }

    #[test]
    fn test_remove_path_numeric_index() {
        let mut root = make_steps_object();
        unset_path(&mut root, "steps.0").unwrap();
        let arr = get_path(&root, "steps", Addressing::INDEX_ONLY).unwrap();
        let arr = arr.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0].get("name").unwrap().as_str().unwrap(), "b");
    }

    #[test]
    fn named_root_array_keeps_a_semantic_prefix_for_nested_keyed_lists() {
        let mut child = Value::Object(Default::default());
        child
            .as_object_mut()
            .unwrap()
            .insert("id".to_string(), Value::String("beta".to_string()));
        child
            .as_object_mut()
            .unwrap()
            .insert("value".to_string(), Value::Integer(1));

        let mut parent = Value::Object(Default::default());
        parent
            .as_object_mut()
            .unwrap()
            .insert("id".to_string(), Value::String("alpha".to_string()));
        parent
            .as_object_mut()
            .unwrap()
            .insert("children".to_string(), Value::Array(vec![child]));

        let mut root = Value::Array(vec![parent]);
        let keyed = [
            KeyedList {
                prefix: "",
                slug_field: "id",
            },
            KeyedList {
                prefix: "alpha.children",
                slug_field: "id",
            },
        ];
        let addressing = Addressing::keyed(&keyed);

        assert_eq!(
            get_path(&root, "alpha.children.beta.value", addressing).unwrap(),
            Value::Integer(1)
        );
        set_path(
            &mut root,
            "alpha.children.beta.value",
            &Value::Integer(2),
            addressing,
        )
        .unwrap();
        assert_eq!(
            get_path(&root, "alpha.children.beta.value", addressing).unwrap(),
            Value::Integer(2)
        );
    }

    #[test]
    fn locate_reports_the_route_with_elements_as_positions() {
        let root = make_steps_object();
        let keyed = [KeyedList {
            prefix: "steps",
            slug_field: "name",
        }];
        let by_name = locate(&root, "steps.b.port", Addressing::keyed(&keyed)).unwrap();
        let by_index = locate(&root, "steps.1.port", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(by_name, by_index);
        assert_eq!(
            by_name.steps,
            vec![
                PathStep::Field("steps".to_string()),
                PathStep::Element,
                PathStep::Field("port".to_string()),
            ]
        );
        assert_eq!(by_name.value, &Value::Integer(2));
    }

    #[test]
    fn expand_path_pattern_names_each_child_and_leaves_the_tail_to_the_read() {
        let root = make_steps_object();
        assert_eq!(
            expand_path_pattern(
                &root,
                "steps.*.name",
                Addressing::INDEX_ONLY,
                MissingContainer::Error
            )
            .unwrap(),
            vec!["steps.0.name".to_string(), "steps.1.name".to_string()]
        );
        // The tail after the last wildcard is copied, not checked.
        assert_eq!(
            expand_path_pattern(
                &root,
                "steps.*.absent",
                Addressing::INDEX_ONLY,
                MissingContainer::Error
            )
            .unwrap()
            .len(),
            2
        );
        // No wildcard: the pattern itself, as written.
        assert_eq!(
            expand_path_pattern(
                &root,
                "nope.x",
                Addressing::INDEX_ONLY,
                MissingContainer::Error
            )
            .unwrap(),
            vec!["nope.x".to_string()]
        );
        // An absent container is the lookup's miss, or nothing when allowed.
        let miss = expand_path_pattern(
            &root,
            "nope.*",
            Addressing::INDEX_ONLY,
            MissingContainer::Error,
        )
        .unwrap_err();
        assert!(miss.is_address_miss());
        assert!(
            expand_path_pattern(
                &root,
                "nope.*",
                Addressing::INDEX_ONLY,
                MissingContainer::Empty
            )
            .unwrap()
            .is_empty()
        );
        // A scalar is never a container, whatever the policy.
        let scalar = expand_path_pattern(
            &root,
            "steps.0.port.*",
            Addressing::INDEX_ONLY,
            MissingContainer::Empty,
        )
        .unwrap_err();
        assert_eq!(scalar.code(), "document_not_container");
        // A null one is empty only when allowed.
        let mut with_null = root.clone();
        with_null
            .as_object_mut()
            .unwrap()
            .insert("unset".to_string(), Value::Null);
        assert_eq!(
            expand_path_pattern(
                &with_null,
                "unset.*",
                Addressing::INDEX_ONLY,
                MissingContainer::Error
            )
            .unwrap_err()
            .code(),
            "document_null_value"
        );
        assert!(
            expand_path_pattern(
                &with_null,
                "unset.*",
                Addressing::INDEX_ONLY,
                MissingContainer::Empty
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn oversized_decimal_array_segment_never_falls_through_to_a_slug() {
        let oversized = format!("{}0", usize::MAX);
        let mut item = Value::Object(Default::default());
        item.as_object_mut()
            .unwrap()
            .insert("id".to_string(), Value::String(oversized.clone()));
        let root = Value::Array(vec![item]);
        let keyed = [KeyedList {
            prefix: "",
            slug_field: "id",
        }];

        let error = get_path(&root, &oversized, Addressing::keyed(&keyed)).unwrap_err();
        assert!(matches!(error, DocumentError::PathSyntax { .. }));
    }

    #[test]
    fn dotted_key_and_nested_path_keep_distinct_keyed_registrations() {
        let item = |field: &str, slug: &str| {
            let mut value = Value::Object(Default::default());
            value
                .as_object_mut()
                .unwrap()
                .insert(field.to_string(), Value::String(slug.to_string()));
            value
        };

        let mut nested = Value::Object(Default::default());
        nested.as_object_mut().unwrap().insert(
            "b".to_string(),
            Value::Array(vec![item("nested_id", "nested")]),
        );

        let mut root = Value::Object(Default::default());
        root.as_object_mut().unwrap().insert(
            "a.b".to_string(),
            Value::Array(vec![item("dotted_id", "dotted")]),
        );
        root.as_object_mut()
            .unwrap()
            .insert("a".to_string(), nested);

        let keyed = [
            KeyedList {
                prefix: r"a\.b",
                slug_field: "dotted_id",
            },
            KeyedList {
                prefix: "a.b",
                slug_field: "nested_id",
            },
        ];
        let addressing = Addressing::keyed(&keyed);

        assert_eq!(
            get_path(&root, r"a\.b.dotted.dotted_id", addressing).unwrap(),
            Value::String("dotted".to_string())
        );
        assert_eq!(
            get_path(&root, "a.b.nested.nested_id", addressing).unwrap(),
            Value::String("nested".to_string())
        );
    }
}
