//! Locating, enumerating and editing values by path.

use crate::document::{
    DocumentError, DocumentResult, Value,
    identity::{Addressing, identifiers},
    path::{PathStep, join_path, parse_path},
};
use std::borrow::Cow;

/// Parse a canonical array index: `0`, or digits without a leading zero.
///
/// Anything else that is all digits is a malformed address rather than a name,
/// and an index too large for the platform is still an index.
pub(super) fn array_index(segment: &str) -> Result<Option<usize>, &'static str> {
    if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    if segment.len() > 1 && segment.starts_with('0') {
        return Err("an array index has no leading zero");
    }
    segment
        .parse::<usize>()
        .map(Some)
        .map_err(|_| "array index exceeds the platform index range")
}

/// The element of `array` that `segment` names. `prefix` is the caller's own
/// spelling of the path to the array, which is what a declaration and every
/// error are written against, and `route` its structure.
pub(super) fn element_index(
    array: &[Value],
    segment: &str,
    prefix: &[String],
    route: &[PathStep],
    addressing: Addressing<'_>,
) -> DocumentResult<usize> {
    if let Some(identity) = addressing.identity_at(prefix, route) {
        let at = join_path(prefix);
        return identifiers(array, &identity.field, &at)?
            .iter()
            .position(|identifier| *identifier == segment)
            .ok_or_else(|| DocumentError::IdentityNotFound {
                at,
                identifier: segment.to_string(),
            });
    }
    let here = || join_path(&[prefix, &[segment.to_string()]].concat());
    let index = array_index(segment).map_err(|detail| DocumentError::PathSyntax {
        path: Some(here()),
        detail: detail.to_string(),
    })?;
    if let Some(index) = index {
        return if index < array.len() {
            Ok(index)
        } else {
            Err(DocumentError::IndexOutOfBounds {
                path: here(),
                len: array.len(),
            })
        };
    }
    // `-` is JSON Pointer's "after the last element", which addresses nothing.
    let heading = addressing.heading_field.filter(|_| segment != "-");
    let Some(field) = heading else {
        return Err(DocumentError::UnregisteredArray {
            path: join_path(prefix),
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
            at: join_path(prefix),
            identifier: segment.to_string(),
        }),
        [only] => Ok(*only),
        _ => Err(DocumentError::AmbiguousMatch {
            prefix: join_path(prefix),
            segment: segment.to_string(),
            indices: hits,
        }),
    }
}

/// The segments naming the elements of the array at `prefix`: the identifiers
/// of a declared one, or the indices of any other.
pub(super) fn element_names(
    array: &[Value],
    prefix: &[String],
    route: &[PathStep],
    addressing: Addressing<'_>,
) -> DocumentResult<Vec<String>> {
    Ok(match addressing.identity_at(prefix, route) {
        Some(identity) => identifiers(array, &identity.field, &join_path(prefix))?
            .into_iter()
            .map(Cow::into_owned)
            .collect(),
        None => (0..array.len()).map(|index| index.to_string()).collect(),
    })
}

