//! `afdata shell check`: Bash that every version parses and Bash 3.2 refuses
//! when it runs.
//!
//! The one rule is about arrays. Before Bash 4.4, `set -u` ends the script at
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
    ArgSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter, ResolvedInvocation,
};
use agent_first_data::{json_error, json_result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub(super) struct ShellCheck {
    files: Vec<PathBuf>,
    max_bytes: u64,
}

pub(super) fn command(max_input_bytes: ArgSpec, protocol: &OutputSpec) -> CommandSpec {
    CommandSpec::new(["shell", "check"])
        .about("Check Bash scripts for array expansions that fail on Bash 3.2 when empty")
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
                .about("Bash script, or - for stdin"),
        )
        .arg(max_input_bytes)
        .combination(
            Combination::new("shell-check")
                .action("shell_check")
                .required(["file"])
                .optional(["max_input_bytes"])
                .output(protocol.clone()),
        )
}

pub(super) fn bind(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let files: Vec<PathBuf> = invocation
        .texts("file")?
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if files.iter().filter(|file| file.as_os_str() == "-").count() > 1 {
        return Err(CliStop::invalid_argument(
            "stdin may only be named once",
            "name each script as a file",
        ));
    }
    Ok(Command::ShellCheck(ShellCheck {
        files,
        max_bytes: read_max_bytes(invocation)?,
    }))
}

impl ShellCheck {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let mut budget = Budget::new(self.max_bytes);
        let mut violations = Vec::new();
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
            for finding in check(&bytes) {
                let mut violation = finding.describe();
                violation[name] = Value::from(value.clone());
                violations.push(violation);
            }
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
    /// `${name[@]}`, or with `*`, of an array that may be empty.
    Array {
        line: usize,
        name: String,
        all: char,
    },
    /// A quote, expansion or parenthesis without its end. Nothing after it was
    /// read as Bash reads it, so the script was not judged.
    Unterminated { line: usize },
}

impl Finding {
    fn describe(&self) -> Value {
        match self {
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

fn check(source: &[u8]) -> Vec<Finding> {
    let mut scan = Scan {
        source,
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
    let filled = |name: &String| scan.lists.get(name) == Some(&true) && !scan.named.contains(name);
    scan.expansions
        .iter()
        .filter(|(_, name, _)| !filled(name))
        .map(|(at, name, all)| Finding::Array {
            line: line_of(*at),
            name: name.clone(),
            all: *all,
        })
        .collect()
}

/// One pass over a script, following quoting as Bash does.
#[derive(Default)]
struct Scan<'a> {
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
        while let Some(byte) = self.peek() {
            if end == Some(b'`') && byte == b'`' {
                return;
            }
            match byte {
                b' ' | b'\t' | b'\r' => self.skip(1),
                b'\\' if self.starts(b"\\\n") => self.skip(2),
                b'\n' => {
                    self.newline();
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
                b'<' if self.starts(b"<<<") => self.skip(3),
                b'<' if self.starts(b"<<") => self.heredoc(),
                b'<' | b'>' => self.skip(1),
                b';' if open.last() == Some(&Open::Body)
                    && (self.starts(b";;") || self.starts(b";&")) =>
                {
                    self.skip(if self.starts(b";;&") { 3 } else { 2 });
                    open.pop();
                    open.push(Open::Pattern);
                    leading = true;
                }
                b';' | b'&' | b'|' => {
                    self.skip(1);
                    leading = !condition;
                }
                _ => {
                    let word = self.word(end);
                    let text = word.text.as_deref().unwrap_or_default();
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
                        _ => self.mention(text),
                    }
                }
            }
        }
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

    /// What `$` or a backquote starts.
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
        } else if self.starts(b"$(") {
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
