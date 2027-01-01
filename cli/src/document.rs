pub(crate) mod condition;
pub(crate) mod construct;
pub(crate) mod edit;
#[cfg(feature = "file")]
pub(crate) mod merge;
pub(crate) mod read;

use crate::input::{read_input_format, read_max_bytes};
use crate::item::{Budget, Input};
use crate::names::Names;
use crate::output::{about, build_error_event, document_error, source_error};
use agent_first_data::cli::{
    CliStop, ProcessEmitter, ResolvedInvocation, SourceError, ValueSource,
};
use agent_first_data::document::{
    Addressing, ArrayIdentity, Document, DocumentError, Format as DocumentFormat, PathStep,
    Value as DocumentValue, ValueType, parse_path, value_from_type,
};
use agent_first_data::lint::{LintOptions, lint_written_value};
use agent_first_data::{Event, Redactor, json_error, json_result};
use serde_json::Value;
use std::path::PathBuf;

/// Requirements refine the public JSON kinds without changing raw type output.
pub(crate) const TYPE_REQUIREMENTS: [&str; 7] = [
    "null", "boolean", "number", "integer", "string", "array", "object",
];

pub(crate) fn matches_type(value: &DocumentValue, required: &str) -> bool {
    match required {
        "integer" => value.is_integer(),
        kind => value.kind_name() == kind,
    }
}

/// A value guard checks the JSON representation. A source guard checks
/// the parsed format before native values are converted to that representation.
#[derive(Clone)]
enum TypeRequirement {
    Value(String),
    Source(String),
}

impl TypeRequirement {
    fn bind(invocation: &ResolvedInvocation) -> Result<Option<Self>, CliStop> {
        for (id, create) in [
            ("require_type", Self::Value as fn(String) -> Self),
            ("require_source_type", Self::Source),
        ] {
            if invocation.declares(id)
                && let Some(kind) = crate::arguments::optional_string(invocation, id)?
            {
                return Ok(Some(create(kind)));
            }
        }
        Ok(None)
    }

    fn check(
        &self,
        document: Option<&Document>,
        path: &str,
        value: &DocumentValue,
    ) -> Result<(), CommandError> {
        let (expected, got) = match self {
            Self::Value(kind) if matches_type(value, kind) => return Ok(()),
            Self::Value(kind) => (kind, value.kind_name()),
            Self::Source(kind) => {
                let got = source_type(document, path, value)?;
                if kind == got || (kind == "number" && got == "integer") {
                    return Ok(());
                }
                (kind, got)
            }
        };
        Err(DocumentError::TypeMismatch {
            path: path.to_owned(),
            expected: expected.clone(),
            got: got.to_owned(),
        }
        .into())
    }
}

/// Terminal event values have JSON types and no source document.
fn source_type(
    document: Option<&Document>,
    path: &str,
    value: &DocumentValue,
) -> Result<&'static str, CommandError> {
    Ok(match document {
        Some(document) => document.source_type_at(path)?,
        None if value.is_integer() => "integer",
        None => value.kind_name(),
    })
}

