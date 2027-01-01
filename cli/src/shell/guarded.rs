//! A closed subset of Bash. The checked argv is also the execution plan.
//! Never hand the source (or expanded values) to a shell for a second parse.
use super::*;
use agent_first_data::cli::{BoundCliSpec, BoundOutcome};
use std::path::Path;

type Registry = BoundCliSpec<Result<Command, CliStop>>;
type Checked<T> = Result<T, Value>;

pub(super) struct Policy {
    external: BTreeMap<String, PathBuf>,
    args: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Collection,
    Result,
}
struct Call {
    channel: Option<Channel>,
    program: PathBuf,
    args: Vec<String>,
    line: usize,
}

enum Step {
    Pipeline(Vec<Call>),
    If(Call),
    Else,
    End,
}

pub(super) struct Program(Vec<Step>);

fn issue(line: usize, rule: &str, message: &str) -> Value {
    json!({"line":line,"rule_id":rule,"message":message})
}

fn syntax(line: usize) -> Value {
    issue(
        line,
        "unsupported_syntax",
        "Use literal commands, double-quoted parameters and explicit afdata output options",
    )
}

impl Policy {
    pub(super) fn bind(a: &ResolvedInvocation, other: bool) -> Result<Option<Self>, CliStop> {
        let mode = a.optional_text("mode")?.unwrap_or("normal");
        let allow = crate::arguments::repeated_strings(a, "allow")?;
        let args = crate::arguments::repeated_strings(a, "arg")?;
        if mode != "mixed" && !allow.is_empty() {
            return Err(CliStop::invalid_argument(
                "Unexpected external permission",
                "Only mixed mode accepts --allow",
            ));
        }
        if mode == "normal" {
            if !args.is_empty() {
                return Err(CliStop::invalid_argument(
                    "No parameter binding in normal mode",
                    "Use strict or mixed",
                ));
            }
            return Ok(None);
        }
        if other
            || a.output_plan().stdout_file().is_some()
            || a.output_plan().stderr_file().is_some()
        {
            return Err(CliStop::invalid_argument(
                "Incompatible diagnostic options",
                "Use guarded mode with Bash and without legacy command checks",
            ));
        }
        let mut external = BTreeMap::new();
        for value in allow {
            let path = Path::new(&value);
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let invalid = || {
                CliStop::invalid_argument(
                    "Invalid external permission",
                    "Supply a unique absolute executable path other than afdata",
                )
            };
            if !path.is_absolute() || !path.is_file() || name == "afdata" || name.is_empty() {
                return Err(invalid());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if path.metadata().map_err(|_| invalid())?.permissions().mode() & 0o111 == 0 {
                    return Err(invalid());
                }
            }
            if external
                .insert(name.to_owned(), path.canonicalize().map_err(|_| invalid())?)
                .is_some()
            {
                return Err(invalid());
            }
        }
        Ok(Some(Self { external, args }))
    }

    fn call(
        &self,
        cli: &Registry,
        mut words: Vec<String>,
        line: usize,
        predicate: bool,
        input: Option<Channel>,
    ) -> Checked<Call> {
        let denied = || {
            issue(
                line,
                "command_not_allowed",
                "Use a direct data operation or a caller-authorized executable",
            )
        };
        let Some(name) = words.first() else {
            return Err(syntax(line));
        };
        let mut channel = None;
        let program = if name == "afdata" {
            let invalid = || {
                issue(
                    line,
                    "afdata_invocation",
                    "Invalid afdata arguments. Check the installed command help",
                )
            };
            let Ok(BoundOutcome::Run(bound)) = cli.resolve_from(words.iter().map(String::as_str))
            else {
                return Err(invalid());
            };
            let a = bound.invocation();
            let output = a.output_plan();
            if output.stdout_file().is_some() || output.stderr_file().is_some() {
                return Err(denied());
            }
            if predicate
                && (!a.command_path().first().is_some_and(|s| s == "bool") || !a.declares("raw"))
            {
                return Err(syntax(line));
            }
            let transform = TRANSFORMS.contains(&a.action_id());
            if output.output_format() == Some(agent_first_data::OutputFormat::Json)
                && output.output_to() == Some(agent_first_data::cli::OutputTo::Split)
            {
                if transform
                    && a.optional_text("output_file")
                        .map_err(|_| invalid())?
                        .is_none()
                {
                    channel = Some(Channel::Collection);
                }
                if a.action_id() == "get" {
                    channel = Some(Channel::Result);
                }
            }
            if let Some(input) = input
                && (!transform
                    || OTHER_INPUTS.iter().any(|id| a.declares(id))
                    || a.flag("result").map_err(|_| invalid())? != (input == Channel::Result)
                    || a.optional_text("from_events").map_err(|_| invalid())? != Some("-"))
            {
                return Err(issue(
                    line,
                    "pipeline_input",
                    "Consume collection stdin directly. Use --result only after get",
                ));
            }
            match bound.run().map_err(|_| invalid())? {
                Command::Lint { .. }
                | Command::Validate { .. }
                | Command::Render { .. }
                | Command::Construct(_)
                | Command::Raw(_)
                | Command::Lines(_)
                | Command::Text(_)
                | Command::Predicate(_)
                | Command::Read(_)
                | Command::Edit(_) => (),
                #[cfg(feature = "file")]
                Command::Batch(_) | Command::ListFiles(_) | Command::File(_) => (),
                _ => return Err(denied()),
            }
            std::env::current_exe().map_err(|_| denied())?
        } else {
            if predicate || input.is_some() {
                return Err(denied());
            }
            self.external.get(name).cloned().ok_or_else(denied)?
        };
        words.remove(0);
        Ok(Call {
            channel,
            program,
            args: words,
            line,
        })
    }

