use super::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// The contract a help payload names in `$schema`: the definition of the
/// payload within the schema of the whole help event.
pub const CLI_HELP_SCHEMA: &str =
    "https://agentfirstkit.com/spec/agent-first-data/cli-help-v4.schema.json#/$defs/help";

/// Agent-first help-v4 payload.
///
/// `defaults` carries [`CliValue`], which admits finite `f64`, so this model is
/// `PartialEq` but not `Eq`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CliHelp {
    /// Always [`CLI_HELP_SCHEMA`].
    #[serde(rename = "$schema")]
    pub schema: String,
    pub command_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// One usage per legal shape. Combine one with `options` and `defaults`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shapes: Vec<CliShape>,
    /// Optional switches and whole optional groups shared by every shape.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subcommands: Vec<String>,
    /// Argument meanings. Arguments belong to the command, not to one shape,
    /// so these are stated once rather than per shape.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notes: BTreeMap<String, String>,
    /// What an omitted argument is, where that holds in every shape.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, CliValue>,
}

/// One legal shape of a call.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CliShape {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    pub usage: String,
    /// What an omitted argument is in this shape, where another shape does not
    /// say the same.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, CliValue>,
}

/// Resolved help response plus its lifecycle output plan.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedHelp {
    pub(super) model: CliHelp,
    pub(super) output: OutputPlan,
}

impl ResolvedHelp {
    pub fn model(&self) -> &CliHelp {
        &self.model
    }

    pub fn output_plan(&self) -> &OutputPlan {
        &self.output
    }

    pub fn plain(&self) -> String {
        let mut output = String::new();
        if let Some(about) = &self.model.about {
            output.push_str(about);
            output.push_str("\n\n");
        }
        // An argument has one numeric default in the registry. The shapes
        // determine where it applies. Name that scope once alongside its note.
        let mut scoped = BTreeMap::<&str, (&CliValue, Vec<&str>)>::new();
        for shape in &self.model.shapes {
            if self.model.shapes.len() > 1 {
                let about = shape.about.as_deref().unwrap_or_default();
                output.push_str(&format!("{}  {about}\n", shape.id));
            }
            output.push_str(&shape.usage);
            output.push('\n');
            let mut local = BTreeMap::new();
            for (name, value) in &shape.defaults {
                if name.starts_with("--")
                    && matches!(value, CliValue::Integer(_) | CliValue::Number(_))
                {
                    let (_, shapes) = scoped.entry(name).or_insert_with(|| (value, Vec::new()));
                    shapes.push(&shape.id);
                } else {
                    local.insert(name.clone(), value.clone());
                }
            }
            if !local.is_empty() {
                output.push_str(&format!("  defaults: {}\n", describe_defaults(&local)));
            }
        }
        if !self.model.options.is_empty() {
            output.push_str("\nOptions for every usage:\n");
            output.push_str(&self.model.options.join(" "));
            output.push('\n');
        }
        let mut defaults = self.model.defaults.clone();
        let mut notes = self.model.notes.clone();
        for (name, (value, shapes)) in scoped {
            defaults.insert(name.to_owned(), value.clone());
            let note = notes.entry(name.to_owned()).or_default();
            if !note.is_empty() {
                note.push(' ');
            }
            note.push_str(&format!("(default in {})", shapes.join(", ")));
        }
        if !notes.is_empty() {
            output.push('\n');
            for (name, note) in &notes {
                if let Some(value) = defaults.remove(name) {
                    output.push_str(&format!("[{name}={}]", display_help_default(&value)));
                } else {
                    output.push_str(name);
                }
                output.push_str("  ");
                output.push_str(note);
                output.push('\n');
            }
        }
        if !defaults.is_empty() {
            output.push_str(&format!("\ndefaults: {}\n", describe_defaults(&defaults)));
        }
        for (index, subcommand) in self.model.subcommands.iter().enumerate() {
            output.push_str(if index == 0 {
                "\nmore:    "
            } else {
                "         "
            });
            output.push_str(subcommand);
            output.push('\n');
        }
        output
    }
}

