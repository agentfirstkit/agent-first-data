//! `afdata text`: find and replace exact text, held to a stated count.

use crate::command::Command;
use crate::document::file_argument;
use crate::input::{named_input, read_max_bytes};
use crate::item::Budget;
use crate::output::{about, build_error_event, file_error, source_error};
use agent_first_data::ErrorBuilder;
use agent_first_data::cli::{
    ArgSpec, CliHandler, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter,
    ResolvedInvocation, SourceChannel, SourceError, SourcedArg, ValueSource,
};
use agent_first_data::file::FileError;
use agent_first_data::text::{self, TextError, TextFile};
use serde_json::{Value, json};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

/// The largest count every supported target's `usize` holds.
const MAX_COUNT: i64 = u32::MAX as i64;

fn operand(name: &str, about: &str) -> SourcedArg {
    SourcedArg::new(
        name,
        [
            SourceChannel::Argv,
            SourceChannel::File,
            SourceChannel::Fd,
            SourceChannel::Env,
        ],
    )
    .value_name("TEXT")
    .about(about)
}

fn sought() -> SourcedArg {
    operand("--text", "Exact text to find")
}

fn old() -> SourcedArg {
    operand("--old", "Exact text to replace")
}

fn new() -> SourcedArg {
    operand("--new", "Text to put there, or '' to delete")
}

pub(super) fn commands(max_input_bytes: ArgSpec, protocol: &OutputSpec) -> Vec<CommandSpec> {
    let (sought, old, new) = (sought(), old(), new());
    vec![
        CommandSpec::new(["text"])
            .about("Find or replace exact text in any UTF-8 file")
            .reference_note(
                "Text matches byte for byte, left to right, without overlap: no patterns, and no \
                 folding of case, whitespace, or line endings. Text from a file or descriptor \
                 keeps its final newline. These commands know nothing of fields, secrets, or \
                 syntax; change a value that has a path with `set` or `edit`.",
            ),
        CommandSpec::new(["text", "find"])
            .about("Count exact text in a file and list the line each occurrence starts on")
            .arg(
                ArgSpec::positional("file", 0, "FILE")
                    .nonempty()
                    .about("UTF-8 file, or - for stdin"),
            )
            .sourced(&sought)
            .arg(
                ArgSpec::option("--count", "N")
                    .integer_in(0..=MAX_COUNT)
                    .about("Fail unless the text occurs exactly N times; 0 for not at all"),
            )
            .arg(max_input_bytes.clone())
            .combination(
                Combination::new("text-find")
                    .action("text_find")
                    .required(["file"])
                    .optional(["count", "max_input_bytes"])
                    .group(sought.group().required())
                    .output(protocol.clone()),
            ),
        CommandSpec::new(["text", "replace"])
            .about("Replace every occurrence of exact text, if there are as many as stated")
            .arg(
                ArgSpec::positional("file", 0, "FILE")
                    .nonempty()
                    .about("UTF-8 file to change"),
            )
            .sourced(&old)
            .sourced(&new)
            .arg(
                ArgSpec::option("--count", "N")
                    .integer_in(1..=MAX_COUNT)
                    .default_integer(1)
                    .about("How many times the text must occur; otherwise nothing changes"),
            )
            .arg(max_input_bytes)
            .combination(
                Combination::new("text-replace")
                    .action("text_replace")
                    .required(["file"])
                    .optional(["count", "max_input_bytes"])
                    .group(old.group().required())
                    .group(new.group().required())
                    .output(protocol.clone()),
            ),
    ]
}

