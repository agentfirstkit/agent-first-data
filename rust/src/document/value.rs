//! Custom Value type — zero external format dependencies.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use super::error::DocumentError;

/// Custom Value IR independent of any format crate.
/// Supports all formats: JSON, TOML, YAML, dotenv, and INI.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Integer(i64),
    Unsigned(u64),
    Float(f64),
    /// A numeric literal that would lose digits if forced through
    /// [`Value::Integer`]/[`Value::Unsigned`]/[`Value::Float`]: an integer
    /// outside `u64::MAX`, or any literal written with a fractional part or
    /// exponent (`3.14`, `1e-10`, `-0.0`, …). Holds the exact source text
    /// verbatim — never parsed and reserialized through `f64` — so a 30-digit
    /// integer or a high-precision decimal round-trips digit for digit.
    ///
    /// Produced by the JSON backend's reader (`format::json::load`), which is
    /// the format whose number grammar is genuinely arbitrary-precision;
    /// TOML integers are grammar-limited to `i64` and TOML/YAML floats are
    /// canonically `f64` at the format level, so those backends keep using
    /// `Integer`/`Unsigned`/`Float` for values in range. A value built from
    /// number text also produces this variant, preserving its literal
    /// spelling the same way.
    Number(String),
    String(String),
    Array(Vec<Value>),
    /// Object map. Keys are stored sorted (BTreeMap), not in insertion order.
    Object(BTreeMap<String, Value>),
}

fn non_finite_spelling(value: f64) -> &'static str {
    if value.is_nan() {
        ".nan"
    } else if value.is_sign_negative() {
        "-.inf"
    } else {
        ".inf"
    }
}

impl Value {
    /// The JSON type of the value, as one stable word.
    ///
    /// Every number is `number`: which variant holds one depends on the format
    /// it was read from, and says nothing about the document.
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Integer(_) | Self::Unsigned(_) | Self::Float(_) | Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn is_bool(&self) -> bool {
        matches!(self, Value::Bool(_))
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// True for `Integer`/`Unsigned`, and for a [`Value::Number`] literal
    /// with no fractional part or exponent — a big integer that only missed
    /// `Integer`/`Unsigned` because it overflows `i64`/`u64`, not because it
    /// is actually fractional.
    pub fn is_integer(&self) -> bool {
        match self {
            Value::Integer(_) | Value::Unsigned(_) => true,
            Value::Number(text) => is_integer_literal(text),
            _ => false,
        }
    }

    /// Exact `i64` value, when this holds one. `None` for a [`Value::Number`]
    /// literal even when it is integral — by construction that variant only
    /// exists because the literal does *not* fit `i64`/`u64`; read the exact
    /// digits via [`Value::as_number_literal`] instead.
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            Value::Integer(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_unsigned(&self) -> Option<u64> {
        match self {
            Value::Unsigned(value) => Some(*value),
            _ => None,
        }
    }

    /// True for `Float`, and for a [`Value::Number`] literal with a
    /// fractional part or exponent.
    pub fn is_float(&self) -> bool {
        match self {
            Value::Float(_) => true,
            Value::Number(text) => !is_integer_literal(text),
            _ => false,
        }
    }

    /// Best-effort numeric magnitude as `f64` — lossy for a
    /// [`Value::Number`] literal outside `f64`'s exact range, but never
    /// fails for a well-formed literal. Callers that need the exact digits
    /// (not just the magnitude) must read [`Value::as_number_literal`]
    /// instead; this accessor exists for magnitude-only consumers (numeric
    /// comparisons, lint checks) that cannot use arbitrary precision anyway.
    pub fn as_float(&self) -> Option<f64> {
        match self {
            Value::Float(f) => Some(*f),
            Value::Number(text) => text.parse::<f64>().ok(),
            _ => None,
        }
    }

    /// True for a [`Value::Number`] literal (a number outside
    /// `Integer`/`Unsigned`/`Float`'s exact range, preserved verbatim).
    pub fn is_number_literal(&self) -> bool {
        matches!(self, Value::Number(_))
    }

    /// The exact source text of a [`Value::Number`] literal, digit for
    /// digit. `None` for every other variant, including `Integer`/
    /// `Unsigned`/`Float` — those already round-trip exactly through their
    /// own `Display`, so this accessor is specifically for the literal-only
    /// case where that would corrupt the value.
    pub fn as_number_literal(&self) -> Option<&str> {
        match self {
            Value::Number(text) => Some(text),
            _ => None,
        }
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Value::String(_))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Value::Array(_))
    }

