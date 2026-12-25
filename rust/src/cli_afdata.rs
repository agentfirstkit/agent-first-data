//! AFDATA adapter for the closed-world CLI core.
//!
//! [`crate::cli_spec`] decides whether an invocation is legal and what it
//! resolved to. It deliberately knows nothing about how AFDATA expresses that
//! decision. This module is the only place where the two meet: it turns a
//! resolved outcome into a protocol event and holds arguments to AFDATA's
//! naming conventions.

use crate::cli_spec::SourceChannel;
use crate::cli_spec::{
    ArgSpec, ArgValueType, BoundCliSpec, BoundOutcome, BuiltCliSpec, CliError, CliErrorRule,
    CliSpec, CliSpecError, CliValue, InvocationReadError, OutputPlan, ResolvedHelp,
    ResolvedInvocation, ResolvedVersion, ValueContract,
};
use crate::protocol::{Event, json_error, json_result};

/// Standard terminal diagnostic for an output sink that could not be installed
/// for a reason that is not about its file.
pub fn cli_output_setup_failed_event(detail: &str) -> Event {
    json_error(
        "output_setup_failed",
        if detail.is_empty() {
            "an output sink could not be established"
        } else {
            detail
        },
    )
    .build()
    .unwrap_or_else(|_| cli_invocation_invalid_event("could not construct output setup diagnostic"))
}

/// Standard terminal diagnostic for a non-broken-pipe output write failure.
pub fn cli_output_write_failed_event() -> Event {
    json_error("output_write_failed", "could not write command output")
        .build()
        .unwrap_or_else(|_| {
            cli_invocation_invalid_event("could not construct output write diagnostic")
        })
}

/// Why a CLI run ends with a given event and exit code instead of its own
/// outcome: an argv rejection, a refused pre-run check, a handler's projection
/// that cannot proceed, or a defect in how the program read its invocation.
///
/// Built from a [`CliError`] (the registry's own usage errors, exit 2), from an
/// [`InvocationReadError`] (`cli_invocation_invalid`, exit 1), with
/// [`CliStop::invalid_argument`] for a value constraint the registry cannot
/// express, or from any event and code with [`CliStop::new`].
#[derive(Debug)]
pub struct CliStop {
    event: Event,
    exit_code: u8,
}

impl CliStop {
    pub fn new(event: Event, exit_code: u8) -> Self {
        Self { event, exit_code }
    }

    /// A value the registry's types cannot judge — exactly one character, a
    /// well-formed address — refused under the same classification the parser
    /// uses for its own value errors: `cli_invalid_argument_value`, exit 2.
    pub fn invalid_argument(message: &str, hint: &str) -> Self {
        let event = json_error(CliErrorRule::InvalidArgumentValue.code(), message)
            .hint(hint)
            .retryable(false)
            .build()
            .unwrap_or_else(|_| cli_invocation_invalid_event("could not construct usage error"));
        Self::new(event, 2)
    }

    pub fn event(&self) -> &Event {
        &self.event
    }

    pub const fn exit_code(&self) -> u8 {
        self.exit_code
    }

    pub fn into_parts(self) -> (Event, u8) {
        (self.event, self.exit_code)
    }
}

impl From<CliError> for CliStop {
    fn from(error: CliError) -> Self {
        Self::new(cli_error_event(&error), error.exit_code())
    }
}

impl From<InvocationReadError> for CliStop {
    fn from(error: InvocationReadError) -> Self {
        Self::new(cli_invocation_invalid_event(&error.to_string()), 1)
    }
}

/// A handler bound to an action: the pure step from a resolved invocation to
/// the program's own command value. It runs before any output sink opens, so
/// a refusal here never leaves a redirect file behind.
pub type CliHandler<C> = fn(&ResolvedInvocation) -> Result<C, CliStop>;

/// The emitter a [`CliMain`] hands to the program, wired to the process
/// streams as the resolved plan asks.
pub type ProcessEmitter = crate::cli::CliEmitter<Box<dyn std::io::Write>>;

type VersionHook<'a> = Box<dyn FnOnce(&ResolvedVersion) -> Event + 'a>;

type CheckHook<'a, C> =
    Box<dyn FnOnce(&BoundOutcome<Result<C, CliStop>>) -> Result<(), CliStop> + 'a>;

/// The whole lifecycle of a registry-compiled CLI, from `main`.
///
/// ```text
/// build registry ─ bind actions ─ resolve argv ─ check ─ project
///     ─ install --stdout-file/--stderr-file ─ help | version | docs | run
///     ─ settle write failures ─ exit code
/// ```
///
/// Each step's failure has one report. A registry that does not build or bind
/// is `cli_spec_invalid` / `cli_actions_invalid` (exit 1); a rejected argv is
/// its [`CliError`] code; a [`check`](Self::check) or a handler may stop with a
/// [`CliStop`]. All of those happen before a sink is opened and are reported as
/// strict JSON on stderr, so a refused call never creates a redirect file.
/// Then the sinks are installed (the file's own error, or `output_setup_failed`, if they cannot be, or if
/// this build has no `stream-redirect` and one was asked for), and help,
/// version and docs are answered. A run calls `execute` with the handler's
/// command, the invocation and an emitter built from the plan; that emitter
/// is the only route to stdout and stderr, raw bytes included. Whatever
/// `execute` returns is settled against what the emitter wrote: a closed reader
/// of the output is exit 0, any other failed write exit 4 with
/// `output_write_failed`.
pub struct CliMain<'a, C> {
    bound: Result<BoundCliSpec<Result<C, CliStop>>, CliStop>,
    check: Option<CheckHook<'a, C>>,
    version: Option<VersionHook<'a>>,
}

/// A resolved command whose output sinks stay installed until this handle drops.
pub struct PreparedCli<C> {
    /// The projected command, which can be moved out without dropping the sinks.
    pub command: C,
    /// The resolved invocation.
    pub invocation: ResolvedInvocation,
    _sinks: InstalledSinks,
}

impl<C> PreparedCli<C> {
    /// Return the output plan for this process.
    pub fn output_plan(&self) -> &OutputPlan {
        self.invocation.output_plan()
    }

    /// Create an emitter for one command or logical request.
    pub fn emitter(&self) -> ProcessEmitter {
        crate::cli::CliEmitter::from_plan(self.output_plan())
    }

    /// Execute a synchronous command and settle its output status.
    pub fn execute(
        self,
        execute: impl FnOnce(C, &ResolvedInvocation, &mut ProcessEmitter) -> Result<u8, CliStop>,
    ) -> std::process::ExitCode {
        let PreparedCli {
            command,
            invocation,
            _sinks,
        } = self;
        let mut emitter = crate::cli::CliEmitter::from_plan(invocation.output_plan());
        let result = execute(command, &invocation, &mut emitter);
        settle_output(&mut emitter, result)
    }
}

