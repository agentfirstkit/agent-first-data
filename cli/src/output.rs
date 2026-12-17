use agent_first_data::document::DocumentError;
use agent_first_data::{ErrorBuilder, Event, ProcessEmitter, build_cli_error, json_error};

/// Raw bytes onto the result stream. A failed write is remembered by the
/// emitter and settled into the exit code by [`agent_first_data::CliMain`].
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

/// The error event body for a document error, carrying the corrective flag
/// when the error is one a flag can correct.
pub(super) fn document_error_builder(err: &DocumentError) -> ErrorBuilder {
    let message = err.redacted_message();
    let builder = json_error(err.code(), &message);
    match err.code() {
        // No stdin alternative here: `set`/`unset`/`add`/`remove` refuse `-`.
        "document_too_large" => builder.hint("raise the limit with --max-input-bytes BYTES"),
        "document_format_unknown" => builder.hint("pass --input-format FORMAT"),
        "document_io_failed" if message.ends_with("is not a regular file") => {
            builder.hint("pass `-` to read stdin")
        }
        _ => builder,
    }
}