    /// The node at an index-only path, as [`resolve_path`](super::resolve_path)
    /// writes one.
    pub(crate) fn get_path_mut(&mut self, path: &str) -> super::DocumentResult<&mut Value> {
        let mut current = self;
        for segment in super::parse_path(path)? {
            let next = match current {
                Value::Object(object) => object.get_mut(&segment),
                Value::Array(array) => segment
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| array.get_mut(index)),
                _ => None,
            };
            current = next.ok_or_else(|| super::DocumentError::PathNotFound {
                path: path.to_string(),
            })?;
        }
        Ok(current)
    }

    pub fn as_array(&self) -> Option<&Vec<Value>> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<Value>> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut BTreeMap<String, Value>> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_object().and_then(|o| o.get(key))
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.as_object_mut().and_then(|o| o.get_mut(key))
    }
}

/// True when a numeric literal's text has no fractional part or exponent —
/// a plain (optionally negative) run of decimal digits.
fn is_integer_literal(text: &str) -> bool {
    !text.contains(['.', 'e', 'E'])
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Null => write!(f, "null"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Integer(i) => write!(f, "{i}"),
            Value::Unsigned(i) => write!(f, "{i}"),
            Value::Float(fl) => write!(f, "{fl}"),
            Value::Number(text) => write!(f, "{text}"),
            Value::String(s) => write!(f, "\"{}\"", s.escape_default()),
            Value::Array(_) => write!(f, "[...]"),
            Value::Object(_) => write!(f, "{{...}}"),
        }
    }
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Value::Null => serializer.serialize_none(),
            Value::Bool(value) => serializer.serialize_bool(*value),
            Value::Integer(value) => serializer.serialize_i64(*value),
            Value::Unsigned(value) => serializer.serialize_u64(*value),
            Value::Float(value) if value.is_finite() => serializer.serialize_f64(*value),
            Value::Float(_) => Err(serde::ser::Error::custom(
                "non-finite float is not representable as structured data",
            )),
            Value::Number(text) => {
                let number = serde_json::from_str::<serde_json::Value>(text)
                    .ok()
                    .filter(serde_json::Value::is_number)
                    .ok_or_else(|| serde::ser::Error::custom("invalid preserved number literal"))?;
                number.serialize(serializer)
            }
            Value::String(value) => serializer.serialize_str(value),
            Value::Array(values) => values.serialize(serializer),
            Value::Object(values) => values.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;

        impl<'de> de::Visitor<'de> for ValueVisitor {
            type Value = Value;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a document value")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(Value::Null)
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(Value::Null)
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(Value::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(Value::Integer(value))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(Value::Unsigned(value))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(Value::Float(value))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(Value::String(value.to_string()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(Value::String(value))
            }

            fn visit_seq<A: de::SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = access.next_element()? {
                    values.push(value);
                }
                Ok(Value::Array(values))
            }

            fn visit_map<A: de::MapAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = BTreeMap::new();
                while let Some((key, value)) = access.next_entry()? {
                    values.insert(key, value);
                }
                Ok(Value::Object(values))
            }
        }

        deserializer.deserialize_any(ValueVisitor)
    }
}

mod json_convert {
    use super::*;

