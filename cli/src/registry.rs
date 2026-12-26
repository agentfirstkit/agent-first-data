#[cfg(feature = "skill-admin")]
use super::skill::BUNDLED_SKILL;
use crate::item::{self, Channels};
use crate::names::{NAMING, with_naming};
use crate::validate::CONTRACTS;
use agent_first_data::cli::{
    ArgSpec, BuiltCliSpec, CliSpec, CliSpecError, Combination, CommandSpec, OutputSpec,
    SourceChannel, SourcedArg, build_afdata_cli,
};
use agent_first_data::document::DEFAULT_MAX_BYTES;
use agent_first_data::document::Format as DocumentFormat;

fn protocol_output() -> OutputSpec {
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
fn format_names(keep: impl Fn(DocumentFormat) -> bool) -> Vec<&'static str> {
    DocumentFormat::compiled()
        .iter()
        .filter(|format| keep(**format))
        .map(|format| format.cli_name())
        .collect()
}

/// The formats read but never edited.
fn read_only_formats() -> Vec<&'static str> {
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
fn input_format_arg(read_only: impl IntoIterator<Item = &'static str>) -> ArgSpec {
    // Everything a command can edit, then what only this one reads.
    let mut formats = format_names(|format| !format.is_read_only());
    formats.extend(read_only);
    ArgSpec::option("--input-format", "FORMAT")
        .one_of(formats)
        .about("Document format override")
}

/// `--to`: the format of a newly written document.
fn to_arg() -> ArgSpec {
    ArgSpec::option("--to", "FORMAT")
        .one_of(writable_formats())
        .default("json")
        .about("Format to write; json is one compact line")
}

/// `--max-input-bytes`: what one call may read from everything outside argv,
/// documents, schemas, and value sources together.
fn max_input_bytes_arg() -> ArgSpec {
    ArgSpec::option("--max-input-bytes", "BYTES")
        .integer_in(1..=ArgSpec::MAX_INTEGER)
        .default_integer(DEFAULT_MAX_BYTES as i64)
        .about("Bytes this call may read from files, streams, and the environment together")
}

fn reveal_secret_arg() -> ArgSpec {
    ArgSpec::flag("--reveal-secret").about("Deliver protected values and URL credentials")
}

fn replace_arg() -> ArgSpec {
    ArgSpec::flag("--replace").about("Allow replacing a container with another kind of value")
}

/// The options every command that addresses a document takes.
const ADDRESSING: [&str; 4] = ["input_format", "max_input_bytes", "id_at", "id_field"];

fn with_addressing(command: CommandSpec, reading: bool) -> CommandSpec {
    let command = command
        .arg(input_format_arg(
            read_only_formats().into_iter().filter(|_| reading),
        ))
        .arg(max_input_bytes_arg());
    with_naming(command)
        .arg(
            ArgSpec::option("--id-at", "PATH")
                .repeatable()
                .about("Array whose elements PATH names by --id-field; - is any outer element"),
        )
        .arg(
            ArgSpec::option("--id-field", "FIELD")
                .repeatable()
                .about("The identifying field of the array --id-at names just before"),
        )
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
            .arg(ArgSpec::option("--trace", "JSON").json().about(
                "The event's trace: a JSON object of execution context, such as duration_ms",
            ))
            .arg(
                ArgSpec::flag("--timestamp-now")
                    .about("Record the current time as timestamp_epoch_ms in the trace, in place of one --trace gives"),
            ),
    )
    .arg(max_input_bytes_arg())
}

