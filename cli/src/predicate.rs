//! Boolean answers and assertions share parsing and evaluation.
use crate::command::Command;
use crate::document::condition::{self, Condition};
use crate::document::read::{Reading, requests};
use crate::document::{CommandError, DocumentOptions, checked_path, file_argument};
use crate::input::{named_input, read_max_bytes};
use crate::item::Budget;
use crate::output::{about, build_error_event};
use crate::text;
use agent_first_data::cli::{
    ArgGroup, ArgSpec, CliHandler, CliStop, Combination, CommandSpec, ProcessEmitter,
    ResolvedInvocation, SourceError, ValueSource,
};
use agent_first_data::file::{FileError, Unsupported};

use agent_first_data::{ErrorBuilder, Event, json_error};
use serde_json::Value;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::PathBuf;

const NOTE: &str = "Use --when to skip a write, --expect to reject a write, assert to require truth. Capture bool --raw and check for errors before comparing with true or false.";

/// `not` alone, or beside a count it contradicts.
const NOT: &str = "not";

fn not_arg(about: &str) -> ArgSpec {
    ArgSpec::flag("--not").about(about)
}

fn count_arg() -> ArgSpec {
    ArgSpec::option("--count", "N")
        .integer_in(0..=text::MAX_COUNT)
        .about("Exact count, zero allowed [at least one]")
}

