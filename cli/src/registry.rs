#[cfg(feature = "skill-admin")]
use super::skill::BUNDLED_SKILL;
use crate::document::condition;
use crate::item::{self, Channels};
use crate::names::{NAMING, with_naming};
use crate::validate::CONTRACTS;
use agent_first_data::cli::{
    ArgGroup, ArgSpec, BuiltCliSpec, CliSpec, CliSpecError, Combination, CommandSpec, OutputSpec,
    SourceChannel, SourcedArg, build_afdata_cli,
};
use agent_first_data::document::DEFAULT_MAX_BYTES;
use agent_first_data::document::Format as DocumentFormat;

pub(crate) fn allow_raw(cmd: &mut CommandSpec) {
    cmd.arguments
        .push(ArgSpec::flag("--raw").about("Export bare bytes instead of events"));
    for c in &mut cmd.combinations {
        c.about
            .get_or_insert_with(|| "Return protocol events".into());
        c.output = protocol_output();
    }
    let mut exports = cmd.combinations.clone();
    for c in &mut exports {
        c.combination_id.push_str("-raw");
        c.about = Some("Export bare bytes".into());
        c.required.push("raw".into());
        c.output = raw_output();
    }
    cmd.combinations.extend(exports);
}

pub(crate) fn protocol_output() -> OutputSpec {
    OutputSpec::protocol(
        ["json", "yaml", "plain"],
        ["split", "stdout", "stderr"],
        "json",
        "split",
    )
    .file_sinks(stream_file_sinks())
}

fn raw_output() -> OutputSpec {
    OutputSpec::raw().file_sinks(stream_file_sinks())
}

fn stream_file_sinks() -> Vec<&'static str> {
    #[cfg(feature = "stream-redirect")]
    {
        vec!["stdout", "stderr"]
    }
    #[cfg(not(feature = "stream-redirect"))]
    {
        Vec::new()
    }
}

fn positional(id: &str, index: usize, value_name: &str, about: &str) -> ArgSpec {
    ArgSpec::positional(id, index, value_name).about(about)
}

/// What a command reads or changes: a file, or `-` where `about` says so.
fn file_positional(id: &str, value_name: &str, about: &str) -> ArgSpec {
    positional(id, 0, value_name, about).nonempty()
}

/// The canonical names of the compiled formats that pass `keep`.
pub(crate) fn format_names(keep: impl Fn(DocumentFormat) -> bool) -> Vec<&'static str> {
    DocumentFormat::compiled()
        .iter()
        .filter(|format| keep(**format))
        .map(|format| format.cli_name())
        .collect()
}

/// The formats read but never edited.
pub(crate) fn read_only_formats() -> Vec<&'static str> {
    format_names(DocumentFormat::is_read_only)
}

/// The read-only formats whose names are their author's. Markdown's field
/// names are afdata's own, so a check of the input has nothing to judge there.
fn authored_read_only_formats() -> Vec<&'static str> {
    format_names(|format| format.is_read_only() && format.heading_field().is_none())
}

/// The formats `--to` can write.
fn writable_formats() -> Vec<&'static str> {
    format_names(DocumentFormat::can_encode)
}

/// `--input-format`: how to read a document, when its name does not say.
/// `read_only` adds the formats the command reads but no command edits.
pub(crate) fn input_format_arg(read_only: impl IntoIterator<Item = &'static str>) -> ArgSpec {
    // Everything a command can edit, then what only this one reads.
    let mut formats = format_names(|format| !format.is_read_only());
    formats.extend(read_only);
    ArgSpec::option("--input-format", "FORMAT")
        .one_of(formats)
        .about("[file extension]")
}

/// `--to`: the format of a newly written document.
fn to_arg() -> ArgSpec {
    ArgSpec::option("--to", "FORMAT")
        .one_of(writable_formats())
        .default("json")
        .about("Compact JSON. CSV/TSV need identical keys and string cells")
}

/// `--max-input-bytes`: what one call may read from everything outside argv,
/// documents, schemas, and value sources together.
pub(crate) fn max_input_bytes_arg() -> ArgSpec {
    ArgSpec::option("--max-input-bytes", "BYTES")
        .integer_in(1..=ArgSpec::MAX_INTEGER)
        .default_integer(DEFAULT_MAX_BYTES as i64)
        .about("Total bytes")
}

fn reveal_secret_arg() -> ArgSpec {
    ArgSpec::flag("--reveal-secret").about("Allow secrets and URL credentials")
}

