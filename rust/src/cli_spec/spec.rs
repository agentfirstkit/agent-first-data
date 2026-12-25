use super::build::validate_spec;
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The contract a serialized registry names in `$schema`: its schema's `$id`.
pub const CLI_SPEC_SCHEMA: &str =
    "https://agentfirstkit.com/spec/agent-first-data/cli-spec-v2.schema.json";

/// A closed-world CLI registry, serialized as `cli-spec-v2`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CliSpec {
    /// Always [`CLI_SPEC_SCHEMA`].
    #[serde(rename = "$schema")]
    pub schema: String,
    pub name: String,
    /// The program's own version. A program without one, such as a script,
    /// answers no `--version` and may declare an argument of that name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Human-facing product name, distinct from the binary identity in `name`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Opaque build identifier (a git SHA, for example). The core only carries
    /// it; what it means is the host's business.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// Arguments every command accepts, declared once.
    ///
    /// Spliced into each command at build time and added to every combination's
    /// optional set, so nothing downstream — resolution, help, `--docs` — needs
    /// to know they were shared. Serialized as their own list so a consumer in
    /// another language reads the same declaration rather than N copies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_arguments: Vec<ArgSpec>,
    pub lifecycle_output: OutputSpec,
    /// Exit codes this CLI returns beyond the 0/1/2/4 AFDATA defines, rendered
    /// into the reference's exit-code table. Without this the published
    /// reference documents only AFDATA's standard codes, so a tool that also returns,
    /// say, a partial-success code ships a document that contradicts its own
    /// binary — on exactly the code a caller needs to branch on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_codes: Vec<ExitCodeSpec>,
    pub commands: Vec<CommandSpec>,
}

/// One exit code a CLI defines for itself, beyond AFDATA's 0/1/2/4.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExitCodeSpec {
    pub code: u8,
    /// What the code means to a caller, as one table cell.
    pub meaning: String,
}

