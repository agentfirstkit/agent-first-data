#[cfg(feature = "skill-admin")]
use super::skill::BUNDLED_SKILL;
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

const WRITABLE_INPUT_FORMATS: [&str; 9] = [
    "json",
    "toml",
    "yaml",
    "yml",
    "dotenv",
    "env",
    "ini",
    "toml-frontmatter",
    "yaml-frontmatter",
];

fn input_format_arg(read_only_formats: &[&'static str]) -> ArgSpec {
    ArgSpec::option_enum(
        "--input-format",
        WRITABLE_INPUT_FORMATS
            .into_iter()
            .chain(read_only_formats.iter().copied()),
    )
    .value_name("FORMAT")
    .about("Document format override")
}

/// `--slug-field` for a *read* command: it declares what a non-numeric path
/// segment means, so `identities.me.email` can name an element by its
/// `identity` instead of by a position that moves when the list is edited.
/// Without it such a segment is an error — afdata will not pick a field to
/// match on. (Markdown needs none: its value is a tree afdata built, so the
/// format states its own rule.)
fn read_slug_field_arg() -> ArgSpec {
    ArgSpec::option("--slug-field", "FIELD")
        .about("Field naming each element of an array on the path")
}

/// `--max-file-bytes`: the read budget for a document FILE. The default keeps
/// a stray path from pulling an arbitrary file into memory; a caller that
/// knows its document is larger states how much it means to read. The budget
/// covers stdin (`-`) as well: a stream is no more bounded than a file.
fn max_file_bytes_arg() -> ArgSpec {
    ArgSpec::option_i64("--max-file-bytes", "BYTES")
        .range(1, i64::MAX)
        .default_i64(MAX_FILE_BYTES as i64)
        .about("Largest document to read from a file or stdin, in bytes")
}

fn secret_name_arg() -> ArgSpec {
    ArgSpec::option("--secret-name", "FIELD")
        .repeatable()
        .about("Extra exact field name to redact")
}

pub(super) fn build() -> Result<agent_first_data::BuiltCliSpec, agent_first_data::CliSpecError> {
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
            CommandSpec::new(["lint"])
                .about("Check AFDATA contracts and suggest naming or value improvements")
                .arg(positional(
                    "input",
                    0,
                    "INPUT",
                    "Input file, or - for stdin",
                ))
                .arg(input_format_arg(&["plist"]))
                .arg(max_file_bytes_arg())
                .arg(ArgSpec::flag("--violations-only").about("Check contracts and skip advisory analysis"))
                .arg(ArgSpec::flag("--schema").about("Interpret schema property declarations in the input"))
                .combination(
                    Combination::new("lint")
                        .action("lint")
                        .required(["input"])
                        .optional(["input_format", "max_file_bytes", "violations_only", "schema"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["validate"])
                .about("Validate protocol-v1 events, an event stream, or a schema document")
                .arg(positional(
                    "input",
                    0,
                    "INPUT",
                    "Input file, or - for stdin",
                ))
                .arg(ArgSpec::flag("--strict").about("Enforce the strict protocol profile"))
                .arg(
                    ArgSpec::flag("--per-event")
                        .about("Validate values independently without stream lifecycle rules"),
                )
                .arg(max_file_bytes_arg())
                .arg(ArgSpec::option("--schema", "FILE").about("Validate using a local JSON Schema"))
                .combination(
                    Combination::new("validate")
                        .about("Recognize a schema document or validate protocol-v1 events")
                        .action("validate")
                        .required(["input"])
                        .optional(["strict", "per_event", "max_file_bytes"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("validate-schema")
                        .about("Select a local JSON Schema explicitly")
                        .action("validate")
                        .required(["input", "schema"])
                        .optional(["max_file_bytes"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["render"])
                .about("Render JSON or JSONL through AFDATA redaction and formatting")
                .reference_note("**Output:** Rendered input values or JSONL, without a `result` envelope. A single value has no final newline. Multi-value JSONL input produces newline-terminated values, separated by YAML document markers in YAML mode. Successful values follow `--output-to`; `split` writes them to stdout.")
                .arg(positional(
                    "input",
                    0,
                    "INPUT",
                    "Input file, or - for stdin",
                ))
                .arg(secret_name_arg())
                .arg(max_file_bytes_arg())
                .combination(
                    Combination::new("render")
                        .action("render")
                        .required(["input"])
                        .optional(["secret_name", "max_file_bytes"])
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
        .command(
            CommandSpec::new(["emit", "result"])
                .about("Emit a terminal result event")
                .arg(positional("message", 0, "MESSAGE", "Result message"))
                .arg(
                    ArgSpec::option_json("--json", "JSON")
                        .about("Structured result payload; redaction applies"),
                )
                .combination(
                    Combination::new("emit-result-json")
                        .about("Emit a structured JSON payload")
                        .action("emit_result_json")
                        .required(["json"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("emit-result")
                        .about("Emit a text message")
                        .action("emit_result")
                        .required(["message"])
                        .output(protocol.clone()),
                ),
        )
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
            CommandSpec::new(["get"])
                .about("Read a document or one value as an AFDATA result")
                .arg(positional(
                    "file",
                    0,
                    "FILE",
                    "Document file, or - for stdin (read as JSON unless --input-format is given)",
                ))
                .arg(positional("key", 1, "KEY", "Optional dot-path"))
                .arg(input_format_arg(&["markdown", "plist"]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .arg(secret_name_arg())
                .combination(
                    Combination::new("get-document")
                        .action("get")
                        .about("Read the entire document")
                        .required(["file"])
                        .optional(["input_format", "max_file_bytes", "secret_name"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("get-value")
                        .action("get")
                        .about("Read one value at KEY")
                        .required(["file", "key"])
                        .optional(["input_format", "max_file_bytes", "slug_field", "secret_name"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["value"])
                .about(
                    "Read one scalar as raw stdout bytes: exact bytes, no trailing newline; \
                     for one value per line use values",
                )
                .arg(positional(
                    "file",
                    0,
                    "FILE",
                    "Document file, or - for stdin (read as JSON unless --input-format is given)",
                ))
                .arg(positional("key", 1, "KEY", "Dot-path to one scalar"))
                .arg(ArgSpec::flag("--reveal-secret").about("Allow secret values and URL credentials"))
                .arg(ArgSpec::option("--default", "VALUE").about("Fallback when the path leads to no value (missing, through a scalar, or null)"))
                .arg(input_format_arg(&["markdown", "plist"]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .arg(secret_name_arg())
                .combination(
                    Combination::new("value")
                        .action("value")
                        .required(["file", "key"])
                        .optional([
                            "reveal_secret",
                            "default",
                            "input_format",
                            "max_file_bytes",
                            "slug_field",
                            "secret_name",
                        ])
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["values"])
                .about("Read many scalars as raw lines, from one parse of the document")
                .arg(positional(
                    "file",
                    0,
                    "FILE",
                    "Document file, or - for stdin (read as JSON unless --input-format is given)",
                ))
                .arg(
                    ArgSpec::positional("key", 1, "KEY")
                        .repeatable()
                        .about(
                            "Dot-path to one scalar; repeat for each value wanted. A `*` \
                             segment expands to every child in index or key order, so \
                             `items.*.name` yields one line per element; with --default a \
                             missing or null field gives an empty line and the line count \
                             stays aligned",
                        ),
                )
                .arg(ArgSpec::flag("--reveal-secret").about("Allow secret values and URL credentials"))
                .arg(ArgSpec::option("--default", "VALUE").about("Fallback when the path leads to no value (missing, through a scalar, or null)"))
                .arg(ArgSpec::flag("--missing-ok").about(
                    "A KEY whose `*` container, or any segment before it, is missing \
                     contributes no records; a missing leaf is still governed by --default",
                ))
                .arg(ArgSpec::flag("--null").about(
                    "Use NUL separators, so values containing newlines are framed intact",
                ))
                .arg(input_format_arg(&["markdown", "plist"]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .arg(secret_name_arg())
                .combination(
                    Combination::new("values")
                        .action("values")
                        .required(["file", "key"])
                        .optional([
                            "reveal_secret",
                            "default",
                            "missing_ok",
                            "null",
                            "input_format",
                            "max_file_bytes",
                            "slug_field",
                            "secret_name",
                        ])
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["json"])
                .about(
                    "Read a document or subtree as one line of compact JSON with a trailing \
                     newline, no envelope; secrets are redacted as in get",
                )
                .arg(positional(
                    "file",
                    0,
                    "FILE",
                    "Document file, or - for stdin (read as JSON unless --input-format is given)",
                ))
                .arg(positional("key", 1, "KEY", "Optional dot-path; omitted means the whole document"))
                .arg(ArgSpec::flag("--reveal-secret").about("Allow secret values and URL credentials"))
                .arg(ArgSpec::option("--default", "JSON").about(
                    "Fallback JSON text, printed as compact JSON, when the path leads to no value (missing, through a scalar, or null)",
                ))
                .arg(input_format_arg(&["markdown", "plist"]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .arg(secret_name_arg())
                .combination(
                    Combination::new("json-document")
                        .action("json")
                        .about("Read the entire document")
                        .required(["file"])
                        .optional([
                            "reveal_secret",
                            "input_format",
                            "max_file_bytes",
                            "secret_name",
                        ])
                        .output(raw.clone()),
                )
                .combination(
                    Combination::new("json-value")
                        .action("json")
                        .about("Read the subtree at KEY")
                        .required(["file", "key"])
                        .optional([
                            "reveal_secret",
                            "default",
                            "input_format",
                            "max_file_bytes",
                            "slug_field",
                            "secret_name",
                        ])
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["path"])
                .about(
                    "Join literal key segments into one dot-path, escaping backslash, `.` and \
                     `*`; raw stdout bytes with no trailing newline",
                )
                .arg(
                    ArgSpec::positional("segment", 0, "SEGMENT")
                        .repeatable()
                        .about("One literal key or index. Empty keys are allowed in a multi-segment path"),
                )
                .combination(
                    Combination::new("path")
                        .action("path")
                        .required(["segment"])
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["has"])
                .about(
                    "Print true or false, with no trailing newline, for whether KEY exists; \
                     null counts as present",
                )
                .arg(positional(
                    "file",
                    0,
                    "FILE",
                    "Document file, or - for stdin (read as JSON unless --input-format is given)",
                ))
                .arg(positional("key", 1, "KEY", "Dot-path to test"))
                .arg(input_format_arg(&["markdown", "plist"]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .combination(
                    Combination::new("has")
                        .action("has")
                        .required(["file", "key"])
                        .optional(["input_format", "max_file_bytes", "slug_field"])
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["count"])
                .about(
                    "Print how many direct children the container at KEY has, as a decimal \
                     integer with no trailing newline",
                )
                .arg(positional(
                    "file",
                    0,
                    "FILE",
                    "Document file, or - for stdin (read as JSON unless --input-format is given)",
                ))
                .arg(positional("key", 1, "KEY", "Optional dot-path to an object or array; omitted means the document root"))
                .arg(ArgSpec::flag("--missing-ok").about(
                    "Print 0 when the path leads to no container (missing, through a scalar, or null)",
                ))
                .arg(input_format_arg(&["markdown", "plist"]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .combination(
                    Combination::new("count-root")
                        .action("count")
                        .about("Count the document root's immediate children")
                        .required(["file"])
                        .optional(["input_format", "max_file_bytes"])
                        .output(raw.clone()),
                )
                .combination(
                    Combination::new("count-container")
                        .action("count")
                        .about("Count one addressed container's immediate children")
                        .required(["file", "key"])
                        .optional(["missing_ok", "input_format", "max_file_bytes", "slug_field"])
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["object"])
                .about(
                    "Build one JSON object from arguments, as one line of compact JSON with a \
                     trailing newline",
                )
                .arg(
                    ArgSpec::positional("fields", 0, "FIELD=VALUE")
                        .key_value()
                        .repeatable()
                        .about("String field; the key is literal and split at the first ="),
                )
                .arg(
                    ArgSpec::option("--json", "FIELD=JSON")
                        .key_value()
                        .repeatable()
                        .about("Field whose value is embedded JSON text (number, bool, null, array, object)"),
                )
                .combination(
                    Combination::new("object")
                        .action("object")
                        .optional(["fields", "json"])
                        .output(raw.clone()),
                ),
        )
        .command(
            CommandSpec::new(["array"])
                .about(
                    "Build one JSON array from arguments, as one line of compact JSON with a \
                     trailing newline",
                )
                .arg(
                    ArgSpec::positional("values", 0, "VALUE")
                        .repeatable()
                        .about("Element; a string unless --json is given"),
                )
                .arg(ArgSpec::flag("--json").about("Parse every VALUE as JSON text"))
                .combination(
                    Combination::new("array")
                        .action("array")
                        .optional(["values", "json"])
                        .output(raw.clone()),
                ),
        )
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
        .command(enumerate_command(
            "paths",
            "paths",
            "List each child's full dot-path as raw lines",
            &raw,
        ))
        .command(enumerate_command(
            "keys",
            "keys",
            "List child names as raw lines, without their parent path",
            &raw,
        ))
        .command(
            CommandSpec::new(["set"])
                .about("Set a value at a dot-path, creating missing object parents")
                .arg(positional("file", 0, "FILE", "Document file to mutate"))
                .arg(positional("key", 1, "KEY", "Dot-path to set"))
                .arg(positional("value", 2, "VALUE", "Value to write"))
                .arg(
                    ArgSpec::option_enum(
                        "--value-type",
                        ["string", "number", "bool", "null", "json"],
                    )
                    .value_name("TYPE")
                    .default("string")
                    .about("Exact VALUE type"),
                )
                .arg(
                    ArgSpec::option("--secret-from", "SOURCE")
                        .about("Read a secret string from stdin, prompt, fd:N, or env:VAR"),
                )
                .arg(input_format_arg(&[]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .combination(
                    Combination::new("set-value")
                        .action("set")
                        .about("Set one typed scalar or JSON value")
                        .fixed_one_of("value_type", ["string", "number", "bool", "json"])
                        .required(["file", "key", "value"])
                        .optional(["input_format", "max_file_bytes", "slug_field"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("set-null")
                        .action("set")
                        .about("Set the key to null; takes no VALUE")
                        .fixed("value_type", "null")
                        .required(["file", "key"])
                        .optional(["input_format", "max_file_bytes", "slug_field"])
                        .output(protocol.clone()),
                )
                .combination(
                    Combination::new("set-secret")
                        .action("set")
                        .about("Set the key from a secret source, never from argv")
                        .required(["file", "key", "secret_from"])
                        .optional(["input_format", "max_file_bytes", "slug_field"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["unset"])
                .about("Remove one document entry")
                .arg(positional("file", 0, "FILE", "Document file to mutate"))
                .arg(positional("key", 1, "KEY", "Dot-path to remove"))
                .arg(input_format_arg(&[]))
                .arg(max_file_bytes_arg())
                .arg(read_slug_field_arg())
                .combination(
                    Combination::new("unset")
                        .action("unset")
                        .required(["file", "key"])
                        .optional(["input_format", "max_file_bytes", "slug_field"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["add"])
                .about("Add an element to a keyed list")
                .arg(positional("file", 0, "FILE", "Document file to mutate"))
                .arg(positional("key", 1, "KEY", "Dot-path to the keyed list"))
                .arg(positional("slug", 2, "SLUG", "New element slug"))
                .arg(
                    ArgSpec::positional("fields", 3, "FIELD=VALUE")
                        .key_value()
                        .repeatable()
                        .about("Additional string fields"),
                )
                .arg(
                    ArgSpec::option("--slug-field", "FIELD")
                        .about("Field that identifies each list element"),
                )
                .arg(input_format_arg(&[]))
                .arg(max_file_bytes_arg())
                .combination(
                    Combination::new("add")
                        .action("add")
                        .required(["file", "key", "slug", "slug_field"])
                        .optional(["fields", "input_format", "max_file_bytes"])
                        .output(protocol.clone()),
                ),
        )
        .command(
            CommandSpec::new(["remove"])
                .about("Remove a keyed-list element by slug")
                .arg(positional("file", 0, "FILE", "Document file to mutate"))
                .arg(positional("key", 1, "KEY", "Dot-path to the keyed list"))
                .arg(positional("slug", 2, "SLUG", "Element slug"))
                .arg(
                    ArgSpec::option("--slug-field", "FIELD")
                        .about("Field that identifies each list element"),
                )
                .arg(input_format_arg(&[]))
                .arg(max_file_bytes_arg())
                .combination(
                    Combination::new("remove")
                        .action("remove")
                        .required(["file", "key", "slug", "slug_field"])
                        .optional(["input_format", "max_file_bytes"])
                        .output(protocol.clone()),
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
                .arg(max_file_bytes_arg())
                .combination(
                    Combination::new("skill-validate")
                        .action("skill_validate")
                        .required(["input"])
                        .optional(["max_file_bytes"])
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

fn enumerate_command(name: &str, action: &str, about: &str, output: &OutputSpec) -> CommandSpec {
    CommandSpec::new([name])
        .about(about)
        .arg(positional(
            "file",
            0,
            "FILE",
            "Document file, or - for stdin (read as JSON unless --input-format is given)",
        ))
        .arg(positional("key", 1, "KEY", "Optional container dot-path"))
        .arg(input_format_arg(&["markdown", "plist"]))
        .arg(max_file_bytes_arg())
        .arg(read_slug_field_arg())
        .arg(ArgSpec::flag("--missing-ok").about(
            "Print nothing and succeed when the path leads to no container (missing, through a scalar, or null)",
        ))
        .arg(ArgSpec::flag("--slugs").about(
            "When KEY is an array, list each element's --slug-field value instead of its index",
        ))
        .arg(ArgSpec::flag("--null").about("Use NUL separators"))
        .combination(
            Combination::new(format!("{name}-root"))
                .action(action)
                .about("List the document root's immediate children")
                .required(["file"])
                .optional(["input_format", "max_file_bytes", "null"])
                .output(output.clone()),
        )
        .combination(
            Combination::new(format!("{name}-container"))
                .action(action)
                .about("List one addressed container's immediate children")
                .required(["file", "key"])
                .optional([
                    "input_format",
                    "max_file_bytes",
                    "slug_field",
                    "missing_ok",
                    "null",
                ])
                .output(output.clone()),
        )
        .combination(
            Combination::new(format!("{name}-slugs"))
                .action(action)
                .about("List one addressed array's elements by their --slug-field value")
                .required(["file", "key", "slug_field", "slugs"])
                .optional(["input_format", "max_file_bytes", "missing_ok", "null"])
                .output(output.clone()),
        )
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
    fn set_conflicts_are_closed_world_errors() {
        let cli = build().unwrap();
        let error = cli
            .resolve_from([
                "afdata",
                "set",
                "data.json",
                "key",
                "visible",
                "--secret-from",
                "env:VALUE_SECRET",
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
            ("value", &["data.json", "key"][..]),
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
