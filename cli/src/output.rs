use agent_first_data::cli::{ProcessEmitter, SourceError, ValueSource};
use agent_first_data::document::DocumentError;
use agent_first_data::file::{FileError, Unsupported};
use agent_first_data::{ErrorBuilder, Event, build_cli_error};

/// Raw bytes onto the result stream. A failed write is remembered by the
/// emitter and settled into the exit code by [`agent_first_data::cli::CliMain`].
pub(super) fn write_raw(emitter: &mut ProcessEmitter, bytes: &[u8]) -> u8 {
    let _settled_by_exit_code = emitter.write_raw(bytes);
    0
}

/// Build an error event without an `expect`. The error builders here always use
/// non-empty literal codes/messages and non-reserved fields, so `build()` cannot
/// actually fail; on the impossible error we fall back to `build_cli_error` so the
/// function stays total and panic-free.
pub(super) fn build_error_event(builder: ErrorBuilder) -> Event {
    match builder.build() {
        Ok(event) => event,
        Err(err) => build_cli_error(&err.to_string(), None),
    }
}

const RAISE_LIMIT: &str = "raise the limit with --max-input-bytes BYTES";

// A library error says what happened. What follows adds the option of this
// program that answers it.

/// A file failure in a command that takes `--max-input-bytes`.
pub(super) fn file_error(error: &FileError) -> ErrorBuilder {
    let limit = matches!(error, FileError::TooLarge { .. }).then_some(RAISE_LIMIT);
    ErrorBuilder::from(error).hint(limit)
}

/// An input that could not be read, by an option or operand that takes `-`.
pub(super) fn source_error(error: &SourceError) -> ErrorBuilder {
    let hint = match error {
        SourceError::File(FileError::Unsupported {
            reason: Unsupported::SpecialFile,
            ..
        }) => "pass `-` to read stdin",
        SourceError::File(error) => return file_error(error),
        SourceError::TooLarge { .. } => RAISE_LIMIT,
        _ => return error.into(),
    };
    ErrorBuilder::from(error).hint(hint)
}

/// A document failure. `input` is where the document came from, unless the
/// failure is about an address alone.
pub(super) fn document_error(error: &DocumentError, input: Option<&ValueSource>) -> ErrorBuilder {
    let builder = match error {
        // Names its own file.
        DocumentError::File(error) => return file_error(error),
        DocumentError::FormatUnknown { .. } => {
            ErrorBuilder::from(error).hint("pass --input-format FORMAT")
        }
        DocumentError::Parse(parse) if let Some(format) = parse.detected_format => {
            let hint = format!("read it with --input-format {}", format.cli_name());
            ErrorBuilder::from(error).hint(hint.as_str())
        }
        _ => error.into(),
    };
    about(builder, input)
}

/// Name the input an error is about, as the library's own errors do: `file`
/// for a file, `source` for anything else.
pub(super) fn about(builder: ErrorBuilder, input: Option<&ValueSource>) -> ErrorBuilder {
    match input {
        None => builder,
        Some(source) => {
            let (name, value) = source.event_field();
            builder.field(name, value.into())
        }
    }
}
