//! Locating, enumerating and editing values by path.

use crate::document::{
    DocumentError, DocumentResult, Value,
    identity::{Addressing, array_location, identifiers},
    path::{PathStep, join_path, parse_path},
};

/// Parse a canonical array index: `0`, or digits without a leading zero.
///
/// Anything else that is all digits is a malformed address rather than a name,
/// and an index too large for the platform is still an index.
pub(super) fn array_index(segment: &str) -> DocumentResult<Option<usize>> {
    if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    if segment.len() > 1 && segment.starts_with('0') {
        return Err(DocumentError::PathSyntax {
            detail: "an array index has no leading zero".to_string(),
        });
    }
    segment
        .parse::<usize>()
        .map(Some)
        .map_err(|_| DocumentError::PathSyntax {
            detail: "array index exceeds the platform index range".to_string(),
        })
}

/// The element of `array` that `segment` names. `prefix` is the caller's own
/// spelling of the path to the array, which is what a declaration and every
/// error are written against.
fn element_index(
    array: &[Value],
    segment: &str,
    prefix: &[String],
    addressing: Addressing<'_>,
) -> DocumentResult<usize> {
    if let Some(identity) = addressing.identity_at(prefix) {
        let at = array_location(prefix);
        return identifiers(array, identity.field, &at)?
            .iter()
            .position(|identifier| *identifier == segment)
            .ok_or_else(|| DocumentError::IdentityNotFound {
                at,
                identifier: segment.to_string(),
            });
    }
    if let Some(index) = array_index(segment)? {
        return if index < array.len() {
            Ok(index)
        } else {
            Err(DocumentError::IndexOutOfBounds {
                path: array_location(prefix),
                index,
                len: array.len(),
            })
        };
    }
    // `-` is JSON Pointer's "after the last element", which addresses nothing.
    let heading = addressing.heading_field.filter(|_| segment != "-");
    let Some(field) = heading else {
        return Err(DocumentError::UnregisteredArray {
            path: array_location(prefix),
        });
    };
    let needle = segment.to_lowercase();
    let hits: Vec<usize> = array
        .iter()
        .enumerate()
        .filter(|(_, element)| {
            // `contains("")` is true of every element, so an empty segment
            // would resolve to whatever happens to be there.
            !needle.is_empty()
                && element
                    .get(field)
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.to_lowercase().contains(&needle))
        })
        .map(|(index, _)| index)
        .collect();
    match hits.as_slice() {
        [] => Err(DocumentError::IdentityNotFound {
            at: array_location(prefix),
            identifier: segment.to_string(),
        }),
        [only] => Ok(*only),
        _ => Err(DocumentError::AmbiguousMatch {
            prefix: array_location(prefix),
            segment: segment.to_string(),
            indices: hits,
        }),
    }
}

fn not_traversable(prefix: &[String], value: &Value) -> DocumentError {
    DocumentError::NotTraversable {
        path: join_path(prefix),
        got: value.kind_name().to_string(),
    }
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
    let target = walk(root, &segments, addressing, &mut steps);
    steps.extend(segments[steps.len()..].iter().cloned().map(PathStep::Field));
    Ok((steps, target))
}

fn walk<'a>(
    root: &'a Value,
    segments: &[String],
    addressing: Addressing<'_>,
    steps: &mut Vec<PathStep>,
) -> DocumentResult<&'a Value> {
    let mut current = root;
    for (position, segment) in segments.iter().enumerate() {
        let prefix = &segments[..position];
        match current {
            Value::Object(object) => {
                steps.push(PathStep::Field(segment.clone()));
                current =
                    object
                        .get(segment.as_str())
                        .ok_or_else(|| DocumentError::UnknownSegment {
                            path: join_path(segments),
                            segment: segment.clone(),
                        })?;
            }
            Value::Array(array) => {
                steps.push(PathStep::Element);
                current = &array[element_index(array, segment, prefix, addressing)?];
            }
            other => return Err(not_traversable(prefix, other)),
        }
    }
    Ok(current)
}

/// Get a value at `path`: [`locate`] without the route.
pub fn get_path_ref<'a>(
    root: &'a Value,
    path: &str,
    addressing: Addressing<'_>,
) -> DocumentResult<&'a Value> {
    Ok(locate(root, path, addressing)?.value)
}

/// Get a cloned value at `path`.
pub fn get_path(root: &Value, path: &str, addressing: Addressing<'_>) -> DocumentResult<Value> {
    Ok(get_path_ref(root, path, addressing)?.clone())
}

