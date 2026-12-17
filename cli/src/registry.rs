#[cfg(feature = "skill-admin")]
use super::skill::BUNDLED_SKILL;
use crate::item::{self, Channels};
use agent_first_data::document::Format as DocumentFormat;
use agent_first_data::value_source::MAX_FILE_BYTES;
use agent_first_data::{ArgSpec, CliSpec, Combination, CommandSpec, OutputSpec, build_afdata_cli};

fn protocol_output() -> OutputSpec {
    OutputSpec::protocol_finite(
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

/// The canonical names of the compiled formats that pass `keep`.
fn format_names(keep: impl Fn(DocumentFormat) -> bool) -> Vec<&'static str> {
    DocumentFormat::compiled()
        .iter()
        .filter(|format| keep(**format))
        .map(|format| format.cli_name())
        .collect()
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
    ArgSpec::option_enum("--input-format", formats)
        .value_name("FORMAT")
        .about("Document format override")
}

/// `--to`: the format of a newly written document.
fn to_arg() -> ArgSpec {
    ArgSpec::option_enum("--to", writable_formats())
        .value_name("FORMAT")
        .default("json")
        .about("Format to write; json is one compact line")
}

/// `--max-input-bytes`: what one call may read from everything outside argv,
/// documents, schemas, and value sources together.
fn max_input_bytes_arg() -> ArgSpec {
    ArgSpec::option_i64("--max-input-bytes", "BYTES")
        .range(1, i64::MAX)
        .default_i64(MAX_FILE_BYTES as i64)
        .about("Bytes this call may read from files, streams, and the environment together")
}

fn secret_name_arg() -> ArgSpec {
    ArgSpec::option("--secret-name", "FIELD")
        .repeatable()
        .about("Extra exact field name to protect")
}

fn reveal_secret_arg() -> ArgSpec {
    ArgSpec::flag("--reveal-secret").about("Deliver protected values and URL credentials")
}

/// The options every command that addresses a document takes.
const ADDRESSING: [&str; 5] = [
    "input_format",
    "max_input_bytes",
    "secret_name",
    "id_at",
    "id_field",
];

fn with_addressing(command: CommandSpec, reading: bool) -> CommandSpec {
    let read_only = [
        ("markdown", cfg!(feature = "markdown")),
        ("plist", cfg!(feature = "plist")),
    ]
    .into_iter()
    .filter_map(move |(name, compiled)| (reading && compiled).then_some(name));
    command
        .arg(input_format_arg(read_only))
        .arg(max_input_bytes_arg())
        .arg(secret_name_arg())
        .arg(
            ArgSpec::option("--id-at", "PATH")
                .repeatable()
                .about("An array whose elements --id-field identifies; PATH then names them"),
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

const FILE_ABOUT: &str =
    "Document file, or - for stdin (read as JSON unless --input-format is given)";
const PATH_ABOUT: &str = "JSON Pointer such as /server/port; empty or omitted is the root";

fn reading_command(name: &str, about: &str) -> CommandSpec {
    with_addressing(
        CommandSpec::new([name])
            .about(about)
            .arg(positional("file", 0, "FILE", FILE_ABOUT)),
        true,
    )
}

/// A combination over `required` plus the addressing options and `optional`.
fn reading(id: &str, action: &str, required: &[&str], optional: &[&str]) -> Combination {
    Combination::new(id)
        .action(action)
        .required(required.iter().copied())
        .optional(ADDRESSING.iter().chain(optional).copied())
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
    if extra.contains(&"null") {
        command = command.arg(ArgSpec::flag("--null").about("Use NUL separators"));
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

pub(super) fn build() -> Result<agent_first_data::BuiltCliSpec, agent_first_data::CliSpecError> {
    let protocol = protocol_output();
    let raw = raw_output();
    // Only the feature-gated groups below add to it.
    #[allow(unused_mut)]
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
            CommandSpec::new(["lint"])
                .about("Check AFDATA contracts and suggest naming or value improvements")
                .arg(positional("input", 0, "INPUT", "Input file, or - for stdin"))
                // Markdown's field names are afdata's own, so there is nothing
                // to judge in them.
                .arg(input_format_arg(cfg!(feature = "plist").then_some("plist")))
                .arg(max_input_bytes_arg())
                .arg(ArgSpec::flag("--violations-only").about("Check contracts and skip advisory analysis"))
                .arg(ArgSpec::flag("--schema-document").about("Interpret schema property declarations in the input"))
                .combination(
                    Combination::new("lint")
                        .action("lint")
                        .required(["input"])
                        .optional(["input_format", "max_input_bytes", "violations_only", "schema_document"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["validate"])
                .about("Validate a protocol-v1 event stream, or a document against a contract or schema")
                .arg(positional("input", 0, "INPUT", "Input file, or - for stdin"))
                .arg(ArgSpec::flag("--strict").about("Enforce the strict protocol profile"))
                .arg(
                    ArgSpec::flag("--per-event")
                        .about("Validate values independently without stream lifecycle rules"),
                )
                .arg(max_input_bytes_arg())
                .arg(
                    ArgSpec::option_enum("--contract", ["cli-spec", "cli-help"])
                        .value_name("TYPE")
                        .about("Validate a built-in AFDATA document type"),
                )
                .arg(ArgSpec::option("--schema", "FILE").about("Validate using a local JSON Schema"))
                .combination(
                    Combination::new("validate")
                        .about("Validate protocol-v1 events")
                        .action("validate")
                        .required(["input"])
                        .optional(["strict", "per_event", "max_input_bytes"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("validate-contract")
                        .about("Validate a built-in document type")
                        .action("validate")
                        .required(["input", "contract"])
                        .optional(["max_input_bytes"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("validate-schema")
                        .about("Validate against a local JSON Schema")
                        .action("validate")
                        .required(["input", "schema"])
                        .optional(["max_input_bytes"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["render"])
                .about("Render JSON or JSONL through AFDATA redaction and formatting")
                .reference_note("**Output:** Rendered input values or JSONL, without a `result` envelope. A single value has no final newline. Multi-value JSONL input produces newline-terminated values, separated by YAML document markers in YAML mode. Successful values follow `--output-to`; `split` writes them to stdout.")
                .arg(positional("input", 0, "INPUT", "Input file, or - for stdin"))
                .arg(secret_name_arg())
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("render")
                        .action("render")
                        .required(["input"])
                        .optional(["secret_name", "max_input_bytes"])
                        .output(protocol.clone()),
                ),
        )
        .command(CommandSpec::new(["emit"]).about("Emit one AFDATA event"))
        .command(
            CommandSpec::new(["emit", "log"])
                .about("Emit a diagnostic log event")
                .arg(
                    ArgSpec::positional_enum(
                        "level",
                        0,
                        "LEVEL",
                        ["debug", "info", "warn", "error"],
                    )
                    .about("debug, info, warn, or error"),
                )
                .arg(positional(
                    "message",
                    1,
                    "MESSAGE",
                    "Human-readable message",
                ))
                .combination(
                    Combination::new("emit-log")
                        .action("emit_log")
                        .required(["level", "message"])
                        .output(protocol.clone()),
                ),
        )
        .command(with_items(
            CommandSpec::new(["emit", "result"])
                .about("Emit a terminal result event carrying one value")
                .arg(secret_name_arg())
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("emit-result")
                        .action("emit_result")
                        .optional(["secret_name", "max_input_bytes"])
                        .group(item::group(Channels::Open).required())
                        .output(protocol.clone()),
                ),
            0,
            Channels::Open,
            false,
        ))
        .command(
            CommandSpec::new(["emit", "error"])
                .about("Emit a terminal error event")
                .arg(positional("code", 0, "CODE", "Stable error code"))
                .arg(positional("message", 1, "MESSAGE", "Error message"))
                .arg(ArgSpec::option("--hint", "HINT").about("Suggested corrective action"))
                .arg(ArgSpec::flag("--retryable").about("Mark the failure safe to retry"))
                .combination(
                    Combination::new("emit-error")
                        .action("emit_error")
                        .required(["code", "message"])
                        .optional(["hint", "retryable"])
                        .output(protocol.clone()),
                ),
        )
        .command(CommandSpec::new(["shell"]).about("Export a shell authoring kit"))
        .command(
            CommandSpec::new(["shell", "bash"])
                .about("Print the sourceable Bash authoring kit")
                .combination(
                    Combination::new("shell-bash")
                        .action("shell_bash")
                        .output(raw.clone()),
                ),
        )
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
                ArgSpec::option_json("--default", "JSON")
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
                    &["file", "path", "default"],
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
                    "Read every PATH under each child of the container at PARENT",
                ))
                .arg(reveal_secret_arg())
                .arg(
                    ArgSpec::option("--default-text", "TEXT")
                        .about("Text for a PATH that is missing or null, keeping lines aligned"),
                )
                .arg(ArgSpec::flag("--missing-ok").about("Write nothing when PARENT is missing or null"))
                .arg(ArgSpec::flag("--null").about(
                    "Use NUL separators, so values containing newlines are framed intact",
                ))
                .combination(
                    reading(
                        "values",
                        "values",
                        &["file", "path"],
                        &["reveal_secret", "default_text", "null"],
                    )
                    .about("Read the named paths")
                    .output(raw.clone()),
                )
                .combination(
                    reading(
                        "values-each",
                        "values",
                        &["file", "path", "each"],
                        &["reveal_secret", "default_text", "null", "missing_ok"],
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
        .command(
            reading_command(
                "has",
                "Print true or false, with no trailing newline, for whether PATH exists; null \
                 counts as present",
            )
            .arg(positional("path", 1, "PATH", PATH_ABOUT))
            .combination(reading("has", "has", &["file", "path"], &[]).output(raw.clone())),
        )
        .command(container_command(
            "count",
            "Print how many direct children a container has, with no trailing newline",
            &[],
            &raw,
        ))
        .command(with_items(
            CommandSpec::new(["object"])
                .about("Build one object from fields, each followed by its value")
                .arg(
                    ArgSpec::option("--field", "NAME")
                        .repeatable()
                        .about("A literal key for the value that follows"),
                )
                .arg(to_arg())
                .arg(reveal_secret_arg())
                .arg(secret_name_arg())
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("object")
                        .action("object")
                        .optional(["to", "reveal_secret", "secret_name", "max_input_bytes"])
                        .group(item::group(Channels::Open).repeatable().keyed_by("field"))
                        .output(raw.clone()),
                ),
            0,
            Channels::Open,
            true,
        ))
        .command(with_items(
            CommandSpec::new(["array"])
                .about("Build one array from values, in argument order")
                .arg(to_arg())
                .arg(reveal_secret_arg())
                .arg(secret_name_arg())
                .arg(max_input_bytes_arg())
                .combination(
                    Combination::new("array")
                        .action("array")
                        .optional(["to", "reveal_secret", "secret_name", "max_input_bytes"])
                        .group(item::group(Channels::Open).repeatable())
                        .output(raw.clone()),
                ),
            0,
            Channels::Open,
            true,
        ))
        .command(
            CommandSpec::new(["guard"])
                .about(
                    "Validate a value against a destructive-verb operand type and print its \
                     normalized absolute path as raw stdout bytes",
                )
                .arg(
                    ArgSpec::positional_enum("type", 0, "TYPE", ["path", "tmp_path", "cwd_path"])
                        .about(
                            "path: no containment beyond the shared reject set; tmp_path: must \
                             sit strictly under the system temp area; cwd_path: must sit \
                             strictly under the current directory",
                        ),
                )
                .arg(positional(
                    "value",
                    1,
                    "VALUE",
                    "Value to validate, e.g. the contents of a shell variable",
                ))
                .arg(ArgSpec::option("--under", "ROOT").about(
                    "Additional containment root VALUE must sit strictly under, for a target \
                     anchored to a directory the caller knows and the TYPE vocabulary cannot \
                     name",
                ))
                .combination(
                    Combination::new("guard")
                        .action("guard")
                        .required(["type", "value"])
                        .optional(["under"])
                        .output(raw.clone()),
                ),
        )
        .command(container_command(
            "paths",
            "List each child's full JSON Pointer as lines",
            &["null"],
            &raw,
        ))
        .command(container_command(
            "keys",
            "List child names as lines, without their parent path",
            &["null"],
            &raw,
        ))
        .command(with_items(
            with_addressing(
                CommandSpec::new(["set"])
                    .about("Set one value at a path, creating missing object parents")
                    .arg(positional("file", 0, "FILE", "Document file to change"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer to set")),
                false,
            )
            .arg(ArgSpec::flag("--replace").about(
                "Allow putting a different kind of value where a container is",
            ))
            .combination(
                reading("set", "set", &["file", "path"], &["replace"])
                    .group(item::group(Channels::Protected).required())
                    .output(protocol.clone()),
            ),
            2,
            Channels::Protected,
            false,
        ))
        .command(with_items(
            with_addressing(
                CommandSpec::new(["add"])
                    .about("Append one value to an existing array")
                    .arg(positional("file", 0, "FILE", "Document file to change"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer to the array")),
                false,
            )
            .combination(
                reading("add", "add", &["file", "path"], &[])
                    .group(item::group(Channels::Open).required())
                    .output(protocol.clone()),
            ),
            2,
            Channels::Open,
            false,
        ))
        .command(
            with_addressing(
                CommandSpec::new(["unset"])
                    .about("Remove one key, index, or identified element")
                    .arg(positional("file", 0, "FILE", "Document file to change"))
                    .arg(positional("path", 1, "PATH", "JSON Pointer to remove")),
                false,
            )
            .combination(
                reading("unset", "unset", &["file", "path"], &[]).output(protocol.clone()),
            ),
        );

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
                .arg(positional(
                    "input",
                    0,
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
            .command(super::slug::generate_command(protocol.clone()))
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
            let agent_first_data::CliOutcome::Run(invocation) = outcome else {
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
            agent_first_data::CliErrorRule::UnregisteredCombination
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
            ("guard", &["path", "/tmp"][..]),
        ] {
            let mut argv = vec!["afdata", command];
            argv.extend(rest);
            argv.extend(["--output", "json"]);
            let error = cli.resolve_from(argv).unwrap_err();
            assert_eq!(
                error.rule,
                agent_first_data::CliErrorRule::UnregisteredCombination
            );
        }
    }
}
