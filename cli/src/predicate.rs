//! `afdata test` and `afdata assert`: one question about a text or a document,
//! answered by the exit code.
//!
//! Exit 0 is "it holds", 1 is "it was judged and does not hold", and 2 is "it
//! could not be judged": a bad call, an unreadable or malformed input, a path
//! that cannot be asked about. `--not` turns 0 and 1 around and leaves 2 where
//! it is, which negating the exit code in a shell does not.
//!
//! The two commands differ in what a 1 means. To `test` it is an answer, so
//! nothing is written. To `assert` it is a failure, so it is reported.

use crate::command::Command;
use crate::document::read::{Reading, requests};
use crate::document::{
    CommandError, DocumentOptions, REVEAL, checked_path, file_argument, holds_protected,
};
use crate::input::{named_input, read_max_bytes};
use crate::item::{self, Budget, Channels, Input};
use crate::output::{about, build_error_event};
use crate::text;
use agent_first_data::cli::{
    ArgGroup, ArgSpec, CliHandler, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter,
    ResolvedInvocation, ValueSource,
};
use agent_first_data::document::{DocumentError, Value as DocumentValue};
use agent_first_data::{ErrorBuilder, Event, json_error};
use serde_json::Value;
use std::path::PathBuf;

const NOTE: &str = "Exit 0 means the condition holds, 1 that it was judged and does not hold, and \
2 that it could not be judged: a wrong call, an input that cannot be read or parsed, a path that \
runs through a scalar or into a secret. `--not` exchanges 0 and 1 and never touches 2, unlike `!` \
in a shell. Nothing is ever written to stdout. The whole input is read before the answer, so a \
program piping into `-` is never cut off.";

/// `not` alone, or beside a count it contradicts.
const NOT: &str = "not";

fn not_arg(about: &str) -> ArgSpec {
    ArgSpec::flag("--not").about(about)
}

fn count_arg() -> ArgSpec {
    ArgSpec::option("--count", "N")
        .integer_in(0..=text::MAX_COUNT)
        .about("Hold only for exactly N occurrences instead of at least one")
}

/// The four commands of both roles. `max_input_bytes` is for the text ones;
/// `document` starts a command that reads and addresses a document, and
/// `reading` a combination with its options.
pub(super) fn commands(
    max_input_bytes: &ArgSpec,
    document: impl Fn(CommandSpec) -> CommandSpec,
    reading: impl Fn(&str, &str, &[&str], &[&str]) -> Combination,
    reveal_secret: &ArgSpec,
) -> Vec<CommandSpec> {
    // No file sinks: a redirect that cannot be opened exits 1, which here
    // would read as an answer.
    let output = OutputSpec::raw();
    let mut commands = Vec::new();
    for (role, about, verb) in [
        (
            "test",
            "Answer whether a condition holds, by exit code alone",
            "Exit 0 if",
        ),
        (
            "assert",
            "Require that a condition holds, and report it when it does not",
            "Require that",
        ),
    ] {
        commands.push(CommandSpec::new([role]).about(about).reference_note(NOTE));
        for (name, action, sought, condition) in [
            (
                "contains",
                "contains",
                text::sought("Exact text to look for"),
                "a UTF-8 file contains exact text",
            ),
            (
                "has-line",
                "has_line",
                text::sought("The whole line, without its line ending"),
                "a UTF-8 file has a line that is exactly this text",
            ),
        ] {
            commands.push(
                CommandSpec::new([role, name])
                    .about(format!("{verb} {condition}"))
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
                        Combination::new(format!("{role}-{name}"))
                            .action(format!("{role}_{action}"))
                            .required(["file"])
                            .optional(["max_input_bytes"])
                            .group(sought.group().required())
                            .group(ArgGroup::new([NOT, "count"]))
                            .output(output.clone()),
                    ),
            );
        }
        let path = |about: &str| ArgSpec::positional("path", 1, "PATH").about(about);
        let each = || {
            ArgSpec::option("--each", "PARENT").about(
                "Ask about PATH under each child of the container at PARENT; one that answers yes \
                 is enough",
            )
        };
        commands.push(
            document(CommandSpec::new([role, "has"]).about(format!(
                "{verb} PATH exists in a document; null counts as present"
            )))
            .arg(path(
                "JSON Pointer such as /server/port; with --each, relative to each child",
            ))
            .arg(each())
            .arg(not_arg(
                "Hold only if PATH is missing, under every child with --each",
            ))
            .combination(
                reading(
                    &format!("{role}-has"),
                    &format!("{role}_has"),
                    &["file"],
                    &["path", "each", NOT],
                )
                .output(output.clone()),
            ),
        );
        let mut equals = document(
            CommandSpec::new([role, "equals"])
                .about(format!("{verb} the value at PATH equals one typed value")),
        )
        .arg(path(
            "JSON Pointer to the value, which must exist; with --each, relative to each child, \
             where a missing one is unequal",
        ))
        .arg(each())
        .arg(not_arg(
            "Hold only if the value differs, under every child with --each",
        ))
        .arg(reveal_secret.clone());
        for argument in item::args(2, Channels::Typed, false) {
            equals = equals.arg(argument);
        }
        commands.push(
            equals.combination(
                reading(
                    &format!("{role}-equals"),
                    &format!("{role}_equals"),
                    &["file"],
                    &["path", "each", NOT, "reveal_secret"],
                )
                .group(item::group(Channels::Typed).required())
                .output(output.clone()),
            ),
        );
    }
    commands
}

