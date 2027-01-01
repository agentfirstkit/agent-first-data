//! XML property lists.
//!
//! Every element is one the format defines and every one is closed: a file that
//! breaks this is refused with the line it breaks at, never read as far as it
//! goes. What macOS itself reads is read the same way, so the last of two equal
//! keys counts and an attribute may be unquoted; both occur in the files it
//! ships.

use std::collections::BTreeMap;

use quick_xml::Reader;
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::{BytesStart, Event};

use super::{MAX_DEPTH, SourceTypes, too_deep_error};
use crate::document::{ParseError, Value};

type Result<T> = std::result::Result<T, ParseError>;

pub(super) fn load(content: &str, types: &mut SourceTypes) -> Result<Value> {
    // XML has one line ending, whatever the file is stored with.
    let source = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut reader = Reader::from_str(&source);
    reader.config_mut().expand_empty_elements = true;
    XmlPlist {
        source: &source,
        reader,
        start: 0,
    }
    .document(types)
}

struct XmlPlist<'a> {
    source: &'a str,
    reader: Reader<&'a [u8]>,
    /// Where the event read last begins.
    start: usize,
}

impl<'a> XmlPlist<'a> {
    fn document(mut self, types: &mut SourceTypes) -> Result<Value> {
        let value = match self.child()? {
            Some(root) if root == "plist" => {
                let Some(name) = self.child()? else {
                    return Err(self.error("`plist` holds no value"));
                };
                let value = self.value(&name, 0, types)?;
                if self.child()?.is_some() {
                    return Err(self.error("`plist` holds more than one value"));
                }
                value
            }
            Some(root) => self.value(&root, 0, types)?,
            None => return Err(self.error("it holds no element")),
        };
        match self.next()? {
            Event::Eof => Ok(value),
            _ => Err(self.error("there is something after the root element")),
        }
    }

    /// The value of the element `name`, whose start has been read.
    fn value(&mut self, name: &str, depth: usize, types: &mut SourceTypes) -> Result<Value> {
        if depth > MAX_DEPTH {
            return Err(too_deep_error());
        }
        let line = self.line();
        let invalid = |what: &str| ParseError::stated("plist", what).at_line(line);
        types.kind = match name {
            "date" => Some("date"),
            "data" => Some("data"),
            _ => None,
        };
        Ok(match name {
            "dict" => {
                let mut entries = BTreeMap::new();
                while let Some(name) = self.child()? {
                    if name != "key" {
                        return Err(self.error("a `dict` holds a value without a `key`"));
                    }
                    let key = self.text()?;
                    let Some(name) = self.child()? else {
                        return Err(self.error("a `key` has no value"));
                    };
                    let value = types.child(&key, |child| self.value(&name, depth + 1, child))?;
                    entries.insert(key, value);
                }
                Value::Object(entries)
            }
            "array" => {
                let mut items = Vec::new();
                while let Some(name) = self.child()? {
                    items.push(
                        types.child(items.len(), |child| self.value(&name, depth + 1, child))?,
                    );
                }
                Value::Array(items)
            }
            "string" => Value::String(self.text()?),
            "integer" => {
                integer(self.text()?.trim()).ok_or_else(|| invalid("an `integer` is not one"))?
            }
            "real" => self
                .text()?
                .trim()
                .parse()
                .map(Value::Float)
                .map_err(|_| invalid("a `real` is not a number"))?,
            "date" => ::plist::Date::from_xml_format(self.text()?.trim())
                .map(|date| Value::String(date.to_xml_format()))
                .map_err(|_| invalid("a `date` is not one in UTC, such as 2026-11-08T03:00:00Z"))?,
            "data" => {
                let mut data = self.text()?;
                data.retain(|character| !character.is_ascii_whitespace());
                if !is_base64(&data) {
                    return Err(invalid("a `data` is not base64"));
                }
                Value::String(data)
            }
            "true" | "false" => {
                if !self.text()?.trim().is_empty() {
                    return Err(invalid("a `true` or `false` holds text"));
                }
                Value::Bool(name == "true")
            }
            _ => return Err(self.error("this is not a property list element")),
        })
    }

