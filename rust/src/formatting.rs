use crate::document::{Value as DocumentValue, non_finite_spelling};
use crate::output::OutputFormat;
use crate::redaction::{OutputOptions, PlainStyle, REDACTED_MARKER};
use serde_json::Value;

/// Render a value as a string in the given format with the given options.
///
/// The single `value × format × options → String` entry point. JSON and YAML
/// are structure-preserving and ignore [`PlainStyle`]; plain honors it. All
/// three redact through `options.redaction` before rendering.
pub fn render(value: &Value, format: OutputFormat, options: &OutputOptions) -> String {
    match format {
        OutputFormat::Json => serialize_json_output(&options.redaction.value(value)),
        OutputFormat::Yaml => render_yaml(value, options),
        OutputFormat::Plain => render_plain(value, options),
    }
}

pub(crate) fn serialize_json_output(value: &Value) -> String {
    match serde_json::to_string(value) {
        Ok(s) => s,
        Err(err) => serde_json::json!({
            "error": "output_json_failed",
            "detail": err.to_string(),
        })
        .to_string(),
    }
}

/// Format as multi-line YAML with the given output options.
///
/// YAML output ignores [`PlainStyle`] and always preserves original keys and values after
/// redaction, the same structure-preserving semantics as JSON.
pub(crate) fn render_yaml(value: &Value, output_options: &OutputOptions) -> String {
    render_yaml_value(&output_options.redaction.value(value), None)
}

pub(crate) fn render_yaml_value(value: &Value, original: Option<&DocumentValue>) -> String {
    let mut lines = vec!["---".to_string()];
    render_yaml_raw(value, original, 0, &mut lines);
    lines.join("\n")
}

/// Format as single-line logfmt with the given output options.
pub(crate) fn render_plain(value: &Value, output_options: &OutputOptions) -> String {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let v = output_options.redaction.value(value);
    if !v.is_object() {
        return escape_plain_text(&plain_scalar(&v), false);
    }
    match output_options.style {
        PlainStyle::Readable => collect_plain_pairs(&v, "", &mut pairs),
        PlainStyle::Raw => collect_plain_pairs_raw(&v, "", &mut pairs),
    }
    if pairs.is_empty() {
        return "{}".to_string();
    }
    pairs.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    pairs
        .into_iter()
        .map(|(k, v)| format!("{}={}", quote_logfmt_key(&k), quote_logfmt_value(&v)))
        .collect::<Vec<_>>()
        .join(" ")
}

// ═══════════════════════════════════════════
// Suffix Processing
// ═══════════════════════════════════════════

fn strip_suffix_ci(key: &str, suffix_lower: &str) -> Option<String> {
    crate::suffix::strip_suffix(key, suffix_lower).map(str::to_owned)
}

/// Extract currency code from `_{code}_cents` / `_{CODE}_CENTS` pattern.
fn try_strip_generic_cents(key: &str) -> Option<(String, String)> {
    let code = extract_currency_code(key)?;
    let suffix_len = code.len() + "_cents".len() + 1; // _{code}_cents
    let stripped = &key[..key.len() - suffix_len];
    if stripped.is_empty() {
        return None;
    }
    Some((stripped.to_string(), code.to_string()))
}

/// Extract currency code from `_{code}_micro` / `_{CODE}_MICRO` pattern.
fn try_strip_generic_micro(key: &str) -> Option<(String, String)> {
    let code = crate::suffix::currency_code(key, "_micro")?;
    let suffix_len = code.len() + "_micro".len() + 1; // _{code}_micro
    let stripped = &key[..key.len() - suffix_len];
    if stripped.is_empty() {
        return None;
    }
    Some((stripped.to_string(), code.to_string()))
}

