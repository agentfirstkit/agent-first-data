#![allow(clippy::print_stdout, clippy::print_stderr)]

mod advisories;
mod guard;
#[path = "../../rust/src/lint_input.rs"]
mod lint_input;
#[path = "../../rust/src/suffix.rs"]
mod suffix;

use agent_first_data::document::{
    Addressing, ArrayRule, BareOverwrite, Document, DocumentError, DocumentFile,
    Format as DocumentFormat, MatchKind, MissingContainer, SymlinkPolicy, Value as DocumentValue,
    ValueType, expand_path_pattern, get_path, guard_bare_overwrite, join_path, locate,
    locate_with_route, parse_path, read_capped_file, value_from_type,
};
use agent_first_data::value_source::MAX_FILE_BYTES;
use agent_first_data::{
    ArgSpec, CliHandler, CliMain, CliSpec, CliStop, Combination, CommandSpec, ErrorBuilder, Event,
    LintOptions, OutputFormat, OutputOptions, OutputSpec, PlainStyle, ProcessEmitter,
    ProtocolViolation, Redactor, ResolvedInvocation, SourceScheme, SourceSet, ValueSource,
    build_afdata_cli, build_cli_error, cli_invocation_invalid_event, json_error, json_log,
    json_result, lint_value as lint_serialized_value, render, validate_protocol_event,
    validate_protocol_stream,
};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

enum ParsedInput {
    Single(Value),
    Lines(Vec<Value>),
}

struct ParseError {
    code: &'static str,
    message: String,
    hint: Option<String>,
    line: Option<usize>,
}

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

/// Every format a document can be *read* as.
fn input_format_arg() -> ArgSpec {
    ArgSpec::option_enum(
        "--input-format",
        [
            "json",
            "toml",
            "yaml",
            "yml",
            "dotenv",
            "env",
            "ini",
            "toml-frontmatter",
            "yaml-frontmatter",
            "markdown",
            "plist",
        ],
    )
    .value_name("FORMAT")
    .about("Document format override")
}

/// The same, minus `markdown` and `plist`: the formats whose value tree the
/// document's author actually wrote and that afdata can write back.
///
/// A plist is read-only for a different reason than Markdown: its value is the
/// author's, but afdata has no source-preserving XML writer, so a mutating verb
/// refuses `plist` at argv time like it refuses `markdown`.
///
/// Markdown's tree is one afdata synthesizes — `type`, `text`, `level`,
/// `blocks` are afdata's field names over prose, not the author's data — and
/// two kinds of verb depend on that not being so. A mutating verb has nothing
/// to write back through and answers `document_unsupported_operation`; `lint`
/// judges field names against the naming convention and would be judging
/// afdata's own. Offering the value anyway makes `--help` and `docs/cli.md`
/// advertise a combination that cannot mean anything — an argv grammar that
/// accepts what the runtime always refuses is a worse answer than refusing it
/// at parse time.
fn authored_input_format_arg() -> ArgSpec {
    ArgSpec::option_enum(
        "--input-format",
        [
            "json",
            "toml",
            "yaml",
            "yml",
            "dotenv",
            "env",
            "ini",
            "toml-frontmatter",
            "yaml-frontmatter",
        ],
    )
    .value_name("FORMAT")
    .about("Document format override")
}