impl<'a, C> CliMain<'a, C> {
    /// Bind `actions` — built from the registry, for a program whose handler
    /// table depends on it — to `cli`.
    pub fn new<I, S>(
        cli: Result<BuiltCliSpec, CliSpecError>,
        actions: impl FnOnce(&BuiltCliSpec) -> I,
    ) -> Self
    where
        I: IntoIterator<Item = (S, CliHandler<C>)>,
        S: Into<String>,
    {
        let bound = match cli {
            Err(error) => Err(startup_stop(
                "cli_spec_invalid",
                &error.to_string(),
                "fix the program's cli-spec-v2 registry",
            )),
            Ok(cli) => cli.bind_actions(actions(&cli)).map_err(|error| {
                startup_stop(
                    "cli_actions_invalid",
                    &error.to_string(),
                    "make the action handlers match the registry's actions exactly",
                )
            }),
        };
        Self {
            bound,
            check: None,
            version: None,
        }
    }

    /// Run `hook` on every resolved outcome before anything is projected or
    /// opened: capability checks that depend on how the program was started,
    /// and argument constraints that span the whole program. A refusal is
    /// reported and no sink is created.
    #[must_use]
    pub fn check(
        mut self,
        hook: impl FnOnce(&BoundOutcome<Result<C, CliStop>>) -> Result<(), CliStop> + 'a,
    ) -> Self {
        self.check = Some(Box::new(hook));
        self
    }

    /// Answer `--version` with this event instead of [`cli_version_event`]:
    /// for a program whose version identity has more to it than the registry
    /// carries, such as the protocol versions it speaks. Build it from
    /// [`crate::cli::build_cli_version`]'s fields so the standard ones stay.
    #[must_use]
    pub fn version(mut self, event: impl FnOnce(&ResolvedVersion) -> Event + 'a) -> Self {
        self.version = Some(Box::new(event));
        self
    }

    /// Resolve `argv` and carry the call through to its exit code.
    pub fn run<A, T>(
        self,
        argv: A,
        execute: impl FnOnce(C, &ResolvedInvocation, &mut ProcessEmitter) -> Result<u8, CliStop>,
    ) -> std::process::ExitCode
    where
        A: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString>,
    {
        match self.prepare(argv) {
            Ok(prepared) => prepared.execute(execute),
            Err(exit) => exit,
        }
    }

    /// Resolve argv and install output sinks, or complete a lifecycle response.
    ///
    /// An exit code represents a completed help, version, or documentation
    /// response, or an error reported during preparation.
    pub fn prepare<A, T>(self, argv: A) -> Result<PreparedCli<C>, std::process::ExitCode>
    where
        A: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString>,
    {
        let outcome = self
            .bound
            .and_then(|bound| bound.resolve_from(argv).map_err(CliStop::from));
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(stop) => return Err(stop_before_output(stop)),
        };
        if let Some(check) = self.check
            && let Err(stop) = check(&outcome)
        {
            return Err(stop_before_output(stop));
        }
        match outcome {
            BoundOutcome::Run(invocation) => {
                let (projected, invocation) = invocation.run_with_invocation();
                let command = match projected {
                    Ok(command) => command,
                    Err(stop) => return Err(stop_before_output(stop)),
                };
                let sinks = prepare_sinks(invocation.output_plan())?;
                Ok(PreparedCli {
                    command,
                    invocation,
                    _sinks: sinks,
                })
            }
            BoundOutcome::Docs(docs) => Err(run_with_plan(docs.output_plan(), |emitter| {
                Ok(emitter.finish_raw(render_cli_reference(docs.registry()).as_bytes()))
            })),
            BoundOutcome::Help(help) => Err(run_with_plan(help.output_plan(), |emitter| {
                if help.output_plan().output_format() == Some(crate::OutputFormat::Plain) {
                    Ok(emitter.finish_raw(help.plain().as_bytes()))
                } else {
                    Ok(emitter.finish(cli_help_event(&help), 0))
                }
            })),
            BoundOutcome::Version(version) => {
                Err(run_with_plan(version.output_plan(), |emitter| {
                    let event = match self.version {
                        Some(event) => event(&version),
                        None => cli_version_event(&version),
                    };
                    Ok(emitter.finish(event, 0))
                }))
            }
        }
    }
}

/// The output half of [`CliMain`], for a program that arrived at its
/// [`OutputPlan`] some other way — a translated foreign grammar, say.
///
/// Installs the plan's file sinks, builds the emitter the plan asks for, runs
/// `execute`, and settles its exit code against what the emitter wrote. A
/// [`CliStop`] from `execute` is emitted through that emitter.
pub fn run_with_plan(
    plan: &OutputPlan,
    execute: impl FnOnce(&mut ProcessEmitter) -> Result<u8, CliStop>,
) -> std::process::ExitCode {
    let _sinks = match prepare_sinks(plan) {
        Ok(sinks) => sinks,
        Err(exit) => return exit,
    };
    let mut emitter = crate::cli::CliEmitter::from_plan(plan);
    let result = execute(&mut emitter);
    settle_output(&mut emitter, result)
}

fn settle_output(
    emitter: &mut ProcessEmitter,
    result: Result<u8, CliStop>,
) -> std::process::ExitCode {
    let code = match result {
        Ok(code) => emitter.exit_code(code),
        Err(stop) => {
            let (event, code) = stop.into_parts();
            emitter.finish(event, code)
        }
    };
    std::process::ExitCode::from(code)
}

#[cfg(feature = "stream-redirect")]
type InstalledSinks = Option<crate::stream_redirect::InstalledStreamRedirect>;
#[cfg(not(feature = "stream-redirect"))]
type InstalledSinks = ();

fn prepare_sinks(plan: &OutputPlan) -> Result<InstalledSinks, std::process::ExitCode> {
    install_sinks(plan).map_err(|event| stop_before_output(CliStop::new(*event, 1)))
}

#[cfg(feature = "stream-redirect")]
fn install_sinks(plan: &OutputPlan) -> Result<InstalledSinks, Box<Event>> {
    crate::stream_redirect::install_from_plan(plan).map_err(|error| {
        Box::new(
            crate::ErrorBuilder::from(&error)
                .build()
                .unwrap_or_else(|_| cli_output_setup_failed_event(&error.to_string())),
        )
    })
}

#[cfg(not(feature = "stream-redirect"))]
fn install_sinks(plan: &OutputPlan) -> Result<InstalledSinks, Box<Event>> {
    if plan.stdout_file().is_some() || plan.stderr_file().is_some() {
        return Err(Box::new(cli_output_setup_failed_event(
            "this build has no stream-redirect support, so file sinks are unavailable",
        )));
    }
    Ok(())
}

fn startup_stop(code: &str, message: &str, hint: &str) -> CliStop {
    let event = json_error(code, message)
        .hint(hint)
        .build()
        .unwrap_or_else(|_| cli_invocation_invalid_event("could not construct startup error"));
    CliStop::new(event, 1)
}

