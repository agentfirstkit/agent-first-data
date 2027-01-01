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
/// The source format determines the boundary. JSON Lines and tables provide
/// one value per logical record. A JSON array is one document.
#[derive(Clone, Debug, PartialEq)]
pub enum Records {
    /// One document.
    Document(Value),
    /// Logical records in source order. Quoted table cells can span lines.
    Lines(Vec<Value>),
}

impl Records {
    /// Read the records of `document`.
    ///
    /// # Errors
    ///
    /// As for [`Document::to_json`].
    pub fn of(document: &Document) -> DocumentResult<Self> {
        match document.format() {
            Format::JsonLines => without_bom(document.source())
                .lines()
                .filter(|line| !line.trim_ascii().is_empty())
                .map(as_written)
                .collect::<Result<_, _>>()
                .map(Self::Lines),
            Format::Table(_) => match document.to_json()? {
                Value::Array(rows) => Ok(Self::Lines(rows)),
                _ => Err(
                    ParseError::stated(document.format().name(), "expected table records").into(),
                ),
            },
            _ => document.to_json().map(Self::Document),
        }
    }

    /// Hold every record to `check` on its own. For record inputs each
    /// pointer starts with the zero-based index of its logical record.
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
        violations.is_empty().then_some(()).ok_or(violations)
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
