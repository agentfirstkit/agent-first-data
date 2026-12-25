//! Typed value construction from text: an exact type is requested explicitly
//! through [`ValueType`], and nothing is guessed from the text's shape.
//! [`guard_bare_overwrite`] refuses a plain string that would silently replace
//! a scalar of another type, or a whole container.

use crate::document::{DocumentError, DocumentResult, Value};

/// The exact type a caller requests for a value given as text.
///
/// `String` is also the *implicit* type of bare text (zero coercion) —
/// see [`guard_bare_overwrite`] for the rule that keeps that implicit choice
/// from silently overwriting a value of another type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueType {
    String,
    Number,
    Bool,
    Null,
    Json,
}

impl ValueType {
    /// Parse a type name. `None` for anything else.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "string" => Some(Self::String),
            "number" => Some(Self::Number),
            "bool" => Some(Self::Bool),
            "null" => Some(Self::Null),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    /// The name this variant parses from.
    pub fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Number => "number",
            Self::Bool => "bool",
            Self::Null => "null",
            Self::Json => "json",
        }
    }
}

/// Construct a `Value` from text per an explicit [`ValueType`].
///
/// `raw` is the text; it must be `None` for [`ValueType::Null`]
/// (null takes no payload) and `Some` for every other type. `number`/`bool`
/// parse strictly (an invalid literal is a [`DocumentError::InvalidArgument`],
/// not a silent fallback to string); `json` is the only entry point for
/// arrays, objects, and an "exact-type scalar" (the JSON text
/// `"8080"` writes the *string* `"8080"`, not the number). `number` is
/// literal-faithful: an oversized integer or high-precision float is
/// preserved digit for digit via [`Value::Number`].
pub fn value_from_type(value_type: ValueType, raw: Option<&str>) -> DocumentResult<Value> {
    match value_type {
        ValueType::Null => match raw {
            None => Ok(Value::Null),
            Some(_) => Err(DocumentError::InvalidArgument {
                detail: "a null value takes no text".to_string(),
            }),
        },
        ValueType::String => Ok(Value::String(require_value(raw, value_type)?.to_string())),
        ValueType::Bool => {
            let raw = require_value(raw, value_type)?;
            parse_bool(raw)
                .map(Value::Bool)
                .ok_or_else(|| DocumentError::InvalidArgument {
                    detail: "not a boolean; expected true or false".to_string(),
                })
        }
        ValueType::Number => parse_number_literal(require_value(raw, value_type)?),
        ValueType::Json => {
            let raw = require_value(raw, value_type)?;
            // The document reader's own decoding, so a repeated key is
            // refused here as it is in a file.
            crate::document::Format::Json.load(raw).map_err(|error| {
                DocumentError::InvalidArgument {
                    detail: format!("not valid JSON: {error}"),
                }
            })
        }
    }
}

fn require_value(raw: Option<&str>, value_type: ValueType) -> DocumentResult<&str> {
    raw.ok_or_else(|| DocumentError::InvalidArgument {
        detail: format!("a {} value needs text", value_type.name()),
    })
}

/// Parse a number literal strictly as a JSON number (no
/// leading zeros, no `+` sign, no `Infinity`/`NaN` — the same grammar the
/// document layer's JSON reader accepts), preserving its exact digits via
/// [`Value::Number`] when it does not fit `Integer`/`Unsigned`/`Float`
/// exactly. Reuses `serde_json`'s `arbitrary_precision` parsing so the
/// validation and the literal-fidelity capture are the same code path as
/// the JSON document reader (`format::json::load`).
fn parse_number_literal(text: &str) -> DocumentResult<Value> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .filter(serde_json::Value::is_number)
        .map(Value::from)
        .ok_or_else(|| DocumentError::InvalidArgument {
            detail: "not a number literal".to_string(),
        })
}

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Whether `value` satisfies `expected` for a typed read — the GET-side
/// counterpart to [`value_from_type`]. `Json` matches any value; `Number`
/// matches every numeric representation; the rest match their one kind. A
/// consumer that asks for a type gets a value back only when it actually is
/// that type, so a wrong-typed leaf is a caught error rather than a surprise.
pub fn value_matches_type(value: &Value, expected: ValueType) -> bool {
    match expected {
        ValueType::Json => true,
        ValueType::String => matches!(value, Value::String(_)),
        ValueType::Bool => matches!(value, Value::Bool(_)),
        ValueType::Null => matches!(value, Value::Null),
        ValueType::Number => matches!(
            value,
            Value::Integer(_) | Value::Unsigned(_) | Value::Float(_) | Value::Number(_)
        ),
    }
}