/// `lint` reads a document and never writes it, so it accepts `plist` on top of
/// the authored formats; Markdown stays out for the reason given above.
fn lint_input_format_arg() -> ArgSpec {
    ArgSpec::option_enum(
        "--input-format",
        [
            "json",
            "toml",
            "yaml",
            "yml",
            "dotenv",
            "env",
            "ini",
            "toml-frontmatter",
            "yaml-frontmatter",
            "plist",
        ],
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

fn afdata_cli_spec() -> Result<agent_first_data::BuiltCliSpec, agent_first_data::CliSpecError> {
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
                .arg(lint_input_format_arg())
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
                .about("Validate protocol-v1 events or a finite event stream")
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
                .combination(
                    Combination::new("validate")
                        .action("validate")
                        .required(["input"])
                        .optional(["strict", "per_event", "max_file_bytes"])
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
                .arg(input_format_arg())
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
                .arg(input_format_arg())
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
                .arg(input_format_arg())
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
                .arg(input_format_arg())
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
                .arg(input_format_arg())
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
                .arg(input_format_arg())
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
                .arg(authored_input_format_arg())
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
                .arg(authored_input_format_arg())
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
                .arg(authored_input_format_arg())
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
                .arg(authored_input_format_arg())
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
    for command in agent_first_data::skill::skill_cli_commands(&SKILL_SPEC, &protocol) {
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
        .arg(input_format_arg())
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

/// The skill `afdata skill install` ships.
#[cfg(feature = "skill-admin")]
const SKILL_SPEC: agent_first_data::skill::SkillSpec = agent_first_data::skill::SkillSpec {
    name: "agent-first-data",
    source: include_str!("../../skills/agent-first-data/SKILL.md"),
    title: "Agent-First Data",
    marker_slug: "afdata",
    // SKILL.md points agents at these bundled references, so they must install
    // alongside it. Keep this list in step with skills/agent-first-data/references/
    // — the package smoke installs to a temp dir and asserts the whole tree lands.
    assets: &[
        agent_first_data::skill::SkillAsset {
            path: "references/bash.md",
            contents: include_str!("../../skills/agent-first-data/references/bash.md"),
        },
        agent_first_data::skill::SkillAsset {
            path: "references/cli-protocol.md",
            contents: include_str!("../../skills/agent-first-data/references/cli-protocol.md"),
        },
        agent_first_data::skill::SkillAsset {
            path: "references/documents.md",
            contents: include_str!("../../skills/agent-first-data/references/documents.md"),
        },
        agent_first_data::skill::SkillAsset {
            path: "references/naming-output.md",
            contents: include_str!("../../skills/agent-first-data/references/naming-output.md"),
        },
        agent_first_data::skill::SkillAsset {
            path: "references/registry.json",
            contents: include_str!("../../skills/agent-first-data/references/registry.json"),
        },
        agent_first_data::skill::SkillAsset {
            path: "references/protocol-v1.schema.json",
            contents: include_str!(
                "../../skills/agent-first-data/references/protocol-v1.schema.json"
            ),
        },
        agent_first_data::skill::SkillAsset {
            path: "references/cli-help-v2.schema.json",
            contents: include_str!(
                "../../skills/agent-first-data/references/cli-help-v2.schema.json"
            ),
        },
        agent_first_data::skill::SkillAsset {
            path: "references/cli-spec-v1.schema.json",
            contents: include_str!(
                "../../skills/agent-first-data/references/cli-spec-v1.schema.json"
            ),
        },
    ],
};

fn main() -> ExitCode {
    CliMain::new(afdata_cli_spec(), |_| action_handlers()).run(std::env::args_os(), execute)
}

/// Every action the registry declares, each with the projection that reads its
/// invocation into a [`Command`].
fn action_handlers() -> Vec<(&'static str, CliHandler<Command>)> {
    #[allow(unused_mut)]
    let mut handlers: Vec<(&'static str, CliHandler<Command>)> = vec![
        ("lint", project_lint),
        ("validate", project_validate),
        ("render", project_render),
        ("emit_log", project_emit_log),
        ("emit_result", project_emit_result),
        ("emit_result_json", project_emit_result_json),
        ("emit_error", project_emit_error),
        ("shell_bash", |_| Ok(Command::ShellBash)),
        ("get", project_get),
        ("value", project_value),
        ("values", project_values),
        ("guard", project_guard),
        ("json", project_json),
        ("has", project_has),
        ("count", project_count),
        ("path", project_path),
        ("object", project_object),
        ("array", project_array),
        ("paths", project_enumerate),
        ("keys", project_enumerate),
        ("set", project_set),
        ("unset", project_unset),
        ("add", project_add),
        ("remove", project_remove),
    ];
    #[cfg(feature = "skill")]
    handlers.push(("skill_validate", |invocation| {
        Ok(Command::SkillValidate {
            input: PathBuf::from(invocation.text("input")?),
            max_bytes: read_max_bytes(invocation)?,
        })
    }));
    #[cfg(feature = "skill-admin")]
    handlers.extend(
        agent_first_data::skill::SKILL_CLI_ACTIONS
            .map(|action| (action, project_skill_admin as CliHandler<Command>)),
    );
    handlers
}

/// What one resolved call asks afdata to do.
///
/// A projection reads the invocation into this before any output sink opens,
/// so an argument the registry's types cannot judge — an empty message, a
/// repeated field — is refused without leaving a redirect file behind.
enum Command {
    Lint {
        input: PathBuf,
        input_format: Option<DocumentFormat>,
        schema: bool,
        violations_only: bool,
        max_bytes: u64,
    },
    Validate {
        input: PathBuf,
        max_bytes: u64,
        strict: bool,
        per_event: bool,
    },
    Render {
        input: PathBuf,
        max_bytes: u64,
        secret_names: Vec<String>,
    },
    /// `emit`: the event is the whole command.
    Emit {
        event: Event,
        exit_code: u8,
    },
    ShellBash,
    #[cfg(feature = "skill")]
    SkillValidate {
        input: PathBuf,
        max_bytes: u64,
    },
    #[cfg(feature = "skill-admin")]
    SkillAdmin(agent_first_data::skill::SkillCliRequest),
    /// `path`/`object`/`array`: bytes computed from argv alone.
    Raw(Vec<u8>),
    Guard {
        guard_type: guard::GuardType,
        value: String,
        under: Option<String>,
    },
    Get {
        file: PathBuf,
        key: Option<String>,
        ctx: DocumentContext,
    },
    Value {
        file: PathBuf,
        key: String,
        reveal_secret: bool,
        default: Option<String>,
        ctx: DocumentContext,
    },
    Values {
        file: PathBuf,
        keys: Vec<String>,
        reveal_secret: bool,
        default: Option<String>,
        missing_ok: bool,
        null_separated: bool,
        ctx: DocumentContext,
    },
    Json {
        file: PathBuf,
        key: Option<String>,
        reveal_secret: bool,
        default: Option<Value>,
        ctx: DocumentContext,
    },
    Has {
        file: PathBuf,
        key: String,
        ctx: DocumentContext,
    },
    Count {
        file: PathBuf,
        key: Option<String>,
        missing_ok: bool,
        ctx: DocumentContext,
    },
    Enumerate {
        file: PathBuf,
        key: Option<String>,
        missing_ok: bool,
        null_separated: bool,
        mode: EnumerateMode,
        ctx: DocumentContext,
    },
    Set {
        file: PathBuf,
        key: String,
        value: SetValue,
        ctx: DocumentContext,
    },
    Unset {
        file: PathBuf,
        key: String,
        ctx: DocumentContext,
    },
    Add {
        file: PathBuf,
        key: String,
        slug: String,
        slug_field: String,
        fields: Vec<(String, DocumentValue)>,
        ctx: DocumentContext,
    },
    Remove {
        file: PathBuf,
        key: String,
        slug: String,
        slug_field: String,
        ctx: DocumentContext,
    },
}

/// What `set` writes.
enum SetValue {
    /// A bare VALUE: always a string, and guarded against overwriting
    /// anything that is not already one.
    Bare(String),
    /// An explicit `--value-type`, already applied to its VALUE: a malformed
    /// one is an argument error and never reaches the target.
    Typed(DocumentValue),
    /// A `--secret-from` source, classified but not yet read.
    Secret(ValueSource),
}

fn execute(
    command: Command,
    _invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    Ok(match command {
        Command::Lint {
            input,
            input_format,
            schema,
            violations_only,
            max_bytes,
        } => run_lint(
            &input,
            input_format,
            schema,
            violations_only,
            max_bytes,
            emitter,
        ),
        Command::Validate {
            input,
            strict,
            per_event,
            max_bytes,
        } => run_validate(&input, strict, per_event, max_bytes, emitter),
        Command::Render {
            input,
            secret_names,
            max_bytes,
        } => run_render(&input, &secret_names, max_bytes, emitter),
        Command::Emit { event, exit_code } => emitter.finish(event, exit_code),
        Command::ShellBash => {
            const BASH_SOURCE: &str = include_str!("../../bash/afdata.sh");
            write_raw(emitter, BASH_SOURCE.as_bytes())
        }
        #[cfg(feature = "skill")]
        Command::SkillValidate { input, max_bytes } => {
            run_skill_validate(&input, max_bytes, emitter)
        }
        #[cfg(feature = "skill-admin")]
        Command::SkillAdmin(request) => request.run(&SKILL_SPEC, emitter),
        Command::Raw(bytes) => write_raw(emitter, &bytes),
        Command::Guard {
            guard_type,
            value,
            under,
        } => finish_guard(
            guard::guard_from_environment(guard_type, &value, under.as_deref()),
            emitter,
        ),
        Command::Get { file, key, ctx } => {
            let result = compute_get(&file, key.as_deref(), &ctx);
            emitter.set_options(document_output_options(&ctx));
            let result = result.and_then(|payload| {
                emitter.finish_document_result(payload).map_err(|error| {
                    let error = match error {
                        DocumentError::NonFiniteNumber { path } => {
                            let path = path.strip_prefix("value.").unwrap_or("");
                            DocumentError::NonFiniteNumber {
                                path: document_relative_path(key.as_deref(), path),
                            }
                        }
                        error => error,
                    };
                    CliDocError::from(error)
                })
            });
            match result {
                Ok(code) => code,
                Err(error) => {
                    let (event, code) = document_error_event(&error);
                    emitter.finish(event, code)
                }
            }
        }
        Command::Value {
            file,
            key,
            reveal_secret,
            default,
            ctx,
        } => finish_raw(
            compute_value(&file, &key, reveal_secret, default.as_deref(), &ctx),
            &ctx,
            emitter,
        ),
        Command::Values {
            file,
            keys,
            reveal_secret,
            default,
            missing_ok,
            null_separated,
            ctx,
        } => finish_raw(
            compute_values(
                &file,
                &keys,
                reveal_secret,
                default.as_deref(),
                missing_ok,
                null_separated,
                &ctx,
            ),
            &ctx,
            emitter,
        ),
        Command::Json {
            file,
            key,
            reveal_secret,
            default,
            ctx,
        } => finish_raw(
            compute_json(&file, key.as_deref(), reveal_secret, default, &ctx),
            &ctx,
            emitter,
        ),
        Command::Has { file, key, ctx } => {
            finish_raw(compute_has(&file, &key, &ctx), &ctx, emitter)
        }
        Command::Count {
            file,
            key,
            missing_ok,
            ctx,
        } => finish_raw(
            compute_count(&file, key.as_deref(), missing_ok, &ctx),
            &ctx,
            emitter,
        ),
        Command::Enumerate {
            file,
            key,
            missing_ok,
            null_separated,
            mode,
            ctx,
        } => run_enumerate(
            &file,
            key.as_deref(),
            &ctx,
            missing_ok,
            null_separated,
            mode,
            emitter,
        ),
        Command::Set {
            file,
            key,
            value,
            ctx,
        } => finish_document(compute_set(&file, &key, value, &ctx), &ctx, emitter),
        Command::Unset { file, key, ctx } => {
            finish_document(compute_unset(&file, &key, &ctx), &ctx, emitter)
        }
        Command::Add {
            file,
            key,
            slug,
            slug_field,
            fields,
            ctx,
        } => finish_document(
            compute_add(&file, &key, &slug, &slug_field, &fields, &ctx),
            &ctx,
            emitter,
        ),
        Command::Remove {
            file,
            key,
            slug,
            slug_field,
            ctx,
        } => finish_document(
            compute_remove(&file, &key, &slug, &slug_field, &ctx),
            &ctx,
            emitter,
        ),
    })
}

/// Raw bytes onto the result stream. A failed write is remembered by the
/// emitter and settled into the exit code by [`CliMain`].
fn write_raw(emitter: &mut ProcessEmitter, bytes: &[u8]) -> u8 {
    let _settled_by_exit_code = emitter.write_raw(bytes);
    0
}

// ═══════════════════════════════════════════
// Projections: invocation → Command, before any sink opens
// ═══════════════════════════════════════════

fn owned(text: Option<&str>) -> Option<String> {
    text.map(str::to_string)
}

fn owned_all(texts: Vec<&str>) -> Vec<String> {
    texts.into_iter().map(str::to_string).collect()
}

/// A `document_usage_error` (exit 2) found while projecting.
fn usage_stop(message: impl Into<String>) -> CliStop {
    let (event, code) = document_error_event(&CliDocError::Usage(message.into()));
    CliStop::new(event, code)
}

/// The parsed `--input-format`, when the combination takes one.
fn read_input_format(invocation: &ResolvedInvocation) -> Result<Option<DocumentFormat>, CliStop> {
    invocation
        .optional_text("input_format")?
        .map(parse_document_format)
        .transpose()
        .map_err(usage_stop)
}

/// `--max-file-bytes`: the registry's range keeps it positive and its default
/// supplies it, so this is only the conversion to a byte count.
fn read_max_bytes(invocation: &ResolvedInvocation) -> Result<u64, CliStop> {
    Ok(invocation.integer::<u64>("max_file_bytes")?)
}

/// The context of a document command, from the arguments every combination
/// that reads a document declares, plus whatever `slug_field` and
/// `secret_names` the caller's combination reads.
fn document_context(
    invocation: &ResolvedInvocation,
    slug_field: Option<String>,
    secret_names: Vec<String>,
) -> Result<DocumentContext, CliStop> {
    Ok(DocumentContext {
        input_format: read_input_format(invocation)?,
        slug_field,
        list_slugs: None,
        secret_names,
        max_bytes: read_max_bytes(invocation)?,
    })
}

fn read_file(invocation: &ResolvedInvocation) -> Result<PathBuf, CliStop> {
    Ok(PathBuf::from(invocation.text("file")?))
}

/// A text value that must not be empty, a constraint the registry's types do
/// not express.
fn nonempty_text<'a>(
    invocation: &'a ResolvedInvocation,
    id: &str,
    message: &str,
    hint: &str,
) -> Result<&'a str, CliStop> {
    match invocation.text(id)? {
        "" => Err(CliStop::invalid_argument(message, hint)),
        text => Ok(text),
    }
}

/// Repeated `KEY=VALUE` pairs, refusing a key given twice — which would
/// otherwise keep only its last value.
fn unique_pairs<'a>(
    pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    seen: &mut Vec<String>,
) -> Result<Vec<(String, String)>, CliStop> {
    let mut out = Vec::new();
    for (name, value) in pairs {
        if seen.iter().any(|existing| existing == name) {
            return Err(CliStop::invalid_argument(
                &format!("field `{name}` is given more than once"),
                "give each field once",
            ));
        }
        seen.push(name.to_string());
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}

fn project_lint(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Lint {
        input: PathBuf::from(invocation.text("input")?),
        input_format: read_input_format(invocation)?,
        schema: invocation.flag("schema")?,
        violations_only: invocation.flag("violations_only")?,
        max_bytes: read_max_bytes(invocation)?,
    })
}

fn project_validate(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Validate {
        input: PathBuf::from(invocation.text("input")?),
        max_bytes: read_max_bytes(invocation)?,
        strict: invocation.flag("strict")?,
        per_event: invocation.flag("per_event")?,
    })
}

fn project_render(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Render {
        input: PathBuf::from(invocation.text("input")?),
        max_bytes: read_max_bytes(invocation)?,
        secret_names: owned_all(invocation.texts("secret_name")?),
    })
}

fn project_emit_log(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let message = nonempty_text(
        invocation,
        "message",
        "log MESSAGE must not be empty",
        "pass a nonempty MESSAGE; `afdata emit log --help` shows the shape",
    )?;
    Ok(Command::Emit {
        event: json_log(json!({
            "level": invocation.text("level")?,
            "message": message,
        }))
        .build(),
        exit_code: 0,
    })
}

fn project_emit_result(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let message = nonempty_text(
        invocation,
        "message",
        "result MESSAGE must not be empty",
        "pass a nonempty MESSAGE; `afdata emit result --help` shows the shape",
    )?;
    Ok(Command::Emit {
        event: json_result(json!({"message": message})).build(),
        exit_code: 0,
    })
}

fn project_emit_result_json(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let payload = serde_json::from_str::<Value>(invocation.json_text("json")?).map_err(|_| {
        CliStop::invalid_argument(
            "--json must contain valid JSON",
            "run `afdata emit result --help`",
        )
    })?;
    Ok(Command::Emit {
        event: json_result(payload).build(),
        exit_code: 0,
    })
}

fn project_emit_error(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let (code, message) = (invocation.text("code")?, invocation.text("message")?);
    if code.is_empty() || message.is_empty() {
        return Err(CliStop::invalid_argument(
            "error CODE and MESSAGE must not be empty",
            "pass a nonempty CODE and MESSAGE; `afdata emit error --help` shows the shape",
        ));
    }
    let hint = invocation.optional_text("hint")?;
    if hint == Some("") {
        return Err(CliStop::invalid_argument(
            "--hint must not be empty",
            "pass a nonempty hint or omit --hint. Run afdata emit error --help for usage.",
        ));
    }
    Ok(Command::Emit {
        event: build_error_event(
            json_error(code, message)
                .hint_if_some(hint)
                .retryable_if(invocation.flag("retryable")?),
        ),
        exit_code: 1,
    })
}

#[cfg(feature = "skill-admin")]
fn project_skill_admin(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    agent_first_data::skill::SkillCliRequest::from_invocation(invocation).map(Command::SkillAdmin)
}

