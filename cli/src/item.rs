//! One logical value per option: the inputs `object`, `array`, `set`, `add`,
//! `edit`, and `emit` share, and the byte budget everything a call reads from
//! outside argv is charged to.

use crate::document::CommandError;
use agent_first_data::cli::{
    ArgGroup, ArgSpec, ArgValueType, CliStop, ResolvedInvocation, SourceChannel, ValueSource,
};
use agent_first_data::document::{
    Document, Format as DocumentFormat, Value as DocumentValue, ValueType, value_from_type,
};
use std::collections::HashSet;

/// The most one answer typed at a terminal may be.
const MAX_PROMPT_BYTES: u64 = 1024 * 1024;

/// The bytes one call may still read.
pub(crate) struct Budget {
    remaining: u64,
}

impl Budget {
    pub(crate) fn new(limit: u64) -> Self {
        Self { remaining: limit }
    }

    pub(crate) fn remaining(&self) -> u64 {
        self.remaining
    }

    pub(crate) fn charge(&mut self, bytes: usize) {
        self.remaining = self.remaining.saturating_sub(bytes as u64);
    }
}

/// Which spellings of an item a command opens.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channels {
    /// Literals, files, inherited descriptors, and environment variables.
    Open,
    /// Also the prompt, for a value that lands under a name, which is what
    /// says it is a secret.
    Named,
    /// [`Self::Open`] without the bare TEXT, for a command whose own
    /// positionals it would be taken for.
    Typed,
    /// [`Self::Named`] without the bare TEXT, for the same reason.
    Assigned,
}

const OPEN: [&str; 11] = [
    "from",
    "from_document",
    "item",
    "text",
    "json",
    "text_file",
    "json_file",
    "text_fd",
    "json_fd",
    "text_env",
    "json_env",
];
const PROMPT: &str = "text_prompt";

fn ids(channels: Channels) -> Vec<&'static str> {
    let mut ids = OPEN.to_vec();
    if !channels.bare() {
        ids.retain(|id| *id != "item");
    }
    if channels.prompt() {
        ids.push(PROMPT);
    }
    ids
}

impl Channels {
    fn bare(self) -> bool {
        matches!(self, Self::Open | Self::Named)
    }

    fn prompt(self) -> bool {
        matches!(self, Self::Named | Self::Assigned)
    }
}

/// The argument ids of an item, for a combination's group.
pub(crate) fn group(channels: Channels) -> ArgGroup {
    ArgGroup::new(ids(channels))
        .paired("from", "at")
        .paired("from_document", "at")
}

/// The arguments that spell one item; the bare TEXT is positional `position`.
pub(crate) fn args(position: usize, channels: Channels, repeatable: bool) -> Vec<ArgSpec> {
    let mut args = Vec::new();
    if channels.bare() {
        args.push(ArgSpec::positional("item", position, "TEXT").about("Literal string"));
    }
    args.extend([
        ArgSpec::option("--from", "FILE")
            .nonempty()
            .about("Result event or -"),
        ArgSpec::option("--from-document", "FILE")
            .nonempty()
            .about("Named document"),
        ArgSpec::option("--at", "PATH").about("Source pointer"),
        ArgSpec::option("--text", "TEXT")
            .about("String. File - reads stdin, FD >= 3, env names a variable"),
        ArgSpec::option("--json", "JSON").json().about("Typed JSON"),
        ArgSpec::option("--text-file", "FILE").nonempty(),
        ArgSpec::option("--json-file", "FILE").nonempty(),
        ArgSpec::option("--text-fd", "N").integer_in(3..=i64::from(i32::MAX)),
        ArgSpec::option("--json-fd", "N").integer_in(3..=i64::from(i32::MAX)),
        ArgSpec::option("--text-env", "VAR").nonempty(),
        ArgSpec::option("--json-env", "VAR").nonempty(),
    ]);
    if channels.prompt() {
        args.push(ArgSpec::flag("--text-prompt").about("Secret prompt"));
    }
    if repeatable {
        args = args
            .into_iter()
            .map(|arg| match arg.value_type {
                // A flag holds no list, so it is given at most once.
                ArgValueType::Flag => arg,
                _ => arg.repeatable(),
            })
            .collect();
    }
    args
}

/// One item as argv names it, before anything is read.
#[derive(Clone)]
pub(crate) enum Input {
    /// Positional TEXT: a string that never changes what type is there.
    Bare(String),
    Resolved(DocumentValue, bool),
    Document {
        result: bool,
        file: std::path::PathBuf,
        redactor: Box<agent_first_data::Redactor>,
        path: String,
    },
    Text(String),
    Json(DocumentValue),
    #[cfg(feature = "file")]
    Local(DocumentValue),
    Source {
        source: ValueSource,
        json: bool,
    },
}

impl Input {
    pub(crate) fn stream(&self) -> Option<&ValueSource> {
        match self {
            Self::Source { source, .. } => Some(source),
            Self::Document { file, .. } if file == std::path::Path::new("-") => {
                Some(&ValueSource::Stdin)
            }
            _ => None,
        }
    }

    /// Whether the value is on argv.
    pub(crate) fn is_literal(&self) -> bool {
        #[cfg(feature = "file")]
        if matches!(self, Self::Local(_)) {
            return false;
        }
        !matches!(
            self,
            Self::Resolved(..) | Self::Source { .. } | Self::Document { .. }
        )
    }

    /// Whether the value is asked for without echo, which only a secret
    /// justifies.
    pub(crate) fn is_prompt(&self) -> bool {
        matches!(
            self,
            Self::Source {
                source: ValueSource::Prompt,
                ..
            }
        )
    }