/// What a plain string would destroy; see [`guard_bare_overwrite`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BareOverwrite {
    /// A scalar that is not a string: its type changes.
    Scalar,
    /// An array or object: everything under it is discarded.
    Container,
}

/// Whether writing a plain string over `existing` would rewrite what is there.
///
/// Text with no stated type is a string, so over anything that is not already
/// one it changes a type, or throws away a container, without the caller
/// having said so. `Ok` when the target is absent or a string. A caller whose
/// input states its type has made that choice for a scalar, and decides for
/// itself what a container needs.
pub fn guard_bare_overwrite(existing: Option<&Value>) -> Result<(), BareOverwrite> {
    match existing {
        None | Some(Value::String(_)) => Ok(()),
        Some(Value::Array(_) | Value::Object(_)) => Err(BareOverwrite::Container),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Unsigned(_)
            | Value::Float(_)
            | Value::Number(_),
        ) => Err(BareOverwrite::Scalar),
    }
}

/// Read text as the type of `existing`, for a caller that holds a value of the
/// type it wants: the one being replaced, or its schema's default.
///
/// A bool or number is read strictly, and an array or object is JSON text of
/// that same kind; text that does not fit is a
/// [`DocumentError::InvalidArgument`], never a string in its place. A string
/// takes the text as it is, and so do `null` and an absent value, which name no
/// type: the text's own shape is never consulted.
pub fn coerce_toward(raw: &str, existing: Option<&Value>) -> DocumentResult<Value> {
    let value_type = match existing {
        None | Some(Value::Null | Value::String(_)) => ValueType::String,
        Some(Value::Bool(_)) => ValueType::Bool,
        Some(Value::Integer(_) | Value::Unsigned(_) | Value::Float(_) | Value::Number(_)) => {
            ValueType::Number
        }
        Some(Value::Array(_) | Value::Object(_)) => ValueType::Json,
    };
    let value = value_from_type(value_type, Some(raw))?;
    match existing {
        Some(container @ (Value::Array(_) | Value::Object(_)))
            if value.kind_name() != container.kind_name() =>
        {
            Err(DocumentError::InvalidArgument {
                detail: format!("not a JSON {}", container.kind_name()),
            })
        }
        _ => Ok(value),
    }
}

