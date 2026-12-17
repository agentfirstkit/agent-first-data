//! One logical value per option: the inputs `object`, `array`, `set`, `add`,
//! and `emit result` share, and the byte budget everything a call reads from
//! outside argv is charged to.

use crate::document::CommandError;
use agent_first_data::document::{Value as DocumentValue, ValueType, value_from_type};
use agent_first_data::{ArgGroup, ArgSpec, CliStop, ResolvedInvocation, ValueSource};
use std::collections::HashSet;
use std::path::PathBuf;

/// The bytes one call may still read.
/// The most one credential from the environment or a terminal may be.
const MAX_SECRET_BYTES: u64 = 1024 * 1024;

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
    /// Literals, files, and inherited descriptors.
    Open,
    /// Also the protected sources, which only an in-place assignment takes.
    Protected,
}

const OPEN: [&str; 7] = [
    "item",
    "text",
    "json",
    "text_file",
    "json_file",
    "text_fd",
    "json_fd",
];
const PROTECTED: [&str; 2] = ["text_env", "text_prompt"];

fn ids(channels: Channels) -> Vec<&'static str> {
    let mut ids = OPEN.to_vec();
    if channels == Channels::Protected {
        ids.extend(PROTECTED);
    }
    ids
}

/// The argument ids of an item, for a combination's group.
pub(crate) fn group(channels: Channels) -> ArgGroup {
    ArgGroup::new(ids(channels))
}

/// The arguments that spell one item; the bare TEXT is positional `position`.
pub(crate) fn args(position: usize, channels: Channels, repeatable: bool) -> Vec<ArgSpec> {
    let mut args = vec![
        ArgSpec::positional("item", position, "TEXT").about("A string, taken as written"),
        ArgSpec::option("--text", "TEXT").about("A string, stating the type"),
        ArgSpec::option_json("--json", "JSON").about("One JSON value"),
        ArgSpec::option("--text-file", "FILE").about("A string from a file, or - for stdin"),
        ArgSpec::option("--json-file", "FILE").about("One JSON value from a file, or - for stdin"),
        ArgSpec::option_i64("--text-fd", "N")
            .range(3, i64::from(i32::MAX))
            .about("A string from an inherited descriptor"),
        ArgSpec::option_i64("--json-fd", "N")
            .range(3, i64::from(i32::MAX))
            .about("One JSON value from an inherited descriptor"),
    ];
    if channels == Channels::Protected {
        args.push(
            ArgSpec::option("--text-env", "NAME")
                .about("A secret string from an environment variable"),
        );
        args.push(
            ArgSpec::flag("--text-prompt").about("A secret string asked for on the terminal"),
        );
    }
    if repeatable {
        args = args.into_iter().map(ArgSpec::repeatable).collect();
    }
    args
}

/// One item as argv names it, before anything is read.
pub(crate) enum Input {
    /// Positional TEXT: a string that never changes what type is there.
    Bare(String),
    Text(String),
    Json(DocumentValue),
    Source {
        source: ValueSource,
        json: bool,
    },
}

impl Input {
    /// Whether the value is on argv.
    pub(crate) fn is_literal(&self) -> bool {
        !matches!(self, Self::Source { .. })
    }

    /// Whether the value comes from a channel that only carries secrets.
    pub(crate) fn is_protected_source(&self) -> bool {
        matches!(
            self,
            Self::Source {
                source: ValueSource::Env(_) | ValueSource::Prompt,
                ..
            }
        )
    }

    /// Whether the value is known to be a string before it is read.
    pub(crate) fn is_text(&self) -> bool {
        matches!(
            self,
            Self::Bare(_) | Self::Text(_) | Self::Source { json: false, .. }
        )
    }

    pub(crate) fn read(self, budget: &mut Budget) -> Result<DocumentValue, CommandError> {
        let (source, json) = match self {
            Self::Bare(text) | Self::Text(text) => return Ok(DocumentValue::String(text)),
            Self::Json(value) => return Ok(value),
            Self::Source { source, json } => (source, json),
        };
        let failed = |error: agent_first_data::SourceError| CommandError::Runtime {
            // Over budget is one fact, whether a document or a value hit it.
            code: match error.code() {
                "value_source_too_large" => "document_too_large",
                code => code,
            },
            message: format!("{}: {error}", source.describe()),
        };
        // A protected source also keeps the narrower credential bound.
        let limit = match source {
            ValueSource::Env(_) | ValueSource::Prompt => budget.remaining().min(MAX_SECRET_BYTES),
            _ => budget.remaining(),
        };
        let text = source.read_capped(limit).map_err(failed)?;
        budget.charge(text.len());
        if !json {
            return Ok(DocumentValue::String(text));
        }
        value_from_type(ValueType::Json, Some(&text)).map_err(|_| {
            // The parser's own words would quote the input.
            CommandError::Runtime {
                code: "document_parse_failed",
                message: format!("{} is not one valid JSON value", source.describe()),
            }
        })
    }
}

fn refused(message: impl Into<String>) -> CliStop {
    CliStop::invalid_argument(&message.into(), "run the command with --help")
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
    if invocation.declares("field") {
        wanted.push("field");
    }
    let mut items = Vec::new();
    let mut field = None;
    let mut fields = HashSet::new();
    let mut streams = HashSet::new();
    for occurrence in invocation.occurrences(&wanted)? {
        let text = occurrence.text.unwrap_or_default();
        let number = occurrence.integer.and_then(|n| i32::try_from(n).ok());
        let source = |source, json| Input::Source { source, json };
        let file = |json| -> Result<Input, CliStop> {
            Ok(match text {
                "" => return Err(refused("a file path must not be empty")),
                "-" => source(ValueSource::Stdin, json),
                path => source(ValueSource::File(PathBuf::from(path)), json),
            })
        };
        let descriptor = |json| {
            number
                .map(|number| source(ValueSource::Fd(number), json))
                .ok_or_else(|| refused("a descriptor must be a number >= 3"))
        };
        let input = match occurrence.argument_id {
            "field" => {
                if !fields.insert(text.to_string()) {
                    return Err(refused(format!("field `{text}` is given more than once")));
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
            "text_file" => file(false)?,
            "json_file" => file(true)?,
            "text_fd" => descriptor(false)?,
            "json_fd" => descriptor(true)?,
            "text_env" => {
                if text.is_empty() || text.contains(['=', '\0']) {
                    return Err(refused(
                        "an environment variable name must be nonempty, without `=`",
                    ));
                }
                source(ValueSource::Env(text.to_string()), false)
            }
            _ => source(ValueSource::Prompt, false),
        };
        if let Input::Source { source, .. } = &input
            && matches!(source, ValueSource::Stdin | ValueSource::Fd(_))
            && !streams.insert(source.describe())
        {
            return Err(refused(format!(
                "{} may only be named once",
                source.describe()
            )));
        }
        items.push((field.take(), input));
    }
    Ok(items)
}