/// The segments naming the immediate children of the container at `path`:
/// object keys in document order, the identifiers of a declared array, or the
/// indices of any other. Joined onto `path`, each reads back the child.
pub fn children(
    root: &Value,
    path: &str,
    addressing: Addressing<'_>,
) -> DocumentResult<Vec<String>> {
    let segments = parse_path(path)?;
    match get_path_ref(root, path, addressing)? {
        Value::Object(object) => Ok(object.keys().cloned().collect()),
        Value::Array(array) => Ok(match addressing.identity_at(&segments) {
            Some(identity) => identifiers(array, identity.field, path)?
                .into_iter()
                .map(str::to_string)
                .collect(),
            None => (0..array.len()).map(|index| index.to_string()).collect(),
        }),
        Value::Null => Err(DocumentError::NullContainer {
            path: path.to_string(),
        }),
        scalar => Err(DocumentError::NotContainer {
            path: path.to_string(),
            got: scalar.kind_name().to_string(),
        }),
    }
}

/// Rewrite `path` into the equivalent index-only address for `root`.
///
/// Content addressing is something only the parsed value can answer, and the
/// source-preserving writers never see it: each backend re-walks the original
/// text by path. So a write resolves the address once, here, where the whole
/// document is in hand, and hands the backends the canonical indices.
///
/// Resolution stops at the first segment the document does not have and copies
/// the rest verbatim, because `set` creates missing object parents.
pub fn resolve_path(
    root: &Value,
    path: &str,
    addressing: Addressing<'_>,
) -> DocumentResult<String> {
    let segments = parse_path(path)?;
    let mut current = root;
    let mut canonical: Vec<String> = Vec::with_capacity(segments.len());
    for (position, segment) in segments.iter().enumerate() {
        let next = match current {
            Value::Object(object) => object
                .get(segment.as_str())
                .map(|next| (segment.clone(), next)),
            Value::Array(array) => {
                let index = element_index(array, segment, &segments[..position], addressing)?;
                Some((index.to_string(), &array[index]))
            }
            _ => None,
        };
        let Some((spelling, next)) = next else {
            canonical.extend(segments[position..].iter().cloned());
            break;
        };
        canonical.push(spelling);
        current = next;
    }
    Ok(join_path(&canonical))
}

/// Assign `value` at `path`, creating missing object parents. It never appends
/// to an array, and neither `null` nor any other scalar becomes a parent.
/// The root itself is not assignable.
pub fn set_path(
    root: &mut Value,
    path: &str,
    value: &Value,
    addressing: Addressing<'_>,
) -> DocumentResult<()> {
    let segments = parse_path(path)?;
    if segments.is_empty() {
        return Err(DocumentError::EmptyPath);
    }
    set_at(root, &segments, 0, addressing, value)
}

fn set_at(
    current: &mut Value,
    segments: &[String],
    position: usize,
    addressing: Addressing<'_>,
    value: &Value,
) -> DocumentResult<()> {
    let segment = &segments[position];
    let is_last = position + 1 == segments.len();
    match current {
        Value::Object(object) => {
            if is_last {
                object.insert(segment.clone(), value.clone());
                return Ok(());
            }
            if let Some(next) = object.get_mut(segment) {
                return set_at(next, segments, position + 1, addressing, value);
            }
            let mut parent = Value::Object(Default::default());
            set_at(&mut parent, segments, position + 1, addressing, value)?;
            object.insert(segment.clone(), parent);
            Ok(())
        }
        Value::Array(array) => {
            let index = element_index(array, segment, &segments[..position], addressing)?;
            if is_last {
                array[index] = value.clone();
                Ok(())
            } else {
                set_at(&mut array[index], segments, position + 1, addressing, value)
            }
        }
        other => Err(not_traversable(&segments[..position], other)),
    }
}

/// Remove the entry at `path` from its parent. A missing entry is the address's
/// own miss ([`DocumentError::is_address_miss`]).
pub fn unset_path(root: &mut Value, path: &str, addressing: Addressing<'_>) -> DocumentResult<()> {
    let segments = parse_path(path)?;
    if segments.is_empty() {
        return Err(DocumentError::EmptyPath);
    }
    unset_at(root, &segments, 0, addressing)
}

