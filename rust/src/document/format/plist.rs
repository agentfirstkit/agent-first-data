//! Property list reader. Read-only.
//!
//! A plist is read into the same value tree every other format produces, with
//! one rule per plist type:
//!
//! | plist | value |
//! |---|---|
//! | `dict` | object |
//! | `array` | array |
//! | `string` | string |
//! | `integer` | integer |
//! | `real` | float |
//! | `true` / `false` | bool |
//! | `date` | RFC 3339 string in UTC, e.g. `2026-11-08T03:00:00Z` |
//! | `data` | standard base64 string |
//!
//! XML and binary property lists (`bplist` magic) map identically. An XML one is
//! read by [`xml`], which refuses what it would otherwise have to guess at. A binary one
//! is recognised from its raw bytes by [`is_binary`] before any UTF-8 decoding,
//! parsed by [`load_binary`], and carries no source text because the format is
//! read-only.

use crate::document::source::SourceTypes;
use std::collections::BTreeMap;

use crate::document::{DocumentError, DocumentResult, ParseError, Value};

mod xml;

const BINARY_MAGIC: &[u8] = b"bplist";

/// Whether the raw bytes open like an XML property list: an XML declaration, a
/// `<plist` root, or a plist DOCTYPE, after an optional BOM and whitespace. Only
/// the opening bytes are looked at; this is a hint for a parse that already
/// failed on another format, not format sniffing.
pub(crate) fn looks_like_xml(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let head = &bytes[start..];
    head.starts_with(b"<?xml")
        || head.starts_with(b"<plist")
        || head.starts_with(b"<!DOCTYPE plist")
}

/// Whether the raw bytes start with the binary property list magic.
pub(crate) fn is_binary(bytes: &[u8]) -> bool {
    bytes.starts_with(BINARY_MAGIC)
}

/// The error for a property list, binary or XML, read as `format` instead.
pub(crate) fn wrong_format(format: &'static str) -> DocumentError {
    let mut error = ParseError::stated(format, "the input is a property list");
    error.detected_format = Some(super::Format::Plist);
    error.into()
}

/// Parse a binary property list into a [`Value`].
pub(crate) fn load_binary(bytes: &[u8], types: &mut SourceTypes) -> DocumentResult<Value> {
    let parsed = ::plist::Value::from_reader(std::io::Cursor::new(bytes))
        .map_err(|_| ParseError::stated("plist", "it is not a well-formed binary property list"))?;
    convert(bounded(parsed)?, types)
}

/// Parse an XML property list into a [`Value`].
#[cfg(test)]
fn load(content: &str) -> DocumentResult<Value> {
    decode(content, &mut SourceTypes::default())
}

pub(super) fn decode(content: &str, types: &mut SourceTypes) -> DocumentResult<Value> {
    xml::load(content, types).map_err(Into::into)
}

/// The deepest nesting read, the same as the JSON reader's.
const MAX_DEPTH: usize = 128;

/// Refuse a tree nested past [`MAX_DEPTH`] before anything walks it
/// recursively. The check, and the disposal of a refused tree, both use an
/// explicit stack: even dropping such a value would overflow the call stack.
fn bounded(value: ::plist::Value) -> DocumentResult<::plist::Value> {
    let mut pending = vec![(&value, 0)];
    let mut too_deep = false;
    while let Some((node, depth)) = pending.pop() {
        if depth > MAX_DEPTH {
            too_deep = true;
            break;
        }
        match node {
            ::plist::Value::Array(items) => {
                pending.extend(items.iter().map(|item| (item, depth + 1)));
            }
            ::plist::Value::Dictionary(map) => {
                pending.extend(map.values().map(|item| (item, depth + 1)));
            }
            _ => {}
        }
    }
    drop(pending);
    if !too_deep {
        return Ok(value);
    }
    let mut dismantle = vec![value];
    while let Some(node) = dismantle.pop() {
        match node {
            ::plist::Value::Array(items) => dismantle.extend(items),
            ::plist::Value::Dictionary(map) => {
                dismantle.extend(map.into_iter().map(|(_, item)| item));
            }
            _ => {}
        }
    }
    Err(too_deep_error().into())
}

fn too_deep_error() -> ParseError {
    ParseError::stated("plist", format!("it nests deeper than {MAX_DEPTH} levels"))
}