/// Input, addressing, and disclosure options. Each command declares the subset
/// it takes; the rest keep their neutral value.
pub(crate) struct DocumentOptions {
    pub(crate) input_format: Option<DocumentFormat>,
    /// `--id-at PATH --id-field FIELD` pairs.
    pub(crate) identities: Vec<ArrayIdentity>,
    pub(crate) names: Names,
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
            names: Names::from_invocation(invocation)?,
            reveal_secret: invocation.declares("reveal_secret")
                && invocation.flag("reveal_secret")?,
            max_bytes: read_max_bytes(invocation)?,
        };
        // Identifiers travel in paths, listings and diagnostics.
        let redactor = options.redactor();
        if options
            .identities
            .iter()
            .any(|identity| redactor.is_secret_name(&identity.field))
        {
            return Err(CliStop::invalid_argument(
                "--id-field names a protected field, which cannot identify elements",
                "identify the elements by a field that is not secret",
            ));
        }
        Ok(options)
    }

    pub(crate) fn redactor(&self) -> Redactor {
        self.names.redactor()
    }

    /// What names declare to a write in `format`.
    pub(crate) fn lint_options(&self, format: DocumentFormat) -> LintOptions {
        self.names
            .lint_options()
            .untyped_text_scalars(format.is_untyped_text())
    }

    pub(crate) fn budget(&self) -> Budget {
        Budget::new(self.max_bytes)
    }

    /// Require every declaration to name an array on the way to, or beneath,
    /// something this command asks for. A declaration elsewhere does nothing,
    /// and a mistyped `--id-at` doing nothing would leave the array it meant
    /// addressed by index. Judged from the arguments alone.
    ///
    /// Each request is a path's segments; `None` stands for any one child, and
    /// `-` in a declaration for any element.
    pub(crate) fn require_in_scope(&self, requests: &[Vec<Option<String>>]) -> Result<(), CliStop> {
        for identity in &self.identities {
            let at = segments_of("--id-at", &identity.at)?;
            let related = requests.iter().any(|request| {
                at.iter().zip(request).all(|(declared, asked)| {
                    declared == "-" || asked.as_ref().is_none_or(|asked| asked == declared)
                })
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

    pub(crate) fn addressing(&self, format: DocumentFormat) -> Addressing<'_> {
        Addressing::identified(&self.identities).with_heading_field(format.heading_field())
    }
}

fn read_identities(invocation: &ResolvedInvocation) -> Result<Vec<ArrayIdentity>, CliStop> {
    let refused = |message: &str| {
        CliStop::invalid_argument(message, "write --id-at PATH --id-field FIELD together")
    };
    let mut identities: Vec<ArrayIdentity> = Vec::new();
    let mut at: Option<&str> = None;
    for occurrence in invocation.occurrences(&["id_at", "id_field"])? {
        let text = occurrence.text.unwrap_or_default();
        match (occurrence.argument_id, at.take()) {
            ("id_at", None) => at = Some(text),
            ("id_field", Some(path)) => {
                let segments = segments_of("--id-at", path)?;
                if identities
                    .iter()
                    .filter_map(|seen| parse_path(&seen.at).ok())
                    .any(|seen| may_name_one_array(&seen, &segments))
                {
                    return Err(refused("one array is given two --id-at declarations"));
                }
                identities.push(ArrayIdentity::new(path, text));
            }
            _ => return Err(refused("--id-at and --id-field come in pairs")),
        }
    }
    if at.is_some() {
        return Err(refused("--id-at and --id-field come in pairs"));
    }
    Ok(identities)
}

/// Whether two declarations could cover the same array, `-` being any element.
fn may_name_one_array(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left == right || left == "-" || right == "-")
}

/// The deepest document any backend here reads; a longer PATH addresses nothing
/// and would only run into the recursion bounds further down.
const MAX_PATH_SEGMENTS: usize = 128;

/// The segments of a path given as `argument`, spelled as help spells it. The
/// value is not repeated: a misplaced one may be a secret.
fn segments_of(argument: &str, path: &str) -> Result<Vec<String>, CliStop> {
    let refused = |reason: &str| {
        CliStop::invalid_argument(
            &format!("invalid value for `{argument}`: {reason}"),
            "write a JSON Pointer such as /server/port; `afdata path --raw SEGMENT...` encodes one",
        )
    };
    let segments = parse_path(path).map_err(|error| match error {
        DocumentError::PathSyntax { detail, .. } => refused(&detail),
        error => refused(&error.to_string()),
    })?;
    if segments.len() > MAX_PATH_SEGMENTS {
        return Err(refused(&format!(
            "a path has at most {MAX_PATH_SEGMENTS} segments"
        )));
    }
    Ok(segments)
}

/// A checked path as the segments a declaration is compared with.
pub(crate) fn requested(path: &str) -> Result<Vec<Option<String>>, CliStop> {
    Ok(segments_of("PATH", path)?.into_iter().map(Some).collect())
}

/// A path argument, whose syntax is judged before anything is read.
pub(crate) fn checked_path(argument: &str, path: &str) -> Result<String, CliStop> {
    segments_of(argument, path)?;
    Ok(path.to_string())
}

/// The path of an entry to set or remove, which the document root is not.
pub(crate) fn entry_path(argument: &str, path: &str) -> Result<String, CliStop> {
    if path.is_empty() {
        return Err(CliStop::invalid_argument(
            &format!(
                "invalid value for `{argument}`: {}",
                DocumentError::EmptyPath
            ),
            "name an entry of the document",
        ));
    }
    checked_path(argument, path)
}

pub(crate) fn file_argument(invocation: &ResolvedInvocation) -> Result<PathBuf, CliStop> {
    Ok(PathBuf::from(invocation.text("file")?))
}

/// Whether handing out the value at `route` would disclose anything redaction
/// protects: a protected name on the way or below, or a URL it changes. `get`
/// shows the redacted value, so what it hides is what raw delivery refuses.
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
            redactor.value_at(route, &raw) != raw
        }
        _ => false,
    }
}