pub(crate) fn require_type_arg(about: &str) -> ArgSpec {
    required_kind(about, crate::document::TYPE_REQUIREMENTS)
}

fn required_kind<const N: usize>(about: &str, kinds: [&str; N]) -> ArgSpec {
    ArgSpec::option("--require-type", "TYPE")
        .one_of(kinds)
        .about(format!("{about}. integer rejects 1.0"))
}

enum SourceTarget {
    Document,
    Edit,
}

fn source_kind(target: SourceTarget) -> ArgSpec {
    let mut kinds = crate::document::TYPE_REQUIREMENTS.to_vec();
    if cfg!(feature = "toml") {
        kinds.push("datetime");
    }
    if cfg!(feature = "plist") && !matches!(target, SourceTarget::Edit) {
        kinds.extend(["date", "data", "uid"]);
    }
    ArgSpec::option("--require-source-type", "TYPE")
        .one_of(kinds)
        .about("Native type")
}

fn type_policy() -> ArgGroup {
    ArgGroup::new(["require_type", "require_source_type"])
}

fn with_set_options(command: CommandSpec) -> CommandSpec {
    command
        .arg(ArgSpec::flag("--require-existing").about("Presence only"))
        .arg(require_type_arg("Check JSON type"))
        .arg(source_kind(SourceTarget::Edit))
        .arg(replace_arg())
}

fn replace_arg() -> ArgSpec {
    ArgSpec::flag("--replace").about("Allow container type change")
}

/// The options every command that addresses a document takes.
const ADDRESSING: [&str; 2] = ["input_format", "max_input_bytes"];

fn with_addressing(command: CommandSpec, reading: bool) -> CommandSpec {
    let command = command
        .arg(input_format_arg(
            read_only_formats().into_iter().filter(|_| reading),
        ))
        .arg(max_input_bytes_arg());
    with_naming(command)
        .arg(ArgSpec::option("--id-at", "PATH").repeatable().about(
            "Use unique public --id-field values [index]. --id-at= for root arrays and tables",
        ))
        .arg(ArgSpec::option("--id-field", "FIELD").repeatable())
}

fn with_items(
    mut command: CommandSpec,
    position: usize,
    channels: Channels,
    repeatable: bool,
) -> CommandSpec {
    for argument in item::args(position, channels, repeatable) {
        command = command.arg(argument);
    }
    command
}

fn field_arg(about: &str) -> ArgSpec {
    ArgSpec::option("--field", "NAME").repeatable().about(about)
}

/// The options every `emit KIND` takes: its `trace`, and how to read names and
/// input.
const EVENT: [&str; 3] = ["trace", "timestamp_now", "max_input_bytes"];

fn with_event_options(command: CommandSpec) -> CommandSpec {
    with_naming(
        command
            .arg(
                ArgSpec::option("--trace", "JSON")
                    .json()
                    .about("Execution context as a JSON object"),
            )
            .arg(
                ArgSpec::flag("--timestamp-now")
                    .about("Set trace.timestamp_epoch_ms to now, overriding --trace"),
            ),
    )
    .arg(max_input_bytes_arg())
}

/// The payload members of an `emit KIND` beyond its own arguments: any number
/// of `--field NAME` and value pairs, spelled as `object` spells them.
fn with_event_fields(command: CommandSpec, combination: Combination) -> CommandSpec {
    with_items(
        with_event_options(command.arg(field_arg("Unique payload key outside built-in fields")))
            .combination(
                combination
                    .optional(NAMING)
                    .optional(EVENT)
                    .group(item::group(Channels::Typed).repeatable().keyed_by("field")),
            ),
        0,
        Channels::Typed,
        true,
    )
}

/// An `emit KIND` whose payload is one value of the caller's own.
fn with_event_value(command: CommandSpec, combination: Combination) -> CommandSpec {
    with_items(
        with_event_options(command).combination(
            combination
                .optional(NAMING)
                .optional(EVENT)
                .group(item::group(Channels::Open).required()),
        ),
        0,
        Channels::Open,
        false,
    )
}

/// The registry or compact script spec `cli resolve` judges against.
fn resolve_spec() -> SourcedArg {
    SourcedArg::new("--spec", [SourceChannel::Argv, SourceChannel::File])
        .value_name("SPEC")
        .about("Full cli-spec-v3 registry or compact script spec (JSON, YAML, or TOML)")
}