/// The four commands of both roles. `max_input_bytes` is for the text ones;
/// `document` starts a command that reads and addresses a document, and
/// `reading` a combination with its options.
pub(super) fn commands(
    max_input_bytes: &ArgSpec,
    document: impl Fn(CommandSpec) -> CommandSpec,
    reading: impl Fn(&str, &str, &[&str], &[&str]) -> Combination,
) -> Vec<CommandSpec> {
    let output = crate::registry::protocol_output();
    let mut commands = Vec::new();
    for (role, about, verb) in [
        (
            "bool",
            "True and false both exit 0. Use assert for truth, --when or --expect for writes.",
            "Return whether",
        ),
        (
            "assert",
            "Require truth. False and errors exit 1.",
            "Require that",
        ),
    ] {
        commands.push(CommandSpec::new([role]).about(about).reference_note(NOTE));
        for (name, action, sought, condition) in [
            (
                "contains",
                "contains",
                text::sought("Text to look for"),
                "a UTF-8 file contains text",
            ),
            (
                "has-line",
                "has_line",
                text::sought("The whole line, without its line ending"),
                "a UTF-8 file has a line that is exactly this text",
            ),
        ] {
            let mut spec = CommandSpec::new([role, name]);
            let mut shape = Combination::new(format!("{role}-{name}"));
            if name == "contains" {
                spec = spec.arg(text::regex_arg());
                shape = shape.optional(["regex"]);
            }
            commands.push(
                spec.about(format!("{verb} {condition}"))
                    .arg(
                        ArgSpec::positional("file", 0, "FILE")
                            .nonempty()
                            .about("UTF-8 file, or - for stdin"),
                    )
                    .sourced(&sought)
                    .arg(not_arg("Hold only if there is no occurrence"))
                    .arg(count_arg())
                    .arg(max_input_bytes.clone())
                    .combination(
                        shape
                            .action(format!("{role}_{action}"))
                            .required(["file"])
                            .optional(["max_input_bytes"])
                            .group(sought.group().required())
                            .group(ArgGroup::new([NOT, "count"]))
                            .output(output.clone()),
                    ),
            );
        }
        commands.push(
            CommandSpec::new([role, "same-bytes"])
                .about(format!("{verb} two inputs contain identical bytes"))
                .arg(
                    ArgSpec::positional("file", 0, "FILE")
                        .nonempty()
                        .about("First input"),
                )
                .arg(
                    ArgSpec::positional("other", 1, "OTHER")
                        .nonempty()
                        .about("Second input"),
                )
                .arg(not_arg("Require different bytes"))
                .arg(
                    ArgSpec::option("--max-input-bytes", "BYTES")
                        .integer_in(1..=ArgSpec::MAX_INTEGER)
                        .about("Total bytes"),
                )
                .combination(
                    Combination::new(format!("{role}-same-bytes"))
                        .action(format!("{role}_same_bytes"))
                        .required(["file", "other"])
                        .optional([NOT, "max_input_bytes"])
                        .output(output.clone()),
                ),
        );
        #[cfg(feature = "file")]
        commands.push(
            CommandSpec::new([role, "file-hash"])
                .about(format!(
                    "{verb} a file's SHA-256 or SHA-512 digest matches --equals"
                ))
                .arg(
                    ArgSpec::positional("file", 0, "FILE")
                        .nonempty()
                        .about("File to hash, or - for stdin"),
                )
                .arg(
                    ArgSpec::option("--equals", "HEX")
                        .nonempty()
                        .about("Expected hexadecimal digest (case-insensitive)"),
                )
                .arg(
                    ArgSpec::option("--algorithm", "ALG")
                        .one_of(["sha256", "sha512"])
                        .default("sha256")
                        .about("Digest algorithm"),
                )
                .arg(not_arg("Require a different digest"))
                .combination(
                    Combination::new(format!("{role}-file-hash"))
                        .action(format!("{role}_file_hash"))
                        .required(["file", "equals"])
                        .optional(["algorithm", NOT])
                        .output(output.clone()),
                ),
        );
        let path = |about: &str| ArgSpec::positional("path", 1, "PATH").about(about);
        let quantified = |cmd: CommandSpec| {
            cmd.arg(ArgSpec::option("--any", "PARENT").about("At least one child must match"))
                .arg(ArgSpec::option("--all", "PARENT").about(
                    "Every child must match, including vacuous success for an empty container",
                ))
                .arg(ArgSpec::option("--none", "PARENT").about("No child may match"))
        };
        commands.push(
            quantified(document(CommandSpec::new([role, "has"]).about(format!(
                "{verb} PATH exists in a document; null counts as present"
            ))))
            .arg(path(
                "JSON Pointer such as /server/port; with a quantifier, relative to each child",
            ))
            .arg(not_arg(
                "Negate final answer, including any quantifier. Errors stay errors",
            ))
            .combination(
                reading(
                    &format!("{role}-has"),
                    &format!("{role}_has"),
                    &["file"],
                    &["path", NOT],
                )
                .group(ArgGroup::new(["any", "all", "none"]))
                .output(output.clone()),
            ),
        );
        let terminal = || {
            ArgSpec::flag("--result")
                .about("Single result, no data. PATH from result payload. Excludes --input-format")
        };
        for (name, ids, description) in [
            (
                "equals",
                condition::EQUALITY.as_slice(),
                "all typed equality or inequality tests hold at PATH",
            ),
            (
                "compare",
                condition::ORDERED.as_slice(),
                "all numeric, timestamp, string or regex tests hold at PATH",
            ),
        ] {
            let mut cmd = quantified(document(
                CommandSpec::new([role, name]).about(format!("{verb} {description}")),
            ))
            .arg(path("JSON Pointer, relative to each child when quantified"))
            .arg(not_arg("Negate the combined answer"))
            .arg(terminal());
            for id in ids {
                cmd = cmd.arg(condition::argument(id).repeatable());
            }
            commands.push(
                cmd.combination(
                    reading(
                        &format!("{role}-{name}"),
                        &format!("{role}_{name}"),
                        &["file"],
                        &["path", NOT, "result"],
                    )
                    .group(ArgGroup::new(["any", "all", "none"]))
                    .group(ArgGroup::new(ids.iter().copied()).repeatable().required())
                    .output(output.clone()),
                ),
            );
        }
        if role == "bool" {
            for cmd in commands.iter_mut().filter(|c| !c.combinations.is_empty()) {
                crate::registry::allow_raw(cmd);
            }
        }
    }
    commands
}

pub(super) fn handlers() -> Vec<(&'static str, CliHandler<Command>)> {
    #[cfg_attr(not(feature = "file"), allow(unused_mut))]
    let mut handlers: Vec<(&'static str, CliHandler<Command>)> = vec![
        ("bool_same_bytes", |call| bind_bytes(Role::Bool, call)),
        ("assert_same_bytes", |call| bind_bytes(Role::Assert, call)),
        ("bool_compare", |call| bind_comparison(Role::Bool, call)),
        ("assert_compare", |call| bind_comparison(Role::Assert, call)),
        ("bool_contains", |call| bind_text(Role::Bool, call, false)),
        ("bool_has_line", |call| bind_text(Role::Bool, call, true)),
        ("bool_has", |call| {
            bind_document(Role::Bool, call, Vec::new())
        }),
        ("bool_equals", |call| bind_comparison(Role::Bool, call)),
        ("assert_contains", |call| {
            bind_text(Role::Assert, call, false)
        }),
        ("assert_has_line", |call| {
            bind_text(Role::Assert, call, true)
        }),
        ("assert_has", |call| {
            bind_document(Role::Assert, call, Vec::new())
        }),
        ("assert_equals", |call| bind_comparison(Role::Assert, call)),
    ];
    #[cfg(feature = "file")]
    handlers.extend([
        (
            "bool_file_hash",
            (|call| bind_file_hash(Role::Bool, call)) as CliHandler<Command>,
        ),
        (
            "assert_file_hash",
            (|call| bind_file_hash(Role::Assert, call)) as CliHandler<Command>,
        ),
    ]);
    handlers
}