pub(super) fn handlers() -> [(&'static str, CliHandler<Command>); 2] {
    [("text_find", bind_find), ("text_replace", bind_replace)]
}

pub(crate) struct TextCommand {
    file: PathBuf,
    max_bytes: u64,
    verb: Verb,
}

enum Verb {
    Find {
        text: ValueSource,
        count: Option<usize>,
    },
    Replace {
        old: ValueSource,
        new: ValueSource,
        count: NonZeroUsize,
    },
}

fn bind_find(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let file = file_argument(invocation)?;
    let text = source(invocation, "text")?;
    if is_stdin(&file) && text == ValueSource::Stdin {
        return Err(CliStop::invalid_argument(
            "stdin may only be named once",
            "read FILE or the text from somewhere else",
        ));
    }
    Ok(Command::Text(TextCommand {
        file,
        max_bytes: read_max_bytes(invocation)?,
        verb: Verb::Find {
            text,
            count: invocation.optional_integer("count")?,
        },
    }))
}

fn bind_replace(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let file = file_argument(invocation)?;
    if is_stdin(&file) {
        return Err(CliStop::invalid_argument(
            "`-` is not a valid FILE for a replacement, which changes a file in place",
            "pass the file to change",
        ));
    }
    Ok(Command::Text(TextCommand {
        file,
        max_bytes: read_max_bytes(invocation)?,
        verb: Verb::Replace {
            old: source(invocation, "old")?,
            new: source(invocation, "new")?,
            // The registry starts the range at 1.
            count: NonZeroUsize::new(invocation.integer("count")?).unwrap_or(NonZeroUsize::MIN),
        },
    }))
}

fn is_stdin(file: &Path) -> bool {
    file == Path::new("-")
}

/// Where an operand comes from, refusing here what argv alone shows is wrong.
fn source(invocation: &ResolvedInvocation, operand: &str) -> Result<ValueSource, CliStop> {
    let source = invocation.source(operand)?;
    if operand != "new" && source == ValueSource::Literal(String::new()) {
        return Err(CliStop::invalid_argument(
            &TextError::EmptySearch.to_string(),
            "pass the text to look for",
        ));
    }
    Ok(source)
}

enum Failure {
    /// The text and the file do not agree, or the file could not be changed.
    Text(TextError),
    /// What to read could not be obtained: an operand, or the file searched.
    Source(SourceError),
}

impl From<TextError> for Failure {
    fn from(error: TextError) -> Self {
        Self::Text(error)
    }
}

impl From<FileError> for Failure {
    fn from(error: FileError) -> Self {
        Self::Text(error.into())
    }
}

impl From<SourceError> for Failure {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}

impl Failure {
    /// `replacing` says which command asked: only one could have changed the
    /// file, and only the other lists lines.
    fn describe(&self, file: &ValueSource, replacing: bool) -> ErrorBuilder {
        let error = match self {
            Self::Text(TextError::File(error)) => return file_error(error),
            Self::Source(error) => return source_error(error),
            Self::Text(error) => error,
        };
        let hint = match (error, replacing) {
            (TextError::CountMismatch { actual: 0, .. }, true) => {
                "nothing was changed; compare the text with the file, line endings included"
            }
            (TextError::CountMismatch { .. }, true) => {
                "nothing was changed; run `afdata text find` to see the lines"
            }
            (TextError::CountMismatch { actual: 0, .. }, false) => {
                "compare the text with the file, line endings included"
            }
            (TextError::CountMismatch { .. }, false) => "leave out --count to see the lines",
            _ => "pass the text to look for",
        };
        about(error.into(), Some(file)).hint(hint)
    }
}

fn read(operand: &str, source: &ValueSource, budget: &mut Budget) -> Result<String, Failure> {
    // The budget is for what comes from outside argv.
    if let ValueSource::Literal(text) = source {
        return Ok(text.clone());
    }
    let text = source.read_capped(operand, budget.remaining())?;
    budget.charge(text.len());
    Ok(text)
}

impl TextCommand {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let file = named_input(&self.file);
        let replacing = matches!(self.verb, Verb::Replace { .. });
        match self.apply(&file) {
            Ok(payload) => emitter.finish_result(payload),
            Err(failure) => {
                emitter.finish(build_error_event(failure.describe(&file, replacing)), 1)
            }
        }
    }

    fn apply(self, file: &ValueSource) -> Result<Value, Failure> {
        let name = self.file.display().to_string();
        let mut budget = Budget::new(self.max_bytes);
        match self.verb {
            Verb::Find { text, count } => {
                let content = read("file", file, &mut budget)?;
                let found = text::find(&content, &read("text", &text, &mut budget)?)?;
                if let Some(count) = count {
                    found.expect(count)?;
                }
                Ok(json!({
                    "code": "text_found",
                    "file": name,
                    "match_count": found.count(),
                    "start_lines": found.start_lines,
                }))
            }
            Verb::Replace { old, new, count } => {
                let mut file = TextFile::open(&self.file, budget.remaining())?;
                budget.charge(file.content().len());
                // Judged before a stream is consumed.
                file.ensure_replaceable()?;
                let old = read("old", &old, &mut budget)?;
                let new = read("new", &new, &mut budget)?;
                file.replace(&old, &new, count)?;
                Ok(json!({
                    "code": "text_replaced",
                    "file": name,
                    "replaced_count": count.get(),
                    "changed": file.save()?,
                }))
            }
        }
    }
}