/// Accept an integer value, including an integral-valued float (`3.0` → `3`).
/// Non-integral floats and out-of-range values return `None`. This keeps the
/// four language implementations consistent: JS/TS cannot distinguish `3` from
/// `3.0` after JSON parsing, so the value's integrality — not its lexical form —
/// decides whether an integer-required suffix applies.
fn as_int(value: &Value) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        return Some(i);
    }
    if value.is_u64() {
        return value.as_u64()?.try_into().ok();
    }
    // An integer literal that neither `as_i64` nor `as_u64` accepted is out of
    // i64 range. Converting `i64::MIN - 1` through f64 would round it back into
    // range, formatting a plausible but wrong amount on a money field. The
    // positive side is already refused by the `is_u64` check above. Floating
    // literals below are also checked on their exact decimal digits.
    if let Value::Number(number) = value
        && number_is_integer_literal(number)
    {
        return None;
    }
    let Value::Number(number) = value else {
        return None;
    };
    integral_float_text(&number.to_string())?.parse().ok()
}

/// Whether the producer wrote this number as an integer literal.
///
/// Shared with the linter: both need to tell "the author wrote an integer" from
/// "the value happens to be integral", and they must not answer it differently.
pub(crate) fn number_is_integer_literal(number: &serde_json::Number) -> bool {
    !number.to_string().contains(['.', 'e', 'E'])
}

/// Like [`as_int`] but for non-negative integers (rejects negatives).
fn as_uint(value: &Value) -> Option<u64> {
    if let Some(u) = value.as_u64() {
        return Some(u);
    }
    if value.as_i64() == Some(0) {
        return Some(0);
    }
    if let Value::Number(number) = value
        && number_is_integer_literal(number)
    {
        return None;
    }
    let Value::Number(number) = value else {
        return None;
    };
    let integer = integral_float_text(&number.to_string())?;
    if integer == "-0" {
        return Some(0);
    }
    integer.parse().ok()
}

/// The exact digits of an integer-valued number or decimal integer string, of
/// any magnitude. Bitcoin amounts and `_epoch_ns` only append a unit or
/// divide, so unlike money suffixes they are not bounded by `i64`: an integer
/// literal keeps its digits, and a float literal counts when its value is an
/// integer below 1e21 (the canonical number form's integer range). A numeric
/// `-0` is zero.
fn integer_text(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => {
            let literal = number.to_string();
            let integer = if number_is_integer_literal(number) {
                literal
            } else {
                integral_float_text(&literal)?
            };
            Some(if integer == "-0" { "0".into() } else { integer })
        }
        Value::String(s) if is_decimal_integer_string(s) => Some(s.clone()),
        _ => None,
    }
}

