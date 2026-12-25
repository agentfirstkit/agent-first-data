//! JSON Lines reader. Read-only.
//!
//! The document is the array of its records, in order: `/0` is the first one.
//! A blank line is not a record, so it takes no index, and a file without
//! records is an empty array. Each record is held to what a JSON document is
//! held to, a repeated key included.

use crate::document::{DocumentError, DocumentResult, ParseError, Value};

pub fn load(content: &str) -> DocumentResult<Value> {
    content
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_ascii().is_empty())
        .map(|(index, line)| super::json::load(line).map_err(|error| in_line(error, index + 1)))
        .collect::<DocumentResult<Vec<_>>>()
        .map(Value::Array)
}

/// A parser that was given one line calls it line 1; name the file's own line.
fn in_line(error: DocumentError, line: usize) -> DocumentError {
    match error {
        DocumentError::Parse(error) => ParseError {
            format: "JSON Lines",
            line: Some(line),
            ..error
        }
        .into(),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::load;
    use crate::document::{DocumentError, Value};

    #[test]
    fn records_are_indexed_in_order_and_blank_lines_are_not_records() {
        let value = load("{\"a\":1}\n\n  \r\n[2]\r\n\"three\"").unwrap();
        let Value::Array(records) = value else {
            panic!("not an array");
        };
        assert_eq!(records.len(), 3);
        assert_eq!(records[2], Value::String("three".to_string()));
        assert_eq!(load("").unwrap(), Value::Array(Vec::new()));
        assert_eq!(load("\n\n").unwrap(), Value::Array(Vec::new()));
    }

    #[test]
    fn an_error_names_the_line_of_the_file() {
        for source in ["1\n\n{\"a\":}", "1\n\n{\"a\":1,\"a\":2}", "1\n\n{} {}"] {
            let error = load(source).unwrap_err();
            assert!(
                matches!(&error, DocumentError::Parse(error) if error.line == Some(3)),
                "{source}: {error}"
            );
        }
    }
}