    /// The next element inside the current one, or `None` where that ends.
    fn child(&mut self) -> Result<Option<String>> {
        match self.next()? {
            Event::Start(element) => {
                self.refuse_reference(&element)?;
                Ok(Some(element.name().as_ref().to_string()))
            }
            Event::End(_) => Ok(None),
            Event::Eof => Err(self.error("the file ends before its last element does")),
            _ => Err(self.error("there is text between elements")),
        }
    }

    /// Everything the current element holds, up to where it ends.
    fn text(&mut self) -> Result<String> {
        let mut text = String::new();
        loop {
            match self.read()? {
                Event::Text(part) => text.push_str(&part),
                Event::CData(part) => text.push_str(&part),
                Event::GeneralRef(name) => match name.resolve_char_ref() {
                    Ok(Some(character)) => text.push(character),
                    Ok(None) => match resolve_xml_entity(&name) {
                        Some(entity) => text.push_str(entity),
                        None => return Err(self.error("this entity is not defined")),
                    },
                    Err(_) => return Err(self.error("this entity is not defined")),
                },
                Event::End(_) => return Ok(text),
                Event::Comment(_) | Event::PI(_) => {}
                Event::Eof => return Err(self.error("the file ends before its last element does")),
                _ => return Err(self.error("there is an element inside a text value")),
            }
        }
    }

    /// Some writers replace a repeated value by a reference to the first. Such
    /// an element is empty, and reading it as empty would be wrong.
    fn refuse_reference(&self, element: &BytesStart<'_>) -> Result<()> {
        let refers = element
            .html_attributes()
            .flatten()
            .any(|attribute| attribute.key.as_ref() == "IDREF");
        if refers {
            return Err(self.error("a value refers to another one by `IDREF`"));
        }
        Ok(())
    }

    /// The next event that is an element, or text other than blanks.
    fn next(&mut self) -> Result<Event<'a>> {
        loop {
            match self.read()? {
                Event::Decl(_) | Event::DocType(_) | Event::Comment(_) | Event::PI(_) => {}
                Event::Text(text) if text.trim_ascii().is_empty() => {}
                event => return Ok(event),
            }
        }
    }

    fn read(&mut self) -> Result<Event<'a>> {
        self.start = offset(self.reader.buffer_position());
        self.reader.read_event().map_err(|_| {
            self.start = offset(self.reader.error_position());
            self.error("it is not well-formed XML")
        })
    }

    fn error(&self, reason: &str) -> ParseError {
        ParseError::stated("plist", reason).at_line(self.line())
    }

    /// The line of the first thing at `start` that is not a blank.
    fn line(&self) -> usize {
        let (before, rest) = self
            .source
            .split_at_checked(self.start)
            .unwrap_or((self.source, ""));
        let blanks = &rest[..rest.len() - rest.trim_start().len()];
        let blanks = if blanks.len() == rest.len() {
            ""
        } else {
            blanks
        };
        1 + before.matches('\n').count() + blanks.matches('\n').count()
    }
}

fn offset(position: u64) -> usize {
    usize::try_from(position).unwrap_or(usize::MAX)
}

/// A decimal integer, or a hexadecimal one after `0x`.
fn integer(text: &str) -> Option<Value> {
    if let Some(digits) = text.strip_prefix("0x") {
        let digits = Some(digits).filter(|digits| !digits.starts_with('+'))?;
        return u64::from_str_radix(digits, 16).ok().map(whole);
    }
    text.parse::<i64>()
        .map(Value::Integer)
        .ok()
        .or_else(|| text.parse::<u64>().ok().map(Value::Unsigned))
}

fn whole(number: u64) -> Value {
    i64::try_from(number).map_or(Value::Unsigned(number), Value::Integer)
}

/// Whether `text` is base64 as an encoder writes it: whole groups of four,
/// padded only at the end, and no bits that belong to no byte.
fn is_base64(text: &str) -> bool {
    let digits = text.trim_end_matches('=');
    let sextet = |byte: u8| match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let unused = match (text.len() % 4, text.len() - digits.len()) {
        (0, 0) => 0,
        (0, 1) => 0b11,
        (0, 2) => 0b1111,
        _ => return false,
    };
    digits.bytes().all(|byte| sextet(byte).is_some())
        && digits
            .bytes()
            .last()
            .and_then(sextet)
            .is_none_or(|last| last & unused == 0)
}
