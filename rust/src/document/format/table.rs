//! CSV and TSV use the same UTF-8 codec with different delimiters.
//! The csv crate owns record boundaries, field decoding and escaping.
//! We also require lossless field spellings and retain source spans for edits.

mod edit;

use crate::document::{DocumentError, DocumentResult, ParseError, Value};
use csv::{QuoteStyle, ReaderBuilder, StringRecord, WriterBuilder};
use std::{collections::BTreeSet, ops::Range};

/// CSV and TSV encode rectangular string records. A double quote inside
/// a quoted field is doubled. Backslashes are ordinary text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableFormat {
    Csv,
    Tsv,
}

// A long name and many blank lines can expand a small file into gigabytes.
const MAX_CELLS: usize = 1_000_000;
const MAX_KEY_BYTES: usize = 64 * 1024 * 1024;

impl TableFormat {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
        }
    }

    const fn delimiter(self) -> u8 {
        match self {
            Self::Csv => b',',
            Self::Tsv => b'\t',
        }
    }

    /// Read a header and string-valued objects. Keep source column order even
    /// for a header-only table. A blank record holds one empty cell.
    ///
    /// # Errors
    ///
    /// Reject missing, empty or duplicate names, malformed records, NUL,
    /// inconsistent widths and excessive expansion of cells or repeated keys.
    pub fn read(self, input: &str) -> DocumentResult<(Vec<String>, Vec<Value>)> {
        let mut reader = Reader::new(self, input);
        let columns = reader.header()?;
        let rows = reader.rows(Some(&columns))?;
        Ok((columns, rows))
    }

    /// Read every record as an array of strings, including the first.
    /// Empty input produces zero rows.
    ///
    /// # Errors
    ///
    /// The same quoting, width, NUL and cell limits as [`Self::read`] apply.
    pub fn read_rows(self, input: &str) -> DocumentResult<Vec<Value>> {
        Reader::new(self, input).rows(None)
    }

    /// Encode string-valued objects in the given column order, or in key
    /// order when no header is supplied. An empty array needs a header.
    ///
    /// # Errors
    ///
    /// Refuse missing or extra keys, non-string cells and invalid headers.
    pub fn save(self, value: &Value, columns: Option<&[String]>) -> DocumentResult<String> {
        let invalid = || {
            DocumentError::unsupported(
                self.name(),
                "save",
                "expected an array of string-valued objects with a common nonempty header",
            )
        };
        let rows = value.as_array().ok_or_else(invalid)?;
        let inferred;
        let names = if let Some(names) = columns {
            names
        } else {
            let first = rows
                .first()
                .and_then(Value::as_object)
                .ok_or_else(invalid)?;
            inferred = first.keys().cloned().collect::<Vec<_>>();
            &inferred
        };
        if !valid_header(names) || !fits_budget(names, rows.len()) {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        self.write_record(&mut bytes, names)?;
        for row in rows {
            self.write_record(&mut bytes, &self.cells(names, row, "save")?)?;
        }
        String::from_utf8(bytes).map_err(|_| invalid())
    }

    fn cells<'a>(
        self,
        names: &[String],
        row: &'a Value,
        operation: &str,
    ) -> DocumentResult<Vec<&'a str>> {
        let invalid = || {
            DocumentError::unsupported(
                self.name(),
                operation,
                "each row must have exactly the header's keys and only string values",
            )
        };
        let object = row
            .as_object()
            .filter(|row| row.len() == names.len())
            .ok_or_else(invalid)?;
        names
            .iter()
            .map(|key| object.get(key).and_then(Value::as_str).ok_or_else(invalid))
            .collect()
    }

    /// Append one LF-terminated record without a header. Protect an initial
    /// byte-order mark so a reader cannot mistake it for a file prefix.
    ///
    /// # Errors
    ///
    /// Refuse zero fields and NUL before appending any bytes.
    pub fn write_record(self, out: &mut Vec<u8>, cells: &[impl AsRef<str>]) -> DocumentResult<()> {
        let quoted = cells
            .first()
            .is_some_and(|s| s.as_ref().starts_with(super::BOM));
        self.write(out, cells, quoted)
    }

    fn write(
        self,
        out: &mut Vec<u8>,
        cells: &[impl AsRef<str>],
        quoted: bool,
    ) -> DocumentResult<()> {
        if cells.is_empty()
            || cells.len() > MAX_CELLS
            || cells.iter().any(|s| s.as_ref().contains('\0'))
        {
            return Err(DocumentError::unsupported(
                self.name(),
                "write record",
                "a record needs 1 to 1,000,000 fields and cannot contain NUL",
            ));
        }
        let mut writer = WriterBuilder::new()
            .buffer_capacity(256)
            .delimiter(self.delimiter())
            .quote_style(if quoted {
                QuoteStyle::Always
            } else {
                QuoteStyle::Necessary
            })
            .from_writer(out);
        let invalid = || super::unrepresentable(self.name(), "write record");
        writer
            .write_record(cells.iter().map(AsRef::as_ref))
            .map_err(|_| invalid())?;
        writer.flush().map_err(|_| invalid())
    }

    fn field(self, value: &str, quoted: bool) -> DocumentResult<String> {
        let mut bytes = Vec::new();
        self.write(&mut bytes, &[value], quoted)?;
        bytes.pop(); // Writer's record terminator.
        String::from_utf8(bytes).map_err(|_| super::unrepresentable(self.name(), "write field"))
    }
}

