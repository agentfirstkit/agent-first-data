//! The `afdata` CLI contract as a table of cases.
//!
//! Each case states everything a call can observe (argv, stdin, an inherited
//! descriptor 3, environment, files) and everything it may change (exit code,
//! exact stdout bytes, the error code on stderr, file contents). A file a case
//! does not list under `after` must be byte-for-byte unchanged, and nothing new
//! may appear beside it.
//!
//! Every case that exits 2 is also required to have left stdin unread: a
//! mistake argv alone can show is reported before any input is consumed.

#![cfg(all(
    unix,
    feature = "cli",
    feature = "toml",
    feature = "yaml",
    feature = "dotenv",
    feature = "ini",
    feature = "markdown",
    feature = "plist"
))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::fs::File;
use std::io::{Seek as _, Write as _};
use std::process::{Command, Stdio};

/// A registry as a program outside Rust would hold it: no version, one secret,
/// one conflict, one command that writes raw bytes.
const REGISTRY: &str = r#"{"$schema":"https://agentfirstkit.com/spec/agent-first-data/cli-spec-v2.schema.json","name":"console",
"lifecycle_output":{"kind":"protocol","formats":["json","plain"],
 "destinations":["split","stderr"],"default_format":"json","default_destination":"split"},
"commands":[
 {"command_path":[],"arguments":[],"combinations":[]},
 {"command_path":["send"],"about":"Send files","arguments":[
  {"argument_id":"file","syntax":{"kind":"positional","index":0},"value_type":{"kind":"string"},"value_name":"FILE","repeatable":true},
  {"argument_id":"retries","syntax":{"kind":"long","name":"--retries"},"value_type":{"kind":"integer"},"value_name":"N","default":2},
  {"argument_id":"token_secret","syntax":{"kind":"long","name":"--token-secret"},"value_type":{"kind":"string"},"value_name":"TOKEN"},
  {"argument_id":"dry_run","syntax":{"kind":"long","name":"--dry-run"},"value_type":{"kind":"flag"}},
  {"argument_id":"all","syntax":{"kind":"long","name":"--all"},"value_type":{"kind":"flag"}}],
 "combinations":[
  {"combination_id":"send","action_id":"send","about":"Send named files","required":["file"],
   "optional":["retries","token_secret","dry_run"],
   "output":{"kind":"protocol","formats":["json","plain"],"destinations":["split","stderr"],
    "default_format":"json","default_destination":"split"}},
  {"combination_id":"send-all","action_id":"send","about":"Send everything","required":["all"],
   "optional":["retries"],"output":{"kind":"raw"}}]}]}"#;

#[test]
fn cli_resolve_judges_argv_against_a_serialized_registry() {
    let refused = |name, argv, exit, error| Case {
        name,
        argv,
        exit,
        error,
        ..CASE
    };
    run_table(&[
        Case {
            name: "resolve answers with values, defaults, order, and output",
            argv: &[
                "cli",
                "resolve",
                "--spec",
                REGISTRY,
                "--",
                "send",
                "a",
                "--token-secret=-s",
                "b",
                "--output",
                "plain",
            ],
            stdout: "{\"action_id\":\"send\",\"argument_order\":[\"file\",\"token_secret\",\"file\"],\
                     \"combination_id\":\"send\",\"command_path\":[\"send\"],\"outcome\":\"run\",\
                     \"output\":{\"destination\":\"split\",\"format\":\"plain\",\"stderr_file\":null,\
                     \"stdout_file\":null},\"values\":{\"dry_run\":false,\"file\":[\"a\",\"b\"],\
                     \"retries\":2,\"token_secret\":\"-s\"}}\n",
            ..CASE
        },
        Case {
            name: "resolve frames every argument of the command for a shell",
            argv: &[
                "cli",
                "resolve",
                "--spec-file",
                "-",
                "--nul",
                "--",
                "send",
                "a\nb",
                "--dry-run",
                "",
            ],
            stdin: REGISTRY,
            stdout: "run\0json\0split\0send\x003\0file\0dry_run\0file\0\
                     file\0many\x002\0a\nb\0\0retries\0one\x001\x002\0token_secret\0one\x000\0\
                     dry_run\0one\x001\0true\0all\0one\x001\0false\0",
            ..CASE
        },
        Case {
            name: "raw output has no format or destination",
            argv: &[
                "cli", "resolve", "--spec", REGISTRY, "--nul", "--", "send", "--all",
            ],
            stdout: "run\0\0\0send\x001\0all\0\
                     file\0many\x000\0retries\0one\x001\x002\0token_secret\0one\x000\0\
                     dry_run\0one\x001\0false\0all\0one\x001\0true\0",
            ..CASE
        },
        Case {
            name: "resolve returns the help text to print",
            argv: &[
                "cli", "resolve", "--spec", REGISTRY, "--nul", "--", "--help", "--output", "plain",
            ],
            stdout: "text\0plain\0split\0\nmore:    console send --help\n\0",
            ..CASE
        },
        refused(
            "a program without a version answers none",
            &["cli", "resolve", "--spec", REGISTRY, "--", "--version"],
            2,
            "cli_unknown_argument",
        ),
        refused(
            "the described program's usage error is the answer",
            &[
                "cli",
                "resolve",
                "--spec",
                REGISTRY,
                "--",
                "send",
                "a",
                "--retries",
                "x",
            ],
            2,
            "cli_invalid_argument_value",
        ),
        refused(
            "a registry that does not compile is not the caller's usage error",
            &["cli", "resolve", "--spec", "{}", "--", "send"],
            1,
            "cli_spec_invalid",
        ),
        refused(
            "a registry that cannot be read",
            &["cli", "resolve", "--spec-file", "absent.json"],
            1,
            "file_io_failed",
        ),
    ]);
}

/// One operand, `token_secret`, offered through every channel a file test can
/// drive, beside a list whose items may come from argv or a file.
const SOURCED_REGISTRY: &str = r#"{"$schema":"https://agentfirstkit.com/spec/agent-first-data/cli-spec-v2.schema.json","name":"console",
"lifecycle_output":{"kind":"raw"},"commands":[{"command_path":[],"arguments":[
 {"argument_id":"token_secret_env","syntax":{"kind":"long","name":"--token-secret-env"},"value_type":{"kind":"string"},"value_name":"VAR","source":{"operand":"token_secret","channel":"env"}},
 {"argument_id":"token_secret_file","syntax":{"kind":"long","name":"--token-secret-file"},"value_type":{"kind":"string"},"value_name":"PATH","source":{"operand":"token_secret","channel":"file"}},
 {"argument_id":"token_secret_fd","syntax":{"kind":"long","name":"--token-secret-fd"},"value_type":{"kind":"integer","range":[3,99]},"value_name":"N","source":{"operand":"token_secret","channel":"fd"}},
 {"argument_id":"note","syntax":{"kind":"long","name":"--note"},"value_type":{"kind":"string"},"value_name":"TEXT","repeatable":true,"source":{"operand":"note","channel":"argv"}},
 {"argument_id":"note_file","syntax":{"kind":"long","name":"--note-file"},"value_type":{"kind":"string"},"value_name":"PATH","repeatable":true,"source":{"operand":"note","channel":"file"}}],
"combinations":[{"combination_id":"run","action_id":"run",
"optional":["token_secret_env","token_secret_file","token_secret_fd","note","note_file"],"groups":[
 {"members":["token_secret_env","token_secret_file","token_secret_fd"]},
 {"members":["note","note_file"],"repeatable":true}],"output":{"kind":"raw"}}]}]}"#;

