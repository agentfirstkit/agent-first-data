pub(crate) mod json;

use crate::document::usage_stop;
use crate::output::document_error_builder;
use agent_first_data::document::{
    Document, DocumentError, DocumentFile, Format as DocumentFormat, SymlinkPolicy,
    Value as DocumentValue, read_capped_file,
};
use agent_first_data::{CliStop, ErrorBuilder, ResolvedInvocation};
use std::io::Read as _;
use std::path::Path;

/// The parsed `--input-format`, when the combination takes one.
pub(super) fn read_input_format(
    invocation: &ResolvedInvocation,
) -> Result<Option<DocumentFormat>, CliStop> {
    invocation
        .optional_text("input_format")?
        .map(parse_document_format)
        .transpose()
        .map_err(usage_stop)
}

/// `--max-input-bytes`: the registry's range keeps it positive and its default
/// supplies it, so this is only the conversion to a byte count.
pub(super) fn read_max_bytes(invocation: &ResolvedInvocation) -> Result<u64, CliStop> {
    Ok(invocation.integer::<u64>("max_input_bytes")?)
}

/// Read UTF-8 input from a file or explicit stdin under the same byte limit.
pub(super) fn read_input_or_stdin(
    input: &Path,
    max_bytes: u64,
) -> Result<String, Box<ErrorBuilder>> {
    read_text(input, max_bytes).map_err(|error| Box::new(document_error_builder(&error)))
}

/// [`read_input_or_stdin`] keeping the error, for a caller that judges it.
pub(super) fn read_text(input: &Path, max_bytes: u64) -> Result<String, DocumentError> {
    if input != Path::new("-") {
        return read_capped_file(input, max_bytes, SymlinkPolicy::Follow);
    }
    String::from_utf8(read_stdin_capped(max_bytes)?).map_err(|error| DocumentError::IoError {
        detail: format!("failed to read stdin: {error}"),
    })
}

#[cfg(feature = "skill")]
pub(super) fn read_cli_file(
    path: &Path,
    max_bytes: u64,
    symlink_policy: SymlinkPolicy,
) -> Result<String, Box<ErrorBuilder>> {
    read_capped_file(path, max_bytes, symlink_policy)
        .map_err(|error| Box::new(document_error_builder(&error)))
}

/// Refuse a file whose name says it is in a format this build has no reader
/// for, rather than let a command that falls back to JSON misread it.
pub(super) fn require_compiled_format(path: &Path) -> Result<(), DocumentError> {
    match DocumentFormat::unavailable(path) {
        Some(feature) => Err(DocumentError::UnsupportedOperation {
            format: feature.to_string(),
            operation: "open".to_string(),
            detail: format!("requires Cargo feature `{feature}`"),
        }),
        None => Ok(()),
    }
}

/// Parse an explicit `--input-format` value into a [`DocumentFormat`].
fn parse_document_format(name: &str) -> Result<DocumentFormat, String> {
    DocumentFormat::from_cli_name(name)
        .ok_or_else(|| format!("unsupported --input-format `{name}`"))
}

/// Read stdin to EOF under the same byte budget a document file gets, so a
/// stream cannot pull more into memory than `--max-input-bytes` allows.
fn read_stdin_capped(max_bytes: u64) -> Result<Vec<u8>, DocumentError> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| DocumentError::IoError {
            detail: format!("failed to read stdin: {error}"),
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(DocumentError::TooLarge {
            path: "stdin".to_string(),
            max_bytes,
        });
    }
    Ok(bytes)
}

/// Resolve `(value, format)` for a document read command from `FILE`
/// (`-` reads stdin). `-` defaults to JSON unless `input_format` overrides
/// it; a real path's format is detected from its extension unless
/// `input_format` overrides it.
pub(super) fn read_document_input(
    file: &Path,
    input_format: Option<DocumentFormat>,
    max_bytes: u64,
) -> Result<(DocumentValue, DocumentFormat), DocumentError> {
    if file == Path::new("-") {
        let format = input_format.unwrap_or(DocumentFormat::Json);
        let bytes = read_stdin_capped(max_bytes)?;
        let doc = Document::from_reader(bytes.as_slice(), format).map_err(|err| match err {
            DocumentError::EmptyInput { .. } => DocumentError::EmptyInput {
                source: "stdin".to_string(),
            },
            other => other,
        })?;
        return Ok((doc.value().clone(), doc.format()));
    }
    let doc = DocumentFile::open_capped(file, input_format, max_bytes)?;
    Ok((doc.value().clone(), doc.format()))
}