/// Coerce a CLI value slice toward the type at `existing` via [`coerce_toward`]:
/// one value becomes a scalar, several become an array whose elements are each
/// coerced toward the existing array's element type. An empty slice is an error.
pub fn coerce_values_toward(values: &[String], existing: Option<&Value>) -> DocumentResult<Value> {
    match values {
        [] => Err(DocumentError::EmptyValues),
        [one] => coerce_toward(one, existing),
        many => {
            let element = existing
                .and_then(Value::as_array)
                .and_then(|array| array.first());
            Ok(Value::Array(
                many.iter()
                    .map(|value| coerce_toward(value, element))
                    .collect::<DocumentResult<Vec<_>>>()?,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    #[test]
    fn bare_string_is_zero_coercion() {
        for raw in ["007", "1.0", "true", "null", "3e10"] {
            assert_eq!(
                value_from_type(ValueType::String, Some(raw)).unwrap(),
                Value::String(raw.to_string())
            );
        }
    }

    #[test]
    fn value_type_number_is_literal_faithful() {
        assert_eq!(
            value_from_type(ValueType::Number, Some("18446744073709551615")).unwrap(),
            Value::Unsigned(u64::MAX)
        );
        let huge = "123456789012345678901234567890";
        assert_eq!(
            value_from_type(ValueType::Number, Some(huge)).unwrap(),
            Value::Number(huge.to_string())
        );
        let precise = "0.1000000000000000055511151231257827";
        assert_eq!(
            value_from_type(ValueType::Number, Some(precise)).unwrap(),
            Value::Number(precise.to_string())
        );
    }

    #[test]
    fn value_type_number_rejects_leading_zero_and_non_numeric() {
        assert!(value_from_type(ValueType::Number, Some("007")).is_err());
        assert!(value_from_type(ValueType::Number, Some("abc")).is_err());
        assert!(value_from_type(ValueType::Number, Some("+5")).is_err());
    }

    #[test]
    fn value_type_bool_accepts_only_json_boolean_literals() {
        for (raw, expected) in [("true", true), ("false", false)] {
            assert_eq!(
                value_from_type(ValueType::Bool, Some(raw)).unwrap(),
                Value::Bool(expected)
            );
        }
        for raw in ["yes", "no", "on", "off", "1", "0", "TRUE", "nope"] {
            assert!(value_from_type(ValueType::Bool, Some(raw)).is_err());
        }
    }

    #[test]
    fn value_type_null_takes_no_value() {
        assert_eq!(value_from_type(ValueType::Null, None).unwrap(), Value::Null);
        assert!(value_from_type(ValueType::String, None).is_err());
        assert!(value_from_type(ValueType::Null, Some("x")).is_err());
    }

    #[test]
    fn value_type_json_is_the_only_container_entry_point() {
        let value = value_from_type(ValueType::Json, Some(r#"["a","b"]"#)).unwrap();
        assert_eq!(
            value,
            Value::Array(vec![
                Value::String("a".to_string()),
                Value::String("b".to_string())
            ])
        );
        // An exact-type scalar via JSON: the string "8080", not
        // the number 8080.
        assert_eq!(
            value_from_type(ValueType::Json, Some("\"8080\"")).unwrap(),
            Value::String("8080".to_string())
        );
    }

    #[test]
    fn a_plain_string_is_guarded_over_anything_but_a_string() {
        for value in [None, Some(Value::String("x".to_string()))] {
            assert_eq!(guard_bare_overwrite(value.as_ref()), Ok(()));
        }
        for value in [Value::Integer(8080), Value::Bool(true), Value::Null] {
            assert_eq!(
                guard_bare_overwrite(Some(&value)),
                Err(BareOverwrite::Scalar)
            );
        }
        for value in [Value::Array(vec![]), Value::Object(Default::default())] {
            assert_eq!(
                guard_bare_overwrite(Some(&value)),
                Err(BareOverwrite::Container)
            );
        }
    }

    #[test]
    fn text_is_read_as_the_type_already_there_or_refused() {
        let array = Value::Array(vec![]);
        let object = Value::Object(Default::default());
        for (raw, existing, expected) in [
            ("false", Value::Bool(true), Value::Bool(false)),
            ("5432", Value::Integer(1), Value::Integer(5432)),
            (
                "007",
                Value::String("x".into()),
                Value::String("007".into()),
            ),
            (
                "[1]",
                Value::String("x".into()),
                Value::String("[1]".into()),
            ),
            ("[1]", Value::Null, Value::String("[1]".into())),
            ("[]", array.clone(), array.clone()),
            ("{}", object.clone(), object.clone()),
        ] {
            assert_eq!(coerce_toward(raw, Some(&existing)).unwrap(), expected);
        }
        for (raw, existing) in [
            ("5s", Value::Integer(1)),
            ("yes", Value::Bool(true)),
            ("x", array.clone()),
            ("{}", array),
            ("[]", object),
        ] {
            assert!(matches!(
                coerce_toward(raw, Some(&existing)),
                Err(DocumentError::InvalidArgument { .. })
            ));
        }
    }

    #[test]
    fn text_with_no_type_to_follow_is_a_string_whatever_its_shape() {
        for raw in ["007", "[1]", "[draft] title", "{x}"] {
            assert_eq!(
                coerce_toward(raw, None).unwrap(),
                Value::String(raw.to_string())
            );
        }
    }

    #[test]
    fn coerce_values_toward_scalar_vs_array() {
        assert!(matches!(
            coerce_values_toward(&[], None),
            Err(DocumentError::EmptyValues)
        ));
        assert_eq!(
            coerce_values_toward(&["x".to_string()], None).unwrap(),
            Value::String("x".to_string())
        );
        // Several values become an array, each coerced toward the existing
        // array's element type.
        let existing = Value::Array(vec![Value::Bool(true)]);
        assert_eq!(
            coerce_values_toward(&["false".to_string(), "true".to_string()], Some(&existing))
                .unwrap(),
            Value::Array(vec![Value::Bool(false), Value::Bool(true)])
        );
    }
}