fn project_get(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let secret_names = owned_all(invocation.texts("secret_name")?);
    let (key, slug_field) = match invocation.combination_id() {
        "get-value" => (
            Some(invocation.text("key")?.to_string()),
            owned(invocation.optional_text("slug_field")?),
        ),
        _ => (None, None),
    };
    Ok(Command::Get {
        file: read_file(invocation)?,
        key,
        ctx: document_context(invocation, slug_field, secret_names)?,
    })
}

fn project_value(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Value {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        reveal_secret: invocation.flag("reveal_secret")?,
        default: owned(invocation.optional_text("default")?),
        ctx: document_context(
            invocation,
            owned(invocation.optional_text("slug_field")?),
            owned_all(invocation.texts("secret_name")?),
        )?,
    })
}

fn project_values(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Values {
        file: read_file(invocation)?,
        keys: owned_all(invocation.texts("key")?),
        reveal_secret: invocation.flag("reveal_secret")?,
        default: owned(invocation.optional_text("default")?),
        missing_ok: invocation.flag("missing_ok")?,
        null_separated: invocation.flag("null")?,
        ctx: document_context(
            invocation,
            owned(invocation.optional_text("slug_field")?),
            owned_all(invocation.texts("secret_name")?),
        )?,
    })
}

fn project_json(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let (key, default, slug_field) = match invocation.combination_id() {
        "json-value" => (
            Some(invocation.text("key")?.to_string()),
            invocation
                .optional_text("default")?
                .map(|text| parse_embedded_json(text, "--default"))
                .transpose()?,
            owned(invocation.optional_text("slug_field")?),
        ),
        _ => (None, None, None),
    };
    Ok(Command::Json {
        file: read_file(invocation)?,
        key,
        reveal_secret: invocation.flag("reveal_secret")?,
        default,
        ctx: document_context(
            invocation,
            slug_field,
            owned_all(invocation.texts("secret_name")?),
        )?,
    })
}

fn project_has(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Has {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        ctx: document_context(
            invocation,
            owned(invocation.optional_text("slug_field")?),
            Vec::new(),
        )?,
    })
}

fn project_count(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let (key, missing_ok, slug_field) = match invocation.combination_id() {
        "count-container" => (
            Some(invocation.text("key")?.to_string()),
            invocation.flag("missing_ok")?,
            owned(invocation.optional_text("slug_field")?),
        ),
        _ => (None, false, None),
    };
    Ok(Command::Count {
        file: read_file(invocation)?,
        key,
        missing_ok,
        ctx: document_context(invocation, slug_field, Vec::new())?,
    })
}

fn project_enumerate(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let mode = if invocation.action_id() == "paths" {
        EnumerateMode::Paths
    } else {
        EnumerateMode::Keys
    };
    // The three shapes differ in what they declare: the root takes no KEY, and
    // only the slug listing requires `--slug-field` with `--slugs`.
    let combination = invocation.combination_id();
    let (key, missing_ok, slug_field, list_slugs) = if combination.ends_with("-root") {
        (None, false, None, false)
    } else if combination.ends_with("-slugs") {
        (
            Some(invocation.text("key")?.to_string()),
            invocation.flag("missing_ok")?,
            Some(invocation.text("slug_field")?.to_string()),
            invocation.flag("slugs")?,
        )
    } else {
        (
            Some(invocation.text("key")?.to_string()),
            invocation.flag("missing_ok")?,
            owned(invocation.optional_text("slug_field")?),
            false,
        )
    };
    let mut ctx = document_context(invocation, slug_field, Vec::new())?;
    if list_slugs {
        ctx.list_slugs.clone_from(&ctx.slug_field);
    }
    Ok(Command::Enumerate {
        file: read_file(invocation)?,
        key,
        missing_ok,
        null_separated: invocation.flag("null")?,
        mode,
        ctx,
    })
}

fn project_path(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let segments = owned_all(invocation.texts("segment")?);
    let path = join_path(&segments);
    if path.is_empty() {
        return Err(CliStop::invalid_argument(
            "SEGMENT values must form a nonempty dot-path",
            "provide a nonempty segment or two or more segments",
        ));
    }
    Ok(Command::Raw(path.into_bytes()))
}

/// `object`: argv-built JSON object. `FIELD=VALUE` is a string, `--json
/// FIELD=JSON` embeds parsed JSON; keys are literal (a `.` is not a path) and
/// split at the first `=`, as in `add`. Nothing is redacted: every byte came
/// from the caller's own argv. A `_secret` key is accepted exactly as `set`
/// accepts a bare VALUE for one; only `set --secret-from` keeps a secret out
/// of argv.
fn project_object(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let mut seen = Vec::new();
    let strings = unique_pairs(invocation.key_values("fields")?, &mut seen)?;
    let embedded = unique_pairs(invocation.key_values("json")?, &mut seen)?;
    let mut object = serde_json::Map::new();
    for (name, value) in strings {
        object.insert(name, Value::String(value));
    }
    for (name, text) in embedded {
        let value = parse_embedded_json(&text, &format!("--json value for `{name}`"))?;
        object.insert(name, value);
    }
    compact_json_line(&Value::Object(object))
        .map(Command::Raw)
        .map_err(projection_stop)
}

/// `array`: argv-built JSON array; each VALUE is a string unless `--json`
/// parses every one as JSON text.
fn project_array(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let as_json = invocation.flag("json")?;
    let mut items = Vec::new();
    for value in invocation.texts("values")? {
        items.push(if as_json {
            parse_embedded_json(value, "array element")?
        } else {
            Value::String(value.to_string())
        });
    }
    compact_json_line(&Value::Array(items))
        .map(Command::Raw)
        .map_err(projection_stop)
}

fn projection_stop(err: CliDocError) -> CliStop {
    let (event, code) = document_error_event(&err);
    CliStop::new(event, code)
}

/// `guard`: the registry already restricts `type` to exactly the three
/// registered spellings and `value` to exactly one positional, so the only
/// failures possible later are the value-validation ones `guard::evaluate`
/// itself reports.
fn project_guard(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let guard_type = guard::GuardType::parse(invocation.text("type")?).ok_or_else(|| {
        CliStop::new(
            cli_invocation_invalid_event("resolved invocation has an unregistered guard TYPE"),
            1,
        )
    })?;
    Ok(Command::Guard {
        guard_type,
        value: invocation.text("value")?.to_string(),
        under: owned(invocation.optional_text("under")?),
    })
}

fn project_set(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let value = match invocation.combination_id() {
        // Classified now, before the target is opened: a malformed `fd:` or an
        // unknown source is an argument error and must win over file I/O. The
        // secret itself is read only after the target passes its checks.
        "set-secret" => SetValue::Secret(
            parse_secret_from(invocation.text("secret_from")?).map_err(projection_stop)?,
        ),
        combination => {
            let value = match combination {
                "set-value" => Some(invocation.text("value")?.to_string()),
                _ => None,
            };
            // `--value-type string` is the default; only an explicit one
            // lifts the bare-VALUE overwrite guard.
            if invocation.was_explicit("value_type")? {
                let name = invocation.text("value_type")?;
                let value_type = ValueType::parse(name).ok_or_else(|| {
                    usage_stop(format!(
                        "invalid --value-type `{name}`; expected string, number, bool, null, or json"
                    ))
                })?;
                SetValue::Typed(value_from_type(value_type, value.as_deref()).map_err(|error| {
                    CliStop::invalid_argument(
                        &error.redacted_message(),
                        "pass VALUE in the form --value-type names; `afdata set --help` lists the types",
                    )
                })?)
            } else {
                SetValue::Bare(value.ok_or_else(|| {
                    usage_stop("set requires VALUE, --value-type null, or --secret-from")
                })?)
            }
        }
    };
    Ok(Command::Set {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        value,
        ctx: document_context(
            invocation,
            owned(invocation.optional_text("slug_field")?),
            Vec::new(),
        )?,
    })
}

fn project_unset(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Unset {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        ctx: document_context(
            invocation,
            owned(invocation.optional_text("slug_field")?),
            Vec::new(),
        )?,
    })
}

fn project_add(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let slug_field = nonempty_text(
        invocation,
        "slug_field",
        "--slug-field must not be empty",
        "name the field that identifies each element",
    )?;
    let slug = invocation.text("slug")?;
    let mut seen = Vec::new();
    // add's FIELD=VALUE is always a string, the same zero-coercion rule as
    // set's bare VALUE — no separate type syntax.
    let fields = unique_pairs(invocation.key_values("fields")?, &mut seen)?
        .into_iter()
        .map(|(name, value)| (name, DocumentValue::String(value)))
        .collect();
    Ok(Command::Add {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        slug: slug.to_string(),
        slug_field: slug_field.to_string(),
        fields,
        // `add`/`remove` take their own `--slug-field` as a concern of the
        // edit; this context drives reading and output only.
        ctx: document_context(invocation, None, Vec::new())?,
    })
}

fn project_remove(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Remove {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        slug: invocation.text("slug")?.to_string(),
        slug_field: invocation.text("slug_field")?.to_string(),
        ctx: document_context(invocation, None, Vec::new())?,
    })
}

/// Finish a `guard` invocation: like [`finish_raw`], success writes the
/// normalized path as raw bytes with no envelope and failure writes a
/// structured event to stderr, leaving stdout empty.
fn finish_guard(result: Result<PathBuf, guard::GuardError>, emitter: &mut ProcessEmitter) -> u8 {
    match result {
        Ok(path) => write_raw(emitter, path.as_os_str().as_encoded_bytes()),
        Err(err) => emitter.finish(
            build_error_event(json_error(err.code(), &err.to_string())),
            1,
        ),
    }
}