fn is_decimal_integer_string(s: &str) -> bool {
    let digits = s.trim_prefix('-');
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Floor-divide an integer nanosecond count of any size to milliseconds.
/// `i128` spans ±1.7e38 ns, far beyond the RFC 3339 year range, so a count it
/// cannot hold is out of range for the same reason a smaller one can be.
fn epoch_ns_to_ms(value: &Value) -> Option<i64> {
    let ns = integer_text(value)?.parse::<i128>().ok()?;
    ns.div_euclid(1_000_000).try_into().ok()
}

/// Try suffix-driven processing. Returns `Some((stripped_key, formatted_value))`
/// when the suffix matches and the type is valid; `None` for no match or a type
/// mismatch.
fn try_process_field(key: &str, value: &Value) -> Option<(String, String)> {
    // Group 1: compound timestamp suffixes
    if let Some(stripped) = strip_suffix_ci(key, "_epoch_ms") {
        return as_int(value)
            .and_then(|ms| format_rfc3339_ms(ms).map(|formatted| (stripped, formatted)));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_epoch_s") {
        return as_int(value)
            .and_then(|s| s.checked_mul(1000))
            .and_then(|ms| format_rfc3339_ms(ms).map(|formatted| (stripped, formatted)));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_epoch_ns") {
        return epoch_ns_to_ms(value)
            .and_then(|ms| format_rfc3339_ms(ms).map(|formatted| (stripped, formatted)));
    }

    // Group 2: compound currency suffixes
    if let Some(stripped) = strip_suffix_ci(key, "_usd_cents") {
        return as_int(value).map(|n| {
            let (sign, magnitude) = signed_magnitude(n);
            (
                stripped,
                format!("{sign}${}.{:02}", magnitude / 100, magnitude % 100),
            )
        });
    }
    if let Some(stripped) = strip_suffix_ci(key, "_eur_cents") {
        return as_int(value).map(|n| {
            let (sign, magnitude) = signed_magnitude(n);
            (
                stripped,
                format!("{sign}€{}.{:02}", magnitude / 100, magnitude % 100),
            )
        });
    }
    if let Some((stripped, code)) = try_strip_generic_cents(key) {
        return as_int(value).map(|n| {
            let (sign, magnitude) = signed_magnitude(n);
            (
                stripped,
                format!(
                    "{sign}{}.{:02} {}",
                    magnitude / 100,
                    magnitude % 100,
                    code.to_uppercase()
                ),
            )
        });
    }
    if let Some((stripped, code)) = try_strip_generic_micro(key) {
        return as_int(value).map(|n| {
            let (sign, magnitude) = signed_magnitude(n);
            (
                stripped,
                format!(
                    "{sign}{}.{:06} {}",
                    magnitude / 1_000_000,
                    magnitude % 1_000_000,
                    code.to_uppercase()
                ),
            )
        });
    }

    // Group 3: multi-char suffixes
    if let Some(stripped) = strip_suffix_ci(key, "_rfc3339") {
        return value.as_str().map(|s| (stripped, s.to_string()));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_minutes") {
        return value
            .is_number()
            .then(|| (stripped, format!("{} minutes", number_str(value))));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_hours") {
        return value
            .is_number()
            .then(|| (stripped, format!("{} hours", number_str(value))));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_days") {
        return value
            .is_number()
            .then(|| (stripped, format!("{} days", number_str(value))));
    }

    // Group 4: single-unit suffixes
    if let Some(stripped) = strip_suffix_ci(key, "_msats") {
        return integer_text(value).map(|n| (stripped, format!("{n}msats")));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_sats") {
        return integer_text(value).map(|n| (stripped, format!("{n}sats")));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_bytes") {
        return as_uint(value).map(|n| (stripped, format_bytes_human(n)));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_percent") {
        return value
            .is_number()
            .then(|| (stripped, format!("{}%", number_str(value))));
    }
    // Group 5: short suffixes (last to avoid false positives)
    if let Some(stripped) = strip_suffix_ci(key, "_jpy") {
        return as_int(value).map(|n| {
            let (sign, magnitude) = signed_magnitude(n);
            (
                stripped,
                format!("{sign}¥{}", format_with_commas(magnitude)),
            )
        });
    }
    if let Some(stripped) = strip_suffix_ci(key, "_ns") {
        return value
            .is_number()
            .then(|| (stripped, format!("{}ns", number_str(value))));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_us") {
        return value
            .is_number()
            .then(|| (stripped, format!("{}μs", number_str(value))));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_ms") {
        return format_ms_value(value).map(|v| (stripped, v));
    }
    if let Some(stripped) = strip_suffix_ci(key, "_s") {
        return value
            .is_number()
            .then(|| (stripped, format!("{}s", number_str(value))));
    }

    None
}

/// True when a field already carries the redaction marker, i.e. redaction ran
/// over it and hid the value.
fn is_redacted(value: &Value) -> bool {
    value.as_str() == Some(REDACTED_MARKER)
}

/// Process object fields: strip keys, format values, detect collisions.
fn process_object_fields<'a>(
    map: &'a serde_json::Map<String, Value>,
) -> Vec<(String, &'a Value, Option<String>)> {
    let mut entries: Vec<(String, &'a str, &'a Value, Option<String>)> = Vec::new();
    for (key, value) in map {
        if let Some(stripped) = strip_suffix_ci(key, "_secret") {
            // Dropping `_secret` is the readable half of an actual redaction: the
            // marker has done its job once the value reads `***`. When the value
            // was *not* redacted — policy `Off`, or a field outside `trace` under
            // `TraceOnly` — the suffix is the only thing telling a downstream
            // reader that `api_key_secret=sk-live-xxx` is a credential, so it
            // stays.
            let display_key = if is_redacted(value) {
                stripped
            } else {
                key.clone()
            };
            entries.push((display_key, key.as_str(), value, None));
            continue;
        }
        match try_process_field(key, value) {
            Some((stripped, formatted)) => {
                entries.push((stripped, key.as_str(), value, Some(formatted)));
            }
            None => {
                entries.push((key.clone(), key.as_str(), value, None));
            }
        }
    }

    // Detect collisions
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (stripped, _, _, _) in &entries {
        *counts.entry(stripped.clone()).or_insert(0) += 1;
    }

    // Resolve collisions: revert both key and formatted value
    let mut result: Vec<(String, &'a Value, Option<String>)> = entries
        .into_iter()
        .map(|(stripped, original, value, formatted)| {
            if counts.get(&stripped).copied().unwrap_or(0) > 1 && original != stripped.as_str() {
                (original.to_string(), value, None)
            } else {
                (stripped, value, formatted)
            }
        })
        .collect();

    result.sort_by(|(a, _, _), (b, _, _)| a.encode_utf16().cmp(b.encode_utf16()));
    result
}

// ═══════════════════════════════════════════
// Formatting Helpers
// ═══════════════════════════════════════════

fn number_str(value: &Value) -> String {
    match value {
        Value::Number(n) => format_number(n),
        _ => String::new(),
    }
}

/// Render a JSON number canonically for YAML/plain output: a float literal
/// whose value is an integer below 1e21 in magnitude renders as that integer
/// (`3.0` → `3`, `-0.0` → `-0`, `1.5e2` → `150`); everything else keeps its
/// digits, placed by [`place_decimal_point`]. Go, Python and TypeScript apply
/// the same rule to native floats and to decoded literals alike, so the four
/// implementations stay byte-identical.
///
/// Decided on the literal's text rather than through `f64`, which would round
/// `9007199254740993.0` to `…992`: rendering may change a number's spelling,
/// never its digits.
fn format_number(n: &serde_json::Number) -> String {
    let literal = n.to_string();
    integral_float_text(&literal)
        .or_else(|| place_decimal_point(&literal))
        .unwrap_or_else(|| normalize_exponent(&literal))
}

/// Spell a non-integral float literal with the notation ECMAScript's
/// `Number#toString` picks: positional when the value lies in [1e-6, 1e21),
/// exponent form otherwise. Each runtime's native formatter switches at a
/// different magnitude (ryu below 1e-5, Python and Go below 1e-4, Go also from
/// 1e6), so the choice is made here, on the digits as written. `None` for
/// integer literals and exponents beyond `i64`, which keep their spelling.
fn place_decimal_point(literal: &str) -> Option<String> {
    if !literal.contains(['.', 'e', 'E']) {
        return None;
    }
    let (sign, unsigned) = match literal.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", literal),
    };
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(index) => (&unsigned[..index], &unsigned[index + 1..]),
        None => (unsigned, "0"),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    let leading = digits.bytes().take_while(|digit| *digit == b'0').count();
    let significant = &digits[leading..];
    if significant.is_empty() {
        return None;
    }
    // `point`: how many significant digits precede the decimal point.
    let point = i64::try_from(whole.len())
        .ok()?
        .checked_sub(i64::try_from(leading).ok()?)?
        .checked_add(exponent.parse::<i64>().ok()?)?;
    let text = if (1..=21).contains(&point) {
        let split = usize::try_from(point).ok()?.min(significant.len());
        let (integer, rest) = significant.split_at(split);
        if rest.is_empty() {
            // An integral value at or beyond the point is integral_float_text's.
            return None;
        }
        format!("{integer}.{rest}")
    } else if (-5..=0).contains(&point) {
        let zeros = "0".repeat(usize::try_from(-point).ok()?);
        format!("0.{zeros}{significant}")
    } else {
        let (first, rest) = significant.split_at(1);
        let scale = point.checked_sub(1)?;
        let marker = if scale < 0 { "-" } else { "+" };
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        format!("{first}{rest}e{marker}{}", scale.unsigned_abs())
    };
    Some(format!("{sign}{text}"))
}

