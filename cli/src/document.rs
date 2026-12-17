pub(crate) mod construct;
pub(crate) mod edit;
pub(crate) mod read;

use crate::arguments::repeated_strings;
use crate::input::{read_document_input, read_input_format, read_max_bytes};
use crate::item::Budget;
use crate::output::{build_error_event, document_error_builder, write_raw};
use agent_first_data::document::{
    Addressing, ArrayIdentity, DocumentError, Format as DocumentFormat, PathStep,
    Value as DocumentValue, parse_path,
};
use agent_first_data::{
    CliStop, Event, OutputOptions, PlainStyle, ProcessEmitter, Redactor, ResolvedInvocation,
    json_error, json_result,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Input, addressing, and disclosure options. Each command declares the subset
/// it takes; the rest keep their neutral value.
pub(crate) struct DocumentOptions {
    pub(crate) input_format: Option<DocumentFormat>,
    /// `--id-at PATH --id-field FIELD` pairs.
    identities: Vec<(String, String)>,
    secret_names: Vec<String>,
    pub(crate) reveal_secret: bool,
    /// `--max-input-bytes`, which the registry keeps positive.
    pub(crate) max_bytes: u64,
}

impl DocumentOptions {
    pub(crate) fn from_invocation(invocation: &ResolvedInvocation) -> Result<Self, CliStop> {
        let options = Self {
            input_format: if invocation.declares("input_format") {
                read_input_format(invocation)?
            } else {
                None
            },
            identities: if invocation.declares("id_at") {
                read_identities(invocation)?
            } else {
                Vec::new()
            },
            secret_names: if invocation.declares("secret_name") {
                repeated_strings(invocation, "secret_name")?
            } else {
                Vec::new()
            },
            reveal_secret: invocation.declares("reveal_secret")
                && invocation.flag("reveal_secret")?,
            max_bytes: read_max_bytes(invocation)?,
        };
        // Identifiers travel in paths, listings and diagnostics.
        let redactor = options.redactor();
        if options
            .identities
            .iter()
            .any(|(_, field)| redactor.is_secret_name(field))
        {
            return Err(CliStop::invalid_argument(
                "--id-field names a protected field, which cannot identify elements",
                "identify the elements by a field that is not secret",
            ));
        }
        Ok(options)
    }

    pub(crate) fn redactor(&self) -> Redactor {
        Redactor::new().secret_names(self.secret_names.iter().cloned())
    }

    pub(crate) fn budget(&self) -> Budget {
        Budget::new(self.max_bytes)
    }

    /// Require every declaration to name an array on the way to, or beneath,
    /// something this command asks for. A declaration elsewhere does nothing,
    /// and a mistyped `--id-at` doing nothing would leave the array it meant
    /// addressed by index. Judged from the arguments alone.
    ///
    /// Each request is a path's segments; `None` stands for any one child.
    pub(crate) fn require_in_scope(&self, requests: &[Vec<Option<String>>]) -> Result<(), CliStop> {
        for (at, _) in &self.identities {
            let at = parse_path(at).map_err(|error| CommandError::from(error).into_stop())?;
            let related = requests.iter().any(|request| {
                at.iter()
                    .zip(request)
                    .all(|(declared, asked)| asked.as_ref().is_none_or(|asked| asked == declared))
            });
            if !related {
                return Err(CliStop::invalid_argument(
                    "--id-at names an array that no requested path goes through or contains",
                    "check the spelling of --id-at against PATH",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn identities(&self) -> Vec<ArrayIdentity<'_>> {
        self.identities
            .iter()
            .map(|(at, field)| ArrayIdentity { at, field })
            .collect()
    }

    pub(crate) fn addressing<'a>(
        &self,
        format: DocumentFormat,
        identities: &'a [ArrayIdentity<'a>],
    ) -> Addressing<'a> {
        Addressing::identified(identities).with_heading_field(format.heading_field())
    }

    pub(crate) fn read(
        &self,
        path: &Path,
    ) -> Result<(DocumentValue, DocumentFormat), DocumentError> {
        read_document_input(path, self.input_format, self.max_bytes)
    }

    pub(crate) fn output_options(&self) -> OutputOptions {
        OutputOptions {
            redaction: self.redactor(),
            style: PlainStyle::default(),
        }
    }
}

fn read_identities(invocation: &ResolvedInvocation) -> Result<Vec<(String, String)>, CliStop> {
    let refused = |message: &str| {
        CliStop::invalid_argument(message, "write --id-at PATH --id-field FIELD together")
    };
    let mut identities: Vec<(String, String)> = Vec::new();
    let mut at: Option<&str> = None;
    for occurrence in invocation.occurrences(&["id_at", "id_field"])? {
        let text = occurrence.text.unwrap_or_default();
        match (occurrence.argument_id, at.take()) {
            ("id_at", None) => at = Some(text),
            ("id_field", Some(path)) => {
                let segments =
                    parse_path(path).map_err(|error| CommandError::from(error).into_stop())?;
                if identities
                    .iter()
                    .any(|(seen, _)| parse_path(seen).ok().as_ref() == Some(&segments))
                {
                    return Err(refused("one array is given two --id-at declarations"));
                }
                identities.push((path.to_string(), text.to_string()));
            }
            _ => return Err(refused("--id-at and --id-field come in pairs")),
        }
    }
    if at.is_some() {
        return Err(refused("--id-at and --id-field come in pairs"));
    }
    Ok(identities)
}

/// The deepest document any backend here reads; a longer PATH addresses nothing
/// and would only run into the recursion bounds further down.
const MAX_PATH_SEGMENTS: usize = 128;

/// A checked PATH as the segments a declaration is compared with.
pub(crate) fn requested(path: &str) -> Result<Vec<Option<String>>, CliStop> {
    Ok(parse_path(path)
        .map_err(|error| CommandError::from(error).into_stop())?
        .into_iter()
        .map(Some)
        .collect())
}

/// A PATH argument, whose syntax is judged before anything is read.
pub(crate) fn checked_path(path: &str) -> Result<String, CliStop> {
    let segments = parse_path(path).map_err(|error| CommandError::from(error).into_stop())?;
    if segments.len() > MAX_PATH_SEGMENTS {
        return Err(CommandError::from(DocumentError::PathSyntax {
            detail: format!("a path has at most {MAX_PATH_SEGMENTS} segments"),
        })
        .into_stop());
    }
    Ok(path.to_string())
}

pub(crate) fn file_argument(invocation: &ResolvedInvocation) -> Result<PathBuf, CliStop> {
    Ok(PathBuf::from(invocation.text("file")?))
}

/// Whether handing out the value at `route` would disclose anything redaction
/// protects: a protected name on the way or below, or a URL credential.
pub(crate) fn holds_protected(
    redactor: &Redactor,
    route: &mut Vec<PathStep>,
    value: &DocumentValue,
) -> bool {
    if value.is_null() {
        return false;
    }
    if redactor.is_secret_path(route) {
        return true;
    }
    let mut below = |step, child: &DocumentValue| {
        route.push(step);
        let found = holds_protected(redactor, route, child);
        route.pop();
        found
    };
    match value {
        DocumentValue::Object(map) => map
            .iter()
            .any(|(key, child)| below(PathStep::Field(key.clone()), child)),
        DocumentValue::Array(items) => items.iter().any(|child| below(PathStep::Element, child)),
        DocumentValue::String(text) => {
            let raw = Value::String(text.clone());
            // No secret name is on the route, so a change is URL scrubbing.
            redactor.value_at(route, &raw) != raw && url_carries_credentials(text, redactor)
        }
        _ => false,
    }
}

/// Whether a string redaction would change actually carries a credential: a
/// userinfo password or a secret-named query or fragment parameter, at any
/// redirect depth.
///
/// Redaction hides a URL value it cannot read as one clean URL in full, because
/// it cannot point at the secret span. Raw delivery refuses only when a
/// credential is really there, and passes a credential-free value that merely
/// does not read cleanly — `mailto:x@y.z`, a path with a space in it — as is.
/// Anything a real URL parser cannot read still counts as carrying one.
fn url_carries_credentials(text: &str, redactor: &Redactor) -> bool {
    // A clean URL is redacted span by span, so any change is a credential.
    redactor.url(text) != text || url_text_carries_credentials(text, redactor, 0)
}

fn url_text_carries_credentials(text: &str, redactor: &Redactor, depth: usize) -> bool {
    if depth >= 16 {
        return true;
    }
    let Ok(url) = url::Url::parse(text) else {
        return true;
    };
    if url.password().is_some() {
        return true;
    }
    // Without `//` the parser sees no authority at all, so `user:pass@host`
    // reads as scheme `user` and the password as path. Only a scheme whose
    // `@` separates an address rather than userinfo is taken at its word.
    if url.cannot_be_a_base() && text.contains('@') && url.scheme() != "mailto" {
        return true;
    }
    let fragment_pairs = url
        .fragment()
        .map(|fragment| url::form_urlencoded::parse(fragment.as_bytes()))
        .into_iter()
        .flatten();
    url.query_pairs()
        .chain(fragment_pairs)
        .any(|(name, value)| {
            redactor.is_secret_name(&name)
                || (url::Url::parse(&value).is_ok()
                    && url_text_carries_credentials(&value, redactor, depth + 1))
        })
}

/// A document command failure. `Usage` is a mistake in the request that only
/// the target can reveal (exit 2); `Document` wraps a library error; `Runtime`
/// is a CLI-originated fact about the document or a source, with its own code.
pub(crate) enum CommandError {
    Usage(String),
    Document(DocumentError),
    Runtime { code: &'static str, message: String },
}

impl CommandError {
    pub(crate) fn runtime(code: &'static str, message: impl Into<String>) -> Self {
        Self::Runtime {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn event(&self) -> (Event, u8) {
        match self {
            CommandError::Usage(message) => (
                build_error_event(json_error("document_usage_error", message)),
                2,
            ),
            // `redacted_message`, never `Display`: an error event is routinely
            // logged, and `Display` quotes the offending document text.
            CommandError::Document(error) => (build_error_event(document_error_builder(error)), 1),
            CommandError::Runtime { code, message } => {
                (build_error_event(json_error(code, message)), 1)
            }
        }
    }

    pub(crate) fn finish(&self, emitter: &mut ProcessEmitter) -> u8 {
        let (event, code) = self.event();
        emitter.finish(event, code)
    }

    pub(crate) fn into_stop(self) -> CliStop {
        let (event, code) = self.event();
        CliStop::new(event, code)
    }
}

impl From<DocumentError> for CommandError {
    fn from(error: DocumentError) -> Self {
        Self::Document(error)
    }
}

/// Finish an edit: the success `result` and the `error` each go to their own
/// stream under the default `--output-to split`.
pub(crate) fn finish_edit(
    result: Result<Value, CommandError>,
    options: &DocumentOptions,
    emitter: &mut ProcessEmitter,
) -> u8 {
    emitter.set_options(options.output_options());
    match result {
        Ok(payload) => emitter.finish(json_result(payload).build(), 0),
        Err(error) => error.finish(emitter),
    }
}

/// Finish raw output: success writes the bytes with no envelope; failure writes
/// the event to stderr and leaves stdout empty.
pub(crate) fn finish_raw(
    result: Result<Vec<u8>, CommandError>,
    options: &DocumentOptions,
    emitter: &mut ProcessEmitter,
) -> u8 {
    match result {
        Ok(bytes) => write_raw(emitter, &bytes),
        Err(error) => {
            emitter.set_options(options.output_options());
            error.finish(emitter)
        }
    }
}

/// A new document holding exactly `value`: compact JSON and a newline, or the
/// whole of another format's encoding. A value the format cannot hold exactly
/// is refused rather than approximated.
pub(crate) fn encode(value: &DocumentValue, to: DocumentFormat) -> Result<Vec<u8>, CommandError> {
    if to == DocumentFormat::Json {
        let mut text = serde_json::to_string(&Value::try_from(value)?)
            .map_err(|error| CommandError::runtime("json_serialize_failed", error.to_string()))?;
        text.push('\n');
        return Ok(text.into_bytes());
    }
    let unrepresentable = |reason: String| {
        CommandError::runtime(
            "document_unrepresentable",
            format!("{} cannot hold this value exactly{reason}", to.cli_name()),
        )
    };
    // A save that fails, and a save that reads back differently, are one fact:
    // the target format cannot hold this value.
    let mut text = match to.save(value) {
        Ok(text) => text,
        Err(error @ DocumentError::UnsupportedOperation { .. }) => {
            return Err(unrepresentable(format!(": {error}")));
        }
        Err(_) => return Err(unrepresentable(String::new())),
    };
    if !to.load(&text).is_ok_and(|back| back.equivalent(value)) {
        return Err(unrepresentable(String::new()));
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text.into_bytes())
}

/// The `--to` format of a command that writes a new document.
pub(crate) fn output_format(invocation: &ResolvedInvocation) -> Result<DocumentFormat, CliStop> {
    let name = invocation.text("to")?;
    DocumentFormat::from_cli_name(name)
        .ok_or_else(|| CommandError::Usage(format!("this build cannot encode {name}")).into_stop())
}

/// A `document_usage_error` (exit 2) found while projecting.
pub(super) fn usage_stop(message: impl Into<String>) -> CliStop {
    CommandError::Usage(message.into()).into_stop()
}
