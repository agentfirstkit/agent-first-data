//! `afdata shell check`: Bash that every version parses and Bash 3.2 refuses
//! when it runs.
//!
//! The array rule covers empty expansions. Before Bash 4.4, `set -u` ends the script at
//! `"${files[@]}"` when `files` is empty. `${files[@]+"${files[@]}"}` gives the
//! same words and never does. A script is held to that form for every array,
//! unless the file itself shows that the array has an element: each `files=(...)`
//! lists a word that cannot vanish, and no command is given the bare name, as
//! `read -a files`, `local files` and `unset files` are.
//!
//! What a string holds for another shell, as in `bash -c '...'`, is not read.

use crate::command::Command;
use crate::input::{named_input, read_max_bytes};
use crate::item::Budget;
use crate::output::{about, build_error_event, source_error};
use agent_first_data::cli::{
    ArgSpec, BuiltCliSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter,
    ResolvedInvocation,
};
use agent_first_data::{json_error, json_result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

mod guarded;
mod invocation;
use invocation::{Argument, Diagnostic};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shell {
    Bash,
    Zsh,
    Powershell,
}

pub(super) struct ShellCheck {
    guarded: Option<guarded::Policy>,
    execute: bool,
    shell: Shell,
    policy: CommandPolicy,
    files: Vec<PathBuf>,
    max_bytes: u64,
}

pub(super) fn command(max_input_bytes: ArgSpec, protocol: &OutputSpec) -> CommandSpec {
    guarded_args(CommandSpec::new(["shell", "check"]), false)
        .about("Check afdata command names and arguments in Bash, Zsh, and PowerShell, Bash 3.2 portability, Zsh read-only status, and PowerShell exit handling")
        .reference_note(
            "Under `set -u`, Bash before 4.4 ends the script at `\"${files[@]}\"` when the array \
             is empty; macOS has Bash 3.2. `bash -n` cannot tell. Write \
             `${files[@]+\"${files[@]}\"}`, or `${files[*]-}` for `${files[*]}`. An array is left alone when each `files=(...)` in the \
             file lists a word that cannot vanish and no command is given its bare name.",
        )
        .arg(
            ArgSpec::positional("file", 0, "FILE")
                .nonempty()
                .repeatable()
                .about("Script, or - for stdin"),
        )
        .arg(ArgSpec::option("--shell","SHELL").one_of(["bash","zsh","powershell"]).default("bash").about("PowerShell needs its local parser; Zsh and PowerShell require normal mode"))
        .arg(ArgSpec::option("--require-command","NAME").nonempty().repeatable().about("Require a direct literal command in each script. Does not prove execution."))
        .arg(ArgSpec::option("--forbid-command","NAME").nonempty().repeatable().about("Reject a direct literal command. Does not resolve aliases or indirect calls."))
        .arg(max_input_bytes)
        .combination(
            Combination::new("shell-check")
                .action("shell_check")
                .required(["file"])
                .optional(["max_input_bytes","shell","require_command","forbid_command","mode","allow","arg"])
                .output(protocol.clone()),
        )
}

fn guarded_args(command: CommandSpec, execute: bool) -> CommandSpec {
    let modes = if execute {
        vec!["strict", "mixed"]
    } else {
        vec!["normal", "strict", "mixed"]
    };
    let mode = ArgSpec::option("--mode", "MODE").one_of(modes);
    let mode = if execute {
        mode.about("Strict runs afdata only. Mixed adds trusted programs")
    } else {
        mode.default("normal").about("Normal for diagnostics. Strict and mixed require Bash, no command checks or file sinks")
    };
    command.arg(mode)
        .arg(ArgSpec::option("--allow","PATH").nonempty().repeatable()
        .about("Mixed only. Trust an absolute executable path, invoked by its basename"))
        .arg(ArgSpec::option("--arg","VALUE").repeatable().about("Strict or mixed. Bind from $1 in order"))
        .reference_note("Guarded Bash subset: one direct call per line, quoted positional arguments, literal assignments, if afdata_test ...; then / else / fi, and finite pipelines. No shell evaluation or redirection. All branches are checked before execution. A later runtime error cannot undo previous writes. Enforce file and network permissions separately.")
}

pub(super) fn run_command(max_input_bytes: ArgSpec, raw: &OutputSpec) -> CommandSpec {
    guarded_args(CommandSpec::new(["shell","run"]),true)
        .about("Check the entire script before launching any command. Return the final stdout on success")
        .arg(ArgSpec::positional("file",0,"FILE").nonempty().about("Script, or - for stdin"))
        .arg(max_input_bytes)
        .combination(Combination::new("shell-run").action("shell_run")
          .required(["file","mode"]).optional(["arg","allow","max_input_bytes"]).output(raw.clone()))
}

pub(super) fn bind(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let execute = invocation.action_id() == "shell_run";
    let files: Vec<PathBuf> = if execute {
        vec![PathBuf::from(invocation.text("file")?)]
    } else {
        invocation
            .texts("file")?
            .into_iter()
            .map(PathBuf::from)
            .collect()
    };
    if files.iter().filter(|file| file.as_os_str() == "-").count() > 1 {
        return Err(CliStop::invalid_argument(
            "stdin may only be named once",
            "name each script as a file",
        ));
    }
    let shell = if execute {
        Shell::Bash
    } else {
        match invocation.optional_text("shell")? {
            Some("zsh") => Shell::Zsh,
            Some("powershell") => Shell::Powershell,
            _ => Shell::Bash,
        }
    };
    let powershell = shell == Shell::Powershell;
    let names = |id| -> Result<BTreeSet<String>, CliStop> {
        if execute {
            return Ok(BTreeSet::new());
        }
        Ok(crate::arguments::repeated_strings(invocation, id)?
            .into_iter()
            .map(|name| normalize(name, powershell))
            .collect())
    };
    let policy = CommandPolicy {
        required: names("require_command")?,
        forbidden: names("forbid_command")?,
    };
    if !policy.required.is_disjoint(&policy.forbidden) {
        return Err(CliStop::invalid_argument(
            "Conflicting command requirements",
            "Remove the name from one of the two options",
        ));
    }
    Ok(Command::ShellCheck(ShellCheck {
        guarded: guarded::Policy::bind(invocation, shell != Shell::Bash || policy.active())?,
        execute,
        shell,
        policy,
        files,
        max_bytes: read_max_bytes(invocation)?,
    }))
}

fn normalize(mut name: String, powershell: bool) -> String {
    if powershell {
        name.make_ascii_lowercase();
    }
    name
}

#[derive(Default)]
struct CommandPolicy {
    required: BTreeSet<String>,
    forbidden: BTreeSet<String>,
}

impl CommandPolicy {
    fn active(&self) -> bool {
        !self.required.is_empty() || !self.forbidden.is_empty()
    }
    fn evaluate(&self, calls: Vec<(String, usize)>, powershell: bool, issues: &mut Vec<Value>) {
        let mut missing = self.required.clone();
        for (command, line) in calls {
            let name = normalize(command, powershell);
            missing.remove(&name);
            let leaf = if powershell {
                name.rsplit(['/', '\\']).next()
            } else {
                name.rsplit('/').next()
            };
            if self.forbidden.contains(&name) || leaf.is_some_and(|v| self.forbidden.contains(v)) {
                issues.push(json!({"rule_id":"forbidden_command","command":name,"line":line,"message":"Remove this direct command or use an allowed operation"}));
            }
        }
        for name in missing {
            issues.push(json!({"rule_id":"missing_command","command":name,"message":"Use the required command directly"}));
        }
    }
}

impl ShellCheck {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let mut budget = Budget::new(self.max_bytes);
        let mut violations = Vec::new();
        let mut program = None;
        for file in &self.files {
            let source = named_input(file);
            let bytes = match source.read_bytes_capped(budget.remaining()) {
                Ok(bytes) => bytes,
                Err(error) => {
                    let error = about(source_error(&error), Some(&source));
                    return emitter.finish(build_error_event(error), 1);
                }
            };
            budget.charge(bytes.len());
            let (name, value) = source.event_field();
            let mut calls = Vec::new();
            let mut findings = if let Some(policy) = &self.guarded {
                match policy.compile(&bytes) {
                    Ok(plan) => {
                        program = Some(plan);
                        Vec::new()
                    }
                    Err(issue) => vec![issue],
                }
            } else if self.shell == Shell::Powershell {
                match powershell(&bytes, self.policy.active()) {
                    Ok((issues, names)) => {
                        calls = names;
                        issues
                    }
                    Err(e) => {
                        return crate::document::CommandError::runtime(
                            "powershell_check_failed",
                            e.to_string(),
                        )
                        .finish(None, emitter);
                    }
                }
            } else {
                check_shell(
                    &bytes,
                    self.shell == Shell::Zsh,
                    self.policy.active().then_some(&mut calls),
                )
                .iter()
                .map(Finding::describe)
                .collect()
            };
            self.policy
                .evaluate(calls, self.shell == Shell::Powershell, &mut findings);
            for mut violation in findings {
                violation[name] = Value::from(value.clone());
                violations.push(violation);
            }
        }
        if violations.is_empty() && self.execute {
            return match program {
                Some(plan) => plan.run(emitter),
                None => {
                    crate::document::CommandError::runtime("empty_script", "No commands to execute")
                        .finish(None, emitter)
                }
            };
        }
        if violations.is_empty() {
            return emitter.finish(
                json_result(json!({"code": "shell_check_passed"})).build(),
                0,
            );
        }
        let error = json_error("shell_check_failed", "shell check failed")
            .retryable(false)
            .fields(json!({"violations": violations}));
        emitter.finish(build_error_event(error), 1)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Finding {
    Invocation {
        line: usize,
        error: Box<Diagnostic>,
    },
    Command {
        line: usize,
        rule: &'static str,
        message: &'static str,
    },
    /// Call to an `afdata_*` name that is neither in the shell kit nor defined
    /// in the script itself.
    UnknownHelper {
        line: usize,
        name: String,
    },
    /// `${name[@]}`, or with `*`, of an array that may be empty.
    Array {
        line: usize,
        name: String,
        all: char,
    },
    /// A quote, expansion or parenthesis without its end. Nothing after it was
    /// read as Bash reads it, so the script was not judged.
    Unterminated {
        line: usize,
    },
}

impl Finding {
    fn describe(&self) -> Value {
        match self {
            Self::Invocation {
                line,
                error: diagnostic,
            } => json!({
                "line":line, "rule_id":"afdata_invocation",
                "code":diagnostic.error.rule.code(), "argument_position":diagnostic.error.position,
                "message":diagnostic.error.message, "hint":diagnostic.error.hint,
                "command_path":diagnostic.command, "usage":diagnostic.usage, "subcommands":diagnostic.subcommands,
            }),
            Self::Command {
                line,
                rule,
                message,
            } => json!({"line":line,"rule_id":rule,"message":message}),
            Self::UnknownHelper { line, name } => json!({
                "line": line,
                "rule_id": "unknown_afdata_helper",
                "message": format!(
                    "`{name}` is not a helper in the afdata shell kit and is not defined in this \
                     script; available helpers: {}",
                    KNOWN_AFDATA_HELPERS.join(", ")
                ),
            }),
            Self::Array { line, name, all } => {
                let plain = format!("${{{name}[{all}]}}");
                // `*` joins, so it stays one word where it is quoted.
                let replacement = match all {
                    '*' => format!("${{{name}[*]-}}"),
                    _ => format!("${{{name}[@]+\"{plain}\"}}"),
                };
                json!({
                    "rule_id": "unguarded_array_expansion",
                    "line": line,
                    "message": format!(
                        "`{plain}` ends the script on Bash 3.2 under `set -u` when `{name}` is \
                         empty; write `{replacement}`"
                    ),
                    "replacement": replacement,
                })
            }
            Self::Unterminated { line } => json!({
                "rule_id": "unterminated_syntax",
                "line": line,
                "message": "a quote, expansion, here-document or parenthesis that starts here has no end",
            }),
        }
    }
}

#[cfg(test)]
fn check(source: &[u8], calls: Option<&mut Vec<(String, usize)>>) -> Vec<Finding> {
    check_shell(source, false, calls)
}

fn check_shell(source: &[u8], zsh: bool, calls: Option<&mut Vec<(String, usize)>>) -> Vec<Finding> {
    let mut scan = Scan {
        source,
        zsh,
        record_calls: calls.is_some(),
        ..Scan::default()
    };
    scan.commands(None);
    if scan.at < source.len() {
        // A closing parenthesis that nothing opened.
        scan.broken.get_or_insert(scan.at);
    }
    if !scan.heredocs.is_empty() {
        scan.broken.get_or_insert(source.len());
    }
    let line_of = |at: usize| 1 + source[..at].iter().filter(|byte| **byte == b'\n').count();
    if let Some(at) = scan.broken {
        return vec![Finding::Unterminated { line: line_of(at) }];
    }
    if let Some(calls) = calls {
        let mut start = 0;
        let mut line = 1;
        scan.calls.sort_unstable_by_key(|c| c.0);
        for (at, name) in scan.calls {
            line += source[start..at].iter().filter(|b| **b == b'\n').count();
            calls.push((name, line));
            start = at;
        }
    }
    let filled = |name: &String| scan.lists.get(name) == Some(&true) && !scan.named.contains(name);
    let mut out: Vec<Finding> = scan
        .commands_found
        .into_iter()
        .map(|(at, rule, message)| Finding::Command {
            line: line_of(at),
            rule,
            message,
        })
        .chain(
            scan.afdata_helper_calls
                .into_iter()
                .filter(|(_, name)| {
                    !KNOWN_AFDATA_HELPERS.contains(&name.as_str())
                        && !scan.defined_functions.contains(name)
                })
                .map(|(at, name)| Finding::UnknownHelper {
                    line: line_of(at),
                    name,
                }),
        )
        .chain(
            scan.invalid_calls
                .into_iter()
                .map(|(at, error)| Finding::Invocation {
                    line: line_of(at),
                    error,
                }),
        )
        .collect();
    if !zsh {
        out.extend(
            scan.expansions
                .iter()
                .filter(|(_, name, _)| !filled(name))
                .map(|(at, name, all)| Finding::Array {
                    line: line_of(*at),
                    name: name.clone(),
                    all: *all,
                }),
        );
    }
    out
}

struct Invocation {
    at: usize,
    argv: Vec<Argument>,
}

impl Invocation {
    fn start(at: usize, name: &[u8]) -> Option<Self> {
        let mut argv = Vec::new();
        match name {
            b"afdata" | b"afdata_cli" | b"afdata_step" => {}
            b"afdata_test" => argv.push(Argument::Literal(String::from("bool"))),
            _ => return None,
        }
        Some(Self { at, argv })
    }
}

/// One pass over a script, following quoting as Bash/Zsh do.
const KNOWN_AFDATA_HELPERS: &[&str] = &[
    "afdata_cli",
    "afdata_resolve",
    "afdata_arg",
    "afdata_arg_lines",
    "afdata_step",
    "afdata_test",
    "afdata_log",
    "afdata_progress",
    "afdata_data",
    "afdata_result",
    "afdata_error",
];

#[derive(Default)]
struct Scan<'a> {
    registry: std::cell::OnceCell<Option<BuiltCliSpec>>,
    invalid_calls: Vec<(usize, Box<Diagnostic>)>,
    record_calls: bool,
    zsh: bool,
    calls: Vec<(usize, String)>,
    defined_functions: BTreeSet<String>,
    afdata_helper_calls: Vec<(usize, String)>,
    commands_found: Vec<(usize, &'static str, &'static str)>,
    source: &'a [u8],
    at: usize,
    /// Unguarded whole-array expansions: offset, name, and `@` or `*`.
    expansions: Vec<(usize, String, char)>,
    /// Arrays given a list, and whether every list surely has an element.
    lists: BTreeMap<String, bool>,
    /// Names given to a command as a word of their own.
    named: BTreeSet<String>,
    /// Names whose expansion is inside `${name+...}`.
    guarded: Vec<String>,
    /// Here-documents whose body starts after the next newline.
    heredocs: Vec<Heredoc>,
    /// Where the first construct without an end starts.
    broken: Option<usize>,
    /// Where `((` turned out to be two parentheses.
    not_arithmetic: BTreeSet<usize>,
    /// How many expansions enclose this one.
    depth: usize,
}

/// Deeper nesting than any script has, and shallow enough for the stack.
const MAX_DEPTH: usize = 100;

struct Heredoc {
    at: usize,
    delimiter: Vec<u8>,
    literal: bool,
    strip_tabs: bool,
}

/// What encloses the commands being read.
#[derive(PartialEq)]
enum Open {
    Parenthesis,
    /// `case`, before its word.
    Subject,
    /// `case WORD`, before `in`.
    In,
    /// Where a pattern is due, in which only `esac` is a reserved word.
    Pattern,
    /// The commands of one pattern.
    Body,
}

#[derive(Default)]
struct Word {
    /// The word as Bash sees it after removing quotes, while it has no expansion.
    text: Option<Vec<u8>>,
    quoted: bool,
    /// It cannot disappear when expanded.
    solid: bool,
}

fn is_name(text: &[u8]) -> bool {
    text.first()
        .is_some_and(|first| first.is_ascii_alphabetic() || *first == b'_')
        && text
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

fn name_of(text: &[u8]) -> String {
    String::from_utf8_lossy(text).into_owned()
}

impl Scan<'_> {
    fn peek(&self) -> Option<u8> {
        self.source.get(self.at).copied()
    }

    fn starts(&self, text: &[u8]) -> bool {
        self.source[self.at.min(self.source.len())..].starts_with(text)
    }

    fn skip(&mut self, count: usize) {
        self.at = (self.at + count).min(self.source.len());
    }

    /// Consume `end`, or note that what began at `start` never ends.
    fn close(&mut self, start: usize, end: &[u8]) {
        if self.starts(end) {
            self.skip(end.len());
        } else {
            self.broken.get_or_insert(start);
        }
    }

    /// Commands up to `end`, which is left in place, or to the end of input.
    fn commands(&mut self, end: Option<u8>) {
        let mut open: Vec<Open> = Vec::new();
        let start = self.at;
        // Whether the next word is a command name or a reserved word.
        let mut leading = true;
        // Inside `[[ ... ]]` a parenthesis groups or belongs to a pattern.
        let mut condition = false;
        let mut call: Option<Invocation> = None;
        let mut dispatch = None;
        let mut decl_command = false;
        let mut redirect_target = false;
        let mut function_name = false;
        while let Some(byte) = self.peek() {
            if self.starts(b"&>") {
                self.skip(1);
                continue;
            }
            if matches!(byte, b'\n' | b';' | b'|' | b'&' | b')' | b'(' | b'#') || end == Some(byte)
            {
                self.finish_call(call.take());
                decl_command = false;
            }
            if end == Some(b'`') && byte == b'`' {
                return;
            }
            match byte {
                b' ' | b'\t' | b'\r' => self.skip(1),
                b'\\' if self.starts(b"\\\n") => self.skip(2),
                b'\n' => {
                    self.newline();
                    dispatch = None;
                    leading = true;
                }
                b'#' if !condition || self.after_blank() => self.comment(),
                b'(' if leading && open.last() == Some(&Open::Pattern) => {
                    self.skip(1);
                    leading = false;
                }
                b'(' if leading && self.starts(b"((") && self.arithmetic(2) => leading = false,
                b'(' => {
                    open.push(Open::Parenthesis);
                    self.skip(1);
                    leading = !condition;
                }
                b')' => {
                    match open.last() {
                        Some(Open::Parenthesis) => {
                            open.pop();
                        }
                        Some(Open::Pattern) => {
                            open.pop();
                            open.push(Open::Body);
                        }
                        _ => return,
                    }
                    self.skip(1);
                    leading = !condition;
                }
                b'<' | b'>' if self.source.get(self.at + 1) == Some(&b'(') => {
                    // Process substitution is a word. Its command list is independent.
                    self.expansion(false);
                    if !std::mem::take(&mut redirect_target) {
                        if let Some(active) = &mut call {
                            active.argv.push(Argument::Many);
                        }
                        leading = false;
                    }
                }
                b'<' if self.starts(b"<<<") => {
                    redirect_target = true;
                    self.skip(3);
                }
                b'<' if self.starts(b"<<") => self.heredoc(),
                b'<' | b'>' => {
                    self.skip(1);
                    if matches!(self.peek(), Some(b'&' | b'|' | b'>')) {
                        self.skip(1);
                    }
                    redirect_target = true;
                }
                b';' if open.last() == Some(&Open::Body)
                    && (self.starts(b";;") || self.starts(b";&")) =>
                {
                    self.skip(if self.starts(b";;&") { 3 } else { 2 });
                    open.pop();
                    open.push(Open::Pattern);
                    leading = true;
                }
                b';' | b'&' | b'|' => {
                    dispatch = None;
                    self.skip(1);
                    leading = !condition;
                }
                _ => {
                    let at = self.at;
                    let word = self.word(end);
                    if std::mem::take(&mut redirect_target) {
                        continue;
                    }
                    let raw = &self.source[at..self.at];
                    if std::mem::take(&mut function_name) {
                        let name = raw.strip_suffix(b"()").unwrap_or(raw);
                        if !name.is_empty() {
                            self.defined_functions.insert(name_of(name));
                        }
                        leading = true;
                        continue;
                    }
                    if leading && !condition && open.last() != Some(&Open::Pattern) && !word.quoted
                    {
                        if raw == b"function" {
                            function_name = true;
                            continue;
                        }
                        let mut tail = self.source[self.at..]
                            .iter()
                            .skip_while(|b| matches!(b, b' ' | b'\t'));
                        if tail.next() == Some(&b'(') && tail.next() == Some(&b')') {
                            self.defined_functions.insert(name_of(raw));
                            leading = false;
                            continue;
                        }
                    }
                    let redirect = raw.iter().all(u8::is_ascii_digit)
                        && matches!(self.peek(), Some(b'<' | b'>'));
                    if redirect {
                        continue;
                    }
                    if let Some(active) = &mut call {
                        active.argv.push(Argument::bash(raw, word.text.as_deref()));
                    } else if leading && !condition && open.last() != Some(&Open::Pattern) {
                        call = word
                            .text
                            .as_deref()
                            .and_then(|name| Invocation::start(at, name));
                    }
                    if !self.zsh
                        && leading
                        && !condition
                        && open.last() != Some(&Open::Pattern)
                        && matches!(
                            word.text.as_deref(),
                            Some(b"mapfile" | b"readarray" | b"declare" | b"typeset")
                        )
                    {
                        self.portability(at, word.text.as_deref());
                    }
                    let text = word.text.as_deref().unwrap_or_default();
                    if self.zsh && decl_command && !condition {
                        let declared_name = raw.split(|b| *b == b'=').next().unwrap_or_default();
                        if declared_name == b"status" {
                            self.commands_found.push((
                                at,
                                "zsh_readonly_status",
                                "`status` is read-only in Zsh; choose another variable name such as `rc`",
                            ));
                        }
                    }
                    if leading
                        && !condition
                        && open.last() != Some(&Open::Pattern)
                        && let Some(eq) = self.source[at..self.at].iter().position(|b| *b == b'=')
                    {
                        let name = &self.source[at..at + eq];
                        if is_name(name.strip_suffix(b"+").unwrap_or(name)) {
                            if self.zsh && name.strip_suffix(b"+").unwrap_or(name) == b"status" {
                                self.commands_found.push((
                                    at,
                                    "zsh_readonly_status",
                                    "`status` is read-only in Zsh; choose another variable name such as `rc`",
                                ));
                            }
                            continue;
                        }
                    }
                    if self.zsh
                        && leading
                        && !condition
                        && open.last() != Some(&Open::Pattern)
                        && matches!(text, b"local" | b"typeset" | b"declare" | b"export")
                    {
                        decl_command = true;
                    }
                    if let Some(is_command) = dispatch.take() {
                        if text == b"--" {
                            continue;
                        }
                        if is_command && text == b"-p" {
                            dispatch = Some(true);
                            continue;
                        }
                    }
                    let command_position = leading;
                    if leading
                        && !condition
                        && open.last() != Some(&Open::Pattern)
                        && matches!(text, b"command" | b"exec")
                    {
                        if self.record_calls {
                            self.calls.push((at, name_of(text)));
                        }
                        dispatch = Some(text == b"command");
                        continue;
                    }
                    let reserved = leading && !word.quoted;
                    leading = false;
                    match (open.last(), text) {
                        (Some(Open::Subject), _) => {
                            open.pop();
                            open.push(Open::In);
                        }
                        (Some(Open::In), b"in") => {
                            open.pop();
                            open.push(Open::Pattern);
                            leading = true;
                        }
                        (Some(Open::Pattern | Open::Body), b"esac") if reserved => {
                            open.pop();
                            leading = true;
                        }
                        (Some(Open::Pattern), _) => {}
                        (_, b"case") if reserved => open.push(Open::Subject),
                        (_, b"[[") if reserved => condition = true,
                        (_, b"]]") if !word.quoted => condition = false,
                        (
                            _,
                            b"if" | b"then" | b"elif" | b"else" | b"while" | b"until" | b"do"
                            | b"{" | b"!" | b"time" | b"fi" | b"done" | b"}",
                        ) if reserved => leading = true,
                        _ => {
                            if command_position
                                && !condition
                                && !text.is_empty()
                                && !text.contains(&b'=')
                            {
                                if self.record_calls {
                                    self.calls.push((at, name_of(text)));
                                }
                                if text.starts_with(b"afdata_") {
                                    self.afdata_helper_calls.push((at, name_of(text)));
                                }
                            }
                            self.mention(text);
                        }
                    }
                }
            }
        }
        self.finish_call(call);
        if !open.is_empty() || end.is_some() {
            self.broken.get_or_insert(start);
        }
    }

    /// A word that is an array's name, or `name[index]`, may empty the array.
    fn mention(&mut self, text: &[u8]) {
        let name = text.split(|byte| *byte == b'[').next().unwrap_or_default();
        if is_name(name) && (name.len() == text.len() || text.ends_with(b"]")) {
            self.named.insert(name_of(name));
        }
    }

    fn finish_call(&mut self, call: Option<Invocation>) {
        let Some(call) = call else { return };
        if matches!(call.argv.first(),Some(Argument::Literal(s)) if s=="bool")
            && !self.source[call.at..].starts_with(b"afdata_test")
        {
            let prefix = self.source[..call.at].trim_ascii_end();
            let keyword = prefix
                .rsplit(|b| b.is_ascii_whitespace() || b";|&(".contains(b))
                .next();
            if matches!(keyword, Some(b"if" | b"while" | b"until" | b"!"))
                || self.starts(b"&&")
                || self.starts(b"||")
                || prefix.ends_with(b"&&")
                || prefix.ends_with(b"||")
            {
                self.commands_found.push((
                    call.at,
                    "boolean_status",
                    "Capture bool --raw, check success and compare its value, or use assert",
                ));
            }
        }
        let Some(cli) = self.registry.get_or_init(|| crate::registry::build().ok()) else {
            self.commands_found.push((
                call.at,
                "registry_error",
                "Cannot build the afdata CLI registry",
            ));
            return;
        };
        if let Some(error) = invocation::check(cli, &call.argv) {
            self.invalid_calls.push((call.at, error));
        }
    }

    fn portability(&mut self, at: usize, command: Option<&[u8]>) {
        let bytes = self.source[at..]
            .split(|b| matches!(b, b'\n' | b';' | b'|' | b'&' | b')'))
            .next()
            .unwrap_or_default();
        let Ok(line) = std::str::from_utf8(bytes) else {
            return;
        };
        if matches!(command, Some(b"mapfile" | b"readarray"))
            || line.split_ascii_whitespace().nth(1) == Some("-A")
        {
            self.commands_found.push((
                at,
                "bash_version",
                "This builtin or option requires Bash 4 or later",
            ));
        }
    }

    fn after_blank(&self) -> bool {
        self.at == 0 || self.source[self.at - 1].is_ascii_whitespace()
    }

    fn comment(&mut self) {
        while self.peek().is_some_and(|byte| byte != b'\n') {
            self.skip(1);
        }
    }

    /// One word, with the list of an array assignment it may be.
    fn word(&mut self, end: Option<u8>) -> Word {
        let mut text = Some(Vec::new());
        let (mut quoted, mut solid, mut vanishes) = (false, false, false);
        let start = self.at;
        while let Some(byte) = self.peek() {
            let at = self.at;
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b')' => break,
                b'`' if end == Some(b'`') => break,
                b'(' => {
                    let Some(name) = text.as_deref().and_then(|text: &[u8]| {
                        let text = text.strip_suffix(b"=")?;
                        Some(text.strip_suffix(b"+").unwrap_or(text)).filter(|name| is_name(name))
                    }) else {
                        break;
                    };
                    let (name, appends) = (name_of(name), self.source[at - 2] == b'+');
                    let filled = self.list();
                    if !appends {
                        *self.lists.entry(name).or_insert(true) &= filled;
                    }
                    text = None;
                }
                b'\\' => {
                    self.skip(2);
                    if let (Some(text), Some(next)) = (&mut text, self.source.get(at + 1))
                        && *next != b'\n'
                    {
                        text.push(*next);
                        solid = true;
                    }
                    quoted = true;
                }
                b'\'' => {
                    self.single(at);
                    if let Some(text) = &mut text {
                        text.extend(self.source.get(at + 1..self.at - 1).unwrap_or_default());
                    }
                    (quoted, solid) = (true, true);
                }
                b'"' => {
                    self.skip(1);
                    self.quoted(at);
                    let inner = self.source.get(at + 1..self.at - 1).unwrap_or_default();
                    if inner.iter().any(|byte| matches!(byte, b'$' | b'`' | b'\\')) {
                        text = None;
                    } else if let Some(text) = &mut text {
                        text.extend(inner);
                    }
                    // A whole list in quotes leaves no word when it is empty.
                    vanishes |= [&b"$@"[..], b"${@", b"[@]"]
                        .iter()
                        .any(|list| inner.windows(list.len()).any(|text| text == *list));
                    (quoted, solid) = (true, true);
                }
                b'$' if self.starts(b"$'") => {
                    self.expansion(false);
                    text = None;
                    (quoted, solid) = (true, true);
                }
                b'$' if self.starts(b"$\"") => self.skip(1),
                b'$' | b'`' => {
                    self.expansion(false);
                    text = None;
                    // Unquoted, it may expand to nothing.
                }
                _ => {
                    self.skip(1);
                    if let Some(text) = &mut text {
                        text.push(byte);
                    }
                    // A pattern may match nothing under `nullglob`.
                    if matches!(byte, b'*' | b'?' | b'[') {
                        vanishes = true;
                    } else {
                        solid = true;
                    }
                }
            }
        }
        if self.at == start {
            // Nothing here begins a word; do not stand still.
            self.skip(1);
        }
        Word {
            text,
            quoted,
            solid: solid && !vanishes,
        }
    }

    /// `(...)` after `name=`. Whether some element is sure to be there.
    fn list(&mut self) -> bool {
        let start = self.at;
        self.skip(1);
        let (mut filled, mut depth) = (false, 0_usize);
        while let Some(byte) = self.peek() {
            match byte {
                b' ' | b'\t' | b'\r' | b'<' | b'>' | b'|' | b'&' | b';' => self.skip(1),
                b'\\' if self.starts(b"\\\n") => self.skip(2),
                b'\n' => self.newline(),
                b'#' => self.comment(),
                b'(' => {
                    depth += 1;
                    self.skip(1);
                }
                b')' if depth > 0 => {
                    depth -= 1;
                    self.skip(1);
                }
                b')' => break,
                _ => {
                    let word = self.word(None);
                    // `!(x)` is a pattern, and its words are not elements.
                    filled |= word.solid && depth == 0 && self.peek() != Some(b'(');
                }
            }
        }
        self.close(start, b")");
        filled
    }

    fn single(&mut self, start: usize) {
        self.skip(1);
        while self.peek().is_some_and(|byte| byte != b'\'') {
            self.skip(1);
        }
        self.close(start, b"'");
    }

    /// The rest of a double-quoted string.
    fn quoted(&mut self, start: usize) {
        while let Some(byte) = self.peek() {
            match byte {
                b'"' => break,
                b'\\' => self.skip(2),
                b'$' | b'`' => self.expansion(true),
                _ => self.skip(1),
            }
        }
        self.close(start, b"\"");
    }

    /// Parameter, command and process substitutions share one nesting limit.
    fn expansion(&mut self, in_quotes: bool) {
        let start = self.at;
        if self.depth == MAX_DEPTH {
            self.broken.get_or_insert(start);
            self.at = self.source.len();
            return;
        }
        self.depth += 1;
        if self.starts(b"`") {
            self.skip(1);
            self.commands(Some(b'`'));
            self.close(start, b"`");
        } else if self.starts(b"$'") && !in_quotes {
            self.skip(2);
            while self.peek().is_some_and(|byte| byte != b'\'') {
                self.skip(if self.starts(b"\\") { 2 } else { 1 });
            }
            self.close(start, b"'");
        } else if self.starts(b"$((") && self.arithmetic(3) {
        } else if self.starts(b"$(") || self.starts(b"<(") || self.starts(b">(") {
            self.skip(2);
            self.commands(Some(b')'));
            self.close(start, b")");
        } else if self.starts(b"${") {
            self.parameter(in_quotes);
        } else {
            self.skip(1);
            // `$#` and `$$`: the second character starts nothing.
            if self
                .peek()
                .is_some_and(|byte| matches!(byte, b'#' | b'$' | b'?' | b'!' | b'@' | b'*' | b'-'))
            {
                self.skip(1);
            } else {
                self.name();
            }
        }
        self.depth -= 1;
    }

    /// A name or number, as far as it goes.
    fn name(&mut self) -> &[u8] {
        let from = self.at;
        while self
            .peek()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            self.skip(1);
        }
        &self.source[from..self.at]
    }

    /// An arithmetic expression after an opening of `opening` bytes. Without
    /// `))` at its end, the opening was two parentheses, as Bash decides too,
    /// and nothing is consumed.
    fn arithmetic(&mut self, opening: usize) -> bool {
        let start = self.at;
        if self.not_arithmetic.contains(&start) {
            return false;
        }
        let (found, broken) = (self.expansions.len(), self.broken.take());
        self.skip(opening);
        self.arithmetic_body();
        let ended = self.starts(b"))") && self.broken.is_none();
        self.broken = broken;
        if ended {
            self.skip(2);
        } else {
            self.expansions.truncate(found);
            self.at = start;
            self.not_arithmetic.insert(start);
        }
        ended
    }

    fn arithmetic_body(&mut self) {
        let mut depth = 0_usize;
        while let Some(byte) = self.peek() {
            match byte {
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                b'"' => {
                    let at = self.at;
                    self.skip(1);
                    self.quoted(at);
                    continue;
                }
                b'\'' => {
                    self.single(self.at);
                    continue;
                }
                b'$' | b'`' => {
                    self.expansion(false);
                    continue;
                }
                b'\\' => self.skip(1),
                _ => {}
            }
            self.skip(1);
        }
    }

    /// `${...}`.
    fn parameter(&mut self, in_quotes: bool) {
        let start = self.at;
        self.skip(2);
        // `${#name}` counts and `${!name}` lists keys; both take an empty array.
        let prefixed =
            matches!(self.peek(), Some(b'#' | b'!')) && self.source.get(self.at + 1) != Some(&b'}');
        if prefixed {
            self.skip(1);
        }
        let name = self.name();
        let empty = name.is_empty();
        let name = if is_name(name) {
            name_of(name)
        } else {
            if empty && self.peek().is_some_and(|byte| byte != b'}') {
                self.skip(1);
            }
            String::new()
        };
        let mut all = None;
        if !name.is_empty() && self.peek() == Some(b'[') {
            all = [(b"[@]", '@'), (b"[*]", '*')]
                .into_iter()
                .find_map(|(text, all)| self.starts(text).then_some(all));
            let at = self.at;
            self.skip(1);
            self.until(b']', at, false);
        }
        if let Some(all) = all
            && !prefixed
            && self.peek() == Some(b'}')
            && !self.guarded.contains(&name)
        {
            self.expansions.push((start, name.clone(), all));
        }
        let guards = self.starts(b"+") || self.starts(b":+");
        // In double quotes a single quote is itself, except in a pattern.
        let literal_quote =
            in_quotes && !matches!(self.peek(), Some(b'#' | b'%' | b'/' | b'^' | b','));
        if guards {
            self.guarded.push(name);
        }
        self.until(b'}', start, literal_quote);
        if guards {
            self.guarded.pop();
        }
    }

    /// Text of an expansion up to and with `end`.
    fn until(&mut self, end: u8, start: usize, literal_quote: bool) {
        while let Some(byte) = self.peek() {
            let at = self.at;
            match byte {
                _ if byte == end => break,
                b'\\' => self.skip(2),
                b'\'' if !literal_quote => self.single(at),
                b'"' => {
                    self.skip(1);
                    self.quoted(at);
                }
                b'$' | b'`' => self.expansion(literal_quote),
                _ => self.skip(1),
            }
        }
        self.close(start, &[end]);
    }

    /// `<<WORD` or `<<-WORD`.
    fn heredoc(&mut self) {
        let at = self.at;
        self.skip(2);
        let strip_tabs = self.starts(b"-");
        self.skip(usize::from(strip_tabs));
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.skip(1);
        }
        let from = self.at;
        let word = self.word(None);
        self.heredocs.push(Heredoc {
            at,
            delimiter: word
                .text
                .unwrap_or_else(|| self.source[from..self.at].to_vec()),
            literal: word.quoted,
            strip_tabs,
        });
    }

    /// A newline, and the here-documents that start after it.
    fn newline(&mut self) {
        self.skip(1);
        for heredoc in std::mem::take(&mut self.heredocs) {
            let body = self.at;
            let mut line = body;
            let end = loop {
                let Some(rest) = self.source.get(line..).filter(|rest| !rest.is_empty()) else {
                    self.broken.get_or_insert(heredoc.at);
                    self.at = self.source.len();
                    return;
                };
                let text = rest.split(|byte| *byte == b'\n').next().unwrap_or_default();
                let next = line + text.len() + 1;
                let mut shown = text;
                while heredoc.strip_tabs && shown.first() == Some(&b'\t') {
                    shown = &shown[1..];
                }
                if shown == heredoc.delimiter {
                    break (line, next);
                }
                line = next;
            };
            while !heredoc.literal && self.at < end.0 {
                match self.source[self.at] {
                    b'\\' => self.skip(2),
                    b'$' | b'`' => self.expansion(true),
                    _ => self.skip(1),
                }
            }
            self.at = end.1.min(self.source.len());
        }
    }
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;