pub(super) fn handlers() -> [(&'static str, CliHandler<Command>); 8] {
    [
        ("test_contains", |call| bind_text(Role::Test, call, false)),
        ("test_has_line", |call| bind_text(Role::Test, call, true)),
        ("test_has", |call| bind_document(Role::Test, call, None)),
        ("test_equals", |call| bind_equals(Role::Test, call)),
        ("assert_contains", |call| {
            bind_text(Role::Assert, call, false)
        }),
        ("assert_has_line", |call| {
            bind_text(Role::Assert, call, true)
        }),
        ("assert_has", |call| bind_document(Role::Assert, call, None)),
        ("assert_equals", |call| bind_equals(Role::Assert, call)),
    ]
}

pub(crate) struct PredicateCommand {
    role: Role,
    negated: bool,
    file: PathBuf,
    question: Question,
}

/// What an answer of "no" is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// An answer like any other.
    Test,
    /// A failure to report.
    Assert,
}

enum Question {
    Text {
        whole_line: bool,
        text: ValueSource,
        count: Option<usize>,
        max_bytes: u64,
    },
    Document {
        path: String,
        each: Option<String>,
        /// The value to equal, or none to ask only whether PATH exists.
        expected: Option<Input>,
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
        negated: invocation.flag(NOT)?,
        file,
        question: Question::Text {
            whole_line,
            text,
            count: invocation.optional_integer("count")?,
            max_bytes: read_max_bytes(invocation)?,
        },
    }))
}

fn bind_equals(role: Role, invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let (_, expected) = item::bind(invocation, Channels::Typed)?
        .pop()
        .ok_or_else(item::missing)?;
    bind_document(role, invocation, Some(expected))
}