#[test]
fn cli_resolve_reads_the_sources_a_registry_declares_when_asked() {
    const READ: &[&str] = &[
        "cli",
        "resolve",
        "--spec-file",
        "spec.json",
        "--read-sources",
    ];
    let call = |name, rest: &[&'static str], exit, stdout, error| {
        let argv = [READ, rest].concat();
        check(&Case {
            name,
            argv: argv.leak(),
            stdin: "piped",
            fd3: Some("inherited"),
            env: &[("TOKEN", "from env"), ("EMPTY", "")],
            files: &[
                ("spec.json", SOURCED_REGISTRY),
                ("note.txt", "a\nb\n"),
                ("null.txt", "a\0b"),
            ],
            exit,
            stdout,
            error,
            ..CASE
        });
    };
    let token = "--token-secret-file=-";
    for (name, option, stdout) in [
        (
            "env",
            "--token-secret-env=TOKEN",
            "run\0\0\0run\x001\0token_secret\0token_secret\0one\x001\0from env\0note\0many\x000\0",
        ),
        (
            "empty env",
            "--token-secret-env=EMPTY",
            "run\0\0\0run\x001\0token_secret\0token_secret\0one\x001\0\0note\0many\x000\0",
        ),
        (
            "stdin",
            token,
            "run\0\0\0run\x001\0token_secret\0token_secret\0one\x001\0piped\0note\0many\x000\0",
        ),
        (
            "fd",
            "--token-secret-fd=3",
            "run\0\0\0run\x001\0token_secret\0token_secret\0one\x001\0inherited\0note\0many\x000\0",
        ),
    ] {
        call(name, &["--nul", "--", option], 0, stdout, "");
    }
    call(
        "a list keeps its order across channels",
        &[
            "--nul",
            "--",
            "--note",
            "x",
            "--note-file",
            "note.txt",
            "--note",
            "y",
        ],
        0,
        "run\0\0\0run\x003\0note\0note\0note\0token_secret\0one\x000\0\
         note\0many\x003\0x\0a\nb\n\0y\0",
        "",
    );
    call(
        "JSON names the operand too",
        &["--", "--note-file", "null.txt", "--note", "y"],
        0,
        "{\"action_id\":\"run\",\"argument_order\":[\"note\",\"note\"],\"combination_id\":\"run\",\
         \"command_path\":[],\"outcome\":\"run\",\"output\":{\"destination\":null,\"format\":null,\
         \"stderr_file\":null,\"stdout_file\":null},\"values\":{\"note\":[\"a\\u0000b\",\"y\"]}}\n",
        "",
    );
    call(
        "a NUL cannot be framed",
        &["--nul", "--", "--note-file", "null.txt"],
        1,
        "",
        "cli_unframeable",
    );
    call(
        "an unset variable",
        &["--nul", "--", "--token-secret-env", "ABSENT"],
        1,
        "",
        "value_source_unreadable",
    );
    call(
        "a missing file",
        &["--nul", "--", "--token-secret-file", "absent"],
        1,
        "",
        "file_io_failed",
    );
    call(
        "nothing is read for a refused command line",
        &["--nul", "--", token, "--token-secret-env", "ABSENT"],
        2,
        "",
        CONFLICT,
    );
    // The registry already took stdin, so the operand has nothing to read.
    check(&Case {
        name: "stdin holds the registry",
        argv: &[
            "cli",
            "resolve",
            "--spec-file",
            "-",
            "--read-sources",
            "--",
            "--token-secret-file",
            "-",
        ],
        stdin: SOURCED_REGISTRY,
        exit: 2,
        error: BAD_VALUE,
        consumed: true,
        ..CASE
    });
}

/// `cli resolve` runs exactly the registries `validate` passes. A member the
/// schema does not know is refused: ignored, `reqired` would require nothing.
#[test]
fn cli_resolve_refuses_a_registry_its_schema_does_not_describe() {
    let refusal = |registry: &str, extra: &[&str], code: &str, exit| -> serde_json::Value {
        let output = Command::new(env!("CARGO_BIN_EXE_afdata"))
            .args(["cli", "resolve", "--spec", registry])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(exit), "{registry}: {output:?}");
        assert!(output.stdout.is_empty(), "{registry}");
        let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(event["error"]["code"], code, "{event}");
        event["error"].clone()
    };
    let group = r#"{"members":["note","note_file"],"repeatable":true}"#;
    assert!(SOURCED_REGISTRY.contains(group));
    for (from, to, pointer) in [
        (
            group,
            r#"{"members":["note","note_file"],"reqired":true}"#,
            "/commands/0/combinations/0/groups/1/reqired",
        ),
        (
            r#""range":[3,99]"#,
            r#""rnge":[3,99]"#,
            "/commands/0/arguments/2/value_type/rnge",
        ),
        (
            r#""value_name":"VAR","#,
            r#""value_name":"VAR","sensitive":true,"#,
            "/commands/0/arguments/0/sensitive",
        ),
    ] {
        let registry = SOURCED_REGISTRY.replacen(from, to, 1);
        let error = refusal(&registry, &[], "cli_spec_invalid", 1);
        let pointers: Vec<&str> = error["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|violation| violation["pointer"].as_str().unwrap())
            .collect();
        assert!(
            pointers.iter().any(|found| pointer.starts_with(found)),
            "{pointer}: {error}"
        );
    }
    // Two values for one member leave no answer to which was meant, which the
    // command line alone shows.
    refusal(
        &SOURCED_REGISTRY.replacen(r#""name":"console""#, r#""name":"a","name":"console""#, 1),
        &[],
        "cli_invalid_argument_value",
        2,
    );
    let sink = SOURCED_REGISTRY.replacen(
        r#""lifecycle_output":{"kind":"raw"}"#,
        r#""lifecycle_output":{"kind":"raw","file_sinks":["stdout"]}"#,
        1,
    );
    // The registry itself is sound: `validate` passes it.
    let error = refusal(&sink, &["--nul"], "cli_unframeable", 1);
    assert!(error["message"].as_str().unwrap().contains("file sink"));
}

/// The caller's preference is a default: a shape that does not offer it keeps
/// its own, and a typed `--output` wins.
#[test]
fn cli_resolve_takes_the_callers_default_output() {
    let plan = |argv: &[&str]| {
        let mut all = vec!["cli", "resolve", "--spec", REGISTRY];
        all.extend(argv);
        let output = Command::new(env!("CARGO_BIN_EXE_afdata"))
            .args(&all)
            .output()
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let text = |field: &str| answer["output"][field].as_str().unwrap_or("").to_owned();
        (text("format"), text("destination"))
    };
    let pair = |format: &str, destination: &str| (format.to_owned(), destination.to_owned());
    let preferred = ["--default-output", "plain", "--default-output-to", "stderr"];
    let with = |rest: &[&'static str]| plan(&[&preferred, rest].concat());
    assert_eq!(with(&["--", "send", "a"]), pair("plain", "stderr"));
    assert_eq!(
        with(&["--", "send", "a", "--output", "json"]),
        pair("json", "stderr")
    );
    assert_eq!(with(&["--", "send", "--all"]), pair("", ""));
    let unoffered = ["--default-output", "yaml", "--default-output-to", "stdout"];
    assert_eq!(
        plan(&[&unoffered[..], &["--", "send", "a"]].concat()),
        pair("json", "split")
    );
}

#[test]
fn an_unregistered_combination_says_what_kept_it_from_matching() {
    let message = |argv: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_afdata"))
            .args(argv)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{argv:?}");
        let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(event["error"]["code"], "cli_unregistered_combination");
        event["error"]["message"].as_str().unwrap().to_string()
    };
    let send = |argv: &[&str]| {
        let mut all = vec!["cli", "resolve", "--spec", REGISTRY, "--", "send"];
        all.extend(argv);
        message(&all)
    };
    assert_eq!(
        message(&["emit", "log", "info"]),
        "missing required MESSAGE"
    );
    assert_eq!(
        message(&["validate", "a.json"]),
        "missing required --contract or --schema"
    );
    assert_eq!(send(&["--retries", "3"]), "missing required FILE or --all");
    assert_eq!(
        send(&["--all", "--dry-run"]),
        "--dry-run cannot be used with --all"
    );
    let secret = send(&["--all", "--token-secret", "canary"]);
    assert!(
        secret.contains("--token-secret") && !secret.contains("canary"),
        "{secret}"
    );
    assert_eq!(
        message(&["value", "f", "/a", "--output", "json"]),
        "--output is not accepted: success output is raw bytes"
    );
}

struct Case {
    name: &'static str,
    argv: &'static [&'static str],
    stdin: &'static str,
    /// What descriptor 3 reads. `Some(SAME_AS_STDIN)` shares stdin's handle,
    /// so that the untouched-input check covers the descriptor too.
    fd3: Option<&'static str>,
    env: &'static [(&'static str, &'static str)],
    files: &'static [(&'static str, &'static str)],
    exit: i32,
    stdout: &'static str,
    /// `error.code` on stderr; empty when stderr must be empty.
    error: &'static str,
    /// Files that must differ afterwards, with their new contents.
    after: &'static [(&'static str, &'static str)],
    /// Require stdin to be unread although the exit code is not 2.
    unread: bool,
    /// Do not require stdin to be unread although the exit code is 2: the
    /// refusal belongs to a command line that stdin itself describes.
    consumed: bool,
}

