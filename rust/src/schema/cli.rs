use std::path::Path;

use serde_json::json;

use super::SchemaRegistry;
use crate::cli::{
    ArgSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter, ResolvedInvocation,
    SourceError, ValueSource, cli_invocation_invalid_event,
};
use crate::document::DEFAULT_MAX_BYTES;
use crate::document::{Document, DocumentError, Format, Records};
use crate::file::FileError;
use crate::{ErrorBuilder, Event, Violation, json_error};

/// The `validate` command for a program with schemas of its own.
///
/// It reads its input as every command that checks one does: any compiled
/// format whose field names are the author's, checking JSON Lines and
/// tables one logical record at a time.
pub fn validate_cli_command(output: &OutputSpec) -> CommandSpec {
    let formats = Format::compiled()
        .iter()
        .filter(|format| format.heading_field().is_none())
        .map(|format| format.cli_name());
    CommandSpec::new(["validate"])
        .about("Identify and validate a document against a registered schema")
        .arg(
            ArgSpec::positional("input", 0, "FILE").nonempty().about(
                "Document file, or - for stdin (read as JSON unless --input-format is given)",
            ),
        )
        .arg(
            ArgSpec::option("--input-format", "FORMAT")
                .one_of(formats)
                .about("Document format override"),
        )
        .arg(
            ArgSpec::option("--max-input-bytes", "BYTES")
                .integer_in(1..=ArgSpec::MAX_INTEGER)
                .default_integer(DEFAULT_MAX_BYTES as i64)
                .about("Bytes this call may read"),
        )
        .combination(
            Combination::new("validate")
                .action("validate")
                .required(["input"])
                .optional(["input_format", "max_input_bytes"])
                .output(output.clone()),
        )
}

/// Run the command [`validate_cli_command`] declares.
///
/// `validation_failed` is a verdict on the document. An input that cannot be
/// read or parsed gets none: it fails with the code of what went wrong, as in
/// every other command that reads a file.
pub fn run_validate_cli(
    registry: &SchemaRegistry,
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let input = invocation.text("input")?;
    let max_bytes = invocation.integer::<u64>("max_input_bytes")?;
    let format = invocation
        .optional_text("input_format")?
        .and_then(Format::from_cli_name);
    let path = (input != "-").then(|| Path::new(input));
    let source = path.map_or(ValueSource::Stdin, |path| {
        ValueSource::File(path.to_path_buf())
    });
    Ok(match read_records(&source, format, max_bytes) {
        Ok(records) => emit_validation_result(
            records.check(|record| registry.validate_value(path, record)),
            &source,
            emitter,
        ),
        Err(error) => emitter.finish(built(*error), 1),
    })
}

fn read_records(
    source: &ValueSource,
    format: Option<Format>,
    max_bytes: u64,
) -> Result<Records, Box<ErrorBuilder>> {
    let refused = |error: DocumentError| {
        let hint = match &error {
            DocumentError::FormatUnknown { .. } => Some("pass --input-format FORMAT".to_string()),
            DocumentError::Parse(parse) => parse
                .detected_format
                .map(|format| format!("read it with --input-format {}", format.cli_name())),
            _ => None,
        };
        let builder = ErrorBuilder::from(&error).hint(hint.as_deref());
        let (name, value) = source.event_field();
        Box::new(builder.field(name, value.into()))
    };
    let bytes = source.read_bytes_capped(max_bytes).map_err(|error| {
        let over = matches!(
            error,
            SourceError::TooLarge { .. } | SourceError::File(FileError::TooLarge { .. })
        );
        let limit = over.then_some("raise the limit with --max-input-bytes BYTES");
        Box::new(ErrorBuilder::from(&error).hint(limit))
    })?;
    // After the read: a name that leads nowhere has no format to ask about.
    let format = match (format, source) {
        (Some(format), _) => format,
        (None, ValueSource::File(path)) => Format::for_path(path).map_err(refused)?,
        (None, _) => Format::Json,
    };
    Document::from_bytes(bytes, format, &source.describe())
        .and_then(|document| Records::of(&document))
        .map_err(refused)
}

fn built(builder: ErrorBuilder) -> Event {
    builder
        .build()
        .unwrap_or_else(|_| cli_invocation_invalid_event("could not construct validation error"))
}

/// Finish a validation command. Every failure is `validation_failed`; which
/// rule each violation broke is its own `rule_id`, so the code a caller
/// branches on does not depend on which violation happens to come first. Either
/// verdict names `input`, as `file` or `source`.
pub fn emit_validation_result(
    result: Result<(), Vec<Violation>>,
    input: &ValueSource,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let (name, value) = input.event_field();
    match result {
        Ok(()) => emitter.finish_result(json!({"code": "validation_passed", name: value})),
        Err(violations) => emitter.finish(
            built(
                json_error("validation_failed", "validation failed")
                    .field(name, value.into())
                    .field("violations", json!(violations))
                    .retryable(false),
            ),
            1,
        ),
    }
}