fn valid_header(names: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    !names.is_empty()
        && names
            .iter()
            .all(|name| !name.is_empty() && seen.insert(name))
}

fn fits_budget(names: &[String], count: usize) -> bool {
    names.len().saturating_mul(count) <= MAX_CELLS
        && names
            .iter()
            .map(String::len)
            .sum::<usize>()
            .saturating_mul(count)
            <= MAX_KEY_BYTES
}

struct Reader<'a> {
    format: TableFormat,
    input: &'a str,
    csv: csv::Reader<&'a [u8]>,
    fields: StringRecord,
    span: Range<usize>,
    cells: Vec<Range<usize>>,
    line: usize,
}

impl<'a> Reader<'a> {
    fn new(format: TableFormat, input: &'a str) -> Self {
        // csv removes a file BOM itself. Keep absolute byte offsets.
        let start = input.len() - super::without_bom(input).len();
        Self {
            format,
            input,
            csv: ReaderBuilder::new()
                .delimiter(format.delimiter())
                .has_headers(false)
                .flexible(true)
                .from_reader(input.as_bytes()),
            fields: StringRecord::new(),
            span: start..start,
            cells: Vec::new(),
            line: 1,
        }
    }

    fn header(&mut self) -> DocumentResult<Vec<String>> {
        if !self.next()? {
            return Err(self.error(1, "missing header").into());
        }
        let names = self.fields.iter().map(str::to_owned).collect::<Vec<_>>();
        if !valid_header(&names) {
            return Err(self
                .error(1, "expected unique, nonempty column names")
                .into());
        }
        Ok(names)
    }

    fn rows(mut self, names: Option<&[String]>) -> DocumentResult<Vec<Value>> {
        let mut width = names.map(<[String]>::len);
        let mut cell_budget = MAX_CELLS;
        let mut key_budget = MAX_KEY_BYTES;
        let key_bytes = names
            .unwrap_or_default()
            .iter()
            .map(String::len)
            .sum::<usize>();
        let mut rows = Vec::new();
        loop {
            let line = self.line;
            if !self.next()? {
                break;
            }
            let count = self.fields.len();
            let expected = *width.get_or_insert(count);
            if count != expected {
                return Err(self
                    .error(line, &format!("expected {expected} fields, found {count}"))
                    .into());
            }
            if count > cell_budget || key_bytes > key_budget {
                return Err(self
                    .error(
                        line,
                        "table exceeds 1,000,000 cells or 64 MiB of repeated column names",
                    )
                    .into());
            }
            cell_budget -= count;
            key_budget -= key_bytes;
            let values = self
                .fields
                .iter()
                .map(|cell| Value::String(cell.to_owned()));
            rows.push(match names {
                Some(names) => Value::Object(names.iter().cloned().zip(values).collect()),
                None => Value::Array(values.collect()),
            });
        }
        Ok(rows)
    }

