//! `cli resolve`: the registry compiler for a program that is not written in
//! Rust. It judges argv against a serialized `cli-spec-v2` registry and hands
//! back what the program needs to act, so no other language has to parse, match
//! or explain a command line by rules of its own. With `--read-sources` it also
//! reads the operands the registry declares channels for, for the same reason.

use crate::arguments::optional_string;
use crate::command::Command;
use crate::output::{about, build_error_event, write_raw};
use crate::validate::{build_registry, read_registry, registry_schema};
use agent_first_data::cli::{
    ArgSpec, ArgValueType, BuiltCliSpec, CliOutcome, CliSpec, CliStop, CliValue, OutputPlan,
    OutputSpec, OutputTo, ProcessEmitter, ResolvedInvocation, SourceError, ValueSource,
    cli_help_event, cli_version_event, render_cli_reference,
};
use agent_first_data::document::DEFAULT_MAX_BYTES;
use agent_first_data::document::{Document, Format as DocumentFormat};
use agent_first_data::{ErrorBuilder, OutputFormat, Redactor, Violation, json_error, render};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct Resolve {
    spec: ValueSource,
    argv: Vec<String>,
    nul: bool,
    read_sources: bool,
    default_output: Option<String>,
    default_output_to: Option<String>,
}

pub(super) fn bind(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Resolve(Resolve {
        spec: invocation.source("spec")?,
        argv: crate::arguments::repeated_strings(invocation, "arg")?,
        nul: invocation.flag("nul")?,
        read_sources: invocation.flag("read_sources")?,
        default_output: optional_string(invocation, "default_output")?,
        default_output_to: optional_string(invocation, "default_output_to")?,
    }))
}

impl Resolve {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
        let record = self.read_spec()?;
        let mut spec = registry_schema()
            .map_err(|violation| vec![violation])
            .and_then(|schema| read_registry(&schema, &record))
            .map_err(|violations| invalid_registry(&violations))?;
        self.prefer_output(&mut spec);
        let framing = if self.nul {
            if declares_file_sink(&spec) {
                return Err(unframeable("the registry declares a file sink"));
            }
            Framing::Nul
        } else {
            Framing::Json
        };
        let name = spec.name.clone();
        let cli = build_registry(spec).map_err(|violations| invalid_registry(&violations))?;
        // A refused command line is the described program's usage error: its
        // event, its hint, exit 2.
        let outcome = cli.resolve_from(std::iter::once(name).chain(self.argv))?;
        let bytes = match &outcome {
            CliOutcome::Run(invocation) => {
                let arguments = if self.read_sources {
                    Arguments::read(&cli, invocation, &self.spec)?
                } else {
                    Arguments::as_typed(invocation)
                };
                match framing {
                    Framing::Json => json_run(invocation, &arguments),
                    Framing::Nul => {
                        let declared = declared(&cli, invocation);
                        let fields = shell_run(invocation, &arguments, declared, self.read_sources);
                        if fields.iter().any(|field| field.contains('\0')) {
                            return Err(unframeable("a value holds a NUL byte"));
                        }
                        null_fields(&fields)
                    }
                }
            }
            CliOutcome::Help(help) => {
                let format = text_format(help.output_plan());
                let text = match format {
                    OutputFormat::Plain => help.plain(),
                    _ => event_text(cli_help_event(help).as_value(), format),
                };
                framing.text(help.output_plan(), text)
            }
            CliOutcome::Version(version) => {
                let format = text_format(version.output_plan());
                let text = event_text(cli_version_event(version).as_value(), format);
                framing.text(version.output_plan(), text)
            }
            CliOutcome::Docs(docs) => {
                framing.text(docs.output_plan(), render_cli_reference(docs.registry()))
            }
        };
        Ok(write_raw(emitter, &bytes))
    }

    /// The registry as JSON. What is wrong with it as a registry comes after.
    fn read_spec(&self) -> Result<Value, CliStop> {
        let stop = |builder| CliStop::new(build_error_event(builder), 1);
        let bytes = self
            .spec
            .read_bytes_capped(DEFAULT_MAX_BYTES)
            .map_err(|error| stop(ErrorBuilder::from(&error)))?;
        Document::from_bytes(bytes, DocumentFormat::Json, &self.spec.describe())
            .and_then(|document| document.to_json())
            .map_err(|error| match self.spec {
                // The command line alone shows it.
                ValueSource::Literal(_) => CliStop::invalid_argument(
                    &format!("invalid value for `--spec`: {error}"),
                    "pass the registry as one JSON object, or its file with --spec-file",
                ),
                _ => stop(about(ErrorBuilder::from(&error), Some(&self.spec))),
            })
    }

    /// Make the caller's own output choice the default of every shape that
    /// offers it. A shape that does not keeps the registry's.
    fn prefer_output(&self, spec: &mut CliSpec) {
        let shapes = spec
            .commands
            .iter_mut()
            .flat_map(|command| &mut command.combinations);
        for shape in shapes {
            let OutputSpec::Protocol {
                formats,
                destinations,
                default_format,
                default_destination,
                ..
            } = &mut shape.output
            else {
                continue;
            };
            for (preferred, offered, default) in [
                (&self.default_output, formats, default_format),
                (&self.default_output_to, destinations, default_destination),
            ] {
                if let Some(preferred) = preferred
                    && offered.contains(preferred)
                {
                    default.clone_from(preferred);
                }
            }
        }
    }
}