fn compact_json_line(value: &Value) -> Result<Vec<u8>, CliDocError> {
    let mut text = serde_json::to_string(value)
        .map_err(|err| CliDocError::runtime("json_serialize_failed", err.to_string()))?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn parse_embedded_json(text: &str, what: &str) -> Result<Value, CliStop> {
    serde_json::from_str::<Value>(text).map_err(|err| {
        CliStop::invalid_argument(
            &format!("{what} is not valid JSON: {err}"),
            "pass valid JSON text, quoted so the shell keeps it as one argument",
        )
    })
}

/// `json`: the value at KEY (the whole document without KEY) as compact JSON.
/// Redaction matches `get`; `--reveal-secret` lifts it for the whole subtree.
/// `--default` is JSON text that replaces a missing (`is_addressing_miss`) or
/// `null` KEY; it is parsed and re-serialized like `array --json`, and is the
/// caller's own bytes, so it is not redacted. Ambiguity never falls back.
fn compute_json(
    file: &Path,
    key: Option<&str>,
    reveal_secret: bool,
    fallback: Option<Value>,
    ctx: &DocumentContext,
) -> Result<Vec<u8>, CliDocError> {
    let input_format = ctx.input_format;
    let (root, doc_format) = read_document_input(file, input_format, ctx.max_bytes)?;
    let (route, mut value) = match key {
        None => (Vec::new(), Value::try_from(root)?),
        Some(key) => {
            let (route, found) = locate_with_route(&root, key, ctx.addressing(doc_format))?;
            let value = match found {
                Ok(value) if value.is_null() && fallback.is_some() => {
                    fallback.unwrap_or(Value::Null)
                }
                Ok(value) => project_json_node(value, key)?,
                Err(err) => {
                    let err = CliDocError::Document(err);
                    match fallback {
                        Some(fallback) if is_addressing_miss(&err) => fallback,
                        _ => return Err(err),
                    }
                }
            };
            (route, value)
        }
    };
    if !reveal_secret {
        ctx.redactor().redact_in_place_at(&route, &mut value);
    }
    compact_json_line(&value)
}

/// `count`: how many direct children the container at KEY (the document root
/// without KEY) has. Objects count keys, arrays count elements, nothing
/// recurses. A scalar is `document_not_container`, as in `keys`; a `null` is
/// `document_null_value`. A missing KEY, a path through a scalar, or a `null`
/// is an error unless `--missing-ok`, which answers `0` — what `keys
/// --missing-ok` would have listed.
fn compute_count(
    file: &Path,
    key: Option<&str>,
    missing_ok: bool,
    ctx: &DocumentContext,
) -> Result<Vec<u8>, CliDocError> {
    let input_format = ctx.input_format;
    let (root, doc_format) = read_document_input(file, input_format, ctx.max_bytes)?;
    let target = match key {
        None => root,
        Some(key) => match get_path(&root, key, ctx.addressing(doc_format)) {
            Ok(target) => target,
            Err(err) => {
                let err = CliDocError::Document(err);
                return if missing_ok && is_addressing_miss(&err) {
                    Ok(b"0".to_vec())
                } else {
                    Err(err)
                };
            }
        },
    };
    let count = match &target {
        DocumentValue::Object(map) => map.len(),
        DocumentValue::Array(items) => items.len(),
        DocumentValue::Null if missing_ok && key.is_some() => return Ok(b"0".to_vec()),
        DocumentValue::Null => return Err(null_container_error(key)),
        _ => {
            return Err(CliDocError::runtime(
                "document_not_container",
                format!(
                    "path `{}` is a scalar; nothing to count; read it with `value`",
                    key.unwrap_or("<root>")
                ),
            ));
        }
    };
    Ok(count.to_string().into_bytes())
}

/// `has`: `true`/`false` for whether KEY addresses anything. `null` is
/// present; a missing segment or a path through a scalar is `false`. Only an
/// unreadable document or a malformed or ambiguous path is an error.
fn compute_has(file: &Path, key: &str, ctx: &DocumentContext) -> Result<Vec<u8>, CliDocError> {
    let input_format = ctx.input_format;
    let (root, doc_format) = read_document_input(file, input_format, ctx.max_bytes)?;
    let present = match get_path(&root, key, ctx.addressing(doc_format)) {
        Ok(_) => true,
        Err(err) => {
            let err = CliDocError::Document(err);
            if is_addressing_miss(&err) {
                false
            } else {
                return Err(err);
            }
        }
    };
    Ok(if present {
        b"true".to_vec()
    } else {
        b"false".to_vec()
    })
}

// ═══════════════════════════════════════════
// Protocol tools: lint, validate, render, skill
// ═══════════════════════════════════════════

fn run_lint(
    input: &Path,
    resolved: Option<DocumentFormat>,
    schema: bool,
    violations_only: bool,
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    // R6: lint reuses the document input layer (extension inference +
    // `--input-format` override) so TOML/YAML/dotenv/INI documents get the
    // same AFDATA naming/suffix checks as JSON. Unlike other document
    // commands, an undetected extension (or `-` with no override) falls
    // back to JSON/JSONL rather than erroring — that dual-mode behavior
    // predates this command's document-format support and stays unchanged.
    let effective = resolved
        .or_else(|| {
            if input == Path::new("-") {
                None
            } else {
                DocumentFormat::detect(input)
            }
        })
        .unwrap_or(DocumentFormat::Json);
    let untyped = Some(effective) == DocumentFormat::from_cli_name("dotenv")
        || Some(effective) == DocumentFormat::from_cli_name("ini");
    let mut options = LintOptions::new().untyped_text_scalars(untyped);
    if schema {
        options = options.schema_properties();
    }
    let mut violations = Vec::new();
    let mut advisories = Vec::new();
    let mut check = |value: &Value, prefix: &str| {
        let mut findings = lint_serialized_value(value, options);
        if !prefix.is_empty() {
            for finding in &mut findings {
                finding.pointer.insert_str(0, prefix);
            }
        }
        violations.extend(findings);
        if !violations_only {
            advisories.extend(advisories::advisories(value, prefix, schema, untyped));
        }
    };
    if effective == DocumentFormat::Json {
        let text = match read_input_or_stdin(input, max_bytes) {
            Ok(text) => text,
            Err(builder) => return emitter.finish(build_error_event(*builder), 1),
        };
        let parsed = match parse_json_or_jsonl(&text) {
            Ok(parsed) => parsed,
            Err(err) => return emit_parse_error(err, emitter),
        };
        match parsed {
            ParsedInput::Single(value) => {
                check(&value, "");
            }
            ParsedInput::Lines(values) => {
                for (idx, value) in values.iter().enumerate() {
                    check(value, &format!("/{}", idx + 1));
                }
            }
        }
    } else {
        let (value, _doc_format) = match read_document_input(input, Some(effective), max_bytes) {
            Ok(pair) => pair,
            Err(err) => {
                return emitter.finish(build_error_event(document_error_builder(&err)), 1);
            }
        };
        let json_value = match Value::try_from(value) {
            Ok(value) => value,
            Err(error) => {
                let event = build_error_event(json_error(error.code(), &error.redacted_message()));
                return emitter.finish(event, 1);
            }
        };
        check(&json_value, "");
    }
    if violations.is_empty() {
        let result =
            json_result(json!({"ok": true, "violations": violations, "advisories": advisories}));
        emitter.finish(result.build(), 0)
    } else {
        let error = json_error("lint_failed", "lint failed")
            .fields(json!({"violations": violations, "advisories": advisories}));
        emitter.finish(build_error_event(error), 1)
    }
}

fn run_validate(
    input: &Path,
    strict: bool,
    per_event: bool,
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let text = match read_input_or_stdin(input, max_bytes) {
        Ok(text) => text,
        Err(builder) => return emitter.finish(build_error_event(*builder), 1),
    };
    let parsed = match parse_json_or_jsonl(&text) {
        Ok(parsed) => parsed,
        Err(err) => return emit_parse_error(err, emitter),
    };
    let mut findings = Vec::new();
    if per_event {
        match parsed {
            ParsedInput::Single(Value::Array(events)) | ParsedInput::Lines(events) => {
                for (idx, event) in events.iter().enumerate() {
                    validate_one_event(event, strict, &format!("/{idx}"), &mut findings);
                }
            }
            ParsedInput::Single(value) => validate_one_event(&value, strict, "", &mut findings),
        }
        return emit_validation(findings, emitter);
    }
    match parsed {
        ParsedInput::Single(Value::Array(events)) => {
            if let Err(vs) = validate_protocol_stream(&events, strict) {
                findings.extend(vs);
            }
        }
        ParsedInput::Single(value) => validate_single_input(value, strict, &mut findings),
        ParsedInput::Lines(values) => {
            if let Err(vs) = validate_protocol_stream(&values, strict) {
                findings.extend(vs);
            }
        }
    }
    emit_validation(findings, emitter)
}

fn validate_single_input(value: Value, strict: bool, findings: &mut Vec<ProtocolViolation>) {
    let kind = value.get("kind").and_then(Value::as_str);
    if matches!(kind, Some("log" | "progress")) {
        if let Err(vs) = validate_protocol_stream(&[value], strict) {
            findings.extend(vs);
        }
        return;
    }
    validate_one_event(&value, strict, "", findings);
}

fn validate_one_event(
    value: &Value,
    strict: bool,
    pointer: &str,
    findings: &mut Vec<ProtocolViolation>,
) {
    if let Err(mut violation) = validate_protocol_event(value, strict) {
        violation.pointer.insert_str(0, pointer);
        findings.push(violation);
    }
}

fn run_render(
    input: &Path,
    secret_names: &[String],
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let format = emitter.format();
    let text = match read_input_or_stdin(input, max_bytes) {
        Ok(text) => text,
        Err(builder) => return emitter.finish(build_error_event(*builder), 1),
    };
    let parsed = match parse_json_or_jsonl(&text) {
        Ok(parsed) => parsed,
        // R5: parse-error presentation honors the negotiated `--output`
        // (previously hardcoded to JSON, inconsistent with lint/validate).
        Err(err) => return emit_parse_error(err, emitter),
    };
    let output_options = OutputOptions {
        redaction: Redactor::new().secret_names(secret_names.iter().cloned()),
        style: PlainStyle::default(),
    };
    match parsed {
        ParsedInput::Single(value) => write_raw(
            emitter,
            format_value(&value, format, false, &output_options).as_bytes(),
        ),
        ParsedInput::Lines(values) => {
            let mut out = String::new();
            for (idx, value) in values.iter().enumerate() {
                if idx > 0 && is_yaml_format(format) {
                    out.push_str("---\n");
                }
                out.push_str(&format_value(value, format, idx > 0, &output_options));
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            write_raw(emitter, out.as_bytes())
        }
    }
}

#[cfg(feature = "skill")]
fn run_skill_validate(input: &Path, max_bytes: u64, emitter: &mut ProcessEmitter) -> u8 {
    let (text, expected_name, display_path) = match read_skill_input(input, max_bytes) {
        Ok(value) => value,
        Err(builder) => return emitter.finish(build_error_event(*builder), 1),
    };
    let validation = match expected_name.as_deref() {
        Some(name) => agent_first_data::skill::validate_skill_named(&text, name),
        None => agent_first_data::skill::validate_skill(&text),
    };
    let metadata = match validation {
        Ok(metadata) => metadata,
        Err(error) => {
            let event = build_error_event(
                json_error("skill_invalid", error.message())
                    .hint("make SKILL.md front matter conform to the Agent Skills specification"),
            );
            return emitter.finish(event, 1);
        }
    };
    let event = json_result(json!({
        "code": "skill_valid",
        "path": display_path,
        "name": metadata.name,
        "description": metadata.description,
        "license": metadata.license,
        "compatibility": metadata.compatibility,
        "metadata": metadata.metadata,
        "allowed_tools": metadata.allowed_tools,
        "disable_model_invocation": metadata.disable_model_invocation,
        "user_invocable": metadata.user_invocable,
    }))
    .build();
    emitter.finish(event, 0)
}

#[cfg(feature = "skill")]
fn read_skill_input(
    input: &Path,
    max_bytes: u64,
) -> Result<(String, Option<String>, String), Box<ErrorBuilder>> {
    if input == Path::new("-") {
        return read_input_or_stdin(input, max_bytes)
            .map(|text| (text, None, "<stdin>".to_string()));
    }
    let read_failed = |detail| Box::new(document_error_builder(&DocumentError::IoError { detail }));
    let input_metadata = std::fs::symlink_metadata(input)
        .map_err(|error| read_failed(format!("failed to inspect {}: {error}", input.display())))?;
    if input_metadata.file_type().is_symlink() {
        return Err(read_failed(format!(
            "refusing to validate symlinked skill input at {}",
            input.display()
        )));
    }

    let (skill_path, expected_name) = if input_metadata.is_dir() {
        let name = path_file_name(input).map_err(read_failed)?;
        (input.join("SKILL.md"), Some(name))
    } else if input_metadata.is_file() {
        let expected_name = if input.file_name().and_then(|name| name.to_str()) == Some("SKILL.md")
        {
            input
                .parent()
                .map(path_file_name)
                .transpose()
                .map_err(read_failed)?
        } else {
            None
        };
        (input.to_path_buf(), expected_name)
    } else {
        return Err(read_failed(format!(
            "skill input is not a regular file or directory: {}",
            input.display()
        )));
    };

    let text = read_cli_file(&skill_path, max_bytes, SymlinkPolicy::NoFollow)?;
    Ok((text, expected_name, skill_path.display().to_string()))
}

#[cfg(feature = "skill")]
fn path_file_name(path: &Path) -> Result<String, String> {
    let resolved;
    let path = if path.file_name().is_some() {
        path
    } else {
        resolved = std::fs::canonicalize(if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        })
        .map_err(|error| format!("failed to resolve directory {}: {error}", path.display()))?;
        &resolved
    };
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or_else(|| format!("path has no UTF-8 directory name: {}", path.display()))
}

fn format_value(
    value: &Value,
    format: OutputFormat,
    suppress_yaml_boundary: bool,
    output_options: &OutputOptions,
) -> String {
    let mut out = render(value, format, output_options);
    if suppress_yaml_boundary
        && is_yaml_format(format)
        && let Some(stripped) = out.strip_prefix("---\n")
    {
        out = stripped.to_string();
    }
    out
}

/// Whether `format` is [`OutputFormat::Yaml`].
fn is_yaml_format(format: OutputFormat) -> bool {
    format == OutputFormat::Yaml
}

/// Read UTF-8 input from a file or explicit stdin under the same byte limit.
fn read_input_or_stdin(input: &Path, max_bytes: u64) -> Result<String, Box<ErrorBuilder>> {
    if input != Path::new("-") {
        return read_cli_file(input, max_bytes, SymlinkPolicy::Follow);
    }
    let bytes =
        read_stdin_capped(max_bytes).map_err(|error| Box::new(document_error_builder(&error)))?;
    String::from_utf8(bytes).map_err(|error| {
        Box::new(document_error_builder(&DocumentError::IoError {
            detail: format!("failed to read stdin: {error}"),
        }))
    })
}

fn read_cli_file(
    path: &Path,
    max_bytes: u64,
    symlink_policy: SymlinkPolicy,
) -> Result<String, Box<ErrorBuilder>> {
    read_capped_file(path, max_bytes, symlink_policy)
        .map_err(|error| Box::new(document_error_builder(&error)))
}

fn parse_json_or_jsonl(text: &str) -> Result<ParsedInput, ParseError> {
    if text.trim().is_empty() {
        return Err(ParseError {
            code: "json_parse_failed",
            message: "input is empty".to_string(),
            hint: Some("provide a JSON value or JSONL stream".to_string()),
            line: None,
        });
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(ParsedInput::Single(value)),
        Err(whole_error) => {
            let mut values = Vec::new();
            for (idx, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(line) {
                    Ok(value) => values.push(value),
                    Err(line_error) => {
                        return Err(ParseError {
                            code: "jsonl_parse_failed",
                            message: format!("line {} is not valid JSON: {line_error}", idx + 1),
                            hint: Some(format!("complete JSON parse failed first: {whole_error}")),
                            line: Some(idx + 1),
                        });
                    }
                }
            }
            if values.is_empty() {
                Err(ParseError {
                    code: "json_parse_failed",
                    message: whole_error.to_string(),
                    hint: Some("provide a JSON value or JSONL stream".to_string()),
                    line: None,
                })
            } else {
                Ok(ParsedInput::Lines(values))
            }
        }
    }
}

/// Build an error event without an `expect`. The error builders here always use
/// non-empty literal codes/messages and non-reserved fields, so `build()` cannot
/// actually fail; on the impossible error we fall back to `build_cli_error` so the
/// function stays total and panic-free.
fn build_error_event(builder: ErrorBuilder) -> Event {
    match builder.build() {
        Ok(event) => event,
        Err(err) => build_cli_error(&err.to_string(), None),
    }
}

fn emit_parse_error(err: ParseError, emitter: &mut ProcessEmitter) -> u8 {
    let mut fields = serde_json::Map::new();
    if let Some(line) = err.line {
        fields.insert("line".to_string(), json!(line));
    }
    let mut builder = json_error(err.code, &err.message);
    if let Some(hint) = err.hint.as_deref() {
        builder = builder.hint(hint);
    }
    builder = builder.fields(Value::Object(fields));
    emitter.finish(build_error_event(builder), 1)
}

fn emit_validation(violations: Vec<ProtocolViolation>, emitter: &mut ProcessEmitter) -> u8 {
    if violations.is_empty() {
        return emitter.finish(json_result(json!({"ok": true, "findings": []})).build(), 0);
    }
    let findings: Vec<_> = violations
        .into_iter()
        .map(|v| {
            json!({
                "rule_id": v.rule, "severity": "error", "pointer": v.pointer, "message": v.message,
            })
        })
        .collect();
    let error =
        json_error("validation_failed", "validation failed").fields(json!({"findings": findings}));
    emitter.finish(build_error_event(error), 1)
}

// ═══════════════════════════════════════════
// Document read/edit commands
// ═══════════════════════════════════════════

/// Shared per-invocation context threaded through the document read/edit
/// commands: the `--input-format` override, how a non-numeric segment names an
/// array element, the `--secret-name` redaction list, and the read budget.
struct DocumentContext {
    input_format: Option<DocumentFormat>,
    /// `--slug-field` on a read command: the element field a non-numeric path
    /// segment is matched against. See [`read_slug_field_arg`].
    slug_field: Option<String>,
    /// `--slugs` on `keys`/`paths`: list an array's elements by this field
    /// (the `--slug-field` value) instead of by index.
    list_slugs: Option<String>,
    secret_names: Vec<String>,
    /// `--max-file-bytes`, which the registry keeps positive.
    max_bytes: u64,
}

impl DocumentContext {
    /// The redactor every document read judges its output with.
    fn redactor(&self) -> Redactor {
        Redactor::new().secret_names(self.secret_names.iter().cloned())
    }

    /// How a non-numeric segment resolves for this invocation.
    ///
    /// An explicit `--slug-field` wins over the format's own rule: the caller
    /// naming a field is the more specific statement, and it is the only way
    /// to address a JSON/TOML/YAML array by content at all.
    fn addressing(&self, format: DocumentFormat) -> Addressing<'_> {
        let rule = match self.slug_field.as_deref() {
            Some(field) => Some(ArrayRule {
                field,
                match_kind: MatchKind::Exact,
            }),
            None => format.array_rule(),
        };
        Addressing::INDEX_ONLY.with_array_rule(rule)
    }
}