/// Nothing has been opened yet, so the report is JSON on stderr
/// whatever the argv asked for: a refused call has no output plan to honor.
fn stop_before_output(stop: CliStop) -> std::process::ExitCode {
    let (event, code) = stop.into_parts();
    let mut emitter = crate::cli::CliEmitter::from_output_to(
        crate::cli::OutputTo::Stderr,
        crate::OutputFormat::Json,
    );
    std::process::ExitCode::from(emitter.finish(event, code))
}

/// The JSON type an argument's value has when a program writes it down. `None`
/// for a flag, which carries no value, and for JSON, which may be any type.
fn declared_json_type(argument: &ArgSpec) -> Option<&'static str> {
    match argument.value_type {
        ArgValueType::Flag | ArgValueType::Json => None,
        ArgValueType::Integer { .. } if argument.value_type.is_wide_integer() => Some("string"),
        ArgValueType::Integer { .. } => Some("integer"),
        ArgValueType::Number { .. } => Some("number"),
        ArgValueType::String { .. } | ArgValueType::Enum { .. } => Some("string"),
    }
}

/// What an argument's name requires of `value`, when it is not that already.
///
/// A sourced operand is text whatever channel it arrives through, so its text
/// stands for the type its name declares, as a dotenv value does.
fn unmet_by_argument_name(argument: &ArgSpec, value: &CliValue) -> Option<String> {
    use serde_json::Value;
    let value = match argument.value_type.written(value.clone()) {
        CliValue::Bool(_) => return None,
        CliValue::String(text) => Value::from(text),
        CliValue::Integer(number) => Value::from(number),
        CliValue::Number(number) => Value::from(number),
        CliValue::Json(text) => serde_json::from_str(&text).ok()?,
        CliValue::List(values) => {
            return values
                .iter()
                .find_map(|value| unmet_by_argument_name(argument, value));
        }
    };
    crate::lint::unmet_by_name(&argument.argument_id, &value, argument.source.is_some())
}

/// A value of the kind an argument's name declares, for synthetic argv. `None`
/// where any value of the argument's type will do.
fn example_by_argument_name(argument: &ArgSpec) -> Option<String> {
    use crate::suffix::ValueType;
    let text = match crate::suffix::declared_value(&argument.argument_id)? {
        ValueType::Any => return None,
        ValueType::Number | ValueType::Integer | ValueType::NonNegativeInteger => "1",
        ValueType::Rfc3339 => "2026-01-02T03:04:05Z",
        ValueType::Rfc3339Date => "2026-01-02",
        ValueType::Rfc3339Time => "03:04:05",
        ValueType::Bcp47 => "en",
        ValueType::Slug => "value",
        ValueType::UtcOffset => "UTC",
        ValueType::Url => "https://example.com/",
    };
    match argument.value_type {
        ArgValueType::String { .. } | ArgValueType::Number { range: None } => Some(text.to_owned()),
        ArgValueType::Json if text == "1" => Some(text.to_owned()),
        ArgValueType::Json => Some(format!("\"{text}\"")),
        // The registry's own members and bounds are held to the name already.
        ArgValueType::Flag
        | ArgValueType::Integer { .. }
        | ArgValueType::Number { .. }
        | ArgValueType::Enum { .. } => None,
    }
}

/// Build a registry under AFDATA's naming conventions.
///
/// An argument's name declares its value the way a field's does. A type no
/// value of which fits the suffix fails the build — `--timeout-ms` read as free
/// text — and a value that does not fit is a usage error before the command
/// runs.
///
/// An argument whose name ends in `_secret` is secret, and nothing else makes
/// it so: the same name decides for config keys, log fields, and
/// [`redact_argv`](crate::redact_argv), so what the parser keeps out of help
/// and errors is exactly what redaction hides.
pub fn build_afdata_cli(mut spec: CliSpec) -> Result<BuiltCliSpec, CliSpecError> {
    let redactor = crate::Redactor::new();
    for argument in spec.shared_arguments.iter_mut().chain(
        spec.commands
            .iter_mut()
            .flat_map(|command| &mut command.arguments),
    ) {
        // A flag has no value, so `_secret` in its name says what the flag
        // is *about* — `--reveal-secret` asks to reveal one, it does not
        // carry one.
        argument.sensitive = redactor.is_secret_name(&argument.argument_id)
            && !matches!(argument.value_type, ArgValueType::Flag);

        if argument.source.is_none()
            && let Some(ty) = declared_json_type(argument)
            && let Some(admitted) = crate::lint::type_excluded_by_name(&argument.argument_id, ty)
        {
            return Err(CliSpecError {
                rule: "value_type_contradicts_name",
                message: format!(
                    "argument `{}` takes {}, but its name declares {admitted}; change the value \
                     type, or rename the argument",
                    argument.argument_id,
                    match ty {
                        "integer" => "an integer",
                        "number" => "a number",
                        _ if argument.value_type.is_wide_integer() =>
                            "an integer too wide for a JSON number",
                        _ => "text",
                    }
                ),
            });
        }

        // A prompt suppresses terminal echo and blocks until a person
        // types — the first only means something for a secret, and the
        // second is a hang in the agent-run case this CLI is for. So the
        // channel is available exactly where it earns its cost.
        if let Some(binding) = &argument.source
            && binding.channel == SourceChannel::Prompt
            && !redactor.is_secret_name(&binding.operand)
        {
            return Err(CliSpecError {
                rule: "prompt_source_without_secret",
                message: format!(
                    "operand `{}` offers a prompt; rename it to `{}_secret`, or drop the \
                     channel — prompting blocks on a terminal for a value that is not a \
                     credential",
                    binding.operand, binding.operand
                ),
            });
        }
    }
    let mut cli = spec.build()?;
    cli.hold_values_to(ValueContract {
        unmet: unmet_by_argument_name,
        example: example_by_argument_name,
    })?;
    cli.hide_help_defaults(|argument| {
        redactor.is_url_name(&argument.argument_id)
            || redactor.is_url_name(&crate::cli_spec::argument_key(argument))
    });
    Ok(cli)
}

/// Wrap a resolved help response in a `cli-help-v3` result event.
pub fn cli_help_event(help: &ResolvedHelp) -> Event {
    json_result(serde_json::json!({
        "code": "help",
        "help": help.model(),
    }))
    .build()
}

/// Wrap a resolved version response in a protocol result event.
///
/// This delegates to [`crate::cli::build_cli_version`] rather than assembling its
/// own payload. There is one version shape — `{code, name, version}` plus
/// `display_name`/`build` when the registry carries them — and it is the same
/// one the Go, Python, and TypeScript SDKs emit.
pub fn cli_version_event(version: &ResolvedVersion) -> Event {
    crate::cli::build_cli_version(
        version.name(),
        version.display_name(),
        version.version(),
        version.build(),
    )
}