    impl From<serde_json::Value> for Value {
        fn from(v: serde_json::Value) -> Self {
            match v {
                serde_json::Value::Null => Value::Null,
                serde_json::Value::Bool(b) => Value::Bool(b),
                serde_json::Value::Number(n) => {
                    // With the crate's `arbitrary_precision` feature enabled,
                    // `n.as_str()` is the exact source literal — `as_i64`/
                    // `as_u64` only succeed for a literal with no fractional
                    // part or exponent that also fits the target width, so a
                    // plain in-range integer still takes the exact
                    // `Integer`/`Unsigned` path (unchanged from before);
                    // everything else (every float literal, and integers
                    // beyond `u64::MAX`) is preserved digit for digit as
                    // `Value::Number` instead of being forced through `f64`.
                    // `-0` fits `i64` but would lose its sign there; JSON
                    // keeps a literal as written.
                    if n.as_str() == "-0" {
                        Value::Number(n.as_str().to_string())
                    } else if let Some(i) = n.as_i64() {
                        Value::Integer(i)
                    } else if let Some(u) = n.as_u64() {
                        Value::Unsigned(u)
                    } else {
                        Value::Number(n.as_str().to_string())
                    }
                }
                serde_json::Value::String(s) => Value::String(s),
                serde_json::Value::Array(a) => {
                    Value::Array(a.into_iter().map(Value::from).collect())
                }
                serde_json::Value::Object(o) => {
                    let map = o.into_iter().map(|(k, v)| (k, Value::from(v))).collect();
                    Value::Object(map)
                }
            }
        }
    }

    use super::super::PathStep;

    impl Value {
        /// Redact a selected document node in context while retaining native
        /// numeric values that survive redaction.
        pub fn redacted_at(
            &self,
            path: &[PathStep],
            redactor: &crate::Redactor,
        ) -> Result<Self, DocumentError> {
            let projection = self.project_output(true, &mut Vec::new())?;
            Ok(restore_non_finite(
                self,
                redactor.value_at(path, &projection),
            ))
        }
    }

    fn restore_non_finite(original: &Value, shown: serde_json::Value) -> Value {
        match (original, shown) {
            (Value::Float(value), serde_json::Value::String(text))
                if !value.is_finite() && text == non_finite_spelling(*value) =>
            {
                Value::Float(*value)
            }
            (Value::Array(original), serde_json::Value::Array(shown)) => Value::Array(
                original
                    .iter()
                    .zip(shown)
                    .map(|(original, shown)| restore_non_finite(original, shown))
                    .collect(),
            ),
            (Value::Object(original), serde_json::Value::Object(shown)) => Value::Object(
                shown
                    .into_iter()
                    .map(|(key, shown)| {
                        let value = if let Some(original) = original.get(&key) {
                            restore_non_finite(original, shown)
                        } else {
                            Value::from(shown)
                        };
                        (key, value)
                    })
                    .collect(),
            ),
            (_, shown) => Value::from(shown),
        }
    }

    impl TryFrom<&Value> for serde_json::Value {
        type Error = DocumentError;

        fn try_from(value: &Value) -> Result<Self, Self::Error> {
            value.project_output(false, &mut Vec::new())
        }
    }

    impl Value {
        fn project_output(
            &self,
            allow_non_finite: bool,
            path: &mut Vec<String>,
        ) -> Result<serde_json::Value, DocumentError> {
            use serde_json::Value as Json;

            match self {
                Self::Null => Ok(Json::Null),
                Self::Bool(value) => Ok(Json::Bool(*value)),
                Self::Integer(value) => Ok(Json::Number((*value).into())),
                Self::Unsigned(value) => Ok(Json::Number((*value).into())),
                Self::Float(value) => match serde_json::Number::from_f64(*value) {
                    Some(value) => Ok(Json::Number(value)),
                    None if allow_non_finite => {
                        Ok(Json::String(super::non_finite_spelling(*value).to_owned()))
                    }
                    None => Err(DocumentError::NonFiniteNumber {
                        path: crate::document::join_path(path),
                    }),
                },
                Self::Number(text) => serde_json::from_str::<Json>(text)
                    .ok()
                    .filter(Json::is_number)
                    .ok_or_else(|| {
                        DocumentError::unsupported("json", "serialize", "invalid number literal")
                    }),
                Self::String(value) => Ok(Json::String(value.clone())),
                Self::Array(values) => {
                    let mut output = Vec::with_capacity(values.len());
                    for (index, value) in values.iter().enumerate() {
                        path.push(index.to_string());
                        output.push(value.project_output(allow_non_finite, path)?);
                        path.pop();
                    }
                    Ok(Json::Array(output))
                }
                Self::Object(values) => {
                    let mut output = serde_json::Map::new();
                    for (key, value) in values {
                        path.push(key.clone());
                        output.insert(key.clone(), value.project_output(allow_non_finite, path)?);
                        path.pop();
                    }
                    Ok(Json::Object(output))
                }
            }
        }
    }