const SAME_AS_STDIN: &str = "<stdin>";

const CASE: Case = Case {
    name: "",
    argv: &[],
    stdin: "",
    fd3: None,
    env: &[],
    files: &[],
    exit: 0,
    stdout: "",
    error: "",
    after: &[],
    unread: false,
    consumed: false,
};

fn check(case: &Case) {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in case.files {
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    // Stdin is a real file so that its offset shows what the child consumed.
    let outside = tempfile::tempdir().unwrap();
    let stdin_path = outside.path().join("stdin");
    File::create(&stdin_path)
        .unwrap()
        .write_all(case.stdin.as_bytes())
        .unwrap();
    let mut stdin = File::open(&stdin_path).unwrap();

    let redirect = match case.fd3 {
        None => "",
        Some(SAME_AS_STDIN) => "exec 3<&0; ",
        Some(content) => {
            std::fs::write(outside.path().join("fd3"), content).unwrap();
            "exec 3<\"$FD3\"; "
        }
    };
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("{redirect}exec \"$0\" \"$@\""))
        .arg(env!("CARGO_BIN_EXE_afdata"))
        .args(case.argv)
        .current_dir(dir.path())
        .env_clear()
        .env("FD3", outside.path().join("fd3"))
        .envs(case.env.iter().copied())
        .stdin(Stdio::from(stdin.try_clone().unwrap()))
        .output()
        .unwrap();

    let name = case.name;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(case.exit),
        "{name}: exit; stderr: {stderr}"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        case.stdout,
        "{name}: stdout; stderr: {stderr}"
    );
    if case.error.is_empty() {
        assert_eq!(stderr, "", "{name}: stderr");
    } else {
        let event: serde_json::Value = serde_json::from_str(&stderr)
            .unwrap_or_else(|_| panic!("{name}: stderr is not one JSON event: {stderr}"));
        assert_eq!(event["kind"], "error", "{name}: {stderr}");
        assert_eq!(event["error"]["code"], case.error, "{name}: {stderr}");
    }
    if (case.exit == 2 && !case.consumed) || case.unread {
        assert_eq!(
            stdin.stream_position().unwrap(),
            0,
            "{name}: stdin was consumed"
        );
    }

    let mut expected: std::collections::BTreeMap<&str, &str> = case.files.iter().copied().collect();
    expected.extend(case.after.iter().copied());
    let mut present = 0;
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let content = std::fs::read_to_string(dir.path().join(&file)).unwrap();
        assert_eq!(
            Some(content.as_str()),
            expected.get(file.as_str()).copied(),
            "{name}: contents of {file}"
        );
        present += 1;
    }
    assert_eq!(present, expected.len(), "{name}: a file disappeared");
}

fn run_table(cases: &[Case]) {
    for case in cases {
        check(case);
    }
}

// ── Argument conflicts and inert arguments ──────────────────────────────────

const DOC: &[(&str, &str)] = &[("d.json", "{\"a\":1,\"list\":[1]}")];
const CONFLICT: &str = "cli_unregistered_combination";
const BAD_VALUE: &str = "cli_invalid_argument_value";
const UNKNOWN: &str = "cli_unknown_argument";

#[test]
fn option_conflicts_are_refused_before_input() {
    let refused = |name, argv, error| Case {
        name,
        argv,
        error,
        files: DOC,
        stdin: "1",
        fd3: Some(SAME_AS_STDIN),
        exit: 2,
        ..CASE
    };
    run_table(&[
        refused(
            "two values for set",
            &["set", "d.json", "/a", "x", "--json-file", "-"],
            CONFLICT,
        ),
        refused(
            "two values for add",
            &["add", "d.json", "/list", "--json-fd", "3", "--text", "x"],
            CONFLICT,
        ),
        refused(
            "two values for emit result",
            &["emit", "result", "--json", "1", "--json-file", "-"],
            CONFLICT,
        ),
        refused("no value for set", &["set", "d.json", "/a"], CONFLICT),
        refused(
            "a schema and a contract",
            &[
                "validate",
                "-",
                "--schema",
                "d.json",
                "--contract",
                "cli-spec",
            ],
            CONFLICT,
        ),
        refused(
            "neither a schema nor a contract",
            &["validate", "-"],
            CONFLICT,
        ),
        refused(
            "one stream named by two items",
            &["array", "--json-file", "-", "--text-file", "-"],
            BAD_VALUE,
        ),
        refused(
            "one descriptor named twice",
            &["array", "--json-fd", "3", "--text-fd", "3"],
            BAD_VALUE,
        ),
        refused(
            "stdin as input and as schema",
            &["validate", "-", "--schema", "-"],
            BAD_VALUE,
        ),
        refused(
            "a repeated field",
            &[
                "object",
                "--field",
                "a",
                "--json-file",
                "-",
                "--field",
                "a",
                "x",
            ],
            BAD_VALUE,
        ),
        refused(
            "two fields in a row",
            &["object", "--field", "a", "--field", "b", "--json-file", "-"],
            CONFLICT,
        ),
        refused(
            "a field with no value",
            &["object", "--field", "a", "--json-file", "-", "--field", "b"],
            CONFLICT,
        ),
        refused(
            "a value with no field",
            &["object", "--json-file", "-"],
            CONFLICT,
        ),
        refused(
            "an option missing its value",
            &["array", "--text", "--json-file", "-"],
            "cli_missing_argument_value",
        ),
        refused(
            "bad inline JSON after a stream",
            &["array", "--json-file", "-", "--json", "{"],
            BAD_VALUE,
        ),
        refused(
            "a descriptor below 3",
            &["array", "--text-fd", "0"],
            BAD_VALUE,
        ),
        refused(
            "an environment name with `=`",
            &["set", "d.json", "/a_secret", "--text-env", "A=B"],
            BAD_VALUE,
        ),
        refused(
            "a prompt where no name can make it a secret",
            &["array", "--text-prompt"],
            UNKNOWN,
        ),
        refused(
            "a prompt for a plain list",
            &["add", "d.json", "/list", "--text-prompt"],
            BAD_VALUE,
        ),
        refused(
            "a prompt beside another value",
            &[
                "set",
                "d.json",
                "/a_secret",
                "--text-prompt",
                "--json-file",
                "-",
            ],
            CONFLICT,
        ),
        refused(
            "a format no build writes",
            &["array", "--json-file", "-", "--to", "plist"],
            BAD_VALUE,
        ),
        refused(
            "a format alias",
            &["read", "-", "--input-format", "yml"],
            BAD_VALUE,
        ),
        refused(
            "editing stdin",
            &["set", "-", "/a", "--json-file", "-"],
            BAD_VALUE,
        ),
        refused(
            "half of an identity declaration",
            &["get", "-", "/list", "--id-at", "/list"],
            BAD_VALUE,
        ),
        refused(
            "an identity nowhere near PATH",
            &["get", "-", "/a", "--id-at", "/list", "--id-field", "id"],
            BAD_VALUE,
        ),
        refused(
            "one array declared twice",
            &[
                "get",
                "-",
                "/list",
                "--id-at",
                "/list",
                "--id-field",
                "id",
                "--id-at",
                "/list",
                "--id-field",
                "n",
            ],
            BAD_VALUE,
        ),
        refused(
            "a protected identity field",
            &[
                "keys",
                "-",
                "/list",
                "--id-at",
                "/list",
                "--id-field",
                "token_secret",
            ],
            BAD_VALUE,
        ),
    ]);
}