/// The exact integer a float literal denotes, when it denotes one below 1e21
/// in magnitude. `None` for integer literals (already canonical), fractional
/// values, and anything at or beyond 1e21, which keeps exponent form.
fn integral_float_text(literal: &str) -> Option<String> {
    if !literal.contains(['.', 'e', 'E']) {
        return None;
    }
    let (negative, unsigned) = match literal.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, literal),
    };
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(index) => (&unsigned[..index], &unsigned[index + 1..]),
        None => (unsigned, "0"),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.bytes().all(|digit| digit == b'0') {
        return Some(if negative { "-0" } else { "0" }.into());
    }
    let exponent = exponent.parse::<i64>().ok()?;
    // Where the decimal point falls in `digits` once the exponent is applied.
    let point = i64::try_from(whole.len()).ok()?.checked_add(exponent)?;
    let split = usize::try_from(point.clamp(0, i64::try_from(digits.len()).ok()?)).ok()?;
    if digits[split..].bytes().any(|digit| digit != b'0') {
        return None;
    }
    let padding = usize::try_from(point)
        .unwrap_or(0)
        .saturating_sub(digits.len());
    let integer = format!("{}{}", &digits[..split], "0".repeat(padding.min(22)));
    let integer = integer.trim_start_matches('0');
    if integer.len() > 21 {
        return None;
    }
    let integer = if integer.is_empty() { "0" } else { integer };
    Some(if negative {
        format!("-{integer}")
    } else {
        integer.to_string()
    })
}

