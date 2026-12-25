//! The one path grammar: RFC 6901 JSON Pointer.
//!
//! The empty string is the root. Every other path is one `/` before each
//! segment, with `~0` for `~` and `~1` for `/` inside a segment. Every key
//! sequence has exactly one spelling and reads back as the same sequence: `""`
//! is a key like any other, and dots, stars and dashes mean nothing.
//!
//! A path only locates. What a segment means against an array is decided by
//! [`Addressing`](crate::document::Addressing), not by its spelling.

use crate::document::{DocumentError, DocumentResult};

/// The segments of `path`, unescaped. The root has none.
pub fn parse_path(path: &str) -> DocumentResult<Vec<String>> {
    if path.is_empty() {
        return Ok(Vec::new());
    }
    let Some(rest) = path.strip_prefix('/') else {
        return Err(DocumentError::PathSyntax {
            path: None,
            detail: "a path is empty (the root) or starts with `/` (RFC 6901 JSON Pointer)"
                .to_string(),
        });
    };
    rest.split('/').map(unescape).collect()
}

fn unescape(segment: &str) -> DocumentResult<String> {
    let mut out = String::with_capacity(segment.len());
    let mut characters = segment.chars();
    while let Some(character) = characters.next() {
        if character != '~' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('0') => out.push('~'),
            Some('1') => out.push('/'),
            _ => {
                return Err(DocumentError::PathSyntax {
                    path: None,
                    detail: "`~` in a path segment must be followed by `0` or `1`".to_string(),
                });
            }
        }
    }
    Ok(out)
}

/// The path that addresses `segments`.
pub fn join_path<S: AsRef<str>>(segments: &[S]) -> String {
    let mut path = String::new();
    for segment in segments {
        path.push('/');
        // `~` first, so the `~` introduced for `/` is not escaped again.
        path.push_str(&segment.as_ref().replace('~', "~0").replace('/', "~1"));
    }
    path
}

/// One structural step from a value's root to a node inside it: an object key,
/// or the position of an array element.
///
/// A written path and the route it resolves to are different things. An array
/// element is spelled by index or by an identifier its
/// [`Addressing`](crate::document::Addressing) matches against the element's
/// content (`/servers/reviewer/port`); either way the route records
/// [`PathStep::Element`]. An identifier is data inside the element, not a field
/// name on the route, so nothing that judges a route by its keys —
/// [`Redactor::value_at`](crate::Redactor::value_at) above all — ever sees it.
/// Produced by [`locate`](crate::document::locate).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathStep {
    /// The member of an object with this exact (unescaped) key.
    Field(String),
    /// An array element, independent of how it was addressed.
    Element,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_sequence_round_trips_through_its_spelling() {
        let cases: &[&[&str]] = &[
            &[],
            &[""],
            &["packages", ""],
            &["", "a"],
            &["a.dotted.key", "*", "-"],
            &["back\\slash", "~", "/", "~1"],
            &["node_modules/@esbuild/darwin-arm64"],
        ];
        for segments in cases {
            let spelling = join_path(segments);
            assert_eq!(
                parse_path(&spelling).expect("round trip"),
                *segments,
                "spelled `{spelling}`"
            );
        }
        assert_eq!(join_path(&[""]), "/");
        assert_eq!(join_path(&["a/b~c"]), "/a~1b~0c");
    }

    #[test]
    fn malformed_pointers_are_refused() {
        for path in ["a", "a/b", "/~", "/~2", "/a~"] {
            assert!(
                matches!(parse_path(path), Err(DocumentError::PathSyntax { .. })),
                "{path}"
            );
        }
    }
}