#[test]
fn inert_arguments_are_refused() {
    let refused = |name, argv, error| Case {
        name,
        argv,
        error,
        files: DOC,
        stdin: "{}",
        exit: 2,
        ..CASE
    };
    run_table(&[
        refused(
            "routing on a raw read",
            &["read", "-", "--output", "json"],
            CONFLICT,
        ),
        refused(
            "routing on a scalar",
            &["value", "-", "/a", "--output-to", "stdout"],
            CONFLICT,
        ),
        refused("reveal on get", &["get", "-", "--reveal-secret"], UNKNOWN),
        refused(
            "reveal on a structural query",
            &["keys", "-", "--reveal-secret"],
            UNKNOWN,
        ),
        refused(
            "replace without set",
            &["add", "d.json", "/list", "1", "--replace"],
            UNKNOWN,
        ),
        refused(
            "a field on an array",
            &["array", "--field", "a", "x"],
            UNKNOWN,
        ),
        refused(
            "a default on a question",
            &["test", "has", "-", "/a", "--default-text", "x"],
            UNKNOWN,
        ),
        refused(
            "missing-ok without a parent",
            &["values", "-", "/a", "--missing-ok"],
            CONFLICT,
        ),
        refused(
            "a fallback with no PATH",
            &["read", "-", "--default-json", "1"],
            CONFLICT,
        ),
        refused(
            "NUL framing on one value",
            &["value", "-", "/a", "--nul"],
            UNKNOWN,
        ),
    ]);
    run_table(&[
        Case {
            name: "the root takes no read default",
            argv: &["read", "-", "", "--default-json", "1"],
            stdin: "null",
            exit: 2,
            error: BAD_VALUE,
            ..CASE
        },
        Case {
            name: "the root takes no text default",
            argv: &["value", "-", "", "--default-text", "x"],
            stdin: "null",
            exit: 2,
            error: BAD_VALUE,
            ..CASE
        },
        Case {
            name: "the root takes no missing-ok",
            argv: &["count", "-", "", "--missing-ok"],
            stdin: "null",
            exit: 2,
            error: BAD_VALUE,
            ..CASE
        },
    ]);
}

#[test]
fn usage_errors_come_before_domain_errors() {
    run_table(&[
        Case {
            name: "a bad PATH before a missing file",
            argv: &["value", "absent.json", "a"],
            exit: 2,
            error: BAD_VALUE,
            unread: true,
            ..CASE
        },
        Case {
            name: "a bad PATH before stdin is read",
            argv: &["set", "absent.json", "a~2", "--json-file", "-"],
            stdin: "1",
            exit: 2,
            error: BAD_VALUE,
            unread: true,
            ..CASE
        },
        Case {
            name: "a read-only target before the value is read",
            argv: &["set", "p.plist", "/a", "--json-file", "-"],
            files: &[("p.plist", "<plist><dict/></plist>")],
            stdin: "1",
            exit: 1,
            error: "document_unsupported_operation",
            unread: true,
            ..CASE
        },
        Case {
            name: "a missing add target before the value is read",
            argv: &["add", "d.json", "/absent", "--json-file", "-"],
            files: DOC,
            stdin: "1",
            exit: 1,
            error: "document_path_not_found",
            unread: true,
            ..CASE
        },
        Case {
            name: "a prompt for a public field, before anyone is asked",
            argv: &["set", "d.json", "/a", "--text-prompt"],
            files: DOC,
            exit: 2,
            error: BAD_VALUE,
            ..CASE
        },
        Case {
            name: "a root the format cannot hold, before the value is read",
            argv: &["array", "--to", "toml", "--json-file", "-"],
            stdin: "1",
            exit: 1,
            error: "document_unrepresentable",
            unread: true,
            ..CASE
        },
        Case {
            name: "a path deeper than any document",
            argv: &[
                "type",
                "-",
                concat!(
                    "/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a",
                    "/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a",
                    "/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a",
                    "/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a",
                    "/a"
                ),
            ],
            exit: 2,
            error: BAD_VALUE,
            unread: true,
            ..CASE
        },
    ]);
}

// ── 3. Each command's observable output ─────────────────────────────────────