/// The payload members of an `emit KIND` beyond its own arguments: any number
/// of `--field NAME` and value pairs, spelled as `object` spells them.
fn with_event_fields(command: CommandSpec, combination: Combination) -> CommandSpec {
    with_items(
        with_event_options(command.arg(field_arg(
            "A literal payload member for the value that follows",
        )))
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

/// The registry `cli resolve` judges against.
fn resolve_spec() -> SourcedArg {
    SourcedArg::new("--spec", [SourceChannel::Argv, SourceChannel::File])
        .value_name("JSON")
        .about("The registry")
}

const RESOLVE_NOTE: &str = "For a program not written in Rust: it keeps one serialized registry \
and leaves parsing, matching, usage errors, and help to this command.\n\n\
A legal command line writes one JSON object with `outcome: \"run\"`, `command_path`, `action_id`, \
`combination_id`, `values` (defaults included), `argument_order` (one id per occurrence), and the \
`output` plan. `--help`, `--version`, and `--docs` write `outcome: \"text\"` with the `text` to \
print before exiting 0.\n\n\
With `--nul` the fields are `text`, format, destination, and the text; or `run`, format, \
destination, and action id, then `argument_order` as a count and that many ids, then every \
argument the command declares: its id, `one` or `many`, the number of values, and the values. An \
argument not given has no value, or `false` for a flag. Format and destination are empty for raw \
output. A registry that declares `file_sinks` needs the JSON form, as does a value that holds a \
NUL; without it the call exits 1 with `cli_unframeable`.\n\n\
A sourced operand arrives as the option that was typed, such as `token_secret_env` with a \
variable's name, and nothing is read. With `--read-sources` it arrives as `token_secret` with the \
value itself, read once the whole command line is known to be legal. A value that is not what the \
operand's name declares is a usage error, as it is on argv. A source that cannot be read exits 1 \
with `value_source_unreadable`, or for a file with the code of any file failure; pass the registry \
some other way than stdin when an operand may be read from there. Two operands that name stdin \
or one descriptor are a usage error, read or not.\n\n\
Values are written as given, secrets included: the caller already holds them, and needs them.\n\n\
A command line the registry refuses exits 2 with that program's own usage error on stderr. A \
registry that cannot be read or is not JSON exits 1 with the error any document gets, and one that \
`afdata validate --contract cli-spec` refuses exits 1 with `cli_spec_invalid` and the same \
`violations`: a member the schema does not know is an error, never ignored.";

const FILE_ABOUT: &str =
    "Document file, or - for stdin (read as JSON unless --input-format is given)";
const PATH_ABOUT: &str = "JSON Pointer such as /server/port; empty or omitted is the root";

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
    if extra.contains(&"nul") {
        command = command.arg(ArgSpec::flag("--nul").about("Use NUL separators"));
    }
    let optional: Vec<&str> = ["path"].iter().chain(extra).copied().collect();
    command
        .combination(
            reading(name, name, &["file"], &optional)
                .about("Answer for a container that must exist")
                .output(output.clone()),
        )
        .combination(
            reading(
                &format!("{name}-missing-ok"),
                name,
                &["file", "path", "missing_ok"],
                extra,
            )
            .about("Answer for a container that may be missing or null")
            .output(output.clone()),
        )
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
        .command(CommandSpec::root())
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
                .about("Validate a document, or every record of JSON Lines, against a contract or schema")
                .arg(file_positional("input", "INPUT", "Input file, or - for stdin"))
                .arg(input_format_arg(authored_read_only_formats()))
                .arg(max_input_bytes_arg())
                .arg(
                    ArgSpec::option("--contract", "TYPE")
                        .one_of(CONTRACTS)
                        .about(
                            "event: one protocol-v1 event; event-stream: all events of one invocation, \
                             as JSON Lines or one array; cli-spec: a cli-spec-v2 registry; \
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
                .about("Render a document or JSON Lines through AFDATA redaction and formatting")
                .reference_note("**Output:** The rendered input, without a `result` envelope. A document has no final newline. Each record of a JSON Lines input ends in one, however many there are, and YAML starts each with a document marker. `split` writes to stdout; `--output-to` moves it.")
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
        .command(CommandSpec::new(["cli"]).about("Run a cli-spec-v2 registry"))
        .command({
            let spec = resolve_spec();
            CommandSpec::new(["cli", "resolve"])
                .about("Judge a command line against a cli-spec-v2 registry")
                .reference_note(RESOLVE_NOTE)
                .arg(
                    ArgSpec::positional("arg", 0, "ARG")
                        .repeatable()
                        .about("The command line to judge, without the program name; put -- first"),
                )
                .sourced(&spec)
                .arg(
                    ArgSpec::flag("--nul")
                        .about("Write NUL-terminated fields for a shell instead of JSON"),
                )
                .arg(ArgSpec::flag("--read-sources").about(
                    "Read each sourced operand and report its value under the operand's own id",
                ))
                .arg(
                    ArgSpec::option("--default-output", "FORMAT")
                        .one_of(["json", "yaml", "plain"])
                        .about("Default --output of every shape that offers this format"),
                )
                .arg(
                    ArgSpec::option("--default-output-to", "DESTINATION")
                        .one_of(["split", "stdout", "stderr"])
                        .about("Default --output-to of every shape that offers this destination"),
                )
                .combination(
                    Combination::new("cli-resolve")
                        .action("cli_resolve")
                        .optional([
                            "arg",
                            "nul",
                            "read_sources",
                            "default_output",
                            "default_output_to",
                        ])
                        .group(spec.group().required())
                        .output(raw.clone()),
                )
        })
        .command(CommandSpec::new(["shell"]).about("Export the Bash authoring kit, or check Bash scripts"))
        .command(
            CommandSpec::new(["shell", "bash"])
                .about("Print the sourceable Bash authoring kit")
                .combination(
                    Combination::new("shell-bash")
                        .action("shell_bash")
                        .output(raw.clone()),
                ),
        )
        .command(crate::shell::command(max_input_bytes_arg(), &protocol))
        .command(
            reading_command("get", "Read a document or one value as a redacted AFDATA result")
                .arg(positional("path", 1, "PATH", PATH_ABOUT))
                .combination(reading("get", "get", &["file"], &["path"]).output(protocol.clone())),
        )
        .command(
            reading_command(
                "read",
                "Write a document or subtree as a new document, faithfully; refused if it \
                 holds protected data and --reveal-secret is absent",
            )
            .arg(positional("path", 1, "PATH", PATH_ABOUT))
            .arg(to_arg())
            .arg(reveal_secret_arg())
            .arg(
                ArgSpec::option("--default-json", "JSON")
                    .json()
                    .about("Value to write instead when PATH is missing or null"),
            )
            .combination(
                reading("read", "read", &["file"], &["path", "to", "reveal_secret"])
                    .about("Read the document or the value at PATH")
                    .output(raw.clone()),
            )
            .combination(
                reading(
                    "read-default",
                    "read",
                    &["file", "path", "default_json"],
                    &["to", "reveal_secret"],
                )
                .about("Read the value at PATH, or a default")
                .output(raw.clone()),
            ),
        )
        .command(
            reading_command(
                "value",
                "Write one scalar as raw bytes with no trailing newline; for one per line use \
                 values",
            )
            .arg(positional("path", 1, "PATH", "JSON Pointer to one scalar"))
            .arg(reveal_secret_arg())
            .arg(
                ArgSpec::option("--default-text", "TEXT")
                    .about("Text to write instead when PATH is missing or null"),
            )
            .combination(
                reading(
                    "value",
                    "value",
                    &["file", "path"],
                    &["reveal_secret", "default_text"],
                )
                .output(raw.clone()),
            ),
        )
        .command(
            reading_command("values", "Write many scalars as lines, from one parse of the document")
                .arg(
                    ArgSpec::positional("path", 1, "PATH")
                        .repeatable()
                        .about("JSON Pointer to one scalar; with --each, relative to each child"),
                )
                .arg(ArgSpec::option("--each", "PARENT").about(
                    "Take each child of the container at PARENT in order, writing every PATH under it",
                ))
                .arg(reveal_secret_arg())
                .arg(
                    ArgSpec::option("--default-text", "TEXT")
                        .about("Text for a PATH that is missing or null, keeping lines aligned"),
                )
                .arg(ArgSpec::flag("--missing-ok").about("Write nothing when PARENT is missing or null"))
                .arg(ArgSpec::flag("--nul").about(
                    "Use NUL separators, so values containing newlines are framed intact",
                ))
                .combination(
                    reading(
                        "values",
                        "values",
                        &["file", "path"],
                        &["reveal_secret", "default_text", "nul"],
                    )
                    .about("Read the named paths")
                    .output(raw.clone()),
                )
                .combination(
                    reading(
                        "values-each",
                        "values",
                        &["file", "path", "each"],
                        &["reveal_secret", "default_text", "nul", "missing_ok"],
                    )
                    .about("Read paths under each child of one container")
                    .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["path"])
                .about(
                    "Encode literal key segments as one JSON Pointer, with no trailing newline",
                )
                .arg(
                    ArgSpec::positional("segment", 0, "SEGMENT")
                        .repeatable()
                        .about("One literal key or index; none names the root"),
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
                "Print the JSON type of a document or addressed value, with no trailing newline",
            )
            .arg(positional("path", 1, "PATH", PATH_ABOUT))
            .combination(reading("type", "type", &["file"], &["path"]).output(raw.clone())),
        )
        .command(container_command(
            "count",
            "Print how many direct children a container has, with no trailing newline",
            &[],
            &raw,
        ))
        .command(with_items(
            with_naming(CommandSpec::new(["object"]))
                .about("Build one object from fields, each followed by its value")
                .arg(field_arg("A literal key for the value that follows"))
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
            "List each child's full JSON Pointer as lines",
            &["nul"],
            &raw,
        ))
        .command(container_command(
            "keys",
            "List child names as lines, without their parent path",
            &["nul"],
            &raw,
        ))
        .command(with_items(
            with_addressing(
                CommandSpec::new(["set"])
                    .about("Set one value at a path, creating missing object parents")
                    .arg(file_positional("file", "FILE", "Document file to change"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer to set")),
                false,
            )
            .arg(replace_arg())
            .combination(
                reading("set", "set", &["file", "path"], &["replace"])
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
                    .arg(file_positional("file", "FILE", "Document file to change"))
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
            with_addressing(
                CommandSpec::new(["edit"])
                    .about("Set, add and unset several values in one atomic write")
                    .arg(file_positional("file", "FILE", "Document file to change")),
                false,
            )
            .arg(
                ArgSpec::option("--set", "PATH")
                    .repeatable()
                    .about("JSON Pointer to set to the value that follows"),
            )
            .arg(
                ArgSpec::option("--add", "PATH")
                    .repeatable()
                    .about("JSON Pointer to the array that the value that follows is appended to"),
            )
            .arg(
                ArgSpec::option("--unset", "PATH")
                    .repeatable()
                    .about("JSON Pointer to remove"),
            )
            .arg(replace_arg())
            .reference_note(
                "Edits run in command-line order, each on what the ones before it left. If one is \
                 refused, the file keeps its original bytes and the error names that edit's path.",
            )
            .combination(
                reading("edit", "edit", &["file"], &["replace", "unset"])
                    .about("Set and append values, and remove others")
                    .group(
                        item::group(Channels::Assigned)
                            .required()
                            .repeatable()
                            .keyed_by("set")
                            .keyed_by("add"),
                    )
                    .output(protocol.clone()),
            )
            .combination(
                reading("edit-unset", "edit", &["file", "unset"], &[])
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
                    .about("Remove one key, index, or identified element")
                    .arg(file_positional("file", "FILE", "Document file to change"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer to remove")),
                false,
            )
            .combination(
                reading("unset", "unset", &["file", "path"], &[]).output(protocol.clone()),
            ),
        );

    for command in super::text::commands(max_input_bytes_arg(), &protocol) {
        spec = spec.command(command);
    }
    for command in super::predicate::commands(
        &max_input_bytes_arg(),
        reading_document,
        reading,
        &reveal_secret_arg(),
    ) {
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

    #[cfg(feature = "slug")]
    {
        spec = spec
            .command(CommandSpec::new(["slug"]).about("Generate and validate slug path segments"))
            .command(super::slug::generate_command(raw))
            .command(super::slug::validate_command(protocol));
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
            ("value", &["data.json", "/key"][..]),
            ("paths", &["data.json"][..]),
            ("keys", &["data.json"][..]),
            ("file", &["guard", "/tmp"][..]),
        ] {
            let mut argv = vec!["afdata", command];
            argv.extend(rest);
            argv.extend(["--output", "json"]);
            let error = cli.resolve_from(argv).unwrap_err();
            assert_eq!(
                error.rule,
                agent_first_data::cli::CliErrorRule::UnregisteredCombination
            );
        }
    }
}