pub(crate) struct PredicateCommand {
    role: Role,
    raw: bool,
    negated: bool,
    file: PathBuf,
    question: Question,
}

/// What an answer of "no" is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// An answer like any other.
    Bool,
    /// A failure to report.
    Assert,
}

enum Question {
    Bytes {
        other: ValueSource,
        max_bytes: Option<u64>,
    },
    #[cfg(feature = "file")]
    FileHash {
        algorithm: crate::file::hash::Algorithm,
        expected: String,
    },
    Text {
        whole_line: bool,
        text: text::Search,
        count: Option<usize>,
        max_bytes: u64,
    },
    Document {
        path: String,
        terminal: bool,
        each: Option<(&'static str, String)>,
        /// The value to equal, or none to ask only whether PATH exists.
        expected: Vec<Condition>,
        options: DocumentOptions,
    },
}

fn bind_text(
    role: Role,
    invocation: &ResolvedInvocation,
    whole_line: bool,
) -> Result<Command, CliStop> {
    let file = file_argument(invocation)?;
    let text = text::source(invocation, "text")?;
    if whole_line && let ValueSource::Literal(line) = &text {
        // An empty text finds no line, and is judged by the rule alone.
        agent_first_data::text::find_lines("", line)
            .map_err(|error| CliStop::invalid_argument(&error.to_string(), text::hint(&error)))?;
    }
    refuse_second_stdin(&file, &text)?;
    Ok(Command::Predicate(PredicateCommand {
        role,
        raw: invocation.declares("raw") && invocation.flag("raw")?,
        negated: invocation.flag(NOT)?,
        file,
        question: Question::Text {
            whole_line,
            text: text::Search::bind(invocation, text)?,
            count: invocation.optional_integer("count")?,
            max_bytes: read_max_bytes(invocation)?,
        },
    }))
}

fn bind_bytes(role: Role, invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let file = file_argument(invocation)?;
    let other = named_input(std::path::Path::new(invocation.text("other")?));
    refuse_second_stdin(&file, &other)?;
    Ok(Command::Predicate(PredicateCommand {
        role,
        raw: invocation.declares("raw") && invocation.flag("raw")?,
        negated: invocation.flag(NOT)?,
        file,
        question: Question::Bytes {
            other,
            max_bytes: invocation.optional_integer::<u64>("max_input_bytes")?,
        },
    }))
}

#[cfg(feature = "file")]
fn bind_file_hash(role: Role, invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let algorithm = crate::file::hash::parse_algorithm(invocation.text("algorithm")?)?;
    let expected = invocation.text("equals")?.to_owned();
    crate::file::hash::validate_hex("--equals", algorithm, &expected)?;
    Ok(Command::Predicate(PredicateCommand {
        role,
        raw: invocation.declares("raw") && invocation.flag("raw")?,
        negated: invocation.flag(NOT)?,
        file: file_argument(invocation)?,
        question: Question::FileHash {
            algorithm,
            expected,
        },
    }))
}
fn bind_comparison(role: Role, a: &ResolvedInvocation) -> Result<Command, CliStop> {
    let ids = if a.action_id().ends_with("_equals") {
        condition::EQUALITY.as_slice()
    } else {
        condition::ORDERED.as_slice()
    };
    let comparisons = a
        .occurrences(ids)?
        .into_iter()
        .map(|arg| Condition::new("", arg.argument_id, arg.text.unwrap_or_default()))
        .collect::<Result<Vec<_>, _>>()?;
    bind_document(role, a, comparisons)
}

fn bind_document(
    role: Role,
    invocation: &ResolvedInvocation,
    expected: Vec<Condition>,
) -> Result<Command, CliStop> {
    let file = file_argument(invocation)?;
    let path = checked_path("PATH", invocation.optional_text("path")?.unwrap_or(""))?;
    let mut each = None;
    for key in ["any", "all", "none"] {
        if invocation.declares(key)
            && let Some(parent) = invocation.optional_text(key)?
        {
            each = Some((key, checked_path(&format!("--{key}"), parent)?));
        }
    }
    let options = DocumentOptions::from_invocation(invocation)?;
    let terminal = invocation.declares("result") && invocation.flag("result")?;
    if terminal && options.input_format.is_some() {
        return Err(CliStop::invalid_argument(
            "Conflicting formats",
            "Use --result alone for event input",
        ));
    }
    options.require_in_scope(&requests(
        std::slice::from_ref(&path),
        each.as_ref().map(|v| v.1.as_str()),
    )?)?;
    Ok(Command::Predicate(PredicateCommand {
        role,
        raw: invocation.declares("raw") && invocation.flag("raw")?,
        negated: invocation.flag(NOT)?,
        file,
        question: Question::Document {
            path,
            terminal,
            each,
            expected,
            options,
        },
    }))
}

fn refuse_second_stdin(file: &std::path::Path, other: &ValueSource) -> Result<(), CliStop> {
    if named_input(file) == ValueSource::Stdin && *other == ValueSource::Stdin {
        return Err(CliStop::invalid_argument(
            "stdin may only be named once",
            "read FILE or the value from somewhere else",
        ));
    }
    Ok(())
}

/// A question that was judged: the answer before `--not`, and what an assertion
/// reports of it. None of it repeats what the input holds or what was sought.
struct Judged {
    holds: bool,
    predicate: &'static str,
    message: String,
    hint: Option<&'static str>,
    fields: Vec<(&'static str, Value)>,
}

impl PredicateCommand {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let file = named_input(&self.file);
        let simple = |holds: bool, predicate: &'static str| Judged {
            holds,
            predicate,
            message: format!("Condition {predicate} failed"),
            fields: Vec::new(),
            hint: None,
        };
        let judged = match self.question {
            Question::Bytes { other, max_bytes } => compare_bytes(&file, &other, max_bytes)
                .map(|same| simple(same, "same_bytes"))
                .map_err(|error| error.event(Some(&file)).0),
            #[cfg(feature = "file")]
            Question::FileHash {
                algorithm,
                expected,
            } => crate::file::hash::hash_path(&self.file, algorithm)
                .map(|(digest, _)| {
                    let holds = digest.eq_ignore_ascii_case(&expected);
                    Judged {
                        holds,
                        predicate: "file_hash",
                        message: "Computed file digest does not match --equals".to_owned(),
                        hint: None,
                        fields: vec![
                            ("algorithm", Value::String(algorithm.name().to_owned())),
                            (
                                "expected_hash",
                                Value::String(expected.to_ascii_lowercase()),
                            ),
                            ("actual_hash", Value::String(digest)),
                        ],
                    }
                })
                .map_err(|source| {
                    let error = agent_first_data::file::FileError::Io {
                        action: "hash",
                        path: self.file.clone(),
                        source,
                    };
                    build_error_event(ErrorBuilder::from(&error))
                }),
            Question::Text {
                whole_line,
                text,
                count,
                max_bytes,
            } => judge_text(&file, whole_line, text, count, self.negated, max_bytes)
                .map_err(|failure| build_error_event(failure.describe(&file))),
            Question::Document {
                path,
                terminal,
                each,
                expected,
                options,
            } => judge_document(
                &file,
                &path,
                each,
                expected,
                self.negated,
                &options,
                terminal,
            )
            .map_err(|error| error.event(Some(&file)).0),
        };
        match judged {
            Err(event) => emitter.finish(event, 1),
            Ok(judged) => {
                let matched = judged.holds != self.negated;
                if self.role == Role::Assert && !matched {
                    return emitter.finish(judged.failure(self.negated, &file), 1);
                }
                if self.raw {
                    crate::output::write_raw(emitter, matched.to_string().as_bytes())
                } else {
                    emitter.finish_result(serde_json::json!({"matched":matched}))
                }
            }
        }
    }
}