#[test]
fn commands_and_their_framing() {
    const ROWS: &str = r#"{"n":null,"rows":[{"id":"01","v":""},{"id":"-","v":"a\nb"}]}"#;
    let read = |name, argv, stdout| Case {
        name,
        argv,
        stdout,
        stdin: ROWS,
        ..CASE
    };
    run_table(&[
        read(
            "get wraps a redacted result",
            &["get", "-", "/n"],
            "{\"kind\":\"result\",\"result\":{\"code\":\"document\",\"format\":\"json\",\
             \"path\":\"/n\",\"value\":null}}\n",
        ),
        read(
            "read writes a bare document",
            &["read", "-", "/rows/0"],
            "{\"id\":\"01\",\"v\":\"\"}\n",
        ),
        read(
            "value of an empty string is no bytes",
            &["value", "-", "/rows/0/v"],
            "",
        ),
        read(
            "an empty record keeps its separator",
            &["values", "-", "/rows/0/v"],
            "\n",
        ),
        read(
            "values by element order then path order",
            &["values", "-", "/id", "/v", "--each", "/rows", "--nul"],
            "01\0\0-\0a\nb\0",
        ),
        read("keys are literal names", &["keys", "-"], "n\nrows\n"),
        read(
            "paths are reusable",
            &["paths", "-", "/rows"],
            "/rows/0\n/rows/1\n",
        ),
        read("count has no newline", &["count", "-", "/rows"], "2"),
        read("a question writes nothing", &["test", "has", "-", "/n"], ""),
        read("type has no newline", &["type", "-", ""], "object"),
        read(
            "declared identities replace indices",
            &[
                "value",
                "-",
                "/rows/01/id",
                "--id-at",
                "/rows",
                "--id-field",
                "id",
            ],
            "01",
        ),
        read(
            "an identity may look like anything",
            &[
                "value",
                "-",
                "/rows/-/id",
                "--id-at",
                "/rows",
                "--id-field",
                "id",
            ],
            "-",
        ),
        read(
            "enumeration uses the same identities",
            &[
                "paths",
                "-",
                "/rows",
                "--id-at",
                "/rows",
                "--id-field",
                "id",
            ],
            "/rows/01\n/rows/-\n",
        ),
        Case {
            exit: 1,
            error: "document_unframeable",
            ..read(
                "a newline cannot be framed by newlines",
                &["values", "-", "/rows/1/v"],
                "",
            )
        },
        Case {
            exit: 1,
            error: "document_unframeable",
            stdin: r#"{"z":"a\u0000b"}"#,
            ..read(
                "a NUL cannot be framed by NUL",
                &["values", "-", "/z", "--nul"],
                "",
            )
        },
        Case {
            exit: 1,
            error: "document_unframeable",
            stdin: r#"{"z":"a\u0000b"}"#,
            ..read(
                "a NUL on a line is lost in a shell",
                &["values", "-", "/z"],
                "",
            )
        },
        Case {
            name: "path encodes one segment per argument",
            argv: &["path", "a/b", "~", "", "*", "-"],
            stdout: "/a~1b/~0//*/-",
            ..CASE
        },
        Case {
            name: "no segments name the root",
            argv: &["path"],
            stdout: "",
            ..CASE
        },
        Case {
            name: "empty constructors",
            argv: &["object"],
            stdout: "{}\n",
            ..CASE
        },
        Case {
            name: "arrays keep argument order across sources",
            argv: &[
                "array",
                "first",
                "--json-file",
                "-",
                "--text=--",
                "--json=-5",
                "--text-fd",
                "3",
                "",
                "--",
                "--json",
            ],
            stdin: "[null]",
            fd3: Some("fd\n"),
            stdout: "[\"first\",[null],\"--\",-5,\"fd\\n\",\"\",\"--json\"]\n",
            ..CASE
        },
        Case {
            name: "field names are literal",
            argv: &[
                "object",
                "--field",
                "a=b.c #",
                "--json",
                "0",
                "--field=--key",
                "false",
                "--field",
                "",
                "--json",
                "null",
            ],
            stdout: "{\"\":null,\"--key\":\"false\",\"a=b.c #\":0}\n",
            ..CASE
        },
        Case {
            name: "emit result carries the value itself",
            argv: &["emit", "result", "--json", "null"],
            stdout: "{\"kind\":\"result\",\"result\":null}\n",
            ..CASE
        },
        Case {
            name: "emit result does not wrap text",
            argv: &["emit", "result", "hello"],
            stdout: "{\"kind\":\"result\",\"result\":\"hello\"}\n",
            ..CASE
        },
    ]);
}

#[test]
fn edits() {
    const BEFORE: &[(&str, &str)] = &[(
        "d.json",
        r#"{"a":1,"n":null,"t":{"k":1},"list":[1],"rows":[{"id":"x"}]}"#,
    )];
    let refused = |name, argv, exit, error| Case {
        name,
        argv,
        exit,
        error,
        files: BEFORE,
        ..CASE
    };
    run_table(&[
        refused(
            "bare text over a number",
            &["set", "d.json", "/a", "2"],
            2,
            "document_kind_change",
        ),
        refused(
            "a scalar over a container",
            &["set", "d.json", "/t", "--json", "2"],
            2,
            "document_kind_change",
        ),
        refused(
            "a null parent",
            &["set", "d.json", "/n/port", "1"],
            1,
            "document_type_mismatch",
        ),
        refused(
            "a scalar parent",
            &["set", "d.json", "/a/port", "1"],
            1,
            "document_type_mismatch",
        ),
        refused(
            "no array holes",
            &["set", "d.json", "/list/3", "--json", "1"],
            1,
            "document_path_not_found",
        ),
        refused(
            "set does not append",
            &["set", "d.json", "/list/-", "--json", "1"],
            1,
            "document_invalid_path",
        ),
        refused(
            "set cannot assign the root",
            &["set", "d.json", "", "--json", "{}"],
            2,
            BAD_VALUE,
        ),
        refused(
            "add needs an array",
            &["add", "d.json", "/t", "1"],
            1,
            "document_type_mismatch",
        ),
        refused(
            "add keeps identities unique",
            &[
                "add",
                "d.json",
                "/rows",
                "--json",
                "{\"id\":\"x\"}",
                "--id-at",
                "/rows",
                "--id-field",
                "id",
            ],
            1,
            "document_identity_exists",
        ),
        refused(
            "add requires the identity field",
            &[
                "add",
                "d.json",
                "/rows",
                "--json",
                "{}",
                "--id-at",
                "/rows",
                "--id-field",
                "id",
            ],
            1,
            "document_identity_invalid",
        ),
        refused(
            "set cannot change the identity it selected by",
            &[
                "set",
                "d.json",
                "/rows/x/id",
                "--text",
                "y",
                "--id-at",
                "/rows",
                "--id-field",
                "id",
            ],
            1,
            "document_identity_changed",
        ),
        refused(
            "a secret may not arrive on argv",
            &["set", "d.json", "/api_secret", "hunter2"],
            2,
            "document_secret_argv",
        ),
        refused(
            "nor through add",
            &[
                "add",
                "d.json",
                "/list",
                "--json",
                "{\"api_secret\":\"hunter2\"}",
            ],
            2,
            "document_secret_argv",
        ),
        Case {
            stdout: "{\"kind\":\"result\",\"result\":{\"changed\":false,\"code\":\"document_set\",\
                     \"file\":\"d.json\",\"format\":\"json\",\"path\":\"/a\"}}\n",
            files: BEFORE,
            name: "setting the same value changes nothing",
            argv: &["set", "d.json", "/a", "--json", "1"],
            ..CASE
        },
        Case {
            name: "unset of a missing entry is unchanged",
            argv: &["unset", "d.json", "/absent"],
            files: BEFORE,
            stdout: "{\"kind\":\"result\",\"result\":{\"changed\":false,\"code\":\"document_unset\",\
                     \"file\":\"d.json\",\"format\":\"json\",\"path\":\"/absent\"}}\n",
            ..CASE
        },
        refused(
            "unset through a scalar is structural",
            &["unset", "d.json", "/a/b"],
            1,
            "document_type_mismatch",
        ),
    ]);
    const DONE: &str = "{\"kind\":\"result\",\"result\":{\"changed\":true,\"code\":\"document_set\",\
                        \"file\":\"d.toml\",\"format\":\"toml\",\"path\":\"/s/x\"}}\n";
    run_table(&[
        Case {
            name: "set keeps unrelated source",
            argv: &["set", "d.toml", "/s/x", "--json", "2"],
            files: &[("d.toml", "# note\n[s]\nx = 1 # why\n")],
            stdout: DONE,
            after: &[("d.toml", "# note\n[s]\nx = 2 # why\n")],
            ..CASE
        },
        Case {
            name: "set of the same float spelling changes nothing",
            argv: &["set", "d.toml", "/s/x", "--json", "1.5"],
            files: &[("d.toml", "[s]\nx = 1.5\n")],
            stdout: "{\"kind\":\"result\",\"result\":{\"changed\":false,\"code\":\"document_set\",\
                     \"file\":\"d.toml\",\"format\":\"toml\",\"path\":\"/s/x\"}}\n",
            ..CASE
        },
        Case {
            name: "a secret from the environment lands, and the result says nothing of it",
            argv: &["set", "d.json", "/api_secret", "--text-env", "TOKEN"],
            env: &[("TOKEN", "hunter2")],
            files: &[("d.json", "{}")],
            stdout: "{\"kind\":\"result\",\"result\":{\"changed\":true,\"code\":\"document_set\",\
                     \"file\":\"d.json\",\"format\":\"json\",\"path\":\"/api_secret\"}}\n",
            after: &[("d.json", "{\"api_secret\": \"hunter2\"}")],
            ..CASE
        },
        Case {
            name: "an unset variable leaves the file alone",
            argv: &["set", "d.json", "/api_secret", "--text-env", "TOKEN"],
            files: &[("d.json", "{}")],
            exit: 1,
            error: "value_source_unreadable",
            ..CASE
        },
    ]);
}