fn normalize_exponent(s: &str) -> String {
    let Some(e) = s.find(['e', 'E']) else {
        return s.to_string();
    };
    let mantissa = &s[..e];
    let mut exp = &s[e + 1..];
    // An unsigned exponent is a positive one: spell it `e+` like every
    // native float formatter, so a decoded literal renders the same.
    let mut sign = "+";
    if exp.starts_with(['+', '-']) {
        sign = &exp[..1];
        exp = &exp[1..];
    }
    let exp = exp.trim_start_matches('0');
    let exp = if exp.is_empty() { "0" } else { exp };
    format!("{mantissa}e{sign}{exp}")
}

/// Format ms as seconds: 3 decimal places, trim trailing zeros, min 1 decimal.
fn format_ms_as_seconds(ms: f64) -> String {
    let formatted = format!("{:.3}", ms / 1000.0);
    let trimmed = formatted.trim_end_matches('0');
    if trimmed.ends_with('.') {
        format!("{trimmed}0s")
    } else {
        format!("{trimmed}s")
    }
}

/// Split a signed integer into its sign text and magnitude.
///
/// Taking the magnitude before dividing keeps currency formatting identical
/// across the four languages: Rust and Go truncate toward zero while Python
/// floors toward negative infinity, so `-499 / 100` does not agree, but
/// `-(499 / 100)` does.
fn signed_magnitude(value: i64) -> (&'static str, u64) {
    if value < 0 {
        ("-", value.unsigned_abs())
    } else {
        ("", value as u64)
    }
}

/// Format `_ms` value: < 1000 → `{n}ms`, >= 1000 → seconds.
fn format_ms_value(value: &Value) -> Option<String> {
    // A decoded literal beyond f64 parses as infinity; it cannot be converted
    // to seconds, so it keeps its raw key and digits as in the other SDKs.
    let n = value.as_f64().filter(|n| n.is_finite())?;
    if n.abs() >= 1000.0 {
        Some(format_ms_as_seconds(n))
    } else {
        Some(format!("{}ms", number_str(value)))
    }
}

/// Convert unix milliseconds (signed) to RFC 3339 with UTC timezone.
const MIN_RFC3339_MS: i64 = -62135596800000;
const MAX_RFC3339_MS: i64 = 253402300799999;

fn format_rfc3339_ms(ms: i64) -> Option<String> {
    if !(MIN_RFC3339_MS..=MAX_RFC3339_MS).contains(&ms) {
        return None;
    }
    // Civil time rather than jiff::Timestamp: Timestamp stops short of
    // 9999-12-31 to leave room for UTC offsets, and this range ends there.
    jiff::civil::date(1970, 1, 1)
        .at(0, 0, 0, 0)
        .checked_add(jiff::SignedDuration::from_millis(ms))
        .ok()
        .map(|utc| format!("{utc:.3}Z"))
}

/// Format non-negative bytes as human-readable binary size.
pub(crate) fn format_bytes_human(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;

    let b = bytes as f64;
    if b >= TIB {
        format!("{:.1}TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.1}GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1}MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1}KiB", b / KIB)
    } else {
        format!("{bytes}B")
    }
}