    fn error(&self, line: usize, reason: &str) -> ParseError {
        ParseError {
            line: Some(line),
            ..ParseError::stated(self.format.name(), reason)
        }
    }

    fn next(&mut self) -> DocumentResult<bool> {
        let start = self.span.end;
        let remaining = &self.input[start..];
        if remaining.is_empty() {
            return Ok(false);
        }
        // csv skips blank records. Account for each one before asking it
        // for the next nonempty record, including blanks at EOF.
        let end = if remaining.starts_with('\n') || remaining.starts_with("\r\n") {
            self.fields.clear();
            self.fields.push_field("");
            start + if remaining.starts_with('\r') { 2 } else { 1 }
        } else {
            if !self
                .csv
                .read_record(&mut self.fields)
                .map_err(|_| self.error(self.line, "invalid record"))?
            {
                return Err(self.error(self.line, "expected a record").into());
            }
            let end = self.csv.position().byte() as usize;
            // csv can stop at CR, leaving LF for the next read.
            end + usize::from(
                self.input[..end].ends_with('\r') && self.input[end..].starts_with('\n'),
            )
        };
        let raw = &self.input[start..end];
        let body = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        if self.fields.len() > MAX_CELLS || raw.contains('\0') {
            return Err(self
                .error(self.line, "too many columns or NUL in field")
                .into());
        }
        // csv recovers malformed quotes. Require each decoded field to
        // reproduce its exact spelling, including optional outer quotes.
        // This also identifies the only bytes a cell edit can replace.
        self.cells.clear();
        let mut rest = body;
        let invalid = || ParseError {
            line: Some(self.line),
            ..ParseError::stated(self.format.name(), "invalid quoting or record terminator")
        };
        for (i, value) in self.fields.iter().enumerate() {
            if i != 0 {
                rest = rest
                    .strip_prefix(char::from(self.format.delimiter()))
                    .ok_or_else(invalid)?;
            }
            let offset = start + body.len() - rest.len();
            let quoted;
            let spelling = if rest.starts_with('"') {
                quoted = self.format.field(value, true)?;
                &quoted
            } else {
                if value.contains(['"', '\r', '\n']) {
                    return Err(invalid().into());
                }
                value
            };
            rest = rest.strip_prefix(spelling).ok_or_else(invalid)?;
            self.cells.push(offset..offset + spelling.len());
        }
        if !rest.is_empty() {
            return Err(invalid().into());
        }
        self.span = start..end;
        self.line += raw.bytes().filter(|&b| b == b'\n').count();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::TableFormat::{Csv, Tsv};
    use crate::document::{Document, DocumentError, Format, Value};
    use std::path::Path;

    #[test]
    fn a_table_is_an_editable_array_of_named_strings() {
        for (name, format) in [("rows.CSV", Csv), ("rows.tsv", Tsv)] {
            let kind = Format::Table(format);
            assert_eq!(Format::detect(Path::new(name)), Some(kind));
            assert_eq!(Format::from_cli_name(kind.cli_name()), Some(kind));
            assert!(kind.is_untyped_text() && !kind.is_read_only() && kind.can_encode());
            let mut doc = Document::parse("\u{feff}id\r\n001\r\n\r\nfalse", kind).unwrap();
            for (i, s) in ["001", "", "false"].iter().enumerate() {
                assert_eq!(
                    doc.value_at(&format!("/{i}/id")).unwrap().as_str(),
                    Some(*s)
                );
            }
            assert!(doc.set("/0/id", Value::Null).is_err());
            assert_eq!(doc.source(), "\u{feff}id\r\n001\r\n\r\nfalse");
        }
    }

    #[test]
    fn blank_cells_bom_and_the_last_record_have_independent_spans() {
        for format in [Csv, Tsv] {
            let kind = Format::Table(format);
            let source = "\u{feff}\u{feff}id\r\n\r\n\n\"suffix\"\r\n";
            let mut doc = Document::parse(source, kind).unwrap();
            assert_eq!(doc.table_columns().unwrap(), ["\u{feff}id"]);
            let pointer = "/1/\u{feff}id";
            doc.set(pointer, Value::String("one\ntwo".into())).unwrap();
            assert_eq!(
                doc.source(),
                "\u{feff}\u{feff}id\r\n\r\n\"one\ntwo\"\n\"suffix\"\r\n"
            );
            doc.validate_round_trip().unwrap();
            for _ in 0..3 {
                assert!(doc.unset("/0").unwrap());
                doc.validate_round_trip().unwrap();
            }
            assert_eq!(doc.source(), "\u{feff}\u{feff}id\r\n");
            let header = doc.encode().unwrap();
            assert_eq!(header, "\"\u{feff}id\"\n");
            assert_eq!(format.read(&header).unwrap().0, ["\u{feff}id"]);
        }
    }

    #[test]
    fn encoded_table_preserves_names_across_reader_buffer_boundaries() {
        for (format, separator) in [(Csv, ','), (Tsv, '\t')] {
            let kind = Format::Table(format);
            for width in [8189, 8190, 8191, 8192, 16382] {
                let prefix = "x".repeat(width);
                let source =
                    format!("{prefix}{separator}a\r\n1{separator}\"文\r\n\"\"quoted\"\"\"");
                let mut doc = Document::parse(&source, kind).unwrap();
                assert_eq!(
                    doc.value_at("/0/a").unwrap().as_str(),
                    Some("文\r\n\"quoted\"")
                );
                assert_eq!(kind.load(&doc.encode().unwrap()).unwrap(), *doc.value());
                doc.set("/0/a", Value::String("".into())).unwrap();
                doc.validate_round_trip().unwrap();
                assert_eq!(
                    doc.source(),
                    format!("{prefix}{separator}a\r\n1{separator}\"\"")
                );
            }
        }
    }

    #[test]
    fn quotes_delimiters_and_line_breaks_round_trip_in_every_position() {
        let fragments = [
            "", " ", "a", ",", "\t", "\r", "\n", "\"", "茶", "\\n", "\u{feff}",
        ];
        for format in [Csv, Tsv] {
            let mut data = Vec::new();
            format
                .write_record(&mut data, &["z/1", "a\"2", "b\n3"])
                .unwrap();
            let mut expected = Vec::new();
            for a in fragments {
                for b in fragments {
                    let cells = [a.to_owned(), format!("{a}{b}"), b.to_owned()];
                    format.write_record(&mut data, &cells).unwrap();
                    expected.push(cells);
                }
            }
            let (names, rows) = format.read(std::str::from_utf8(&data).unwrap()).unwrap();
            assert_eq!(names, ["z/1", "a\"2", "b\n3"]);
            assert_eq!(rows.len(), expected.len());
            for (row, cells) in rows.iter().zip(expected) {
                for (name, cell) in names.iter().zip(cells) {
                    assert_eq!(row.get(name).unwrap().as_str(), Some(cell.as_str()));
                }
            }
            let mut one = Vec::new();
            format.write_record(&mut one, &[""]).unwrap();
            assert_eq!(one, b"\"\"\n");
            assert!(format.write_record(&mut one, &["bad\0cell"]).is_err());
            assert_eq!(one, b"\"\"\n");
        }
    }

    #[test]
    fn invalid_syntax_and_width_report_the_source_line_without_its_text() {
        for (csv, line) in [
            ("", 1),
            ("id,", 1),
            ("a,\"a\"", 1),
            ("id\rx", 1),
            ("a,b\nx", 2),
            ("a,b\nx,y,z", 2),
            ("id\nC\"ANARY", 2),
            ("id\n\"CANARY", 2),
            ("id\n\"CANARY\"x", 2),
            ("id\n\"CANARY\" ", 2),
            ("id\nCANARY\ra", 2),
            ("id\nCANARY\r", 2),
            ("id\n\"CANARY\"\"\n", 2),
            ("id\n\"CANARY\r\n", 2),
            ("id\n\"CANARY\0\"", 2),
            ("id\nCANARY\0", 2),
            ("a,b\n\"row\none\",1\nCANARY", 4),
        ] {
            for (format, source) in [(Csv, csv.to_owned()), (Tsv, csv.replace(',', "\t"))] {
                let err = format.read(&source).unwrap_err();
                assert!(
                    matches!(&err, DocumentError::Parse(e) if e.line == Some(line)),
                    "{err:?}"
                );
                assert!(!format!("{err:?}").contains("CANARY"));
            }
        }
    }
}
