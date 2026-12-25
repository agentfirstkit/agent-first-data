//! Closed-world CLI specifications and invocation resolution.
//!
//! A [`CliSpec`] is the single registry from which parsing, combination
//! matching, typed invocations, and agent-facing help are derived. Application
//! arguments that are not part of the selected [`Combination`] are rejected
//! before application code runs.
//!
//! # Boundary contract
//!
//! Everything under `cli_spec/` is pure computation: it decides whether an
//! invocation is legal and what it resolved to. It must not know how AFDATA
//! expresses that decision. Concretely, no file in this directory may:
//!
//! - reference `crate::` (protocol events, emitters, rendering, redaction);
//! - name `serde_json::Value` in a public type — a caller's number semantics
//!   depend on which `serde_json` features the final binary unifies, so raw
//!   JSON argument values stay unparsed source text here;
//! - perform process I/O, install file sinks, or write to stdout/stderr;
//! - hardcode an AFDATA naming convention such as the `_secret` suffix.
//!
//! The core does share the crate's pure [`OutputFormat`](super::OutputFormat)
//! and [`OutputTo`](super::OutputTo) enums. They carry only the closed value
//! sets already validated by [`OutputSpec`]; rendering and process I/O remain
//! outside this module.
//!
//! `crate::cli_afdata` is the adapter that turns [`ResolvedHelp`],
//! [`ResolvedVersion`] and [`CliError`] into AFDATA events and owns the
//! `_secret` policy and what every other suffix requires of a value.
//! `scripts/validate_cli_core_boundary.sh` enforces the rules above.

mod build;
mod error;
mod help;
mod resolve;
mod sources;
mod spec;
#[cfg(test)]
mod tests;

use super::output::{OutputFormat, OutputTo};

pub use error::{CliError, CliErrorRule, InvocationReadError, InvocationReadProblem};
pub use help::{CLI_HELP_SCHEMA, CliHelp, CliShape, ResolvedDocs, ResolvedHelp, ResolvedVersion};
pub(crate) use help::{argument_key, display_help_default};
pub use resolve::{
    BoundCliSpec, BoundInvocation, BoundOutcome, BuiltCliSpec, CliOutcome, Occurrence, OutputPlan,
    ResolvedInvocation, SyntheticInvocation,
};
pub use sources::{SourceBinding, SourceChannel, SourcedArg, ValueSource};
pub use spec::{
    ArgGroup, ArgSpec, ArgSyntax, ArgValueType, CLI_SPEC_SCHEMA, CliSpec, CliSpecError, CliValue,
    Combination, CommandSpec, ExitCodeSpec, FixedValue, OutputSpec,
};

/// What a host's naming convention requires of an argument's value.
///
/// The core judges types, ranges and enum members; a host may know more from
/// the argument's name. It supplies that knowledge here, so a value the name
/// rules out is a usage error like any other.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ValueContract {
    /// What the value must be, when it is not that already. The message must
    /// not repeat the value.
    pub(crate) unmet: fn(&ArgSpec, &CliValue) -> Option<String>,
    /// A value that satisfies the contract, for synthetic argv.
    pub(crate) example: fn(&ArgSpec) -> Option<String>,
}

/// Names AFDATA parses at every command, so no command may declare them.
pub(crate) const RESERVED_ARGUMENTS: &[&str] = &[
    "--help",
    "--output",
    "--output-to",
    "--stdout-file",
    "--stderr-file",
];

/// Names AFDATA answers at the root command only.
///
/// Reserving these everywhere would cost an application a name it legitimately
/// owns past the command path — in `tool release --version 1.2.0` the version
/// is the release's, not a request for the tool's, exactly as git and cargo
/// read it — and would buy nothing: the command path is fixed before that
/// command's arguments are parsed, so a subcommand's own `--version` is never
/// ambiguous with this one.
pub(crate) const ROOT_RESERVED_ARGUMENTS: &[&str] = &["--version", "--docs"];

/// Whether AFDATA answers `name` at this command, and so owns the spelling here.
///
/// Reservation follows injection: a name is unavailable exactly where AFDATA
/// would parse it, never merely because AFDATA parses it somewhere.
/// A program that declares no version (`versioned` is false) answers no
/// `--version`, so that name stays its own even at the root.
fn is_reserved_long(command_path: &[String], versioned: bool, name: &str) -> bool {
    RESERVED_ARGUMENTS.contains(&name)
        || (command_path.is_empty()
            && ROOT_RESERVED_ARGUMENTS.contains(&name)
            && (versioned || name != "--version"))
}

fn nonempty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_snake_case(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

fn is_canonical_long(value: &str) -> bool {
    value.strip_prefix("--").is_some_and(is_command_name)
}

/// The spelling of a command, and of a long option after its `--`.
fn is_command_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
}

// A stdout file is meaningful only when protocol routing can write to stdout.
fn stdout_file_allowed(destination: &str) -> bool {
    destination != "stderr"
}