/// Refuse to ask, without echo, for a value whose name does not make it a
/// secret.
pub(crate) fn refuse_open_prompt(
    input: &Input,
    place: &str,
    protected: bool,
) -> Result<(), CommandError> {
    if protected || !input.is_prompt() {
        return Ok(());
    }
    Err(CommandError::Argument(CliStop::invalid_argument(
        &format!("--text-prompt asks for a secret, and `{place}` is not a secret field"),
        "name it with --secret-name, or pass the value another way",
    )))
}

/// Refuse a literal that puts a secret on the command line. Null and the empty
/// string put none there.
pub(crate) fn refuse_secret_on_argv(
    redactor: &Redactor,
    route: &mut Vec<PathStep>,
    value: &DocumentValue,
    place: &str,
) -> Result<(), CommandError> {
    if value.as_str() == Some("") || !holds_protected(redactor, route, value) {
        return Ok(());
    }
    Err(CommandError::refused(
        "document_secret_argv",
        format!("a secret cannot be written from argv to `{place}`"),
    )
    .field("path", place)
    .hint("read it from a file, a descriptor, --text-env, or --text-prompt"))
}

/// Refuse to write a value at odds with what a name declares, by the rule
/// `lint` applies. `present` counts the steps of `route` that lead to a node the
/// document already holds. `text` is a value given as text, whose JSON reading
/// may be the one that was meant.
pub(crate) fn refuse_misfit(
    options: &LintOptions,
    route: &[PathStep],
    present: usize,
    value: &DocumentValue,
    text: bool,
    place: &str,
) -> Result<(), CommandError> {
    let misfit = |value: &DocumentValue| -> Result<Option<String>, CommandError> {
        let violations = lint_written_value(route, present, &Value::try_from(value)?, options);
        Ok(violations.into_iter().next().map(|first| first.message))
    };
    let Some(requirement) = misfit(value)? else {
        return Ok(());
    };
    let typed = value
        .as_str()
        .filter(|_| text)
        .and_then(|text| value_from_type(ValueType::Json, Some(text)).ok());
    let remedy = match typed {
        Some(typed) if misfit(&typed)?.is_none() => "pass it with --json to keep its type",
        _ => "correct the value",
    };
    Err(CommandError::refused(
        "document_suffix_mismatch",
        format!("cannot write `{place}`: {requirement}"),
    )
    .field("path", place)
    .hint(format!(
        "{remedy}, or mark names chosen elsewhere with --foreign-at"
    )))
}

/// How a caller entitled to protected data asks for it.
pub(crate) const PUBLIC_FIELDS_HINT: &str =
    "Inspect the redacted view and select only public fields";