impl CliSpec {
    /// Start a `cli-spec-v2` registry.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            version: Some(version.into()),
            ..Self::unversioned(name)
        }
    }

    /// Start a registry for a program that has no version of its own.
    pub fn unversioned(name: impl Into<String>) -> Self {
        Self {
            schema: CLI_SPEC_SCHEMA.to_string(),
            name: name.into(),
            version: None,
            display_name: None,
            build: None,
            about: None,
            shared_arguments: Vec::new(),
            lifecycle_output: OutputSpec::protocol(
                ["json", "yaml", "plain"],
                ["split", "stdout", "stderr"],
                "json",
                "split",
            ),
            exit_codes: Vec::new(),
            commands: Vec::new(),
        }
    }

    pub fn about(mut self, about: impl Into<String>) -> Self {
        self.about = nonempty(about.into());
        self
    }

    pub fn display_name(mut self, display_name: impl Into<String>) -> Self {
        self.display_name = nonempty(display_name.into());
        self
    }

    /// Record an opaque build identifier. Named `build_id` because `build()`
    /// already compiles the registry.
    pub fn build_id(mut self, build: impl Into<String>) -> Self {
        self.build = nonempty(build.into());
        self
    }

    pub fn lifecycle_output(mut self, output: OutputSpec) -> Self {
        self.lifecycle_output = output;
        self
    }

    /// Declare an exit code this CLI returns beyond AFDATA's 0/1/2/4, so the
    /// rendered reference documents what the binary actually does.
    pub fn exit_code(mut self, code: u8, meaning: impl Into<String>) -> Self {
        self.exit_codes.push(ExitCodeSpec {
            code,
            meaning: meaning.into(),
        });
        self
    }

    pub fn command(mut self, command: CommandSpec) -> Self {
        self.commands.push(command);
        self
    }

    /// Declare an argument every command accepts, once.
    ///
    /// AFDATA already parses `--output`, `--stdout-file` and friends at every
    /// command; this is the same capability for an argument the application
    /// owns, so a `--config` needed by six commands is written once instead of
    /// six times and cannot drift between them.
    ///
    /// It does **not** change where the argument may appear. The command path
    /// is still matched against the leading tokens of argv, so `tool --config x
    /// sub` remains an error and `tool sub --config x` is the accepted form.
    /// This is only about declaration, not position — a caller migrating from a
    /// parser with interleaved global flags has to move them after the path.
    ///
    /// A command with no combinations is skipped: it exists to carry help for
    /// its children, accepts nothing itself, and would otherwise fail the
    /// build for declaring an argument no combination covers.
    #[must_use]
    pub fn shared_arg(mut self, argument: ArgSpec) -> Self {
        self.shared_arguments.push(argument);
        self
    }

    /// Validate and compile the registry.
    pub fn build(mut self) -> Result<BuiltCliSpec, CliSpecError> {
        for argument in self.shared_arguments.iter_mut().chain(
            self.commands
                .iter_mut()
                .flat_map(|command| &mut command.arguments),
        ) {
            argument.read_wide_default();
        }
        self.splice_shared_arguments()?;
        validate_spec(&self)?;
        Ok(BuiltCliSpec {
            spec: self,
            hidden_help_defaults: Default::default(),
            value_contract: None,
        })
    }

    /// Copy the shared arguments into every command, and into every
    /// combination's optional set.
    ///
    /// Done before validation so a shared argument is held to exactly the same
    /// rules as a declared one — reserved names, canonical spelling, and the
    /// id/flag agreement all report against it normally.
    fn splice_shared_arguments(&mut self) -> Result<(), CliSpecError> {
        if self.shared_arguments.is_empty() {
            return Ok(());
        }
        for shared in &self.shared_arguments {
            for command in &self.commands {
                if command
                    .arguments
                    .iter()
                    .any(|argument| argument.argument_id == shared.argument_id)
                {
                    return Err(CliSpecError::new(
                        "shared_argument_redeclared",
                        format!(
                            "argument `{}` is shared by every command, so `{}` must not declare \
                             it again",
                            shared.argument_id,
                            if command.command_path.is_empty() {
                                "the root command".to_string()
                            } else {
                                command.command_path.join(" ")
                            }
                        ),
                    ));
                }
            }
        }
        let shared = self.shared_arguments.clone();
        for command in &mut self.commands {
            // A combination-less command is a help-only path node (`tool
            // analysis --help` listing its children). It accepts no arguments
            // of its own, so splicing one in would leave an argument no
            // combination covers and fail validation.
            if command.combinations.is_empty() {
                continue;
            }
            for argument in &shared {
                command.arguments.push(argument.clone());
                for combination in &mut command.combinations {
                    // Shared arguments are never required and never fixed: a
                    // combination that needs one must declare its own.
                    if !combination.optional.contains(&argument.argument_id) {
                        combination.optional.push(argument.argument_id.clone());
                    }
                }
            }
        }
        Ok(())
    }
}

/// One exact command path in a CLI registry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub command_path: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// Prose for the generated reference, after this command's argument table.
    ///
    /// An argument's `about` is one table cell and has to stay one — but some
    /// commands need a paragraph that belongs to no single argument: where a
    /// default is read from, what two options mean together, what the result
    /// reports back. Without somewhere to put it, that paragraph ends up
    /// hand-written into a file whose own header says "generated, do not edit
    /// by hand", where the next regeneration silently deletes it.
    ///
    /// Reference only. `--help` stays the machine-readable shape of a command;
    /// this is for the document a person reads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_note: Option<String>,
    pub arguments: Vec<ArgSpec>,
    pub combinations: Vec<Combination>,
}

impl CommandSpec {
    pub fn root() -> Self {
        Self::new(std::iter::empty::<String>())
    }

    pub fn new<I, S>(command_path: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            command_path: command_path.into_iter().map(Into::into).collect(),
            about: None,
            reference_note: None,
            arguments: Vec::new(),
            combinations: Vec::new(),
        }
    }

    pub fn about(mut self, about: impl Into<String>) -> Self {
        self.about = nonempty(about.into());
        self
    }

    /// Prose for the generated reference, after this command's argument table.
    #[must_use]
    pub fn reference_note(mut self, note: impl Into<String>) -> Self {
        self.reference_note = nonempty(note.into());
        self
    }

    pub fn arg(mut self, argument: ArgSpec) -> Self {
        self.arguments.push(argument);
        self
    }

    /// Declare every channel of a sourced operand. Each combination that accepts
    /// it takes [`SourcedArg::group`].
    pub fn sourced(mut self, operand: &SourcedArg) -> Self {
        self.arguments.extend(operand.args());
        self
    }

    pub fn combination(mut self, combination: Combination) -> Self {
        self.combinations.push(combination);
        self
    }
}