fn declares_file_sink(spec: &CliSpec) -> bool {
    let shapes = spec
        .commands
        .iter()
        .flat_map(|command| &command.combinations);
    shapes
        .map(|shape| &shape.output)
        .chain([&spec.lifecycle_output])
        .any(|output| match output {
            OutputSpec::Raw { file_sinks } | OutputSpec::Protocol { file_sinks, .. } => {
                !file_sinks.is_empty()
            }
        })
}

/// Every argument of the command an invocation matched, in registry order.
fn declared<'a>(
    cli: &'a BuiltCliSpec,
    invocation: &ResolvedInvocation,
) -> impl Iterator<Item = &'a ArgSpec> + use<'a> {
    let path = invocation.command_path().to_vec();
    cli.spec()
        .commands
        .iter()
        .filter(move |command| command.command_path == path)
        .flat_map(|command| &command.arguments)
}

/// The arguments of one accepted command line.
struct Arguments {
    /// Defaults included, one entry per argument.
    values: BTreeMap<String, CliValue>,
    /// What was typed, one entry per occurrence in command-line order.
    given: Vec<(String, CliValue)>,
}

impl Arguments {
    fn as_typed(invocation: &ResolvedInvocation) -> Self {
        Self {
            values: invocation.values(),
            given: invocation
                .given()
                .into_iter()
                .map(|(id, value)| (id.to_string(), value))
                .collect(),
        }
    }

    /// Every channel option replaced by the operand it feeds and the value it
    /// leads to.
    fn read(
        cli: &BuiltCliSpec,
        invocation: &ResolvedInvocation,
        spec: &ValueSource,
    ) -> Result<Self, CliStop> {
        let mut arguments = Self::as_typed(invocation);
        let mut bindings = BTreeMap::new();
        for argument in declared(cli, invocation) {
            if let Some(binding) = &argument.source {
                bindings.insert(
                    argument.argument_id.as_str(),
                    (binding, argument.repeatable),
                );
            }
        }
        // As `ResolvedInvocation::source` has it, only a typed channel is one.
        for id in bindings.keys() {
            arguments.values.remove(*id);
        }
        for (id, value) in &mut arguments.given {
            let Some((binding, repeatable)) = bindings.get(id.as_str()) else {
                continue;
            };
            let source = ValueSource::from_channel(binding.channel, Some(&shell_text(value)))
                .map_err(|requirement| {
                    CliStop::invalid_argument(
                        &format!("argument `{id}` {requirement}"),
                        SOURCE_HINT,
                    )
                })?;
            // The registry has made sure that no two operands share a stream.
            if source == ValueSource::Stdin && *spec == source {
                return Err(CliStop::invalid_argument(
                    "stdin may only be named once, and the registry was read from it",
                    "pass this value or the registry another way",
                ));
            }
            // Read as the operand's own program would: a value its name rules
            // out is the usage error it is on argv.
            let text = source.read(&binding.operand).map_err(|error| {
                let (hint, exit_code) = match error {
                    SourceError::Unfit { .. } => ("correct the value there", 2),
                    _ => (SOURCE_HINT, 1),
                };
                let builder = ErrorBuilder::from(&error)
                    .field("argument_id", id.as_str().into())
                    .hint(hint);
                CliStop::new(build_error_event(builder), exit_code)
            })?;
            id.clone_from(&binding.operand);
            *value = CliValue::String(text);
            if *repeatable {
                let items = arguments
                    .values
                    .entry(id.clone())
                    .or_insert_with(|| CliValue::List(Vec::new()));
                if let CliValue::List(items) = items {
                    items.push(value.clone());
                }
            } else {
                arguments.values.insert(id.clone(), value.clone());
            }
        }
        Ok(arguments)
    }
}

const SOURCE_HINT: &str = "name a source that exists and holds the value";

/// What `--nul` has no place for, though the registry and the call are sound.
fn unframeable(what: &str) -> CliStop {
    CliStop::new(
        build_error_event(
            json_error(
                "cli_unframeable",
                &format!("{what}, which --nul cannot frame"),
            )
            .hint("read it as JSON, without --nul")
            .retryable(false),
        ),
        1,
    )
}

/// The first violation is the message; `violations` holds them all, as
/// `validate` reports them.
fn invalid_registry(violations: &[Violation]) -> CliStop {
    let message = violations.first().map_or_else(
        || "the registry does not match its schema".to_owned(),
        |first| match first.pointer.as_str() {
            "" => format!("{}: {}", first.rule_id, first.message),
            pointer => format!("{}: {} at {pointer}", first.rule_id, first.message),
        },
    );
    let error = json_error("cli_spec_invalid", &message)
        .hint("check the registry with `afdata validate FILE --contract cli-spec`")
        .retryable(false)
        .field("violations", json!(violations));
    CliStop::new(build_error_event(error), 1)
}