/// Static prose for the generated CLI reference.
///
/// Kept as Markdown files rather than escaped Rust string literals: these are
/// paragraphs, and as `\`-continued literals they cannot be read as prose in a
/// diff, need every backtick and quote escaped, and turn a wording change into
/// an exercise in line continuations. The surrounding structure — headings,
/// tables, per-command sections — stays in code, because that part is generated
/// from the registry and is not prose.
///
/// This reference is emitted by every spore's `--docs`, not just afdata's, so
/// the text is shared library data and belongs beside the generator.
const SHAPES_PROSE: &str = include_str!("cli_reference/shapes.md");
const CLI_ERRORS_PROSE: &str = include_str!("cli_reference/cli-errors.md");

/// Render an offline Markdown reference for a whole registry.
///
/// help-v3 is deliberately lossy: it answers "how do I call this" one command
/// at a time, in as few tokens as possible. A reference manual wants the
/// opposite, so it is a separate capability rather than a format on the
/// discovery path — the agent's `--help` never grows a documentation mode, and
/// the manual can never disagree with the parser, because both are this
/// registry. `--docs` is injected into every registry, so a tool exposes this
/// without registering a command, and without spending a line of its
/// subcommand listing on something no agent calls.
///
/// What is deliberately *not* repeated: a lone combination's description and
/// id — the command heading already carries the description, and the id only
/// matters for telling siblings apart. Shared output and argument defaults
/// are stated once at the widest scope at which they apply.
pub fn render_cli_reference(cli: &BuiltCliSpec) -> String {
    let spec = cli.spec();
    let name = spec.name.as_str();
    let mut commands: Vec<&crate::cli_spec::CommandSpec> = spec
        .commands
        .iter()
        .filter(|command| !command.combinations.is_empty())
        .collect();
    commands.sort_by(|left, right| left.command_path.cmp(&right.command_path));

    let path_of = |command: &crate::cli_spec::CommandSpec| {
        if command.command_path.is_empty() {
            name.to_string()
        } else {
            format!("{name} {}", command.command_path.join(" "))
        }
    };

    let mut out = String::new();
    out.push_str(&format!("# {name} CLI reference\n\n"));
    out.push_str(&format!(
        "<!-- Generated by `{name} --docs`. Do not edit by hand. -->\n\n"
    ));
    if let Some(about) = &spec.about {
        out.push_str(&format!("{about}\n\n"));
    }
    out.push_str(&format!(
        "`{name}` is compiled from a closed `cli-spec-v2` registry: one source for argv parsing, \
         typed invocation values, which parameter combinations are legal, output contracts, and \
         help. An invocation runs only when it matches exactly one registered combination.\n\n"
    ));

    // Everything AFDATA registers on the caller's behalf, in one place. Split
    // across sections it reads as unrelated trivia, and `--version`/`--docs`
    // fall through the gap entirely — they belong to no command, so no command
    // section would ever mention them.
    let baseline = baseline_output(&commands);
    out.push_str("## Global arguments\n\n");
    // Not "no command declares them": `--version` and `--docs` are answered by
    // the root alone, so a command may declare its own argument under that
    // spelling — where one does, the entry below is still only the root's.
    out.push_str(
        "AFDATA registers these itself, so the syntax in [Commands](#commands) \
         leaves them out.\n\n",
    );
    out.push_str("| Argument | Where | What it does |\n|---|---|---|\n");
    out.push_str(
        "| `--help` | every command | Every legal shape of that command, complete, plus its \
         subcommands. JSON by default; `--output plain` for a terminal. |\n",
    );
    if spec.version.is_some() {
        out.push_str(&format!(
            "| `--version` | {name} only | Name, version, and build identity as one protocol \
             result. |\n"
        ));
    }
    out.push_str(&format!(
        "| `--docs` | {name} only | This document, rendered from the registry. |\n"
    ));
    if let Some(crate::cli_spec::OutputSpec::Protocol {
        formats,
        destinations,
        default_format,
        default_destination,
        ..
    }) = &baseline
    {
        out.push_str(&format!(
            "| `--output <FORMAT>` | per output contract | Render as {} (default \
             `{default_format}`). |\n",
            formats.join(", ")
        ));
        out.push_str(&format!(
            "| `--output-to <DESTINATION>` | per output contract | Route results and diagnostics \
             to {} (default `{default_destination}`). |\n",
            destinations.join(", ")
        ));
    }
    out.push_str(
        "| `--stdout-file <PATH>`, `--stderr-file <PATH>` | per output contract | Append that \
         stream to a file instead. |\n\n",
    );
    let baseline_line = baseline.as_ref().map(describe_output);
    // The table above already lists the arguments and their values; the only
    // thing left to say is what a successful call actually writes.
    if baseline.is_some() {
        out.push_str(
            "Success output is protocol events, on those terms, unless a command's own \
             **Output** line says otherwise.\n\n",
        );
    }
    out.push_str(SHAPES_PROSE);
    out.push('\n');

    out.push_str("## Commands\n\n");
    for command in &commands {
        let path = path_of(command);
        let anchor = path.replace(' ', "-");
        let about = command.about.as_deref().unwrap_or("");
        out.push_str(&format!("- [`{path}`](#{anchor}) — {about}\n"));
    }
    out.push('\n');

    for command in &commands {
        let path = path_of(command);
        out.push_str(&format!("### `{path}`\n\n"));
        if let Some(about) = &command.about {
            out.push_str(&format!("{about}\n\n"));
        }

        let model = cli.help_model(command, false);
        let output_varies = command
            .combinations
            .windows(2)
            .any(|pair| describe_output(&pair[0].output) != describe_output(&pair[1].output));
        for (shape, combination) in model.shapes.iter().zip(&command.combinations) {
            if model.shapes.len() > 1 {
                let differs = shape.about.as_deref().unwrap_or_default();
                out.push_str(&format!("#### `{}` — {differs}\n\n", shape.id));
            }
            let usage = &shape.usage;
            let fence = "`".repeat(backtick_fence_len(usage).max(3));
            out.push_str(&format!("{fence}\n{usage}\n{fence}\n\n"));
            if output_varies {
                out.push_str(&format!(
                    "Output: {}.\n\n",
                    describe_output(&combination.output)
                ));
            }
            render_reference_defaults(&mut out, &shape.defaults);
        }

        if !output_varies {
            let contract = describe_output(&command.combinations[0].output);
            if Some(&contract) != baseline_line.as_ref() {
                out.push_str(&format!("Output: {contract}.\n\n"));
            }
        }
        if model.shapes.len() > 1 && model.defaults.keys().any(|name| !is_output_default(name)) {
            out.push_str("#### Shared defaults\n\n");
        }
        render_reference_defaults(&mut out, &model.defaults);

        let documented: Vec<(&crate::cli_spec::ArgSpec, String)> = command
            .arguments
            .iter()
            .filter_map(|argument| Some((argument, argument.about.clone()?)))
            .collect();
        if !documented.is_empty() {
            if model.shapes.len() > 1 {
                // One table per command, so it necessarily spans shapes that
                // cannot be used together; the syntax above is what says which
                // argument belongs where.
                out.push_str("Arguments across every shape above:\n\n");
            }
            out.push_str("| Argument | Meaning |\n|---|---|\n");
            for (argument, about) in documented {
                // The same spelling the usage line above uses, so the table can
                // be read against it without translating ids back to flags.
                out.push_str(&format!(
                    "| `{}` | {about} |\n",
                    crate::cli_spec::argument_key(argument)
                ));
            }
            out.push('\n');
        }

        // After the table, because it is the paragraph the table cannot hold.
        if let Some(note) = &command.reference_note {
            out.push_str(note.trim_end());
            out.push_str("\n\n");
        }
    }

    out.push_str("## Exit codes\n\n");
    out.push_str(
        "| Code | Meaning |\n|---|---|\n\
         | 0 | The command ran and succeeded. |\n\
         | 1 | The command ran and failed. The event carries a domain `error.code`. |\n\
         | 2 | The invocation was rejected before anything ran. `error.code` is one of the \
         `cli_*` codes below. |\n",
    );
    // Sorted rather than left in declaration order: the table is read by code,
    // and a registry author's ordering is not the reader's.
    let mut declared_exit_codes: Vec<(u8, &str)> = spec
        .exit_codes
        .iter()
        .map(|exit| (exit.code, exit.meaning.as_str()))
        .collect();
    declared_exit_codes.push((
        4,
        "Output could not be written (`output_write_failed`); a reader that stops reading the output is success.",
    ));
    declared_exit_codes.sort_by_key(|(code, _)| *code);
    for (code, meaning) in declared_exit_codes {
        out.push_str(&format!("| {code} | {meaning} |\n"));
    }
    out.push_str(
        "\nThe split is the useful one for a caller: exit 2 means the call was never made, so \
         retrying it unchanged cannot help, while exit 1 means it was.\n\n",
    );

    out.push_str("## CLI errors\n\n");
    out.push_str(CLI_ERRORS_PROSE);
    out
}

