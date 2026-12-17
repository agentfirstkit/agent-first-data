//! What a path segment means against an array.
//!
//! Without a declaration an array is addressed by canonical index: `0`, or a
//! digit string without a leading zero. A document that keys a list by one of
//! its elements' fields does not say so about itself, so the caller declares it
//! for one exact array ([`ArrayIdentity`]); from then on a segment against that
//! array is the identifier itself, whatever it looks like, and never an index.

use crate::document::{DocumentError, DocumentResult, Value, join_path, parse_path};

/// Declares that the array at `at` identifies its elements by `field`.
///
/// `ArrayIdentity { at: "/identities", field: "identity" }` makes
/// `/identities/me/email` name the element whose `identity` is `me`.
///
/// Identifiers are opaque: any string, compared exactly, never normalized.
/// Every element of a declared array must be an object holding a string there,
/// each one different; an array that breaks this is a structural error rather
/// than a partial match.
#[derive(Debug, Clone, Copy)]
pub struct ArrayIdentity<'a> {
    /// The array's own path (JSON Pointer; `""` is the root).
    pub at: &'a str,
    pub field: &'a str,
}

/// How a segment resolves against arrays.
#[derive(Debug, Clone, Copy, Default)]
pub struct Addressing<'a> {
    /// The caller's declarations, each naming one exact array.
    pub identities: &'a [ArrayIdentity<'a>],
    /// The *format's* rule, for a format whose value is a tree afdata
    /// synthesized and therefore knows the shape of: a non-index segment matches
    /// the element whose field contains it. Only Markdown has one. It applies to
    /// every array and is a projection, not an identity: several headings may
    /// match, and that is an error rather than a choice.
    pub heading_field: Option<&'a str>,
}

impl<'a> Addressing<'a> {
    /// Indices only.
    pub const INDEX_ONLY: Addressing<'static> = Addressing {
        identities: &[],
        heading_field: None,
    };

    /// Caller-declared identities, with no format rule.
    #[must_use]
    pub const fn identified(identities: &'a [ArrayIdentity<'a>]) -> Self {
        Addressing {
            identities,
            heading_field: None,
        }
    }

    /// The same addressing plus a format's heading rule.
    #[must_use]
    pub const fn with_heading_field(self, heading_field: Option<&'a str>) -> Self {
        Addressing {
            heading_field,
            ..self
        }
    }

    /// The declaration covering the array reached by `segments`.
    pub(crate) fn identity_at<S: AsRef<str>>(
        &self,
        segments: &[S],
    ) -> Option<&'a ArrayIdentity<'a>> {
        self.identities.iter().find(|identity| {
            parse_path(identity.at).is_ok_and(|at| {
                at.len() == segments.len()
                    && at
                        .iter()
                        .zip(segments)
                        .all(|(declared, seen)| declared == seen.as_ref())
            })
        })
    }
}

/// The identifiers of a declared array, in element order.
///
/// `at` is the array's path, for error messages. Identifier text never appears
/// in an error.
pub fn identifiers<'v>(items: &'v [Value], field: &str, at: &str) -> DocumentResult<Vec<&'v str>> {
    let mut identifiers = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item.get(field).and_then(Value::as_str) {
            Some(identifier) => identifiers.push(identifier),
            None => {
                return Err(DocumentError::IdentityInvalid {
                    at: at.to_string(),
                    field: field.to_string(),
                    index,
                });
            }
        }
    }
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (index, identifier) in identifiers.iter().enumerate() {
        if let Some(first) = seen.insert(identifier, index) {
            return Err(DocumentError::IdentityDuplicate {
                at: at.to_string(),
                field: field.to_string(),
                indices: vec![first, index],
            });
        }
    }
    Ok(identifiers)
}

/// Require every declared array that exists in `root` to satisfy its
/// declaration. An edit is held to this before it is committed.
pub fn check_identities(root: &Value, addressing: Addressing<'_>) -> DocumentResult<()> {
    for identity in addressing.identities {
        match crate::document::get_path_ref(root, identity.at, addressing) {
            Ok(Value::Array(items)) => {
                identifiers(items, identity.field, identity.at)?;
            }
            Ok(other) => {
                return Err(DocumentError::NotContainer {
                    path: identity.at.to_string(),
                    got: other.kind_name().to_string(),
                });
            }
            Err(error) if error.is_address_miss() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The path of the array at `segments`, for errors.
pub(crate) fn array_location<S: AsRef<str>>(segments: &[S]) -> String {
    join_path(segments)
}