impl Judged {
    fn failure(self, negated: bool, file: &ValueSource) -> Event {
        let builder: ErrorBuilder = json_error("assertion_failed", &self.message)
            .hint(self.hint)
            .retryable(false)
            .field("predicate", self.predicate.into())
            .field("negated", negated.into());
        let builder = self
            .fields
            .into_iter()
            .fold(builder, |builder, (name, value)| builder.field(name, value));
        build_error_event(about(builder, Some(file)))
    }
}

fn judge_text(
    file: &ValueSource,
    whole_line: bool,
    text: text::Search,
    count: Option<usize>,
    negated: bool,
    max_bytes: u64,
) -> Result<Judged, text::Failure> {
    let mut budget = Budget::new(max_bytes);
    let content = text::read("file", file, &mut budget)?;
    let needle = text.resolve("text", &mut budget)?;
    let actual = needle.count_all(&content, whole_line)?;
    let times = |count: usize| match count {
        1 => "once".to_owned(),
        count => format!("{count} times"),
    };
    let (predicate, subject) = if whole_line {
        ("has_line", "the line")
    } else {
        ("contains", "the text")
    };
    let expected = match count {
        Some(count) => times(count),
        None if negated => "not at all".to_owned(),
        None => "at least once".to_owned(),
    };
    let mut fields = vec![("actual_count", actual.into())];
    if let Some(count) = count {
        fields.push(("expected_count", count.into()));
    }
    Ok(Judged {
        holds: count.map_or(actual > 0, |count| actual == count),
        predicate,
        message: format!(
            "{subject} occurs {}, and was expected {expected}",
            times(actual)
        ),
        hint: None,
        fields,
    })
}