/// Why a command that reads documents or values failed.
pub(crate) enum CommandError {
    /// A validated failure belonging to an input invocation.
    Upstream(Event),
    /// An argument is wrong whatever the document holds (exit 1).
    Argument(CliStop),
    /// A mistake in the request that only the document can reveal (exit 1).
    Refused(Stated),
    /// The document, as the library reports it.
    Document(DocumentError),
    /// An input that could not be obtained: the document, or a value.
    Source(SourceError),
    /// A document error with its own input source, including a batch member.
    Value {
        source: ValueSource,
        error: Box<DocumentError>,
    },
    /// A fact about the document that is this program's to state.
    Runtime(Stated),
}

/// An error in this program's own words. What the message says of the case is
/// in `fields` too, under the names the library's errors use, and what to do
/// about it only in `hint`.
pub(crate) struct Stated {
    pub(crate) code: &'static str,
    message: String,
    hint: Option<String>,
    fields: Vec<(&'static str, Value)>,
}

impl Stated {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            fields: Vec::new(),
        }
    }
}

impl CommandError {
    pub(crate) fn runtime(code: &'static str, message: impl Into<String>) -> Self {
        Self::Runtime(Stated::new(code, message))
    }

    pub(crate) fn refused(code: &'static str, message: impl Into<String>) -> Self {
        Self::Refused(Stated::new(code, message))
    }

    /// Add a field to an error of this program's own.
    pub(crate) fn field(mut self, name: &'static str, value: impl Into<Value>) -> Self {
        if let Self::Refused(stated) | Self::Runtime(stated) = &mut self {
            stated.fields.push((name, value.into()));
        }
        self
    }

    #[cfg(feature = "file")]
    pub(crate) fn batch_failure(self, index: usize, failed: Vec<usize>) -> Self {
        let (cause, _) = self.event(None);
        let mut stated = Stated::new(
            "batch_commit_failed",
            "Could not commit and verify all changes",
        );
        stated.fields = vec![
            ("cause", cause.as_value()["error"].clone()),
            ("complete", Value::Bool(false)),
            ("failed_count", Value::from(1)),
            ("change_index", Value::from(index)),
            (
                "rollback",
                Value::from(if failed.is_empty() {
                    "complete"
                } else {
                    "incomplete"
                }),
            ),
            (
                "commit_state",
                Value::from(if failed.is_empty() {
                    "restored"
                } else {
                    "unknown"
                }),
            ),
            ("rollback_failed_count", Value::from(failed.len())),
            ("rollback_failed_indices", Value::from(failed)),
        ];
        Self::Runtime(stated)
    }

    /// Say what to do about an error of this program's own.
    pub(crate) fn hint(mut self, hint: impl Into<String>) -> Self {
        if let Self::Refused(stated) | Self::Runtime(stated) = &mut self {
            stated.hint = Some(hint.into());
        }
        self
    }

    /// The event and the exit code. `document` is what the command reads, if it
    /// reads one; an error about something else names that instead.
    pub(crate) fn event(self, document: Option<&ValueSource>) -> (Event, u8) {
        let own = |stated: &Stated| {
            let builder = json_error(stated.code, &stated.message)
                .hint(stated.hint.as_deref())
                .retryable(false);
            let builder = stated
                .fields
                .iter()
                .fold(builder, |builder, (name, value)| {
                    builder.field(name, value.clone())
                });
            about(builder, document)
        };
        let (builder, exit_code) = match &self {
            Self::Upstream(event) => return (event.clone(), 1),
            Self::Argument(_) => return self.into_stop().into_parts(),
            Self::Refused(stated) => (own(stated), 1),
            Self::Document(error) => (document_error(error, document), 1),
            Self::Source(error) => (source_error(error), 1),
            Self::Value { source, error } => (document_error(error, Some(source)), 1),
            Self::Runtime(stated) => (own(stated), 1),
        };
        (build_error_event(builder), exit_code)
    }

    pub(crate) fn finish(self, document: Option<&ValueSource>, emitter: &mut ProcessEmitter) -> u8 {
        let (event, code) = self.event(document);
        emitter.finish(event, code)
    }