fn bind_document(
    role: Role,
    invocation: &ResolvedInvocation,
    expected: Option<Input>,
) -> Result<Command, CliStop> {
    let file = file_argument(invocation)?;
    if let Some(Input::Source { source, .. }) = &expected {
        refuse_second_stdin(&file, source)?;
    }
    let path = checked_path("PATH", invocation.optional_text("path")?.unwrap_or(""))?;
    let each = invocation
        .optional_text("each")?
        .map(|parent| checked_path("--each", parent))
        .transpose()?;
    let options = DocumentOptions::from_invocation(invocation)?;
    options.require_in_scope(&requests(std::slice::from_ref(&path), each.as_deref())?)?;
    Ok(Command::Predicate(PredicateCommand {
        role,
        negated: invocation.flag(NOT)?,
        file,
        question: Question::Document {
            path,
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
        let judged = match self.question {
            Question::Text {
                whole_line,
                text,
                count,
                max_bytes,
            } => judge_text(&file, whole_line, &text, count, self.negated, max_bytes)
                .map_err(|failure| build_error_event(failure.describe(&file))),
            Question::Document {
                path,
                each,
                expected,
                options,
            } => judge_document(
                &file,
                &path,
                each.as_deref(),
                expected,
                self.negated,
                &options,
            )
            .map_err(|error| error.event(Some(&file)).0),
        };
        match judged {
            Err(event) => emitter.finish(event, 2),
            Ok(judged) if judged.holds != self.negated => 0,
            Ok(_) if self.role == Role::Test => 1,
            Ok(judged) => emitter.finish(judged.failure(self.negated, &file), 1),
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
    text: &ValueSource,
    count: Option<usize>,
    negated: bool,
    max_bytes: u64,
) -> Result<Judged, text::Failure> {
    let mut budget = Budget::new(max_bytes);
    let content = text::read("file", file, &mut budget)?;
    let sought = text::read("text", text, &mut budget)?;
    let found = if whole_line {
        agent_first_data::text::find_lines(&content, &sought)?
    } else {
        agent_first_data::text::find(&content, &sought)?
    };
    let actual = found.count();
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

fn judge_document(
    file: &ValueSource,
    path: &str,
    each: Option<&str>,
    expected: Option<Input>,
    negated: bool,
    options: &DocumentOptions,
) -> Result<Judged, CommandError> {
    let mut budget = options.budget();
    let reading = Reading::open(file, options, &mut budget)?;
    let literal = expected.as_ref().is_some_and(Input::is_literal);
    let expected = expected.map(|input| input.read(&mut budget)).transpose()?;
    let holds_at = |path: &str| match &expected {
        None => exists(&reading, path),
        Some(expected) => equal(&reading, path, expected, literal),
    };
    let predicate = if expected.is_some() { "equals" } else { "has" };
    let mut fields = vec![("path", path.into())];
    let Some(each) = each else {
        let mut hint = None;
        let holds = match (holds_at(path)?, &expected) {
            (Answer::Missing(error), Some(_)) => return Err(error.into()),
            (Answer::Differs { actual_kind }, Some(expected)) => {
                let expected_kind = expected.kind_name();
                if actual_kind != expected_kind {
                    hint = Some("--text compares with a string; --json compares with any type");
                }
                fields.push(("expected_kind", expected_kind.into()));
                fields.push(("actual_kind", actual_kind.into()));
                false
            }
            (answer, _) => matches!(answer, Answer::Holds),
        };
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
    fields.push(("each", each.into()));
    // Every child is judged, so that a fault under a later one is not hidden by
    // the answer of an earlier one.
    let mut holds = false;
    for child in reading.children_of(each)? {
        holds |= matches!(holds_at(&format!("{child}{path}"))?, Answer::Holds);
    }
    let quantity = if negated { "a" } else { "no" };
    let parent = place(each);
    let condition = match (path, &expected) {
        ("", Some(_)) => format!("child of {parent} is the value asked about"),
        (_, Some(_)) => format!("child of {parent} holds the value asked about at `{path}`"),
        (_, None) => format!("child of {parent} has `{path}`"),
    };
    Ok(Judged {
        holds,
        predicate,
        message: format!("{quantity} {condition}"),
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

enum Answer {
    Holds,
    Missing(DocumentError),
    Differs { actual_kind: &'static str },
}

fn exists(reading: &Reading<'_>, path: &str) -> Result<Answer, CommandError> {
    match reading.place(path, false)?.1 {
        Ok(_) => Ok(Answer::Holds),
        Err(error) if error.is_address_miss() => Ok(Answer::Missing(error)),
        Err(error) => Err(error.into()),
    }
}

/// Whether the value at `path` is `expected`. An answer about protected data is
/// a guess confirmed or denied, so it needs `--reveal-secret` like reading it.
fn equal(
    reading: &Reading<'_>,
    path: &str,
    expected: &DocumentValue,
    literal: bool,
) -> Result<Answer, CommandError> {
    let (mut route, found) = reading.disclosing(path)?;
    let value = match found {
        Ok(value) => value,
        Err(error) if error.is_address_miss() => return Ok(Answer::Missing(error)),
        Err(error) => return Err(error.into()),
    };
    reading.deliver(&mut route, value, path)?;
    if literal
        && expected.as_str() != Some("")
        && holds_protected(reading.redactor(), &mut route, expected)
    {
        return Err(CommandError::refused(
            "document_secret_argv",
            format!("a secret to compare with `{path}` cannot be given on argv"),
        )
        .field("path", path)
        .hint(format!(
            "read it from a file, a descriptor, or --text-env, and {REVEAL}"
        )));
    }
    Ok(if value.equivalent(expected) {
        Answer::Holds
    } else {
        Answer::Differs {
            actual_kind: value.kind_name(),
        }
    })
}
