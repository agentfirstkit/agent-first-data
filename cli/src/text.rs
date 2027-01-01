//! Text searches and count-guarded replacements.
pub(crate) mod lines;
mod search;
pub(crate) use search::compile;
pub(crate) use search::{Search, regex_arg};

use crate::command::Command;
use crate::document::file_argument;
use crate::input::{named_input, read_max_bytes};
use crate::item::Budget;
use crate::output::{about, build_error_event, file_error, source_error, write_raw};
use agent_first_data::ErrorBuilder;
use agent_first_data::cli::{
    ArgSpec, CliHandler, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter,
    ResolvedInvocation, SourceChannel, SourceError, SourcedArg, ValueSource,
};
use agent_first_data::file::FileError;
use agent_first_data::text::{TextError, TextFile};
use serde_json::{Value, json};

use std::path::{Path, PathBuf};

/// The largest count every supported target's `usize` holds.
pub(crate) const MAX_COUNT: i64 = u32::MAX as i64;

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

/// The `--text` of a command that looks for it.
pub(crate) fn sought(about: &str) -> SourcedArg {
    operand("--text", about)
}

fn old() -> SourcedArg {
    operand("--old", "Use --old=TEXT for leading dashes")
}

fn new() -> SourcedArg {
    operand(
        "--new",
        "Replacement or '' to delete. Use --new=TEXT for leading dashes",
    )
}

pub(super) fn commands(max_input_bytes: ArgSpec, protocol: &OutputSpec) -> Vec<CommandSpec> {
    let (sought, old, new) = (sought("Text or pattern to find"), old(), new());
    let ranged = |cmd: CommandSpec| {
        cmd.arg(regex_arg())
            .arg(
                ArgSpec::option("--from-line", "N")
                    .integer_in(1..=MAX_COUNT)
                    .about("Start line [1]"),
            )
            .arg(
                ArgSpec::option("--through-line", "N")
                    .integer_in(1..=MAX_COUNT)
                    .about("Last line, inclusive [EOF]"),
            )
    };
    let find_cmd = ranged(CommandSpec::new(["text", "find"]))
        .about("Count matches and list their starting lines [literal]")
        .arg(
            ArgSpec::positional("file", 0, "FILE")
                .nonempty()
                .about("UTF-8 file, or - for stdin"),
        )
        .sourced(&sought)
        .arg(max_input_bytes.clone())
        .arg(
            ArgSpec::option("--count", "N")
                .integer_in(0..=MAX_COUNT)
                .about("Require exactly N matches"),
        )
        .arg(
            ArgSpec::option("--capture", "GROUP")
                .nonempty()
                .about("Extract capture group index (0, 1, ...) or name; requires --regex"),
        )
        .combination(
            Combination::new("text-find")
                .action("text_find")
                .about("Search one UTF-8 file or stdin")
                .required(["file"])
                .optional([
                    "count",
                    "capture",
                    "max_input_bytes",
                    "regex",
                    "from_line",
                    "through_line",
                ])
                .group(sought.group().required())
                .output(protocol.clone()),
        );
    #[cfg(feature = "file")]
    let find_cmd = crate::file::list::with_filters(find_cmd)
        .arg(
            ArgSpec::option("--directory", "DIR")
                .nonempty()
                .about("Directory of UTF-8 files to search"),
        )
        .arg(ArgSpec::flag("--relative").about("Report paths relative to DIR, / separators"))
        .combination(
            Combination::new("text-find-directory")
                .action("text_find")
                .about("Search UTF-8 files in a directory")
                .required(["directory"])
                .optional(crate::file::list::FILTERS)
                .optional([
                    "relative",
                    "count",
                    "max_input_bytes",
                    "regex",
                    "from_line",
                    "through_line",
                ])
                .group(sought.group().required())
                .output(protocol.clone()),
        );
    vec![
        CommandSpec::new(["text"])
            .about("Find or replace UTF-8 text [literal]. Use --regex for patterns")
            .reference_note(
                "Matches are non-overlapping within the selected lines including their terminators. \
                 --regex uses Rust regular expressions and $1 or ${name} in replacements. $$ gives a dollar. Text from a file or descriptor \
                 keeps its final newline. These commands know nothing of fields, secrets, or \
                 syntax; change a value that has a path with `set` or `edit`.",
            ),
        lines::spec(protocol),
        find_cmd,
        ranged(CommandSpec::new(["text", "replace"]))
            .about("Replace non-overlapping matches [literal]. --regex expands $1 and ${name}. For fields use set")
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

                    .about("Exact matches, positive. Mismatch leaves file intact"),
            )
            .arg(ArgSpec::flag("--all").about("Replace every match, requiring at least one"))
            .arg(max_input_bytes)
            .arg(
                ArgSpec::option("--max-output-bytes", "BYTES")
                    .integer_in(0..=ArgSpec::MAX_INTEGER)
                    .default_integer(agent_first_data::document::DEFAULT_MAX_BYTES as i64)
                    .about("Final file size limit"),
            )
            .combination(
                Combination::new("text-replace")
                    .action("text_replace")
                    .required(["file"])
                    .group(agent_first_data::cli::ArgGroup::new(["count","all"])).optional(["max_input_bytes","max_output_bytes","regex","from_line","through_line"])
                    .group(old.group().required())
                    .group(new.group().required())
                    .output(protocol.clone()),
            ),
    ]
}