/// An argument's exact command-local spelling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArgSyntax {
    Long { name: String },
    Positional { index: usize },
}

/// The type of an argument's value, with whatever constrains it.
///
/// Declarative on purpose: the registry serializes to `cli-spec-v2`, so a type
/// has to be something another language can implement from the spec alone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArgValueType {
    /// Present or absent, without a value.
    Flag,
    /// Text. With `nonempty` the empty string is refused, which is what an
    /// unset variable in the caller's command line arrives as.
    String {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        nonempty: bool,
    },
    /// An integer within `range`, both ends included. Without one it lies
    /// within ±(2^53−1), which every JSON reader keeps exact.
    ///
    /// A range that leaves those bounds makes the argument *wide*: outside this
    /// process its value is always a decimal string, so it does not change
    /// type as it grows.
    Integer {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "integer_range"
        )]
        range: Option<[i64; 2]>,
    },
    /// A finite number within `range`, both ends included.
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<[f64; 2]>,
    },
    /// One of a closed set of strings.
    Enum { values: Vec<String> },
    /// One JSON value, kept as its source text.
    Json,
}

impl ArgValueType {
    /// Any text, the empty string included.
    pub(super) const TEXT: Self = Self::String { nonempty: false };

    /// What an integer holds when it declares no range of its own.
    pub(super) const PORTABLE_INTEGERS: [i64; 2] = [-ArgSpec::MAX_INTEGER, ArgSpec::MAX_INTEGER];

    /// Whether this is an integer whose range leaves what every JSON reader
    /// keeps exact, so that its value is written as a decimal string.
    pub fn is_wide_integer(&self) -> bool {
        let [least, greatest] = Self::PORTABLE_INTEGERS;
        matches!(self, Self::Integer { range: Some([minimum, maximum]) }
            if *minimum < least || *maximum > greatest)
    }

    /// `value` as a program outside this process reads it: the decimal digits
    /// of a wide integer, and any other value as it is.
    pub(crate) fn written(&self, value: CliValue) -> CliValue {
        match value {
            CliValue::Integer(number) if self.is_wide_integer() => {
                CliValue::String(number.to_string())
            }
            CliValue::List(items) => {
                CliValue::List(items.into_iter().map(|item| self.written(item)).collect())
            }
            value => value,
        }
    }

    /// The members of an enum; empty for every other type.
    pub(super) fn enum_values(&self) -> &[String] {
        match self {
            Self::Enum { values } => values,
            _ => &[],
        }
    }
}

fn is_portable(number: i64) -> bool {
    let [least, greatest] = ArgValueType::PORTABLE_INTEGERS;
    (least..=greatest).contains(&number)
}

/// The integer `text` spells in canonical decimal.
fn canonical_integer(text: &str) -> Option<i64> {
    text.parse()
        .ok()
        .filter(|number: &i64| number.to_string() == text)
}

/// A JSON integer where every reader keeps it exact, its decimal string
/// elsewhere.
fn serialize_integer<S: serde::Serializer>(number: &i64, to: S) -> Result<S::Ok, S::Error> {
    if is_portable(*number) {
        to.serialize_i64(*number)
    } else {
        to.serialize_str(&number.to_string())
    }
}

/// Integer bounds, each in either spelling of an integer.
mod integer_range {
    use super::{canonical_integer, serialize_integer};
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

    #[derive(Serialize)]
    struct Written(#[serde(serialize_with = "serialize_integer")] i64);

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Number(i64),
        Text(String),
    }