    /// Whether the value is known to be a string before it is read.
    pub(crate) fn is_text(&self) -> bool {
        matches!(
            self,
            Self::Resolved(_, true)
                | Self::Bare(_)
                | Self::Text(_)
                | Self::Source { json: false, .. }
        )
    }

    pub(crate) fn read(self, budget: &mut Budget) -> Result<DocumentValue, CommandError> {
        let (source, json) = match self {
            Self::Resolved(value, _) => return Ok(value),
            Self::Document {
                result,
                file,
                path,
                redactor,
            } => {
                let input = crate::input::named_input(&file);
                if result {
                    let text = input.read_capped("events", budget.remaining())?;
                    budget.charge(text.len());
                    let mut selected = None;
                    crate::events::consume(
                        &text,
                        crate::events::Selection::ResultEvent,
                        |event| {
                            selected = Some(
                                crate::document::read::selected(event, &path, &redactor)?.clone(),
                            );
                            Ok(())
                        },
                    )?;
                    return selected.ok_or_else(|| {
                        CommandError::runtime("stream_missing_terminal", "Missing result")
                    });
                }
                let document = crate::input::read_document(&input, None, budget)?;
                return crate::document::read::selected(document.value(), &path, &redactor)
                    .cloned();
            }
            Self::Bare(text) | Self::Text(text) => return Ok(DocumentValue::String(text)),
            #[cfg(feature = "file")]
            Self::Local(value) => return Ok(value),
            Self::Json(value) => return Ok(value),
            Self::Source { source, json } => (source, json),
        };
        let limit = match source {
            ValueSource::Prompt => budget.remaining().min(MAX_PROMPT_BYTES),
            _ => budget.remaining(),
        };
        if !json {
            // What the value's name declares is judged where it is known.
            let text = source.read_capped("text", limit)?;
            budget.charge(text.len());
            return Ok(DocumentValue::String(text));
        }
        let bytes = source.read_bytes_capped(limit)?;
        budget.charge(bytes.len());
        match Document::from_bytes(bytes, DocumentFormat::Json, &source.describe()) {
            Ok(document) => Ok(document.value().clone()),
            Err(error) => Err(CommandError::Value {
                source,
                error: Box::new(error),
            }),
        }
    }
}

/// The hint of what the registry has judged already, so that no call gets here.
const HELP: &str = "run the command with --help";

/// A value the registry requires, found missing.
pub(crate) fn missing() -> CliStop {
    refused("one value is required")
}

fn refused(message: impl Into<String>) -> CliStop {
    CliStop::invalid_argument(&message.into(), HELP)
}

/// Every item of the call in command-line order, each with the `--field` name
/// that introduced it when the command takes one.
///
/// Everything argv alone can judge is judged here: inline JSON, repeated field
/// names, and a stream or descriptor named twice.
pub(crate) fn bind(
    invocation: &ResolvedInvocation,
    channels: Channels,
) -> Result<Vec<(Option<String>, Input)>, CliStop> {
    let mut wanted = ids(channels);
    wanted.push("at");
    let mut pending = None;
    if invocation.declares("field") {
        wanted.push("field");
    }
    let mut items = Vec::new();
    let mut field = None;
    let mut fields = HashSet::new();
    let mut streams = HashSet::new();
    for occurrence in invocation.occurrences(&wanted)? {
        let text = occurrence.text.unwrap_or_default();
        let number = occurrence.integer.map(|number| number.to_string());
        let source = |channel, json| -> Result<Input, CliStop> {
            let source = ValueSource::from_channel(channel, number.as_deref().or(Some(text)))
                .map_err(refused)?;
            Ok(Input::Source { source, json })
        };
        if pending.is_some() && occurrence.argument_id != "at" {
            return Err(refused("Follow --from or --from-document with --at PATH"));
        }
        let input = match occurrence.argument_id {
            "from_document" | "from" => {
                let result = occurrence.argument_id == "from";
                if !result && text == "-" {
                    return Err(refused("Use a named document file"));
                }
                pending = Some((std::path::PathBuf::from(text), result));
                continue;
            }
            "at" => {
                let (file, result) = pending
                    .take()
                    .ok_or_else(|| refused("--at needs --from or --from-document"))?;
                Input::Document {
                    file,
                    result,
                    redactor: Box::new(
                        crate::names::Names::from_invocation(invocation)?.redactor(),
                    ),
                    path: crate::document::checked_path("--at", text)?,
                }
            }
            "field" => {
                if !fields.insert(text.to_string()) {
                    return Err(CliStop::invalid_argument(
                        &format!("field `{text}` is given more than once"),
                        "name each field once; for several values, pass an array with --json",
                    ));
                }
                field = Some(text.to_string());
                continue;
            }
            "item" => Input::Bare(text.to_string()),
            "text" => Input::Text(text.to_string()),
            "json" => Input::Json(
                value_from_type(ValueType::Json, Some(text))
                    .map_err(|_| refused("--json must contain valid JSON"))?,
            ),
            "text_file" => source(SourceChannel::File, false)?,
            "json_file" => source(SourceChannel::File, true)?,
            "text_fd" => source(SourceChannel::Fd, false)?,
            "json_fd" => source(SourceChannel::Fd, true)?,
            "text_env" => source(SourceChannel::Env, false)?,
            "json_env" => source(SourceChannel::Env, true)?,
            _ => source(SourceChannel::Prompt, false)?,
        };
        if let Some(source) = input.stream()
            && matches!(source, ValueSource::Stdin | ValueSource::Fd(_))
            && !streams.insert(source.describe())
        {
            return Err(CliStop::invalid_argument(
                &format!("{} may only be named once", source.describe()),
                "its first reader empties it; read one of the values from somewhere else",
            ));
        }
        items.push((field.take(), input));
    }
    if pending.is_some() {
        return Err(refused("Follow --from or --from-document with --at PATH"));
    }
    Ok(items)
}
