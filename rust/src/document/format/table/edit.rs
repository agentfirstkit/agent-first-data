//! Only replace a cell, append a complete row or remove a complete row.
//! The reader has already validated the source. Its record positions let us
//! copy all other bytes, including optional quotes and embedded newlines.

use super::{Reader, TableFormat, fits_budget};
use crate::document::{DocumentError, DocumentResult, Value, parse_path};

impl TableFormat {
    pub(in crate::document) fn set_preserving(
        self,
        source: &str,
        key: &str,
        value: &Value,
    ) -> DocumentResult<String> {
        let invalid = || {
            DocumentError::unsupported(
                self.name(),
                "set",
                "set an existing cell at /ROW/COLUMN to a string",
            )
        };
        let path = parse_path(key)?;
        let [row, column] = path.as_slice() else {
            return Err(invalid());
        };
        let text = value.as_str().ok_or_else(invalid)?;
        let mut reader = Reader::new(self, source);
        let names = reader.header()?;
        let index = names
            .iter()
            .position(|name| name == column)
            .ok_or_else(invalid)?;
        reader.seek_row(row)?;
        let span = reader.cells.get(index).ok_or_else(invalid)?.clone();
        let mut output = source.to_owned();
        if reader.fields.get(index) != Some(text) {
            let replacement = self.field(text, source[span.clone()].starts_with('"'))?;
            output.replace_range(span, &replacement);
        }
        Ok(output)
    }

    pub(in crate::document) fn append_preserving(
        self,
        source: &str,
        row: &Value,
        count: usize,
    ) -> DocumentResult<String> {
        let mut reader = Reader::new(self, source);
        let names = reader.header()?;
        if !fits_budget(&names, count) {
            return Err(DocumentError::unsupported(
                self.name(),
                "add",
                "table would exceed its size limit",
            ));
        }
        let mut bytes = Vec::new();
        self.write_record(&mut bytes, &self.cells(&names, row, "add")?)?;
        bytes.pop();
        let record = String::from_utf8(bytes)
            .map_err(|_| super::super::unrepresentable(self.name(), "add"))?;
        let ending = if source[reader.span].ends_with("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let mut output = source.to_owned();
        if source.ends_with('\n') {
            output.push_str(&record);
            output.push_str(ending);
        } else {
            output.push_str(ending);
            output.push_str(&record);
        }
        Ok(output)
    }

    pub(in crate::document) fn unset_preserving(
        self,
        source: &str,
        key: &str,
    ) -> DocumentResult<String> {
        let path = parse_path(key)?;
        let [row] = path.as_slice() else {
            return Err(DocumentError::unsupported(
                self.name(),
                "unset",
                "remove a complete row at /ROW or set an individual cell to an empty string",
            ));
        };
        let mut reader = Reader::new(self, source);
        reader.header()?;
        reader.seek_row(row)?;
        let mut output = source.to_owned();
        output.replace_range(reader.span, "");
        Ok(output)
    }
}

impl Reader<'_> {
    fn seek_row(&mut self, row: &str) -> DocumentResult<()> {
        let format = self.format;
        let invalid = || super::super::unrepresentable(format.name(), "locate row");
        let index = row.parse::<usize>().map_err(|_| invalid())?;
        for _ in 0..=index {
            if !self.next()? {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