pub(super) fn handlers() -> [(&'static str, CliHandler<Command>); 3] {
    [
        ("text_lines", lines::bind),
        ("text_find", bind_find),
        ("text_replace", bind_replace),
    ]
}

pub(crate) struct TextCommand {
    file: PathBuf,
    max_bytes: u64,
    verb: Verb,
    lines: search::Lines,
}

enum Verb {
    Find {
        count: Option<usize>,
        capture: Option<String>,
        raw: bool,
        text: Search,
    },
    #[cfg(feature = "file")]
    FindDirectory {
        directory: crate::file::list::Directory,
        relative: bool,
        count: Option<usize>,
        text: Search,
    },
    Replace {
        old: Search,
        new: ValueSource,
        count: Option<usize>,
        max_output: u64,
    },
}

fn bind_find(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let text = source(invocation, "text")?;
    let raw = invocation.declares("raw");
    #[cfg(feature = "file")]
    if invocation.declares("directory") {
        if raw {
            return Err(CliStop::invalid_argument(
                "--raw is only supported with --capture on a single file",
                "Remove --raw or search one file with --capture",
            ));
        }
        let directory = crate::file::list::Directory::bind(invocation, "directory")?;
        let file = directory.root.clone();
        return Ok(Command::Text(TextCommand {
            file,
            max_bytes: read_max_bytes(invocation)?,
            lines: search::Lines::bind(invocation)?,
            verb: Verb::FindDirectory {
                directory,
                relative: invocation.flag("relative")?,
                count: invocation.optional_integer("count")?,
                text: Search::bind(invocation, text)?,
            },
        }));
    }
    let capture = crate::arguments::optional_string(invocation, "capture")?;
    let is_regex = invocation.declares("regex") && invocation.flag("regex")?;
    if capture.is_some() && !is_regex {
        return Err(CliStop::invalid_argument(
            "--capture requires --regex",
            "Add --regex to extract a capture group",
        ));
    }
    if raw && capture.is_none() {
        return Err(CliStop::invalid_argument(
            "--raw requires --capture",
            "Pass --capture GROUP with --regex and --raw",
        ));
    }
    let file = file_argument(invocation)?;
    if is_stdin(&file) && text == ValueSource::Stdin {
        return Err(CliStop::invalid_argument(
            "stdin may only be named once",
            "read FILE or the text from somewhere else",
        ));
    }
    Ok(Command::Text(TextCommand {
        file,
        max_bytes: read_max_bytes(invocation)?,
        lines: search::Lines::bind(invocation)?,
        verb: Verb::Find {
            count: invocation.optional_integer("count")?,
            capture,
            raw,
            text: Search::bind(invocation, text)?,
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
        lines: search::Lines::bind(invocation)?,
        verb: Verb::Replace {
            old: Search::bind(invocation, source(invocation, "old")?)?,
            new: source(invocation, "new")?,
            max_output: invocation.integer("max_output_bytes")?,
            // The registry starts the range at 1.
            count: if invocation.flag("all")? {
                None
            } else {
                Some(invocation.optional_integer("count")?.unwrap_or(1))
            },
        },
    }))
}

fn is_stdin(file: &Path) -> bool {
    file == Path::new("-")
}

/// Where an operand comes from, refusing here what argv alone shows is wrong.
pub(crate) fn source(
    invocation: &ResolvedInvocation,
    operand: &str,
) -> Result<ValueSource, CliStop> {
    let source = invocation.source(operand)?;
    if operand != "new" && source == ValueSource::Literal(String::new()) {
        return Err(CliStop::invalid_argument(
            &TextError::EmptySearch.to_string(),
            "pass the text to look for",
        ));
    }
    Ok(source)
}

pub(crate) enum Failure {
    /// The text and the file do not agree, or the file could not be changed.
    Text(TextError),
    /// What to read could not be obtained: an operand, or the file searched.
    Source(SourceError),
    Pattern(&'static str, &'static str),
    TooLarge,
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
    pub(crate) fn describe(&self, file: &ValueSource) -> ErrorBuilder {
        let error = match self {
            Self::Text(TextError::File(error)) => return file_error(error),
            Self::Source(error) => return source_error(error),
            Self::Pattern(code, message) => return agent_first_data::json_error(code, message),
            Self::TooLarge => {
                return agent_first_data::json_error(
                    "replacement_too_large",
                    "Replacement would exceed the final file size limit",
                )
                .hint("Check the replacement or raise --max-output-bytes");
            }
            Self::Text(error) => error,
        };
        about(error.into(), Some(file)).hint(hint(error))
    }
}

/// What to do about text that does not fit the file.
pub(crate) fn hint(error: &TextError) -> &'static str {
    match error {
        TextError::CountMismatch { actual: 0, .. } => {
            "nothing was changed; compare the text with the file, line endings included"
        }
        TextError::CountMismatch { .. } => {
            "nothing was changed; run `afdata text find` to see the lines"
        }
        TextError::InvalidLine => {
            "pass one line without its ending; `contains` finds text that spans lines"
        }
        _ => "pass the text to look for",
    }
}

pub(crate) fn read(
    operand: &str,
    source: &ValueSource,
    budget: &mut Budget,
) -> Result<String, Failure> {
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
        match self.apply(&file) {
            Ok(Outcome::Json(payload)) => emitter.finish_result(payload),
            Ok(Outcome::Raw(bytes)) => write_raw(emitter, &bytes),
            Err(failure) => emitter.finish(build_error_event(failure.describe(&file)), 1),
        }
    }

    fn apply(self, file: &ValueSource) -> Result<Outcome, Failure> {
        let name = self.file.display().to_string();
        let mut budget = Budget::new(self.max_bytes);
        match self.verb {
            Verb::Find {
                text,
                count,
                capture,
                raw,
            } => {
                let content = read("file", file, &mut budget)?;
                let needle = text.resolve("text", &mut budget)?;
                let region = self.lines.select(&content);
                let (mut found, captures) = if let Some(group) = capture.as_deref() {
                    let (m, vals) = needle.find_captures(&region, group)?;
                    (m, Some(vals))
                } else {
                    (needle.find(&region)?, None)
                };
                if let Some(expected) = count
                    && expected != found.count()
                {
                    return Err(TextError::CountMismatch {
                        expected,
                        actual: found.count(),
                    }
                    .into());
                }
                for line in &mut found.start_lines {
                    *line += self.lines.skip;
                }
                if raw {
                    let joined = captures.unwrap_or_default().join("\n");
                    return Ok(Outcome::Raw(joined.into_bytes()));
                }
                let mut payload = json!({
                    "code": "text_found",
                    "file": name,
                    "match_count": found.count(),
                    "start_lines": found.start_lines,
                });
                if let Some(vals) = captures
                    && let Some(obj) = payload.as_object_mut()
                {
                    obj.insert("captures".into(), json!(vals));
                }
                Ok(Outcome::Json(payload))
            }
            #[cfg(feature = "file")]
            Verb::FindDirectory {
                directory,
                relative,
                count,
                text,
            } => {
                let paths = directory.scan()?;
                let needle = text.resolve("text", &mut budget)?;
                let file_count = paths.len();
                let mut total_matches = 0usize;
                let mut matches = Vec::new();
                for path in paths {
                    let input = named_input(&path);
                    let content = read("file", &input, &mut budget)?;
                    let mut found = needle.find(&self.lines.select(&content))?;
                    if found.count() == 0 {
                        continue;
                    }
                    total_matches = total_matches.saturating_add(found.count());
                    for line in &mut found.start_lines {
                        *line += self.lines.skip;
                    }
                    let display = if relative {
                        path.strip_prefix(&directory.root)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .replace(std::path::MAIN_SEPARATOR, "/")
                    } else {
                        path.to_string_lossy().into_owned()
                    };
                    matches.push(json!({
                        "file": display,
                        "match_count": found.count(),
                        "start_lines": found.start_lines,
                    }));
                }
                if let Some(expected) = count
                    && expected != total_matches
                {
                    return Err(TextError::CountMismatch {
                        expected,
                        actual: total_matches,
                    }
                    .into());
                }
                Ok(Outcome::Json(json!({
                    "code": "text_found",
                    "directory": name,
                    "file_count": file_count,
                    "matched_file_count": matches.len(),
                    "match_count": total_matches,
                    "matches": matches,
                })))
            }
            Verb::Replace {
                old,
                new,
                count,
                max_output,
            } => {
                let mut file = TextFile::open(&self.file, budget.remaining())?;
                budget.charge(file.content().len());
                // Judged before a stream is consumed.
                file.ensure_replaceable()?;
                let old = old.resolve("old", &mut budget)?;
                let new = read("new", &new, &mut budget)?;
                let content = file.content();
                let region = self.lines.select(content);
                let limit = usize::try_from(max_output)
                    .unwrap_or(usize::MAX)
                    .checked_sub(content.len() - region.range.len())
                    .ok_or(Failure::TooLarge)?;
                let count = count.unwrap_or_else(|| old.count(&region).max(1));
                let replaced = old.replace(&region, &new, count, limit)?;
                let mut updated = content.to_owned();
                updated.replace_range(region.range, &replaced);
                file.set_content(updated);
                Ok(Outcome::Json(json!({
                    "code": "text_replaced",
                    "file": name,
                    "replaced_count": count,
                    "changed": file.save()?,
                })))
            }
        }
    }
}

enum Outcome {
    Json(Value),
    Raw(Vec<u8>),
}
