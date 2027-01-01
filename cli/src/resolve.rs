//! `cli resolve`: universal argv resolution for scripts and programs outside
//! Rust. It judges argv against a JSON, YAML, or TOML spec — either a full
//! `cli-spec-v3` registry or a compact single-command script spec — and emits a
//! standard AFDATA protocol `result` event that downstream commands (`set`,
//! `edit`, `query`, `read`) and shell helpers can consume directly.

use crate::arguments::optional_string;
use crate::command::Command;
use crate::output::{about, build_error_event, write_raw};
use crate::validate::{build_registry, read_registry, registry_schema};
use agent_first_data::cli::{
    ArgSpec, ArgSyntax, ArgValueType, BuiltCliSpec, CliOutcome, CliSpec, CliStop, CliValue,
    Combination, CommandSpec, OutputPlan, OutputSpec, OutputTo, ProcessEmitter, ResolvedInvocation,
    SourceChannel, SourceError, SourcedArg, ValueSource, cli_help_event, cli_version_event,
    render_cli_reference,
};
use agent_first_data::document::{
    DEFAULT_MAX_BYTES, Document, DocumentError, Format as DocumentFormat,
};
use agent_first_data::{ErrorBuilder, OutputFormat, Redactor, Violation, json_error, render};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct Resolve {
    spec: ValueSource,
    spec_format: Option<DocumentFormat>,
    argv: Vec<String>,
    read_sources: bool,
    default_output: Option<String>,
    default_output_to: Option<String>,
}

/// Formats `cli resolve` accepts for `--spec` / `--spec-file`.
pub(crate) fn is_spec_format(format: DocumentFormat) -> bool {
    match format {
        DocumentFormat::Json => true,
        #[cfg(feature = "yaml")]
        DocumentFormat::Yaml => true,
        #[cfg(feature = "toml")]
        DocumentFormat::Toml => true,
        _ => false,
    }
}

pub(super) fn bind(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let spec_format = match invocation.optional_text("spec_format")? {
        None => None,
        Some(name) => match DocumentFormat::from_cli_name(name) {
            Some(format) if is_spec_format(format) => Some(format),
            _ => {
                return Err(CliStop::invalid_argument(
                    &format!("unsupported --spec-format `{name}`"),
                    "run `afdata cli resolve --help`",
                ));
            }
        },
    };
    Ok(Command::Resolve(Resolve {
        spec: invocation.source("spec")?,
        spec_format,
        argv: crate::arguments::repeated_strings(invocation, "arg")?,
        read_sources: invocation.flag("read_sources")?,
        default_output: optional_string(invocation, "default_output")?,
        default_output_to: optional_string(invocation, "default_output_to")?,
    }))
}