/// Resolved version response plus its lifecycle output plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedVersion {
    pub(super) name: String,
    pub(super) version: String,
    pub(super) display_name: Option<String>,
    pub(super) build: Option<String>,
    pub(super) output: OutputPlan,
}

impl ResolvedVersion {
    pub fn output_plan(&self) -> &OutputPlan {
        &self.output
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }

    pub fn build(&self) -> Option<&str> {
        self.build.as_deref()
    }
}

/// The registry asked to describe itself in full.
///
/// Rendering is not the core's business — it carries no Markdown — so this only
/// carries the legal sink plan and registry so the rendering adapter can
/// complete the response without a second registry argument.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedDocs {
    pub(super) output: OutputPlan,
    pub(super) registry: BuiltCliSpec,
}

impl ResolvedDocs {
    pub fn registry(&self) -> &BuiltCliSpec {
        &self.registry
    }
    pub fn output_plan(&self) -> &OutputPlan {
        &self.output
    }
}

/// Retain the boundaries of groups and quoted literals. Never parse a
/// rendered usage line to decide which options can be moved.
#[derive(Default)]
pub(super) struct Usage {
    parts: Vec<(String, bool)>,
}

impl Usage {
    fn option(&mut self, syntax: String) {
        self.parts.push((syntax, true));
    }

    pub(super) fn shared(usages: &[Self]) -> Vec<String> {
        let [first, rest @ ..] = usages else {
            return Vec::new();
        };
        if rest.is_empty() {
            return Vec::new();
        }
        first
            .parts
            .iter()
            .filter(|part| part.1 && rest.iter().all(|usage| usage.parts.contains(part)))
            .map(|part| part.0.clone())
            .collect()
    }

