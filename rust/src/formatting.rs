use crate::output::OutputFormat;
use crate::redaction::Redactor;
use serde_json::Value;

/// Render a value as a string in the given format redacted by `redactor`.
///
/// The single `value × format × redactor → String` entry point. All three
/// formats redact first, then keep every key and
/// value as written.
pub fn render(value: &Value, format: OutputFormat, redactor: &Redactor) -> String {
    let value = redactor.value(value);
    match format {
        OutputFormat::Json => serialize_json_output(&value),
        OutputFormat::Yaml => render_yaml_value(&value),
        OutputFormat::Plain => render_plain(&value),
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

/// Multi-line YAML of an already redacted value.
fn render_yaml_value(value: &Value) -> String {
    let mut lines = vec!["---".to_string()];
    render_yaml_raw(value, 0, &mut lines);
    lines.join("\n")
}

// ═══════════════════════════════════════════
// Numbers
// ═══════════════════════════════════════════

/// Whether the producer wrote this number as an integer literal, as opposed to
/// a float literal whose value happens to be integral.
pub(crate) fn number_is_integer_literal(number: &serde_json::Number) -> bool {
    !number.to_string().contains(['.', 'e', 'E'])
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

// ═══════════════════════════════════════════
// YAML Rendering
// ═══════════════════════════════════════════

fn render_yaml_raw(value: &Value, indent: usize, lines: &mut Vec<String>) {
    let prefix = "  ".repeat(indent);
    match value {
        Value::Object(map) if map.is_empty() => lines.push(format!("{prefix}{{}}")),
        Value::Array(arr) if arr.is_empty() => lines.push(format!("{prefix}[]")),
        Value::Object(map) => {
            for key in sorted_value_keys(map) {
                render_yaml_field_raw(&prefix, &key, &map[&key], indent, lines);
            }
        }
        Value::Array(arr) => {
            render_yaml_array_raw(arr, indent, lines);
        }
        _ => {
            lines.push(format!("{}{}", prefix, yaml_scalar(value)));
        }
    }
}

fn render_yaml_field_raw(
    prefix: &str,
    key: &str,
    value: &Value,
    indent: usize,
    lines: &mut Vec<String>,
) {
    match value {
        Value::Object(inner) if !inner.is_empty() => {
            lines.push(format!("{}{}:", prefix, yaml_key(key)));
            render_yaml_raw(value, indent + 1, lines);
        }
        Value::Object(_) => {
            lines.push(format!("{}{}: {{}}", prefix, yaml_key(key)));
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                lines.push(format!("{}{}: []", prefix, yaml_key(key)));
            } else {
                lines.push(format!("{}{}:", prefix, yaml_key(key)));
                render_yaml_array_raw(arr, indent + 1, lines);
            }
        }
        _ => {
            lines.push(format!(
                "{}{}: {}",
                prefix,
                yaml_key(key),
                yaml_scalar(value)
            ));
        }
    }
}

fn render_yaml_array_raw(arr: &[Value], indent: usize, lines: &mut Vec<String>) {
    let prefix = "  ".repeat(indent);
    for item in arr {
        match item {
            Value::Object(inner) if !inner.is_empty() => {
                lines.push(format!("{prefix}-"));
                render_yaml_raw(item, indent + 1, lines);
            }
            Value::Array(nested) if !nested.is_empty() => {
                lines.push(format!("{prefix}-"));
                render_yaml_array_raw(nested, indent + 1, lines);
            }
            Value::Object(_) => {
                lines.push(format!("{prefix}- {{}}"));
            }
            Value::Array(_) => {
                lines.push(format!("{prefix}- []"));
            }
            _ => {
                lines.push(format!("{}- {}", prefix, yaml_scalar(item)));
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
    let bare = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if bare && !is_ambiguous_yaml_key(key) {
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
    ) || matches!(
        lower.strip_prefix(['+', '-']).unwrap_or(&lower),
        "inf" | "infinity" | "nan"
    ) || is_decimal_yaml_key(key)
        || is_radix_yaml_key(key)
}

/// A YAML 1.2 hexadecimal or octal integer: `0x1F`, `0o17`.
fn is_radix_yaml_key(key: &str) -> bool {
    let all = |digits: &str, belongs: fn(&u8) -> bool| {
        !digits.is_empty() && digits.as_bytes().iter().all(belongs)
    };
    key.strip_prefix("0x")
        .is_some_and(|digits| all(digits, u8::is_ascii_hexdigit))
        || key
            .strip_prefix("0o")
            .is_some_and(|digits| all(digits, |digit| matches!(digit, b'0'..=b'7')))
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

fn yaml_scalar(value: &Value) -> String {
    match value {
        Value::String(s) => format!("\"{}\"", escape_yaml_str(s)),
        // The callers write containers themselves; the rest is spelled as in JSON.
        _ => compact_json(value),
    }
}

// ═══════════════════════════════════════════
// Plain Rendering
// ═══════════════════════════════════════════

/// One line of `path=value` pairs, sorted by path.
///
/// Objects flatten into dotted paths. Everything else, arrays and empty objects
/// included, is its compact JSON, so a value reads back with its type. A value
/// that is not an object has no path and is written alone.
fn render_plain(value: &Value) -> String {
    let mut pairs = Vec::new();
    collect_plain_pairs(value, "", &mut pairs);
    pairs.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    let pairs: Vec<String> = pairs
        .into_iter()
        .map(|(path, value)| {
            if path.is_empty() {
                value
            } else {
                format!("{path}={value}")
            }
        })
        .collect();
    pairs.join(" ")
}

fn collect_plain_pairs(value: &Value, path: &str, pairs: &mut Vec<(String, String)>) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, child) in map {
                let segment = plain_segment(key);
                let child_path = if path.is_empty() {
                    segment
                } else {
                    format!("{path}.{segment}")
                };
                collect_plain_pairs(child, &child_path, pairs);
            }
        }
        _ => pairs.push((path.to_string(), compact_json(value))),
    }
}

/// A key as one path segment: bare when it is ASCII letters, digits, `_` and
/// `-`, and a JSON string otherwise, so `{"a.b":1}` and `{"a":{"b":1}}` differ.
fn plain_segment(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if bare {
        key.to_string()
    } else {
        let mut quoted = String::new();
        write_json_string(key, &mut quoted);
        quoted
    }
}

/// Compact JSON with sorted keys and every number in the canonical form of
/// [`format_number`], so all four SDKs write the same bytes.
fn compact_json(value: &Value) -> String {
    let mut out = String::new();
    write_compact_json(value, &mut out);
    out
}

fn write_compact_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            for (index, key) in sorted_value_keys(map).iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_compact_json(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_compact_json(item, out);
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
    out.push_str(&json_string(text));
}

/// `text` as a JSON string, which is how a message quotes a name: the same in
/// every SDK, and as the name stands in the document.
pub(crate) fn json_string(text: &str) -> String {
    // Serializing a `str` cannot fail; the fallback keeps this infallible.
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

fn sorted_value_keys(map: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut keys: Vec<String> = map.keys().cloned().collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    keys
}