// ── 4.3 Disclosure ──────────────────────────────────────────────────────────

#[test]
fn disclosure() {
    const SECRET: &str = r#"{"api_secret":{"k":"v"},"u_url":"https://a:pw@h/","rows":[{"home_url":"https://a:pw@h/"}]}"#;
    let refused = |name, argv| Case {
        name,
        argv,
        stdin: SECRET,
        exit: 1,
        error: "document_secret_redacted",
        ..CASE
    };
    run_table(&[
        refused("read of a secret", &["read", "-", "/api_secret"]),
        refused("read of a document holding one", &["read", "-"]),
        refused("value of a credential URL", &["value", "-", "/u_url"]),
        refused("type", &["type", "-", "/api_secret"]),
        refused("count", &["count", "-", "/api_secret"]),
        refused("keys", &["keys", "-", "/api_secret"]),
        refused("paths", &["paths", "-", "/api_secret"]),
        refused(
            "enumeration cannot be bypassed by each",
            &["values", "-", "", "--each", "/api_secret"],
        ),
        refused(
            "credential identifiers are not listed",
            &[
                "keys",
                "-",
                "/rows",
                "--id-at",
                "/rows",
                "--id-field",
                "home_url",
            ],
        ),
        refused(
            "nor as paths",
            &[
                "paths",
                "-",
                "/rows",
                "--id-at",
                "/rows",
                "--id-field",
                "home_url",
            ],
        ),
        refused(
            "nor through each",
            &[
                "values",
                "-",
                "/url",
                "--each",
                "/rows",
                "--id-at",
                "/rows",
                "--id-field",
                "home_url",
            ],
        ),
        Case {
            name: "reveal delivers the original",
            argv: &["value", "-", "/api_secret/k", "--reveal-secret"],
            stdin: SECRET,
            stdout: "v",
            ..CASE
        },
        Case {
            name: "reveal also covers the parent of each",
            argv: &[
                "values",
                "-",
                "",
                "--each",
                "/api_secret",
                "--reveal-secret",
            ],
            stdin: SECRET,
            stdout: "v\n",
            ..CASE
        },
        Case {
            name: "external protected data is not constructed silently",
            argv: &["array", "--json-file", "-"],
            stdin: r#"{"api_secret":"x"}"#,
            exit: 1,
            error: "document_secret_redacted",
            ..CASE
        },
        Case {
            name: "a constructed secret is not taken from argv",
            argv: &["object", "--field", "api_secret", "x"],
            exit: 2,
            error: "document_secret_argv",
            ..CASE
        },
        Case {
            name: "a constructed secret read from elsewhere is written as read",
            argv: &[
                "object",
                "--reveal-secret",
                "--field",
                "api_secret",
                "--text-file",
                "-",
            ],
            stdin: "x",
            stdout: "{\"api_secret\":\"x\"}\n",
            ..CASE
        },
        Case {
            name: "extra secret names apply",
            argv: &["value", "-", "/pin", "--secret-name", "pin"],
            stdin: r#"{"pin":1}"#,
            exit: 1,
            error: "document_secret_redacted",
            ..CASE
        },
        Case {
            name: "emit result is redacted",
            argv: &["emit", "result", "--json-file", "-"],
            stdin: r#"{"api_secret":"x"}"#,
            stdout: "{\"kind\":\"result\",\"result\":{\"api_secret\":\"***\"}}\n",
            ..CASE
        },
    ]);
}

// ── 5.1 Addressing and empty values ─────────────────────────────────────────

/// `Ok` is exact stdout; `Err` is the error code.
type Answer = Result<&'static str, &'static str>;

const MATRIX_DOC: &str = r#"{"nil":null,"empty":"","no":false,"zero":0,"obj":{},"arr":[],
"full":[1],"rows":[{"id":"01"}],"dup":[{"id":"a"},{"id":"a"}]}"#;

const MISSING: Answer = Err("document_path_not_found");
const NO_IDENTITY: Answer = Err("document_identity_not_found");
const THROUGH: Answer = Err("document_type_mismatch");
/// Judged from argv alone, so a usage error.
const NO_POINTER: Answer = Err(BAD_VALUE);
const SYNTAX: Answer = Err("document_invalid_path");
const DUPLICATE: Answer = Err("document_ambiguous_match");
const NULL: Answer = Err("document_null_value");
const NOT_CONTAINER: Answer = Err("document_not_container");
const NOT_SCALAR: Answer = Err("document_not_scalar");

/// path, has, type, count, value, read
const MATRIX: &[(&str, Answer, Answer, Answer, Answer, Answer)] = &[
    ("/absent", Ok("false"), MISSING, MISSING, MISSING, MISSING),
    ("/full/1", Ok("false"), MISSING, MISSING, MISSING, MISSING),
    (
        "/rows/no",
        Ok("false"),
        NO_IDENTITY,
        NO_IDENTITY,
        NO_IDENTITY,
        NO_IDENTITY,
    ),
    ("/nil/x", THROUGH, THROUGH, THROUGH, THROUGH, THROUGH),
    ("/zero/x", THROUGH, THROUGH, THROUGH, THROUGH, THROUGH),
    (
        "/nil~2", NO_POINTER, NO_POINTER, NO_POINTER, NO_POINTER, NO_POINTER,
    ),
    ("/full/00", SYNTAX, SYNTAX, SYNTAX, SYNTAX, SYNTAX),
    ("/full/-", SYNTAX, SYNTAX, SYNTAX, SYNTAX, SYNTAX),
    (
        "/dup/a", DUPLICATE, DUPLICATE, DUPLICATE, DUPLICATE, DUPLICATE,
    ),
    ("/nil", Ok("true"), Ok("null"), NULL, NULL, Ok("null\n")),
    (
        "/empty",
        Ok("true"),
        Ok("string"),
        NOT_CONTAINER,
        Ok(""),
        Ok("\"\"\n"),
    ),
    (
        "/no",
        Ok("true"),
        Ok("boolean"),
        NOT_CONTAINER,
        Ok("false"),
        Ok("false\n"),
    ),
    (
        "/zero",
        Ok("true"),
        Ok("number"),
        NOT_CONTAINER,
        Ok("0"),
        Ok("0\n"),
    ),
    (
        "/obj",
        Ok("true"),
        Ok("object"),
        Ok("0"),
        NOT_SCALAR,
        Ok("{}\n"),
    ),
    (
        "/arr",
        Ok("true"),
        Ok("array"),
        Ok("0"),
        NOT_SCALAR,
        Ok("[]\n"),
    ),
    (
        "/full",
        Ok("true"),
        Ok("array"),
        Ok("1"),
        NOT_SCALAR,
        Ok("[1]\n"),
    ),
];