/// A document command failure, classified per R2: `Usage` is a CLI-shape
/// mistake (bad `--input-format`/`--value-type` name, malformed
/// `FIELD=VALUE`, a mutation command given `-`, VALUE absent with no
/// `--value-type`/`--secret-from`, …) and always exit 2; `Document` wraps a
/// library [`DocumentError`], mapped to a stable code by
/// [`DocumentError::code`] and always exit 1; `Runtime` covers the handful
/// of CLI-originated *runtime* facts about the document/secret source that
/// are not `DocumentError` variants (a secret leaf without
/// `--reveal-secret`, a non-scalar `value` target, a scalar `paths`/`keys`
/// target, a failed `--secret-from` read) — also exit 1, with an explicit
/// stable code.
enum CliDocError {
    Usage(String),
    Document(DocumentError),
    Runtime { code: &'static str, message: String },
}

impl CliDocError {
    fn runtime(code: &'static str, message: impl Into<String>) -> Self {
        Self::Runtime {
            code,
            message: message.into(),
        }
    }
}

impl From<DocumentError> for CliDocError {
    fn from(err: DocumentError) -> Self {
        Self::Document(err)
    }
}

/// The error for a container position (the target of `count`/`keys`/`paths`, or
/// the container a `*` expands) that holds `null`. `null` is "no value", so
/// `--missing-ok` reads it as empty; without the flag it says so. At the
/// document root (`key` is `None` or empty) there is no path to name, and no
/// flag helps, so it is a plain not-a-container error about the empty document.
fn null_container_error(key: Option<&str>) -> CliDocError {
    match key.filter(|key| !key.is_empty()) {
        Some(key) => CliDocError::runtime(
            "document_null_value",
            format!("path `{key}` is null; pass --missing-ok to read it as empty"),
        ),
        None => CliDocError::runtime(
            "document_not_container",
            "the document is empty (its root is null); there are no children",
        ),
    }
}

/// Whether `err` is [`null_container_error`] for a path, which `--missing-ok`
/// swallows like a missing container.
fn is_null_container(err: &CliDocError) -> bool {
    matches!(
        err,
        CliDocError::Runtime {
            code: "document_null_value",
            ..
        }
    )
}

/// Whether `err` means "nothing is at that address" — the family `value
/// --default` and `paths`/`keys --missing-ok` are allowed to swallow. The rule
/// is the library's [`DocumentError::is_address_miss`].
fn is_addressing_miss(err: &CliDocError) -> bool {
    matches!(err, CliDocError::Document(doc_err) if doc_err.is_address_miss())
}

/// The error event body for a document error, carrying the corrective flag
/// when the error is one a flag can correct.
fn document_error_builder(err: &DocumentError) -> ErrorBuilder {
    let builder = json_error(err.code(), &err.redacted_message());
    match err.code() {
        // No stdin alternative here: `set`/`unset`/`add`/`remove` refuse `-`.
        "document_too_large" => builder.hint("raise the limit with --max-file-bytes BYTES"),
        "document_format_unknown" => builder.hint("pass --input-format FORMAT"),
        "document_io_failed" if err.redacted_message().ends_with("is not a regular file") => {
            builder.hint("pass `-` to read stdin")
        }
        _ => builder,
    }
}

/// Render `err` into `(event, exit_code)`.
fn document_error_event(err: &CliDocError) -> (Event, u8) {
    match err {
        CliDocError::Usage(message) => (
            build_error_event(json_error("document_usage_error", message)),
            2,
        ),
        // `redacted_message`, never `Display`: an error event is the thing an
        // agent routinely writes to a log, and `Display` quotes the offending
        // document text — which is how a `_secret` leaf reached stderr verbatim.
        CliDocError::Document(doc_err) => (build_error_event(document_error_builder(doc_err)), 1),
        CliDocError::Runtime { code, message } => (build_error_event(json_error(code, message)), 1),
    }
}

/// How a refused overwrite would have changed what is there.
fn overwrite_verb(overwrite: BareOverwrite) -> &'static str {
    match overwrite {
        BareOverwrite::Container(_) => "discard",
        BareOverwrite::Scalar(_) => "change",
    }
}