impl Resolve {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
        let record = self.read_spec()?;
        let mut spec = parse_spec(&record).map_err(|violations| invalid_registry(&violations))?;
        self.prefer_output(&mut spec);
        let name = spec.name.clone();
        let cli = build_registry(spec).map_err(|violations| invalid_registry(&violations))?;
        // A refused command line is the described program's usage error: its
        // event, its hint, exit 1.
        let outcome = cli.resolve_from(std::iter::once(name).chain(self.argv))?;
        let event = match &outcome {
            CliOutcome::Run(invocation) => {
                let arguments = if self.read_sources {
                    Arguments::read(&cli, invocation, &self.spec)?
                } else {
                    Arguments::as_typed(invocation)
                };
                run_event(invocation, &arguments)
            }
            CliOutcome::Help(help) => {
                let format = text_format(help.output_plan());
                let text = match format {
                    OutputFormat::Plain => help.plain(),
                    _ => event_text(cli_help_event(help).as_value(), format),
                };
                text_event(help.output_plan(), text)
            }
            CliOutcome::Version(version) => {
                let format = text_format(version.output_plan());
                let text = event_text(cli_version_event(version).as_value(), format);
                text_event(version.output_plan(), text)
            }
            CliOutcome::Docs(docs) => {
                text_event(docs.output_plan(), render_cli_reference(docs.registry()))
            }
        };
        // Written raw so caller-owned secrets (e.g. from `--read-sources`)
        // reach the caller verbatim while keeping the standard protocol-v1
        // `result` event envelope for downstream `--from -` piping.
        Ok(write_raw(emitter, &json_line(&event)))
    }

    /// The spec document as JSON. What is wrong with it as a spec comes after.
    fn read_spec(&self) -> Result<Value, CliStop> {
        let stop = |builder| CliStop::new(build_error_event(builder), 1);
        let bytes = self
            .spec
            .read_bytes_capped(DEFAULT_MAX_BYTES)
            .map_err(|error| stop(ErrorBuilder::from(&error)))?;
        let format = match (self.spec_format, &self.spec) {
            (Some(format), _) => format,
            (None, ValueSource::File(path)) => match DocumentFormat::for_path(path) {
                Ok(format) if is_spec_format(format) => format,
                Ok(_) => {
                    return Err(stop(about(
                        ErrorBuilder::from(&DocumentError::FormatUnknown {
                            path: path.display().to_string(),
                        })
                        .hint("pass a JSON, YAML, or TOML spec, or --spec-format"),
                        Some(&self.spec),
                    )));
                }
                Err(DocumentError::FormatUnknown { .. }) => DocumentFormat::Json,
                Err(error) => {
                    return Err(stop(about(ErrorBuilder::from(&error), Some(&self.spec))));
                }
            },
            (None, _) => DocumentFormat::Json,
        };
        Document::from_bytes(bytes, format, &self.spec.describe())
            .and_then(|document| document.to_json())
            .map_err(|error| match self.spec {
                // The command line alone shows it.
                ValueSource::Literal(_) => CliStop::invalid_argument(
                    &format!("invalid value for `--spec`: {error}"),
                    "pass a valid JSON, YAML, or TOML spec (with --spec-format if not JSON), or \
                     use --spec-file",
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

/// Accept either a full `cli-spec-v3` registry (identified by `$schema` or
/// `commands`) or a compact single-command script spec.
fn parse_spec(record: &Value) -> Result<CliSpec, Vec<Violation>> {
    let is_compact = record.as_object().is_some_and(|map| {
        map.contains_key("name") && !map.contains_key("$schema") && !map.contains_key("commands")
    });
    if is_compact {
        compile_compact_spec(record)
    } else {
        let schema = registry_schema().map_err(|violation| vec![violation])?;
        read_registry(&schema, record)
    }
}

// ── Compact single-command script spec ───────────────────────────────────────

/// A strict local config format for single-command scripts, compiled straight
/// into a `CliSpec` so every rule of the closed-world CLI compiler applies.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactCliSpec {
    name: String,
    #[serde(default)]
    about: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    build: Option<String>,
    #[serde(default)]
    output: Option<CompactOutput>,
    #[serde(default)]
    args: Vec<CompactArg>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CompactOutput {
    Protocol,
    Raw,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactArg {
    id: String,
    #[serde(default)]
    option: Option<String>,
    #[serde(default)]
    positional: bool,
    #[serde(default, rename = "type")]
    value_type: Option<String>,
    #[serde(default)]
    value_name: Option<String>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    nonempty: bool,
    #[serde(default)]
    repeatable: bool,
    #[serde(default)]
    default: Option<Value>,
    #[serde(default)]
    range: Option<[Value; 2]>,
    #[serde(default)]
    values: Option<Vec<String>>,
    #[serde(default)]
    sources: Option<Vec<String>>,
    #[serde(default)]
    about: Option<String>,
}

fn compile_compact_spec(record: &Value) -> Result<CliSpec, Vec<Violation>> {
    let compact: CompactCliSpec = serde_json::from_value(record.clone()).map_err(|error| {
        vec![Violation::new(
            "compact_spec_invalid",
            "",
            error.to_string(),
        )]
    })?;

    let mut violations = Vec::new();
    if compact.name.trim().is_empty() {
        violations.push(Violation::new(
            "compact_spec_name_empty",
            "/name",
            "script spec `name` must be non-empty",
        ));
    }

    let mut spec = match compact.version {
        Some(version) => CliSpec::new(compact.name, version),
        None => CliSpec::unversioned(compact.name),
    };
    if let Some(about) = &compact.about {
        spec = spec.about(about.clone());
    }
    if let Some(display_name) = compact.display_name {
        spec = spec.display_name(display_name);
    }
    if let Some(build) = compact.build {
        spec = spec.build_id(build);
    }

    let mut command = CommandSpec::root();
    if let Some(about) = compact.about {
        command = command.about(about);
    }

    let output = match compact.output.unwrap_or(CompactOutput::Protocol) {
        CompactOutput::Protocol => OutputSpec::protocol(
            ["json", "yaml", "plain"],
            ["split", "stdout", "stderr"],
            "json",
            "split",
        ),
        CompactOutput::Raw => OutputSpec::raw(),
    };
    let mut combination = Combination::new("run").action("run").output(output);
    let mut next_positional = 0usize;

    for (index, arg) in compact.args.into_iter().enumerate() {
        let pointer = format!("/args/{index}");
        match (arg.option.as_ref(), arg.positional) {
            (Some(_), true) => {
                violations.push(Violation::new(
                    "compact_arg_syntax_conflict",
                    &pointer,
                    "specify either `option` or `positional: true`, not both",
                ));
                continue;
            }
            (None, false) => {
                violations.push(Violation::new(
                    "compact_arg_syntax_missing",
                    &pointer,
                    "each argument must specify `option` or `positional: true`",
                ));
                continue;
            }
            _ => {}
        }

        if let Some(channel_names) = arg.sources {
            compile_sourced_arg(
                &pointer,
                &arg.id,
                arg.option.as_deref(),
                &channel_names,
                arg.value_type.as_deref(),
                arg.value_name,
                arg.about,
                arg.required,
                arg.nonempty,
                arg.repeatable,
                arg.default.is_some(),
                arg.range.is_some(),
                arg.values.is_some(),
                &mut command,
                &mut combination,
                &mut violations,
            );
            continue;
        }

        let syntax = match arg.option {
            Some(name) => ArgSyntax::Long { name },
            None => {
                let pos = next_positional;
                next_positional += 1;
                ArgSyntax::Positional { index: pos }
            }
        };

        let type_name = match (arg.value_type.as_deref(), arg.values.is_some()) {
            (Some(name), _) => name,
            (None, true) => "enum",
            (None, false) => "string",
        };

        if arg.nonempty && type_name != "string" {
            violations.push(Violation::new(
                "compact_arg_nonempty_invalid",
                format!("{pointer}/nonempty"),
                "`nonempty` is only valid for `string` arguments",
            ));
            continue;
        }
        if arg.values.is_some() && type_name != "enum" {
            violations.push(Violation::new(
                "compact_arg_values_invalid",
                format!("{pointer}/values"),
                "`values` is only valid for `enum` arguments",
            ));
            continue;
        }
        if arg.range.is_some() && !matches!(type_name, "integer" | "number") {
            violations.push(Violation::new(
                "compact_arg_range_invalid",
                format!("{pointer}/range"),
                "`range` is only valid for `integer` or `number` arguments",
            ));
            continue;
        }

        let value_type = match type_name {
            "flag" => {
                if matches!(syntax, ArgSyntax::Positional { .. })
                    || arg.required
                    || arg.default.is_some()
                    || arg.value_name.is_some()
                {
                    violations.push(Violation::new(
                        "compact_arg_flag_invalid",
                        &pointer,
                        "`flag` arguments must be optional long options without `default` or \
                         `value_name`",
                    ));
                    continue;
                }
                ArgValueType::Flag
            }
            "string" => ArgValueType::String {
                nonempty: arg.nonempty,
            },
            "integer" => match parse_integer_range(arg.range, &pointer) {
                Ok(range) => ArgValueType::Integer { range },
                Err(violation) => {
                    violations.push(violation);
                    continue;
                }
            },
            "number" => match parse_number_range(arg.range, &pointer) {
                Ok(range) => ArgValueType::Number { range },
                Err(violation) => {
                    violations.push(violation);
                    continue;
                }
            },
            "enum" => match arg.values {
                Some(values) if !values.is_empty() => ArgValueType::Enum { values },
                _ => {
                    violations.push(Violation::new(
                        "compact_arg_enum_values_missing",
                        format!("{pointer}/values"),
                        "`enum` arguments require a non-empty `values` list",
                    ));
                    continue;
                }
            },
            "json" => ArgValueType::Json,
            other => {
                violations.push(Violation::new(
                    "compact_arg_type_invalid",
                    format!("{pointer}/type"),
                    format!(
                        "unknown argument type `{other}`; expected string, flag, integer, number, \
                         enum, or json"
                    ),
                ));
                continue;
            }
        };

        let default = match arg.default {
            None => None,
            Some(value) => match parse_default(&value_type, value, &pointer) {
                Ok(parsed) => Some(parsed),
                Err(violation) => {
                    violations.push(violation);
                    continue;
                }
            },
        };

        let value_name = if value_type == ArgValueType::Flag {
            None
        } else {
            Some(
                arg.value_name
                    .unwrap_or_else(|| arg.id.to_ascii_uppercase()),
            )
        };

        if arg.required {
            combination.required.push(arg.id.clone());
        } else {
            combination.optional.push(arg.id.clone());
        }

        let mut spec_arg = match syntax {
            ArgSyntax::Long { name } => {
                if value_type == ArgValueType::Flag {
                    ArgSpec::flag(name)
                } else {
                    ArgSpec::option(name, value_name.unwrap_or_default())
                }
            }
            ArgSyntax::Positional { index } => {
                ArgSpec::positional(arg.id.clone(), index, value_name.unwrap_or_default())
            }
        };
        spec_arg.argument_id = arg.id;
        spec_arg.value_type = value_type;
        spec_arg.default = default;
        spec_arg.repeatable = arg.repeatable;
        spec_arg.about = arg.about;
        command = command.arg(spec_arg);
    }

    if !violations.is_empty() {
        return Err(violations);
    }

    Ok(spec.command(command.combination(combination)))
}

#[allow(clippy::too_many_arguments)]
fn compile_sourced_arg(
    pointer: &str,
    id: &str,
    option: Option<&str>,
    channel_names: &[String],
    value_type: Option<&str>,
    value_name: Option<String>,
    about: Option<String>,
    required: bool,
    nonempty: bool,
    repeatable: bool,
    has_default: bool,
    has_range: bool,
    has_values: bool,
    command: &mut CommandSpec,
    combination: &mut Combination,
    violations: &mut Vec<Violation>,
) {
    let Some(flag) = option else {
        violations.push(Violation::new(
            "compact_arg_sources_positional",
            format!("{pointer}/sources"),
            "`sources` requires `option`, not `positional`",
        ));
        return;
    };
    if !matches!(value_type, None | Some("string"))
        || has_default
        || has_range
        || has_values
        || nonempty
    {
        violations.push(Violation::new(
            "compact_arg_sources_modifiers",
            pointer,
            "`sources` arguments do not accept `type` (other than `string`), `default`, `range`, \
             `values`, or `nonempty`",
        ));
        return;
    }
    if channel_names.is_empty() {
        violations.push(Violation::new(
            "compact_arg_sources_empty",
            format!("{pointer}/sources"),
            "`sources` must list at least one channel (argv, env, file, fd, prompt)",
        ));
        return;
    }
    let mut channels = Vec::with_capacity(channel_names.len());
    for (idx, name) in channel_names.iter().enumerate() {
        let channel = match name.as_str() {
            "argv" => SourceChannel::Argv,
            "env" => SourceChannel::Env,
            "file" => SourceChannel::File,
            "fd" => SourceChannel::Fd,
            "prompt" => SourceChannel::Prompt,
            other => {
                violations.push(Violation::new(
                    "compact_arg_source_channel_invalid",
                    format!("{pointer}/sources/{idx}"),
                    format!(
                        "unknown source channel `{other}`; expected argv, env, file, fd, or prompt"
                    ),
                ));
                return;
            }
        };
        channels.push(channel);
    }
    let mut sourced = SourcedArg::new(flag, channels);
    if sourced.operand() != id {
        violations.push(Violation::new(
            "compact_arg_sources_id_mismatch",
            format!("{pointer}/id"),
            format!(
                "`id` must match `{}` derived from `{flag}`",
                sourced.operand()
            ),
        ));
        return;
    }
    if let Some(value_name) = value_name {
        sourced = sourced.value_name(value_name);
    }
    if let Some(about) = about {
        sourced = sourced.about(about);
    }
    if repeatable {
        sourced = sourced.repeatable();
    }
    let mut group = sourced.group();
    if required {
        group = group.required();
    }
    command.arguments.extend(sourced.args());
    *combination = std::mem::replace(combination, Combination::new("run")).group(group);
}

fn parse_i64_value(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    let text = value.as_str()?;
    let n: i64 = text.parse().ok()?;
    (n.to_string() == text).then_some(n)
}

fn parse_integer_range(
    range: Option<[Value; 2]>,
    pointer: &str,
) -> Result<Option<[i64; 2]>, Violation> {
    let Some([lo, hi]) = range else {
        return Ok(None);
    };
    let (Some(lo), Some(hi)) = (parse_i64_value(&lo), parse_i64_value(&hi)) else {
        return Err(Violation::new(
            "compact_arg_range_invalid",
            format!("{pointer}/range"),
            "integer `range` bounds must be decimal integers",
        ));
    };
    Ok(Some([lo, hi]))
}

fn parse_number_range(
    range: Option<[Value; 2]>,
    pointer: &str,
) -> Result<Option<[f64; 2]>, Violation> {
    let Some([lo, hi]) = range else {
        return Ok(None);
    };
    let (Some(lo), Some(hi)) = (lo.as_f64(), hi.as_f64()) else {
        return Err(Violation::new(
            "compact_arg_range_invalid",
            format!("{pointer}/range"),
            "number `range` bounds must be finite numbers",
        ));
    };
    Ok(Some([lo, hi]))
}

fn parse_default(
    value_type: &ArgValueType,
    value: Value,
    pointer: &str,
) -> Result<CliValue, Violation> {
    let invalid = |expected: &str| {
        Violation::new(
            "compact_arg_default_invalid",
            format!("{pointer}/default"),
            format!("default value must be {expected}"),
        )
    };
    match value_type {
        ArgValueType::String { .. } | ArgValueType::Enum { .. } => value
            .as_str()
            .map(|text| CliValue::String(text.to_owned()))
            .ok_or_else(|| invalid("a string")),
        ArgValueType::Integer { .. } => parse_i64_value(&value)
            .map(CliValue::Integer)
            .ok_or_else(|| invalid("an integer")),
        ArgValueType::Number { .. } => value
            .as_f64()
            .map(CliValue::Number)
            .ok_or_else(|| invalid("a number")),
        ArgValueType::Json => Ok(CliValue::Json(value.to_string())),
        ArgValueType::Flag => Err(invalid("omitted for a flag")),
    }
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
            let source = ValueSource::from_channel(binding.channel, Some(&value_text(value)))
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
                let hint = match error {
                    SourceError::Unfit { .. } => "correct the value there",
                    _ => SOURCE_HINT,
                };
                let builder = ErrorBuilder::from(&error)
                    .field("argument_id", id.as_str().into())
                    .hint(hint);
                CliStop::new(build_error_event(builder), 1)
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

/// The first violation is the message; `violations` holds them all, as
/// `validate` reports them.
fn invalid_registry(violations: &[Violation]) -> CliStop {
    let message = violations.first().map_or_else(
        || "the CLI spec is invalid".to_owned(),
        |first| match first.pointer.as_str() {
            "" => format!("{}: {}", first.rule_id, first.message),
            pointer => format!("{}: {} at {pointer}", first.rule_id, first.message),
        },
    );
    let error = json_error("cli_spec_invalid", &message)
        .hint("check a full registry with `afdata validate FILE --contract cli-spec`, or fix the compact script spec")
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

fn run_event(invocation: &ResolvedInvocation, arguments: &Arguments) -> Value {
    json!({
        "kind": "result",
        "result": {
            "code": "cli_resolved",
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
        }
    })
}

fn text_event(plan: &OutputPlan, text: String) -> Value {
    json!({
        "kind": "result",
        "result": {
            "code": "cli_text",
            "outcome": "text",
            "text": text,
            "output": plan_value(plan),
        }
    })
}

fn json_line(value: &Value) -> Vec<u8> {
    let mut bytes = value.to_string().into_bytes();
    bytes.push(b'\n');
    bytes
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

fn value_text(value: &CliValue) -> String {
    match value {
        CliValue::String(text) | CliValue::Json(text) => text.clone(),
        CliValue::Bool(value) => value.to_string(),
        CliValue::Integer(value) => value.to_string(),
        CliValue::Number(value) => value.to_string(),
        CliValue::List(values) => values.iter().map(value_text).collect(),
    }
}