    // The signature serde's `with` calls: a reference to the whole field.
    pub(super) fn serialize<S: Serializer>(
        range: &Option<[i64; 2]>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        range.map(|bounds| bounds.map(Written)).serialize(to)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Option<[i64; 2]>, D::Error> {
        let bound = |read| match read {
            Read::Number(number) => Ok(number),
            Read::Text(text) => canonical_integer(&text)
                .ok_or_else(|| D::Error::custom("a range bound must be a decimal integer")),
        };
        let [minimum, maximum] = <[Read; 2]>::deserialize(from)?;
        Ok(Some([bound(minimum)?, bound(maximum)?]))
    }
}

/// A typed value produced by a built CLI registry.
///
/// `Json` deliberately holds the argument's raw source text rather than a
/// parsed `serde_json::Value`. AFDATA turns on `serde_json/arbitrary_precision`
/// and that feature unifies across a whole binary, so a parsed value's number
/// semantics would depend on which other crates happen to be linked in. The
/// text is validated as one JSON value at parse time; deciding what its numbers
/// mean is the caller's choice.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CliValue {
    Bool(bool),
    String(String),
    /// Written as a decimal string where a JSON number would not stay exact.
    Integer(#[serde(serialize_with = "serialize_integer")] i64),
    Number(f64),
    Json(String),
    List(Vec<CliValue>),
}

impl CliValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            _ => None,
        }
    }

    /// The value as a number. An integer is one: JSON spells `2.0` as `2`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            Self::Integer(value) => Some(*value as f64),
            _ => None,
        }
    }

    /// The raw, still-unparsed JSON source text of a `json` argument.
    pub fn as_json_str(&self) -> Option<&str> {
        match self {
            Self::Json(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[CliValue]> {
        match self {
            Self::List(values) => Some(values),
            _ => None,
        }
    }
}

/// One command-local application argument.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArgSpec {
    pub argument_id: String,
    pub syntax: ArgSyntax,
    pub value_type: ArgValueType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<CliValue>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub repeatable: bool,
    /// This argument's value must never be echoed back.
    ///
    /// Not part of a registry: the adapter derives it from the argument's name,
    /// so no declaration can disagree with what redaction hides. The core only
    /// consumes the bit: it suppresses help defaults, keeps the value out of
    /// rendered templates, and rejects a serializable default.
    #[serde(skip)]
    pub(crate) sensitive: bool,
    /// The logical operand this option supplies, and through which channel.
    /// Declared by [`SourcedArg`](super::SourcedArg); a handler reads it with
    /// [`ResolvedInvocation::source`](super::ResolvedInvocation::source).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

impl ArgSpec {
    /// The largest integer an argument without a range holds, 2^53−1; its
    /// negation is the smallest. The open end of an
    /// [`integer_in`](Self::integer_in) range that means to stay portable.
    pub const MAX_INTEGER: i64 = (1 << 53) - 1;

    /// A long option without a value.
    pub fn flag(long: impl Into<String>) -> Self {
        Self::long(long, ArgValueType::Flag, None::<String>)
    }

    /// A long option that takes a string, until a type below says otherwise.
    pub fn option(long: impl Into<String>, value_name: impl Into<String>) -> Self {
        Self::long(long, ArgValueType::TEXT, Some(value_name.into()))
    }

    /// Take text, and refuse the empty string.
    ///
    /// Use it for a path, a name or anything else an empty string never means.
    #[must_use]
    pub fn nonempty(mut self) -> Self {
        self.value_type = ArgValueType::String { nonempty: true };
        self
    }

    /// Take an integer within ±[`MAX_INTEGER`](Self::MAX_INTEGER).
    #[must_use]
    pub fn integer(mut self) -> Self {
        self.value_type = ArgValueType::Integer { range: None };
        self
    }

    /// Take an integer within `range`.
    ///
    /// Use it for a count that must fit a narrower integer: a value outside it
    /// is a usage error beside the other argument failures, not a domain
    /// failure from inside the handler. A range beyond
    /// ±[`MAX_INTEGER`](Self::MAX_INTEGER) suits a value such as a nanosecond
    /// instant; see [`ArgValueType::Integer`] for how it is then written.
    #[must_use]
    pub fn integer_in(mut self, range: std::ops::RangeInclusive<i64>) -> Self {
        let range = Some([*range.start(), *range.end()]);
        self.value_type = ArgValueType::Integer { range };
        self
    }

    /// Take a finite number.
    #[must_use]
    pub fn number(mut self) -> Self {
        self.value_type = ArgValueType::Number { range: None };
        self
    }

    /// Take a number within `range`.
    #[must_use]
    pub fn number_in(mut self, range: std::ops::RangeInclusive<f64>) -> Self {
        let range = Some([*range.start(), *range.end()]);
        self.value_type = ArgValueType::Number { range };
        self
    }

    /// Take one JSON value.
    #[must_use]
    pub fn json(mut self) -> Self {
        self.value_type = ArgValueType::Json;
        self
    }

    /// Take one of `values`.
    #[must_use]
    pub fn one_of<I, S>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let values = values.into_iter().map(Into::into).collect();
        self.value_type = ArgValueType::Enum { values };
        self
    }

    /// A serialized registry spells a wide integer's default as a string.
    fn read_wide_default(&mut self) {
        if self.value_type.is_wide_integer()
            && let Some(CliValue::String(text)) = &self.default
            && let Some(number) = canonical_integer(text)
        {
            self.default = Some(CliValue::Integer(number));
        }
    }

    /// The argument at `index` among the bare tokens; a string, until a type
    /// above says otherwise.
    pub fn positional(
        argument_id: impl Into<String>,
        index: usize,
        value_name: impl Into<String>,
    ) -> Self {
        Self {
            argument_id: argument_id.into(),
            syntax: ArgSyntax::Positional { index },
            value_type: ArgValueType::TEXT,
            value_name: nonempty(value_name.into()),
            default: None,
            repeatable: false,
            sensitive: false,
            source: None,
            about: None,
        }
    }

    fn long(long: impl Into<String>, value_type: ArgValueType, value_name: Option<String>) -> Self {
        let long = long.into();
        let argument_id = long.trim_prefix("--").replace('-', "_");
        Self {
            argument_id,
            syntax: ArgSyntax::Long { name: long },
            value_type,
            value_name: value_name.and_then(nonempty),
            default: None,
            repeatable: false,
            sensitive: false,
            source: None,
            about: None,
        }
    }

    pub fn value_name(mut self, value_name: impl Into<String>) -> Self {
        self.value_name = nonempty(value_name.into());
        self
    }

    pub fn default(mut self, value: impl Into<String>) -> Self {
        self.default = Some(CliValue::String(value.into()));
        self
    }

    pub fn default_integer(mut self, value: i64) -> Self {
        self.default = Some(CliValue::Integer(value));
        self
    }

    pub fn default_number(mut self, value: f64) -> Self {
        self.default = Some(CliValue::Number(value));
        self
    }

    pub fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    pub fn about(mut self, about: impl Into<String>) -> Self {
        self.about = nonempty(about.into());
        self
    }
}

/// A finite fixed enum constraint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FixedValue {
    Value(String),
    OneOf { one_of: Vec<String> },
}