/// Finish a `get`/`set`/`unset`/`add`/`remove` invocation. Under the default
/// `--output-to split` the success `result` envelope goes to stdout and the
/// `error` envelope to stderr (so `x=$(afdata get f k)` never captures an error
/// as data and `afdata set f k v >/dev/null` never swallows the diagnostic);
/// `--output-to stdout|stderr` collapses both onto the one chosen stream.
fn finish_document(
    result: Result<Value, CliDocError>,
    ctx: &DocumentContext,
    emitter: &mut ProcessEmitter,
) -> u8 {
    emitter.set_options(document_output_options(ctx));
    match result {
        Ok(payload) => emitter.finish(json_result(payload).build(), 0),
        Err(err) => {
            let (event, code) = document_error_event(&err);
            emitter.finish(event, code)
        }
    }
}

/// Finish a raw-output invocation: success writes the bytes to stdout with no
/// envelope; failure writes the envelope to stderr, leaving stdout empty — so
/// `x=$(afdata value f k)` never captures a JSON error as data.
fn finish_raw(
    result: Result<Vec<u8>, CliDocError>,
    ctx: &DocumentContext,
    emitter: &mut ProcessEmitter,
) -> u8 {
    match result {
        Ok(bytes) => write_raw(emitter, &bytes),
        Err(err) => {
            emitter.set_options(document_output_options(ctx));
            let (event, code) = document_error_event(&err);
            emitter.finish(event, code)
        }
    }
}

fn document_output_options(ctx: &DocumentContext) -> OutputOptions {
    OutputOptions {
        redaction: ctx.redactor(),
        style: PlainStyle::default(),
    }
}

/// Parse an explicit `--input-format` value into a [`DocumentFormat`].
fn parse_document_format(name: &str) -> Result<DocumentFormat, String> {
    DocumentFormat::from_cli_name(name).ok_or_else(|| {
        format!(
            "unsupported --input-format `{name}`; expected json, toml, yaml, yml, dotenv, env, \
             ini, toml-frontmatter, yaml-frontmatter, markdown, or plist"
        )
    })
}

/// Read stdin to EOF under the same byte budget a document file gets, so a
/// stream cannot pull more into memory than `--max-file-bytes` allows.
fn read_stdin_capped(max_bytes: u64) -> Result<Vec<u8>, DocumentError> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| DocumentError::IoError {
            detail: format!("failed to read stdin: {error}"),
        })?;
    if bytes.len() as u64 > max_bytes {
        return Err(DocumentError::TooLarge {
            path: "stdin".to_string(),
            max_bytes,
        });
    }
    Ok(bytes)
}

/// Resolve `(value, format)` for a document read command from `FILE`
/// (`-` reads stdin). `-` defaults to JSON unless `input_format` overrides
/// it; a real path's format is detected from its extension unless
/// `input_format` overrides it.
fn read_document_input(
    file: &Path,
    input_format: Option<DocumentFormat>,
    max_bytes: u64,
) -> Result<(DocumentValue, DocumentFormat), DocumentError> {
    if file == Path::new("-") {
        let format = input_format.unwrap_or(DocumentFormat::Json);
        let bytes = read_stdin_capped(max_bytes)?;
        let doc = Document::from_reader(bytes.as_slice(), format).map_err(|err| match err {
            DocumentError::EmptyInput { .. } => DocumentError::EmptyInput {
                source: "stdin".to_string(),
            },
            other => other,
        })?;
        return Ok((doc.value().clone(), doc.format()));
    }
    let doc = DocumentFile::open_capped(file, input_format, max_bytes)?;
    Ok((doc.value().clone(), doc.format()))
}

/// Extract `key`'s scalar as raw bytes for `value`: a string's bytes are
/// copied verbatim; other scalars render their display form; a null,
/// non-finite float, array, or object is rejected.
///
/// §4 digit fidelity: [`DocumentValue::Number`] is emitted byte for byte
/// from its stored literal — never routed through `f64::to_string()`, which
/// is exactly the corruption path this variant exists to avoid. `value` is
/// otherwise type-lossy (every scalar becomes plain text) but this makes it
/// digit-faithful: the exact source digits, always.
fn document_scalar_bytes(value: &DocumentValue, key: &str) -> Result<Vec<u8>, CliDocError> {
    let text = match value {
        DocumentValue::String(value) => return Ok(value.as_bytes().to_vec()),
        DocumentValue::Bool(value) => value.to_string(),
        DocumentValue::Integer(value) => value.to_string(),
        DocumentValue::Unsigned(value) => value.to_string(),
        DocumentValue::Float(value) => {
            if !value.is_finite() {
                return Err(DocumentError::NonFiniteNumber {
                    path: key.to_owned(),
                }
                .into());
            }
            value.to_string()
        }
        DocumentValue::Number(text) => return Ok(text.clone().into_bytes()),
        DocumentValue::Null => {
            return Err(CliDocError::runtime(
                "document_null_value",
                format!("path `{key}` is null"),
            ));
        }
        DocumentValue::Array(_) | DocumentValue::Object(_) => {
            return Err(CliDocError::runtime(
                "document_not_scalar",
                format!(
                    "path `{key}` is a collection, not a scalar; list its children with `keys` \
                 or read it whole with `get`"
                ),
            ));
        }
    };
    Ok(text.into_bytes())
}

fn secret_path_refused(key: &str) -> CliDocError {
    CliDocError::runtime(
        "document_secret_redacted",
        format!("path `{key}` names a secret; pass --reveal-secret"),
    )
}

/// Whether a string `get` would redact under a URL-named field actually
/// carries a credential: a userinfo password or a secret-named query or
/// fragment parameter, at any redirect depth.
///
/// `get` redacts a URL value it cannot read as one clean, whitespace-free URL
/// in full, because it cannot point at the secret span inside it. `value`
/// prints one string the caller asked for by name, so it refuses only when a
/// credential is really there, and returns a credential-free value that merely
/// does not read cleanly — `mailto:x@y.z`, a path with a space in it — as is.
/// Anything this cannot read with a real URL parser still counts as carrying
/// one: `user:pass@host/db` has no scheme to anchor on and is refused.
fn url_value_carries_credentials(target: &DocumentValue, redactor: &Redactor) -> bool {
    let Some(text) = target.as_str() else {
        return true;
    };
    // A clean URL is redacted span by span, so any change is a credential.
    if redactor.url(text) != text {
        return true;
    }
    url_text_carries_credentials(text, redactor, 0)
}

fn url_text_carries_credentials(text: &str, redactor: &Redactor, depth: usize) -> bool {
    if depth >= 16 {
        return true;
    }
    let Ok(url) = url::Url::parse(text) else {
        return true;
    };
    if url.password().is_some() {
        return true;
    }
    // Without `//` the parser sees no authority at all, so `user:pass@host`
    // reads as scheme `user` and the password as path. Only a scheme whose
    // `@` separates an address rather than userinfo is taken at its word.
    if url.cannot_be_a_base() && text.contains('@') && url.scheme() != "mailto" {
        return true;
    }
    let fragment_pairs = url
        .fragment()
        .map(|fragment| url::form_urlencoded::parse(fragment.as_bytes()))
        .into_iter()
        .flatten();
    url.query_pairs()
        .chain(fragment_pairs)
        .any(|(name, value)| {
            redactor.is_secret_name(&name)
                || (url::Url::parse(&value).is_ok()
                    && url_text_carries_credentials(&value, redactor, depth + 1))
        })
}

/// Reject a literal `-` FILE for a mutation command (D1): unlike read
/// commands (where FILE `-` means stdin), mutation commands never read
/// stdin, so `-` has no meaning and is a usage error rather than a silent
/// attempt to open a file literally named `-`.
fn reject_mutation_dash(file: &Path) -> Result<(), CliDocError> {
    if file == Path::new("-") {
        return Err(CliDocError::Usage(
            "`-` is not a valid FILE for a mutation command; mutation commands never read stdin"
                .to_string(),
        ));
    }
    Ok(())
}

/// `get`: read a document whole, or the value at dot-path `key` (D2 — `show`
/// no longer exists; omitting `key` is the whole-document form).
fn compute_get(
    file: &Path,
    key: Option<&str>,
    ctx: &DocumentContext,
) -> Result<DocumentValue, CliDocError> {
    let (root, doc_format) = read_document_input(file, ctx.input_format, ctx.max_bytes)?;
    let mut payload = std::collections::BTreeMap::new();
    payload.insert(
        "code".to_owned(),
        DocumentValue::String("document".to_owned()),
    );
    payload.insert(
        "format".to_owned(),
        DocumentValue::String(doc_format.cli_name().to_owned()),
    );
    let value = if let Some(key) = key {
        let located = locate(&root, key, ctx.addressing(doc_format))?;
        payload.insert("key".to_owned(), DocumentValue::String(key.to_owned()));
        // A selected value loses its public field names under the envelope.
        // Apply the original route before moving the node.
        located.value.redacted_at(&located.steps, &ctx.redactor())?
    } else {
        root
    };
    payload.insert("value".to_owned(), value);
    Ok(DocumentValue::Object(payload))
}

fn document_relative_path(prefix: Option<&str>, path: &str) -> String {
    match prefix {
        Some(prefix) if path.is_empty() => prefix.to_owned(),
        Some(prefix) => format!("{prefix}.{path}"),
        None => path.to_owned(),
    }
}

fn project_json_node(value: &DocumentValue, key: &str) -> Result<Value, DocumentError> {
    Value::try_from(value).map_err(|error| match error {
        DocumentError::NonFiniteNumber { path } => DocumentError::NonFiniteNumber {
            path: document_relative_path(Some(key), &path),
        },
        error => error,
    })
}