    pub(super) fn render(self, options: &[String]) -> String {
        self.parts
            .into_iter()
            .filter(|(text, movable)| !movable || !options.contains(text))
            .map(|(text, _)| text)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

pub(super) fn combination_usage(
    command: &CommandSpec,
    combination: &Combination,
    command_path: &str,
    hidden_defaults: Option<&BTreeSet<String>>,
    for_cli_help: bool,
    notes: &mut BTreeMap<String, String>,
) -> (Usage, BTreeMap<String, CliValue>) {
    let mut usage = Usage::default();
    usage.parts.push((command_path.to_string(), false));
    let mut defaults = BTreeMap::new();
    let mut rendered_groups = BTreeSet::new();
    for argument in &command.arguments {
        let id = argument.argument_id.as_str();
        if let Some((index, group)) = combination
            .groups
            .iter()
            .enumerate()
            .find(|(_, group)| group.arguments().any(|grouped| grouped == id))
        {
            if let Some(about) = argument.about.clone() {
                notes.insert(argument_key(argument), about);
            }
            if rendered_groups.insert(index) {
                let movable = !group.required
                    && command.arguments.iter().all(|arg| {
                        matches!(arg.syntax, ArgSyntax::Long { .. })
                            || !(group.members.contains(&arg.argument_id)
                                || group.keys.contains(&arg.argument_id))
                    });
                usage.parts.push((render_group(command, group), movable));
            }
            continue;
        }
        let fixed = combination.fixed.get(id);
        let required = combination.required.iter().any(|candidate| candidate == id);
        let optional = combination.optional.iter().any(|candidate| candidate == id);
        if fixed.is_none() && !required && !optional {
            continue;
        }
        // A fixed argument the caller may leave out: `matches_combination`
        // accepts the argument's own default in place of an explicit value, so
        // rendering it as required would describe a stricter call than the one
        // the parser demands.
        let default_satisfies_fixed = fixed.is_some_and(|fixed| {
            argument
                .default
                .as_ref()
                .and_then(CliValue::as_str)
                .is_some_and(|value| fixed.values().iter().any(|fixed| fixed == value))
        });
        let omittable = optional || default_satisfies_fixed;
        let visible = !argument.sensitive && !hidden_defaults.is_some_and(|ids| ids.contains(id));
        // A numeric default already names the option and shows its operand.
        // The command or shape defaults map states its exact scope. Keep
        // positional, fixed, grouped, sourced and redacted syntax intact.
        let movable =
            optional && fixed.is_none() && matches!(argument.syntax, ArgSyntax::Long { .. });
        let stated_by_default = for_cli_help
            && movable
            && visible
            && !argument.repeatable
            && !argument.value_type.is_wide_integer()
            && matches!(
                argument.default,
                Some(CliValue::Integer(_) | CliValue::Number(_))
            );
        if !stated_by_default {
            usage.parts.push((
                render_argument(argument, fixed, omittable, visible),
                movable,
            ));
        }
        let key = argument_key(argument);
        if let Some(about) = argument.about.clone() {
            notes.insert(key.clone(), about);
        }
        // A default is only worth stating where leaving the argument out is
        // legal; on a required argument it describes nothing the caller can
        // reach.
        if omittable
            && visible
            && let Some(default) = &argument.default
        {
            defaults.insert(key, argument.value_type.written(default.clone()));
        }
    }
    if let OutputSpec::Protocol {
        formats,
        destinations,
        default_format,
        default_destination,
        file_sinks,
        ..
    } = &combination.output
    {
        if for_cli_help {
            usage.option(format!("[--output <{}>]", formats.join("|")));
            usage.option(format!("[--output-to <{}>]", destinations.join("|")));
        }
        if file_sinks.iter().any(|sink| sink == "stdout")
            && let Some(destination) = destinations
                .iter()
                .find(|destination| !stdout_file_allowed(destination))
        {
            notes.insert(
                "--stdout-file".into(),
                format!("Append stdout. Incompatible with --output-to {destination}."),
            );
        }
        defaults.insert(
            "--output".to_string(),
            CliValue::String(default_format.clone()),
        );
        defaults.insert(
            "--output-to".to_string(),
            CliValue::String(default_destination.clone()),
        );
    }
    if for_cli_help {
        for sink in ["stdout", "stderr"] {
            if combination
                .output
                .file_sinks_ref()
                .iter()
                .any(|name| name == sink)
            {
                usage.option(format!("[--{sink}-file <APPEND_PATH>]"));
            }
        }
    }
    // Keep operands and required groups together. Moving only independent
    // named options preserves the relative order of positional arguments.
    if for_cli_help {
        usage.parts.sort_by_key(|(_, movable)| *movable);
    }
    (usage, defaults)
}

fn describe_defaults(defaults: &BTreeMap<String, CliValue>) -> String {
    defaults
        .iter()
        .map(|(name, value)| format!("{name}={}", display_help_default(value)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A compact literal for the plain catalog and Markdown reference.
pub(crate) fn display_help_default(value: &CliValue) -> String {
    match value {
        CliValue::Bool(value) => value.to_string(),
        CliValue::String(value) => display_help_string(value),
        CliValue::Json(value) => value.clone(),
        CliValue::Integer(value) => value.to_string(),
        CliValue::Number(value) => value.to_string(),
        CliValue::List(values) => values
            .iter()
            .map(display_help_default)
            .collect::<Vec<_>>()
            .join(","),
    }
}

fn display_help_string(value: &str) -> String {
    if value.is_empty()
        || value.contains(|ch: char| {
            ch.is_whitespace() || ch.is_control() || matches!(ch, ',' | '"' | '\\' | '[' | ']')
        })
    {
        format!("{value:?}")
    } else {
        value.to_owned()
    }
}

/// The spelling the caller reads in `usage`, and therefore the key `notes` and
/// `defaults` use — an agent looks up a token it just read without having to
/// transform it first.
///
/// It also keeps AFDATA's own convention from misfiring on this crate's help:
/// an argument id like `reveal_secret` names a description, not a secret, and
/// the `_secret` suffix would redact this command's own help text away.
pub(crate) fn argument_key(argument: &ArgSpec) -> String {
    match &argument.syntax {
        ArgSyntax::Long { name } => name.clone(),
        ArgSyntax::Positional { .. } => argument
            .value_name
            .clone()
            .unwrap_or_else(|| argument.argument_id.clone()),
    }
}

fn render_argument(
    argument: &ArgSpec,
    fixed: Option<&FixedValue>,
    optional: bool,
    show_values: bool,
) -> String {
    let value = if argument.value_type == ArgValueType::Flag {
        String::new()
    } else if let Some(fixed) = fixed.filter(|_| show_values) {
        match fixed {
            FixedValue::Value(value) => display_usage_choice(value),
            FixedValue::OneOf { one_of } => render_usage_choices(one_of),
        }
    } else if show_values && !argument.value_type.enum_values().is_empty() {
        // A closed value set is the argument's contract. Printing only the
        // placeholder would leave those values registered but undiscoverable —
        // the caller would have to provoke an error to be told what they are.
        render_usage_choices(argument.value_type.enum_values())
    } else {
        format!(
            "<{}>",
            argument
                .value_name
                .as_deref()
                .unwrap_or(argument.argument_id.as_str())
        )
    };
    let mut token = match &argument.syntax {
        ArgSyntax::Long { name } => {
            if value.is_empty() {
                name.clone()
            } else {
                format!("{name} {value}")
            }
        }
        ArgSyntax::Positional { .. } => value,
    };
    if argument.repeatable {
        token.push_str("...");
    }
    if optional {
        token = format!("[{token}]");
    }
    token
}

/// `(a|b)`, `[a|b...]` when only `b` repeats, `[a|b]...`, or
/// `[--key <NAME> (a|b)]...` for a keyed group, whose keys are written
/// `(--one <NAME>|--other <NAME>)` when there are several.
fn render_group(command: &CommandSpec, group: &ArgGroup) -> String {
    let find = |id: &str| {
        command
            .arguments
            .iter()
            .find(|argument| argument.argument_id == id)
    };
    let single = |argument: &ArgSpec| {
        let mut plain = argument.clone();
        // Repetition is written once: on the group when it repeats or is
        // keyed, on the member otherwise.
        plain.repeatable &= !group.repeatable && group.keys.is_empty();
        render_argument(&plain, None, false, !argument.sensitive)
    };
    let alternatives = |ids: &[String]| {
        ids.iter()
            .filter_map(|id| {
                let mut syntax = single(find(id)?);
                if let Some(extra) = group.companions.get(id).and_then(|id| find(id)) {
                    syntax.push(' ');
                    syntax.push_str(&single(extra));
                }
                Some(syntax)
            })
            .collect::<Vec<_>>()
            .join("|")
    };
    let mut body = alternatives(&group.members);
    let keys = alternatives(&group.keys);
    match group.keys.len() {
        0 => {}
        1 => body = format!("{keys} ({body})"),
        _ => body = format!("({keys}) ({body})"),
    }
    let wrapped = match (group.required, !group.keys.is_empty()) {
        (true, false) => format!("({body})"),
        (true, true) => format!("{{{body}}}"),
        (false, _) => format!("[{body}]"),
    };
    if group.repeatable {
        format!("{wrapped}...")
    } else {
        wrapped
    }
}

fn render_usage_choices(values: &[String]) -> String {
    let choices = values
        .iter()
        .map(|value| display_usage_choice(value))
        .collect::<Vec<_>>();
    format!("<{}>", choices.join("|"))
}

fn display_usage_choice(value: &str) -> String {
    if value.contains(['<', '>', '[', ']', '|']) {
        format!("{value:?}")
    } else {
        display_help_string(value)
    }
}