    pub(super) fn compile(&self, bytes: &[u8]) -> Checked<Program> {
        let source = std::str::from_utf8(bytes).map_err(|_| syntax(1))?;
        let cli = crate::registry::build()
            .and_then(|c| c.bind_actions(crate::command::action_handlers()))
            .map_err(|_| issue(1, "registry_error", "Cannot validate afdata commands"))?;
        let mut vars = BTreeMap::new();
        let mut steps = Vec::new();
        let mut branches = Vec::new();
        let mut pipeline: Vec<Call> = Vec::new();
        let mut continued = String::new();
        let mut limit = bytes.len().max(16 * 1024 * 1024);
        for (i, raw) in source.lines().enumerate() {
            if i >= 4096 {
                return Err(issue(
                    i + 1,
                    "script_limit",
                    "Use at most 4096 physical lines",
                ));
            }
            let line = i + 1;
            if raw.trim_start_matches([' ', '\t']).starts_with('#') && continued.is_empty() {
                continue;
            }
            if let Some(prefix) = raw.strip_suffix('\\') {
                if !prefix.ends_with([' ', '\t']) {
                    return Err(syntax(line));
                }
                continued.push_str(prefix);
                continue;
            }
            continued.push_str(raw);
            let buffer = std::mem::take(&mut continued);
            let text = buffer.trim_matches([' ', '\t']);
            if text.is_empty() || text.starts_with('#') {
                continue;
            }
            if text.contains('\0') || text.contains('\r') {
                return Err(syntax(line));
            }
            if pipeline.is_empty() {
                if text == "set -euo pipefail" && steps.is_empty() {
                    continue;
                }
                if text == "else" {
                    let Some(seen @ false) = branches.last_mut() else {
                        return Err(syntax(line));
                    };
                    *seen = true;
                    steps.push(Step::Else);
                    continue;
                }
                if text == "fi" {
                    branches.pop().ok_or_else(|| syntax(line))?;
                    steps.push(Step::End);
                    continue;
                }
                if let Some(test) = text
                    .strip_prefix("if ")
                    .and_then(|s| s.strip_suffix("; then"))
                {
                    let mut words = words(test, line, &vars, &self.args, &mut limit, false)?;
                    if words.first().is_some_and(|s| s == "afdata_test") {
                        words.splice(..1, ["afdata".into(), "bool".into()]);
                        words.push("--raw".into());
                    } else {
                        return Err(syntax(line));
                    }
                    let call = self.call(&cli, words, line, true, None)?;
                    branches.push(false);
                    steps.push(Step::If(call));
                    continue;
                }
                if let Some((name, rhs)) = text.split_once('=')
                    && super::is_name(name.as_bytes())
                {
                    if !steps.is_empty() {
                        return Err(syntax(line));
                    }
                    let mut values = words(rhs, line, &vars, &self.args, &mut limit, true)?;
                    if values.len() != 1 {
                        return Err(syntax(line));
                    }
                    vars.insert(name.to_owned(), values.remove(0));
                    continue;
                }
            }
            // Separators inside quoted values are data.
            let mut remaining = text;
            loop {
                let (part, rest) = split_pipe(remaining);
                let argv = words(part, line, &vars, &self.args, &mut limit, false)?;
                let input = pipeline.last().and_then(|call| call.channel);
                let call = self.call(&cli, argv, line, false, input)?;
                if rest.is_some() && call.channel.is_none() {
                    return Err(issue(
                        line,
                        "pipeline_output",
                        "Only a collection transform or get with split JSON output can feed another stage",
                    ));
                }
                pipeline.push(call);
                let Some(next) = rest else {
                    steps.push(Step::Pipeline(std::mem::take(&mut pipeline)));
                    break;
                };
                if next.trim().is_empty() {
                    break;
                }
                remaining = next;
            }
        }
        if !continued.is_empty()
            || !branches.is_empty()
            || !pipeline.is_empty()
            || !steps.iter().any(|s| matches!(s, Step::Pipeline(_)))
        {
            return Err(syntax(source.lines().count().max(1)));
        }
        Ok(Program(steps))
    }
}