fn open<'a>(
    file: &ValueSource,
    options: &'a DocumentOptions,
    budget: &mut Budget,
    terminal: bool,
) -> Result<Reading<'a>, CommandError> {
    if terminal {
        Reading::terminal(file, options, budget)
    } else {
        Reading::open(file, options, budget)
    }
}

fn judge_document(
    file: &ValueSource,
    path: &str,
    each: Option<(&'static str, String)>,
    expected: Vec<Condition>,
    negated: bool,
    options: &DocumentOptions,
    terminal: bool,
) -> Result<Judged, CommandError> {
    let mut budget = options.budget();
    let reading = open(file, options, &mut budget, terminal)?;
    let holds_at = |path: &str| -> Result<bool, CommandError> {
        if expected.is_empty() {
            return match reading.place(path, false)?.1 {
                Ok(_) => Ok(true),
                Err(e) if e.is_address_miss() => Ok(false),
                Err(e) => Err(e.into()),
            };
        }
        let (mut route, found) = reading.disclosing(path)?;
        let v = found?;
        reading.deliver(&mut route, v, path)?;
        let mut matched = true;
        for cond in &expected {
            matched &= cond.matches(v, path)?;
        }
        Ok(matched)
    };
    let predicate = if expected.is_empty() {
        "has"
    } else {
        "comparison"
    };
    let mut fields = vec![("path", path.into())];
    let Some((mode, each)) = each else {
        let hint = None;
        let holds = holds_at(path)?;
        let place = place(path);
        return Ok(Judged {
            holds,
            predicate,
            message: match (predicate, negated) {
                ("has", false) => format!("{place} does not exist"),
                ("has", true) => format!("{place} exists, and was expected not to"),
                (_, false) => format!("{place} does not hold the expected value"),
                (_, true) => format!("{place} holds the value it was expected not to"),
            },
            hint,
            fields,
        });
    };
    fields.push((mode, each.clone().into()));
    let mut holds = mode != "any";
    for child in reading.children_of(&each)? {
        let hit = holds_at(&format!("{child}{path}"))?;
        match mode {
            "all" => holds &= hit,
            "none" => holds &= !hit,
            _ => holds |= hit,
        }
    }
    Ok(Judged {
        holds,
        predicate,
        message: format!(
            "Condition --{mode} at {} did not meet the assertion",
            place(&each)
        ),
        hint: None,
        fields,
    })
}

/// A path in words.
fn place(path: &str) -> String {
    if path.is_empty() {
        "the document root".to_owned()
    } else {
        format!("path `{path}`")
    }
}

enum ByteStream<'a> {
    File { file: File, path: PathBuf, len: u64 },
    Stdin(io::StdinLock<'a>),
}

impl ByteStream<'_> {
    fn open(source: &ValueSource) -> Result<Self, CommandError> {
        match source {
            ValueSource::File(path) => {
                let file = match File::open(path) {
                    Ok(file) => file,
                    Err(_) if cfg!(windows) && path.is_dir() => {
                        return Err(SourceError::File(FileError::Unsupported {
                            path: path.clone(),
                            reason: Unsupported::Directory,
                        })
                        .into());
                    }
                    Err(error) => {
                        return Err(SourceError::File(FileError::Io {
                            action: "open",
                            path: path.clone(),
                            source: error,
                        })
                        .into());
                    }
                };
                let meta = file.metadata().map_err(|error| {
                    SourceError::File(FileError::Io {
                        action: "inspect",
                        path: path.clone(),
                        source: error,
                    })
                })?;
                if meta.is_dir() {
                    return Err(SourceError::File(FileError::Unsupported {
                        path: path.clone(),
                        reason: Unsupported::Directory,
                    })
                    .into());
                }
                if !meta.is_file() {
                    return Err(SourceError::File(FileError::Unsupported {
                        path: path.clone(),
                        reason: Unsupported::SpecialFile,
                    })
                    .into());
                }
                Ok(Self::File {
                    file,
                    path: path.clone(),
                    len: meta.len(),
                })
            }
            ValueSource::Stdin => Ok(Self::Stdin(io::stdin().lock())),
            _ => Err(SourceError::Unreadable {
                action: "read",
                origin: source.describe(),
                source: io::Error::new(io::ErrorKind::Unsupported, "expected a file or stdin"),
            }
            .into()),
        }
    }

    fn file_len(&self) -> Option<u64> {
        match self {
            Self::File { len, .. } => Some(*len),
            Self::Stdin(_) => None,
        }
    }

    fn too_large(&self, max_bytes: u64) -> CommandError {
        match self {
            Self::File { path, .. } => SourceError::File(FileError::TooLarge {
                path: path.clone(),
                max_bytes,
            })
            .into(),
            Self::Stdin(_) => SourceError::TooLarge {
                origin: "stdin".to_owned(),
                max_bytes,
            }
            .into(),
        }
    }

    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, CommandError> {
        let mut filled = 0;
        while filled < buf.len() {
            let read = match self {
                Self::File { file, path, .. } => {
                    file.read(&mut buf[filled..]).map_err(|error| {
                        SourceError::File(FileError::Io {
                            action: "read",
                            path: path.clone(),
                            source: error,
                        })
                    })?
                }
                Self::Stdin(stdin) => {
                    stdin
                        .read(&mut buf[filled..])
                        .map_err(|error| SourceError::Unreadable {
                            action: "read",
                            origin: "stdin".to_owned(),
                            source: error,
                        })?
                }
            };
            if read == 0 {
                break;
            }
            filled += read;
        }
        Ok(filled)
    }
}

