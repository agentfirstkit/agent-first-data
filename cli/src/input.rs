use crate::document::CommandError;
use crate::item::Budget;
use crate::output::{build_error_event, document_error};
use agent_first_data::Event;
use agent_first_data::cli::{CliStop, ResolvedInvocation, ValueSource};
use agent_first_data::document::{
    Document, DocumentError, Format as DocumentFormat, OpenOptions, Records,
};
use agent_first_data::file::FileError;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

/// The parsed `--input-format`, when the combination takes one.
pub(super) fn read_input_format(
    invocation: &ResolvedInvocation,
) -> Result<Option<DocumentFormat>, CliStop> {
    let Some(name) = invocation.optional_text("input_format")? else {
        return Ok(None);
    };
    match DocumentFormat::from_cli_name(name) {
        Some(format) => Ok(Some(format)),
        None => Err(CliStop::invalid_argument(
            &format!("unsupported --input-format `{name}`"),
            "run the command with --help",
        )),
    }
}

/// `--max-input-bytes`: the registry's range keeps it positive and its default
/// supplies it, so this is only the conversion to a byte count.
pub(super) fn read_max_bytes(invocation: &ResolvedInvocation) -> Result<u64, CliStop> {
    Ok(invocation.integer::<u64>("max_input_bytes")?)
}

/// What an INPUT or FILE operand names: `-` is stdin.
pub(super) fn named_input(input: &Path) -> ValueSource {
    if input == Path::new("-") {
        ValueSource::Stdin
    } else {
        ValueSource::File(input.to_path_buf())
    }
}

/// The one rule for what format a document is in: what the caller said, then
/// JSON for stdin, then the file's extension. Contents are never sampled.
fn document_format(
    input: &ValueSource,
    explicit: Option<DocumentFormat>,
) -> Result<DocumentFormat, DocumentError> {
    match (explicit, input) {
        (Some(format), _) => Ok(format),
        (None, ValueSource::File(path)) => DocumentFormat::for_path(path),
        (None, _) => Ok(DocumentFormat::Json),
    }
}

/// Read and parse a whole document, charging its bytes to `budget`.
pub(super) fn read_document(
    input: &ValueSource,
    explicit: Option<DocumentFormat>,
    budget: &mut Budget,
) -> Result<Document, CommandError> {
    // The file first: a name that leads nowhere has no format to ask about.
    let bytes = input.read_bytes_capped(budget.remaining())?;
    budget.charge(bytes.len());
    let format = document_format(input, explicit)?;
    Ok(Document::from_bytes(bytes, format, &input.describe())?)
}

/// Read each logical record of JSON Lines or a table, or one document.
pub(super) fn read_records(
    input: &Path,
    explicit: Option<DocumentFormat>,
    max_bytes: u64,
) -> Result<(Records, DocumentFormat), Box<Event>> {
    let input = named_input(input);
    let refused = |error: CommandError| Box::new(error.event(Some(&input)).0);
    let document = match read_document(&input, explicit, &mut Budget::new(max_bytes)) {
        Ok(document) => document,
        // A record may be broken, or the format may be the wrong one.
        Err(CommandError::Document(DocumentError::Parse(error))) if error.line.is_some() => {
            let hint = match error.format {
                "JSON" => {
                    Some("provide one JSON value, or pass --input-format jsonl for one per line")
                }
                "JSON Lines" => Some(
                    "JSON Lines holds one JSON value per line; pass --input-format json for one \
                     document",
                ),
                _ => None,
            };
            let builder = document_error(&error.into(), Some(&input)).hint(hint);
            return Err(Box::new(build_error_event(builder)));
        }
        Err(error) => return Err(refused(error)),
    };
    let records = Records::of(&document).map_err(|error| refused(error.into()))?;
    Ok((records, document.format()))
}

/// How a command opens a named file: `--input-format`, else the extension.
pub(super) fn open_options(input_format: Option<DocumentFormat>, max_bytes: u64) -> OpenOptions {
    let options = OpenOptions::new().max_bytes(max_bytes);
    match input_format {
        Some(format) => options.format(format),
        None => options,
    }
}

/// Stream lines from `source`, capping each individual line at `max_line_bytes`
/// rather than capping the entire stream.
pub(crate) fn for_each_line_capped(
    source: &ValueSource,
    max_line_bytes: u64,
    mut on_line: impl FnMut(usize, &str) -> Result<(), CommandError>,
) -> Result<(), CommandError> {
    match source {
        ValueSource::File(path) => {
            let file = File::open(path).map_err(|err| {
                CommandError::Document(DocumentError::File(FileError::Io {
                    action: "read",
                    path: path.clone(),
                    source: err,
                }))
            })?;
            let mut reader = BufReader::new(file);
            stream_buf_lines(&mut reader, source, max_line_bytes, &mut on_line)
        }
        ValueSource::Stdin => {
            let stdin = io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            stream_buf_lines(&mut reader, source, max_line_bytes, &mut on_line)
        }
        other => {
            let bytes = other.read_bytes_capped(max_line_bytes)?;
            let mut cursor = io::Cursor::new(bytes);
            stream_buf_lines(&mut cursor, source, max_line_bytes, &mut on_line)
        }
    }
}

fn stream_buf_lines(
    reader: &mut impl BufRead,
    source: &ValueSource,
    max_line_bytes: u64,
    on_line: &mut impl FnMut(usize, &str) -> Result<(), CommandError>,
) -> Result<(), CommandError> {
    let mut buf = Vec::new();
    let mut line_no = 0usize;
    loop {
        buf.clear();
        let mut limited = reader.take(max_line_bytes.saturating_add(1));
        let n = limited.read_until(b'\n', &mut buf).map_err(|err| {
            CommandError::Document(DocumentError::File(FileError::Io {
                action: "read",
                path: source.describe().into(),
                source: err,
            }))
        })?;
        if n == 0 {
            break;
        }
        if buf.ends_with(b"\n") {
            buf.pop();
            if buf.ends_with(b"\r") {
                buf.pop();
            }
        } else if buf.len() as u64 > max_line_bytes {
            return Err(CommandError::Document(DocumentError::File(
                FileError::TooLarge {
                    path: source.describe().into(),
                    max_bytes: max_line_bytes,
                },
            )));
        }
        if buf.len() as u64 > max_line_bytes {
            return Err(CommandError::Document(DocumentError::File(
                FileError::TooLarge {
                    path: source.describe().into(),
                    max_bytes: max_line_bytes,
                },
            )));
        }
        line_no += 1;
        let text = std::str::from_utf8(&buf).map_err(|err| {
            CommandError::Document(DocumentError::File(FileError::NotUtf8 {
                path: source.describe().into(),
                valid_up_to: err.valid_up_to(),
            }))
        })?;
        let text = if line_no == 1 {
            text.strip_prefix('\u{feff}').unwrap_or(text)
        } else {
            text
        };
        on_line(line_no, text)?;
    }
    Ok(())
}