impl FixedValue {
    pub(super) fn values(&self) -> &[String] {
        match self {
            Self::Value(value) => std::slice::from_ref(value),
            Self::OneOf { one_of } => one_of,
        }
    }
}

/// One named legal application invocation shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Combination {
    pub combination_id: String,
    pub action_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fixed: BTreeMap<String, FixedValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional: Vec<String>,
    /// Constraints over how several optional arguments may occur together.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<ArgGroup>,
    pub output: OutputSpec,
}

/// Arguments of one combination that stand for one logical operand.
///
/// The members are alternative spellings of one item. Without `repeatable` a
/// call uses at most one of them; a member that is itself repeatable may still
/// occur more than once, which gives that one item a list of values. With
/// `repeatable`, or under `keys`, each occurrence is an item of its own, and one
/// of the `keys` must introduce every one. It is judged from argv alone, before
/// anything is read.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgGroup {
    /// Alternative spellings of one item; all are optional arguments of the
    /// combination.
    pub members: Vec<String>,
    /// At least one item must be given.
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    /// More than one item may be given.
    #[serde(default, skip_serializing_if = "is_false")]
    pub repeatable: bool,
    /// Arguments that introduce an item: one occurrence of one of them
    /// immediately before one member occurrence, with no other application
    /// argument between them. Several keys say what each item is for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
}

