//! In-process AFDATA naming and serialized-output checks.

use crate::document::PathStep;
use crate::formatting::json_string;
use crate::lint_input::{Visitor, join_pointer, parse_json_number_text, walk};
use crate::names::Names;
use crate::slug_value::portable_slug_violation;
use crate::suffix::{ValueType, declared_value};
use crate::violation::Violation;
use crate::{
    is_valid_bcp47, is_valid_rfc3339, is_valid_rfc3339_date, is_valid_rfc3339_time,
    normalize_utc_offset,
};
use serde_json::{Number, Value};
use std::fmt;

/// The largest integer every JSON reader keeps exact, 2^53 - 1.
pub(crate) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Describes the input to contract validation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LintOptions {
    untyped_text_scalars: bool,
    schema_properties: bool,
    names: Names,
}

impl LintOptions {
    /// Typed runtime data, including ordinary fields named `properties`.
    pub const fn new() -> Self {
        Self {
            untyped_text_scalars: false,
            schema_properties: false,
            names: Names::new(),
        }
    }

    /// Treat data scalars as untyped text (for dotenv and INI).
    pub const fn untyped_text_scalars(mut self, untyped_text_scalars: bool) -> Self {
        self.untyped_text_scalars = untyped_text_scalars;
        self
    }

    /// Interpret property declarations in a schema or API description.
    pub const fn schema_properties(mut self, schema_properties: bool) -> Self {
        self.schema_properties = schema_properties;
        self
    }

    /// Read names as `names` says: a listed name is judged as if it had the
    /// suffix, and none inside a foreign region is judged at all. An integer
    /// that not every JSON reader keeps exact is reported wherever it is.
    #[must_use]
    pub fn names(mut self, names: Names) -> Self {
        self.names = names;
        self
    }

    /// What a name declares: the caller's word for it, then its suffix.
    fn declared_value(&self, name: &str) -> Option<ValueType> {
        if self.names.is_secret(name) {
            Some(ValueType::Any)
        } else if self.names.is_listed_url(name) {
            Some(ValueType::Url)
        } else {
            declared_value(name)
        }
    }
}

/// Lint an actual serialized JSON value in-process.
pub fn lint_value(value: &Value, options: &LintOptions) -> Vec<Violation> {
    lint_value_with_key(value, None, options)
}

/// Lint a field value supplied separately from its key, as in a model update.
/// JSON pointers in violations, and foreign routes in `options`, are relative to
/// the supplied value.
pub fn lint_field_value(key: &str, value: &Value, options: &LintOptions) -> Vec<Violation> {
    lint_value_with_key(value, Some(key), options)
}

/// What the names on `route`, and those inside `value`, declare that writing
/// `value` there would break. An editor asks this before it writes.
///
/// `present` is how many leading steps of the route lead to a node that is
/// there already. What such a node breaks by being there is not this write's
/// doing and is left out; a node the write would create on the way is not.
///
/// Only names are judged. An integer that some JSON readers round is reported
/// where a name says that it counts whole units, and nowhere else.
///
/// Pointers start at the root of the document. A route does not say which
/// element of an array it enters, so each is written as `0`.
pub fn lint_written_value(
    route: &[PathStep],
    present: usize,
    value: &Value,
    options: &LintOptions,
) -> Vec<Violation> {
    let judge = |steps: &[PathStep], value: Value| {
        let whole = steps.iter().rev().fold(value, |inner, step| match step {
            PathStep::Field(name) => Value::Object([(name.clone(), inner)].into_iter().collect()),
            PathStep::Element => Value::Array(vec![inner]),
        });
        run_checks(&whole, None, options, true)
    };
    // Null breaks nothing, so this is what stands without the write.
    let created = route.len().min(present + 1);
    let standing = judge(&route[..created], Value::Null);
    let mut violations = judge(route, value.clone());
    violations.retain(|violation| !standing.contains(violation));
    violations
}

fn lint_value_with_key(value: &Value, key: Option<&str>, options: &LintOptions) -> Vec<Violation> {
    run_checks(value, key, options, false)
}

fn run_checks(
    value: &Value,
    key: Option<&str>,
    options: &LintOptions,
    names_only: bool,
) -> Vec<Violation> {
    let mut checks = ContractChecks {
        options,
        names_only,
        violations: Vec::new(),
    };
    walk(
        &mut checks,
        value,
        key,
        "",
        options.schema_properties,
        &options.names.regions(),
    );
    checks.violations
}

struct ContractChecks<'a> {
    options: &'a LintOptions,
    /// Judge an integer literal under an integer name by that name, and any
    /// other not at all.
    names_only: bool,
    violations: Vec<Violation>,
}

impl Visitor for ContractChecks<'_> {
    fn is_secret(&self, name: &str) -> bool {
        self.options.names.is_secret(name)
    }

    fn field(&mut self, key: &str, value: &Value, pointer: &str) {
        lint_suffix_type(
            key,
            value,
            pointer,
            self.options,
            self.names_only,
            &mut self.violations,
        );
    }

    fn number(&mut self, number: &Number, pointer: &str) {
        if !self.names_only
            && crate::formatting::number_is_integer_literal(number)
            && !number
                .as_i64()
                .is_some_and(|n| n.unsigned_abs() <= MAX_SAFE_INTEGER)
        {
            self.violations.push(Violation::new(
                "unsafe_integer",
                pointer,
                "integer exceeds JavaScript safe integer range ±(2^53-1)",
            ));
        }
    }

    fn literal(&mut self, name: &str, value: &Value, pointer: &str) {
        if self.is_secret(name) && !is_redacted_secret_literal(value) {
            self.violations.push(Violation::new(
                "secret_schema_value_exposed",
                pointer,
                format!(
                    "schema property {} exposes a secret literal",
                    json_string(name)
                ),
            ));
        }
        self.field(name, value, pointer);
    }

    fn property(&mut self, name: &str, schema: &Value, pointer: &str) {
        lint_schema_suffix_type(name, schema, pointer, self.options, &mut self.violations);
    }
}

