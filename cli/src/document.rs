pub(crate) mod construct;
pub(crate) mod edit;
pub(crate) mod read;

use crate::input::{read_document_input, read_input_format, read_max_bytes};
use crate::output::{build_error_event, document_error_builder, write_raw};
use agent_first_data::document::{
    Addressing, ArrayRule, DocumentError, Format as DocumentFormat, MatchKind,
    Value as DocumentValue,
};
use agent_first_data::{
    CliStop, Event, OutputOptions, PlainStyle, ProcessEmitter, Redactor, ResolvedInvocation,
    json_error, json_result,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn read_file(invocation: &ResolvedInvocation) -> Result<PathBuf, CliStop> {
    Ok(PathBuf::from(invocation.text("file")?))
}
fn compact_json_line(value: &Value) -> Result<Vec<u8>, CommandError> {
    let mut text = serde_json::to_string(value)
        .map_err(|err| CommandError::runtime("json_serialize_failed", err.to_string()))?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn parse_embedded_json(text: &str, what: &str) -> Result<Value, CliStop> {
    serde_json::from_str::<Value>(text).map_err(|err| {
        CliStop::invalid_argument(
            &format!("{what} is not valid JSON: {err}"),
            "pass valid JSON text, quoted so the shell keeps it as one argument",
        )
    })
}

/// Shared input, addressing, and redaction options for document commands.
pub(crate) struct DocumentOptions {
    input_format: Option<DocumentFormat>,
    /// `--slug-field` on a read command: the element field a non-numeric path
    /// segment is matched against.
    slug_field: Option<String>,
    secret_names: Vec<String>,
    /// `--max-file-bytes`, which the registry keeps positive.
    max_bytes: u64,
}

impl DocumentOptions {
    fn from_invocation(
        invocation: &ResolvedInvocation,
        slug_field: Option<String>,
        secret_names: Vec<String>,
    ) -> Result<Self, CliStop> {
        Ok(Self {
            input_format: read_input_format(invocation)?,
            slug_field,
            secret_names,
            max_bytes: read_max_bytes(invocation)?,
        })
    }

    /// The redactor every document read judges its output with.
    fn redactor(&self) -> Redactor {
        Redactor::new().secret_names(self.secret_names.iter().cloned())
    }

    /// How a non-numeric segment resolves for this invocation.
    ///
    /// An explicit `--slug-field` wins over the format's own rule: the caller
    /// naming a field is the more specific statement, and it is the only way
    /// to address a JSON/TOML/YAML array by content at all.
    fn addressing(&self, format: DocumentFormat) -> Addressing<'_> {
        let rule = match self.slug_field.as_deref() {
            Some(field) => Some(ArrayRule {
                field,
                match_kind: MatchKind::Exact,
            }),
            None => format.array_rule(),
        };
        Addressing::INDEX_ONLY.with_array_rule(rule)
    }

    fn read(&self, path: &Path) -> Result<(DocumentValue, DocumentFormat), DocumentError> {
        read_document_input(path, self.input_format, self.max_bytes)
    }

    fn output_options(&self) -> OutputOptions {
        OutputOptions {
            redaction: self.redactor(),
            style: PlainStyle::default(),
        }
    }
}

/// A document command failure, classified per R2: `Usage` is a CLI-shape
/// mistake (bad `--input-format`/`--value-type` name, malformed
/// `FIELD=VALUE`, a mutation command given `-`, VALUE absent with no
/// `--value-type`/`--secret-from`, …) and always exit 2; `Document` wraps a
/// library [`DocumentError`], mapped to a stable code by
/// [`DocumentError::code`] and always exit 1; `Runtime` covers the handful
/// of CLI-originated *runtime* facts about the document/secret source that
/// are not `DocumentError` variants (a secret leaf without
/// `--reveal-secret`, a non-scalar `value` target, a scalar `paths`/`keys`
/// target, a failed `--secret-from` read) — also exit 1, with an explicit
/// stable code.
enum CommandError {
    Usage(String),
    Document(DocumentError),
    Runtime { code: &'static str, message: String },
}

impl CommandError {
    fn runtime(code: &'static str, message: impl Into<String>) -> Self {
        Self::Runtime {
            code,
            message: message.into(),
        }
    }
}

impl From<DocumentError> for CommandError {
    fn from(err: DocumentError) -> Self {
        Self::Document(err)
    }
}

/// Render `err` into `(event, exit_code)`.
impl CommandError {
    fn event(&self) -> (Event, u8) {
        match self {
            CommandError::Usage(message) => (
                build_error_event(json_error("document_usage_error", message)),
                2,
            ),
            // `redacted_message`, never `Display`: an error event is the thing an
            // agent routinely writes to a log, and `Display` quotes the offending
            // document text — which is how a `_secret` leaf reached stderr verbatim.
            CommandError::Document(doc_err) => {
                (build_error_event(document_error_builder(doc_err)), 1)
            }
            CommandError::Runtime { code, message } => {
                (build_error_event(json_error(code, message)), 1)
            }
        }
    }

    fn finish(&self, emitter: &mut ProcessEmitter) -> u8 {
        let (event, code) = self.event();
        emitter.finish(event, code)
    }

    fn into_stop(self) -> CliStop {
        let (event, code) = self.event();
        CliStop::new(event, code)
    }
}

/// Finish a `set`/`unset`/`add`/`remove` invocation. Under the default
/// `--output-to split` the success `result` envelope goes to stdout and the
/// `error` envelope to stderr (so `x=$(afdata get f k)` never captures an error
/// as data and `afdata set f k v >/dev/null` never swallows the diagnostic);
/// `--output-to stdout|stderr` collapses both onto the one chosen stream.
fn finish_edit(
    result: Result<Value, CommandError>,
    options: &DocumentOptions,
    emitter: &mut ProcessEmitter,
) -> u8 {
    emitter.set_options(options.output_options());
    match result {
        Ok(payload) => emitter.finish(json_result(payload).build(), 0),
        Err(err) => err.finish(emitter),
    }
}

/// Finish a raw-output invocation: success writes the bytes to stdout with no
/// envelope; failure writes the envelope to stderr, leaving stdout empty — so
/// `x=$(afdata value f k)` never captures a JSON error as data.
fn finish_raw(
    result: Result<Vec<u8>, CommandError>,
    options: &DocumentOptions,
    emitter: &mut ProcessEmitter,
) -> u8 {
    match result {
        Ok(bytes) => write_raw(emitter, &bytes),
        Err(err) => {
            emitter.set_options(options.output_options());
            err.finish(emitter)
        }
    }
}

/// A `document_usage_error` (exit 2) found while projecting.
pub(super) fn usage_stop(message: impl Into<String>) -> CliStop {
    CommandError::Usage(message.into()).into_stop()
}