/// Format a number with thousands separators.
pub(crate) fn format_with_commas(n: u64) -> String {
    let s = n.to_string();
    let mut result = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(c);
    }
    result
}

/// Extract currency code from a `_{code}_cents` / `_{CODE}_CENTS` suffix.
pub(crate) fn extract_currency_code(key: &str) -> Option<&str> {
    crate::suffix::currency_code(key, "_cents")
}

// ═══════════════════════════════════════════
// YAML Rendering (structure-preserving)
// ═══════════════════════════════════════════

fn render_yaml_raw(
    value: &Value,
    original: Option<&DocumentValue>,
    indent: usize,
    lines: &mut Vec<String>,
) {
    let prefix = "  ".repeat(indent);
    match value {
        Value::Object(map) => {
            for key in sorted_value_keys(map) {
                render_yaml_field_raw(
                    &prefix,
                    &key,
                    &map[&key],
                    original.and_then(|value| value.get(&key)),
                    indent,
                    lines,
                );
            }
        }
        Value::Array(arr) => {
            render_yaml_array_raw(arr, original, indent, lines);
        }
        _ => {
            lines.push(format!("{}{}", prefix, yaml_scalar(value, original)));
        }
    }
}

fn render_yaml_field_raw(
    prefix: &str,
    key: &str,
    value: &Value,
    original: Option<&DocumentValue>,
    indent: usize,
    lines: &mut Vec<String>,
) {
    match value {
        Value::Object(inner) if !inner.is_empty() => {
            lines.push(format!("{}{}:", prefix, yaml_key(key)));
            render_yaml_raw(value, original, indent + 1, lines);
        }
        Value::Object(_) => {
            lines.push(format!("{}{}: {{}}", prefix, yaml_key(key)));
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                lines.push(format!("{}{}: []", prefix, yaml_key(key)));
            } else {
                lines.push(format!("{}{}:", prefix, yaml_key(key)));
                render_yaml_array_raw(arr, original, indent + 1, lines);
            }
        }
        _ => {
            lines.push(format!(
                "{}{}: {}",
                prefix,
                yaml_key(key),
                yaml_scalar(value, original)
            ));
        }
    }
}

fn render_yaml_array_raw(
    arr: &[Value],
    original: Option<&DocumentValue>,
    indent: usize,
    lines: &mut Vec<String>,
) {
    let prefix = "  ".repeat(indent);
    for (index, item) in arr.iter().enumerate() {
        let original = original
            .and_then(DocumentValue::as_array)
            .and_then(|array| array.get(index));
        match item {
            Value::Object(inner) if !inner.is_empty() => {
                lines.push(format!("{prefix}-"));
                render_yaml_raw(item, original, indent + 1, lines);
            }
            Value::Array(nested) if !nested.is_empty() => {
                lines.push(format!("{prefix}-"));
                render_yaml_array_raw(nested, original, indent + 1, lines);
            }
            Value::Object(_) => {
                lines.push(format!("{prefix}- {{}}"));
            }
            Value::Array(_) => {
                lines.push(format!("{prefix}- []"));
            }
            _ => {
                lines.push(format!("{}- {}", prefix, yaml_scalar(item, original)));
            }
        }
    }
}

pub(crate) fn escape_yaml_str(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len());
    for character in s.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\x08' => escaped.push_str("\\b"),
            '\x0c' => escaped.push_str("\\f"),
            '\x0b' => escaped.push_str("\\v"),
            '\0' => escaped.push_str("\\0"),
            control
                if control.is_control()
                    || matches!(control, '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}') =>
            {
                use std::fmt::Write as _;
                let _ = write!(escaped, "\\u{:04x}", control as u32);
            }
            other => escaped.push(other),
        }
    }
    escaped
}

fn yaml_key(key: &str) -> String {
    if is_safe_key(key) && !is_ambiguous_yaml_key(key) {
        key.to_string()
    } else {
        format!("\"{}\"", escape_yaml_str(key))
    }
}

fn is_ambiguous_yaml_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "true" | "false" | "null" | "~" | ".nan" | ".inf" | "+.inf" | "-.inf"
    ) || matches!(lower.trim_prefix(['+', '-']), "inf" | "infinity" | "nan")
        || is_decimal_yaml_key(key)
}