impl ArgGroup {
    /// At most one item from `members`.
    pub fn new<I, S>(members: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            members: members.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Demand at least one item.
    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Allow any number of items, in the order given.
    #[must_use]
    pub fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    /// Introduce every item with `argument_id`. Each call adds one key, and an
    /// item then takes any one of them.
    #[must_use]
    pub fn keyed_by(mut self, argument_id: impl Into<String>) -> Self {
        self.keys.push(argument_id.into());
        self
    }
}

impl Combination {
    pub fn new(combination_id: impl Into<String>) -> Self {
        Self {
            combination_id: combination_id.into(),
            action_id: String::new(),
            about: None,
            fixed: BTreeMap::new(),
            required: Vec::new(),
            optional: Vec::new(),
            groups: Vec::new(),
            output: OutputSpec::protocol(
                ["json", "yaml", "plain"],
                ["split", "stdout", "stderr"],
                "json",
                "split",
            ),
        }
    }

    pub fn action(mut self, action_id: impl Into<String>) -> Self {
        self.action_id = action_id.into();
        self
    }

    pub fn about(mut self, about: impl Into<String>) -> Self {
        self.about = nonempty(about.into());
        self
    }

    pub fn fixed(mut self, argument_id: impl Into<String>, value: impl Into<String>) -> Self {
        self.fixed
            .insert(argument_id.into(), FixedValue::Value(value.into()));
        self
    }

    pub fn fixed_one_of<I, S>(mut self, argument_id: impl Into<String>, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.fixed.insert(
            argument_id.into(),
            FixedValue::OneOf {
                one_of: values.into_iter().map(Into::into).collect(),
            },
        );
        self
    }

    pub fn required<I, S>(mut self, argument_ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.required
            .extend(argument_ids.into_iter().map(Into::into));
        self
    }

    pub fn optional<I, S>(mut self, argument_ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.optional
            .extend(argument_ids.into_iter().map(Into::into));
        self
    }

    /// Constrain a group of this combination's arguments. Members and keys are
    /// added to the optional set.
    pub fn group(mut self, group: ArgGroup) -> Self {
        for id in group.members.iter().chain(&group.keys) {
            if !self.optional.contains(id) {
                self.optional.push(id.clone());
            }
        }
        self.groups.push(group);
        self
    }

    pub fn output(mut self, output: OutputSpec) -> Self {
        self.output = output;
        self
    }
}

/// Closed output contract for one combination.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OutputSpec {
    Raw {
        #[serde(default)]
        file_sinks: Vec<String>,
    },
    Protocol {
        formats: Vec<String>,
        destinations: Vec<String>,
        default_format: String,
        default_destination: String,
        #[serde(default)]
        file_sinks: Vec<String>,
    },
}

impl OutputSpec {
    pub fn raw() -> Self {
        Self::Raw {
            file_sinks: Vec::new(),
        }
    }

    /// Protocol events: any number of `log`, `progress` and `data`, then one
    /// `result` or `error`.
    pub fn protocol<FI, FS, DI, DS>(
        formats: FI,
        destinations: DI,
        default_format: impl Into<String>,
        default_destination: impl Into<String>,
    ) -> Self
    where
        FI: IntoIterator<Item = FS>,
        FS: Into<String>,
        DI: IntoIterator<Item = DS>,
        DS: Into<String>,
    {
        Self::Protocol {
            formats: formats.into_iter().map(Into::into).collect(),
            destinations: destinations.into_iter().map(Into::into).collect(),
            default_format: default_format.into(),
            default_destination: default_destination.into(),
            file_sinks: Vec::new(),
        }
    }

    pub fn file_sinks<I, S>(mut self, sinks: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let values = sinks.into_iter().map(Into::into).collect();
        match &mut self {
            Self::Raw { file_sinks } | Self::Protocol { file_sinks, .. } => {
                *file_sinks = values;
            }
        }
        self
    }

    pub(super) fn file_sinks_ref(&self) -> &[String] {
        match self {
            Self::Raw { file_sinks } | Self::Protocol { file_sinks, .. } => file_sinks,
        }
    }
}

/// Stable build-time registry error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliSpecError {
    pub rule: &'static str,
    pub message: String,
}

impl CliSpecError {
    pub(super) fn new(rule: &'static str, message: impl Into<String>) -> Self {
        Self {
            rule,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CliSpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.rule, self.message)
    }
}

impl std::error::Error for CliSpecError {}