/// `value`: like `get` with a required KEY, but writes only the scalar's raw
/// bytes to stdout — no AFDATA envelope, no forced trailing newline. Arrays,
/// objects, and non-finite floats are rejected. A value under a secret field,
/// or a URL credential, is rejected unless `--reveal-secret` is passed (never
/// bypassed by default, not even by `--default`); both are judged by the
/// value's route, as `get` renders it. `--default VAL` prints `VAL` instead of erroring
/// when KEY's path does not exist or its value is `null`; an empty string is
/// a real value and does not trigger it (§2).
fn compute_value(
    file: &Path,
    key: &str,
    reveal_secret: bool,
    default: Option<&str>,
    ctx: &DocumentContext,
) -> Result<Vec<u8>, CliDocError> {
    let input_format = ctx.input_format;
    let (root, doc_format) = read_document_input(file, input_format, ctx.max_bytes)?;
    scalar_bytes_at(
        &root,
        key,
        reveal_secret,
        default,
        ctx.addressing(doc_format),
        ctx,
    )
}

/// Every path in `keys`, one line each, from a single parse of the document.
///
/// `value` re-reads and re-parses the whole file per invocation, so answering
/// "which element has name X" from a shell costs one process and one full parse
/// per candidate — 110 packages in a Cargo.lock took 400ms, and the parse work
/// grows with the square of the document. Reading many paths at once is the
/// same work done once.
///
/// Line framing is the contract, so a value containing a newline is refused
/// rather than silently splitting across two lines: a caller pairing lines with
/// the paths it asked for would read every later value against the wrong path.
fn compute_values(
    file: &Path,
    keys: &[String],
    reveal_secret: bool,
    default: Option<&str>,
    missing_ok: bool,
    null_separated: bool,
    ctx: &DocumentContext,
) -> Result<Vec<u8>, CliDocError> {
    let input_format = ctx.input_format;
    let (root, doc_format) = read_document_input(file, input_format, ctx.max_bytes)?;
    let addressing = ctx.addressing(doc_format);
    let missing = if missing_ok {
        MissingContainer::Empty
    } else {
        MissingContainer::Error
    };
    let mut expanded = Vec::new();
    for key in keys {
        let paths =
            expand_path_pattern(&root, key, addressing, missing).map_err(|err| match err {
                DocumentError::NullContainer { path } => null_container_error(Some(&path)),
                other => CliDocError::Document(other),
            })?;
        expanded.extend(paths);
    }
    let separator: u8 = if null_separated { 0 } else { b'\n' };
    let mut out = Vec::new();
    for key in &expanded {
        let bytes = scalar_bytes_at(&root, key, reveal_secret, default, addressing, ctx)?;
        if null_separated && bytes.contains(&0) {
            return Err(CliDocError::runtime(
                "document_unframeable_value",
                format!(
                    "path `{key}` holds a value containing a NUL byte, which --null output cannot frame; read that path with `value`"
                ),
            ));
        }
        if !null_separated && bytes.contains(&b'\n') {
            return Err(CliDocError::runtime(
                "document_multiline_value",
                format!(
                    "path `{key}` holds a value containing a newline, which one-per-line output cannot frame; read that path with `value` or pass --null"
                ),
            ));
        }
        out.extend_from_slice(&bytes);
        out.push(separator);
    }
    Ok(out)
}

fn scalar_bytes_at(
    root: &DocumentValue,
    key: &str,
    reveal_secret: bool,
    default: Option<&str>,
    addressing: Addressing<'_>,
    ctx: &DocumentContext,
) -> Result<Vec<u8>, CliDocError> {
    let redactor = ctx.redactor();
    let (route, found) = locate_with_route(root, key, addressing)?;
    if !reveal_secret && redactor.is_secret_path(&route) {
        return Err(secret_path_refused(key));
    }
    // A fallback printed under a protected name is checked like document
    // content, but its error must not blame the document for it.
    let mut from_default = false;
    let mut target = match found {
        Ok(value) => value.clone(),
        Err(err) => {
            let err = CliDocError::Document(err);
            if default.is_some() && is_addressing_miss(&err) {
                from_default = true;
                DocumentValue::String(default.unwrap_or_default().to_string())
            } else {
                return Err(err);
            }
        }
    };
    if target.is_null()
        && let Some(default) = default
    {
        from_default = true;
        target = DocumentValue::String(default.to_string());
    }
    if target.is_null() {
        return Err(CliDocError::runtime(
            "document_null_value",
            format!("path `{key}` is null; pass --default to choose replacement output"),
        ));
    }
    // No secret name is on the route, so anything redaction changes here is
    // a URL field's credential scrubbing.
    let scrubbed = |raw: Value| redactor.value_at(&route, &raw) != raw;
    if !reveal_secret
        && target.is_string()
        && scrubbed(Value::try_from(&target)?)
        && url_value_carries_credentials(&target, &redactor)
    {
        return Err(CliDocError::runtime(
            "document_secret_redacted",
            if from_default {
                format!(
                    "--default for `{key}` contains protected URL components; pass --reveal-secret"
                )
            } else {
                format!("path `{key}` contains protected URL components; pass --reveal-secret")
            },
        ));
    }
    document_scalar_bytes(&target, key)
}

/// `paths`/`keys` share everything except how a child name becomes an output
/// line: `Paths` emits the full grammar-escaped dot-path from the root,
/// `Keys` emits the raw child key name / array index.
enum EnumerateMode {
    Paths,
    Keys,
}

/// §1: enumerate the immediate children of the container at `key` (the
/// document's top level when `key` is omitted). Rejects a scalar target (the
/// dual of `value` rejecting a container target). `--missing-ok` swallows
/// only a structural or named addressing miss into empty output + exit 0;
/// ambiguity and every other error still fail, matching `value`'s
/// stdout-stays-empty contract (R1).
fn run_enumerate(
    file: &Path,
    key: Option<&str>,
    ctx: &DocumentContext,
    missing_ok: bool,
    null_separated: bool,
    mode: EnumerateMode,
    emitter: &mut ProcessEmitter,
) -> u8 {
    match compute_enumerate(file, key, ctx, mode) {
        Ok(lines) => {
            if lines
                .iter()
                .any(|line| line.contains('\0') || (!null_separated && line.contains('\n')))
            {
                let error = CliDocError::runtime(
                    "document_unframeable_name",
                    "a child name cannot be represented by the selected output separator; use --null for newline-containing names, or read the parent with get".to_string(),
                );
                return finish_raw(Err(error), ctx, emitter);
            }
            let separator: u8 = if null_separated { 0 } else { b'\n' };
            let mut bytes = Vec::new();
            for line in &lines {
                bytes.extend_from_slice(line.as_bytes());
                bytes.push(separator);
            }
            write_raw(emitter, &bytes)
        }
        Err(err) if missing_ok && (is_addressing_miss(&err) || is_null_container(&err)) => 0,
        Err(err) => finish_raw(Err(err), ctx, emitter),
    }
}

/// The slug of every element of an array, in order, for `keys`/`paths` under an
/// explicit `--slug-field`. All-or-nothing: an element lacking the field (or
/// holding a non-string) fails the command with its index, and a repeated slug
/// fails with every index that shares it. Slug text never appears in an error.
fn array_slugs(
    items: &[DocumentValue],
    field: &str,
    location: &str,
) -> Result<Vec<String>, CliDocError> {
    let mut slugs = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            DocumentValue::Object(map) => match map.get(field) {
                Some(DocumentValue::String(slug)) => slugs.push(slug.clone()),
                _ => {
                    return Err(CliDocError::runtime(
                        "document_type_mismatch",
                        format!(
                            "element {index} of `{location}` has no string field `{field}`; \
                             --slug-field needs a string on every element"
                        ),
                    ));
                }
            },
            _ => {
                return Err(CliDocError::runtime(
                    "document_type_mismatch",
                    format!(
                        "element {index} of `{location}` is not an object with a string \
                         field `{field}`"
                    ),
                ));
            }
        }
    }
    let mut indices_by_slug: std::collections::HashMap<&str, Vec<usize>> =
        std::collections::HashMap::new();
    for (index, slug) in slugs.iter().enumerate() {
        indices_by_slug
            .entry(slug.as_str())
            .or_default()
            .push(index);
    }
    // Report the repeated slug that appears first, so the error is stable.
    if let Some(same) = indices_by_slug
        .into_values()
        .filter(|same| same.len() > 1)
        .min_by_key(|same| same[0])
    {
        let indices = same
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CliDocError::runtime(
            "document_ambiguous_match",
            format!(
                "field `{field}` repeats a slug {} times in `{location}` at indices {indices}",
                same.len()
            ),
        ));
    }
    Ok(slugs)
}

fn compute_enumerate(
    file: &Path,
    key: Option<&str>,
    ctx: &DocumentContext,
    mode: EnumerateMode,
) -> Result<Vec<String>, CliDocError> {
    let input_format = ctx.input_format;
    let (root, doc_format) = read_document_input(file, input_format, ctx.max_bytes)?;
    let base_segments: Vec<String> = match key {
        Some(key) => parse_path(key)?,
        None => Vec::new(),
    };
    let target = match key {
        Some(key) => {
            let (route, found) = locate_with_route(&root, key, ctx.addressing(doc_format))?;
            if ctx.redactor().is_secret_path(&route) {
                return Err(CliDocError::runtime(
                    "document_secret_redacted",
                    "secret subtrees cannot be enumerated".to_string(),
                ));
            }
            found?.clone()
        }
        None => root.clone(),
    };
    let names: Vec<String> = match &target {
        DocumentValue::Null => return Err(null_container_error(key)),
        DocumentValue::Object(map) => map.keys().cloned().collect(),
        DocumentValue::Array(items) => match ctx.list_slugs.as_deref() {
            Some(field) => array_slugs(items, field, key.unwrap_or("<root>"))?,
            None => (0..items.len()).map(|index| index.to_string()).collect(),
        },
        _ => {
            return Err(CliDocError::runtime(
                "document_not_container",
                format!(
                    "path `{}` is a scalar; nothing to enumerate; read it with `value`",
                    key.unwrap_or("<root>")
                ),
            ));
        }
    };
    let mut lines = Vec::with_capacity(names.len());
    for name in names {
        match mode {
            EnumerateMode::Keys => lines.push(name),
            EnumerateMode::Paths => {
                let mut segments = base_segments.clone();
                segments.push(name);
                let path = join_path(&segments);
                if ctx.list_slugs.is_some()
                    && matches!(target, DocumentValue::Array(_))
                    && let Some(slug) = segments.last()
                {
                    agent_first_data::document::validate_array_slug(key.unwrap_or("<root>"), slug)
                        .map_err(CliDocError::Document)?;
                }
                // Never hand back an address this tool cannot then read. A
                // `""` key at the document root joins to the empty string,
                // which names no path at all — emitting it would repeat the
                // defect the empty-segment grammar exists to remove, one
                // level up. Say so instead of printing a blank line the
                // caller will feed back and be refused.
                if path.is_empty() {
                    return Err(CliDocError::runtime(
                        "document_unaddressable_key",
                        "the document root has an empty-string key, which has no path spelling; \
                         read its children by their own paths, or use `keys`"
                            .to_string(),
                    ));
                }
                lines.push(path);
            }
        }
    }
    Ok(lines)
}