    /// The refusal of a call judged from its arguments alone.
    pub(crate) fn into_stop(self) -> CliStop {
        match self {
            Self::Argument(stop) => stop,
            error => {
                let (event, code) = error.event(None);
                CliStop::new(event, code)
            }
        }
    }
}

impl From<DocumentError> for CommandError {
    fn from(error: DocumentError) -> Self {
        Self::Document(error)
    }
}

impl From<SourceError> for CommandError {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}

/// Finish an edit: the success `result` and the `error` each go to their own
/// stream under the default `--output-to split`.
pub(crate) fn finish_edit(
    result: Result<Value, CommandError>,
    document: &ValueSource,
    emitter: &mut ProcessEmitter,
) -> u8 {
    match result {
        Ok(payload) => emitter.finish(json_result(payload).build(), 0),
        Err(error) => error.finish(Some(document), emitter),
    }
}

/// Finish raw output: success writes the bytes with no envelope; failure writes
/// the event to stderr and leaves stdout empty.
/// A selected value is converted by itself; name the place in the document.
pub(crate) fn at_document_path(error: DocumentError, at: &str) -> DocumentError {
    match error {
        DocumentError::NonFiniteNumber { path } => DocumentError::NonFiniteNumber {
            path: format!("{at}{path}"),
        },
        error => error,
    }
}

/// The refusal of a value that format `to` cannot hold exactly.
pub(crate) fn unrepresentable(to: DocumentFormat, reason: &str) -> CommandError {
    let name = to.cli_name();
    CommandError::runtime(
        "document_unrepresentable",
        format!("{name} cannot hold this value exactly: {reason}"),
    )
    .field("format", name)
}

/// Append one compact JSON value to a private output buffer.
pub(crate) fn write_json_line(
    out: &mut Vec<u8>,
    value: &impl serde::Serialize,
) -> Result<(), CommandError> {
    serde_json::to_writer(&mut *out, value)
        .map_err(|error| CommandError::runtime("json_serialize_failed", error.to_string()))?;
    out.push(b'\n');
    Ok(())
}

/// A new document holding exactly `value`: compact JSON and a newline, or the
/// whole of another format's encoding. A value the format cannot hold exactly
/// is refused rather than approximated.
pub(crate) fn encode(
    value: &DocumentValue,
    to: DocumentFormat,
    at: &str,
) -> Result<Vec<u8>, CommandError> {
    encode_with_columns(value, to, at, None)
}

fn encode_with_columns(
    value: &DocumentValue,
    to: DocumentFormat,
    at: &str,
    columns: Option<&[String]>,
) -> Result<Vec<u8>, CommandError> {
    if to == DocumentFormat::Json {
        let json = Value::try_from(value).map_err(|error| at_document_path(error, at))?;
        let mut bytes = Vec::new();
        write_json_line(&mut bytes, &json)?;
        return Ok(bytes);
    }
    let altered = || unrepresentable(to, "it would read back as another value");
    // A save that fails, and a save that reads back differently, are one fact:
    // the target format cannot hold this value.
    let saved = match to {
        DocumentFormat::Table(table) => table.save(value, columns),
        _ => to.save(value),
    };
    let mut text = match saved {
        Ok(text) => text,
        // The error's own framing names an operation nobody asked for; its
        // detail is the reason.
        Err(DocumentError::UnsupportedOperation { detail, .. }) => {
            return Err(unrepresentable(to, &detail));
        }
        Err(_) => return Err(altered()),
    };
    if !to.load(&text).is_ok_and(|back| back.equivalent(value)) {
        return Err(altered());
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text.into_bytes())
}

/// The `--to` format of a command that writes a new document.
pub(crate) fn output_format(invocation: &ResolvedInvocation) -> Result<DocumentFormat, CliStop> {
    let name = invocation.text("to")?;
    DocumentFormat::from_cli_name(name).ok_or_else(|| {
        CliStop::invalid_argument(
            &format!("this build cannot encode {name}"),
            "run the command with --help",
        )
    })
}