fn split_pipe(s: &str) -> (&str, Option<&str>) {
    let mut quote = None;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if c == '|' => return (&s[..i], Some(&s[i + 1..])),
            _ => {}
        }
    }
    (s, None)
}

fn words(
    s: &str,
    line: usize,
    vars: &BTreeMap<String, String>,
    args: &[String],
    limit: &mut usize,
    assignment: bool,
) -> Checked<Vec<String>> {
    let mut chars = s.chars().peekable();
    let mut argv = Vec::new();
    while let Some(c) = chars.peek().copied() {
        if matches!(c, ' ' | '\t') {
            chars.next();
            continue;
        }
        if c == '#' {
            return Err(syntax(line));
        }
        let mut word = String::new();
        let mut quote = None;
        while let Some(ch) = chars.next() {
            match (quote, ch) {
                (Some(q), c) if q == c => quote = None,
                (None, '\'' | '"') => quote = Some(ch),
                (None, ' ' | '\t') => break,
                (Some('\''), _) => word.push(ch),
                (Some('"'), '$') => {
                    if argv.is_empty() && !assignment {
                        return Err(syntax(line));
                    }
                    let braced = chars.next_if_eq(&'{').is_some();
                    let mut key = String::new();
                    while let Some(c) = chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_') {
                        key.push(c);
                    }
                    if braced && chars.next_if_eq(&'}').is_none() {
                        return Err(syntax(line));
                    }
                    let value = if let Ok(index) = key.parse::<usize>() {
                        if (!braced && key.len() != 1) || key.starts_with('0') {
                            return Err(syntax(line));
                        }
                        args.get(index - 1)
                    } else if super::is_name(key.as_bytes()) {
                        vars.get(&key)
                    } else {
                        return Err(syntax(line));
                    };
                    let value=value.ok_or_else(||issue(line,"undefined_parameter","Bind parameters with --arg or declare a variable before the first command"))?;
                    *limit = limit.checked_sub(value.len()).ok_or_else(|| syntax(line))?;
                    word.push_str(value);
                }
                (_, '\\' | '`') => return Err(syntax(line)),
                (None, c) if !c.is_ascii_alphanumeric() && !"_./,:=+@%-".contains(c) => {
                    return Err(syntax(line));
                }
                _ => word.push(ch),
            }
        }
        if quote.is_some() {
            return Err(syntax(line));
        }
        argv.push(word)
    }
    Ok(argv)
}

impl Program {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let mut active = true;
        let mut parents = Vec::new();
        let mut output = Vec::new();
        for step in self.0 {
            match step {
                Step::If(call) => {
                    parents.push(active);
                    if active {
                        match crate::process::Run::stage(call.program, call.args, None, true) {
                            Ok((_, answer)) => active = answer,
                            Err(e) => return e.field("line", call.line).finish(None, emitter),
                        }
                    }
                }
                Step::Else => active = parents.last() == Some(&true) && !active,
                Step::End => active = parents.pop().unwrap_or(false),
                Step::Pipeline(calls) if active => {
                    let mut input = None;
                    for call in calls {
                        match crate::process::Run::stage(call.program, call.args, input, false) {
                            Ok((bytes, _)) => input = Some(bytes),
                            Err(e) => return e.field("line", call.line).finish(None, emitter),
                        }
                    }
                    output = input.unwrap_or_default();
                }
                _ => {}
            }
        }
        crate::output::write_raw(emitter, &output)
    }
}