fn is_decimal_yaml_key(key: &str) -> bool {
    let mut bytes = key.bytes().peekable();
    if matches!(bytes.peek(), Some(b'+' | b'-')) {
        bytes.next();
    }
    let mut digits = 0;
    while bytes.next_if(u8::is_ascii_digit).is_some() {
        digits += 1;
    }
    if bytes.next_if_eq(&b'.').is_some() {
        while bytes.next_if(u8::is_ascii_digit).is_some() {
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if matches!(bytes.peek(), Some(b'e' | b'E')) {
        bytes.next();
        if matches!(bytes.peek(), Some(b'+' | b'-')) {
            bytes.next();
        }
        let mut exponent_digits = 0;
        while bytes.next_if(u8::is_ascii_digit).is_some() {
            exponent_digits += 1;
        }
        if exponent_digits == 0 {
            return false;
        }
    }
    bytes.next().is_none()
}

fn quote_logfmt_key(key: &str) -> String {
    if is_safe_key(key) {
        key.to_string()
    } else {
        quote_logfmt_value(key)
    }
}

fn is_safe_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn yaml_scalar(value: &Value, original: Option<&DocumentValue>) -> String {
    if let (Value::String(text), Some(DocumentValue::Float(number))) = (value, original)
        && !number.is_finite()
        && text == non_finite_spelling(*number)
    {
        return text.clone();
    }
    match value {
        Value::String(s) => format!("\"{}\"", escape_yaml_str(s)),
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => format_number(n),
        Value::Object(_) | Value::Array(_) => {
            format!("\"{}\"", escape_yaml_str(&embedded_json(value)))
        }
    }
}

// ═══════════════════════════════════════════
// Plain Rendering (logfmt)
// ═══════════════════════════════════════════

fn collect_plain_pairs(value: &Value, prefix: &str, pairs: &mut Vec<(String, String)>) {
    if let Value::Object(map) = value {
        let processed = process_object_fields(map);
        for (display_key, v, formatted) in processed {
            let full_key = if prefix.is_empty() {
                display_key
            } else {
                format!("{prefix}.{display_key}")
            };
            if let Some(fv) = formatted {
                pairs.push((full_key, fv));
            } else {
                match v {
                    Value::Object(map) if map.is_empty() => {
                        pairs.push((full_key, "{}".to_string()));
                    }
                    Value::Object(_) => collect_plain_pairs(v, &full_key, pairs),
                    Value::Array(arr) if arr.is_empty() => {
                        pairs.push((full_key, "[]".to_string()));
                    }
                    Value::Array(arr) => {
                        let joined = arr.iter().map(plain_scalar).collect::<Vec<_>>().join(",");
                        pairs.push((full_key, joined));
                    }
                    Value::Null => pairs.push((full_key, String::new())),
                    _ => pairs.push((full_key, plain_scalar(v))),
                }
            }
        }
    }
}

fn collect_plain_pairs_raw(value: &Value, prefix: &str, pairs: &mut Vec<(String, String)>) {
    if let Value::Object(map) = value {
        for key in sorted_value_keys(map) {
            let v = &map[&key];
            let full_key = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match v {
                Value::Object(map) if map.is_empty() => {
                    pairs.push((full_key, "{}".to_string()));
                }
                Value::Object(_) => collect_plain_pairs_raw(v, &full_key, pairs),
                Value::Array(arr) if arr.is_empty() => {
                    pairs.push((full_key, "[]".to_string()));
                }
                Value::Array(arr) => {
                    let joined = arr.iter().map(plain_scalar).collect::<Vec<_>>().join(",");
                    pairs.push((full_key, joined));
                }
                Value::Null => pairs.push((full_key, String::new())),
                _ => pairs.push((full_key, plain_scalar(v))),
            }
        }
    }
}

fn plain_scalar(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => format_number(n),
        Value::Object(_) | Value::Array(_) => embedded_json(value),
    }
}

fn quote_logfmt_value(value: &str) -> String {
    if !value
        .chars()
        .any(|c| is_plain_control(c) || matches!(c, ' ' | '\u{a0}' | '=' | '"' | '\\'))
    {
        return value.to_string();
    }
    format!("\"{}\"", escape_plain_text(value, true))
}

fn is_plain_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

fn escape_plain_text(value: &str, escape_quotes: bool) -> String {
    use std::fmt::Write as _;

    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' | '"' if escape_quotes => {
                escaped.push('\\');
                escaped.push(c);
            }
            c if is_plain_control(c) => {
                let _ = write!(escaped, "\\u{{{:04x}}}", u32::from(c));
            }
            c => escaped.push(c),
        }
    }
    escaped
}

