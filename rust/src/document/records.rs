//! A document as JSON, and as the records a check judges one at a time.

use super::format::without_bom;
use super::{Document, DocumentResult, Format, ParseError};
use crate::Violation;
use serde_json::Value;

impl Document {
    /// The whole document as JSON. A document that is JSON already keeps every
    /// number as it is written.
    ///
    /// # Errors
    ///
    /// The document holds a value JSON has none for, such as a non-finite
    /// number.
    pub fn to_json(&self) -> DocumentResult<Value> {
        match self.format() {
            Format::Json => as_written(without_bom(self.source())),
            _ => Value::try_from(self.value()),
        }
    }
}

/// What a document gives a check that judges records.
///
/// The format decides which, and how many records there are does not: one line
/// of JSON Lines is a record, and an array in a JSON document is not a list of
/// them.
#[derive(Clone, Debug, PartialEq)]
pub enum Records {
    /// One document.
    Document(Value),
    /// The records of a JSON Lines stream, however many there are.
    Lines(Vec<Value>),
}

impl Records {
    /// Read the records of `document`.
    ///
    /// # Errors
    ///
    /// As for [`Document::to_json`].
    pub fn of(document: &Document) -> DocumentResult<Self> {
        if document.format() != Format::JsonLines {
            return document.to_json().map(Self::Document);
        }
        without_bom(document.source())
            .lines()
            .filter(|line| !line.trim_ascii().is_empty())
            .map(as_written)
            .collect::<Result<_, _>>()
            .map(Self::Lines)
    }

    /// Hold every record to `check` on its own. In JSON Lines each pointer
    /// starts with the zero-based index of its record.
    ///
    /// # Errors
    ///
    /// Every violation, in order.
    pub fn check(
        &self,
        check: impl Fn(&Value) -> Result<(), Vec<Violation>>,
    ) -> Result<(), Vec<Violation>> {
        let records = match self {
            Self::Document(value) => return check(value),
            Self::Lines(records) => records,
        };
        let mut violations = Vec::new();
        for (index, record) in records.iter().enumerate() {
            for mut violation in check(record).err().unwrap_or_default() {
                violation.pointer.insert_str(0, &format!("/{index}"));
                violations.push(violation);
            }
        }
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }
}

/// JSON the document reader has accepted, with every number as it is written.
fn as_written(text: &str) -> DocumentResult<Value> {
    serde_json::from_str(text).map_err(|_| {
        ParseError {
            format: "JSON",
            line: None,
            column: None,
            reason: None,
            detected_format: None,
            parser_text: None,
        }
        .into()
    })
}