    impl TryFrom<Value> for serde_json::Value {
        type Error = DocumentError;

        fn try_from(value: Value) -> Result<Self, Self::Error> {
            Self::try_from(&value)
        }
    }
}

impl Value {
    /// Exact decimal components of a finite number as (negative, digits, exponent).
    /// Its value is the signed coefficient times ten to the exponent. Nonzero
    /// coefficients have no leading or trailing zeros. Floats use the shortest
    /// round-trip decimal, as in numeric equality.
    #[must_use]
    pub fn decimal_parts(&self) -> Option<(bool, String, i128)> {
        match self {
            Self::Float(n) => decimal_value(&format!("{n:e}")),
            n if n.is_integer() || n.is_float() => decimal_value(&n.to_string()),
            _ => None,
        }
    }

    /// Whether two trees hold the same logical values.
    ///
    /// `==` compares representations, so a number read from JSON as its literal
    /// and the same number read from TOML as an `f64` differ. This compares the
    /// decimals exactly instead: no precision is forgiven, only spelling.
    #[must_use]
    pub fn equivalent(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Array(left), Value::Array(right)) => {
                left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.equivalent(b))
            }
            (Value::Object(left), Value::Object(right)) => {
                left.len() == right.len()
                    && left.iter().all(|(key, value)| {
                        right.get(key).is_some_and(|other| value.equivalent(other))
                    })
            }
            (Value::Float(a), Value::Float(b)) => a == b || (a.is_nan() && b.is_nan()),
            (Value::Number(a), Value::Number(b)) if a == b => true,
            // Compare round-trip decimal representations exactly, including exponents.
            (a, b) if (a.is_integer() || a.is_float()) && (b.is_integer() || b.is_float()) => {
                let left = a.decimal_parts();
                left.is_some() && left == b.decimal_parts()
            }
            _ => self == other,
        }
    }
}

fn decimal_value(text: &str) -> Option<(bool, String, i128)> {
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i128>().ok()?),
        None => (text, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some((false, "0".to_owned(), 0));
    }
    let significant = digits.trim_end_matches('0');
    let scale = exponent
        .checked_add((digits.len() - significant.len()) as i128)?
        .checked_sub(fraction.len() as i128)?;
    Some((negative, significant.into(), scale))
}

#[cfg(test)]
mod tests {
    use super::Value;
    use std::collections::BTreeMap;

    #[test]
    fn value_kind_names_are_stable() {
        let cases = [
            (Value::Null, "null"),
            (Value::Bool(true), "boolean"),
            (Value::Integer(-1), "number"),
            (Value::Unsigned(1), "number"),
            (Value::Float(1.5), "number"),
            (Value::Number("1e1000".to_string()), "number"),
            (Value::String("value".to_string()), "string"),
            (Value::Array(Vec::new()), "array"),
            (Value::Object(BTreeMap::new()), "object"),
        ];

        for (value, expected) in cases {
            assert_eq!(value.kind_name(), expected);
        }
    }

    #[test]
    fn json_conversion_rejects_non_finite_float() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let error = serde_json::Value::try_from(Value::Float(value))
                .expect_err("non-finite float must fail");
            assert_eq!(error.code(), "document_non_finite_number");
            assert!(error.to_string().contains("non-finite"));
        }
    }

    #[test]
    fn serde_rejects_non_finite_float_instead_of_emitting_null() {
        let error =
            serde_json::to_string(&Value::Float(f64::NAN)).expect_err("non-finite float must fail");
        assert!(error.to_string().contains("non-finite"));
    }
}