// Both the strict planner and the PowerShell syntax pass need to know
// when a caller has selected a file source instead of upstream stdout.
const TRANSFORMS: &[&str] = &["query", "summarize"];
const OTHER_INPUTS: &[&str] = &["directory", "files"];

type ParsedScript = (Vec<Value>, Vec<(String, usize)>);
fn powershell(bytes: &[u8], record: bool) -> std::io::Result<ParsedScript> {
    use std::{
        io::{self, Write},
        process::{Command, Stdio},
    };
    let engine = if cfg!(windows) {
        "powershell.exe"
    } else {
        "pwsh"
    };
    let ports = json!({
        "consumers":TRANSFORMS,
        "sources":OTHER_INPUTS.iter().copied().map(|id|format!("--{}",id.replace('_',"-"))).collect::<Vec<_>>()
    });
    let mut child = Command::new(engine)
        .env("AFDATA_PIPELINE_PORTS", ports.to_string())
        .env("AFDATA_RECORD_COMMANDS", if record { "1" } else { "0" })
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("check.ps1"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let sent = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Missing parser input"))?
        .write_all(bytes);
    let output = child.wait_with_output()?;
    sent?;
    if !output.status.success() {
        return Err(io::Error::other("PowerShell parser failed"));
    }
    type ParsedInvocation = (usize, Vec<Argument>);
    type ParsedCalls = (Vec<Value>, Vec<(String, usize)>, Vec<ParsedInvocation>);
    let (mut issues, commands, invocations): ParsedCalls = serde_json::from_slice(&output.stdout)?;
    if !invocations.is_empty() {
        let cli = crate::registry::build()
            .map_err(|_| io::Error::other("Cannot validate afdata commands"))?;
        for (line, argv) in invocations {
            if let Some(error) = invocation::check(&cli, &argv) {
                issues.push(Finding::Invocation { line, error }.describe());
            }
        }
    }
    Ok((issues, commands))
}