fn convert(value: ::plist::Value, types: &mut SourceTypes) -> DocumentResult<Value> {
    Ok(match value {
        ::plist::Value::Array(items) => Value::Array(
            items
                .into_iter()
                .enumerate()
                .map(|(i, value)| types.child(i, |child| convert(value, child)))
                .collect::<DocumentResult<_>>()?,
        ),
        ::plist::Value::Dictionary(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| {
                    let value = types.child(&key, |child| convert(value, child))?;
                    Ok((key, value))
                })
                .collect::<DocumentResult<BTreeMap<_, _>>>()?,
        ),
        ::plist::Value::Boolean(value) => Value::Bool(value),
        ::plist::Value::Data(bytes) => {
            types.kind = Some("data");
            Value::String(base64(&bytes))
        }
        ::plist::Value::Date(date) => {
            types.kind = Some("date");
            Value::String(date.to_xml_format())
        }
        ::plist::Value::Real(value) => Value::Float(value),
        ::plist::Value::Integer(value) => match (value.as_signed(), value.as_unsigned()) {
            (Some(signed), _) => Value::Integer(signed),
            (None, Some(unsigned)) => Value::Unsigned(unsigned),
            (None, None) => return Err(unmapped("integer")),
        },
        ::plist::Value::String(value) => Value::String(value),
        ::plist::Value::Uid(uid) => {
            types.kind = Some("uid");
            Value::Unsigned(uid.get())
        }
        // `plist::Value` is non-exhaustive; a type added later has no mapping,
        // and reading it as null would hide that.
        _ => return Err(unmapped("value")),
    })
}

fn unmapped(kind: &str) -> DocumentError {
    ParseError::stated("plist", format!("a plist {kind} here has no value mapping")).into()
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        let sextet = |shift: u32| char::from(ALPHABET[((n >> shift) & 63) as usize]);
        out.push(sextet(18));
        out.push(sextet(12));
        out.push(if chunk.len() > 1 { sextet(6) } else { '=' });
        out.push(if chunk.len() > 2 { sextet(0) } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_pads_like_the_standard_alphabet() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
    }

    #[test]
    fn an_xml_property_list_is_read_whole_or_refused_with_its_line() {
        let refused = |source: &str| match load(source) {
            Err(DocumentError::Parse(error)) => {
                (error.line, error.reason.clone().unwrap_or_default())
            }
            other => panic!("{source}: {other:?}"),
        };
        for (source, line, reason) in [
            ("<plist>\n<string>a</string>\n", 3, "the file ends"),
            ("<plist><dict>\n<key>a</key>\n", 3, "the file ends"),
            ("<plist><string>a", 1, "the file ends"),
            ("<dict>\n<true/>\n</dict>", 2, "without a `key`"),
            ("<dict><key>a</key>\n</dict>", 2, "has no value"),
            ("<plist>\n<string>a&foo;</string></plist>", 2, "entity"),
            (
                "<plist>\n<strng/></plist>",
                2,
                "not a property list element",
            ),
            ("<plist><true/>\n<true/></plist>", 2, "more than one value"),
            ("<plist></plist>", 1, "holds no value"),
            ("<plist><true/></plist>\nx", 2, "after the root"),
            ("<array>\nx<true/></array>", 2, "text between"),
            (
                "<array>\n<string>a<b/></string></array>",
                2,
                "inside a text",
            ),
            ("<array>\n<true></false></array>", 2, "well-formed"),
            (
                "<array><string ID=\"1\">a</string>\n<string IDREF=\"1\"/></array>",
                2,
                "IDREF",
            ),
            ("<array>\n<integer>1.5</integer></array>", 2, "integer"),
            ("<array>\n<data>aGl=</data></array>", 2, "base64"),
            ("<array>\n<data>aG=k</data></array>", 2, "base64"),
            ("<array>\n<date>2020</date></array>", 2, "date"),
        ] {
            let (at, said) = refused(source);
            assert!(said.contains(reason), "{source}: {said}");
            assert_eq!(at, Some(line), "{source}: {said}");
        }
    }

    #[test]
    fn xml_text_is_read_as_xml_defines_it() {
        for (source, expected) in [
            (
                "<string>a\r\nb &amp; &#99;<!-- - --><![CDATA[<d>]]></string>",
                "a\nb & c<d>",
            ),
            ("<string/>", ""),
            ("<string> s </string>", " s "),
            ("<data>\n\taG\n\tk=\n</data>", "aGk="),
            ("<date>2020-01-02T03:04:05Z</date>", "2020-01-02T03:04:05Z"),
        ] {
            assert_eq!(
                load(source).unwrap(),
                Value::String(expected.into()),
                "{source}"
            );
        }
        for (source, expected) in [
            ("<integer> -5 </integer>", Value::Integer(-5)),
            ("<integer>0xff</integer>", Value::Integer(255)),
            (
                "<integer>18446744073709551615</integer>",
                Value::Unsigned(u64::MAX),
            ),
            ("<real>1e2</real>", Value::Float(100.0)),
        ] {
            assert_eq!(load(source).unwrap(), expected, "{source}");
        }
        let source =
            "<plist version=1.0><dict><key>a</key><true/><key>a</key><false/></dict></plist>";
        let expected = Value::Object([("a".to_string(), Value::Bool(false))].into());
        assert_eq!(load(source).unwrap(), expected);
        let nested = |depth: usize| "<array>".repeat(depth) + &"</array>".repeat(depth);
        assert!(load(&nested(MAX_DEPTH + 1)).is_ok());
        assert!(load(&nested(MAX_DEPTH + 2)).is_err());
        assert!(load(&"<array>".repeat(200_000)).is_err());
    }
}