#[test]
fn addressing_matrix() {
    for &(path, has, kind, count, value, read) in MATRIX {
        // An identity declaration must be related to the PATH it serves.
        let identified = ["/rows", "/dup"]
            .into_iter()
            .find(|array| path.starts_with(array));
        for (command, answer) in [
            ("has", has),
            ("type", kind),
            ("count", count),
            ("value", value),
            ("read", read),
        ] {
            let mut argv = match command {
                "has" => vec!["test", command, "-", path],
                _ => vec![command, "-", path],
            };
            if let Some(array) = identified {
                argv.extend(["--id-at", array, "--id-field", "id"]);
            }
            let output = Command::new(env!("CARGO_BIN_EXE_afdata"))
                .args(&argv)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .and_then(|mut child| {
                    child
                        .stdin
                        .take()
                        .unwrap()
                        .write_all(MATRIX_DOC.as_bytes())?;
                    child.wait_with_output()
                })
                .unwrap();
            let got = if command == "has" && output.stderr.is_empty() {
                assert!(output.stdout.is_empty(), "{argv:?}");
                Ok(match output.status.code() {
                    Some(0) => "true",
                    Some(1) => "false",
                    code => panic!("{argv:?}: {code:?}"),
                }
                .to_owned())
            } else if output.status.success() {
                Ok(String::from_utf8(output.stdout).unwrap())
            } else {
                let judged = command != "has" && answer != NO_POINTER;
                let exit = if judged { 1 } else { 2 };
                assert_eq!(output.status.code(), Some(exit), "{argv:?}");
                assert!(output.stdout.is_empty(), "{argv:?}");
                let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
                Err(event["error"]["code"].as_str().unwrap().to_owned())
            };
            assert_eq!(
                got,
                answer.map(str::to_owned).map_err(str::to_owned),
                "{argv:?}"
            );
        }
    }
}

#[test]
fn fallbacks() {
    const INPUT: &str = r#"{"server":null,"e":"","f":false,"rows":[{"id":"01","ports":[80]}]}"#;
    let ok = |name, argv, stdout| Case {
        name,
        argv,
        stdout,
        stdin: INPUT,
        ..CASE
    };
    let no = |name, argv, error| Case {
        name,
        argv,
        error,
        stdin: INPUT,
        exit: 1,
        ..CASE
    };
    run_table(&[
        ok(
            "read default for a miss",
            &["read", "-", "/x", "--default-json", "[1]"],
            "[1]\n",
        ),
        ok(
            "read default for null",
            &["read", "-", "/server", "--default-json", "2"],
            "2\n",
        ),
        ok(
            "false survives a default",
            &["read", "-", "/f", "--default-json", "true"],
            "false\n",
        ),
        ok(
            "text default for a miss",
            &["value", "-", "/x", "--default-text", "d"],
            "d",
        ),
        ok(
            "text default for null",
            &["value", "-", "/server", "--default-text", ""],
            "",
        ),
        ok(
            "an empty string survives",
            &["value", "-", "/e", "--default-text", "d"],
            "",
        ),
        ok(
            "each selected position keeps a record",
            &["values", "-", "/x", "/e", "/f", "--default-text", "d"],
            "d\n\nfalse\n",
        ),
        ok(
            "count of a miss",
            &["count", "-", "/x", "--missing-ok"],
            "0",
        ),
        ok(
            "count of null",
            &["count", "-", "/server", "--missing-ok"],
            "0",
        ),
        ok("keys of a miss", &["keys", "-", "/x", "--missing-ok"], ""),
        ok(
            "paths of null",
            &["paths", "-", "/server", "--missing-ok"],
            "",
        ),
        ok(
            "each under a miss",
            &["values", "-", "/a", "--each", "/x", "--missing-ok"],
            "",
        ),
        ok(
            "indices without a declaration",
            &["value", "-", "/rows/0/ports/0"],
            "80",
        ),
        no(
            "a default repairs no structure",
            &["value", "-", "/server/port", "--default-text", "d"],
            "document_type_mismatch",
        ),
        no(
            "nor for read",
            &["read", "-", "/server/port", "--default-json", "1"],
            "document_type_mismatch",
        ),
        no(
            "count of a scalar stays wrong",
            &["count", "-", "/f", "--missing-ok"],
            "document_not_container",
        ),
        no(
            "each tolerates its parent, not a leaf",
            &["values", "-", "/x", "--each", "/rows", "--missing-ok"],
            "document_path_not_found",
        ),
    ]);
}

// ── 5.3 What each backend reads, encodes, and edits ─────────────────────────

/// name, extra argv, file, source, the source after `set PATH 2`, or the refusal
type Backend = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
    &'static str,
    Result<&'static str, &'static str>,
);

const PLIST: &str = "<?xml version=\"1.0\"?>\n<plist version=\"1.0\"><dict><key>a</key>\
                     <string>1</string></dict></plist>\n";

const BACKENDS: &[Backend] = &[
    (
        "json",
        &[],
        "d.json",
        "{\"a\":\"1\"}\n",
        "/a",
        Ok("{\"a\":\"2\"}\n"),
    ),
    (
        "toml",
        &[],
        "d.toml",
        "a = \"1\" # c\n",
        "/a",
        Ok("a = \"2\" # c\n"),
    ),
    (
        "yaml",
        &[],
        "d.yaml",
        "a: '1' # c\n",
        "/a",
        Ok("a: \"2\" # c\n"),
    ),
    ("dotenv", &[], ".env", "# c\na=1\n", "/a", Ok("# c\na=2\n")),
    ("ini", &[], "d.ini", "; c\na=1\n", "/a", Ok("; c\na=2\n")),
    (
        "toml frontmatter",
        &["--input-format", "toml-frontmatter"],
        "d.md",
        "+++\na = \"1\"\n+++\n# Body\r\n",
        "/a",
        Ok("+++\na = \"2\"\n+++\n# Body\r\n"),
    ),
    (
        "yaml frontmatter",
        &["--input-format", "yaml-frontmatter"],
        "d.md",
        "---\na: '1'\n---\n# Body\n",
        "/a",
        Ok("---\na: \"2\"\n---\n# Body\n"),
    ),
    (
        "markdown",
        &["--input-format", "markdown"],
        "d.md",
        "1\n",
        "/preamble/paragraph/0/text",
        // Its input format list for edits does not offer it at all.
        Err("cli_invalid_argument_value"),
    ),
    (
        "plist",
        &[],
        "p.plist",
        PLIST,
        "/a",
        Err("document_unsupported_operation"),
    ),
];

#[test]
fn every_backend_reads_and_edits_or_refuses() {
    for &(name, format, file, source, path, edited) in BACKENDS {
        let read_path = path;
        let run = |args: &[&str], dir: &std::path::Path| {
            Command::new(env!("CARGO_BIN_EXE_afdata"))
                .args(args)
                .args(format)
                .current_dir(dir)
                .output()
                .unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(file), source).unwrap();
        let output = run(&["value", file, read_path], dir.path());
        assert_eq!(output.stdout, b"1", "{name}: read {output:?}");

        let output = run(&["set", file, path, "2"], dir.path());
        let after = std::fs::read_to_string(dir.path().join(file)).unwrap();
        match edited {
            Ok(expected) => {
                assert!(output.status.success(), "{name}: {output:?}");
                assert_eq!(after, expected, "{name}");
            }
            Err(code) => {
                assert!(output.stdout.is_empty(), "{name}: {output:?}");
                let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
                assert_eq!(event["error"]["code"], code, "{name}");
                assert_eq!(after, source, "{name}: a refused edit changed the file");
            }
        }
    }
}

