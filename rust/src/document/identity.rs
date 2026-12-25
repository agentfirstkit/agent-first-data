//! What a path segment means against an array.
//!
//! Without a declaration an array is addressed by canonical index: `0`, or a
//! digit string without a leading zero. A document that keys a list by one of
//! its elements' fields does not say so about itself, so the caller declares it
//! ([`ArrayIdentity`]); from then on a segment against that array is the
//! identifier itself, whatever it looks like, and never an index.

use crate::document::traverse::{element_index, element_names, not_traversable};
use crate::document::{DocumentError, DocumentResult, PathStep, Value, join_path, parse_path};
use crate::lint::MAX_SAFE_INTEGER;
use std::borrow::Cow;

/// Declares that the array at `at` identifies its elements by `field`.
///
/// `ArrayIdentity::new("/identities", "identity")` makes
/// `/identities/me/email` name the element whose `identity` is `me`.
///
/// Where the way to it crosses another array, `-` stands for every element, as
/// it does in a foreign region: `/groups/-/members` declares the members of each
/// group. Against an object, `-` is an ordinary key.
///
/// An identifier is any string, compared exactly and never normalized, or an
/// integer every JSON reader keeps exact, compared as its decimal text. A path
/// is text and cannot tell `7` from `"7"`, so an array holding both is as
/// ambiguous as one holding either twice.
///
/// Every element of a declared array must be an object holding an identifier
/// there, each one different; an array that breaks this is a structural error
/// rather than a partial match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrayIdentity {
    /// The array's own path (JSON Pointer; `""` is the root), with `-` for
    /// every element of an array it crosses.
    pub at: String,
    pub field: String,
}

impl ArrayIdentity {
    pub fn new(at: impl Into<String>, field: impl Into<String>) -> Self {
        Self {
            at: at.into(),
            field: field.into(),
        }
    }
}

/// How a segment resolves against arrays.
#[derive(Debug, Clone, Copy, Default)]
pub struct Addressing<'a> {
    /// The caller's declarations. Where two could name one array, the first
    /// does.
    pub identities: &'a [ArrayIdentity],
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
    pub const fn identified(identities: &'a [ArrayIdentity]) -> Self {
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

    /// The declaration covering the array reached by `segments`, whose
    /// structural route is `route`.
    #[must_use]
    pub fn identity_at<S: AsRef<str>>(
        &self,
        segments: &[S],
        route: &[PathStep],
    ) -> Option<&'a ArrayIdentity> {
        self.identities.iter().find(|identity| {
            parse_path(&identity.at).is_ok_and(|at| {
                at.len() == segments.len()
                    && at
                        .iter()
                        .zip(segments)
                        .zip(route)
                        .all(|((declared, seen), step)| {
                            declared == seen.as_ref()
                                || (declared == "-" && *step == PathStep::Element)
                        })
            })
        })
    }
}

/// The identifier `item` carries in `field`, as a path spells it.
pub(crate) fn identifier<'v>(item: &'v Value, field: &str) -> Option<Cow<'v, str>> {
    match item.get(field)? {
        Value::String(text) => Some(Cow::Borrowed(text)),
        Value::Integer(number) if number.unsigned_abs() <= MAX_SAFE_INTEGER => {
            Some(Cow::Owned(number.to_string()))
        }
        Value::Unsigned(number) if *number <= MAX_SAFE_INTEGER => {
            Some(Cow::Owned(number.to_string()))
        }
        _ => None,
    }
}

/// The identifiers of a declared array, in element order, as a path spells
/// them.
///
/// `at` is the array's path, for error messages. Identifier text never appears
/// in an error.
pub fn identifiers<'v>(
    items: &'v [Value],
    field: &str,
    at: &str,
) -> DocumentResult<Vec<Cow<'v, str>>> {
    let mut identifiers = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match identifier(item, field) {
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
        if let Some(first) = seen.insert(identifier.as_ref(), index) {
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
    let mut declared = Vec::with_capacity(addressing.identities.len());
    for identity in addressing.identities {
        declared.push((parse_path(&identity.at)?, identity.field.as_str()));
    }
    // An array on the way to another is judged before anything is found by it.
    declared.sort_by_key(|(at, _)| at.len());
    for (at, field) in &declared {
        check_at(root, at, field, addressing, &mut Reached::default())?;
    }
    Ok(())
}

/// Where a check stands.
#[derive(Default)]
struct Reached {
    /// The path as a declaration spells it, identifiers included.
    segments: Vec<String>,
    /// The path as an error may show it: an element found by `-` is an index,
    /// because its identifier is a value out of the document.
    shown: Vec<String>,
    route: Vec<PathStep>,
}

impl Reached {
    /// Run `check` one level down.
    fn enter(
        &mut self,
        segment: String,
        shown: String,
        step: PathStep,
        check: impl FnOnce(&mut Self) -> DocumentResult<()>,
    ) -> DocumentResult<()> {
        self.segments.push(segment);
        self.shown.push(shown);
        self.route.push(step);
        let checked = check(self);
        self.segments.pop();
        self.shown.pop();
        self.route.pop();
        checked
    }
}

fn check_at(
    value: &Value,
    rest: &[String],
    field: &str,
    addressing: Addressing<'_>,
    reached: &mut Reached,
) -> DocumentResult<()> {
    let Some((segment, rest)) = rest.split_first() else {
        let at = join_path(&reached.shown);
        return match value {
            Value::Array(items) => identifiers(items, field, &at).map(drop),
            other => Err(DocumentError::TypeMismatch {
                path: at,
                expected: "array".to_string(),
                got: other.kind_name().to_string(),
            }),
        };
    };
    match value {
        Value::Object(object) => object.get(segment.as_str()).map_or(Ok(()), |next| {
            let step = PathStep::Field(segment.clone());
            reached.enter(segment.clone(), segment.clone(), step, |reached| {
                check_at(next, rest, field, addressing, reached)
            })
        }),
        Value::Array(items) if segment == "-" => {
            let names = element_names(items, &reached.segments, &reached.route, addressing)?;
            for (index, (item, name)) in items.iter().zip(names).enumerate() {
                reached.enter(name, index.to_string(), PathStep::Element, |reached| {
                    check_at(item, rest, field, addressing, reached)
                })?;
            }
            Ok(())
        }
        Value::Array(items) => {
            match element_index(
                items,
                segment,
                &reached.segments,
                &reached.route,
                addressing,
            ) {
                Ok(index) => {
                    let name = segment.clone();
                    reached.enter(name.clone(), name, PathStep::Element, |reached| {
                        check_at(&items[index], rest, field, addressing, reached)
                    })
                }
                Err(error) if error.is_address_miss() => Ok(()),
                Err(DocumentError::UnregisteredArray { .. }) => {
                    Err(DocumentError::UnregisteredArray {
                        path: join_path(&reached.shown),
                    })
                }
                Err(error) => Err(error),
            }
        }
        other => Err(not_traversable(&reached.shown, other)),
    }
}