const RESOLVE_NOTE: &str = "For scripts and programs outside Rust: declare arguments once in JSON, \
YAML, or TOML — either a full `cli-spec-v3` registry or a compact single-command script spec \
(`name`, optional `about`/`version`/`output`, and `args`) — and leave parsing, validation, usage \
errors, and help to this command.\n\n\
A legal command line writes one standard AFDATA protocol `result` event (`kind: \"result\"`) with \
`result.code: \"cli_resolved\"`, `outcome: \"run\"`, `command_path`, `action_id`, \
`combination_id`, `values` (defaults included), `argument_order` (one id per occurrence), and the \
`output` plan. Because it is a protocol `result` event, stdout pipes directly into `afdata set` / \
`edit` (`--from - --at /result/values/...`), `query --from-events - --result`, or `read -`. \
`--help`, `--version`, and `--docs` write `result.code: \"cli_text\"`, `outcome: \"text\"`, and \
the `text` to print before exiting 0.\n\n\
A sourced operand arrives as the option that was typed, such as `token_secret_env` with a \
variable's name, and nothing is read. With `--read-sources` it arrives as `token_secret` with the \
value itself, read once the whole command line is known to be legal. A value that is not what the \
operand's name declares is a usage error, as it is on argv. A source that cannot be read exits 1 \
with `value_source_unreadable`, or for a file with the code of any file failure; pass the spec \
some other way than stdin when an operand may be read from there. Two operands that name stdin \
or one descriptor are a usage error, read or not.\n\n\
Values are written as given, secrets included: the caller already holds them, and needs them.\n\n\
A command line the spec refuses exits 1 with that program's own usage error on stderr. A spec \
that cannot be read or parsed exits 1 with the error any document gets, and an invalid spec exits \
1 with `cli_spec_invalid` and structured `violations`: an unknown member is always an error, never \
ignored.";

const FILE_ABOUT: &str = "File or - [stdin JSON]";
const PATH_ABOUT: &str = "JSON Pointer [root]";

fn reading_command(name: &str, about: &str) -> CommandSpec {
    reading_document(CommandSpec::new([name]).about(about))
}

/// `command` with the FILE it reads and the options that address into it.
fn reading_document(command: CommandSpec) -> CommandSpec {
    with_addressing(
        command.arg(file_positional("file", "FILE", FILE_ABOUT)),
        true,
    )
}

/// A combination over `required` plus the addressing options and `optional`.
fn reading(id: &str, action: &str, required: &[&str], optional: &[&str]) -> Combination {
    Combination::new(id)
        .action(action)
        .required(required.iter().copied())
        .optional(ADDRESSING.iter().chain(&NAMING).chain(optional).copied())
        .group(
            ArgGroup::new(["id_at"])
                .paired("id_at", "id_field")
                .repeatable(),
        )
}

/// `keys`, `paths`, and `count`: a root or container question that
/// `--missing-ok` can answer for a PATH that leads nowhere.
fn container_command(name: &str, about: &str, extra: &[&str], output: &OutputSpec) -> CommandSpec {
    let mut command = reading_command(name, about)
        .arg(positional("path", 1, "PATH", PATH_ABOUT))
        .arg(
            ArgSpec::flag("--missing-ok")
                .about("Answer as for an empty container when PATH is missing or null"),
        );
    let mut optional = vec!["path", "missing_ok"];
    if !extra.is_empty() {
        command = command.arg(
            ArgSpec::option("--to", "FORMAT")
                .one_of(["json", "nul", "lines"])
                .default("json")
                .about("Export child names or pointers"),
        );
        optional.push("to");
    }
    command.combination(reading(name, name, &["file"], &optional).output(output.clone()))
}