fn compare_bytes(
    left_source: &ValueSource,
    right_source: &ValueSource,
    max_bytes: Option<u64>,
) -> Result<bool, CommandError> {
    let mut left = ByteStream::open(left_source)?;
    let mut right = ByteStream::open(right_source)?;
    if max_bytes.is_none()
        && let (Some(left_len), Some(right_len)) = (left.file_len(), right.file_len())
        && left_len != right_len
    {
        return Ok(false);
    }
    const CHUNK: usize = 65536;
    let mut left_buf = vec![0u8; CHUNK];
    let mut right_buf = vec![0u8; CHUNK];
    let mut remaining = max_bytes;
    loop {
        let left_cap = match remaining {
            Some(rem) => CHUNK.min(rem.saturating_add(1) as usize),
            None => CHUNK,
        };
        let n_left = left.read_chunk(&mut left_buf[..left_cap])?;
        if let Some(ref mut rem) = remaining {
            if n_left as u64 > *rem {
                return Err(left.too_large(max_bytes.unwrap_or(0)));
            }
            *rem -= n_left as u64;
        }
        let right_cap = match remaining {
            Some(rem) => CHUNK.min(rem.saturating_add(1) as usize),
            None => CHUNK,
        };
        let n_right = right.read_chunk(&mut right_buf[..right_cap])?;
        if let Some(ref mut rem) = remaining {
            if n_right as u64 > *rem {
                return Err(right.too_large(max_bytes.unwrap_or(0)));
            }
            *rem -= n_right as u64;
        }
        if n_left != n_right || left_buf[..n_left] != right_buf[..n_right] {
            return Ok(false);
        }
        if n_left == 0 {
            return Ok(true);
        }
    }
}