pub(super) fn not_traversable(prefix: &[String], value: &Value) -> DocumentError {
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
                        .ok_or_else(|| DocumentError::PathNotFound {
                            path: join_path(&segments[..=position]),
                        })?;
            }
            Value::Array(array) => {
                let index = element_index(array, segment, prefix, steps, addressing);
                steps.push(PathStep::Element);
                current = &array[index?];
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
    let located = locate(root, path, addressing)?;
    match located.value {
        Value::Object(object) => Ok(object.keys().cloned().collect()),
        Value::Array(array) => element_names(array, &parse_path(path)?, &located.steps, addressing),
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
    let mut route: Vec<PathStep> = Vec::with_capacity(segments.len());
    for (position, segment) in segments.iter().enumerate() {
        let next = match current {
            Value::Object(object) => object.get(segment.as_str()).map(|next| {
                let step = PathStep::Field(segment.clone());
                (segment.clone(), step, next)
            }),
            Value::Array(array) => {
                let prefix = &segments[..position];
                let index = element_index(array, segment, prefix, &route, addressing)?;
                Some((index.to_string(), PathStep::Element, &array[index]))
            }
            _ => None,
        };
        let Some((spelling, step, next)) = next else {
            canonical.extend(segments[position..].iter().cloned());
            break;
        };
        canonical.push(spelling);
        route.push(step);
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
    set_at(root, &segments, &mut Vec::new(), addressing, value)
}

/// `route` leads to `current`, so its length is the position in `segments`.
fn set_at(
    current: &mut Value,
    segments: &[String],
    route: &mut Vec<PathStep>,
    addressing: Addressing<'_>,
    value: &Value,
) -> DocumentResult<()> {
    let position = route.len();
    let segment = &segments[position];
    let is_last = position + 1 == segments.len();
    match current {
        Value::Object(object) => {
            if is_last {
                object.insert(segment.clone(), value.clone());
                return Ok(());
            }
            route.push(PathStep::Field(segment.clone()));
            if let Some(next) = object.get_mut(segment) {
                return set_at(next, segments, route, addressing, value);
            }
            let mut parent = Value::Object(Default::default());
            set_at(&mut parent, segments, route, addressing, value)?;
            object.insert(segment.clone(), parent);
            Ok(())
        }
        Value::Array(array) => {
            let index = element_index(array, segment, &segments[..position], route, addressing)?;
            if is_last {
                array[index] = value.clone();
                Ok(())
            } else {
                route.push(PathStep::Element);
                set_at(&mut array[index], segments, route, addressing, value)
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
    unset_at(root, &segments, &mut Vec::new(), addressing)
}

/// `route` is as in [`set_at`].
fn unset_at(
    current: &mut Value,
    segments: &[String],
    route: &mut Vec<PathStep>,
    addressing: Addressing<'_>,
) -> DocumentResult<()> {
    let position = route.len();
    let segment = &segments[position];
    let is_last = position + 1 == segments.len();
    let missing = || DocumentError::PathNotFound {
        path: join_path(&segments[..=position]),
    };
    match current {
        Value::Object(object) => {
            if is_last {
                object.remove(segment).map(drop).ok_or_else(missing)
            } else {
                let next = object.get_mut(segment).ok_or_else(missing)?;
                route.push(PathStep::Field(segment.clone()));
                unset_at(next, segments, route, addressing)
            }
        }
        Value::Array(array) => {
            let index = element_index(array, segment, &segments[..position], route, addressing)?;
            if is_last {
                array.remove(index);
                Ok(())
            } else {
                route.push(PathStep::Element);
                unset_at(&mut array[index], segments, route, addressing)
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

    fn rows() -> [ArrayIdentity; 1] {
        [ArrayIdentity::new("/rows", "id")]
    }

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
        let rows = rows();
        let identified = Addressing::identified(&rows);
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

    /// `-` in a declaration is every element of an array it crosses, however
    /// the path names that element, and an ordinary key of an object.
    #[test]
    fn a_declaration_reaches_through_every_element() {
        let mut root = json(
            r#"{"g":[{"id":"a","m":[{"id":"x","v":1}]},{"id":"b","m":[{"id":"y","v":2}]},{"id":"c"}],
                "o":{"-":{"m":[{"id":"x"}]},"k":{"m":[{"id":"x"}]}}}"#,
        );
        let nested = [ArrayIdentity::new("/g/-/m", "id")];
        let nested = Addressing::identified(&nested);
        assert_eq!(
            get_path_ref(&root, "/g/1/m/y/v", nested).unwrap(),
            &Value::Integer(2)
        );
        assert_eq!(children(&root, "/g/0/m", nested).unwrap(), ["x"]);
        assert_eq!(
            resolve_path(&root, "/g/1/m/y/v", nested).unwrap(),
            "/g/1/m/0/v"
        );
        let both = [
            ArrayIdentity::new("/g/-/m", "id"),
            ArrayIdentity::new("/g", "id"),
        ];
        let both = Addressing::identified(&both);
        set_path(&mut root, "/g/b/m/y/v", &Value::Integer(3), both).unwrap();
        assert_eq!(
            get_path_ref(&root, "/g/1/m/0/v", Addressing::INDEX_ONLY).unwrap(),
            &Value::Integer(3)
        );
        unset_path(&mut root, "/g/a/m/x/v", both).unwrap();
        crate::document::check_identities(&root, both).unwrap();

        let key = [ArrayIdentity::new("/o/-/m", "id")];
        let key = Addressing::identified(&key);
        assert!(get_path_ref(&root, "/o/-/m/x", key).is_ok());
        assert!(get_path_ref(&root, "/o/k/m/x", key).is_err());
        assert!(get_path_ref(&root, "/o/k/m/0", key).is_ok());

        // Each array is held to it on its own, and the error names the element
        // by index: its identifier is data.
        let broken =
            json(r#"{"g":[{"id":"a","m":[]},{"id":"canary","m":[{"id":"x"},{"id":"x"}]}]}"#);
        let error = crate::document::check_identities(&broken, both).unwrap_err();
        assert!(
            matches!(&error, DocumentError::IdentityDuplicate { at, .. } if at == "/g/1/m"),
            "{error}"
        );
    }

    #[test]
    fn a_broken_identity_is_structural() {
        let rows = rows();
        let identified = Addressing::identified(&rows);
        for text in [
            r#"{"rows":[{"id":"a"},{"id":"a"}]}"#,
            r#"{"rows":[{"id":1},{"id":"1"}]}"#,
            r#"{"rows":[{"id":1.0}]}"#,
            r#"{"rows":[{"id":9007199254740992}]}"#,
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
        let rows = rows();
        let identified = Addressing::identified(&rows);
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