/// `set`: write a value at dot-path `key` into `file`, preserving the rest
/// of the document's source formatting. See the `Set` variant's doc comment
/// for the bare-VALUE/`--value-type`/heterogeneous-overwrite-guard contract
/// (§3) and `--secret-from` (D4).
fn compute_set(
    file: &Path,
    key: &str,
    value: SetValue,
    ctx: &DocumentContext,
) -> Result<Value, CliDocError> {
    reject_mutation_dash(file)?;
    let input_format = ctx.input_format;
    let mut doc = DocumentFile::open_capped(file, input_format, ctx.max_bytes)?;
    // Guard the target before consuming a `--secret-from stdin`/`prompt`/`fd:N`
    // source: an unsafe target (symlink, or on unix a hardlink) must be
    // rejected before the secret is read, not after.
    doc.ensure_mutable("set")?;

    let new_value = match value {
        SetValue::Secret(secret_source) => {
            // A secret is always a string, so it gets the bare VALUE guard — and
            // before the source is read. Naming `db` for `db.password` used to
            // replace the whole mapping with the secret.
            let existing = get_path(doc.value(), key, ctx.addressing(doc.format())).ok();
            if let Err(overwrite) = guard_bare_overwrite(existing.as_ref()) {
                let inside = match overwrite {
                    BareOverwrite::Container(_) => "address a field inside it, or ",
                    BareOverwrite::Scalar(_) => "",
                };
                return Err(CliDocError::Usage(format!(
                    "--secret-from would silently {verb} the {found} at `{key}`; \
                 {inside}unset `{key}` first to replace it deliberately",
                    verb = overwrite_verb(overwrite),
                    found = overwrite.found(),
                )));
            }
            DocumentValue::String(read_secret_from(&secret_source)?)
        }
        SetValue::Typed(value) => value,
        SetValue::Bare(raw) => {
            // Heterogeneous-overwrite guard: a bare VALUE is always a string, so writing one over
            // anything that is not already a string rewrites what is there — an
            // argument error, not a coercion decision. Only a brand-new key or an
            // existing string is unguarded. Containers are included: replacing an
            // array with a string used to exit 0 and discard every element.
            let existing = get_path(doc.value(), key, ctx.addressing(doc.format())).ok();
            if let Err(overwrite) = guard_bare_overwrite(existing.as_ref()) {
                let verb = overwrite_verb(overwrite);
                let keep_instruction = if overwrite.found() == "null" {
                    "pass --value-type null without VALUE to keep it".to_string()
                } else {
                    format!("pass --value-type {} to keep it", overwrite.keeps())
                };
                return Err(CliDocError::Usage(format!(
                    "bare VALUE would silently {verb} the {found} at `{key}`; \
                 {keep_instruction}, or pass --value-type string to replace it explicitly",
                    found = overwrite.found(),
                )));
            }
            DocumentValue::String(raw)
        }
    };

    let addressing = ctx.addressing(doc.format());
    doc.set_addressed(key, new_value, addressing)?;
    doc.save()?;
    Ok(json!({
        "code": "document_set",
        "format": doc.format().cli_name(),
        "key": key,
        "path": doc.path().display().to_string(),
    }))
}

/// `add`: append an element to the keyed list at dot-path `key` in `file`,
/// preserving the rest of the document's source formatting. Idempotency:
/// adding a `slug` that already exists is an error (`document_slug_exists`).
fn compute_add(
    file: &Path,
    key: &str,
    slug: &str,
    slug_field: &str,
    fields: &[(String, DocumentValue)],
    ctx: &DocumentContext,
) -> Result<Value, CliDocError> {
    reject_mutation_dash(file)?;
    let input_format = ctx.input_format;
    let mut doc = DocumentFile::open_capped(file, input_format, ctx.max_bytes)?;
    doc.add(key, slug, slug_field, fields)?;
    doc.save()?;
    Ok(json!({
        "code": "document_added",
        "format": doc.format().cli_name(),
        "key": key,
        "slug": slug,
        "path": doc.path().display().to_string(),
    }))
}

/// `remove`: delete the element identified by `slug`/`slug_field` from the
/// keyed list at dot-path `key` in `file`, preserving the rest of the
/// document's source formatting. Idempotency: removing a `slug` that does
/// not exist is an error (`document_slug_not_found`).
fn compute_remove(
    file: &Path,
    key: &str,
    slug: &str,
    slug_field: &str,
    ctx: &DocumentContext,
) -> Result<Value, CliDocError> {
    reject_mutation_dash(file)?;
    let input_format = ctx.input_format;
    let mut doc = DocumentFile::open_capped(file, input_format, ctx.max_bytes)?;
    doc.remove(key, slug, slug_field)?;
    doc.save()?;
    Ok(json!({
        "code": "document_removed",
        "format": doc.format().cli_name(),
        "key": key,
        "slug": slug,
        "path": doc.path().display().to_string(),
    }))
}

/// `unset`: remove the entry at dot-path `key` entirely from `file`,
/// preserving the rest of the document's source formatting. Idempotency:
/// unsetting an absent `key` is an error (`document_path_not_found`).
fn compute_unset(file: &Path, key: &str, ctx: &DocumentContext) -> Result<Value, CliDocError> {
    reject_mutation_dash(file)?;
    let input_format = ctx.input_format;
    let mut doc = DocumentFile::open_capped(file, input_format, ctx.max_bytes)?;
    // `Document::unset` is idempotent, but the `afdata unset` CLI keeps its
    // strict contract: unsetting an absent key is a caught error, so scripts
    // can tell an actual removal from a no-op.
    let addressing = ctx.addressing(doc.format());
    if !doc.unset_addressed(key, addressing)? {
        return Err(DocumentError::PathNotFound {
            path: key.to_string(),
        }
        .into());
    }
    doc.save()?;
    Ok(json!({
        "code": "document_unset",
        "format": doc.format().cli_name(),
        "key": key,
        "path": doc.path().display().to_string(),
    }))
}

// ═══════════════════════════════════════════
// D4: --secret-from stdin|prompt|fd:<N>|env:<VAR>
// ═══════════════════════════════════════════

/// The sources `--secret-from` names.
///
/// `file:` is deliberately absent: `set` is already pointed at a document, and
/// a second document address in the same call reads as an operation on that
/// file rather than a source for the value. What this flag is for is the value
/// that must not appear on argv at all.
fn secret_from_sources() -> SourceSet {
    SourceSet::new([
        SourceScheme::Stdin,
        SourceScheme::Prompt,
        SourceScheme::Fd,
        SourceScheme::Env,
    ])
}

/// Classify the secret source without reading it.
///
/// Shape problems (an unrecognized keyword, a non-numeric `fd:`, an empty
/// `env:` name) are usage errors caught before target or source I/O.
fn parse_secret_from(spec: &str) -> Result<ValueSource, CliDocError> {
    const EXPECTED: &str = "expected stdin, prompt, fd:<N>, or env:<VAR>";
    let sources = secret_from_sources();
    // A source set always documents `literal:VALUE`, which is exactly what
    // this flag refuses, so its summary is swapped for this flag's own list.
    let source = sources.parse(spec).map_err(|error| {
        let detail = error
            .to_string()
            .replace(&sources.syntax_summary(), EXPECTED);
        CliDocError::Usage(format!("invalid --secret-from; {detail}"))
    })?;
    // A bare word that is not a source keyword would otherwise be taken as the
    // secret itself, which is the one thing this flag exists to avoid.
    if matches!(source, ValueSource::Literal(_)) {
        return Err(CliDocError::Usage(format!(
            "invalid --secret-from; {EXPECTED}"
        )));
    }
    Ok(source)
}

/// Read a source that already passed invocation validation.
fn read_secret_from(source: &ValueSource) -> Result<String, CliDocError> {
    source
        .read_secret()
        .map(|secret| secret.expose_secret().to_string())
        .map_err(|error| {
            CliDocError::runtime("document_secret_source_failed", error.message().to_string())
        })
}

#[cfg(test)]
mod cli_registry_tests {
    use super::*;

    #[test]
    fn every_registered_afdata_shape_round_trips() {
        let cli = afdata_cli_spec().unwrap();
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
        let cli = afdata_cli_spec().unwrap();
        let bound = cli.bind_actions(action_handlers()).unwrap();
        let results = bound.call_every_combination();
        assert!(!results.is_empty());
    }

    #[test]
    fn set_conflicts_are_closed_world_errors() {
        let cli = afdata_cli_spec().unwrap();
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
        let cli = afdata_cli_spec().unwrap();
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

#[cfg(all(test, feature = "skill"))]
mod skill_tests {
    use super::*;

    #[test]
    fn parses_and_validates_skill_directory() {
        let cli = afdata_cli_spec().unwrap();
        let parsed = cli
            .resolve_from(["afdata", "skill", "validate", "skills/agent-first-data"])
            .unwrap();
        let agent_first_data::CliOutcome::Run(invocation) = parsed else {
            panic!("expected a resolved skill validation");
        };
        assert_eq!(invocation.action_id(), "skill_validate");
        assert_eq!(invocation.text("input").unwrap(), "skills/agent-first-data");

        let loaded = read_skill_input(Path::new("skills/agent-first-data"), 1024 * 1024);
        assert!(matches!(
            loaded,
            Ok((text, Some(expected_name), _))
                if expected_name == "agent-first-data"
                    && agent_first_data::skill::validate_skill_named(&text, &expected_name).is_ok()
        ));
    }

    #[cfg(feature = "skill-admin")]
    #[test]
    fn resolves_registered_skill_admin_combination() {
        let cli = afdata_cli_spec().unwrap();
        let parsed = cli
            .resolve_from([
                "afdata",
                "skill",
                "status",
                "--agent",
                "opencode",
                "--scope",
                "workspace",
            ])
            .unwrap();
        let agent_first_data::CliOutcome::Run(invocation) = parsed else {
            panic!("expected a resolved skill status");
        };
        assert_eq!(invocation.combination_id(), "skill-status-agent");
        assert_eq!(invocation.action_id(), "skill_status");
        assert_eq!(invocation.text("agent").unwrap(), "opencode");
        assert_eq!(invocation.text("scope").unwrap(), "workspace");
    }

    #[cfg(feature = "skill-admin")]
    #[test]
    fn admin_subcommands_reject_a_validate_only_input_path() {
        let cli = afdata_cli_spec().unwrap();
        let parsed = cli.resolve_from(["afdata", "skill", "status", "some/path"]);
        assert!(parsed.is_err());
    }
}