/// A container inside a Plain array (or a YAML scalar position) is written as
/// compact JSON with sorted keys. Its number leaves take the canonical number
/// form, the same text the value prints as a scalar, so a nested `1.0` reads
/// `1` and a decoded `1e5` reads `100000` in every SDK rather than in each
/// runtime's own JSON spelling.
fn embedded_json(value: &Value) -> String {
    let mut out = String::new();
    write_embedded_json(value, &mut out);
    out
}

fn write_embedded_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            for (index, key) in sorted_value_keys(map).iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_embedded_json(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_embedded_json(item, out);
            }
            out.push(']');
        }
        Value::String(text) => write_json_string(text, out),
        Value::Number(number) => out.push_str(&format_number(number)),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Null => out.push_str("null"),
    }
}

fn write_json_string(text: &str, out: &mut String) {
    // Serializing a `str` cannot fail; the fallback keeps this infallible.
    out.push_str(&serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()));
}

fn sorted_value_keys(map: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut keys: Vec<String> = map.keys().cloned().collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redaction::{RedactionPolicy, Redactor};
    use serde_json::json;

    fn plain(value: &Value, policy: RedactionPolicy) -> String {
        render(
            value,
            OutputFormat::Plain,
            &OutputOptions {
                redaction: Redactor::new().policy(policy),
                style: PlainStyle::Readable,
            },
        )
    }

    // ── `_secret` stripping follows redaction ──────────

    #[test]
    fn plain_strips_secret_suffix_once_the_value_is_redacted() {
        assert_eq!(
            plain(
                &json!({"api_key_secret": "sk-live-xxx"}),
                RedactionPolicy::All
            ),
            "api_key=***"
        );
    }

    #[test]
    fn plain_keeps_secret_suffix_when_redaction_is_off() {
        // Stripping here would hand a live credential to a reader under a name
        // that no longer says it is one.
        assert_eq!(
            plain(
                &json!({"api_key_secret": "sk-live-xxx"}),
                RedactionPolicy::Off
            ),
            "api_key_secret=sk-live-xxx"
        );
        assert_eq!(
            plain(
                &json!({"API_KEY_SECRET": "sk-live-xxx"}),
                RedactionPolicy::Off
            ),
            "API_KEY_SECRET=sk-live-xxx"
        );
    }

    #[test]
    fn plain_keeps_secret_suffix_outside_trace_under_trace_only() {
        assert_eq!(
            plain(
                &json!({
                    "api_key_secret": "sk-live-xxx",
                    "trace": {"request_secret": "top-secret"}
                }),
                RedactionPolicy::TraceOnly
            ),
            "api_key_secret=sk-live-xxx trace.request=***"
        );
    }

    #[test]
    fn plain_keeps_secret_suffix_on_an_unredacted_subtree() {
        assert_eq!(
            plain(
                &json!({"db_secret": {"password": "hunter2"}}),
                RedactionPolicy::Off
            ),
            "db_secret.password=hunter2"
        );
        assert_eq!(
            plain(
                &json!({"db_secret": {"password": "hunter2"}}),
                RedactionPolicy::All
            ),
            "db=***"
        );
    }

    #[test]
    fn plain_unstripped_secret_key_does_not_collide_with_its_stem() {
        // Keeping the suffix also means no collision to fall back from: both
        // fields keep their own name and value.
        assert_eq!(
            plain(
                &json!({"api_key": "public", "api_key_secret": "sk-live-xxx"}),
                RedactionPolicy::Off
            ),
            "api_key=public api_key_secret=sk-live-xxx"
        );
    }
}