#[test]
fn new_encodings() {
    let encode = |name, argv, stdin, stdout| Case {
        name,
        argv,
        stdin,
        stdout,
        ..CASE
    };
    let refused = |name, argv, stdin| Case {
        name,
        argv,
        stdin,
        exit: 1,
        error: "document_unrepresentable",
        ..CASE
    };
    const FLAT: &str = r#"{"a":"x"}"#;
    const TYPED: &str = r#"{"f":1.50,"i":2}"#;
    run_table(&[
        encode("json", &["read", "-"], TYPED, "{\"f\":1.50,\"i\":2}\n"),
        encode(
            "toml",
            &["read", "-", "--to", "toml"],
            TYPED,
            "f = 1.5\ni = 2\n",
        ),
        encode(
            "yaml",
            &["read", "-", "--to", "yaml"],
            TYPED,
            "f: 1.50\ni: 2\n",
        ),
        encode("dotenv", &["read", "-", "--to", "dotenv"], FLAT, "a=x\n"),
        encode("ini", &["read", "-", "--to", "ini"], FLAT, "a=x\n"),
        encode(
            "from TOML floats",
            &["read", "-", "--input-format", "toml", "--to", "yaml"],
            "f = -0.0\n",
            "f: -0.0\n",
        ),
        refused(
            "digits TOML would round",
            &["read", "-", "--to", "toml"],
            r#"{"f":0.1000000000000000000001}"#,
        ),
        refused(
            "an integer beyond TOML",
            &["read", "-", "--to", "toml"],
            r#"{"f":99999999999999999999}"#,
        ),
        refused(
            "null in TOML",
            &["read", "-", "--to", "toml"],
            r#"{"a":null}"#,
        ),
        refused(
            "a scalar root in TOML",
            &["read", "-", "/a", "--to", "toml"],
            FLAT,
        ),
        refused(
            "a number in dotenv",
            &["read", "-", "--to", "dotenv"],
            r#"{"a":1}"#,
        ),
        refused(
            "nesting in dotenv",
            &["read", "-", "--to", "dotenv"],
            r#"{"a":{}}"#,
        ),
        refused(
            "deep nesting in INI",
            &["read", "-", "--to", "ini"],
            r#"{"a":{"b":{}}}"#,
        ),
        Case {
            name: "a non-finite number in JSON",
            argv: &["read", "-", "--input-format", "toml"],
            stdin: "a = inf\n",
            exit: 1,
            error: "document_non_finite_number",
            ..CASE
        },
    ]);
}

// ── 4.3 The one input budget ────────────────────────────────────────────────

#[test]
fn input_budget() {
    const PARTS: &[(&str, &str)] = &[("a", "12"), ("b", "34")];
    run_table(&[
        Case {
            name: "exactly at the limit",
            argv: &["array", "--text-file", "a", "--max-input-bytes", "2"],
            files: PARTS,
            stdout: "[\"12\"]\n",
            ..CASE
        },
        Case {
            name: "one byte over",
            argv: &["array", "--text-file", "a", "--max-input-bytes", "1"],
            files: PARTS,
            exit: 1,
            error: "input_too_large",
            ..CASE
        },
        Case {
            name: "small sources add up, exactly",
            argv: &[
                "array",
                "--text-file",
                "a",
                "--text-file",
                "b",
                "--text-fd",
                "3",
                "--json-file",
                "-",
                "--max-input-bytes",
                "7",
            ],
            files: PARTS,
            fd3: Some("56"),
            stdin: "7",
            stdout: "[\"12\",\"34\",\"56\",7]\n",
            ..CASE
        },
        Case {
            name: "small sources add up to one too many",
            argv: &[
                "array",
                "--text-file",
                "a",
                "--text-file",
                "b",
                "--max-input-bytes",
                "3",
            ],
            files: PARTS,
            exit: 1,
            error: "input_too_large",
            ..CASE
        },
        Case {
            name: "the target document is charged before the value",
            argv: &[
                "set",
                "d.json",
                "/a",
                "--json-file",
                "-",
                "--max-input-bytes",
                "8",
            ],
            files: &[("d.json", "{\"a\":1}")],
            stdin: "22",
            exit: 1,
            error: "input_too_large",
            ..CASE
        },
        Case {
            name: "a document over the limit",
            argv: &["read", "-", "--max-input-bytes", "1"],
            stdin: "22",
            exit: 1,
            error: "input_too_large",
            ..CASE
        },
        Case {
            name: "a schema shares the budget",
            argv: &["validate", "-", "--schema", "s", "--max-input-bytes", "3"],
            files: &[("s", "{}")],
            stdin: "{}",
            exit: 1,
            error: "input_too_large",
            ..CASE
        },
        Case {
            name: "zero is not a budget",
            argv: &["array", "--max-input-bytes", "0"],
            exit: 2,
            error: BAD_VALUE,
            ..CASE
        },
        Case {
            name: "a budget beyond the integer range",
            argv: &["array", "--max-input-bytes", "9223372036854775808"],
            exit: 2,
            error: BAD_VALUE,
            ..CASE
        },
    ]);
}

// ── Deep nesting ────────────────────────────────────────────────────────────

#[test]
fn deep_nesting_is_refused_not_overflowed() {
    let deep = |open: &str, close: &str| open.repeat(100_000) + &close.repeat(100_000);
    let binary = {
        // 100000 nested one-element arrays, as a binary property list.
        const COUNT: u32 = 100_000;
        let mut bytes = b"bplist00".to_vec();
        let mut offsets = Vec::new();
        for index in 0..COUNT {
            offsets.push(u32::try_from(bytes.len()).unwrap());
            if index + 1 < COUNT {
                bytes.push(0xA1);
                bytes.extend((index + 1).to_be_bytes());
            } else {
                bytes.push(0xA0);
            }
        }
        let table = bytes.len() as u64;
        for offset in offsets {
            bytes.extend(offset.to_be_bytes());
        }
        bytes.extend([0, 0, 0, 0, 0, 0, 4, 4]);
        bytes.extend(u64::from(COUNT).to_be_bytes());
        bytes.extend(0u64.to_be_bytes());
        bytes.extend(table.to_be_bytes());
        bytes
    };
    let cases: [(&str, &[&str], Vec<u8>); 7] = [
        ("d.json", &[], deep("[", "]").into_bytes()),
        ("d.yaml", &[], deep("[", "]").into_bytes()),
        ("d.toml", &[], format!("a={}", deep("[", "]")).into_bytes()),
        (
            "d.md",
            &["--input-format", "markdown"],
            ("> ".repeat(100_000) + "x").into_bytes(),
        ),
        (
            "d.plist",
            &[],
            format!("<plist>{}</plist>", deep("<array>", "</array>")).into_bytes(),
        ),
        ("b.plist", &[], binary),
        (
            "l.json",
            &[],
            // Unterminated: nothing may recurse while giving up.
            "{\"a\":".repeat(100_000).into_bytes(),
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (file, extra, content) in cases {
        std::fs::write(dir.path().join(file), content).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_afdata"))
            .args(["type", file])
            .args(extra)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{file}: {:?}", output.status);
        assert!(output.stdout.is_empty(), "{file}");
        let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(event["kind"], "error", "{file}");
    }
}

/// A secret's name and whether it is set are public in every read; what it
/// holds, its type included, is not.
#[test]
fn a_secrets_presence_is_public_and_its_content_is_not() {
    const HELD: &str = r#"{"api_secret":"canary","unset_secret":null}"#;
    let answered = |name, argv, stdout| Case {
        name,
        argv,
        stdin: HELD,
        stdout,
        ..CASE
    };
    run_table(&[
        answered("has a set secret", &["test", "has", "-", "/api_secret"], ""),
        answered(
            "has an unset secret",
            &["test", "has", "-", "/unset_secret"],
            "",
        ),
        answered(
            "has no missing secret",
            &["test", "has", "-", "/gone_secret", "--not"],
            "",
        ),
        answered(
            "type of an unset secret",
            &["type", "-", "/unset_secret"],
            "null",
        ),
        answered(
            "an unset secret takes the default",
            &["value", "-", "/unset_secret", "--default-text", "d"],
            "d",
        ),
        answered(
            "a missing secret takes the default",
            &["value", "-", "/gone_secret", "--default-text", "d"],
            "d",
        ),
        Case {
            exit: 1,
            error: "document_secret_redacted",
            ..answered(
                "a set secret does not",
                &["value", "-", "/api_secret", "--default-text", "d"],
                "",
            )
        },
    ]);
}