/// Return all contract violations in typed runtime data.
pub fn assert_no_lint_violations(value: &Value) -> Result<(), Vec<Violation>> {
    let violations = lint_value(value, &LintOptions::default());
    violations.is_empty().then_some(()).ok_or(violations)
}

/// Failure from [`assert_redaction_canary_absent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RedactionCanaryError {
    EmptyCanary,
    /// The canary is present in the output or in one of its decoded layers.
    Exposed,
    /// Layered encoding was still changing when the decoding budget ran out,
    /// so absence could not be shown. A failure, but not a confirmed leak.
    InspectionLimitExceeded,
}

impl fmt::Display for RedactionCanaryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyCanary => formatter.write_str("redaction canary must not be empty"),
            Self::Exposed => formatter.write_str("redaction canary remains in serialized output"),
            Self::InspectionLimitExceeded => formatter.write_str(
                "serialized output is still encoded after the inspection limit; canary absence is unproven",
            ),
        }
    }
}

impl std::error::Error for RedactionCanaryError {}

/// Verify that a unique test canary is absent from final serialized output.
///
/// Pass the string returned by [`crate::render`] or an HTTP/body serializer,
/// not the pre-redaction input value.
///
/// Every renderer escapes a string before it reaches the stream, so a canary
/// can be present verbatim yet unfindable by a raw substring search: a PEM key
/// carries newlines, a password may carry `"`, a Windows path carries `\`, and
/// a canary inside a `_url` value is percent-encoded. This checks the raw text
/// *and* decoded copies until no escapes change, so nested URL encoding and
/// serialization escapes cannot hide a leak. Decoding the haystack rather than
/// enumerating the escaped spellings of the canary keeps the check from
/// drifting when a renderer changes, and biases it the safe way: an over-eager
/// decode can only raise a false alarm, never pass a real leak. Inspection is
/// bounded to 64 decoding passes; encoding that still changes at that bound
/// fails closed as [`RedactionCanaryError::InspectionLimitExceeded`].
pub fn assert_redaction_canary_absent(
    serialized: &str,
    canary: &str,
) -> Result<(), RedactionCanaryError> {
    if canary.is_empty() {
        return Err(RedactionCanaryError::EmptyCanary);
    }
    let mut current = std::borrow::Cow::Borrowed(serialized);
    // Deep percent chains otherwise remove only two bytes per full scan,
    // making a small encoded prefix plus a large body quadratic to inspect.
    for _ in 0..64 {
        if current.contains(canary) {
            return Err(RedactionCanaryError::Exposed);
        }
        let decoded = decode_output_escapes(&current);
        if decoded == current {
            return Ok(());
        }
        current = std::borrow::Cow::Owned(decoded);
    }
    Err(RedactionCanaryError::InspectionLimitExceeded)
}