pub(crate) fn guard_arguments(cmd: &mut CommandSpec) -> (ArgGroup, [&'static str; 6]) {
    let group = ArgGroup::new(condition::EQUALITY.into_iter().chain(condition::ORDERED))
        .repeatable()
        .keyed_by("when")
        .keyed_by("expect")
        .keyed_by("where");
    cmd.arguments.extend(
        condition::EQUALITY
            .into_iter()
            .chain(condition::ORDERED)
            .map(|id| condition::argument(id).repeatable()),
    );
    cmd.arguments.extend([
        ArgSpec::option("--when", "PATH")
            .repeatable()
            .about("Skip the entire write unless true"),
        ArgSpec::option("--expect", "PATH")
            .repeatable()
            .about("Require condition on staged value"),
    ]);

    cmd.arguments.extend([condition::where_arg().repeatable()]);
    let presence = [
        "when_has",
        "when_missing",
        "where_has",
        "where_missing",
        "expect_has",
        "expect_missing",
    ];
    for name in presence {
        cmd.arguments.push(
            ArgSpec::option(format!("--{}", name.replace('_', "-")), "PATH")
                .repeatable()
                .about("Test path presence without reading its value"),
        );
    }
    (group, presence)
}

fn mutation_guards(cmd: &mut CommandSpec, editing: bool) {
    let (group, presence) = guard_arguments(cmd);
    cmd.arguments.extend([
        ArgSpec::option("--count", "N")
            .integer_in(0..=ArgSpec::MAX_INTEGER)
            .about("Required matching rows [1]"),
        ArgSpec::flag("--all").about("Update every match, at least one"),
    ]);
    if !editing {
        cmd.arguments.extend([
            ArgSpec::option("--schema", "FILE")
                .nonempty()
                .about("Validate before publication"),
            ArgSpec::option("--within", "PATH").about("Array for --where [root]"),
        ]);
    }
    for c in &mut cmd.combinations {
        let shape = c
            .clone()
            .group(group.clone())
            .group(ArgGroup::new(["count", "all"]))
            .optional(presence);
        *c = if editing {
            shape
        } else {
            shape.optional(["schema", "within"])
        };
    }
}

fn export_options(cmd: &mut CommandSpec) {
    use crate::output::Publication;
    if !cmd
        .arguments
        .iter()
        .any(|arg| arg.argument_id == "output_file")
    {
        cmd.arguments
            .extend([Publication::arg(), Publication::replace()]);
        for c in &mut cmd.combinations {
            c.optional.extend(["output_file".into(), "replace".into()]);
        }
    }
    #[cfg(feature = "file")]
    {
        cmd.arguments.extend([
            ArgSpec::option("--under", "ROOT")
                .nonempty()
                .about("Contain output below ROOT"),
            ArgSpec::flag("--under-tmp").about("Contain output below system temp"),
        ]);
        for c in &mut cmd.combinations {
            c.optional.extend(["under".into(), "under_tmp".into()]);
        }
    }
    allow_raw(cmd);
}

pub(super) fn build() -> Result<BuiltCliSpec, CliSpecError> {
    let protocol = protocol_output();
    let raw = raw_output();
    let mut spec = CliSpec::new("afdata", env!("CARGO_PKG_VERSION"))
        .about(env!("CARGO_PKG_DESCRIPTION"))
        .display_name(env!("DISPLAY_NAME"))
        // build.rs writes "unknown" when no git tree is reachable (a crates.io
        // tarball); an unknown build is no build.
        .build_id(match env!("GIT_SHA") {
            "unknown" => "",
            sha => sha,
        })
        .lifecycle_output(protocol.clone())
        .command(CommandSpec::root().about("Exit: 0 success, 1 failure. See error.code for details. Use --when to skip, --expect to reject, assert to gate, bool to branch on a value. Inspect with get, export with read --raw or --output-file."))
        .command(
            with_naming(CommandSpec::new(["lint"]))
                .about("Check that every value fits the type its field name declares")
                .arg(file_positional("input", "INPUT", "Input file, or - for stdin"))
                .arg(input_format_arg(authored_read_only_formats()))
                .arg(max_input_bytes_arg())
                .arg(ArgSpec::flag("--schema-document").about("Interpret schema property declarations in the input"))
                .combination(
                    Combination::new("lint")
                        .action("lint")
                        .required(["input"])
                        .optional(["input_format", "max_input_bytes", "schema_document"])
                        .optional(NAMING)
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["validate"])
                .about("Validate one document or each JSON Lines, CSV or TSV record against a contract or schema")
                .arg(file_positional("input", "INPUT", "Input file, or - for stdin"))
                .arg(input_format_arg(authored_read_only_formats()))
                .arg(max_input_bytes_arg())
                .arg(
                    ArgSpec::option("--contract", "TYPE")
                        .one_of(CONTRACTS)
                        .about(
                            "event: one protocol-v1 event; event-stream: all events of one invocation, \
                             as JSON Lines or one array; cli-spec: a cli-spec-v3 registry; \
                             cli-help: a help result",
                        ),
                )
                .arg(
                    ArgSpec::option("--schema", "FILE")
                        .nonempty()
                        .about("A local JSON Schema, or - for stdin"),
                )
                .combination(
                    Combination::new("validate-contract")
                        .about("Validate against a built-in contract")
                        .action("validate")
                        .required(["input", "contract"])
                        .optional(["input_format", "max_input_bytes"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("validate-schema")
                        .about("Validate against a local JSON Schema")
                        .action("validate")
                        .required(["input", "schema"])
                        .optional(["input_format", "max_input_bytes"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            with_naming(CommandSpec::new(["render"]))
                .about("Redact and render one document or each JSON Lines, CSV or TSV record")
                .reference_note("The rendered input has no `result` envelope. A document has no final newline. Each record of JSON Lines, CSV or TSV ends in one, and YAML starts each with a document marker. `split` writes to stdout. `--output-to` moves it.")
                .arg(file_positional("input", "INPUT", "Input file, or - for stdin"))
                .arg(input_format_arg(read_only_formats()))
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("render")
                        .action("render")
                        .required(["input"])
                        .optional(["input_format", "max_input_bytes"])
                        .optional(NAMING)
                        .output(protocol.clone()),
                ),
        )
        .command(CommandSpec::new(["emit"]).about("Emit one AFDATA event"))
        .command(with_event_fields(
            CommandSpec::new(["emit", "log"])
                .about("Emit a diagnostic log event")
                .arg(
                    ArgSpec::positional("level", 0, "LEVEL")
                        .one_of(["debug", "info", "warn", "error"])
                        .about("debug, info, warn, or error"),
                )
                .arg(positional("message", 1, "MESSAGE", "Human-readable message").nonempty()),
            Combination::new("emit-log")
                .action("emit_log")
                .required(["level", "message"])
                .output(protocol.clone()),
        ))
        .command(with_event_fields(
            CommandSpec::new(["emit", "progress"])
                .about("Emit a progress event")
                .arg(positional("message", 0, "MESSAGE", "Human-readable message").nonempty()),
            Combination::new("emit-progress")
                .action("emit_progress")
                .required(["message"])
                .output(protocol.clone()),
        ))
        .command(with_event_value(
            CommandSpec::new(["emit", "data"])
                .about("Emit one part of the output, ahead of the terminal event"),
            Combination::new("emit-data")
                .action("emit_data")
                .output(protocol.clone()),
        ))
        .command(with_event_value(
            CommandSpec::new(["emit", "result"])
                .about("Emit a terminal result event carrying one value"),
            Combination::new("emit-result")
                .action("emit_result")
                .output(protocol.clone()),
        ))
        .command(with_event_fields(
            CommandSpec::new(["emit", "error"])
                .about("Emit a terminal error event")
                .arg(positional("code", 0, "CODE", "Stable error code").nonempty())
                .arg(positional("message", 1, "MESSAGE", "Error message").nonempty())
                .arg(
                    ArgSpec::option("--hint", "HINT")
                        .nonempty()
                        .about("Suggested corrective action"),
                )
                .arg(
                    ArgSpec::option("--retryable", "VALUE")
                        .one_of(["true", "false"])
                        .about("Whether repeating the same call can succeed; omit it when unknown"),
                ),
            Combination::new("emit-error")
                .action("emit_error")
                .required(["code", "message"])
                .optional(["hint", "retryable"])
                .output(protocol.clone()),
        ))
        .command(CommandSpec::new(["cli"]).about("Resolve argv against a declarative CLI spec"))
        .command({
            let spec = resolve_spec();
            CommandSpec::new(["cli", "resolve"])
                .about("Judge a command line against a cli-spec-v3 registry or compact script spec")
                .reference_note(RESOLVE_NOTE)
                .arg(
                    ArgSpec::positional("arg", 0, "ARG")
                        .repeatable()
                        .about("After --, omit the program name"),
                )
                .sourced(&spec)
                .arg(
                    ArgSpec::option("--spec-format", "FORMAT")
                        .one_of(format_names(crate::resolve::is_spec_format))
                        .about("Spec format [file extension or json]"),
                )
                .arg(ArgSpec::flag("--read-sources").about(
                    "Resolve source values by operand ID",
                ))
                .arg(
                    ArgSpec::option("--default-output", "FORMAT")
                        .one_of(["json", "yaml", "plain"])
                        .about("Default --output where supported"),
                )
                .arg(
                    ArgSpec::option("--default-output-to", "DESTINATION")
                        .one_of(["split", "stdout", "stderr"])
                        .about("Default --output-to where supported"),
                )
                .combination(
                    Combination::new("cli-resolve")
                        .action("cli_resolve")
                        .optional([
                            "arg",
                            "spec_format",
                            "read_sources",
                            "default_output",
                            "default_output_to",
                        ])
                        .group(spec.group().required())
                        .output(raw.clone()),
                )
        })
        .command(CommandSpec::new(["shell"]).about("Export shell helpers, run steps or check scripts"))
        .command(
            CommandSpec::new(["shell", "bash"])
                .about("Print sourceable Bash 3.2+ helpers")
                .combination(
                    Combination::new("shell-bash")
                        .action("shell_bash")
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["shell", "zsh"])
                .about("Print sourceable Zsh helpers")
                .combination(
                    Combination::new("shell-zsh")
                        .action("shell_zsh")
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["shell", "powershell"])
                .about("Print dot-sourceable PowerShell helpers (enables UTF-8 on Windows)")
                .combination(
                    Combination::new("shell-powershell")
                        .action("shell_powershell")
                        .output(raw.clone()),
                ),
        )
        .command(crate::step::spec())
        .command(crate::shell::command(max_input_bytes_arg(), &protocol))
        .command(crate::shell::run_command(max_input_bytes_arg(), &OutputSpec::raw()))
        .command(
            reading_command(
                "get",
                "Inspect a redacted value. Export with read --raw. Compare with bool equals.",
            )
            .arg(positional("path", 1, "PATH", PATH_ABOUT))
            .combination(reading("get", "get", &["file"], &["path"]).output(protocol.clone())),
        )
        .command(
            reading_command(
                "read",
                "Write a document or subtree. Protected values require --reveal-secret",
            )
            .arg(positional("path", 1, "PATH", PATH_ABOUT))
            .arg(ArgSpec::option("--to","FORMAT").one_of(writable_formats().into_iter().chain(["text"])).default("json").about("text exports a scalar with no trailing newline. Shell $(...) and PowerShell capture strip trailing newlines; use bool equals or default JSON --raw for exact checks"))
            .arg(reveal_secret_arg())
            .arg(require_type_arg("Check JSON type"))
            .arg(source_kind(SourceTarget::Document))
            .arg(ArgSpec::option("--default-text","TEXT").about("String fallback for a missing or null member"))
            .arg(
                ArgSpec::option("--default-json", "JSON")
                    .json()
                    .about("Missing/null below root"),
            )
            .combination(
                reading("read", "read", &["file"], &["path", "to", "reveal_secret"]).group(type_policy())
                    .about("Read a value")
                    .output(raw.clone()),
            )
            .combination(
                reading(
                    "read-default",
                    "read",
                    &["file", "path"],
                    &["to", "reveal_secret"],
                )
                .group(ArgGroup::new(["default_json","default_text"]).required())
                .about("Allow a fallback")
                .output(raw.clone()),
            ),
        )
        .command(
            CommandSpec::new(["path"])
                .about(
                    "Encode keys as a JSON Pointer. --raw omits the final newline. Use -- before arbitrary keys",
                )
                .arg(
                    ArgSpec::positional("segment", 0, "SEGMENT")
                        .repeatable()
                        .about("Literal key or index [root]"),
                )
                .combination(
                    Combination::new("path")
                        .action("path")
                        .optional(["segment"])
                        .output(raw.clone()),
                ),
        )
        .command(
            reading_command(
                "type",
                "Type [JSON]. To enforce it while reading, use read --require-type",
            )
            .arg(positional("path", 1, "PATH", PATH_ABOUT))
            .arg(ArgSpec::flag("--source").about("Native type, e.g. TOML datetime"))
            .combination(reading("type", "type", &["file"], &["path", "source"]).output(raw.clone())),
        )
        .command(container_command(
            "count",
            "Count direct children. --raw omits the final newline",
            &[],
            &raw,
        ))
        .command(with_items(
            with_naming(CommandSpec::new(["object"]))
                .about("Build one object from fields, each followed by its value")
                .arg(field_arg("Unique key"))
                .arg(to_arg())
                .arg(reveal_secret_arg())
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("object")
                        .action("object")
                        .optional(["to", "reveal_secret", "max_input_bytes"])
                        .optional(NAMING)
                        .group(item::group(Channels::Named).repeatable().keyed_by("field"))
                        .output(raw.clone()),
                ),
            0,
            Channels::Named,
            true,
        ))
        .command(with_items(
            with_naming(CommandSpec::new(["array"]))
                .about("Build one array from values, in argument order")
                .arg(to_arg())
                .arg(reveal_secret_arg())
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("array")
                        .action("array")
                        .optional(["to", "reveal_secret", "max_input_bytes"])
                        .optional(NAMING)
                        .group(item::group(Channels::Open).repeatable())
                        .output(raw.clone()),
                ),
            0,
            Channels::Open,
            true,
        ))
        .command(container_command(
            "paths",
            "List full JSON Pointers in an array",
            &["to"],
            &raw,
        ))
        .command(container_command(
            "keys",
            "List child names in an array without the parent path",
            &["to"],
            &raw,
        ))
        .command(with_items(
            with_set_options(with_addressing(
                CommandSpec::new(["set"])
                    .about("Set or add a key. Replacing a scalar or CSV/TSV cell preserves surrounding bytes")
                    .arg(file_positional("file", "FILE", "Document"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer")),
                false,
            ))
            .arg(ArgSpec::flag("--create-key").about("New key only"))
            .combination(
                reading("set", "set", &["file", "path"],
                        &["create_key", "replace", "require_existing"]).group(type_policy())
                    .group(item::group(Channels::Named).required())
                    .output(protocol.clone()),
            ),
            2,
            Channels::Named,
            false,
        ))
        .command(with_items(
            with_addressing(
                CommandSpec::new(["add"])
                    .about("Append one value to an existing array")
                    .arg(file_positional("file", "FILE", "Document"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer to the array")),
                false,
            )
            .combination(
                reading("add", "add", &["file", "path"], &[])
                    .group(item::group(Channels::Named).required())
                    .output(protocol.clone()),
            ),
            2,
            Channels::Named,
            false,
        ))
        .command(with_items(
            with_set_options(with_addressing(
                CommandSpec::new(["edit"])
                    .about("One atomic write. With --where, edit exactly one matching row using relative pointers")
                    .arg(file_positional("file", "FILE", "Document")),
                false,
            )
            .arg(
                ArgSpec::option("--replace-at","PATH").repeatable().about("Allow container change here only")
            )
            .arg(ArgSpec::option("--within", "PATH").about("Array for --where [root]"))
            .arg(ArgSpec::option("--schema","FILE").nonempty().about("Validate the staged document or each CSV or TSV row before saving"))
            .arg(
                ArgSpec::option("--set", "PATH")
                    .repeatable()
                    .about("Set at pointer"),
            )
            .arg(
                ArgSpec::option("--add", "PATH")
                    .repeatable()
                    .about("Append to array"),
            )
            .arg(
                ArgSpec::option("--unset", "PATH")
                    .repeatable()
                    .about("Remove an entry. With --where, an empty pointer removes the row as the last step"),
            ))
            .reference_note(
                "Edits run in command-line order, each on what the ones before it left. If one is \
                 refused, the file keeps its original bytes and the error names that edit's path. \
                 With --where select one array element once, before any checks or writes. Other rows can share keys. \
                 Example: edit data.csv --where /sku --equals-text=ABC --set /title --text=Book",
            )
            .combination(
                reading("edit", "edit", &["file"], &["within", "schema", "replace", "require_existing", "unset"]).group(type_policy())

                    .about("At least one change. Global set options need --set")
                    .group(
                        item::group(Channels::Assigned)
                            .required()
                            .repeatable()
                            .keyed_by("set").keyed_by("replace_at")
                            .keyed_by("add"),
                    )
                    .output(protocol.clone()),
            )
            .combination(
                reading("edit-unset", "edit", &["file", "unset"], &["within", "schema"])

                    .about("Only remove values")
                    .output(protocol.clone()),
            ),
            1,
            Channels::Assigned,
            true,
        ))
        .command(
            with_addressing(
                CommandSpec::new(["unset"])
                    .about("Remove an entry. With --where, an empty PATH removes each matched row")
                    .arg(file_positional("file", "FILE", "Document"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer")),
                false,
            )
            .combination(
                reading("unset", "unset", &["file", "path"], &[]).output(protocol.clone()),
            ),
        );

    for command in super::text::commands(max_input_bytes_arg(), &protocol) {
        spec = spec.command(command);
    }
    for command in super::predicate::commands(&max_input_bytes_arg(), reading_document, reading) {
        spec = spec.command(command);
    }
    #[cfg(feature = "file")]
    for command in super::file::commands(&raw, &protocol) {
        spec = spec.command(command);
    }

    // The standard skill verbs bring the `skill` group with them; without
    // them, `skill validate` still needs its parent.
    #[cfg(feature = "skill-admin")]
    for command in agent_first_data::skill::skill_cli_commands(&BUNDLED_SKILL, &protocol) {
        spec = spec.command(command);
    }
    #[cfg(all(feature = "skill", not(feature = "skill-admin")))]
    {
        spec = spec.command(CommandSpec::new(["skill"]).about("Validate an Agent Skill"));
    }
    #[cfg(feature = "skill")]
    {
        spec = spec.command(
            CommandSpec::new(["skill", "validate"])
                .about("Validate an Agent Skill")
                .arg(file_positional(
                    "input",
                    "INPUT",
                    "SKILL.md file, directory, or - for stdin",
                ))
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("skill-validate")
                        .action("skill_validate")
                        .required(["input"])
                        .optional(["max_input_bytes"])
                        .output(protocol.clone()),
                ),
        );
    }

    spec = spec.command(crate::process::spec(&raw));
    #[cfg(feature = "file")]
    for command in crate::document::merge::commands(&raw) {
        spec = spec.command(command);
    }
    #[cfg(feature = "file")]
    for command in crate::batch::commands(&raw, &protocol) {
        spec = spec.command(command);
    }
    #[cfg(feature = "slug")]
    {
        spec = spec
            .command(
                CommandSpec::new(["slug"])
                    .about("Validate path segments. Generate with slug generate"),
            )
            .command(super::slug::generate_command(raw))
            .command(super::slug::validate_command(protocol));
    }
    for cmd in &mut spec.commands {
        let Some(action) = cmd.combinations.first().map(|c| c.action_id.as_str()) else {
            continue;
        };
        let editing = action == "edit";
        match action {
            "set" | "edit" | "add" | "unset" => mutation_guards(cmd, editing),
            "path" | "type" | "count" | "file_guard" | "file_hash" | "text_find" => allow_raw(cmd),
            "read" | "keys" | "paths" | "object" | "array" | "merge" | "file_list" | "run"
            | "slug_generate" | "query" | "summarize" | "text_lines" => export_options(cmd),
            _ => {}
        }
    }
    build_afdata_cli(spec)
}

#[cfg(test)]
mod cli_registry_tests {
    use super::build;
    use crate::command::action_handlers;

    #[test]
    fn every_registered_afdata_shape_round_trips() {
        let cli = build().unwrap();
        let fixtures = cli.synthetic_invocations();
        assert!(!fixtures.is_empty());
        for fixture in fixtures {
            let outcome = cli.resolve_from(fixture.argv).unwrap();
            let agent_first_data::cli::CliOutcome::Run(invocation) = outcome else {
                panic!("synthetic afdata fixture did not resolve to Run");
            };
            assert_eq!(invocation.combination_id(), fixture.combination_id);
        }
    }

    /// Every projection reads only what its combination declares, with the
    /// type it declares: strict reads panic on the read that is wrong.
    #[test]
    fn every_combination_projects_without_a_read_defect() {
        let cli = build().unwrap();
        let bound = cli.bind_actions(action_handlers()).unwrap();
        let results = bound.call_every_combination();
        assert!(!results.is_empty());
    }

    #[test]
    fn set_takes_exactly_one_value() {
        let cli = build().unwrap();
        let error = cli
            .resolve_from([
                "afdata",
                "set",
                "data.json",
                "/key",
                "visible",
                "--text-env",
                "VALUE_SECRET",
            ])
            .unwrap_err();
        assert_eq!(
            error.rule,
            agent_first_data::cli::CliErrorRule::UnregisteredCombination
        );
        assert!(!error.message.contains("VALUE_SECRET"));
    }

    #[test]
    fn raw_commands_reject_protocol_output_arguments() {
        let cli = build().unwrap();
        for (command, rest) in [
            ("read", &["data.json", "/key"][..]),
            ("paths", &["data.json"][..]),
            ("keys", &["data.json"][..]),
            ("file", &["guard", "/tmp"][..]),
        ] {
            let mut argv = vec!["afdata", command];
            argv.extend(rest);
            argv.extend(["--raw", "--output", "json"]);
            let error = cli.resolve_from(argv).unwrap_err();
            assert_eq!(
                error.rule,
                agent_first_data::cli::CliErrorRule::UnregisteredCombination
            );
        }
    }
}