fn unset_at(
    current: &mut Value,
    segments: &[String],
    position: usize,
    addressing: Addressing<'_>,
) -> DocumentResult<()> {
    let segment = &segments[position];
    let is_last = position + 1 == segments.len();
    let missing = || DocumentError::PathNotFound {
        path: join_path(segments),
    };
    match current {
        Value::Object(object) => {
            if is_last {
                object.remove(segment).map(drop).ok_or_else(missing)
            } else {
                let next = object.get_mut(segment).ok_or_else(missing)?;
                unset_at(next, segments, position + 1, addressing)
            }
        }
        Value::Array(array) => {
            let index = element_index(array, segment, &segments[..position], addressing)?;
            if is_last {
                array.remove(index);
                Ok(())
            } else {
                unset_at(&mut array[index], segments, position + 1, addressing)
            }
        }
        other => Err(not_traversable(&segments[..position], other)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]
    use super::*;
    use crate::document::ArrayIdentity;

    fn json(text: &str) -> Value {
        crate::document::Format::Json.load(text).unwrap()
    }

    const ROWS: &[ArrayIdentity<'static>] = &[ArrayIdentity {
        at: "/rows",
        field: "id",
    }];

    fn sample() -> Value {
        json(
            r#"{"server":null,"name":"x","rows":[{"id":"01","ports":[80]},{"id":"-","ports":[]}]}"#,
        )
    }

    /// Present, missing, structurally wrong and malformed are four answers.
    #[test]
    fn address_failures_are_told_apart() {
        let root = sample();
        let at = |path: &str, addressing: Addressing<'_>| {
            get_path_ref(&root, path, addressing).map(Value::kind_name)
        };
        assert_eq!(at("", Addressing::INDEX_ONLY).unwrap(), "object");
        assert_eq!(at("/server", Addressing::INDEX_ONLY).unwrap(), "null");
        for path in ["/absent", "/rows/2", "/rows/0/ports/9"] {
            assert!(
                at(path, Addressing::INDEX_ONLY)
                    .unwrap_err()
                    .is_address_miss(),
                "{path}"
            );
        }
        for path in [
            "/server/port",
            "/name/x",
            "/rows/01",
            "/rows/-",
            "/rows/web",
            "rows",
        ] {
            assert!(
                !at(path, Addressing::INDEX_ONLY)
                    .unwrap_err()
                    .is_address_miss(),
                "{path}"
            );
        }
    }

    /// A declared array reads every segment as an identifier, never an index.
    #[test]
    fn a_declared_identity_replaces_indexing() {
        let root = sample();
        let identified = Addressing::identified(ROWS);
        assert_eq!(
            get_path_ref(&root, "/rows/01/ports/0", identified).unwrap(),
            &Value::Integer(80)
        );
        assert_eq!(
            get_path_ref(&root, "/rows/-/id", identified)
                .unwrap()
                .as_str(),
            Some("-")
        );
        assert!(
            get_path_ref(&root, "/rows/0", identified)
                .unwrap_err()
                .is_address_miss()
        );
        assert_eq!(children(&root, "/rows", identified).unwrap(), ["01", "-"]);
        assert_eq!(
            children(&root, "/rows", Addressing::INDEX_ONLY).unwrap(),
            ["0", "1"]
        );
        let empty = json(r#"{"rows":[]}"#);
        assert!(
            get_path_ref(&empty, "/rows/01", identified)
                .unwrap_err()
                .is_address_miss()
        );
    }

    #[test]
    fn a_broken_identity_is_structural() {
        let identified = Addressing::identified(ROWS);
        for text in [
            r#"{"rows":[{"id":"a"},{"id":"a"}]}"#,
            r#"{"rows":[{"id":1}]}"#,
            r#"{"rows":[{}]}"#,
        ] {
            let error = get_path_ref(&json(text), "/rows/a", identified).unwrap_err();
            assert!(!error.is_address_miss(), "{text}: {error}");
        }
    }

    #[test]
    fn set_creates_object_parents_but_never_extends_or_invents() {
        let mut root = sample();
        let value = Value::Bool(true);
        set_path(&mut root, "/a/b/c", &value, Addressing::INDEX_ONLY).unwrap();
        assert_eq!(
            get_path_ref(&root, "/a/b/c", Addressing::INDEX_ONLY).unwrap(),
            &value
        );
        for path in ["", "/server/port", "/name/x", "/rows/2", "/rows/-"] {
            let before = root.clone();
            assert!(
                set_path(&mut root, path, &value, Addressing::INDEX_ONLY).is_err(),
                "{path}"
            );
            assert_eq!(root, before, "{path}");
        }
    }

    #[test]
    fn unset_removes_one_entry_and_reports_a_miss() {
        let mut root = sample();
        let identified = Addressing::identified(ROWS);
        unset_path(&mut root, "/rows/01", identified).unwrap();
        assert!(
            unset_path(&mut root, "/rows/01", identified)
                .unwrap_err()
                .is_address_miss()
        );
        unset_path(&mut root, "/server", Addressing::INDEX_ONLY).unwrap();
        assert_eq!(
            children(&root, "", Addressing::INDEX_ONLY).unwrap(),
            ["name", "rows"]
        );
    }
}