/// One line per command saying what its success output is, because the usage
/// line can only show that by omission.
fn describe_output(output: &crate::cli_spec::OutputSpec) -> String {
    use crate::cli_spec::OutputSpec;
    match output {
        OutputSpec::Raw { file_sinks } => format!(
            "raw bytes on success; rejects `--output` and `--output-to`{}. Failures are still \
             strict JSON on stderr",
            render_file_sinks(file_sinks)
        ),
        OutputSpec::Protocol {
            formats,
            destinations,
            default_format,
            default_destination,
            file_sinks,
            ..
        } => format!(
            "protocol events; `--output` {} (default `{default_format}`), `--output-to` {} \
             (default `{default_destination}`){}",
            formats.join("/"),
            destinations.join("/"),
            render_file_sinks(file_sinks),
        ),
    }
}

/// The output contract most commands share, if there is one worth hoisting.
///
/// Deterministic: ties break on the rendered description, never on registration
/// order, so the same registry always renders the same document.
fn baseline_output(
    commands: &[&crate::cli_spec::CommandSpec],
) -> Option<crate::cli_spec::OutputSpec> {
    let mut counts: std::collections::BTreeMap<String, (usize, crate::cli_spec::OutputSpec)> =
        std::collections::BTreeMap::new();
    for command in commands {
        let mut contracts: Vec<&crate::cli_spec::OutputSpec> = Vec::new();
        for combination in &command.combinations {
            if !contracts.contains(&&combination.output) {
                contracts.push(&combination.output);
            }
        }
        if let [only] = contracts.as_slice() {
            let entry = counts
                .entry(describe_output(only))
                .or_insert((0, (*only).clone()));
            entry.0 += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|left, right| left.1.0.cmp(&right.1.0).then_with(|| right.0.cmp(&left.0)))
        .filter(|(_, (count, _))| *count > 1)
        .map(|(_, (_, spec))| spec)
}

fn is_output_default(name: &str) -> bool {
    matches!(name, "--output" | "--output-to")
}

fn render_reference_defaults(
    out: &mut String,
    defaults: &std::collections::BTreeMap<String, crate::cli_spec::CliValue>,
) {
    let items: Vec<_> = defaults
        .iter()
        .filter(|(name, _)| !is_output_default(name))
        .map(|(name, value)| {
            let literal = crate::cli_spec::display_help_default(value);
            format!("{} = {}", code_span(name), code_span(&literal))
        })
        .collect();
    if !items.is_empty() {
        out.push_str(&format!("If omitted, {}.\n\n", items.join(", ")));
    }
}

fn backtick_fence_len(text: &str) -> usize {
    let mut longest = 0;
    let mut run = 0;
    for byte in text.bytes() {
        if byte == b'`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest + 1
}

fn code_span(text: &str) -> String {
    let fence = "`".repeat(backtick_fence_len(text));
    if text.starts_with('`') || text.ends_with('`') {
        format!("{fence} {text} {fence}")
    } else {
        format!("{fence}{text}{fence}")
    }
}

fn render_file_sinks(file_sinks: &[String]) -> String {
    let mut names: Vec<&str> = Vec::new();
    if file_sinks.iter().any(|sink| sink == "stdout") {
        names.push("`--stdout-file`");
    }
    if file_sinks.iter().any(|sink| sink == "stderr") {
        names.push("`--stderr-file`");
    }
    if names.is_empty() {
        String::new()
    } else {
        format!("; redirect with {}", names.join(" or "))
    }
}

/// Wrap a CLI-resolution failure in an event whose `code` names the failure.
///
/// The classification lives in `code`, the way `document_path_not_found` and
/// its siblings already do — not in a second field beside a generic
/// `cli_error`. One error taxonomy, one place to read it, and the skill's
/// standing instruction ("branch on `error.code`") covers CLI errors too.
///
/// The event never carries raw argument values; `message` names the offending
/// argument, and `hint` says what to run next.
pub fn cli_error_event(error: &CliError) -> Event {
    let builder = json_error(error.rule.code(), &error.message)
        .hint(error.hint.as_str())
        .retryable(false);
    let builder = match error.position {
        Some(position) => builder.field("argument_position", position.into()),
        None => builder,
    };
    match builder.build() {
        Ok(event) => event,
        Err(_) => json_error("cli_error", "failed to build CLI error")
            .retryable(false)
            .build()
            .unwrap_or_else(|_| {
                // All literals above are valid; this branch is unreachable
                // but keeps production code panic-free.
                json_result(serde_json::json!({"code":"internal_cli_error"})).build()
            }),
    }
}

/// The standard event for a program that misread its own resolved invocation.
///
/// Dispatch itself cannot fail —
/// [`crate::cli_spec::BoundCliSpec::resolve_from`] binds the handler while
/// resolving, so there is no undispatchable invocation to report. What remains
/// is a handler reading an argument the selected combination does not supply:
/// an id it does not declare, or one whose type does not match the accessor.
/// [`crate::cli_spec::BoundCliSpec::call_every_combination`] catches the first
/// from a test; this is for a program that also wants to say something at
/// runtime.
///
/// It is a defect in the program, never in what the user typed, and the code
/// and exit status have to say so. Reporting it as a usage error tells the
/// caller to fix their command line and retry, and retrying cannot help — a
/// mistake that has already been made in the wild, as
/// `cli_invalid_argument_value` at exit 2. Emit this and exit 1; the
/// application still owns the exit.
pub fn cli_invocation_invalid_event(detail: &str) -> Event {
    let builder = json_error("cli_invocation_invalid", detail)
        .hint("this is a defect in the program, not in the command; report it")
        .retryable(false);
    match builder.build() {
        Ok(event) => event,
        Err(_) => json_error("cli_invocation_invalid", "invocation cannot be dispatched")
            .retryable(false)
            .build()
            .unwrap_or_else(|_| {
                // The literals above are valid, so this is unreachable; it
                // keeps the path panic-free the way `cli_error_event` does.
                json_result(serde_json::json!({"code":"internal_cli_error"})).build()
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli_spec::SourcedArg;
    use crate::cli_spec::{ArgSpec, CliOutcome, Combination, CommandSpec, OutputSpec};

    fn output() -> OutputSpec {
        OutputSpec::protocol(["json"], ["split"], "json", "split")
    }

    /// As `spec_with`, for an argument whose default stands in when it is left
    /// out.
    fn optional_spec_with(argument: ArgSpec) -> CliSpec {
        let id = argument.argument_id.clone();
        CliSpec::new("demo", "1").command(
            CommandSpec::root().arg(argument).combination(
                Combination::new("only")
                    .action("only")
                    .optional([id])
                    .output(output()),
            ),
        )
    }

    fn spec_with(argument: ArgSpec) -> CliSpec {
        let id = argument.argument_id.clone();
        CliSpec::new("demo", "1").command(
            CommandSpec::root().arg(argument).combination(
                Combination::new("only")
                    .action("only")
                    .required([id])
                    .output(output()),
            ),
        )
    }

    #[test]
    fn a_cli_declares_exit_codes_beyond_afdatas_own() {
        let spec = CliSpec::new("demo", "1.0.0")
            .lifecycle_output(output())
            .exit_code(5, "An application-specific failure.")
            .exit_code(3, "The command ran and partly succeeded.")
            .command(CommandSpec::root())
            .build()
            .unwrap();
        let reference = render_cli_reference(&spec);
        let table = reference
            .split("## Exit codes")
            .nth(1)
            .expect("the reference documents exit codes");
        // Sorted by code, not by declaration order: the table is read by code.
        let partial = table.find("| 3 | The command ran and partly succeeded. |");
        let write_failed = table.find("| 5 | An application-specific failure. |");
        assert!(partial.is_some() && write_failed.is_some(), "{table}");
        assert!(partial < write_failed, "{table}");
    }

    fn sourced_spec(operand: &SourcedArg) -> CliSpec {
        CliSpec::new("demo", "1").command(
            CommandSpec::root().sourced(operand).combination(
                Combination::new("only")
                    .action("only")
                    .group(operand.group())
                    .output(output()),
            ),
        )
    }

    /// Each channel says how the value arrives, so no `about` repeats it.
    #[test]
    fn a_sourced_operand_renders_each_channel_into_help_and_docs() {
        let token = SourcedArg::new("--token-secret", [SourceChannel::Env, SourceChannel::File])
            .about("Token this host requires");
        let built = build_afdata_cli(sourced_spec(&token)).expect("registry builds");

        let reference = render_cli_reference(&built);
        for note in [
            "Token this host requires, from an environment variable",
            "Token this host requires, from a file, or - for stdin",
        ] {
            assert!(reference.contains(note), "{reference}");
        }
        let CliOutcome::Help(help) = built
            .resolve_from(vec!["demo", "--help"])
            .expect("help resolves")
        else {
            panic!("--help must resolve to help");
        };
        let model = serde_json::to_value(help.model()).expect("help serializes");
        assert_eq!(
            model["shapes"][0]["usage"].as_str().map(|usage| {
                usage.contains("[--token-secret-env <VAR>|--token-secret-file <PATH>]")
            }),
            Some(true),
            "{model}"
        );
    }

    #[test]
    fn reference_and_help_scope_public_defaults_and_preserve_literals() {
        let literal = "`<value>|[--output fake]\nnext\\line`";
        let url = "https://reader:url-canary@sample.invalid/";
        let spec = CliSpec::new("demo", "1")
            .shared_arg(ArgSpec::option("--endpoint-url", "URL").default(url))
            .command(
                CommandSpec::root()
                    .arg(ArgSpec::option("--text", "TEXT").default(literal))
                    .arg(
                        ArgSpec::option("--mode", "VALUE")
                            .one_of(["first", "second"])
                            .default("first"),
                    )
                    .arg(
                        ArgSpec::option("--backup-url", "URL")
                            .one_of([url])
                            .default(url),
                    )
                    .combination(
                        Combination::new("first")
                            .about("First invocation")
                            .action("first")
                            .fixed("mode", "first")
                            .optional(["text", "backup_url"])
                            .output(output()),
                    )
                    .combination(
                        Combination::new("second")
                            .about("Second invocation")
                            .action("second")
                            .fixed("mode", "second")
                            .output(OutputSpec::protocol(["plain"], ["split"], "plain", "split")),
                    ),
            );
        let built = build_afdata_cli(spec).expect("registry builds");
        let CliOutcome::Help(help) = built.resolve_from(["demo", "--help"]).unwrap() else {
            panic!("expected help");
        };
        let model = serde_json::to_value(help.model()).unwrap();
        assert_eq!(
            model["defaults"],
            serde_json::json!({"--output-to": "split"})
        );
        assert_eq!(model["shapes"][0]["about"], "First invocation");
        assert_eq!(
            model["shapes"][0]["defaults"],
            serde_json::json!({"--mode": "first", "--output": "json", "--text": literal})
        );
        assert_eq!(model["shapes"][1]["about"], "Second invocation");
        assert_eq!(
            model["shapes"][1]["defaults"],
            serde_json::json!({"--output": "plain"})
        );
        assert!(model["notes"]["--text"].is_null());
        assert!(!model.to_string().contains("url-canary"), "{model}");

        let plain = help.plain();
        assert!(
            plain.contains(&format!(
                "  defaults: --mode=first --output=json --text={literal:?}\n"
            )),
            "{plain}"
        );
        assert!(plain.contains("  defaults: --output=plain\n"), "{plain}");
        assert!(
            plain.ends_with("\ndefaults: --output-to=split\n"),
            "{plain}"
        );
        assert!(!plain.contains("url-canary"), "{plain}");

        let reference = render_cli_reference(&built);
        let (first, second) = reference.split_once("#### `second`").unwrap();
        assert!(
            first.contains("If omitted, `--mode` = `first`, `--text` ="),
            "{first}"
        );
        assert!(first.contains(&format!("``{literal:?}``")), "{first}");
        assert!(first.contains("default `json`"), "{first}");
        assert!(second.contains("default `plain`"), "{second}");
        assert!(!second.contains("`--mode` = `first`"), "{second}");
        assert!(!reference.contains("url-canary"), "{reference}");

        let CliOutcome::Run(invocation) = built.resolve_from(["demo"]).unwrap() else {
            panic!("expected default invocation");
        };
        assert_eq!(invocation.text("endpoint_url").unwrap(), url);
    }

    #[test]
    fn a_shared_secret_cannot_declare_a_default() {
        let error = build_afdata_cli(
            CliSpec::new("demo", "1")
                .shared_arg(ArgSpec::option("--token-secret", "TOKEN").default("secret-canary"))
                .command(
                    CommandSpec::root()
                        .combination(Combination::new("only").action("only").output(output())),
                ),
        )
        .expect_err("secret defaults must fail the build");
        assert_eq!(error.rule, "sensitive_default");
        assert!(!error.message.contains("secret-canary"));
    }

    #[test]
    fn channels_are_exclusive_and_resolve_unread() {
        let token = SourcedArg::new("--token-secret", [SourceChannel::Argv, SourceChannel::Env]);
        let built = build_afdata_cli(sourced_spec(&token)).expect("registry builds");
        let error = built
            .resolve_from(["demo", "--token-secret", "t", "--token-secret-env", "NAME"])
            .expect_err("two channels");
        assert!(error.message.contains("only one of"), "{}", error.message);
        assert!(
            built
                .resolve_from(["demo", "--token-secret-env", ""])
                .is_err()
        );

        for (argv, expected) in [
            (
                ["demo", "--token-secret-env", "NAME"],
                crate::cli_spec::ValueSource::Env("NAME".to_string()),
            ),
            (
                ["demo", "--token-secret", "env:NAME"],
                crate::cli_spec::ValueSource::Literal("env:NAME".to_string()),
            ),
        ] {
            let CliOutcome::Run(invocation) = built.resolve_from(argv).expect("accepted") else {
                panic!("must resolve to a run");
            };
            assert_eq!(invocation.source("token_secret").unwrap(), expected);
        }
    }

    /// Prompting suppresses echo and blocks on a terminal. Both only make sense
    /// for a credential, so the channel is refused anywhere else.
    #[test]
    fn the_prompt_channel_is_refused_on_a_non_secret_operand() {
        let label = SourcedArg::new("--label", [SourceChannel::Prompt]);
        let error =
            build_afdata_cli(sourced_spec(&label)).expect_err("prompt on a non-secret operand");
        assert_eq!(error.rule, "prompt_source_without_secret");
        let token = SourcedArg::new("--token-secret", [SourceChannel::Prompt]);
        assert!(build_afdata_cli(sourced_spec(&token)).is_ok());
    }

    /// An argument's name declares its value the way a field's name does.
    #[test]
    fn a_type_that_contradicts_the_name_fails_the_build() {
        for argument in [
            ArgSpec::option("--timeout-ms", "MS"),
            ArgSpec::option("--release-slug", "SLUG").integer(),
            ArgSpec::option("--at-rfc3339", "TIME").integer(),
            // A wide integer is written as a string, which no duration is.
            ArgSpec::option("--wait-ms", "MS").integer_in(0..=i64::MAX),
        ] {
            let name = argument.argument_id.clone();
            let error = build_afdata_cli(spec_with(argument)).expect_err(&name);
            assert_eq!(error.rule, "value_type_contradicts_name", "{name}");
            assert!(error.message.contains(&name), "{}", error.message);
        }
        for argument in [
            ArgSpec::option("--timeout-ms", "MS")
                .integer()
                .default_integer(5),
            ArgSpec::option("--since-epoch-ns", "NS")
                .integer_in(0..=i64::MAX)
                .default_integer(0),
            // A size may be written as the decimal text of an integer.
            ArgSpec::option("--size-bytes", "BYTES").default("5"),
            ArgSpec::option("--release-slug", "SLUG").default("spring"),
            // Neither a bare word nor a plural is a suffix.
            ArgSpec::option("--url", "URL").default("not a url"),
            ArgSpec::option("--urls", "URLS").default("not a url"),
        ] {
            let name = argument.argument_id.clone();
            build_afdata_cli(optional_spec_with(argument)).expect(&name);
        }
    }

    #[test]
    fn a_declared_value_that_contradicts_the_name_fails_the_build() {
        for argument in [
            ArgSpec::option("--release-slug", "SLUG").default("a/b"),
            ArgSpec::option("--day-rfc3339-date", "DAY").default("tomorrow"),
            ArgSpec::option("--size-bytes", "BYTES")
                .integer()
                .default_integer(-1),
            ArgSpec::option("--mode-slug", "SLUG").one_of(["ok", "a/b"]),
        ] {
            let name = argument.argument_id.clone();
            let error = build_afdata_cli(optional_spec_with(argument)).expect_err(&name);
            assert_eq!(error.rule, "value_contradicts_name", "{name}");
        }
    }

    #[test]
    fn a_passed_value_that_contradicts_the_name_is_a_usage_error() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--release-slug", "SLUG"))).unwrap();
        assert!(
            built
                .resolve_from(["demo", "--release-slug", "spring"])
                .is_ok()
        );
        let error = built
            .resolve_from(["demo", "--release-slug", "a/b"])
            .unwrap_err();
        assert_eq!(
            cli_error_event(&error).as_value()["error"]["code"],
            "cli_invalid_argument_value"
        );
    }

    /// Past 2^53 a JSON reader that keeps numbers as doubles gets another one.
    #[test]
    fn an_integer_is_one_every_json_reader_keeps() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--count", "N").integer())).unwrap();
        for (text, accepted) in [
            ("9007199254740991", true),
            ("-9007199254740991", true),
            ("9007199254740992", false),
            ("-9007199254740992", false),
        ] {
            let outcome = built.resolve_from(["demo", &format!("--count={text}")]);
            assert_eq!(outcome.is_ok(), accepted, "{text}");
        }
    }

    #[test]
    fn secret_suffix_drives_the_sensitive_bit() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--dsn-secret", "DSN"))).unwrap();
        let argument = &built.spec().commands[0].arguments[0];
        assert!(argument.sensitive);
    }

    /// `redact_argv` sees only the spelling, so a secret id behind another long
    /// name would reach a log in the clear.
    #[test]
    fn a_secret_argument_is_spelled_as_its_id_too() {
        let argument = ArgSpec {
            argument_id: "token_secret".to_owned(),
            ..ArgSpec::option("--token", "TOKEN")
        };
        let error = build_afdata_cli(spec_with(argument)).unwrap_err();
        assert_eq!(error.rule, "invalid_long_argument");
    }

    #[test]
    fn a_plain_argument_stays_insensitive() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--host", "HOST"))).unwrap();
        assert!(!built.spec().commands[0].arguments[0].sensitive);
    }

    // Locks the version payload shape. `--version` is a discovery entry point
    // agents parse, and it lost `display_name`/`build` once before by going
    // through a second, hand-rolled payload instead of `build_cli_version`.
    #[test]
    fn version_events_carry_the_full_documented_payload() {
        let built = CliSpec::new("demo", "1.2.3")
            .display_name("Demo Tool")
            .build_id("abc1234")
            .command(CommandSpec::root())
            .build()
            .unwrap();
        let CliOutcome::Version(version) = built.resolve_from(["demo", "--version"]).unwrap()
        else {
            panic!("expected a version outcome");
        };
        assert_eq!(
            cli_version_event(&version).as_value(),
            &serde_json::json!({
                "kind": "result",
                "result": {
                    "code": "version",
                    "name": "demo",
                    "display_name": "Demo Tool",
                    "version": "1.2.3",
                    "build": "abc1234",
                },
            })
        );
    }

    #[test]
    fn a_number_under_an_integer_suffix_stays_portable() {
        let built =
            build_afdata_cli(spec_with(ArgSpec::option("--size-bytes", "N").number())).unwrap();
        assert!(built.resolve_from(["demo", "--size-bytes", "3e3"]).is_ok());
        assert!(
            built
                .resolve_from(["demo", "--size-bytes", "1e16"])
                .is_err()
        );
    }

    #[test]
    fn version_events_omit_absent_metadata() {
        let built = CliSpec::new("demo", "1.2.3")
            .command(CommandSpec::root())
            .build()
            .unwrap();
        let CliOutcome::Version(version) = built.resolve_from(["demo", "--version"]).unwrap()
        else {
            panic!("expected a version outcome");
        };
        let payload = serde_json::to_string(cli_version_event(&version).as_value()).unwrap();
        assert!(!payload.contains("display_name"), "{payload}");
        assert!(!payload.contains("build"), "{payload}");
    }

    #[test]
    fn cli_error_events_never_carry_a_secret_value() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--dsn-secret", "DSN"))).unwrap();
        let error = built
            .resolve_from([
                "demo",
                "--dsn-secret",
                "postgres://user:password@example.test/db",
                "--unknown",
            ])
            .unwrap_err();
        let serialized = serde_json::to_string(cli_error_event(&error).as_value()).unwrap();
        assert!(!serialized.contains("password"));
        // The classification is the code, not a field beside it.
        assert!(serialized.contains("\"code\":\"cli_unknown_argument\""));
        // The command to run next reaches the caller through `hint`, which is
        // the channel every error event already has.
        assert!(serialized.contains("run `demo --help`"));
    }

    /// The point of shipping this helper is that every consumer reports the
    /// same thing. Pin the code, so a consumer branching on it keeps working,
    /// and pin that it is not a `cli_*` usage code — a caller must not be told
    /// to fix their command line for a defect in the program.
    #[test]
    fn invocation_invalid_event_is_a_program_defect_not_a_usage_error() {
        let event = cli_invocation_invalid_event("no handler for this registry's invocation");
        let serialized = serde_json::to_string(event.as_value()).unwrap();

        assert!(serialized.contains("\"code\":\"cli_invocation_invalid\""));
        assert!(serialized.contains("no handler for this registry's invocation"));
        // The hint has to say who should act. A usage hint here would send the
        // caller to debug their own arguments for a dispatch-table bug.
        assert!(serialized.contains("defect in the program"));
        assert!(
            crate::validate_protocol_event(event.as_value()).is_ok(),
            "the helper must emit a valid event: {serialized}"
        );
    }

    #[test]
    fn a_secret_named_flag_is_not_marked_sensitive() {
        // `--reveal-secret` asks to reveal a secret; it does not carry one, and
        // a flag has no value that could leak. The suffix must not put the
        // sensitive bit on it.
        let built = build_afdata_cli(spec_with(ArgSpec::flag("--reveal-secret"))).unwrap();
        let argument = built
            .spec()
            .commands
            .iter()
            .flat_map(|command| &command.arguments)
            .find(|argument| argument.argument_id == "reveal_secret")
            .expect("the flag is registered");
        assert!(!argument.sensitive, "a flag has no value to redact");
    }

    #[test]
    fn a_value_carrying_secret_argument_is_still_marked() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--dsn-secret", "DSN"))).unwrap();
        let argument = built
            .spec()
            .commands
            .iter()
            .flat_map(|command| &command.arguments)
            .find(|argument| argument.argument_id == "dsn_secret")
            .expect("the option is registered");
        assert!(argument.sensitive, "an option with a value still counts");
    }

    #[test]
    fn an_invalid_argument_stop_is_a_usage_error() {
        let stop = CliStop::invalid_argument("expected one character", "pass a single character");
        assert_eq!(stop.exit_code(), 2);
        let value = stop.event().as_value();
        assert_eq!(value["kind"], "error");
        assert_eq!(value["error"]["code"], "cli_invalid_argument_value");
        assert_eq!(value["error"]["hint"], "pass a single character");
        let (event, code) = stop.into_parts();
        assert_eq!(code, 2);
        assert_eq!(
            event.as_value()["error"]["message"],
            "expected one character"
        );
    }

    #[test]
    fn a_failed_read_stops_as_a_program_defect() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--label", "LABEL"))).unwrap();
        let CliOutcome::Run(invocation) = built
            .resolve_from(["demo", "--label", "a"])
            .expect("resolves")
        else {
            panic!("must resolve to a run");
        };
        let error = invocation.text("lable").unwrap_err();
        let stop = CliStop::from(error);
        assert_eq!(stop.exit_code(), 1);
        assert_eq!(
            stop.event().as_value()["error"]["code"],
            "cli_invocation_invalid"
        );
        assert!(
            stop.event().as_value()["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("lable") && message.contains("only")),
            "{:?}",
            stop.event()
        );
    }

    #[test]
    fn an_argv_rejection_stops_with_its_rule_code_and_exit_two() {
        let built = build_afdata_cli(spec_with(ArgSpec::option("--label", "LABEL"))).unwrap();
        let error = built
            .resolve_from(["demo", "--nope"])
            .expect_err("unknown argument");
        let stop = CliStop::from(error);
        assert_eq!(stop.exit_code(), 2);
        assert_eq!(
            stop.event().as_value()["error"]["code"],
            "cli_unknown_argument"
        );
    }
}