/// Help and version always carry a format; JSON is the contract's own default.
fn text_format(plan: &OutputPlan) -> OutputFormat {
    plan.output_format().unwrap_or(OutputFormat::Json)
}

fn event_text(event: &Value, format: OutputFormat) -> String {
    let mut text = render(event, format, &Redactor::new());
    text.push('\n');
    text
}

fn json_run(invocation: &ResolvedInvocation, arguments: &Arguments) -> Vec<u8> {
    json_line(&json!({
        "outcome": "run",
        "command_path": invocation.command_path(),
        "action_id": invocation.action_id(),
        "combination_id": invocation.combination_id(),
        "values": arguments.values,
        "argument_order": arguments
            .given
            .iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        "output": plan_value(invocation.output_plan()),
    }))
}

/// `run`, FORMAT, DESTINATION, ACTION; the number of occurrences typed and the
/// id of each; then, for every argument the command declares, its id, `one` or
/// `many`, how many values it has, and the values.
///
/// A shell cannot ask whether a name is missing from a map, so an argument that
/// was not given is there too: a flag as `false`, any other with no value.
fn shell_run<'a>(
    invocation: &ResolvedInvocation,
    arguments: &Arguments,
    declared: impl Iterator<Item = &'a ArgSpec>,
    read_sources: bool,
) -> Vec<String> {
    let mut fields = vec!["run".to_string()];
    fields.extend(plan_fields(invocation.output_plan()));
    fields.push(invocation.action_id().to_string());
    fields.push(arguments.given.len().to_string());
    fields.extend(arguments.given.iter().map(|(id, _)| id.clone()));
    // The channels of one operand are one argument once they are read.
    let mut slots: Vec<(&str, bool, bool)> = Vec::new();
    for argument in declared {
        let binding = argument.source.as_ref().filter(|_| read_sources);
        let id = binding.map_or(argument.argument_id.as_str(), |binding| {
            binding.operand.as_str()
        });
        let flag = binding.is_none() && argument.value_type == ArgValueType::Flag;
        match slots.iter_mut().find(|slot| slot.0 == id) {
            Some(slot) => slot.1 |= argument.repeatable,
            None => slots.push((id, argument.repeatable, flag)),
        }
    }
    for (id, repeatable, flag) in slots {
        let values = match arguments.values.get(id) {
            Some(CliValue::List(values)) => values.iter().map(shell_text).collect(),
            Some(value) => vec![shell_text(value)],
            None if flag && !repeatable => vec!["false".to_string()],
            None => Vec::new(),
        };
        fields.push(id.to_string());
        fields.push(if repeatable { "many" } else { "one" }.to_string());
        fields.push(values.len().to_string());
        fields.extend(values);
    }
    fields
}

/// How the outcome is written: one JSON object, or NUL-terminated fields for a
/// shell, which can hold neither JSON nor a NUL.
enum Framing {
    Json,
    Nul,
}

impl Framing {
    /// `text`, FORMAT, DESTINATION, TEXT: what the program should print before
    /// it exits 0 without doing anything else.
    fn text(&self, plan: &OutputPlan, text: String) -> Vec<u8> {
        match self {
            Self::Json => json_line(&json!({
                "outcome": "text",
                "text": text,
                "output": plan_value(plan),
            })),
            Self::Nul => {
                let mut fields = vec!["text".to_string()];
                fields.extend(plan_fields(plan));
                fields.push(text);
                null_fields(&fields)
            }
        }
    }
}

fn json_line(value: &Value) -> Vec<u8> {
    let mut bytes = value.to_string().into_bytes();
    bytes.push(b'\n');
    bytes
}

fn null_fields(fields: &[String]) -> Vec<u8> {
    fields
        .iter()
        .flat_map(|field| field.bytes().chain(std::iter::once(0)))
        .collect()
}

const fn destination_name(destination: OutputTo) -> &'static str {
    match destination {
        OutputTo::Split => "split",
        OutputTo::Stdout => "stdout",
        OutputTo::Stderr => "stderr",
    }
}

const fn format_name(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Json => "json",
        OutputFormat::Yaml => "yaml",
        OutputFormat::Plain => "plain",
    }
}

fn plan_value(plan: &OutputPlan) -> Value {
    json!({
        "format": plan.output_format().map(format_name),
        "destination": plan.output_to().map(destination_name),
        "stdout_file": plan.stdout_file(),
        "stderr_file": plan.stderr_file(),
    })
}

/// Empty for raw output, which has neither.
fn plan_fields(plan: &OutputPlan) -> [String; 2] {
    [
        plan.output_format().map_or("", format_name).to_string(),
        plan.output_to().map_or("", destination_name).to_string(),
    ]
}

fn shell_text(value: &CliValue) -> String {
    match value {
        CliValue::String(text) | CliValue::Json(text) => text.clone(),
        CliValue::Bool(value) => value.to_string(),
        CliValue::Integer(value) => value.to_string(),
        CliValue::Number(value) => value.to_string(),
        CliValue::List(values) => values.iter().map(shell_text).collect(),
    }
}