/// Undo every escape AFDATA output can introduce: JSON and YAML string escapes,
/// and percent-encoding inside a URL.
///
/// Only used to widen the canary search, so an unrecognized escape is left
/// alone rather than guessed at.
fn decode_output_escapes(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => match decode_backslash_escape(&bytes[index + 1..]) {
                Some((decoded, consumed)) => {
                    out.extend_from_slice(decoded.as_bytes());
                    index += 1 + consumed;
                }
                None => {
                    out.push(bytes[index]);
                    index += 1;
                }
            },
            b'%' => match percent_byte(&bytes[index + 1..]) {
                Some(byte) => {
                    out.push(byte);
                    index += 3;
                }
                None => {
                    out.push(bytes[index]);
                    index += 1;
                }
            },
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Decode one escape body (the bytes after a `\`), returning it with the number
/// of bytes consumed.
fn decode_backslash_escape(rest: &[u8]) -> Option<(String, usize)> {
    let simple = |character: char| Some((character.to_string(), 1));
    match *rest.first()? {
        b'n' => simple('\n'),
        b'r' => simple('\r'),
        b't' => simple('\t'),
        b'b' => simple('\u{0008}'),
        b'f' => simple('\u{000c}'),
        b'v' => simple('\u{000b}'),
        b'0' => simple('\0'),
        b'\\' => simple('\\'),
        b'"' => simple('"'),
        b'/' => simple('/'),
        b'u' => {
            let first = hex4(rest.get(1..)?)?;
            // A non-BMP character is escaped as a surrogate pair; decoding the
            // halves separately would lose the character entirely.
            if (0xd800..0xdc00).contains(&first) {
                let low = rest
                    .get(5..7)
                    .filter(|marker| *marker == b"\\u".as_slice())
                    .and_then(|_| rest.get(7..))
                    .and_then(hex4)
                    .filter(|value| (0xdc00..0xe000).contains(value))?;
                let combined = 0x10000 + ((first - 0xd800) << 10) + (low - 0xdc00);
                return char::from_u32(combined).map(|character| (character.to_string(), 11));
            }
            char::from_u32(first).map(|character| (character.to_string(), 5))
        }
        _ => None,
    }
}

fn hex4(bytes: &[u8]) -> Option<u32> {
    let digits = bytes.get(..4)?;
    std::str::from_utf8(digits)
        .ok()
        .and_then(|text| u32::from_str_radix(text, 16).ok())
}

fn percent_byte(rest: &[u8]) -> Option<u8> {
    let digits = rest.get(..2)?;
    std::str::from_utf8(digits)
        .ok()
        .and_then(|text| u8::from_str_radix(text, 16).ok())
}

/// The JSON types a schema may declare for a value type, and how to name them.
/// `None` where any type will do.
fn schema_contract(declared: ValueType) -> Option<(&'static [&'static str], &'static str)> {
    Some(match declared {
        ValueType::Number => (&["integer", "number"], "a number"),
        ValueType::Integer | ValueType::NonNegativeInteger => (
            &["integer", "string"],
            "an integer or a decimal integer string",
        ),
        ValueType::Url => (
            &["string", "object"],
            "a URL string or a collection of URLs",
        ),
        ValueType::Rfc3339
        | ValueType::Rfc3339Date
        | ValueType::Rfc3339Time
        | ValueType::Bcp47
        | ValueType::Slug
        | ValueType::UtcOffset => (&["string"], "a string"),
        ValueType::Any => return None,
    })
}

fn lint_schema_suffix_type(
    name: &str,
    schema: &Value,
    pointer: &str,
    options: &LintOptions,
    violations: &mut Vec<Violation>,
) {
    let Some((types, description)) = options.declared_value(name).and_then(schema_contract) else {
        return;
    };
    if let Some(at) = incompatible_schema(schema, types, pointer, true) {
        violations.push(Violation::new(
            "suffix_type_mismatch",
            at,
            format!(
                "schema property {} must allow {description}",
                json_string(name)
            ),
        ));
    }
}

// Return the keyword that demonstrates a conflict. Unknown types of referenced
// or unconstrained branches cannot supply evidence of incompatibility.
fn incompatible_schema(
    schema: &Value,
    expected: &[&str],
    pointer: &str,
    allow_array: bool,
) -> Option<String> {
    let object = schema.as_object()?;
    if let Some(ty) = object.get("type") {
        let check = |name: &str| {
            if name == "array" && allow_array {
                return object.get("items").and_then(|items| {
                    incompatible_schema(
                        items,
                        expected,
                        &join_pointer(pointer, "items"),
                        expected.contains(&"object"),
                    )
                });
            }
            if admits_type(expected, name) {
                None
            } else {
                Some(join_pointer(pointer, "type"))
            }
        };
        let conflict = match ty {
            Value::String(name) => check(name),
            Value::Array(types)
                if !types.is_empty()
                    && types.iter().all(|ty| ty.as_str().and_then(check).is_some()) =>
            {
                Some(join_pointer(pointer, "type"))
            }
            _ => None,
        };
        if conflict.is_some() {
            return conflict;
        }
    }
    for keyword in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(branches)) = object.get(keyword) {
            let at = join_pointer(pointer, keyword);
            let mut conflicts = branches.iter().enumerate().map(|(i, branch)| {
                incompatible_schema(branch, expected, &format!("{at}/{i}"), allow_array)
            });
            if keyword == "allOf" {
                if let Some(conflict) = conflicts.find_map(|c| c) {
                    return Some(conflict);
                }
            } else if conflicts.all(|c| c.is_some()) {
                return Some(at);
            }
        }
    }
    None
}

fn is_redacted_secret_literal(value: &Value) -> bool {
    matches!(value, Value::Null) || matches!(value, Value::String(text) if text == "***")
}

/// Whether an untyped text format spells this value as a number.
fn is_numeric(declared: ValueType) -> bool {
    matches!(
        declared,
        ValueType::Number | ValueType::Integer | ValueType::NonNegativeInteger
    )
}

/// What a typed scalar must be, when it is not that already.
fn typed_scalar_requirement(declared: ValueType, value: &Value) -> Option<String> {
    let unless = |holds: bool, requirement: &str| (!holds).then(|| requirement.to_owned());
    // A string suffix reports a wrong type before a wrong spelling.
    let string = |valid: fn(&str) -> bool, requirement: &str| match value.as_str() {
        Some(text) => unless(valid(text), requirement),
        None => Some("must be a string".to_owned()),
    };
    match declared {
        ValueType::Number => unless(value.is_number(), "must be a number"),
        ValueType::Integer => unless(
            is_integer(value),
            "must be an integer or a decimal integer string",
        ),
        ValueType::NonNegativeInteger => unless(
            is_non_negative_integer(value),
            "must be a non-negative integer or a decimal integer string",
        ),
        ValueType::Rfc3339 => string(
            is_valid_rfc3339,
            "must be an RFC 3339 date-time with a mandatory offset (e.g. 2026-02-14T10:30:00Z)",
        ),
        ValueType::Slug => match value.as_str() {
            Some(text) => portable_slug_violation(text)
                .map(|rule| format!("must be a portable slug path segment: {rule}")),
            None => Some("must be a string".to_owned()),
        },
        ValueType::Bcp47 => string(is_valid_bcp47, "must be a well-formed BCP 47 language tag"),
        ValueType::Rfc3339Date => string(
            is_valid_rfc3339_date,
            "must be an RFC 3339 full-date (YYYY-MM-DD)",
        ),
        ValueType::Rfc3339Time => string(
            is_valid_rfc3339_time,
            "must be an RFC 3339 partial-time (HH:MM:SS[.fraction], no Z or offset)",
        ),
        ValueType::UtcOffset => string(
            // Looser spellings are what a program normalizes before it stores one.
            |text| normalize_utc_offset(text).as_deref() == Some(text),
            "must be \"UTC\", or another fixed UTC offset as ±HH:MM",
        ),
        // Both are checked over their whole value, not scalar by scalar.
        ValueType::Any | ValueType::Url => None,
    }
}

fn lint_suffix_type(
    key: &str,
    value: &Value,
    pointer: &str,
    options: &LintOptions,
    names_only: bool,
    violations: &mut Vec<Violation>,
) {
    let Some(declared) = options.declared_value(key) else {
        return;
    };
    let at = |item: Option<usize>| match item {
        Some(index) => format!("{pointer}/{index}"),
        None => pointer.to_owned(),
    };
    violations.extend(
        unmet_requirements(declared, value, options)
            .into_iter()
            .map(|(item, requirement)| {
                Violation::new(
                    "suffix_type_mismatch",
                    at(item),
                    format!("{} {requirement}", json_string(key)),
                )
            }),
    );
    // `number` reports an integer literal wherever it stands, whatever its name.
    violations.extend(
        unportable_integers(declared, value)
            .into_iter()
            .filter(|(_, number)| {
                names_only || !crate::formatting::number_is_integer_literal(number)
            })
            .map(|(item, _)| {
                Violation::new(
                    "unsafe_integer",
                    at(item),
                    format!("{} {PORTABLE_INTEGER}", json_string(key)),
                )
            }),
    );
}

const PORTABLE_INTEGER: &str =
    "must be within ±(2^53-1) as a JSON number, or a decimal integer string";

/// The numbers under an integer suffix whose value is an integer outside the
/// portable range, however they are spelled: the value itself, or elements of
/// an array by index. The name says the number counts whole units, so a
/// spelling with a point or an exponent is no claim to be approximate.
fn unportable_integers(declared: ValueType, value: &Value) -> Vec<(Option<usize>, &Number)> {
    if !matches!(declared, ValueType::Integer | ValueType::NonNegativeInteger) {
        return Vec::new();
    }
    let unportable = |value: &'_ Value| {
        matches!(value, Value::Number(number)
            if number_is_integer(number) && exceeds_portable_range(&number.to_string()))
    };
    match value {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .filter(|(_, item)| unportable(item))
            .filter_map(|(index, item)| Some((Some(index), item.as_number()?)))
            .collect(),
        value if unportable(value) => value
            .as_number()
            .map(|number| (None, number))
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// What `value` must be to fit `declared`, for each part that does not: the
/// value itself, or one element of an array by index.
fn unmet_requirements(
    declared: ValueType,
    value: &Value,
    options: &LintOptions,
) -> Vec<(Option<usize>, String)> {
    if value.is_null() || declared == ValueType::Any {
        return Vec::new();
    }
    if declared == ValueType::Url {
        // Redaction walks a URL-marked collection into its string leaves, so a
        // collection is a shape the convention supports, not a type error. Only
        // the leaves are held to the single-URL rule.
        let requirement = match url_field_violation(value, options) {
            UrlFieldCheck::Ok => return Vec::new(),
            UrlFieldCheck::NotAUrl => "must be a single URL (invalid URL spelling)",
            UrlFieldCheck::NotAString => {
                "must be a URL string, or a collection whose leaves are URL strings"
            }
        };
        return vec![(None, requirement.to_owned())];
    }
    let scalar = |value: &Value| scalar_requirement(declared, value, options.untyped_text_scalars);
    let Some(items) = value.as_array() else {
        return scalar(value)
            .map(|unmet| (None, unmet))
            .into_iter()
            .collect();
    };
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.is_null())
        .filter_map(|(index, item)| {
            let unmet = if item.is_array() {
                Some("array elements must be scalar values".to_owned())
            } else {
                scalar(item)
            };
            Some((Some(index), unmet?))
        })
        .collect()
}

fn scalar_requirement(declared: ValueType, value: &Value, untyped: bool) -> Option<String> {
    if untyped
        && let Some(text) = value.as_str()
        && is_numeric(declared)
    {
        if text.is_empty() {
            return None;
        }
        return match parse_json_number_text(text) {
            Some(number) => typed_scalar_requirement(declared, &number),
            None => Some("must be a decimal numeric text value".to_owned()),
        };
    }
    typed_scalar_requirement(declared, value)
}

/// What `value` must be for the name that carries it, without looking at any
/// name inside the value. `untyped` is for text that stands for any type.
#[cfg(feature = "cli")]
pub(crate) fn unmet_by_name(name: &str, value: &Value, untyped: bool) -> Option<String> {
    let options = LintOptions::new().untyped_text_scalars(untyped);
    let declared = options.declared_value(name)?;
    let unmet = unmet_requirements(declared, value, &options);
    unmet
        .into_iter()
        .next()
        .map(|(_, requirement)| requirement)
        .or_else(|| {
            (!unportable_integers(declared, value).is_empty()).then(|| PORTABLE_INTEGER.to_owned())
        })
}

/// [`unmet_by_name`] for a value given as text, whatever its name declares.
#[cfg(feature = "cli")]
pub(crate) fn unmet_by_text(name: &str, text: &str) -> Option<String> {
    declared_value(name)?;
    unmet_by_name(name, &Value::from(text), true)
}

/// What the name admits, when that excludes every value of JSON type `ty`.
#[cfg(feature = "cli")]
pub(crate) fn type_excluded_by_name(name: &str, ty: &str) -> Option<&'static str> {
    let (types, description) = declared_value(name).and_then(schema_contract)?;
    (!admits_type(types, ty)).then_some(description)
}

/// Whether some value of JSON type `ty` is of a type in `expected`.
fn admits_type(expected: &[&str], ty: &str) -> bool {
    expected.contains(&ty) || (ty == "number" && expected.contains(&"integer"))
}

/// A JSON number holding an integer, or the canonical decimal string of one.
fn is_integer(value: &Value) -> bool {
    match value {
        Value::Number(number) => number_is_integer(number),
        Value::String(text) => is_canonical_decimal_integer(text),
        _ => false,
    }
}

fn is_non_negative_integer(value: &Value) -> bool {
    is_integer(value)
        && match value {
            Value::Number(number) => {
                let text = number.to_string();
                !text.starts_with('-') || decimal_number_is_zero(&text)
            }
            Value::String(text) => !text.starts_with('-'),
            _ => false,
        }
}

/// Whether a JSON number's exact mathematical value is an integer.
///
/// `serde_json/arbitrary_precision` preserves the source decimal, so this
/// handles integral-valued decimals and exponents without rounding through
/// f64, while also accepting integers larger than u128.
fn number_is_integer(number: &Number) -> bool {
    decimal_number_is_integer(&number.to_string())
}

fn decimal_number_is_integer(text: &str) -> bool {
    let (mantissa, scale) = decimal_parts(text);
    if scale >= 0 || decimal_number_is_zero(text) {
        return true;
    }

    let required_trailing_zeroes = scale.unsigned_abs();
    let digit_count = mantissa.bytes().filter(|byte| *byte != b'.').count();
    if required_trailing_zeroes > digit_count as u128 {
        return false;
    }
    mantissa
        .bytes()
        .filter(|byte| *byte != b'.')
        .rev()
        .take(required_trailing_zeroes as usize)
        .all(|byte| byte == b'0')
}

/// The mantissa of an unsigned reading of `text`, and the power of ten its
/// digits, read without the point, are multiplied by.
fn decimal_parts(text: &str) -> (&str, i128) {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let fraction_digits = mantissa
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    let exponent = exponent.parse::<i128>().unwrap_or_else(|_| {
        if exponent.starts_with('-') {
            i128::MIN
        } else {
            i128::MAX
        }
    });
    (
        mantissa,
        exponent.saturating_sub(i128::try_from(fraction_digits).unwrap_or(i128::MAX)),
    )
}

/// Whether the integer `text` spells is outside ±(2^53−1), decided on its
/// digits: a float would round the values next to the bound onto it.
fn exceeds_portable_range(text: &str) -> bool {
    let (mantissa, scale) = decimal_parts(text);
    let digits: Vec<u8> = mantissa
        .bytes()
        .filter(|byte| *byte != b'.')
        .skip_while(|byte| *byte == b'0')
        .collect();
    if digits.is_empty() {
        return false;
    }
    let length = i128::try_from(digits.len())
        .unwrap_or(i128::MAX)
        .saturating_add(scale);
    let bound = MAX_SAFE_INTEGER.to_string();
    // The digits past an integer's end are zeros, so they decide nothing.
    match usize::try_from(length) {
        Ok(length) if length == bound.len() => {
            let padded = digits.into_iter().chain(std::iter::repeat(b'0'));
            padded.take(length).gt(bound.bytes())
        }
        Ok(length) => length > bound.len(),
        Err(_) => length > 0,
    }
}

fn decimal_number_is_zero(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let mantissa = unsigned
        .split_once(['e', 'E'])
        .map_or(unsigned, |(mantissa, _)| mantissa);
    mantissa
        .bytes()
        .filter(|byte| *byte != b'.')
        .all(|byte| byte == b'0')
}

/// `0`, or an optional `-` and digits that do not start with `0`: one spelling
/// per integer, so equal values are equal strings.
fn is_canonical_decimal_integer(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    text == "0"
        || (!digits.is_empty()
            && !digits.starts_with('0')
            && digits.bytes().all(|byte| byte.is_ascii_digit()))
}

/// How a `_url`-marked value compares to the shapes redaction handles.
enum UrlFieldCheck {
    Ok,
    NotAUrl,
    NotAString,
}

/// Redaction gives URL treatment to string leaves and walks collections to
/// reach them, so the linter accepts the same shapes and checks the leaves.
fn url_field_violation(value: &Value, options: &LintOptions) -> UrlFieldCheck {
    match value {
        Value::Null => UrlFieldCheck::Ok,
        Value::String(text) => {
            if crate::redaction::valid_url_field(text) {
                UrlFieldCheck::Ok
            } else {
                UrlFieldCheck::NotAUrl
            }
        }
        Value::Array(items) => first_url_violation(items.iter(), options),
        Value::Object(entries) => first_url_violation(
            entries
                .iter()
                .filter(|(key, _)| !options.names.is_secret(key))
                .map(|(_, value)| value),
            options,
        ),
        _ => UrlFieldCheck::NotAString,
    }
}

fn first_url_violation<'value>(
    values: impl Iterator<Item = &'value Value>,
    options: &LintOptions,
) -> UrlFieldCheck {
    for value in values {
        match url_field_violation(value, options) {
            UrlFieldCheck::Ok => {}
            violation => return violation,
        }
    }
    UrlFieldCheck::Ok
}

#[cfg(test)]
mod tests {
    use super::{
        LintOptions, RedactionCanaryError, assert_no_lint_violations,
        assert_redaction_canary_absent, lint_value,
    };
    use crate::Names;
    use crate::document::PathStep;
    use serde_json::{Value, json};

    #[test]
    fn a_write_answers_for_what_it_breaks_and_nothing_else() {
        let key = |name: &str| PathStep::Field(name.to_owned());
        let broken = |route: &[PathStep], present, value: Value| -> Vec<String> {
            super::lint_written_value(route, present, &value, &LintOptions::new())
                .into_iter()
                .map(|violation| violation.pointer)
                .collect()
        };
        let none: [&str; 0] = [];
        assert_eq!(broken(&[key("a_ms")], 0, json!("5")), ["/a_ms"]);
        assert_eq!(broken(&[key("a_ms")], 0, json!(5)), none);
        assert_eq!(broken(&[key("a_ms")], 0, Value::Null), none);
        // A name inside the value, and an element under a name.
        assert_eq!(broken(&[key("a")], 0, json!({"b_ms": "5"})), ["/a/b_ms"]);
        let element = [key("a_ms"), PathStep::Element];
        assert_eq!(broken(&element, 1, json!("5")), ["/a_ms/0"]);
        let link = [key("a_url"), PathStep::Element];
        assert_eq!(broken(&link, 1, json!("not a url")), ["/a_url"]);
        // An object that was there already is not this write's doing; one it
        // creates is.
        let below = [key("open_hours"), key("monday")];
        assert_eq!(broken(&below, 1, json!("9-17")), none);
        assert_eq!(broken(&below, 0, json!("9-17")), ["/open_hours"]);
        // Only a name that counts whole units bounds an integer.
        let large = || json!(9_007_199_254_740_993_i64);
        assert_eq!(broken(&[key("id")], 0, large()), none);
        assert_eq!(broken(&[key("size_bytes")], 0, large()), ["/size_bytes"]);
        // A foreign name declares nothing.
        let foreign = LintOptions::new().names(Names::new().foreign_at([]));
        assert!(super::lint_written_value(&[key("a_ms")], 0, &json!("5"), &foreign).is_empty());
    }

    #[test]
    fn assertions_return_only_contract_violations() {
        let options = &LintOptions::default();
        let legal = json!({"build": "8165", "rows": "1,200", "timeout": 5});
        assert_no_lint_violations(&legal).unwrap();
        for (key, value) in legal.as_object().unwrap() {
            assert!(super::lint_field_value(key, value, options).is_empty());
        }

        let mixed = json!({"rows": "1,200", "x~/size_bytes": [0, "8 MB"], "when_rfc3339": "today"});
        let violations = assert_no_lint_violations(&mixed).unwrap_err();
        assert_eq!(violations, lint_value(&mixed, options));
        assert_eq!(violations.len(), 2);
        for (pointer, finding) in ["/when_rfc3339", "/x~0~1size_bytes/1"]
            .into_iter()
            .zip(&violations)
        {
            assert_eq!(finding.pointer, pointer);
            assert_eq!(finding.rule_id, "suffix_type_mismatch");
            assert_eq!(
                serde_json::to_value(finding).unwrap(),
                json!({
                    "rule_id": finding.rule_id, "pointer": pointer, "message": finding.message,
                })
            );
        }
        for (value, pointer) in [(json!("8 MB"), ""), (json!([12, "8 MB"]), "/1")] {
            let violations = super::lint_field_value("total_bytes", &value, options);
            assert_eq!(violations.len(), 1);
            assert_eq!(violations[0].pointer, pointer);
        }
    }

    #[test]
    fn only_integer_literals_outside_the_portable_range_fail() {
        let values = serde_json::from_str(
            r#"[-9007199254740991,9007199254740991,-9007199254740992,9007199254740992,9007199254740992.0,1e19,"9007199254740992"]"#,
        ).unwrap();
        let violations = assert_no_lint_violations(&values).unwrap_err();
        assert_eq!(
            violations
                .iter()
                .map(|f| (f.rule_id.as_str(), f.pointer.as_str()))
                .collect::<Vec<_>>(),
            [("unsafe_integer", "/2"), ("unsafe_integer", "/3")]
        );
    }

    #[test]
    fn schema_declarations_and_instances_have_distinct_roles() {
        let schema = &LintOptions::new().schema_properties(true);
        let literal = json!({"properties":{"option_secret":{"default":"canary"}}});
        assert_no_lint_violations(&literal).unwrap();
        let violations = lint_value(&literal, schema);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].pointer, "/properties/option_secret/default");
        assert!(!violations[0].message.contains("canary"));

        let declarations = json!({"properties":{
            "size_bytes":{"type":"number"}, "size_total":{"type":"string"},
            "secret_value":{"example":42}, "LINKS_URL":{"type":["object","array"],"items":{"type":"string"}},
        }});
        assert!(lint_value(&declarations, schema).is_empty());
        assert!(assert_no_lint_violations(&declarations).is_err());
        let nested = json!({"$defs":{"properties":{"properties":{
            "sample":{"default":literal, "example":{"properties":{"size_bytes":{"type":"integer"}}}},
            "bad_ms":{"allOf":[{"type":"array","items":{"type":"string"}}]},
        }}}});
        let errors = lint_value(&nested, schema);
        let pointers: Vec<_> = errors.iter().map(|f| f.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                "/$defs/properties/properties/bad_ms/allOf/0/items/type",
                "/$defs/properties/properties/sample/example/properties/size_bytes"
            ]
        );
    }

    #[test]
    fn schema_const_and_enum_protect_secrets() {
        let options = &LintOptions::new().schema_properties(true);
        let schema = json!({"properties": {
            "api_key_secret": {"type": "string", "const": "sample", "enum": [null, "***", "sample"]}
        }});
        let violations = lint_value(&schema, options);
        assert_eq!(
            violations
                .iter()
                .map(|item| item.pointer.as_str())
                .collect::<Vec<_>>(),
            [
                "/properties/api_key_secret/const",
                "/properties/api_key_secret/enum/2"
            ]
        );
        assert!(
            violations
                .iter()
                .all(|item| item.rule_id == "secret_schema_value_exposed")
        );
        let redacted = json!({"properties": {
            "api_key_secret": {"type": "string", "const": "***", "enum": [null, "***"]}
        }});
        assert!(lint_value(&redacted, options).is_empty());
    }

    fn pointers(value: &Value, options: &LintOptions) -> Vec<String> {
        lint_value(value, options)
            .into_iter()
            .map(|finding| finding.pointer)
            .collect()
    }

    fn route(steps: &[&str]) -> Vec<PathStep> {
        steps
            .iter()
            .map(|step| match *step {
                "-" => PathStep::Element,
                name => PathStep::Field(name.to_owned()),
            })
            .collect()
    }

    /// A region's own key is the value's; the names inside are not. What a
    /// JSON reader keeps exact has nothing to do with either.
    #[test]
    fn listed_names_are_judged_as_their_suffix_would_be() {
        let options = || {
            LintOptions::new().names(
                Names::new()
                    .secret_names(["password", "uptime_ms"])
                    .url_names(["relays"]),
            )
        };
        let data = json!({
            "relays": ["wss://relay.example", "not a url"],
            "relay": "not a url",
            "uptime_ms": "opaque",
        });
        assert_eq!(pointers(&data, &options()), ["/relays"]);
        let schema = json!({"properties": {
            "password": {"type": "string", "default": "hunter2", "examples": ["***", "pw"]},
            "relays": {"type": "integer"},
        }});
        assert_eq!(
            pointers(&schema, &options().schema_properties(true)),
            [
                "/properties/password/default",
                "/properties/password/examples/1",
                "/properties/relays/type",
            ]
        );
        // Matching is exact.
        assert!(pointers(&json!({"Relays": "not a url"}), &options()).is_empty());
    }

    #[test]
    fn names_inside_a_foreign_region_declare_nothing() {
        let value = json!({
            "wait_ms": "soon",
            "rows": [
                {"age_ms": "3 days", "id": 9_007_199_254_740_993_i64},
                {"nested": {"when_rfc3339": "today"}},
            ],
            "rows_bytes": {"size_bytes": 1},
        });
        assert_eq!(
            pointers(
                &value,
                &LintOptions::new().names(
                    Names::new()
                        .foreign_at(route(&["rows", "-"]))
                        .foreign_at(route(&["rows_bytes"]))
                        .foreign_at(route(&["absent"]))
                )
            ),
            ["/rows/0/id", "/rows_bytes", "/wait_ms"]
        );
        let options = LintOptions::new().names(Names::new().foreign_at([]));
        assert_eq!(pointers(&value, &options), ["/rows/0/id"]);
        // Beside a value supplied with its key, the key is not in the region.
        assert_eq!(
            super::lint_field_value("wait_ms", &json!("soon"), &options).len(),
            1
        );
    }

    #[test]
    fn a_foreign_region_covers_schema_properties_it_holds() {
        let schema = json!({"properties": {
            "wait_ms": {"type": "string"},
            "row": {"properties": {
                "age_ms": {"type": "string", "default": "3 days"},
                "key_secret": {"default": "sample"},
                "id": {"default": 9_007_199_254_740_993_i64},
            }},
            "token_secret": {"default": "sample"},
        }});
        let options = LintOptions::new().schema_properties(true);
        assert_eq!(
            pointers(
                &schema,
                &options.clone().names(
                    Names::new()
                        .foreign_at(route(&["properties", "row"]))
                        .foreign_at(route(&["properties", "token_secret"]))
                )
            ),
            [
                "/properties/row/properties/id/default",
                "/properties/token_secret/default",
                "/properties/wait_ms/type",
            ]
        );
        assert_eq!(
            pointers(
                &schema,
                &options.names(Names::new().foreign_at(route(&["properties"])))
            ),
            ["/properties/row/properties/id/default"]
        );
    }

    #[test]
    fn untyped_input_applies_to_data_inside_schema_documents() {
        let options = &LintOptions::new()
            .schema_properties(true)
            .untyped_text_scalars(true);
        let value = json!({"properties": {
            "bad_ms": {"type":"string"},
            "retry_ms": ["5000", "", null, "5s"],
            "size_bytes": {"example":"1024"},
            "sample": {"example":{"properties":{"size_bytes":"1024"}}},
        }});
        let errors = lint_value(&value, options);
        assert_eq!(
            errors
                .iter()
                .map(|f| f.pointer.as_str())
                .collect::<Vec<_>>(),
            ["/properties/bad_ms/type", "/properties/retry_ms/3"]
        );
    }

    #[test]
    fn url_shape_matches_redaction_at_collection_leaves() {
        let good =
            json!({"links_url":[{"token_secret":42, "next":"/cb"}, " https://example.org/ "]});
        assert_no_lint_violations(&good).unwrap();
        for bad in [
            "prefix=https://host/",
            "user@host",
            "two paths",
            "https://a\u{000b}b",
        ] {
            assert!(assert_no_lint_violations(&json!({"links_url":[bad]})).is_err());
        }
    }

    #[test]
    fn integer_suffixes_accept_integral_decimals_and_signed_currency() {
        let value: Value = serde_json::from_str(
            r#"{
                "price_usd_cents": -1,
                "refund_eur_cents": -3.0,
                "size_bytes": 3.0,
                "created_epoch_ms": 3e0
            }"#,
        )
        .unwrap_or_else(|error| panic!("{error}"));

        assert!(lint_value(&value, &LintOptions::default()).is_empty());
    }

    /// Beside [`only_integer_literals_outside_the_portable_range_fail`]: under
    /// a name that declares an integer, the value counts and not its spelling.
    #[test]
    fn an_integer_suffix_holds_every_spelling_to_the_portable_range() {
        let rules = |text: &str| -> Vec<(String, String)> {
            let value: Value =
                serde_json::from_str(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            lint_value(&value, &LintOptions::default())
                .into_iter()
                .map(|violation| (violation.rule_id, violation.pointer))
                .collect()
        };
        for number in [
            "9007199254740992",
            "9007199254740992.0",
            "9007199254740993.0",
            "9.007199254740992e15",
            "90071992547409920e-1",
            "1e16",
            "1E+16",
            "1e99999999999999999999999999999999999999999999",
        ] {
            assert_eq!(
                rules(&format!(r#"{{"size_bytes":{number}}}"#)),
                [("unsafe_integer".to_owned(), "/size_bytes".to_owned())],
                "{number}"
            );
        }
        for number in [
            "9007199254740991.0",
            "9.007199254740991e15",
            "1e15",
            "0e99999999999999999999999999999999999999999999",
            r#""10000000000000000""#,
        ] {
            assert!(
                rules(&format!(r#"{{"size_bytes":{number}}}"#)).is_empty(),
                "{number}"
            );
        }
        assert_eq!(
            rules(r#"{"seen_epoch_ns":[1, null, -1.7e18]}"#),
            [("unsafe_integer".to_owned(), "/seen_epoch_ns/2".to_owned())]
        );
        // A measurement may be fractional, so its float is a float.
        assert!(rules(r#"{"uptime_ms":1e16,"ratio":1e16}"#).is_empty());
    }

    #[test]
    fn integer_suffixes_reject_fractional_values_and_negative_bytes() {
        let value: Value = serde_json::from_str(
            r#"{
                "price_usd_cents": 3.5,
                "size_bytes": -1
            }"#,
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let violations = lint_value(&value, &LintOptions::default());

        assert_eq!(
            violations
                .iter()
                .filter(|finding| finding.rule_id == "suffix_type_mismatch")
                .count(),
            2
        );
    }

    #[test]
    fn unsafe_integer_finds_values_beyond_u128() {
        let value: Value =
            serde_json::from_str(r#"{"huge_count":340282366920938463463374607431768211456}"#)
                .unwrap_or_else(|error| panic!("{error}"));
        let violations = lint_value(&value, &LintOptions::default());

        assert!(
            violations
                .iter()
                .any(|finding| finding.rule_id == "unsafe_integer"),
            "{violations:?}"
        );
    }

    #[test]
    fn assertion_helpers_cover_lint_and_redaction() {
        let event = json!({
            "kind": "result",
            "result": {"code": "ready"}
        });
        assert!(assert_no_lint_violations(&event).is_ok());
        assert!(assert_redaction_canary_absent("{\"secret\":\"***\"}", "canary-42").is_ok());
        assert_eq!(
            assert_redaction_canary_absent("contains canary-42", "canary-42"),
            Err(RedactionCanaryError::Exposed)
        );
    }

    /// A canary is only useful if escaping cannot hide it. Every case here is a
    /// canary sitting verbatim in the output while a raw substring search
    /// misses it, which is how a leak used to pass this assertion.
    #[test]
    fn redaction_canary_survives_every_output_escape() {
        for (label, canary) in [
            (
                "pem newlines",
                "-----BEGIN KEY-----\nabc\n-----END KEY-----",
            ),
            ("double quote", "p@ss\"word"),
            ("backslash path", "C:\\Users\\me\\key"),
            ("tab", "a\tb"),
            ("non-bmp", "k\u{1f511}ey"),
        ] {
            let rendered = crate::render(
                &json!({ "note": canary }),
                crate::OutputFormat::Json,
                &crate::Redactor::new(),
            );
            assert!(
                rendered.contains("note"),
                "{label}: expected the field to survive rendering"
            );
            assert_eq!(
                assert_redaction_canary_absent(&rendered, canary),
                Err(RedactionCanaryError::Exposed),
                "{label}: escaped canary must still be reported, output was {rendered}"
            );
        }
    }

    /// The percent-encoded spelling counts too: a canary can reach the stream
    /// through a URL without ever appearing literally.
    #[test]
    fn redaction_canary_is_found_percent_encoded() {
        assert_eq!(
            assert_redaction_canary_absent("{\"note\":\"https://h/p?q=a%20b%20c\"}", "a b c"),
            Err(RedactionCanaryError::Exposed)
        );
    }

    #[test]
    fn redaction_canary_is_found_through_nested_and_mixed_encoding() {
        for serialized in [
            r#"{"note":"https://h/?next=https%3A%2F%2Fb%2F%3Fq%3D%2573ecret"}"#,
            r#"{"note":"\u002573ecret"}"#,
            r#"{"note":"%5Cu0073ecret"}"#,
            r#"{"note":"%255CuD83D%255CuDD11"}"#,
        ] {
            let canary = if serialized.contains("D83D") {
                "🔑"
            } else {
                "secret"
            };
            assert_eq!(
                assert_redaction_canary_absent(serialized, canary),
                Err(RedactionCanaryError::Exposed),
                "encoded output must still report the canary: {serialized}"
            );
        }
        assert_eq!(
            assert_redaction_canary_absent("%25not-a-canary", "secret"),
            Ok(())
        );
    }

    #[test]
    fn redaction_canary_inspection_fails_closed_on_excessive_encoding_depth() {
        let ordinary = format!("%{}73afe", "25".repeat(15));
        assert_eq!(assert_redaction_canary_absent(&ordinary, "secret"), Ok(()));
        // No canary is present, but inspection may not silently pass an output
        // whose encoding cannot settle inside its fixed work budget.
        let deep = format!("%{}73afe{}", "25".repeat(1000), "x".repeat(4096));
        assert_eq!(
            assert_redaction_canary_absent(&deep, "secret"),
            Err(RedactionCanaryError::InspectionLimitExceeded)
        );
    }

    /// The widened search must not cry wolf: a genuinely redacted secret
    /// reports clean in every format, whatever characters it contained.
    #[test]
    fn redaction_canary_stays_quiet_when_the_value_was_redacted() {
        for canary in [
            "-----BEGIN KEY-----\nabc\n-----END KEY-----",
            "p@ss\"word",
            "C:\\Users\\me\\key",
            "k\u{1f511}ey",
        ] {
            for format in [
                crate::OutputFormat::Json,
                crate::OutputFormat::Yaml,
                crate::OutputFormat::Plain,
            ] {
                let rendered = crate::render(
                    &json!({ "note_secret": canary }),
                    format,
                    &crate::Redactor::new(),
                );
                assert_eq!(
                    assert_redaction_canary_absent(&rendered, canary),
                    Ok(()),
                    "redacted output must not report a leak, output was {rendered}"
                );
            }
        }
    }
}
