//! Non-executing checks for both shell front ends.
use agent_first_data::cli::{ArgSyntax, BuiltCliSpec, CliError, CliErrorRule, CommandSpec};

#[derive(serde::Deserialize)]
pub(super) enum Argument {
    Literal(String),
    /// One word. It could be the option terminator.
    Scalar,
    /// One word containing a literal slash. It cannot be the terminator.
    Path,
    /// Zero or more words. The position of following arguments is unknown.
    Many,
}

impl Argument {
    pub(super) fn bash(raw: &[u8], text: Option<&[u8]>) -> Self {
        // Mixed quoted and unquoted patterns may glob or brace-expand.
        if let Some(value) = text.and_then(|s| std::str::from_utf8(s).ok())
            && (!raw.iter().any(|b| b"*?[{~".contains(b))
                || (raw.len() >= 2
                    && raw.starts_with(b"'")
                    && raw.ends_with(b"'")
                    && !raw[1..raw.len() - 1].contains(&b'\'')))
        {
            return Self::Literal(value.to_owned());
        }
        // Restrict the proof to a double-quoted simple parameter, optionally
        // followed by a literal path suffix. Arrays and nested expansions
        // need not produce one argument.
        if let Some(body) = raw.strip_prefix(b"\"$").and_then(|s| s.strip_suffix(b"\"")) {
            let mut parts = body.splitn(2, |b| *b == b'/');
            let name = parts.next().unwrap_or_default();
            let var = name
                .strip_prefix(b"{")
                .and_then(|s| s.strip_suffix(b"}"))
                .unwrap_or(name);
            if super::is_name(var) || (!var.is_empty() && var.iter().all(u8::is_ascii_digit)) {
                return match parts.next() {
                    None => Self::Scalar,
                    Some(tail) if !tail.iter().any(|b| b"\"$\x60\\".contains(b)) => Self::Path,
                    _ => Self::Many,
                };
            }
        }
        Self::Many
    }

    fn literal(&self) -> Option<&str> {
        match self {
            Self::Literal(text) => Some(text),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Diagnostic {
    pub error: CliError,
    pub command: String,
    pub usage: Option<String>,
    pub subcommands: Vec<String>,
}

pub(super) fn check(cli: &BuiltCliSpec, args: &[Argument]) -> Option<Box<Diagnostic>> {
    let prefix: Vec<_> = args.iter().map_while(Argument::literal).collect();
    let command = cli
        .spec()
        .commands
        .iter()
        .filter(|c| {
            c.command_path.len() <= prefix.len()
                && c.command_path.iter().zip(&prefix).all(|(a, b)| a == *b)
        })
        .max_by_key(|c| c.command_path.len())?;
    let tail = &args[prefix.len()..];
    let error = cli
        .resolve_from(std::iter::once(cli.spec().name.as_str()).chain(prefix.iter().copied()))
        .err()
        .filter(|e| {
            tail.is_empty()
                || matches!(
                    e.rule,
                    CliErrorRule::UnknownCommand | CliErrorRule::UnknownArgument
                )
        })
        .or_else(|| unknown_option(cli, command, &prefix, tail))?;
    let help = cli.help(&command.command_path)?;
    Some(Box::new(Diagnostic {
        error,
        command: help.command_path,
        usage: help
            .shapes
            .into_iter()
            .map(|s| s.usage)
            .min_by_key(String::len),
        subcommands: help.subcommands,
    }))
}

// The real parser decides whether each long spelling exists. A long option
// cannot be a separate option value. After -- it can be a positional, so
// only reject it if even the minimum remaining words cannot fit.
fn unknown_option(
    cli: &BuiltCliSpec,
    command: &CommandSpec,
    prefix: &[&str],
    tail: &[Argument],
) -> Option<CliError> {
    let path = &command.command_path;
    if path.is_empty() || prefix.contains(&"--") || tail.is_empty() {
        return None;
    }
    let children: Vec<_> = cli
        .spec()
        .commands
        .iter()
        .filter(|c| c.command_path.len() > path.len() && c.command_path.starts_with(path))
        .collect();
    let (candidates, rest, offset) = if children.is_empty() {
        (vec![command], tail, prefix.len())
    } else {
        // A grouping command can dispatch to any immediate leaf. Never
        // select one by guessing the value of a variable.
        if prefix.len() != path.len()
            || !command.combinations.is_empty()
            || !matches!(tail[0], Argument::Scalar)
            || children
                .iter()
                .any(|c| c.command_path.len() != path.len() + 1)
        {
            return None;
        }
        (children, &tail[1..], prefix.len() + 1)
    };
    let mut minimum = rest.iter().filter(|a| !matches!(a, Argument::Many)).count();
    let mut may_end_options = false;
    let mut exact = true;
    for (i, arg) in rest.iter().enumerate() {
        if matches!(arg, Argument::Many) {
            exact = false;
            may_end_options = true;
            continue;
        }
        let remaining = minimum;
        minimum -= 1;
        let Some(token) = arg.literal() else {
            may_end_options |= matches!(arg, Argument::Scalar);
            continue;
        };
        if token == "--" {
            break;
        }
        if !token.starts_with("--") {
            continue;
        }
        let mut issue = None;
        for candidate in &candidates {
            let positionals = candidate
                .arguments
                .iter()
                .filter(|a| matches!(a.syntax, ArgSyntax::Positional { .. }));
            if may_end_options
                && (positionals.clone().any(|a| a.repeatable) || positionals.count() >= remaining)
            {
                return None;
            }
            let words = std::iter::once(cli.spec().name.as_str())
                .chain(candidate.command_path.iter().map(String::as_str))
                .chain(std::iter::once(token));
            match cli.resolve_from(words) {
                Err(e) if e.rule == CliErrorRule::UnknownArgument => issue = Some(e),
                _ => {
                    issue = None;
                    break;
                }
            }
        }
        if let Some(mut error) = issue {
            error.position = exact.then_some(offset + i + 1);
            if candidates.len() > 1 {
                error.hint = format!(
                    "Choose a subcommand from {} --help and use its registered arguments",
                    cli.help(path)?.command_path
                );
            }
            return Some(error);
        }
    }
    None
}
