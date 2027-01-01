#![cfg(feature = "cli")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::expect_used,
    clippy::bool_assert_comparison
)]
//! CLI integration tests for afdata's document read/edit commands
//! (`get`/`read`/`value`/`paths`/`keys`/`set`/`add`/`unset`), the
//! constructors (`object`/`array`/`path`), and the
//! post-redesign protocol-tool surface (`lint`/`validate`/`render`/`skill`).
//!
//! Every test invoking `CARGO_BIN_EXE_afdata` lives in this file, gated on
//! the `cli` feature (the bin target's `required-features`), so the file
//! still compiles when `cli` is disabled.
//!
//! Coverage is grouped by the document CLI's design invariants (D1–D7 and
//! R1–R7), including paths/keys, defaults, exact value types, and number
//! literal fidelity.

use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::TempDir;

#[cfg(feature = "yaml")]
use agent_first_data::document::Format;

fn afdata() -> Command {
    Command::new(env!("CARGO_BIN_EXE_afdata"))
}

fn run(args: &[&str]) -> std::process::Output {
    afdata().args(args).output().expect("failed to run afdata")
}

fn run_with_stdin(args: &[&str], stdin: &[u8]) -> std::process::Output {
    let mut child = afdata()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn afdata");
    {
        let mut handle = child.stdin.take().expect("stdin handle");
        // The child may reject its arguments and exit before reading stdin —
        // e.g. a raw-scalar command rejecting a non-default `--output-to` — which
        // closes the read end of the pipe first. A BrokenPipe on this write is
        // that expected early exit, not a test failure; the assertions below run
        // against the child's actual exit + output.
        match handle.write_all(stdin) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {}
            Err(err) => panic!("failed to write stdin: {err}"),
        }
    }
    child.wait_with_output().expect("failed to wait for afdata")
}

fn json_stdout(output: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|err| panic!("stdout is not JSON: {err}: {:?}", output.stdout))
}

fn json_stderr(output: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&output.stderr)
        .unwrap_or_else(|err| panic!("stderr is not JSON: {err}: {:?}", output.stderr))
}

fn write_temp(dir: &TempDir, name: &str, contents: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, contents).unwrap();
    path.to_str().unwrap().to_string()
}

const OVERSIZED_DOCUMENT_CANARY: &str = "oversized_document_secret_canary";

fn write_oversized_document(dir: &TempDir) -> String {
    use agent_first_data::document::DEFAULT_MAX_BYTES;

    let path = dir.path().join("oversized.json");
    let mut file = std::fs::File::create(&path).unwrap();
    write!(
        file,
        "{{\"api_key_secret\":\"{OVERSIZED_DOCUMENT_CANARY}\",\"plain_value\":1,\"items\":[{{\"id\":\"existing\"}}]}}"
    )
    .unwrap();
    // A sparse file exercises the metadata cap without allocating/writing a
    // large fixture. The stable size error must precede document parsing.
    file.set_len(DEFAULT_MAX_BYTES + 1).unwrap();
    assert_eq!(DEFAULT_MAX_BYTES, 16 * 1024 * 1024);
    path.to_str().unwrap().to_string()
}

fn directory_entries(dir: &TempDir) -> Vec<std::ffi::OsString> {
    let mut entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    entries.sort();
    entries
}

fn assert_document_too_large(output: &std::process::Output, command: &str) {
    assert_eq!(output.status.code(), Some(1), "{command}: {output:?}");
    assert!(output.stdout.is_empty(), "{command}: {output:?}");
    let response = json_stderr(output);
    assert_eq!(response["kind"], "error", "{command}: {response}");
    assert_eq!(
        response["error"]["code"], "input_too_large",
        "{command}: {response}"
    );
    // Mutations refuse `-`, so the hint offers only the flag.
    assert_eq!(
        response["error"]["hint"], "raise the limit with --max-input-bytes BYTES",
        "{command}: {response}"
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(OVERSIZED_DOCUMENT_CANARY),
        "{command} echoed document contents"
    );
}

#[test]
fn oversized_document_reads_are_rejected_without_echoing_contents() {
    let dir = TempDir::new().unwrap();
    let config_path = write_oversized_document(&dir);
    let original = std::fs::read(&config_path).unwrap();
    let entries = directory_entries(&dir);
    for arguments in [
        vec!["get", config_path.as_str()],
        vec!["read", "--raw", config_path.as_str()],
        vec![
            "read",
            "--raw",
            "--to",
            "text",
            config_path.as_str(),
            "/plain_value",
        ],
        vec![
            "query",
            "--raw",
            config_path.as_str(),
            "--select",
            "/plain_value",
        ],
        vec!["type", "--raw", config_path.as_str()],
        vec!["count", "--raw", config_path.as_str()],
        vec!["paths", "--raw", "--to", "lines", config_path.as_str()],
        vec!["keys", "--raw", "--to", "lines", config_path.as_str()],
    ] {
        let command = arguments[0];
        let output = run(&arguments);
        assert_document_too_large(&output, command);
        assert!(
            std::fs::read(&config_path).unwrap() == original,
            "{command} changed the document"
        );
        assert_eq!(
            directory_entries(&dir),
            entries,
            "{command} changed the directory"
        );
    }
}

#[test]
fn oversized_document_mutations_leave_the_file_and_directory_unchanged() {
    let dir = TempDir::new().unwrap();
    let config_path = write_oversized_document(&dir);
    let original = std::fs::read(&config_path).unwrap();
    let entries = directory_entries(&dir);
    for arguments in [
        vec!["set", config_path.as_str(), "/plain_value", "--json", "2"],
        vec!["add", config_path.as_str(), "/items", "new"],
        vec!["unset", config_path.as_str(), "/api_key_secret"],
    ] {
        let command = arguments[0];
        let output = run(&arguments);
        assert_document_too_large(&output, command);
        assert!(
            std::fs::read(&config_path).unwrap() == original,
            "{command} changed the document"
        );
        assert_eq!(
            directory_entries(&dir),
            entries,
            "{command} left a temporary file"
        );
    }
}

#[test]
fn max_file_bytes_must_be_a_positive_byte_count() {
    let dir = TempDir::new().unwrap();
    let config_path = write_temp(&dir, "budget.json", r#"{"plain_value":1}"#);
    for bad in ["0", "-1"] {
        for arguments in [
            vec!["get", config_path.as_str(), "--max-input-bytes", bad],
            vec![
                "unset",
                config_path.as_str(),
                "/plain_value",
                "--max-input-bytes",
                bad,
            ],
            vec!["lint", config_path.as_str(), "--max-input-bytes", bad],
        ] {
            let output = run(&arguments);
            assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
            assert!(output.stdout.is_empty(), "{arguments:?}");
            let response = json_stderr(&output);
            // The registry's range refuses it, before the file is opened.
            assert_eq!(
                response["error"]["code"], "cli_invalid_argument_value",
                "{response}"
            );
        }
    }
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        r#"{"plain_value":1}"#
    );
}

/// Removing the first element of a commented TOML array keeps every comment
/// that is not the removed element's own, and grows a table inside an inline
/// table with ordinary spacing.
#[cfg(feature = "toml")]
#[test]
fn toml_edits_keep_comments_and_inline_spacing() {
    let dir = TempDir::new().unwrap();
    for (contents, expected) in [
        (
            "a = [\n  1, # one\n  # about two\n  2,\n]\n",
            "a = [\n  # about two\n  2,\n]\n",
        ),
        (
            "a = [ # header\n  # about one\n  1,\n  2,\n]\n",
            "a = [ # header\n  2,\n]\n",
        ),
        ("a = [ 1, 2 ]\n", "a = [ 2 ]\n"),
    ] {
        let path = write_temp(&dir, "array.toml", contents);
        let output = run(&["unset", path.as_str(), "/a/0"]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    let path = write_temp(&dir, "inline.toml", "a = { b = 1 }\n");
    let output = run(&["set", path.as_str(), "/a/c/d", "--json", "2"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "a = { b = 1, c = { d = 2 } }\n"
    );
}

/// Appending to an array of tables adds a table; nothing else can be an element.
#[cfg(feature = "toml")]
#[test]
fn toml_append_to_an_array_of_tables_adds_a_table() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "tables.toml", "[[x]]\nk = 1\n");
    let output = run(&["add", path.as_str(), "/x", "--json", "{\"k\":2}"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[[x]]\nk = 1\n\n[[x]]\nk = 2\n"
    );
    let contents = std::fs::read_to_string(&path).unwrap();
    for arguments in [
        vec!["add", path.as_str(), "/x", "--json", "3"],
        vec!["set", path.as_str(), "/x/0", "--replace", "--json", "3"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        let response = json_stderr(&output);
        assert_eq!(
            response["error"]["code"], "document_unsupported_operation",
            "{response}"
        );
        let message = response["error"]["message"].as_str().unwrap();
        assert!(message.contains("array of tables"), "{message}");
        assert!(!message.contains("non-table"), "{message}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
    }
}

/// An empty YAML flow sequence takes any string, including one with a
/// character YAML only allows escaped, and reads it back unchanged.
#[cfg(feature = "yaml")]
#[test]
fn yaml_append_to_an_empty_flow_sequence_escapes_what_yaml_forbids_raw() {
    let dir = TempDir::new().unwrap();
    for (contents, array, element) in [
        ("[]\n", "", "/0"),
        ("- []\n", "/0", "/0/0"),
        ("items: []\n", "/items", "/items/0"),
    ] {
        for text in ["a\u{7f}b", "c1\u{85}\u{9f}", "plain"] {
            let path = write_temp(&dir, "list.yaml", contents);
            let output = run(&["add", path.as_str(), array, text]);
            assert_eq!(
                output.status.code(),
                Some(0),
                "{contents:?} {text:?}: {output:?}"
            );
            let read = run(&["read", "--raw", "--to", "text", path.as_str(), element]);
            assert_eq!(read.status.code(), Some(0), "{read:?}");
            assert_eq!(String::from_utf8(read.stdout).unwrap(), text);
        }
    }
}

/// `{ }` is as empty as `{}`, so parents grow inside either.
#[cfg(feature = "yaml")]
#[test]
fn yaml_creates_parents_inside_an_empty_flow_mapping_with_inner_space() {
    let dir = TempDir::new().unwrap();
    for contents in ["α: {}\n", "α: { }\n"] {
        let path = write_temp(&dir, "map.yaml", contents);
        let output = run(&["set", path.as_str(), "/α/γ/δ", "x"]);
        assert_eq!(output.status.code(), Some(0), "{contents:?}: {output:?}");
        let read = run(&["read", "--raw", "--to", "text", path.as_str(), "/α/γ/δ"]);
        assert_eq!(read.stdout, b"x", "{contents:?}: {read:?}");
    }
}

/// An edit that would land behind a YAML alias names the alias and the rule,
/// and leaks nothing of the YAML library's own vocabulary.
#[cfg(feature = "yaml")]
#[test]
fn yaml_edits_through_an_alias_name_the_alias() {
    let dir = TempDir::new().unwrap();
    for (contents, arguments) in [
        ("a: &x {k: 1}\nb: *x\n", vec!["set", "/b/n", "v"]),
        ("a: &x {k: 1}\nb: *x\n", vec!["set", "/b/k", "--json", "2"]),
        ("a: &x {k: 1}\nb: *x\n", vec!["unset", "/b/k"]),
        ("- &x {k: 1}\n- *x\n", vec!["set", "/1/n", "v"]),
        ("l:\n  - &x [1]\n  - *x\n", vec!["add", "/l/1", "2"]),
    ] {
        let path = write_temp(&dir, "alias.yaml", contents);
        let mut full = vec![arguments[0], path.as_str()];
        full.extend(&arguments[1..]);
        let output = run(&full);
        assert_eq!(output.status.code(), Some(1), "{full:?}: {output:?}");
        let response = json_stderr(&output);
        assert_eq!(
            response["error"]["code"], "document_shared_node",
            "{full:?}: {response}"
        );
        let message = response["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("reached through the alias `*x`")
                && message.contains("change every alias of it"),
            "{full:?}: {message}"
        );
        assert!(
            !message.contains("materialise") && !message.contains("parse error"),
            "{full:?}: {message}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
    }
}

#[test]
fn bare_relative_document_mutation_commits_and_reports_success() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.json"), r#"{"port":993}"#).unwrap();

    let output = afdata()
        .current_dir(dir.path())
        .args(["set", "config.json", "/port", "--json", "1024"])
        .output()
        .expect("failed to run afdata");

    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config.json")).unwrap(),
        r#"{"port":1024}"#
    );
}

// ═══════════════════════════════════════════
// Shell authoring kit and scalar event emission
// ═══════════════════════════════════════════

#[test]
fn test_shell_bash_outputs_embedded_source() {
    let output = run(&["shell", "bash"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    assert_eq!(output.stdout, include_bytes!("../shell/afdata.sh"));
    let zsh = run(&["shell", "zsh"]);
    assert!(zsh.status.success(), "{zsh:?}");
    assert!(zsh.stderr.is_empty());
    assert_eq!(zsh.stdout, include_bytes!("../shell/afdata.sh"));
    let ps = run(&["shell", "powershell"]);
    assert!(ps.status.success(), "{ps:?}");
    assert!(ps.stderr.is_empty());
    assert_eq!(ps.stdout, include_bytes!("../shell/afdata.ps1"));
}

#[test]
fn test_shell_bash_rejects_output_to_override() {
    let output = run(&["shell", "bash", "--output-to", "stdout"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let response = json_stderr(&output);
    assert_eq!(response["error"]["code"], "cli_unregistered_combination");
}

#[test]
fn test_emit_log_uses_diagnostic_stream() {
    let output = run(&["emit", "log", "info", "building project"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty());
    let response = json_stderr(&output);
    assert_eq!(response["kind"], "log");
    assert_eq!(response["log"]["level"], "info");
    assert_eq!(response["log"]["message"], "building project");
    assert!(response.get("trace").is_none());
}

#[test]
fn test_emit_result_uses_stdout() {
    let output = run(&["emit", "result", "build complete"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let response = json_stdout(&output);
    assert_eq!(response["kind"], "result");
    assert_eq!(response["result"], "build complete");
}

#[test]
fn test_emit_error_uses_stderr_and_failure_status() {
    let output = run(&[
        "emit",
        "error",
        "build_failed",
        "build failed",
        "--hint",
        "inspect the child output",
        "--retryable",
        "true",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let response = json_stderr(&output);
    assert_eq!(response["kind"], "error");
    assert_eq!(response["error"]["code"], "build_failed");
    assert_eq!(response["error"]["message"], "build failed");
    assert_eq!(response["error"]["hint"], "inspect the child output");
    assert_eq!(response["error"]["retryable"], true);
}

#[test]
fn test_emit_rejects_unknown_log_level_as_usage_error() {
    let output = run(&["emit", "log", "notice", "building project"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let response = json_stderr(&output);
    assert_eq!(response["error"]["code"], "cli_invalid_argument_value");
}

#[test]
fn test_emit_honors_unified_destination_and_output_format() {
    let output = run(&[
        "emit",
        "log",
        "warn",
        "build delayed",
        "--output-to",
        "stdout",
        "--output",
        "yaml",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let text = String::from_utf8(output.stdout).expect("YAML output must be UTF-8");
    assert!(text.contains("kind: \"log\""), "{text}");
    assert!(text.contains("level: \"warn\""), "{text}");
    assert!(text.contains("message: \"build delayed\""), "{text}");
}

#[test]
fn test_cli_parse_error_does_not_trust_unresolved_destination() {
    let output = run(&[
        "emit",
        "log",
        "notice",
        "building project",
        "--output-to",
        "stdout",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "cli_invalid_argument_value"
    );
}

// ═══════════════════════════════════════════
// D1: FILE|- is always the first positional; mutation rejects `-`
// ═══════════════════════════════════════════

#[test]
fn test_stdin_dash_defaults_to_json() {
    let output = run_with_stdin(&["get", "-"], br#"{"a":1}"#);
    assert!(output.status.success(), "{output:?}");
    let response = json_stdout(&output);
    assert_eq!(response["result"]["format"], "json");
    assert_eq!(response["result"]["value"]["a"], 1);
}

#[test]
fn test_omitted_input_is_a_cli_parse_error_not_implicit_stdin() {
    // D1 killed the old implicit-stdin-when-omitted fallback: FILE is a
    // required positional now, so omitting it is a parse error (exit 1),
    // not a silent attempt to read stdin.
    let output = run(&["get"]);
    assert_eq!(output.status.code(), Some(1));
}

#[cfg(feature = "yaml")]
#[test]
fn test_input_format_override_applies_to_stdin() {
    let output = run_with_stdin(&["get", "--input-format", "yaml", "-"], b"a: 1\nb: 2\n");
    assert!(output.status.success(), "{output:?}");
    let response = json_stdout(&output);
    assert_eq!(response["result"]["format"], "yaml");
    assert_eq!(response["result"]["value"]["a"], 1);
    assert_eq!(response["result"]["value"]["b"], 2);
}

#[test]
fn test_file_extension_inference_and_explicit_override() {
    let temp_dir = TempDir::new().unwrap();
    // No recognizable extension: detection fails unless overridden.
    let config_path = write_temp(
        &temp_dir,
        "extensionless.config",
        "{\"name\":\"explicit\"}\n",
    );

    let no_override = run(&["get", &config_path]);
    assert!(!no_override.status.success());
    assert!(no_override.stdout.is_empty());
    let response = json_stderr(&no_override);
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("cannot detect the format"))
    );

    let overridden = run(&["get", "--input-format", "json", &config_path, "/name"]);
    assert!(overridden.status.success(), "{overridden:?}");
    let response = json_stdout(&overridden);
    assert_eq!(response["result"]["value"], "explicit");

    // A real extension is still detected without an override.
    let json_path = write_temp(&temp_dir, "config.json", "{\"name\":\"by-extension\"}\n");
    let detected = run(&["get", &json_path, "/name"]);
    assert!(detected.status.success());
    assert_eq!(json_stdout(&detected)["result"]["value"], "by-extension");
}

#[test]
fn test_mutation_rejects_dash_as_usage_error() {
    let output = run(&["set", "-", "/a", "2"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let response = json_stderr(&output);
    assert_eq!(response["error"]["code"], "cli_invalid_argument_value");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("`-` is not a valid FILE for an edit"))
    );
}

// ═══════════════════════════════════════════
// D2: `show` is gone; `get` KEY is optional (unified `code:"document"`)
// ═══════════════════════════════════════════

#[test]
fn test_get_whole_document_and_targeted_share_document_code() {
    let whole = run_with_stdin(&["get", "-"], br#"{"a":1}"#);
    assert!(whole.status.success());
    let response = json_stdout(&whole);
    assert_eq!(response["result"]["code"], "document");
    assert!(response["result"].get("path").is_none());
    assert_eq!(response["result"]["value"]["a"], 1);

    let targeted = run_with_stdin(&["get", "-", "/a"], br#"{"a":1}"#);
    assert!(targeted.status.success());
    let response = json_stdout(&targeted);
    assert_eq!(response["result"]["code"], "document");
    assert_eq!(response["result"]["path"], "/a");
    assert_eq!(response["result"]["value"], 1);

    // The empty path is the root, stated.
    let root = run_with_stdin(&["get", "-", ""], br#"{"a":1}"#);
    assert_eq!(json_stdout(&root)["result"]["path"], "");
}

// ═══════════════════════════════════════════
// R1: `value` failure -> stdout empty, error envelope on stderr
// ═══════════════════════════════════════════

#[test]
fn test_value_failure_stdout_is_always_empty() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(
        &temp_dir,
        "config.json",
        "{\"name\":\"hello\",\"a_secret\":\"x\",\"items\":[1]}\n",
    );

    // Path not found.
    let missing = run(&["read", "--raw", "--to", "text", &config_path, "/nope"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty(), "{:?}", missing.stdout);
    assert_eq!(
        json_stderr(&missing)["error"]["code"],
        "document_path_not_found"
    );

    // Secret gate.
    let secret = run(&["read", "--raw", "--to", "text", &config_path, "/a_secret"]);
    assert_eq!(secret.status.code(), Some(1));
    assert!(secret.stdout.is_empty());
    assert_eq!(
        json_stderr(&secret)["error"]["code"],
        "document_secret_redacted"
    );

    // Non-scalar.
    let non_scalar = run(&["read", "--raw", "--to", "text", &config_path, "/items"]);
    assert_eq!(non_scalar.status.code(), Some(1));
    assert!(non_scalar.stdout.is_empty());
    assert_eq!(
        json_stderr(&non_scalar)["error"]["code"],
        "document_not_scalar"
    );
}

#[test]
fn test_value_scalar_bytes_on_stdout_no_envelope() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(
        &temp_dir,
        "config.json",
        "{\"name\":\"hello\",\"empty\":\"\",\"enabled\":true}\n",
    );

    let output = run(&["read", "--raw", "--to", "text", &config_path, "/name"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"hello");
    assert!(output.stderr.is_empty());

    let output = run(&["read", "--raw", "--to", "text", &config_path, "/enabled"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"true");

    let output = run(&["read", "--raw", "--to", "text", &config_path, "/empty"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"");
}

#[test]
fn test_paths_never_emits_an_address_it_cannot_read() {
    let temp_dir = TempDir::new().unwrap();
    // Every key has one spelling, the empty key included, at any depth.
    let file = write_temp(
        &temp_dir,
        "keys.json",
        "{\"\":1,\"o\":{\"\":2},\"a.b\":3,\"c/d\":4,\"e~f\":5,\"*\":6,\"-\":7}\n",
    );
    for parent in ["", "/o"] {
        let output = run(&["paths", "--raw", "--to", "lines", &file, parent]);
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.is_empty());
        for path in text.lines() {
            let read = run(&["assert", "has", &file, path]);
            assert!(read.status.success(), "{path:?}: {read:?}");
        }
    }
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/"]).stdout,
        b"1"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/c~1d"]).stdout,
        b"4"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/e~0f"]).stdout,
        b"5"
    );
}

#[test]
fn test_query_reads_many_paths_from_one_parse() {
    let o = run_with_stdin(
        &[
            "query",
            "--raw",
            "-",
            "--field",
            "name",
            "--at",
            "/name",
            "--field",
            "port",
            "--at",
            "/port",
            "--field",
            "live",
            "--at",
            "/live",
            "--to",
            "tsv",
            "--no-header",
        ],
        br#"[{"name":"api","port":80,"live":true}]"#,
    );
    assert_eq!(o.stdout, b"api\t80\ttrue\n", "{o:?}");
}

#[test]
fn test_query_refuses_a_value_it_cannot_frame() {
    for (fmt, data) in [
        ("lines", br#"["one","two\nthree"]"#.as_slice()),
        ("nul", br#"["one","two\u0000three"]"#.as_slice()),
    ] {
        let o = run_with_stdin(&["query", "--raw", "-", "--to", fmt], data);
        assert_eq!(error_code(&o), "invalid_line");
        assert!(o.stdout.is_empty());
    }
}

#[test]
fn test_query_keeps_the_guarantees_value_makes() {
    let data = br#"[{"id":"a","key_secret":"canary"}]"#;
    for path in ["", "/key_secret"] {
        let o = run_with_stdin(&["query", "--raw", "-", "--select", path], data);
        assert_eq!(error_code(&o), "document_secret_redacted");
        assert!(o.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&o.stderr).contains("canary"));
    }
    assert_eq!(
        run_with_stdin(
            &["query", "--raw", "-", "--select", "/id", "--to", "lines"],
            data
        )
        .stdout,
        b"a\n"
    );
}

#[cfg(feature = "yaml")]
#[test]
fn test_value_non_finite_float_errors() {
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "--input-format",
            "yaml",
            "-",
            "/f",
        ],
        b"f: .inf\n",
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        json_stderr(&output)["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("non-finite"))
    );
}

#[test]
fn test_value_secret_gate_requires_reveal_flag() {
    let output = run_with_stdin(
        &["read", "--raw", "--to", "text", "-", "/a/b_secret"],
        br#"{"a":{"b_secret":"x"}}"#,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let response = json_stderr(&output);
    assert_eq!(response["error"]["code"], "document_secret_redacted");
    assert_eq!(
        response["error"]["hint"],
        "Inspect the redacted view and select only public fields"
    );

    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/a/b_secret",
            "--reveal-secret",
        ],
        br#"{"a":{"b_secret":"x"}}"#,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"x");
}

#[test]
fn test_secret_marks_the_whole_subtree_not_just_the_leaf() {
    // A `_secret` name marks everything beneath it. Judging the leaf alone let
    // a caller step past the marked node and read the subtree in the clear —
    // every test here had only ever put `_secret` on a leaf.
    const DOC: &[u8] = br#"{"credentials_secret":{"password":"hunter2"}}"#;

    let output = run_with_stdin(&["get", "-", "/credentials_secret"], DOC);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(json_stdout(&output)["result"]["value"], "***");

    // Whether or not the path leads anywhere: the answer would tell.
    for command in [&["get"][..], &["read", "--raw", "--to", "text"]] {
        for path in ["/credentials_secret/password", "/credentials_secret/nope"] {
            let output = run_with_stdin(&[command, &["-", path]].concat(), DOC);
            assert_eq!(output.status.code(), Some(1), "{command:?} {path}");
            assert_eq!(
                error_code(&output),
                "document_secret_redacted",
                "{command:?}"
            );
            assert!(!format!("{output:?}").contains("hunter2"));
        }
    }

    // Explicit consent still reaches it.
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/credentials_secret/password",
            "--reveal-secret",
        ],
        DOC,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"hunter2");
}

#[test]
fn test_document_errors_never_echo_document_content() {
    // An error event is what an agent routinely writes to a log, so a message
    // that quotes the document is a leak on the most-travelled path.
    let output = run_with_stdin(
        &["get", "-", "/next"],
        b"api_key_secret = \"sk-live-SUPERSECRET\nnext = 1\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let message = json_stderr(&output)["error"]["message"]
        .as_str()
        .expect("message")
        .to_string();
    assert!(!message.contains("sk-live-SUPERSECRET"), "{message}");
    // The location survives — it is what makes the error actionable.
    assert!(message.contains("line 1"), "{message}");

    // Beneath a secret, even the kind of thing that is there stays unsaid.
    let output = run_with_stdin(
        &["get", "-", "/token_secret/inner"],
        br#"{"token_secret":"sk-live-LEAKME"}"#,
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "document_secret_redacted");
    let message = json_stderr(&output)["error"]["message"].to_string();
    assert!(!message.contains("LEAKME"), "{message}");
    assert!(!message.contains("string"), "{message}");
}

#[test]
fn test_value_secret_name_gate_and_reveal() {
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/PASSWORD",
            "--secret-name",
            "PASSWORD",
        ],
        br#"{"PASSWORD":"hunter2"}"#,
    );
    assert_eq!(output.status.code(), Some(1));

    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/PASSWORD",
            "--secret-name",
            "PASSWORD",
            "--reveal-secret",
        ],
        br#"{"PASSWORD":"hunter2"}"#,
    );
    assert!(output.status.success());
    assert_eq!(output.stdout, b"hunter2");
}

// ═══════════════════════════════════════════
// §2: `value --default-text`
// ═══════════════════════════════════════════

#[test]
fn test_value_default_covers_path_absent_and_null_not_empty_string() {
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/missing",
            "--default-text",
            "fallback",
        ],
        br#"{"present":null,"empty":""}"#,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"fallback");

    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/present",
            "--default-text",
            "fallback",
        ],
        br#"{"present":null,"empty":""}"#,
    );
    assert!(output.status.success());
    assert_eq!(output.stdout, b"fallback");

    // Empty string is a real value; it does not trigger the default.
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/empty",
            "--default-text",
            "fallback",
        ],
        br#"{"present":null,"empty":""}"#,
    );
    assert!(output.status.success());
    assert_eq!(output.stdout, b"");

    // A real parse error still errors even with --default.
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/k",
            "--default-text",
            "fallback",
        ],
        b"not-json",
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

// ═══════════════════════════════════════════
// §1: `paths`/`keys`
// ═══════════════════════════════════════════

#[test]
fn test_paths_and_keys_object_array_and_top_level() {
    let stdin = br#"{"extra":{"tools":[{"slug":"a"},{"slug":"b"}]},"deps":{"foo/bar":"1"}}"#;

    let paths = run_with_stdin(
        &["paths", "--raw", "--to", "lines", "-", "/extra/tools"],
        stdin,
    );
    assert!(paths.status.success(), "{paths:?}");
    assert_eq!(
        String::from_utf8_lossy(&paths.stdout),
        "/extra/tools/0\n/extra/tools/1\n"
    );

    let keys = run_with_stdin(
        &["keys", "--raw", "--to", "lines", "-", "/extra/tools"],
        stdin,
    );
    assert!(keys.status.success());
    assert_eq!(String::from_utf8_lossy(&keys.stdout), "0\n1\n");

    // `paths` escapes, `keys` emits the literal name.
    let escaped = run_with_stdin(&["paths", "--raw", "--to", "lines", "-", "/deps"], stdin);
    assert_eq!(String::from_utf8_lossy(&escaped.stdout), "/deps/foo~1bar\n");
    let literal = run_with_stdin(&["keys", "--raw", "--to", "lines", "-", "/deps"], stdin);
    assert_eq!(String::from_utf8_lossy(&literal.stdout), "foo/bar\n");

    // Top-level (PATH omitted).
    let top = run_with_stdin(&["keys", "--raw", "--to", "lines", "-"], stdin);
    assert!(top.status.success());
    assert_eq!(String::from_utf8_lossy(&top.stdout), "deps\nextra\n");

    // Each line is one whole address, spaces and dots included.
    let spaced = br#"{"deps":{"two words":1,"a.b":2}}"#;
    let paths_spaced = run_with_stdin(&["paths", "--raw", "--to", "lines", "-", "/deps"], spaced);
    assert_eq!(
        String::from_utf8_lossy(&paths_spaced.stdout),
        "/deps/a.b\n/deps/two words\n"
    );
    let read_back = run_with_stdin(
        &["read", "--raw", "--to", "text", "-", "/deps/two words"],
        spaced,
    );
    assert!(read_back.status.success(), "{read_back:?}");
    assert_eq!(String::from_utf8_lossy(&read_back.stdout), "1");
}

#[test]
fn test_paths_and_keys_empty_container_and_scalar_error() {
    let empty = run_with_stdin(
        &["paths", "--raw", "--to", "lines", "-", "/empty"],
        br#"{"empty":{}}"#,
    );
    assert!(empty.status.success());
    assert!(empty.stdout.is_empty());

    let scalar = run_with_stdin(
        &["paths", "--raw", "--to", "lines", "-", "/name"],
        br#"{"name":"x"}"#,
    );
    assert_eq!(scalar.status.code(), Some(1));
    assert!(scalar.stdout.is_empty());
    assert_eq!(
        json_stderr(&scalar)["error"]["code"],
        "document_not_container"
    );
}

#[test]
fn test_paths_and_keys_missing_ok_and_null_separator() {
    let stdin = br#"{"a":1}"#;

    let missing = run_with_stdin(&["keys", "--raw", "--to", "lines", "-", "/nope"], stdin);
    assert_eq!(missing.status.code(), Some(1));

    let missing_ok = run_with_stdin(
        &[
            "keys",
            "--raw",
            "--to",
            "lines",
            "-",
            "/nope",
            "--missing-ok",
        ],
        stdin,
    );
    assert!(missing_ok.status.success());
    assert!(missing_ok.stdout.is_empty());

    // --missing-ok does not swallow a real parse error.
    let parse_error = run_with_stdin(
        &[
            "keys",
            "--raw",
            "--to",
            "lines",
            "-",
            "/nope",
            "--missing-ok",
        ],
        b"not-json",
    );
    assert!(!parse_error.status.success());

    let null_sep = run_with_stdin(&["paths", "--raw", "-", "--to", "nul"], br#"{"a":1,"b":2}"#);
    assert!(null_sep.status.success(), "{null_sep:?}");
    assert_eq!(null_sep.stdout, b"/a\0/b\0");

    // A key containing a newline needs NUL framing.
    let newline_key = run_with_stdin(
        &["paths", "--raw", "-", "--to", "nul"],
        br#"{"a":1,"b\nc":2}"#,
    );
    assert!(newline_key.status.success(), "{newline_key:?}");
    assert_eq!(newline_key.stdout, b"/a\0/b\nc\0");

    // A number-shaped token is a value, here a path that is not a pointer.
    let short_form = run_with_stdin(
        &["paths", "--raw", "--to", "lines", "-", "-0"],
        br#"{"a":1}"#,
    );
    assert_eq!(short_form.status.code(), Some(1));
    assert!(short_form.stdout.is_empty());
    assert_eq!(error_code(&short_form), "cli_invalid_argument_value");
}

#[test]
fn test_paths_and_keys_reject_explicit_output_json() {
    let output = run_with_stdin(
        &["paths", "--raw", "--to", "lines", "-", "--output", "json"],
        br#"{"a":1}"#,
    );
    assert_eq!(output.status.code(), Some(1));
    // The implicit default (no --output at all) is fine.
    let default_output = run_with_stdin(&["paths", "--raw", "--to", "lines", "-"], br#"{"a":1}"#);
    assert!(default_output.status.success());
}

// ═══════════════════════════════════════════
// §3: bare TEXT is always a string; --json carries types; overwrite guard
// ═══════════════════════════════════════════

#[test]
fn test_bare_value_is_zero_coercion_string() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{}\n");

    let output = run(&["set", &config_path, "/code", "007"]);
    assert!(output.status.success(), "{output:?}");
    let value = run(&["read", "--raw", "--to", "text", &config_path, "/code"]);
    assert_eq!(value.stdout, b"007");
}

#[test]
fn test_bare_value_overwriting_existing_scalar_of_different_type_is_guarded() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", r#"{"port":8080}"#);

    let guarded = run(&["set", &config_path, "/port", "9090"]);
    assert_eq!(guarded.status.code(), Some(1));
    assert!(guarded.stdout.is_empty());
    let response = json_stderr(&guarded);
    assert_eq!(response["error"]["code"], "document_kind_change");
    assert!(
        response["error"]["hint"]
            .as_str()
            .is_some_and(|m| m.contains("--text") && m.contains("--json")),
        "{response}"
    );
    // The file is untouched.
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        r#"{"port":8080}"#
    );

    // Keep the type.
    let kept = run(&["set", &config_path, "/port", "--json", "9090"]);
    assert!(kept.status.success(), "{kept:?}");
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &config_path, "/port"]).stdout,
        b"9090"
    );

    // Explicit string conversion.
    let converted = run(&["set", &config_path, "/port", "--text", "9090"]);
    assert!(converted.status.success());
    assert_eq!(
        run(&["type", "--raw", &config_path, "/port"]).stdout,
        b"string"
    );

    // A brand-new key takes bare TEXT.
    let new_key = run(&["set", &config_path, "/brand_new", "hello"]);
    assert!(new_key.status.success(), "{new_key:?}");
}

#[test]
fn test_add_field_value_is_always_string() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{\"items\":[]}\n");
    // Bare TEXT is a string whatever it looks like.
    assert!(
        run(&["set", &config_path, "/count", "007"])
            .status
            .success()
    );
    assert!(
        run(&["add", &config_path, "/items", "007"])
            .status
            .success()
    );
    assert!(run(&["add", &config_path, "/items", "-7"]).status.success());
    let output = run(&["read", "--raw", &config_path]);
    assert_eq!(
        output.stdout,
        b"{\"count\":\"007\",\"items\":[\"007\",\"-7\"]}\n"
    );
}

// ═══════════════════════════════════════════
// §4: number literal fidelity (get/value are literal- and digit-faithful)
// ═══════════════════════════════════════════

#[test]
fn test_number_fidelity_oversized_integer_and_high_precision_float() {
    let temp_dir = TempDir::new().unwrap();
    let huge = "123456789012345678901234567890";
    let precise = "0.1000000000000000055511151231257827";
    let config_path = write_temp(
        &temp_dir,
        "config.json",
        &format!("{{\"huge\":{huge},\"precise\":{precise},\"max_u64\":18446744073709551615}}\n"),
    );

    let value_huge = run(&["read", "--raw", "--to", "text", &config_path, "/huge"]);
    assert!(value_huge.status.success(), "{value_huge:?}");
    assert_eq!(value_huge.stdout, huge.as_bytes());

    let value_precise = run(&["read", "--raw", "--to", "text", &config_path, "/precise"]);
    assert!(value_precise.status.success());
    assert_eq!(value_precise.stdout, precise.as_bytes());

    // Regression: u64::MAX was already faithful before this fix.
    let value_max = run(&["read", "--raw", "--to", "text", &config_path, "/max_u64"]);
    assert_eq!(value_max.stdout, b"18446744073709551615");

    let get_huge = json_stdout(&run(&["get", &config_path, "/huge"]));
    assert_eq!(get_huge["result"]["value"].to_string(), huge);
}

#[test]
fn test_number_fidelity_set_value_type_number_preserves_literal() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{}\n");
    let huge = "123456789012345678901234567890";
    let set = run(&["set", &config_path, "/n", "--json", huge]);
    assert!(set.status.success(), "{set:?}");
    let value = run(&["read", "--raw", "--to", "text", &config_path, "/n"]);
    assert_eq!(value.stdout, huge.as_bytes());
    // On-disk bytes preserve the literal too.
    let on_disk = std::fs::read_to_string(&config_path).unwrap();
    assert!(on_disk.contains(huge), "{on_disk}");
}

// ═══════════════════════════════════════════
// R3: mutation results carry `path`
// ═══════════════════════════════════════════

#[test]
fn test_mutation_results_carry_path() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{\"a\":1,\"items\":[]}\n");
    for (arguments, code, path) in [
        (
            vec!["set", &config_path, "/brand_new", "2"],
            "document_set",
            "/brand_new",
        ),
        (
            vec!["add", &config_path, "/items", "x"],
            "document_added",
            "/items",
        ),
        (
            vec!["unset", &config_path, "/items/0"],
            "document_unset",
            "/items/0",
        ),
        (vec!["unset", &config_path, "/a"], "document_unset", "/a"),
    ] {
        let result = json_stdout(&run(&arguments))["result"].clone();
        assert_eq!(
            result,
            serde_json::json!({
                "code": code,
                "format": "json",
                "file": config_path,
            "path":path,"skipped":false,
                "changed": true,
            }),
            "{arguments:?}"
        );
    }
}

// ═══════════════════════════════════════════
// R4: mutation idempotency stays error-by-default
// ═══════════════════════════════════════════

// ═══════════════════════════════════════════
// R2: error code taxonomy and exit codes
// ═══════════════════════════════════════════

#[test]
fn test_bad_input_format_is_usage_error_exit_1() {
    let output = run_with_stdin(&["get", "--input-format", "xml", "-"], br#"{}"#);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "cli_invalid_argument_value"
    );
}

#[test]
fn test_type_mismatch_and_path_not_found_codes() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{\"a\":{\"b\":1}}\n");

    let not_found = run(&["get", &config_path, "/a/nope"]);
    assert_eq!(not_found.status.code(), Some(1));
    assert!(not_found.stdout.is_empty());
    assert_eq!(
        json_stderr(&not_found)["error"]["code"],
        "document_path_not_found"
    );

    let type_mismatch = run(&["get", &config_path, "/a/b/c"]);
    assert_eq!(type_mismatch.status.code(), Some(1));
    assert!(type_mismatch.stdout.is_empty());
    assert_eq!(
        json_stderr(&type_mismatch)["error"]["code"],
        "document_type_mismatch"
    );
}

// ═══════════════════════════════════════════
// --output-to <split|stdout|stderr>: event-stream routing contract
// ═══════════════════════════════════════════

#[test]
fn test_split_default_sends_error_to_stderr_stdout_empty() {
    // The default (split) routes `kind:"result"` to stdout and `kind:"error"`
    // to stderr, so a failed `get` writes nothing to stdout.
    let output = run_with_stdin(&["get", "-", "/nope"], br#"{"a":1}"#);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty(), "{:?}", output.stdout);
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_path_not_found"
    );
}

#[test]
fn test_output_to_stdout_unifies_error_onto_stdout() {
    // Unified stdout mode: even the error envelope lands on stdout, and stderr
    // stays empty.
    let output = run_with_stdin(
        &["get", "-", "/nope", "--output-to", "stdout"],
        br#"{"a":1}"#,
    );
    assert!(!output.status.success());
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    assert_eq!(
        json_stdout(&output)["error"]["code"],
        "document_path_not_found"
    );

    // Same for a mutation usage error.
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", r#"{"port":8080}"#);
    let set = run(&[
        "set",
        &config_path,
        "/port",
        "9090",
        "--output-to",
        "stdout",
    ]);
    assert_eq!(set.status.code(), Some(1));
    assert!(set.stderr.is_empty(), "{:?}", set.stderr);
    assert_eq!(json_stdout(&set)["error"]["code"], "document_kind_change");
}

#[test]
fn test_output_to_stderr_unifies_result_onto_stderr() {
    // Unified stderr mode: a successful result envelope goes to stderr; stdout
    // stays empty.
    let output = run_with_stdin(&["get", "-", "/a", "--output-to", "stderr"], br#"{"a":1}"#);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{:?}", output.stdout);
    let response = json_stderr(&output);
    assert_eq!(response["result"]["code"], "document");
    assert_eq!(response["result"]["value"], 1);
}

#[test]
fn test_set_error_survives_stdout_redirected_to_null() {
    // The "`set >/dev/null` no longer swallows errors" guarantee: with stdout
    // discarded, the split default still surfaces the error envelope on stderr.
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", r#"{"port":8080}"#);
    let output = afdata()
        .args(["set", &config_path, "/port", "9090"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("failed to run afdata");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_kind_change"
    );
    // The file is untouched despite the discarded stdout.
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        r#"{"port":8080}"#
    );
}

#[test]
fn test_raw_scalar_commands_reject_non_default_output_to() {
    // value/paths/keys print raw bytes, not an event stream, so --output-to
    // does not exist for them.
    for command in ["value", "paths", "keys"] {
        for mode in ["stdout", "stderr"] {
            let output = run_with_stdin(
                &[command, "--raw", "--output-to", mode, "-", "/a"],
                br#"{"a":1}"#,
            );
            assert_eq!(
                output.status.code(),
                Some(1),
                "{command} --output-to {mode}"
            );
            assert!(output.stdout.is_empty());
            assert!(
                error_code(&output).starts_with("cli_"),
                "{command} --output-to {mode}"
            );
        }
    }
}

#[test]
fn test_output_to_unknown_value_is_usage_error() {
    let output = run_with_stdin(&["get", "-", "/a", "--output-to", "bogus"], br#"{"a":1}"#);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        json_stderr(&output)["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("expected one of split, stdout, stderr")),
        "{:?}",
        output.stderr
    );
}

// ═══════════════════════════════════════════
// R5: parse-error presentation honors --output
// ═══════════════════════════════════════════

#[test]
fn test_render_parse_error_honors_output_format() {
    let output = run_with_stdin(&["render", "-", "--output", "yaml"], b"not-json");
    assert!(!output.status.success());
    // Under the default split routing, the error envelope goes to stderr and
    // stdout stays empty.
    assert!(output.stdout.is_empty());
    let text = String::from_utf8_lossy(&output.stderr);
    // YAML rendering, not a hardcoded JSON blob.
    assert!(text.contains("kind:"), "{text}");
    assert!(!text.trim_start().starts_with('{'), "{text}");
}

// ═══════════════════════════════════════════
// D6: `render` accepts `--secret-name`, matching `get`'s redaction surface
// ═══════════════════════════════════════════

#[test]
fn test_render_secret_name_matches_get_redaction() {
    let output = run_with_stdin(
        &[
            "render",
            "-",
            "--secret-name",
            "PASSWORD",
            "--output",
            "json",
        ],
        br#"{"PASSWORD":"hunter2","api_key_secret":"sk-live","ok":true}"#,
    );
    assert!(output.status.success(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    // Default `_secret` suffix redaction still applies...
    assert_eq!(value["api_key_secret"], "***");
    // ...and --secret-name extends it to a field with no suffix.
    assert_eq!(value["PASSWORD"], "***");
    assert_eq!(value["ok"], true);
}

// ═══════════════════════════════════════════
// R6: `lint` accepts document formats
// ═══════════════════════════════════════════

#[cfg(feature = "toml")]
#[test]
fn test_lint_accepts_toml_document_via_extension_and_override() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.toml", "language_bcp47 = \"zh_CN\"\n");
    let by_extension = run(&["lint", &config_path]);
    assert_eq!(by_extension.status.code(), Some(1));
    assert!(by_extension.stdout.is_empty());
    let findings = json_stderr(&by_extension)["error"]["violations"].clone();
    assert_eq!(findings[0]["rule_id"], "suffix_type_mismatch");

    let by_override = run_with_stdin(
        &["lint", "--input-format", "toml", "-"],
        b"language_bcp47 = \"zh_CN\"\n",
    );
    assert_eq!(by_override.status.code(), Some(1));

    let jsonl = run_with_stdin(
        &["lint", "-", "--input-format", "jsonl"],
        b"{\"a\":1}\n{\"b\":2}\n",
    );
    assert!(jsonl.status.success(), "{jsonl:?}");
}

// ═══════════════════════════════════════════
// `validate`: an event alone, or a stream
// ═══════════════════════════════════════════

#[test]
fn an_event_is_judged_without_the_rules_of_a_stream() {
    let log = br#"{"kind":"log","log":{"event":"startup"},"trace":{}}"#;
    let lines = ["--input-format", "jsonl"];
    let event = ["validate", "-", "--contract", "event"];
    let output = run_with_stdin(&event, log);
    assert!(output.status.success(), "{output:?}");
    let output = run_with_stdin(&[&event[..], &lines].concat(), log);
    assert!(output.status.success(), "{output:?}");
    // The same line is a stream that never ends.
    let stream = ["validate", "-", "--contract", "event-stream"];
    let output = run_with_stdin(&[&stream[..], &lines].concat(), log);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
}

// ═══════════════════════════════════════════
// D6: per-command flags — an inapplicable combination is a parse error
// ═══════════════════════════════════════════

#[test]
fn test_flags_are_per_command_not_global() {
    // `lint` shows no value, so it has nothing to reveal.
    let output = run_with_stdin(&["lint", "-", "--reveal-secret"], b"{}");
    assert_eq!(output.status.code(), Some(1));

    // `validate` judges by contract or schema, not by names.
    let output = run_with_stdin(
        &["validate", "-", "--contract", "event", "--secret-name", "X"],
        b"{}",
    );
    assert_eq!(output.status.code(), Some(1));
}

/// A listed name is held to what its suffix would declare.
#[test]
fn lint_judges_listed_names_as_their_suffix_would_be() {
    let document = br#"{"endpoint":"not a url"}"#;
    assert!(run_with_stdin(&["lint", "-"], document).status.success());
    let suffixed = run_with_stdin(&["lint", "-"], br#"{"endpoint_url":"not a url"}"#);
    let listed = run_with_stdin(&["lint", "-", "--url-name", "endpoint"], document);
    let finding = |output: &std::process::Output| {
        json_stderr(output)["error"]["violations"][0]["rule_id"].clone()
    };
    assert!(finding(&suffixed).is_string(), "{suffixed:?}");
    assert_eq!(finding(&suffixed), finding(&listed));

    let schema = br#"{"properties":{"token":{"type":"string","default":"canary"}}}"#;
    let plain = ["lint", "-", "--schema-document"];
    assert!(run_with_stdin(&plain, schema).status.success());
    let output = run_with_stdin(&[&plain[..], &["--secret-name", "token"]].concat(), schema);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));
}

// ═══════════════════════════════════════════
// `edit`: several changes, one write
// ═══════════════════════════════════════════

#[test]
fn edit_makes_every_change_in_order_with_one_write() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(
        &dir,
        "c.toml",
        "# kept\nport = 80\nold = 1\n\n[db]\nname = \"a\"\n",
    );
    let output = run(&[
        "edit", &file, "--unset", "/old", "--set", "/port", "--json", "443", "--set", "/db/name",
        "--text", "b", "--set", "/tmp", "--json", "1", "--unset", "/tmp",
    ]);
    assert!(output.status.success(), "{output:?}");
    let result = &json_stdout(&output)["result"];
    assert_eq!(result["code"], "document_edited");
    assert_eq!(result["changed"], true);
    assert_eq!(
        result["paths"],
        serde_json::json!(["/old", "/port", "/db/name", "/tmp", "/tmp"])
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# kept\nport = 443\n\n[db]\nname = \"b\"\n"
    );
    // Nothing left to do is a success that changes nothing.
    let output = run(&["edit", &file, "--unset", "/old", "--unset", "/gone"]);
    assert_eq!(json_stdout(&output)["result"]["changed"], false);
}

#[test]
fn edit_appends_beside_its_other_changes() {
    let dir = TempDir::new().unwrap();
    let source = "{\"n\":1,\"list\":[1],\"tokens_secret\":[]}\n";
    let file = write_temp(&dir, "c.json", source);
    let output = run(&[
        "edit", &file, "--add", "/list", "--json", "2", "--set", "/n", "--json", "3", "--add",
        "/list", "--text", "x",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        json_stdout(&output)["result"]["paths"],
        serde_json::json!(["/list", "/n", "/list"])
    );
    let after = std::fs::read_to_string(&file).unwrap();
    let value: serde_json::Value = serde_json::from_str(&after).unwrap();
    assert_eq!(value["n"], 3);
    assert_eq!(value["list"], serde_json::json!([1, 2, "x"]));

    // Refused as `add` refuses it, with the edits before it undone.
    for (rest, code, exit) in [
        (
            &["--add", "/n", "--json", "1"][..],
            "document_type_mismatch",
            1,
        ),
        (
            &["--add", "/tokens_secret", "--text", "canary"],
            "document_secret_argv",
            2,
        ),
        // `--replace` is about what `--set` finds, so it needs one.
        (
            &["--add", "/list", "--json", "4", "--replace"],
            "cli_invalid_argument_value",
            2,
        ),
    ] {
        let first = ["edit", file.as_str(), "--add", "/list", "--json", "3"];
        let output = run(&[&first[..], rest].concat());
        assert_eq!(
            output.status.code(),
            Some(i32::from(exit != 0)),
            "{rest:?}: {output:?}"
        );
        assert_eq!(error_code(&output), code, "{rest:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), after, "{rest:?}");
    }
}

#[test]
fn an_edit_that_is_refused_leaves_the_file_as_it_was() {
    let dir = TempDir::new().unwrap();
    let source = "{\"a\":1,\"b\":\"x\",\"list\":[1]}\n";
    let file = write_temp(&dir, "c.json", source);
    let first = ["edit", file.as_str(), "--set", "/a", "--json", "2"];
    for (rest, code, exit) in [
        (
            &["--set", "/b/c", "--text", "y"][..],
            "document_type_mismatch",
            1,
        ),
        (
            &["--set", "/api_secret", "--text", "canary"],
            "document_secret_argv",
            2,
        ),
        (
            &["--set", "/list", "--text", "y"],
            "document_kind_change",
            2,
        ),
        (
            &["--set", "/b", "--text-prompt"],
            "cli_invalid_argument_value",
            2,
        ),
        (
            &["--set", "/b", "--text-env", "AFDATA_TEST_ABSENT"],
            "value_source_unreadable",
            1,
        ),
    ] {
        let output = run(&[&first[..], rest].concat());
        assert_eq!(
            output.status.code(),
            Some(i32::from(exit != 0)),
            "{rest:?}: {output:?}"
        );
        assert_eq!(error_code(&output), code, "{rest:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source, "{rest:?}");
    }
    // A path without a value, a value without a path, and nothing at all.
    for arguments in [
        &["edit", &file, "--set", "/a"][..],
        &["edit", &file, "--json", "1"],
        &["edit", &file, "--set", "/a", "--unset", "/b", "--json", "1"],
        &["edit", &file],
        &["edit", &file, "--unset", "/a", "--replace"],
    ] {
        let output = run(arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
}

/// An environment variable is a source like a file: any field takes one, and
/// the field's name alone decides what may be printed.
#[test]
fn an_environment_variable_feeds_any_field() {
    let dir = TempDir::new().unwrap();
    let source = "{\"keys_secret\":[],\"plain\":[]}";
    let file = write_temp(&dir, "c.json", source);
    let with_env = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_afdata"))
            .args(arguments)
            .env("SAMPLE_TOKEN", "canary")
            .env("SAMPLE_JSON", "{\"port\":80,\"key_secret\":\"canary\"}")
            .output()
            .unwrap()
    };
    let env = ["--text-env", "SAMPLE_TOKEN"];
    let json_env = ["--json-env", "SAMPLE_JSON"];
    for arguments in [
        &["add", &file, "/plain"][..],
        &["add", &file, "/keys_secret"],
        &["edit", &file, "--set", "/api_secret"],
    ] {
        let output = with_env(&[arguments, &env].concat());
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("canary"));
    }
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({"keys_secret":["canary"],"plain":["canary"],"api_secret":"canary"})
    );

    let object = |field, rest: &[&str]| {
        with_env(&[&["object", "--raw", "--field", field][..], &env, rest].concat())
    };
    let output = object("api_secret", &["--reveal-secret"]);
    assert_eq!(json_stdout(&output)["api_secret"], "canary");
    let output = object("api_secret", &[]);
    assert_eq!(error_code(&output), "document_secret_redacted");
    let output = object("name", &[]);
    assert_eq!(json_stdout(&output), serde_json::json!({"name": "canary"}));

    // Typed JSON, and the names inside it still decide.
    let array = [&["array", "--raw"][..], &env, &json_env].concat();
    let output = with_env(&array);
    assert_eq!(error_code(&output), "document_secret_redacted");
    let output = with_env(&[&array[..], &["--reveal-secret"]].concat());
    assert_eq!(
        json_stdout(&output),
        serde_json::json!(["canary", {"port": 80, "key_secret": "canary"}])
    );
    let output = with_env(&[&["emit", "result"][..], &json_env].concat());
    assert_eq!(
        json_stdout(&output)["result"],
        serde_json::json!({"port": 80, "key_secret": "***"})
    );
    let output = with_env(&["array", "--raw", "--json-env", "SAMPLE_TOKEN"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "document_parse_failed");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));
}

// ═══════════════════════════════════════════
// Mutation: TOML source preservation, JSON/YAML keyed lists, nested
// dotted prefixes, missing-key insertion
// ═══════════════════════════════════════════

#[cfg(feature = "toml")]
#[test]
fn test_set_preserves_toml_formatting() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(
        &temp_dir,
        "config.toml",
        "# leading comment\nhost = \"example.com\"\nport = 993 # inline comment\n",
    );

    // `port` already exists as a number; keep its type explicitly (§3
    // heterogeneous-overwrite guard).
    let output = run(&["set", &config_path, "/port", "--json", "1024"]);
    assert!(output.status.success(), "{output:?}");
    let response = json_stdout(&output);
    assert_eq!(response["result"]["code"], "document_set");
    assert_eq!(response["result"]["format"], "toml");

    let after = std::fs::read_to_string(&config_path).unwrap();
    assert!(after.contains("# leading comment"));
    assert!(after.contains("port = 1024 # inline comment"));
}

#[cfg(feature = "toml")]
#[test]
fn test_set_missing_key_toml_and_yaml_preserve_comments() {
    let temp_dir = TempDir::new().unwrap();

    let toml_path = write_temp(
        &temp_dir,
        "c.toml",
        "a = 1\n\n[srv]\nhost = \"x\"  # keep\n",
    );
    let out = run(&["set", &toml_path, "/srv/port", "--json", "8080"]);
    assert!(out.status.success(), "{out:?}");
    let after = std::fs::read_to_string(&toml_path).unwrap();
    assert!(after.contains("# keep"), "comment preserved: {after}");
    assert!(after.contains("port = 8080"), "new key inserted: {after}");

    #[cfg(feature = "yaml")]
    {
        let yaml_path = write_temp(&temp_dir, "c.yaml", "a: 1\nsrv:\n  host: x\n");
        let out = run(&["set", &yaml_path, "/srv/port", "--json", "8080"]);
        assert!(out.status.success(), "{out:?}");
        let after = std::fs::read_to_string(&yaml_path).unwrap();
        assert_eq!(after, "a: 1\nsrv:\n  host: x\n  port: 8080\n");
    }
}

#[test]
fn test_json_keyed_collection_edits_preserve_document() {
    let temp_dir = TempDir::new().unwrap();
    let source =
        "{\n  \"items\": [\n    {\"id\": \"a\", \"name\": \"A\"}\n  ],\n  \"keep\": 1e+3\n}\n";
    let config_path = write_temp(&temp_dir, "config.json", source);

    let added = run(&[
        "add",
        &config_path,
        "/items",
        "--json",
        r#"{"id":"b","name":"B"}"#,
        "--id-at",
        "/items",
        "--id-field",
        "id",
    ]);
    assert!(added.status.success(), "{added:?}");
    let after_add = std::fs::read_to_string(&config_path).unwrap();
    assert!(after_add.contains("1e+3"));
    assert_eq!(
        run(&["count", "--raw", &config_path, "/items"]).stdout,
        b"2"
    );

    let removed = run(&[
        "unset",
        &config_path,
        "/items/b",
        "--id-at",
        "/items",
        "--id-field",
        "id",
    ]);
    assert!(removed.status.success(), "{removed:?}");
    let after_remove = std::fs::read_to_string(&config_path).unwrap();
    assert!(after_remove.contains("1e+3"));
    assert_eq!(
        run(&["count", "--raw", &config_path, "/items"]).stdout,
        b"1"
    );
}

#[test]
fn test_json_root_keyed_collection_edits() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "root.json", "[]\n");

    let added = run(&[
        "add",
        &config_path,
        "",
        "--json",
        r#"{"id":"b","name":"B"}"#,
        "--id-at",
        "",
        "--id-field",
        "id",
    ]);
    assert!(added.status.success(), "{added:?}");
    assert_eq!(
        run(&[
            "read",
            "--raw",
            "--to",
            "text",
            &config_path,
            "/b/name",
            "--id-at",
            "",
            "--id-field",
            "id"
        ])
        .stdout,
        b"B"
    );

    let removed = run(&[
        "unset",
        &config_path,
        "/b",
        "--id-at",
        "",
        "--id-field",
        "id",
    ]);
    assert!(removed.status.success(), "{removed:?}");
    assert_eq!(std::fs::read_to_string(config_path).unwrap(), "[]\n");
}

#[cfg(feature = "yaml")]
#[test]
fn test_yaml_root_keyed_collection_edits() {
    let temp_dir = TempDir::new().unwrap();
    let source = "# keep\n- id: a\n  name: 'A'\n";
    let config_path = write_temp(&temp_dir, "root.yaml", source);

    let added = run(&[
        "add",
        &config_path,
        "",
        "--json",
        r#"{"id":"b","name":"B"}"#,
        "--id-at",
        "",
        "--id-field",
        "id",
    ]);
    assert!(added.status.success(), "{added:?}");
    let after_add = std::fs::read_to_string(&config_path).unwrap();
    let parsed = Format::Yaml.load(&after_add).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 2);
    assert!(after_add.contains("# keep"));
    assert!(after_add.contains("name: 'A'"));

    let removed = run(&[
        "unset",
        &config_path,
        "/b",
        "--id-at",
        "",
        "--id-field",
        "id",
    ]);
    assert!(removed.status.success(), "{removed:?}");
    assert_eq!(std::fs::read_to_string(config_path).unwrap(), source);
}

#[cfg(feature = "toml")]
#[test]
fn test_atomic_failure_keeps_original_file() {
    let temp_dir = TempDir::new().unwrap();
    let original = "value = 1\nkeep = 2\n";
    let config_path = write_temp(&temp_dir, "config.toml", original);
    // TOML has no null.
    let output = run(&["set", &config_path, "/value", "--json", "null"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), original);
}

#[cfg(feature = "dotenv")]
#[test]
fn test_dotenv_mutations_preserve_source_and_reject_structural_ops() {
    let temp_dir = TempDir::new().unwrap();
    let original = "KEY=value\n";
    let config_path = write_temp(&temp_dir, ".env", original);
    for arguments in [
        vec!["add", &config_path, "/KEY", "x"],
        vec!["add", &config_path, "", "x"],
        vec!["set", &config_path, "/KEY/sub", "x"],
        vec!["set", &config_path, "/KEY", "--json", "1"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), original);
    }

    let original = "# keep\nexport KEY=value # comment\nOTHER=unchanged\n";
    let config_path = write_temp(&temp_dir, ".env", original);
    let output = run(&["set", &config_path, "/KEY", "changed"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        "# keep\nexport KEY=changed # comment\nOTHER=unchanged\n"
    );
}

#[cfg(feature = "dotenv")]
#[test]
fn test_dotenv_get_and_whole_document() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, ".env", "KEY=value\nEMPTY=\n");

    let get = run(&["get", &config_path, "/KEY"]);
    assert!(get.status.success());
    assert_eq!(json_stdout(&get)["result"]["value"], "value");

    let whole = run(&["get", &config_path]);
    assert!(whole.status.success());
    assert_eq!(json_stdout(&whole)["result"]["value"]["EMPTY"], "");

    // A `${VAR}`-shaped value is a dotenv literal, never expanded from the
    // afdata process's own environment.
    std::fs::write(&config_path, "REFERENCE=${AFDATA_TEST_PROCESS_VALUE}\n").unwrap();
    let literal = Command::new(env!("CARGO_BIN_EXE_afdata"))
        .env("AFDATA_TEST_PROCESS_VALUE", "must-not-be-read")
        .args(["get", &config_path, "/REFERENCE"])
        .output()
        .unwrap();
    assert!(literal.status.success());
    assert_eq!(
        json_stdout(&literal)["result"]["value"],
        "${AFDATA_TEST_PROCESS_VALUE}"
    );
}

// ═══════════════════════════════════════════
// D4: secret sources (--text-file, --text-fd, --text-env): exact round-trip,
// oversized/invalid-utf8 rejection, preflight-before-read ordering
// ═══════════════════════════════════════════

#[test]
fn test_secret_from_stdin_and_env_round_trip_exactly() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(
        &temp_dir,
        "secrets.json",
        "{\"password_secret\":\"old\",\"nested\":{\"API_KEY\":\"key\"}}\n",
    );
    let output = run_with_stdin(
        &["set", &config_path, "/password_secret", "--text-file", "-"],
        b"piped\n",
    );
    assert!(output.status.success(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("piped"));
    let value = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &config_path,
        "/password_secret",
        "--reveal-secret",
    ]);
    assert_eq!(value.stdout, b"piped\n");

    let show = run(&["get", &config_path, "--secret-name", "API_KEY"]);
    assert!(show.status.success());
    let response = json_stdout(&show);
    assert_eq!(response["result"]["value"]["password_secret"], "***");
    assert_eq!(response["result"]["value"]["nested"]["API_KEY"], "***");

    // Environment source.
    let config_path2 = write_temp(&temp_dir, "secrets2.json", "{\"api_key_secret\":\"old\"}\n");
    let set = afdata()
        .env("AFDATA_TEST_SECRET", "s3kr3t-Ünïcode-#=")
        .args([
            "set",
            &config_path2,
            "/api_key_secret",
            "--text-env",
            "AFDATA_TEST_SECRET",
        ])
        .output()
        .unwrap();
    assert!(set.status.success(), "{set:?}");
    let got = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &config_path2,
        "/api_key_secret",
        "--reveal-secret",
    ]);
    assert_eq!(String::from_utf8_lossy(&got.stdout), "s3kr3t-Ünïcode-#=");
}

#[test]
fn test_secret_from_env_unset_is_runtime_not_usage_error() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\"password_secret\":\"old\"}\n";
    let config_path = write_temp(&temp_dir, "secrets.json", source);
    let output = afdata()
        .env_remove("AFDATA_TEST_SECRET_UNSET")
        .args([
            "set",
            &config_path,
            "/password_secret",
            "--text-env",
            "AFDATA_TEST_SECRET_UNSET",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(error_code(&output), "value_source_unreadable");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), source);
}

#[test]
fn test_secret_from_env_preserves_an_explicit_empty_value() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "secrets.json", "{\"password_secret\":\"old\"}\n");
    let output = afdata()
        .env("AFDATA_TEST_EMPTY_SECRET", "")
        .args([
            "set",
            &config_path,
            "/password_secret",
            "--text-env",
            "AFDATA_TEST_EMPTY_SECRET",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(document["password_secret"], "");
}

#[test]
fn test_secret_from_stdin_oversized_and_invalid_utf8() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\"password_secret\":\"old\"}\n";
    let config_path = write_temp(&temp_dir, "secrets.json", source);

    let oversized = vec![b'x'; 2048];
    let output = run_with_stdin(
        &[
            "set",
            &config_path,
            "/password_secret",
            "--text-file",
            "-",
            "--max-input-bytes",
            "1024",
        ],
        &oversized,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(error_code(&output), "input_too_large");

    let output = run_with_stdin(
        &["set", &config_path, "/password_secret", "--text-file", "-"],
        &[0xff, b'\n'],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(error_code(&output), "input_not_utf8");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), source);
}

#[cfg(unix)]
#[test]
fn test_secret_preflight_rejects_hardlink_before_reading_stdin() {
    let temp_dir = TempDir::new().unwrap();
    let original = temp_dir.path().join("original.json");
    let linked = temp_dir.path().join("linked.json");
    std::fs::write(&original, "{\"token_secret\":\"old\"}\n").unwrap();
    std::fs::hard_link(&original, &linked).unwrap();
    // Invalid UTF-8 would be the error if stdin were consumed first.
    let output = run_with_stdin(
        &[
            "set",
            linked.to_str().unwrap(),
            "/token_secret",
            "--text-file",
            "-",
        ],
        &[0xff],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let response = json_stderr(&output);
    assert_eq!(response["error"]["reason"], "hard_linked", "{response}");
    assert_eq!(
        std::fs::read_to_string(&original).unwrap(),
        "{\"token_secret\":\"old\"}\n"
    );
}

#[cfg(unix)]
#[test]
fn test_secret_from_fd_rejects_low_and_non_numeric_descriptors() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "secrets.json", "{\"password_secret\":\"old\"}\n");
    for descriptor in ["2", "0", "nope"] {
        let error = run(&[
            "set",
            &config_path,
            "/password_secret",
            "--text-fd",
            descriptor,
        ]);
        assert_eq!(error.status.code(), Some(1), "{descriptor}");
        assert!(error.stdout.is_empty());
        assert_eq!(error_code(&error), "cli_invalid_argument_value");
    }
}

#[test]
fn test_invalid_secret_source_is_rejected_before_target_io_without_echoing_it() {
    let temp_dir = TempDir::new().unwrap();
    let missing = temp_dir.path().join("missing.json");
    let canary = "AFDATA=SECRET_SOURCE_CANARY";
    let output = run(&[
        "set",
        missing.to_str().unwrap(),
        "/password_secret",
        "--text-env",
        canary,
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains(canary), "{stderr}");
    assert_eq!(error_code(&output), "cli_invalid_argument_value");
}

// ═══════════════════════════════════════════
// File mode preservation, output formats, and argument conflicts
// ═══════════════════════════════════════════

#[cfg(unix)]
#[test]
fn test_set_preserves_file_mode() {
    use std::os::unix::fs::PermissionsExt;

    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "m.json", "{\"a\":1}\n");
    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o640)).unwrap();

    let out = run(&["set", &config_path, "/a", "--json", "2"]);
    assert!(out.status.success(), "{out:?}");
    let mode = std::fs::metadata(&config_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, 0o640,
        "atomic replace must preserve the original mode"
    );
}

#[test]
fn test_output_formats_and_conflicting_secret_source() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{\"name\":\"demo\"}\n");

    for output_format in ["yaml", "plain"] {
        let output = run(&["get", &config_path, "/name", "--output", output_format]);
        assert!(output.status.success());
        assert!(!output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }

    let error = run(&["set", &config_path, "/name", "ordinary", "--text-file", "-"]);
    assert_eq!(error.status.code(), Some(1));
    let response = json_stderr(&error);
    assert!(response["error"].is_object());
    assert!(error.stdout.is_empty());
}

// ═══════════════════════════════════════════
// §8: frontmatter mode — address the `+++`/`---` block of a Markdown file,
// body bytes frozen, format named explicitly (never sniffed).
// ═══════════════════════════════════════════

#[cfg(feature = "toml")]
#[test]
fn test_frontmatter_toml_read_and_body_frozen_on_set() {
    let temp_dir = TempDir::new().unwrap();
    let body = "# Heading\n\nProse with a stray `+++` inline and a fake\n+++closing lookalike.\n";
    let page = write_temp(
        &temp_dir,
        "_index.md",
        &format!("+++\ntitle = \"Old\"\ndescription = \"d\"\n+++\n{body}"),
    );

    // read a frontmatter field
    let got = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &page,
        "/title",
        "--input-format",
        "toml-frontmatter",
    ]);
    assert!(got.status.success(), "{got:?}");
    assert_eq!(String::from_utf8_lossy(&got.stdout), "Old");

    // edit a frontmatter field
    let set = run(&[
        "set",
        &page,
        "/title",
        "New",
        "--input-format",
        "toml-frontmatter",
    ]);
    assert!(set.status.success(), "{set:?}");
    assert_eq!(json_stdout(&set)["result"]["format"], "toml-frontmatter");

    let after = std::fs::read_to_string(&page).unwrap();
    assert_eq!(
        after,
        format!("+++\ntitle = \"New\"\ndescription = \"d\"\n+++\n{body}"),
        "frontmatter edited; every body byte (including the lookalike fences) unchanged"
    );
}

#[cfg(feature = "toml")]
#[test]
fn test_frontmatter_toml_insert_and_unset_keep_body() {
    let temp_dir = TempDir::new().unwrap();
    let body = "Body line one.\nBody line two.\n";
    let page = write_temp(
        &temp_dir,
        "post.md",
        &format!("+++\ntitle = \"t\"\n[extra]\ntagline = \"x\"\n+++\n{body}"),
    );

    // insert a brand-new key into an existing table
    let ins = run(&[
        "set",
        &page,
        "/extra/ask_prompt",
        "Ask me",
        "--input-format",
        "toml-frontmatter",
    ]);
    assert!(ins.status.success(), "{ins:?}");
    let after_insert = std::fs::read_to_string(&page).unwrap();
    assert!(after_insert.contains("ask_prompt = \"Ask me\""));
    assert!(
        after_insert.ends_with(&format!("+++\n{body}")),
        "body frozen"
    );

    // remove it again
    let del = run(&[
        "unset",
        &page,
        "/extra/ask_prompt",
        "--input-format",
        "toml-frontmatter",
    ]);
    assert!(del.status.success(), "{del:?}");
    let after_unset = std::fs::read_to_string(&page).unwrap();
    assert!(!after_unset.contains("ask_prompt"));
    assert!(
        after_unset.ends_with(&format!("+++\n{body}")),
        "body frozen"
    );
}

#[cfg(feature = "yaml")]
#[test]
fn test_frontmatter_yaml_read_and_edit() {
    let temp_dir = TempDir::new().unwrap();
    let body = "Content below the fence.\n";
    let page = write_temp(
        &temp_dir,
        "note.md",
        &format!("---\ntitle: Old\ndraft: false\n---\n{body}"),
    );

    let got = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &page,
        "/title",
        "--input-format",
        "yaml-frontmatter",
    ]);
    assert!(got.status.success(), "{got:?}");
    assert_eq!(String::from_utf8_lossy(&got.stdout), "Old");

    let set = run(&[
        "set",
        &page,
        "/title",
        "New",
        "--input-format",
        "yaml-frontmatter",
    ]);
    assert!(set.status.success(), "{set:?}");
    assert_eq!(json_stdout(&set)["result"]["format"], "yaml-frontmatter");

    let after = std::fs::read_to_string(&page).unwrap();
    assert!(after.contains("title: New"));
    assert!(after.ends_with(&format!("---\n{body}")), "body frozen");
}

#[cfg(feature = "toml")]
#[test]
fn test_frontmatter_missing_block_is_a_hard_error() {
    let temp_dir = TempDir::new().unwrap();
    // A plain Markdown file with no frontmatter must error, not be treated as
    // an all-body document.
    let page = write_temp(&temp_dir, "plain.md", "# Just a heading\n\nprose\n");
    let got = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        "title",
        &page,
        "--input-format",
        "toml-frontmatter",
    ]);
    assert!(!got.status.success());
    assert!(got.stdout.is_empty(), "value writes nothing on failure");
    assert!(json_stderr(&got)["error"].is_object());
}

#[cfg(feature = "toml")]
#[test]
fn test_frontmatter_secret_field_still_redacts_on_get() {
    let temp_dir = TempDir::new().unwrap();
    let page = write_temp(
        &temp_dir,
        "creds.md",
        "+++\napi_key_secret = \"sk-live-xyz\"\n+++\nbody\n",
    );
    // A `_secret` leaf stays starred even on a targeted `get` — the frontmatter
    // backend feeds the same AFDATA record path as every other format.
    let got = run(&[
        "get",
        &page,
        "/api_key_secret",
        "--input-format",
        "toml-frontmatter",
    ]);
    assert!(got.status.success(), "{got:?}");
    assert_eq!(json_stdout(&got)["result"]["value"], "***");
}

#[cfg(feature = "markdown")]
#[test]
fn test_markdown_frontmatter_block_never_copies_metadata_text() {
    for (format, source) in [
        ("yaml", "---\ntoken_secret: sample-canary\n---\n# T\n"),
        ("yaml", "---\n\ntoken_secret: sample-canary\n---\t\n# T\n"),
        (
            "toml",
            "+++\r\n\r\ntoken_secret = \"sample-canary\"\r\n+++\r\n# T\r\n",
        ),
    ] {
        let output = run_with_stdin(
            &["get", "-", "--input-format", "markdown"],
            source.as_bytes(),
        );
        assert!(output.status.success(), "{output:?}");
        let stdout = json_stdout(&output);
        let document = &stdout["result"]["value"];
        let metadata = &document["preamble"]["blocks"][0];
        assert_eq!(metadata["type"], "frontmatter");
        assert_eq!(metadata["format"], format);
        assert_eq!(metadata["text"], "");
        assert_eq!(document["h1"][0]["text"], "T");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("sample-canary"));
    }
}

#[cfg(feature = "markdown")]
#[test]
fn test_markdown_reads_a_readme_as_sections() {
    let temp_dir = TempDir::new().unwrap();
    // The shape a real README opens with, including the badge line that makes
    // "first block wins" publish the wrong name.
    let readme = write_temp(
        &temp_dir,
        "README.md",
        "[![CI](a.svg)](b)\n\n# Agent First Data\n\nA naming **convention** for\nagents.\n\n\
         > **Ask your agent:** \"Lint this config.\"\n\n## A quick look\n\nInside.\n",
    );

    // The badge is preamble, so it cannot shift the title.
    let preamble = run(&[
        "get",
        &readme,
        "/preamble/blocks/0",
        "--input-format",
        "markdown",
    ]);
    assert!(preamble.status.success(), "{preamble:?}");
    assert_eq!(json_stdout(&preamble)["result"]["value"]["text"], "CI");

    let title = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/text",
        "--input-format",
        "markdown",
    ]);
    assert!(title.status.success(), "{title:?}");
    assert_eq!(String::from_utf8_lossy(&title.stdout), "Agent First Data");

    // Wrapped lines join and inline emphasis is gone — this exact string is
    // what reaches a package registry's description field.
    let lead = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/paragraph/0/text",
        "--input-format",
        "markdown",
    ]);
    assert_eq!(
        String::from_utf8_lossy(&lead.stdout),
        "A naming convention for agents."
    );

    // Addressed by content, because this blockquote sits at no fixed index.
    let prompt = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/blockquote/Ask your agent/text",
        "--input-format",
        "markdown",
    ]);
    assert!(prompt.status.success(), "{prompt:?}");
    assert_eq!(
        String::from_utf8_lossy(&prompt.stdout),
        "Ask your agent: \"Lint this config.\""
    );

    // A child section, by a word of its heading.
    let section = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/h2/quick/paragraph/0/text",
        "--input-format",
        "markdown",
    ]);
    assert_eq!(String::from_utf8_lossy(&section.stdout), "Inside.");

    let got = run(&["get", &readme, "/h1/0/h2/0", "--input-format", "markdown"]);
    assert_eq!(json_stdout(&got)["result"]["format"], "markdown");
    assert_eq!(json_stdout(&got)["result"]["value"]["text"], "A quick look");
    assert_eq!(
        json_stdout(&got)["result"]["value"]["source_start_line"],
        10
    );
    assert_eq!(json_stdout(&got)["result"]["value"]["heading_end_line"], 10);

    let lead_end = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/paragraph/0/source_end_line",
        "--input-format",
        "markdown",
    ]);
    assert_eq!(String::from_utf8_lossy(&lead_end.stdout), "6");
}

#[cfg(feature = "markdown")]
#[test]
fn test_markdown_reports_inline_structure_and_nested_code() {
    let temp_dir = TempDir::new().unwrap();
    let readme = write_temp(
        &temp_dir,
        "README.md",
        "# Run `serve`\n\nRead [the docs](https://u:inline_canary@h/docs).\n\n\
         - step\n\n  ```bash\n  afdata nested\n  ```\n",
    );
    let code = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/inlines/1/type",
        "--input-format",
        "markdown",
    ]);
    assert_eq!(String::from_utf8_lossy(&code.stdout), "code", "{code:?}");

    // A link's destination is a `_url` field, so its credentials are redacted
    // like any other.
    let link = run(&[
        "get",
        &readme,
        "/h1/0/paragraph/0/inlines/docs",
        "--input-format",
        "markdown",
    ]);
    assert!(link.status.success(), "{link:?}");
    let value = &json_stdout(&link)["result"]["value"];
    assert_eq!(value["type"], "link");
    assert_eq!(value["destination_url"], "https://u:***@h/docs");
    assert!(!String::from_utf8_lossy(&link.stdout).contains("inline_canary"));

    // A fence inside a list item stays a `code` block.
    let nested = run(&[
        "get",
        &readme,
        "/h1/0/blocks/1/blocks/0/blocks/1",
        "--input-format",
        "markdown",
    ]);
    assert!(nested.status.success(), "{nested:?}");
    let value = &json_stdout(&nested)["result"]["value"];
    assert_eq!(value["type"], "code");
    assert_eq!(value["language"], "bash");
    assert_eq!(value["text"], "afdata nested");
}

#[cfg(feature = "markdown")]
#[test]
fn test_markdown_content_addressing_refuses_to_guess() {
    let temp_dir = TempDir::new().unwrap();
    let readme = write_temp(
        &temp_dir,
        "README.md",
        "# T\n\n## Quick look\n\na.\n\n## Another look\n\nb.\n",
    );

    let ambiguous = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/h2/look/text",
        "--input-format",
        "markdown",
    ]);
    assert!(!ambiguous.status.success(), "{ambiguous:?}");
    assert_eq!(
        json_stderr(&ambiguous)["error"]["code"],
        "document_ambiguous_match"
    );
    let error_event = json_stderr(&ambiguous);
    let error_message = error_event["error"]["message"].as_str().unwrap_or_default();
    assert!(error_message.contains("indices 0, 1"), "{error_message}");
    assert!(!error_message.contains("Quick look"), "{error_message}");
    assert!(!error_message.contains("Another look"), "{error_message}");
    assert!(
        ambiguous.stdout.is_empty(),
        "value writes nothing on failure"
    );

    let missing = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/h2/nowhere/text",
        "--input-format",
        "markdown",
    ]);
    assert_eq!(
        json_stderr(&missing)["error"]["code"],
        "document_identity_not_found"
    );

    // A word that separates them resolves.
    let resolved = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/h2/Another/text",
        "--input-format",
        "markdown",
    ]);
    assert_eq!(String::from_utf8_lossy(&resolved.stdout), "Another look");
}

#[test]
fn test_content_addressing_is_markdown_only() {
    // JSON hands back whatever the file said; nothing in it tells afdata which
    // field of a `deps` element `serde` is meant to match, so the segment stays
    // an error rather than becoming a scan.
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/deps/serde",
            "--input-format",
            "json",
        ],
        br#"{"deps":[{"name":"serde"}]}"#,
    );
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_invalid_path"
    );
}

#[cfg(feature = "markdown")]
#[test]
fn test_markdown_is_read_only_and_never_sniffed() {
    let temp_dir = TempDir::new().unwrap();
    let readme = write_temp(&temp_dir, "README.md", "# Title\n\nThe lead.\n");

    // Never auto-detected: `.md` has valid readings as both blocks and
    // frontmatter, and the caller picks one.
    let sniffed = run(&["read", "--raw", "--to", "text", &readme, "/h1/0/text"]);
    assert!(!sniffed.status.success(), "{sniffed:?}");
    assert_eq!(
        json_stderr(&sniffed)["error"]["code"],
        "document_format_unknown"
    );

    // Every write verb is refused, and the file is untouched.
    for args in [
        vec!["set", &readme, "/h1/0/text", "New"],
        vec!["unset", &readme, "/h1/0"],
        vec![
            "add",
            &readme,
            "/preamble/blocks",
            "--json",
            r#"{"type":"x"}"#,
            "--id-at",
            "/preamble/blocks",
            "--id-field",
            "type",
        ],
        vec![
            "unset",
            &readme,
            "/preamble/blocks/x",
            "--id-at",
            "/preamble/blocks",
            "--id-field",
            "type",
        ],
    ] {
        let mut argv = args.clone();
        argv.extend(["--input-format", "markdown"]);
        let refused = run(&argv);
        assert!(!refused.status.success(), "{args:?} must fail: {refused:?}");
        // Refused while parsing argv, not after opening the file: a mutating
        // verb does not accept `markdown` as an `--input-format` value at all,
        // so `--help` and docs/cli.md cannot advertise a combination that only
        // ever fails. Exit 2 (usage), not 1 (runtime).
        assert_eq!(
            json_stderr(&refused)["error"]["code"],
            "cli_invalid_argument_value",
            "{args:?}"
        );
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
    }

    // The refusal lands before any external secret source is read. This missing
    // environment variable would produce a different error if afdata reached
    // for it first.
    let secret_refused = run(&[
        "set",
        &readme,
        "/h1/0/text",
        "--text-env",
        "AFDATA_TEST_MARKDOWN_READ_ONLY_MISSING_7F32A5",
        "--input-format",
        "markdown",
    ]);
    assert!(!secret_refused.status.success(), "{secret_refused:?}");
    assert_eq!(
        json_stderr(&secret_refused)["error"]["code"],
        "cli_invalid_argument_value"
    );

    // `lint` judges field names against the naming convention, and Markdown's
    // are afdata's own (`type`, `text`, `level`), so it is refused for the same
    // reason rather than always answering "no findings".
    let linted = run(&["lint", &readme, "--input-format", "markdown"]);
    assert!(!linted.status.success(), "{linted:?}");
    assert_eq!(
        json_stderr(&linted)["error"]["code"],
        "cli_invalid_argument_value"
    );

    assert_eq!(
        std::fs::read_to_string(&readme).unwrap(),
        "# Title\n\nThe lead.\n"
    );
}

#[cfg(feature = "markdown")]
#[test]
fn test_markdown_reads_stdin() {
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/h1/0/text",
            "--input-format",
            "markdown",
        ],
        b"Setext title\n============\n",
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Setext title");
}

#[test]
fn lint_judges_only_what_a_name_declares() {
    // A name without a listed suffix declares nothing, whatever its value
    // looks like, so there is nothing to report and nothing to hint at.
    let data = br#"{"timeout":5000,"rows":"1,200","temp_celsius":"warm","api_key":"example"}"#;
    let output = run_with_stdin(&["lint", "-"], data);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        json_stdout(&output)["result"],
        serde_json::json!({"code": "lint_passed", "source": "stdin"})
    );

    // A listed last word is a declaration even where the author meant prose.
    let output = run_with_stdin(&["lint", "-"], br#"{"open_hours":"9-5"}"#);
    assert_eq!(output.status.code(), Some(1));
    let error = &json_stderr(&output)["error"];
    assert_eq!(error["violations"][0]["pointer"], "/open_hours");
    assert!(error["hint"].as_str().unwrap().contains("rename"));

    // An oversized integer breaks no name, so renaming is no remedy.
    let output = run_with_stdin(&["lint", "-"], br#"{"id":9007199254740993}"#);
    let error = &json_stderr(&output)["error"];
    assert_eq!(error["violations"][0]["rule_id"], "unsafe_integer");
    assert!(error.get("hint").is_none());
}

/// `lint` reads names, so it has to be told where they stop being this
/// document's own, in the same words as the commands that redact.
#[test]
fn lint_judges_no_name_inside_a_foreign_region() {
    let data = br#"{"wait_ms":5,"rows":[{"age_ms":"3 days"}]}"#;
    assert_eq!(
        run_with_stdin(&["lint", "-"], data).status.code(),
        Some(1),
        "the control must fail"
    );
    let output = run_with_stdin(&["lint", "-", "--foreign-at", "/rows"], data);
    assert!(output.status.success(), "{output:?}");

    // In JSON Lines the path counts from the record, the pointer from the input.
    let lines = b"{\"rows\":[{\"age_ms\":\"3 days\"}]}\n{\"wait_ms\":\"soon\",\"rows\":[]}\n";
    let output = run_with_stdin(
        &[
            "lint",
            "-",
            "--input-format",
            "jsonl",
            "--foreign-at",
            "/rows/-",
        ],
        lines,
    );
    let violations = &json_stderr(&output)["error"]["violations"];
    assert_eq!(violations.as_array().map(Vec::len), Some(1));
    assert_eq!(violations[0]["pointer"], "/1/wait_ms");

    let schema = br#"{"properties":{"row":{"properties":{"age_ms":{"type":"string"}}}}}"#;
    let output = run_with_stdin(
        &[
            "lint",
            "-",
            "--schema-document",
            "--foreign-at",
            "/properties/row",
        ],
        schema,
    );
    assert!(output.status.success(), "{output:?}");

    let output = run_with_stdin(&["lint", "-", "--foreign-at", "rows"], data);
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "cli_invalid_argument_value"
    );
}

#[test]
fn lint_jsonl_reports_one_event_with_record_relative_pointers() {
    let data = b"\n{\"a~/rows\":\"1,200\"}\n\n{\"total_bytes\":\"8 MB\"}\n";
    let output = run_with_stdin(
        &[
            "lint",
            "-",
            "--input-format",
            "jsonl",
            "--output-to",
            "stdout",
        ],
        data,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let error = &json_stdout(&output)["error"];
    assert_eq!(error["violations"][0]["pointer"], "/1/total_bytes");

    for format in ["yaml", "plain"] {
        let output = run_with_stdin(
            &[
                "lint",
                "-",
                "--input-format",
                "jsonl",
                "--output",
                format,
                "--output-to",
                "stdout",
            ],
            data,
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        for term in ["lint_failed", "violations", "/1/total_bytes"] {
            assert!(text.contains(term), "{text}");
        }
    }
    let output = run_with_stdin(
        &["lint", "-", "--input-format", "jsonl"],
        &[&data[..], b"bad"].concat(),
    );
    assert!(output.stdout.is_empty());
    let error = &json_stderr(&output)["error"];
    assert_eq!(error["code"], "document_parse_failed");
    assert_eq!(error["line"], 5);
    assert!(error.get("violations").is_none());
}

/// The format is declared by the caller, the extension, or the kind of input.
/// How many records there are never changes how they are read or framed.
#[test]
fn json_lines_is_declared_and_never_inferred_from_the_record_count() {
    let dir = TempDir::new().unwrap();
    let bad = "{\"size_bytes\":\"8 MB\"}\n";
    for name in ["one.jsonl", "one.NDJSON"] {
        let path = write_temp(&dir, name, bad);
        let lint = run(&["lint", &path]);
        let pointer = &json_stderr(&lint)["error"]["violations"][0]["pointer"];
        assert_eq!(pointer, "/0/size_bytes", "{name}");
        assert_eq!(run(&["render", &path]).stdout, bad.as_bytes(), "{name}");
        let yaml = run(&["render", &path, "--output", "yaml"]).stdout;
        assert_eq!(yaml, b"---\nsize_bytes: \"8 MB\"\n", "{name}");
    }
    let document = write_temp(&dir, "one.json", bad);
    let lint = run(&["lint", &document]);
    let pointer = &json_stderr(&lint)["error"]["violations"][0]["pointer"];
    assert_eq!(pointer, "/size_bytes");
    assert_eq!(
        run(&["render", &document]).stdout,
        bad.trim_end().as_bytes()
    );

    // Two values are not one JSON document, and the refusal says what to pass.
    let two = b"{\"a\":1}\n{\"a\":2}\n";
    for command in ["lint", "render"] {
        let output = run_with_stdin(&[command, "-"], two);
        assert_eq!(output.status.code(), Some(1), "{command}");
        let error = &json_stderr(&output)["error"];
        assert_eq!(error["code"], "document_parse_failed", "{command}");
        let hint = error["hint"].as_str().unwrap();
        assert!(hint.contains("--input-format jsonl"), "{hint}");
        let output = run_with_stdin(&[command, "-", "--input-format", "jsonl"], two);
        assert!(output.status.success(), "{command}: {output:?}");
    }
    // An explicit format outranks the extension.
    let lines = write_temp(&dir, "two.jsonl", "{\"a\":1}\n{\"a\":2}\n");
    let output = run(&["lint", &lines, "--input-format", "json"]);
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_parse_failed"
    );
}

/// To the document commands a JSON Lines file is the array of its records.
#[test]
fn json_lines_is_a_document_whose_children_are_its_records() {
    let dir = TempDir::new().unwrap();
    let source =
        "{\"kind\":\"data\",\"data\":{\"id\":7}}\n\n{\"kind\":\"result\",\"result\":null}\n";
    let file = write_temp(&dir, "events.jsonl", source);
    for (args, expected) in [
        (&["count", "--raw", &file][..], "2"),
        (&["type", "--raw", &file], "array"),
        (&["keys", "--raw", "--to", "lines", &file], "0\n1\n"),
        (&["paths", "--raw", "--to", "lines", &file], "/0\n/1\n"),
        (&["read", "--raw", "--to", "text", &file, "/0/data/id"], "7"),
        (
            &[
                "query", "--raw", "--to", "lines", &file, "--select", "/kind", "--within", "",
            ],
            "data\nresult\n",
        ),
        (
            &["assert", "has", &file, "/2", "--not"],
            "{\"kind\":\"result\",\"result\":{\"matched\":true}}\n",
        ),
        (&["read", "--raw", &file, "/0/data"], "{\"id\":7}\n"),
        (
            &["count", "--raw", &write_temp(&dir, "empty.ndjson", "")],
            "0",
        ),
    ] {
        let output = run(args);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{args:?}: {output:?}"
        );
    }
    let got = json_stdout(&run(&["get", &file, "/1/kind"]));
    assert_eq!(got["result"]["format"], "jsonl");
    assert_eq!(got["result"]["value"], "result");
    // Stdin is JSON until it is said not to be.
    let args = ["count", "--raw", "-", "--input-format", "jsonl"];
    assert_eq!(run_with_stdin(&args, source.as_bytes()).stdout, b"2");

    // The records are another program's; no command edits or writes them.
    let output = run(&["set", &file, "/0/kind", "log"]);
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_unsupported_operation"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
    assert_usage_rejected(&run(&["read", "--raw", &file, "--to", "jsonl"]));

    // A bad record is named by its own line, without quoting it.
    let bad = write_temp(&dir, "bad.jsonl", "{\"a\":1}\n\n{\"a\":canary}\n");
    let output = run(&["count", "--raw", &bad]);
    let error = &json_stderr(&output)["error"];
    assert_eq!(error["code"], "document_parse_failed");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("JSON Lines at line 3"), "{message}");
    assert!(!message.contains("canary"), "{message}");
}

/// `validate` frames its input as `lint` and `render` do: the extension or
/// `--input-format` says it is JSON Lines, and then every pointer starts with a
/// record's index.
#[test]
fn validate_reads_lines_only_when_told() {
    let dir = TempDir::new().unwrap();
    let schema = write_temp(&dir, "s.json", r#"{"required":["result"]}"#);
    let event = "{\"kind\":\"result\"}\n";
    let lines = write_temp(&dir, "events.jsonl", event);
    let log = write_temp(&dir, "events.log", event);
    let document = write_temp(&dir, "event.json", event);
    let event = ["--contract", "event"];
    let declared = ["--contract", "event", "--input-format", "jsonl"];
    for (file, options, expected) in [
        (&lines, &event[..], "/0/result"),
        (&log, &declared, "/0/result"),
        (&document, &event, "/result"),
        (&lines, &["--schema", &schema], "/0/result"),
        (&document, &["--schema", &schema], "/result"),
    ] {
        let output = run(&[&["validate", file][..], options].concat());
        let pointer = &json_stderr(&output)["error"]["violations"][0]["pointer"];
        assert_eq!(pointer, expected, "{file} {options:?}");
    }
}

#[test]
fn validate_table_rows_uses_logical_indices_even_after_multiline_cells() {
    let dir = TempDir::new().unwrap();
    let schema = write_temp(
        &dir,
        "s.json",
        r#"{"type":"object","properties":{"id":{"const":"001"}}}"#,
    );
    for (name, sep) in [("data.csv", ","), ("data.tsv", "\t")] {
        let source = format!("id{sep}label\n001{sep}\"one\ntwo\"\n002{sep}CANARY\n");
        let file = write_temp(&dir, name, &source);
        let output = run(&["validate", &file, "--schema", &schema]);
        assert_eq!(
            json_stderr(&output)["error"]["violations"][0]["pointer"],
            "/1/id"
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains("CANARY"));
    }
}

/// A stream is several lines, or an array; one document is not a short stream.
#[test]
fn an_event_stream_is_lines_or_an_array() {
    let stream = ["validate", "-", "--contract", "event-stream"];
    let one = b"{\"kind\":\"result\",\"result\":1}";
    let output = run_with_stdin(&stream, b"[{\"kind\":\"result\",\"result\":1}]");
    assert!(output.status.success(), "{output:?}");
    let output = run_with_stdin(&[&stream[..], &["--input-format", "jsonl"]].concat(), one);
    assert!(output.status.success(), "{output:?}");
    let output = run_with_stdin(&stream, one);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let finding = &json_stderr(&output)["error"]["violations"][0];
    assert_eq!(finding["rule_id"], "stream_not_a_sequence");
    assert!(finding["hint"].as_str().unwrap().contains("jsonl"));
}

/// `--url-name` and `--foreign-at` mean the same thing to every command that
/// redacts: what one masks, another refuses.
#[test]
fn url_names_and_foreign_regions_govern_every_redacting_command() {
    let dir = TempDir::new().unwrap();
    let relays = write_temp(&dir, "relays.json", r#"{"relays":["wss://u:pw@h/x"]}"#);
    assert_eq!(run(&["read", "--raw", &relays]).status.code(), Some(0));
    for args in [
        &["get", &relays, "--url-name", "relays"][..],
        &["render", &relays, "--url-name", "relays"],
        &[
            "emit",
            "result",
            "--json-file",
            &relays,
            "--url-name",
            "relays",
        ],
    ] {
        let output = run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("wss://u:***@h/x"), "{args:?}: {text}");
    }
    for args in [
        &["read", "--raw", &relays, "--url-name", "relays"][..],
        &[
            "read",
            "--raw",
            "--to",
            "text",
            &relays,
            "/relays/0",
            "--url-name",
            "relays",
        ],
        &[
            "object",
            "--raw",
            "--field",
            "relays",
            "--json-file",
            &relays,
            "--url-name",
            "relays",
        ],
    ] {
        let output = run(args);
        assert_eq!(
            json_stderr(&output)["error"]["code"],
            "document_secret_redacted",
            "{args:?}"
        );
    }

    let rows = write_temp(
        &dir,
        "rows.json",
        r#"{"rows":[{"token_secret":"t"}],"own_secret":"k"}"#,
    );
    let foreign = ["--foreign-at", "/rows"];
    let run_foreign = |args: &[&str]| run(&[args, &foreign[..]].concat());
    for args in [
        &["get", &rows][..],
        &["render", &rows],
        &["emit", "result", "--json-file", &rows],
    ] {
        let text = String::from_utf8(run_foreign(args).stdout).unwrap();
        assert!(text.contains(r#""rows":[{"token_secret":"t"}]"#), "{text}");
        assert!(text.contains(r#""own_secret":"***""#), "{text}");
    }
    assert_eq!(
        run_foreign(&["read", "--raw", &rows, "/rows"]).stdout,
        b"[{\"token_secret\":\"t\"}]\n"
    );
    assert_eq!(
        run_foreign(&[
            "read",
            "--raw",
            "--to",
            "text",
            &rows,
            "/rows/0/token_secret"
        ])
        .stdout,
        b"t"
    );
    let selected = run_foreign(&["get", &rows, "/rows/0/token_secret"]);
    assert_eq!(json_stdout(&selected)["result"]["value"], "t");
    assert_eq!(
        run_foreign(&["type", "--raw", &rows, "/rows/0/token_secret"]).stdout,
        b"string"
    );
    // The rest of the document keeps its protection.
    assert_eq!(
        run_foreign(&["read", "--raw", &rows]).status.code(),
        Some(1)
    );
    // A name on the way to the region is the document's own.
    let output = run(&["get", &rows, "--foreign-at", "/own_secret"]);
    assert_eq!(json_stdout(&output)["result"]["value"]["own_secret"], "***");

    // `-` is every element; a region elsewhere marks nothing.
    let nested = write_temp(
        &dir,
        "nested.json",
        r#"{"items":[{"row":{"a_secret":1},"b_secret":2},{"row":{"a_secret":3}}]}"#,
    );
    let output = run(&["get", &nested, "--foreign-at", "/items/-/row"]);
    assert_eq!(
        json_stdout(&output)["result"]["value"]["items"],
        serde_json::json!([{"row":{"a_secret":1},"b_secret":"***"},{"row":{"a_secret":3}}])
    );
    let output = run(&["get", &nested, "--foreign-at", "/item/-/row"]);
    assert_eq!(
        json_stdout(&output)["result"]["value"]["items"][1]["row"]["a_secret"],
        "***"
    );
    // On an object, `-` is the key it spells.
    let output = run_with_stdin(
        &["get", "-", "--foreign-at", "/m/-"],
        br#"{"m":{"-":{"a_secret":1},"x":{"a_secret":2}}}"#,
    );
    assert_eq!(
        json_stdout(&output)["result"]["value"]["m"],
        serde_json::json!({"-":{"a_secret":1},"x":{"a_secret":"***"}})
    );

    // An edit inside a region treats its names as content.
    let edit = ["set", &rows, "/rows/0/token_secret", "u"];
    let error = json_stderr(&run(&edit));
    assert_eq!(error["error"]["code"], "document_secret_argv");
    assert!(run_foreign(&edit).status.success());

    // A malformed path is refused before anything is read.
    let output = run(&["get", "absent.json", "--foreign-at", "rows"]);
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "cli_invalid_argument_value"
    );
}

/// A declared name is about the document, not about the envelope around it.
#[test]
fn a_declared_name_never_masks_the_envelope() {
    let output = run_with_stdin(
        &[
            "get",
            "-",
            "--secret-name",
            "format",
            "--secret-name",
            "value",
        ],
        br#"{"format":"x","kept":1}"#,
    );
    assert_eq!(
        json_stdout(&output)["result"],
        serde_json::json!({"code":"document","format":"json","value":{"format":"***","kept":1}})
    );
}

#[test]
fn test_root_reads_reject_address_only_flags() {
    let document = br#"{"items":[{"id":"one"}]}"#;
    let output = run_with_stdin(&["count", "--raw", "-", "--missing-ok"], document);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(error_code(&output), "cli_invalid_argument_value");
}
#[cfg(feature = "markdown")]
#[test]
fn test_default_absorbs_a_content_miss_but_not_an_ambiguity() {
    let temp_dir = TempDir::new().unwrap();

    // "Nothing matched" is a miss like any other, so `--default-text` covers it.
    // Without this a script reading an optional section by name — a README
    // that simply has no such heading — dies instead of taking its fallback.
    let plain = write_temp(&temp_dir, "plain.md", "# T\n\n> a quote\n");
    let missed = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &plain,
        "/h1/0/blocks/nothing like this/text",
        "--input-format",
        "markdown",
        "--default-text",
        "(none)",
    ]);
    assert!(missed.status.success(), "{missed:?}");
    assert_eq!(String::from_utf8_lossy(&missed.stdout), "(none)");

    // Several matched, so the document is not missing anything — the address
    // is. Falling back would answer a question the caller never asked.
    let twice = write_temp(&temp_dir, "twice.md", "# T\n\n> look one\n\n> look two\n");
    let ambiguous = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &twice,
        "/h1/0/blocks/look/text",
        "--input-format",
        "markdown",
        "--default-text",
        "(none)",
    ]);
    assert!(!ambiguous.status.success(), "{ambiguous:?}");
    assert!(ambiguous.stdout.is_empty());
    assert_eq!(
        json_stderr(&ambiguous)["error"]["code"],
        "document_ambiguous_match"
    );

    // `keys --missing-ok` shares the exemption, and the same split.
    let keys = run(&[
        "keys",
        "--raw",
        "--to",
        "lines",
        &plain,
        "/h1/0/blocks/nothing like this",
        "--input-format",
        "markdown",
        "--missing-ok",
    ]);
    assert!(keys.status.success(), "{keys:?}");
    assert!(keys.stdout.is_empty());
}

#[cfg(feature = "dotenv")]
#[test]
fn dotenv_set_preserves_crlf_keys_and_new_lines() {
    let temp = TempDir::new().unwrap();
    let file = write_temp(&temp, "crlf.env", "KEY=old\r\nexport OTHER=x\r\n");
    for (key, value) in [("KEY", "new"), ("OTHER", "y"), ("NEW", "z")] {
        let output = run(&["set", &file, &format!("/{key}"), value]);
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"KEY=new\r\nexport OTHER=y\r\nNEW=z\r\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/KEY"]).stdout,
        b"new"
    );
}

#[cfg(feature = "dotenv")]
#[test]
fn dotenv_set_preserves_crlf_around_comments_indentation_and_a_missing_final_newline() {
    let temp = TempDir::new().unwrap();

    // An inline comment sits between the value and the line ending; both stay.
    let commented = write_temp(&temp, "commented.env", "KEY=old # c\r\nOTHER=x\r\n");
    let output = run(&["set", &commented, "/KEY", "new"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read(&commented).unwrap(),
        b"KEY=new # c\r\nOTHER=x\r\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &commented, "/KEY"]).stdout,
        b"new"
    );

    // Leading indentation, with and without `export`, is not the editor's to drop.
    let indented = write_temp(
        &temp,
        "indented.env",
        "  KEY=old\r\n\texport OTHER=x # c\r\n",
    );
    for (key, value) in [("KEY", "new"), ("OTHER", "y")] {
        let output = run(&["set", &indented, &format!("/{key}"), value]);
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(
        std::fs::read(&indented).unwrap(),
        b"  KEY=new\r\n\texport OTHER=y # c\r\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &indented, "/OTHER"]).stdout,
        b"y"
    );

    // A final line with no terminator gets one in the file's own style before
    // the appended key; editing that final line in place adds nothing.
    let unterminated = write_temp(&temp, "unterminated.env", "A=1\r\nB=2");
    let output = run(&["set", &unterminated, "/B", "3"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::fs::read(&unterminated).unwrap(), b"A=1\r\nB=3");
    let output = run(&["set", &unterminated, "/NEW", "z"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read(&unterminated).unwrap(),
        b"A=1\r\nB=3\r\nNEW=z\r\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &unterminated, "/NEW"]).stdout,
        b"z"
    );
}

#[cfg(feature = "toml")]
#[test]
fn toml_mutations_preserve_crlf() {
    let temp = TempDir::new().unwrap();
    let file = write_temp(
        &temp,
        "crlf.toml",
        "a = 1\r\n# note\r\n[s]\r\nk = \"v\"\r\n",
    );
    let output = run(&["set", &file, "/s/k", "w"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"a = 1\r\n# note\r\n[s]\r\nk = \"w\"\r\n"
    );
    let output = run(&["unset", &file, "/s/k"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::fs::read(&file).unwrap(), b"a = 1\r\n# note\r\n[s]\r\n");
}

#[cfg(feature = "toml")]
#[test]
fn toml_crlf_file_stores_a_multiline_value_byte_for_byte() {
    let temp = TempDir::new().unwrap();
    let file = write_temp(&temp, "crlf.toml", "a = 1\r\nk = \"v\"\r\n");

    // Replacing an existing key: the value's own `\n` is not a line ending of
    // the document, so CRLF preservation must leave it alone.
    let output = run(&["set", &file, "/k", "x\ny"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::fs::read(&file).unwrap(), b"a = 1\r\nk = \"x\\ny\"\r\n");
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/k"]).stdout,
        b"x\ny"
    );

    // Appending a new key takes the same route.
    let output = run(&["set", &file, "/n", "p\n\"q\"\\\tr\n"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"a = 1\r\nk = \"x\\ny\"\r\nn = \"p\\n\\\"q\\\"\\\\\\tr\\n\"\r\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/n"]).stdout,
        b"p\n\"q\"\\\tr\n"
    );
}

#[cfg(feature = "toml")]
#[test]
fn toml_crlf_file_keeps_an_existing_multiline_string_when_another_key_changes() {
    let temp = TempDir::new().unwrap();
    let file = write_temp(
        &temp,
        "crlf.toml",
        "a = 1\r\nm = \"\"\"\r\nl1\r\nl2\"\"\"\r\nk = \"v\"\r\n",
    );
    let before = run(&["read", "--raw", "--to", "text", &file, "/m"]);
    assert!(before.status.success(), "{before:?}");
    assert_eq!(before.stdout, b"l1\r\nl2");

    let output = run(&["set", &file, "/k", "w"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"a = 1\r\nm = \"\"\"\r\nl1\r\nl2\"\"\"\r\nk = \"w\"\r\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/m"]).stdout,
        before.stdout
    );
}

#[cfg(unix)]
#[test]
fn value_succeeds_when_stdout_reader_has_closed() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    let temp = TempDir::new().unwrap();
    let file = write_temp(&temp, "value.json", r#"{"a":"hello"}"#);
    let (reader, writer) = UnixStream::pair().unwrap();
    drop(reader);
    let output = afdata()
        .args(["read", "--raw", "--to", "text", &file, "/a"])
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

/// The raw-output commands follow the same exit contract as every other
/// command: a write that fails for any reason but a closed reader is exit 1
/// with `output_write_failed` on stderr, never a bare exit 1.
#[cfg(unix)]
#[test]
fn raw_output_that_cannot_be_written_exits_4_with_a_diagnostic() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "doc.json", r#"{"a":[1,2],"s":"text"}"#);
    for args in [
        vec!["paths", "--raw", "--to", "lines", file.as_str()],
        vec!["keys", "--raw", "--to", "lines", file.as_str()],
        vec!["read", "--raw", "--to", "text", file.as_str(), "/s"],
    ] {
        // A zero file-size limit makes the first stdout write fail with EFBIG.
        let output = Command::new("sh")
            .arg("-c")
            .arg(r#"trap '' XFSZ; ulimit -f 0; exec "$0" "$@" > "$OUT""#)
            .arg(env!("CARGO_BIN_EXE_afdata"))
            .args(&args)
            .env("OUT", dir.path().join("out.txt"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert_eq!(
            json_stderr(&output)["error"]["code"],
            "output_write_failed",
            "{args:?}"
        );
    }
}

/// The protocol-event commands keep the same promise as the raw ones: an
/// unwritable stdout is exit 1 with `output_write_failed` on stderr, not a
/// silent exit 1 that leaves the caller guessing what failed.
#[cfg(unix)]
#[test]
fn event_output_that_cannot_be_written_exits_4_with_a_diagnostic() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "doc.json", r#"{"a":[1,2],"s":"text"}"#);
    for (args, yaml) in [
        (vec!["get", file.as_str()], false),
        (vec!["get", file.as_str(), "--output", "yaml"], true),
        (vec!["emit", "result", "--json", "{}"], false),
        (vec!["--version"], false),
    ] {
        let output = Command::new("sh")
            .arg("-c")
            .arg(r#"trap '' XFSZ; ulimit -f 0; exec "$0" "$@" > "$OUT""#)
            .arg(env!("CARGO_BIN_EXE_afdata"))
            .args(&args)
            .env("OUT", dir.path().join("out.txt"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        // The diagnostic is rendered in the format the call asked for.
        if yaml {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("code: \"output_write_failed\""), "{stderr}");
        } else {
            assert_eq!(
                json_stderr(&output)["error"]["code"],
                "output_write_failed",
                "{args:?}"
            );
        }
    }
}

/// A closed reader stays success with nothing on stderr for event output too.
#[cfg(unix)]
#[test]
fn event_output_to_a_closed_reader_is_silent_success() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "doc.json", r#"{"a":1}"#);
    for args in [
        vec!["get", file.as_str()],
        vec!["emit", "result", "--json", "{}"],
    ] {
        let (reader, writer) = UnixStream::pair().unwrap();
        drop(reader);
        let output = afdata()
            .args(&args)
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
    }
}

/// Nobody reading stderr does not turn a failure into a success, whichever
/// stream the caller asked for errors on.
#[cfg(unix)]
#[test]
fn a_failure_nobody_reads_is_still_a_failure() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("missing.json").display().to_string();
    let closed = || {
        let (reader, writer) = UnixStream::pair().unwrap();
        drop(reader);
        Stdio::from(OwnedFd::from(writer))
    };
    let mut split = afdata();
    split.args(["get", missing.as_str()]).stderr(closed());
    assert_eq!(split.output().unwrap().status.code(), Some(1));
    let mut merged = afdata();
    merged
        .args(["get", missing.as_str(), "--output-to", "stdout"])
        .stdout(closed());
    assert_eq!(merged.output().unwrap().status.code(), Some(1));
}

/// An output sink that cannot be opened is a file failure like any other, and
/// says which option named it, so a caller passing both knows which one to fix.
#[cfg(all(unix, feature = "stream-redirect"))]
#[test]
fn an_unopenable_output_file_is_a_file_error_that_names_its_argument() {
    let temp = TempDir::new().unwrap();
    let missing_dir = temp.path().join("no_such_dir");
    for (flag, id) in [
        ("--stdout-file", "stdout_file"),
        ("--stderr-file", "stderr_file"),
    ] {
        let sink = missing_dir.join("x").to_str().unwrap().to_string();
        let output = run(&["emit", "result", "--json", "{}", flag, &sink]);
        assert_eq!(output.status.code(), Some(1), "{flag}: {output:?}");
        assert!(output.stdout.is_empty(), "{flag}: {output:?}");
        let error = json_stderr(&output);
        assert_eq!(error["error"]["code"], "file_io_failed", "{flag}");
        assert_eq!(error["error"]["file"], sink, "{flag}");
        assert_eq!(error["error"]["reason"], "not_found", "{flag}");
        assert_eq!(error["error"]["argument_id"], id, "{flag}");
    }
}

#[cfg(feature = "stream-redirect")]
#[test]
fn invalid_emit_json_is_rejected_before_output_files_are_opened() {
    let temp = TempDir::new().unwrap();
    let stdout_file = write_temp(&temp, "stdout.txt", "keep stdout\n");
    let stderr_file = write_temp(&temp, "stderr.txt", "keep stderr\n");
    let output = run(&[
        "emit",
        "result",
        "--json",
        "{\"token_secret\":\"invalid_json_canary\",",
        "--output",
        "yaml",
        "--stdout-file",
        &stdout_file,
        "--stderr-file",
        &stderr_file,
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error = json_stderr(&output);
    assert_eq!(error["error"]["code"], "cli_invalid_argument_value");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("invalid_json_canary"));
    assert_eq!(
        std::fs::read_to_string(stdout_file).unwrap(),
        "keep stdout\n"
    );
    assert_eq!(
        std::fs::read_to_string(stderr_file).unwrap(),
        "keep stderr\n"
    );
}

#[test]
fn targeted_get_retains_url_redaction_context_and_absent_secrets() {
    let source = br#"{"connection_url":"https://u:targeted_url_canary@h/?token_secret=targeted_query_canary","pool_url":[{"endpoint":"https://u:nested_url_canary@h/"}],"token_secret":null}"#;
    let whole = run_with_stdin(&["get", "-"], source);
    let whole = json_stdout(&whole);
    for (key, expected) in [
        (
            "/connection_url",
            whole["result"]["value"]["connection_url"].clone(),
        ),
        (
            "/pool_url/0/endpoint",
            whole["result"]["value"]["pool_url"][0]["endpoint"].clone(),
        ),
        ("/token_secret", serde_json::Value::Null),
    ] {
        let output = run_with_stdin(&["get", "-", key], source);
        assert!(output.status.success(), "{key}: {output:?}");
        assert_eq!(json_stdout(&output)["result"]["value"], expected, "{key}");
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("canary"),
            "{key}: {output:?}"
        );
    }
}

/// A selected node reads exactly as it does inside the whole redacted
/// document: `get KEY` and `json KEY` judge it by its route, not by the last
/// segment of the address. An identifier that selects an array element is data,
/// so it never makes the element secret.
#[test]
fn a_selected_node_reads_as_it_does_in_the_whole_document() {
    let source = br#"{"name":"console","endpoint_url":"https://reviewer:pw_canary@h/?token_secret=query_canary&page=2","mirror_url":["https://u:mirror_canary@a/","https://b/"],"vault_secret":{"inner":{"leaf":"vault_canary"}},"absent_secret":null,"api_token":"token_canary","servers":[{"name":"api_secret","port":1,"password_secret":"server_canary"}]}"#;
    let configured = ["--secret-name", "api_token"];
    let mut whole_args = vec!["get", "-"];
    whole_args.extend(configured);
    let whole = json_stdout(&run_with_stdin(&whole_args, source))["result"]["value"].clone();
    assert!(!whole.to_string().contains("canary"), "{whole}");

    let by_name = ["--id-at", "/servers", "--id-field", "name"];
    for (key, addressing, expected) in [
        // A plain field.
        ("/name", &[][..], whole["name"].clone()),
        // URL credentials scrubbed, readable parts kept.
        ("/endpoint_url", &[][..], whole["endpoint_url"].clone()),
        // One element of a URL collection.
        ("/mirror_url/0", &[][..], whole["mirror_url"][0].clone()),
        ("/mirror_url/1", &[][..], whole["mirror_url"][1].clone()),
        // A secret is masked whole.
        ("/vault_secret", &[][..], whole["vault_secret"].clone()),
        // A secret field that is null stays null.
        ("/absent_secret", &[][..], whole["absent_secret"].clone()),
        // An exactly configured secret name.
        ("/api_token", &[][..], whole["api_token"].clone()),
        // An element selected by an identifier that looks like a secret name.
        (
            "/servers/api_secret",
            &by_name[..],
            whole["servers"][0].clone(),
        ),
        (
            "/servers/api_secret/port",
            &by_name[..],
            whole["servers"][0]["port"].clone(),
        ),
        (
            "/servers/api_secret/password_secret",
            &by_name[..],
            whole["servers"][0]["password_secret"].clone(),
        ),
        ("/servers/0", &[][..], whole["servers"][0].clone()),
    ] {
        let mut args = vec!["get", "-", key];
        args.extend(configured);
        args.extend(addressing);
        let output = run_with_stdin(&args, source);
        assert!(output.status.success(), "{key}: {output:?}");
        assert_eq!(
            json_stdout(&output)["result"]["value"],
            expected,
            "get {key}"
        );

        // `read` hands out exactly the data or nothing.
        let mut args = vec!["read", "--raw", "-", key];
        args.extend(configured);
        args.extend(addressing);
        let output = run_with_stdin(&args, source);
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("canary"),
            "{key}"
        );
        if output.status.success() {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
                expected,
                "read {key}"
            );
        } else {
            assert!(output.stdout.is_empty(), "{key}");
            assert_eq!(error_code(&output), "document_secret_redacted", "{key}");
        }
    }
    assert_eq!(whole["vault_secret"], "***");
    assert_eq!(whole["absent_secret"], serde_json::Value::Null);
    assert_eq!(whole["servers"][0]["name"], "api_secret");

    // The raw reads gate on the same route.
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/servers/api_secret/port",
            "--id-at",
            "/servers",
            "--id-field",
            "name",
        ],
        source,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1");
    let output = run_with_stdin(
        &[
            "keys",
            "--raw",
            "--to",
            "lines",
            "-",
            "/servers/api_secret",
            "--id-at",
            "/servers",
            "--id-field",
            "name",
        ],
        source,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"name\npassword_secret\nport\n");
    for args in [
        vec![
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/servers/api_secret/password_secret",
            "--id-at",
            "/servers",
            "--id-field",
            "name",
        ],
        vec![
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/api_token",
            "--secret-name",
            "api_token",
        ],
        vec![
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/vault_secret/inner/leaf",
        ],
        vec!["query", "--raw", "-", "--within", "/mirror_url"],
    ] {
        let output = run_with_stdin(&args, source);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(
            json_stderr(&output)["error"]["code"],
            "document_secret_redacted",
            "{args:?}"
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));
    }
}

/// `--max-input-bytes` carries its range in the registry: a value outside it is
/// refused at argv, before any redirect file is created. A value inside it
/// passes argv and reaches the sinks: on Unix they open, elsewhere stream
/// redirection reports that it is unsupported.
#[cfg(feature = "stream-redirect")]
#[test]
fn an_out_of_range_byte_budget_is_refused_before_any_sink_opens() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "doc.json", r#"{"a":1}"#);
    let stdout_file = dir.path().join("out.txt");
    let stderr_file = dir.path().join("err.txt");
    for (bytes, accepted) in [
        ("0", false),
        ("1", true),
        ("9007199254740991", true),
        ("9007199254740992", false),
    ] {
        let output = run(&[
            "get",
            &file,
            "--max-input-bytes",
            bytes,
            "--output",
            "yaml",
            "--output-to",
            "stdout",
            "--stdout-file",
            stdout_file.to_str().unwrap(),
            "--stderr-file",
            stderr_file.to_str().unwrap(),
        ]);
        if accepted {
            if cfg!(any(unix, windows)) {
                assert!(stdout_file.exists(), "{bytes}: {output:?}");
                std::fs::remove_file(&stdout_file).unwrap();
                let _ = std::fs::remove_file(&stderr_file);
            } else {
                assert_eq!(output.status.code(), Some(1), "{bytes}: {output:?}");
                assert_eq!(
                    json_stderr(&output)["error"]["code"],
                    "output_setup_failed",
                    "{bytes}"
                );
            }
            continue;
        }
        assert_eq!(output.status.code(), Some(1), "{bytes}: {output:?}");
        assert!(output.stdout.is_empty(), "{bytes}");
        assert_eq!(
            json_stderr(&output)["error"]["code"],
            "cli_invalid_argument_value",
            "{bytes}"
        );
        assert!(!stdout_file.exists(), "{bytes}");
        assert!(!stderr_file.exists(), "{bytes}");
    }
}

#[test]
fn raw_url_credentials_require_explicit_reveal() {
    let source = br#"{"connection_url":"https://u:raw_url_canary@h/?token_secret=raw_query_canary","public_url":"https://h/","pool_url":["https://u:nested_url_canary@h/"]}"#;
    {
        let command = "read";
        for key in ["/connection_url", "/pool_url/0"] {
            let output = run_with_stdin(&[command, "--raw", "--to", "text", "-", key], source);
            assert_eq!(output.status.code(), Some(1), "{command} {key}: {output:?}");
            assert!(output.stdout.is_empty());
            assert_eq!(
                json_stderr(&output)["error"]["code"],
                "document_secret_redacted"
            );
            assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));
        }
        let public = run_with_stdin(&[command, "--raw", "-", "/public_url"], source);
        assert!(public.status.success(), "{public:?}");
        // A literal fallback is the caller's own argv, delivered as written.
        let fallback = run_with_stdin(
            &[
                command,
                "--raw",
                "--to",
                "text",
                "-",
                "/missing_url",
                "--default-text",
                "https://u:fallback_url_literal@h/",
            ],
            source,
        );
        assert!(fallback.status.success(), "{fallback:?}");
        assert!(
            String::from_utf8_lossy(&fallback.stdout)
                .starts_with("https://u:fallback_url_literal@h/")
        );
        let revealed = run_with_stdin(
            &[
                command,
                "--raw",
                "--to",
                "text",
                "-",
                "/connection_url",
                "--reveal-secret",
            ],
            source,
        );
        assert!(revealed.status.success(), "{revealed:?}");
        assert!(String::from_utf8_lossy(&revealed.stdout).contains("raw_url_canary"));
    }
}

/// `value` refuses exactly the URLs `get` changes: what one command calls
/// protected, the other does too.
#[test]
fn a_raw_url_is_refused_exactly_when_get_changes_it() {
    let source = br#"{"contact_url":"mailto:x@y.z","padded_url":" https://h/ ","page_url":"https://h/a b","dsn_url":"user:dsn_canary@host/db","spaced_url":"https://u:spaced_canary@h/a b","query_url":"https://h/a b?token_secret=query_canary","redirect_url":"https://h/a b?next=https://u:redirect_canary@i/","email_url":"sip:alice:sip_canary@host"}"#;

    let source_value: serde_json::Value = serde_json::from_slice(source).unwrap();
    let whole = json_stdout(&run_with_stdin(&["get", "-"], source));
    for (key, raw) in source_value.as_object().unwrap() {
        let shown = &whole["result"]["value"][key];
        let clean = matches!(key.as_str(), "contact_url" | "padded_url");
        assert_eq!(shown == raw, clean, "{key}: {shown}");
        {
            let command = "read";
            let output = run_with_stdin(
                &[command, "--raw", "--to", "text", "-", &format!("/{key}")],
                source,
            );
            if clean {
                assert!(output.status.success(), "{command} {key}: {output:?}");
                assert_eq!(
                    String::from_utf8_lossy(&output.stdout).trim_end_matches('\n'),
                    raw.as_str().unwrap(),
                    "{command} {key}"
                );
                continue;
            }
            assert_eq!(output.status.code(), Some(1), "{command} {key}: {output:?}");
            assert!(output.stdout.is_empty(), "{command} {key}");
            assert_eq!(
                json_stderr(&output)["error"]["code"],
                "document_secret_redacted",
                "{command} {key}"
            );
            assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));
        }
    }
}

#[cfg(feature = "toml")]
#[test]
fn rejected_numeric_edits_do_not_echo_the_value_in_diagnostics() {
    let temp = TempDir::new().unwrap();
    let source = "amount_secret = 1\n";
    let file = write_temp(&temp, "config.toml", source);
    let canary = "987654321098765432109876543210";
    let number = write_temp(&temp, "number.json", canary);
    let output = run(&["set", &file, "/amount_secret", "--json-file", &number]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_unsupported_operation"
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains(canary),
        "{output:?}"
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), source);
}

#[test]
fn enumeration_rejects_names_that_would_split_or_truncate_output_records() {
    for command in ["keys", "paths"] {
        for (source, options) in [
            (br#"{"a":1,"b\nc":2}"#.as_slice(), vec![]),
            (br#"{"a":1,"b\u0000c":2}"#.as_slice(), vec!["--to", "nul"]),
            (br#"{"a":1,"b\u0000c":2}"#.as_slice(), vec![]),
        ] {
            let mut args = vec![command, "--raw", "-"];
            if options.is_empty() {
                args.extend(["--to", "lines"]);
            }
            args.extend(options);
            let output = run_with_stdin(&args, source);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
            assert!(
                output.stdout.is_empty(),
                "no partially framed records: {output:?}"
            );
            let error = &json_stderr(&output)["error"];
            assert_eq!(error["code"], "document_unframeable");
            assert_eq!(error["path"], "");
            // --nul is the way out for a newline and for nothing else.
            let advised = error["hint"] == "pass --to nul";
            assert_eq!(advised, source.contains(&b'n'), "{error}");
        }
    }
}

#[test]
fn enumeration_cannot_expose_keys_inside_a_secret_subtree() {
    let source = br#"{"vault_secret":{"credential_key_canary":{"nested_key_canary":1}}}"#;
    for command in ["keys", "paths", "type", "count"] {
        // A present name and an absent one are refused alike.
        let mut messages = Vec::new();
        for name in ["credential_key_canary", "absent"] {
            let path = format!("/vault_secret/{name}");
            let output = run_with_stdin(&[command, "--raw", "-", &path], source);
            assert_eq!(output.status.code(), Some(1), "{command}: {output:?}");
            assert!(output.stdout.is_empty());
            assert_eq!(error_code(&output), "document_secret_redacted");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(!stderr.contains("nested_key_canary"), "{stderr}");
            messages.push(stderr.replace(name, "NAME"));
        }
        assert_eq!(messages[0], messages[1], "{command}");
    }
}

#[test]
fn a_flag_left_without_its_value_is_not_told_to_use_the_equals_spelling() {
    let flag_next = run(&["emit", "result", "--json", "--output", "json"]);
    assert_eq!(flag_next.status.code(), Some(1), "{flag_next:?}");
    let error = &json_stderr(&flag_next)["error"];
    assert_eq!(error["code"], "cli_missing_argument_value");
    assert_eq!(
        error["hint"],
        "pass a value right after the argument; `afdata emit result --help` shows its value name"
    );

    let dash_value = run(&["emit", "result", "--json", "-x"]);
    assert_eq!(dash_value.status.code(), Some(1), "{dash_value:?}");
    assert_eq!(
        json_stderr(&dash_value)["error"]["hint"],
        "write `--json=VALUE` for a value that starts with `-`"
    );
}

#[test]
fn get_keeps_the_sign_of_a_json_negative_zero() {
    let output = run_with_stdin(&["get", "-", "/a"], br#"{"a":-0}"#);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("-0"),
        "get lost the sign of -0: {output:?}"
    );
}

#[test]
fn traversal_errors_name_the_scalar_that_blocked_them() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "k.json", r#"{"x":{"n":1},"s":1}"#);
    for arguments in [
        vec!["get", path.as_str(), "/x/n/z/w"],
        vec!["read", "--raw", "--to", "text", path.as_str(), "/x/n/z/w"],
        vec!["keys", "--raw", "--to", "lines", path.as_str(), "/x/n/z/w"],
        vec!["set", path.as_str(), "/x/n/z/w", "v"],
        vec!["unset", path.as_str(), "/x/n/z/w"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        let response = json_stderr(&output);
        assert_eq!(
            response["error"]["message"], "path `/x/n` is number, cannot traverse further",
            "{arguments:?}: {response}"
        );
    }
}

#[test]
fn an_unknown_format_names_the_flag_to_pass() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "x.conf", "a=1\n");
    let output = run(&["get", path.as_str()]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let response = json_stderr(&output);
    assert_eq!(
        response["error"]["code"], "document_format_unknown",
        "{response}"
    );
    assert_eq!(
        response["error"]["hint"], "pass --input-format FORMAT",
        "{response}"
    );
}

#[test]
fn test_not_scalar_and_not_container_messages_name_next_step() {
    let temp_dir = TempDir::new().unwrap();
    let path = write_temp(&temp_dir, "c.json", "{\"items\":[1],\"k\":\"v\"}\n");
    let out = run(&["read", "--raw", "--to", "text", &path, "/items"]);
    let msg = json_stderr(&out)["error"]["hint"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(msg.contains("list its children with `keys`"), "{msg}");
    assert!(msg.contains("`read --raw`"), "{msg}");
    let out = run(&["keys", "--raw", "--to", "lines", &path, "/k"]);
    let err = json_stderr(&out);
    assert_eq!(err["error"]["code"], "document_not_container");
    assert!(
        err["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("read it with `read --raw --to text`")
    );
}

#[test]
fn get_help_distinguishes_inspection_from_script_inputs_and_conditional_writes() {
    let help = run(&["get", "--help"]);
    assert!(help.status.success());
    let help = json_stdout(&help);
    let about = help["result"]["help"]["about"].as_str().unwrap();
    for usage in ["redacted", "read --raw", "bool equals"] {
        assert!(about.contains(usage), "{about}");
    }

    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "flags.json", r#"{"flag":"true"}"#);
    let json = run(&["read", "--raw", &file, "/flag"]);
    let scalar = run(&["read", "--raw", "--to", "text", &file, "/flag"]);
    assert!(json.status.success() && scalar.status.success());
    assert_eq!(json.stdout, b"\"true\"\n");
    assert_eq!(scalar.stdout, b"true");
    let change = run(&[
        "set",
        &file,
        "/flag",
        "--expect",
        "/flag",
        "--equals-json",
        "true",
        "--json",
        "false",
    ]);
    assert_eq!(change.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(file).unwrap(), r#"{"flag":"true"}"#);
}

#[test]
fn test_value_help_states_exact_bytes() {
    let out = run(&["read", "--help"]);
    let text =
        String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("no trailing newline"), "{text}");
    assert!(text.contains("--to"), "{text}");
    assert!(
        text.contains("$(...)") && text.contains("bool equals"),
        "{text}"
    );
}

#[cfg(feature = "plist")]
const INFO_PLIST: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/plist/Info.plist"
);
#[cfg(feature = "plist")]
const REGISTRY_PLIST: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/plist/registry.plist"
);

#[cfg(feature = "plist")]
#[test]
fn test_plist_get_maps_all_eight_value_types() {
    // `.plist` is detected from the extension; no --input-format needed.
    let output = run(&["get", INFO_PLIST]);
    assert!(output.status.success(), "{output:?}");
    let result = json_stdout(&output)["result"].clone();
    assert_eq!(result["format"], "plist");
    let value = &result["value"];
    assert_eq!(value["CFBundleIdentifier"], "org.example.sample");
    assert_eq!(value["CFBundleVersion"], 42);
    assert_eq!(value["MinimumOSVersion"], 17.5);
    assert_eq!(value["LSRequiresIPhoneOS"], true);
    assert_eq!(value["UIStatusBarHidden"], false);
    assert_eq!(value["BuildDate"], "2026-11-08T03:00:00Z");
    assert_eq!(value["Fingerprint"], "aGVsbG8=");
    assert_eq!(value["UIRequiredDeviceCapabilities"][1], "metal");
    assert_eq!(
        value["CFBundleURLTypes"][0]["CFBundleURLSchemes"][0],
        "sample"
    );

    let output = run(&["get", INFO_PLIST, "/CFBundleURLTypes/0/CFBundleURLName"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        json_stdout(&output)["result"]["value"],
        "org.example.sample.link"
    );
}

#[cfg(feature = "plist")]
#[test]
fn test_plist_value_values_keys_and_paths() {
    let output = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        INFO_PLIST,
        "/CFBundleShortVersionString",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1.4.0");
    for (path, expected) in [
        ("/CFBundleVersion", "42"),
        ("/MinimumOSVersion", "17.5"),
        ("/LSRequiresIPhoneOS", "true"),
        ("/BuildDate", "2026-11-08T03:00:00Z"),
        ("/Fingerprint", "aGVsbG8="),
    ] {
        let output = run(&["read", "--raw", "--to", "text", INFO_PLIST, path]);
        assert_eq!(output.stdout, expected.as_bytes(), "{output:?}");
    }

    let output = run(&["keys", "--raw", "--to", "lines", REGISTRY_PLIST, "/0"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "IOAddress\nIOBusyState\nIOLastUpdate\nIOProbeScore\nIORegistryEntryChildren\n\
         IORegistryEntryID\nIORegistryEntryName\n"
    );

    let output = run(&[
        "paths",
        "--raw",
        "--to",
        "lines",
        REGISTRY_PLIST,
        "/0/IORegistryEntryChildren/0",
    ]);
    assert!(output.status.success(), "{output:?}");
    let paths = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        paths.contains("/0/IORegistryEntryChildren/0/IORegistryEntryName"),
        "{paths}"
    );
    // An emitted address reads back.
    let output = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        REGISTRY_PLIST,
        "/0/IORegistryEntryChildren/0/IORegistryEntryChildren/0/IORegistryEntryName",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"Port0");

    let output = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        REGISTRY_PLIST,
        "/0/IORegistryEntryID",
    ]);
    assert_eq!(output.stdout, b"4294967296");
}

#[cfg(feature = "plist")]
#[test]
fn test_plist_reads_stdin_with_input_format() {
    let xml = std::fs::read(INFO_PLIST).unwrap();
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/CFBundleIdentifier",
            "--input-format",
            "plist",
        ],
        &xml,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"org.example.sample");
}

#[cfg(feature = "plist")]
#[test]
fn test_plist_is_read_only_at_argv() {
    let temp_dir = TempDir::new().unwrap();
    let copy = write_temp(
        &temp_dir,
        "Info.plist",
        &std::fs::read_to_string(INFO_PLIST).unwrap(),
    );
    let original = std::fs::read(&copy).unwrap();
    for args in [
        vec!["set", &copy, "/CFBundleVersion", "43"],
        vec!["unset", &copy, "/CFBundleVersion"],
        vec![
            "add",
            &copy,
            "/k",
            "--json",
            r#"{"n":"x"}"#,
            "--id-at",
            "/k",
            "--id-field",
            "n",
        ],
        vec!["unset", &copy, "/k/x", "--id-at", "/k", "--id-field", "n"],
    ] {
        let mut argv = args.clone();
        argv.extend(["--input-format", "plist"]);
        let refused = run(&argv);
        assert_eq!(refused.status.code(), Some(1), "{args:?}: {refused:?}");
        assert_eq!(
            json_stderr(&refused)["error"]["code"],
            "cli_invalid_argument_value",
            "{args:?}"
        );
    }
    assert_eq!(std::fs::read(&copy).unwrap(), original);
}

#[cfg(feature = "plist")]
#[test]
fn test_lint_reads_plist_with_and_without_input_format() {
    let by_extension = run(&["lint", INFO_PLIST]);
    assert_eq!(by_extension.status.code(), Some(0), "{by_extension:?}");
    let explicit = run(&["lint", INFO_PLIST, "--input-format", "plist"]);
    assert_eq!(explicit.status.code(), Some(0), "{explicit:?}");
    assert_eq!(by_extension.stdout, explicit.stdout);

    let stdin = std::fs::read(INFO_PLIST).unwrap();
    let piped = run_with_stdin(&["lint", "-", "--input-format", "plist"], &stdin);
    assert_eq!(piped.status.code(), Some(0), "{piped:?}");
}

#[cfg(feature = "plist")]
#[test]
fn test_write_verbs_refuse_a_plist_found_by_extension_at_runtime() {
    let temp_dir = TempDir::new().unwrap();
    let copy = write_temp(
        &temp_dir,
        "Info.plist",
        &std::fs::read_to_string(INFO_PLIST).unwrap(),
    );
    let original = std::fs::read(&copy).unwrap();
    for args in [
        vec!["set", &copy, "/CFBundleVersion", "43"],
        vec!["unset", &copy, "/CFBundleVersion"],
    ] {
        let refused = run(&args);
        assert_eq!(refused.status.code(), Some(1), "{args:?}: {refused:?}");
        assert!(refused.stdout.is_empty(), "{args:?}");
        assert_eq!(
            json_stderr(&refused)["error"]["code"],
            "document_unsupported_operation",
            "{args:?}"
        );
    }
    assert_eq!(std::fs::read(&copy).unwrap(), original);
}

#[cfg(feature = "plist")]
fn binary_plist_from(dir: &TempDir, xml: &str, name: &str) -> String {
    let path = dir.path().join(name);
    plist::Value::from_file(xml)
        .unwrap()
        .to_file_binary(&path)
        .unwrap();
    assert!(std::fs::read(&path).unwrap().starts_with(b"bplist"));
    path.to_str().unwrap().to_string()
}

#[cfg(feature = "plist")]
#[test]
fn test_binary_plist_reads_byte_identically_to_xml() {
    let dir = TempDir::new().unwrap();
    let info_binary = binary_plist_from(&dir, INFO_PLIST, "Info.binary.plist");
    let registry_binary = binary_plist_from(&dir, REGISTRY_PLIST, "registry.binary.plist");
    let cases: [(&str, &str, &[&str]); 2] = [
        (
            INFO_PLIST,
            &info_binary,
            &["/CFBundleVersion", "/BuildDate"],
        ),
        (REGISTRY_PLIST, &registry_binary, &["/0/IORegistryEntryID"]),
    ];
    for (xml, binary, keys) in cases {
        let both = |args: &[&str]| {
            let index = if args[0] == "raw" { 2 } else { 1 };
            let mut x = args.to_vec();
            x.insert(index, xml);
            let mut b = args.to_vec();
            b.insert(index, binary);
            (run(&x), run(&b))
        };
        let mut commands: Vec<Vec<&str>> = vec![
            vec!["get"],
            vec!["keys", "--raw", "--to", "lines"],
            vec!["paths", "--raw", "--to", "lines"],
        ];
        for key in keys {
            commands.push(vec!["get", key]);
            commands.push(vec!["read", "--raw", "--to", "text", key]);
        }
        for command in commands {
            let (x, b) = both(&command);
            assert!(x.status.success(), "{command:?} {x:?}");
            assert_eq!(x.stdout, b.stdout, "{command:?}");
            assert_eq!(x.stderr, b.stderr, "{command:?}");
        }
    }
    // `get` names the file in its envelope only through the path, so also pin
    // the value subtree.
    let output = run(&["get", &info_binary, "/CFBundleIdentifier"]);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("org.example.sample"),
        "{output:?}"
    );
}

#[cfg(feature = "plist")]
#[test]
fn test_binary_plist_reads_stdin_with_input_format() {
    let dir = TempDir::new().unwrap();
    let info_binary = binary_plist_from(&dir, INFO_PLIST, "Info.binary.plist");
    let binary = std::fs::read(&info_binary).unwrap();
    assert!(binary.starts_with(b"bplist"));
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/CFBundleIdentifier",
            "--input-format",
            "plist",
        ],
        &binary,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"org.example.sample");
}

#[cfg(feature = "plist")]
#[test]
fn test_binary_plist_read_as_another_format_names_the_flag() {
    let dir = TempDir::new().unwrap();
    let info_binary = binary_plist_from(&dir, INFO_PLIST, "Info.binary.plist");
    let expected = "failed to parse JSON: the input is a property list";
    let output = run(&["get", &info_binary, "--input-format", "json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error = json_stderr(&output)["error"].clone();
    assert_eq!(error["code"], "document_parse_failed");
    assert_eq!(error["message"].as_str().unwrap(), expected);

    let binary = std::fs::read(&info_binary).unwrap();
    let output = run_with_stdin(&["get", "-"], &binary);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error = json_stderr(&output)["error"].clone();
    assert_eq!(error["code"], "document_parse_failed");
    assert_eq!(error["message"].as_str().unwrap(), expected);

    // Magic with a malformed body is a plist parse failure, not UTF-8.
    let output = run_with_stdin(
        &["get", "-", "--input-format", "plist"],
        b"bplist00\xd1\x01\x02\xff\xfe",
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_parse_failed"
    );
}

// ---- shell JSON construction and raw JSON reads: object / array / json / has ----

const AWKWARD: &str = "q\"uote \\ back\nline é 日本";

fn assert_usage_rejected(output: &std::process::Output) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}

#[test]
fn object_escapes_values_and_round_trips_through_value() {
    let output = run(&[
        "object",
        "--raw",
        "--field",
        "note",
        AWKWARD,
        "--field",
        "path/like",
        "x",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    assert!(output.stdout.ends_with(b"\n"));
    assert_eq!(output.stdout.iter().filter(|b| **b == b'\n').count(), 1);

    let read = run_with_stdin(
        &["read", "--raw", "--to", "text", "-", "/note"],
        &output.stdout,
    );
    assert_eq!(read.stdout, AWKWARD.as_bytes());
    // A field name is one literal key, not a path.
    let read = run_with_stdin(&["keys", "--raw", "--to", "lines", "-"], &output.stdout);
    assert_eq!(String::from_utf8(read.stdout).unwrap(), "note\npath/like\n");
}

#[test]
fn object_embeds_json_and_keeps_number_literals() {
    let output = run(&[
        "object",
        "--raw",
        "--field",
        "name",
        "a=b",
        "--field",
        "n",
        "--json",
        "1.50",
        "--field",
        "flag",
        "--json",
        "true",
        "--field",
        "nothing",
        "--json",
        "null",
        "--field",
        "nested",
        "--json",
        r#"{"k":[1,2]}"#,
    ]);
    assert!(output.status.success(), "{output:?}");
    let parsed = json_stdout(&output);
    assert_eq!(parsed["name"], "a=b");
    assert_eq!(parsed["flag"], true);
    assert!(parsed["nothing"].is_null());
    assert_eq!(parsed["nested"]["k"][1], 2);
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("\"n\":1.50")
    );
}

#[test]
fn object_and_array_empty_forms() {
    assert_eq!(run(&["object", "--raw"]).stdout, b"{}\n");
    assert_eq!(run(&["array", "--raw"]).stdout, b"[]\n");
}

#[test]
fn array_strings_and_json_modes() {
    let output = run(&[
        "array",
        "--raw",
        "a",
        AWKWARD,
        "1",
        "--text=--",
        "--text=--foo",
        "-1",
        "",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.ends_with(b"\n"));
    assert_eq!(
        json_stdout(&output),
        serde_json::json!(["a", AWKWARD, "1", "--", "--foo", "-1", ""])
    );

    let output = run(&[
        "array", "--raw", "--json", "1", "x", "--json", "null", "--json", "[true]", "--json", "-2",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"[1,\"x\",null,[true],-2]\n");

    let output = run(&["array", "--raw", "1", "--json", "{bad"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "cli_invalid_argument_value"
    );
    assert!(output.stdout.is_empty());
}

#[cfg(all(feature = "toml", feature = "yaml"))]
#[test]
fn json_reads_toml_and_yaml_subtrees() {
    let toml = run_with_stdin(
        &["read", "--raw", "-", "/package", "--input-format", "toml"],
        b"[package]\nname = \"demo\"\ncount = 3\n",
    );
    assert!(toml.status.success());
    assert_eq!(toml.stdout, b"{\"count\":3,\"name\":\"demo\"}\n");

    let yaml = run_with_stdin(
        &["read", "--raw", "-", "/svc", "--input-format", "yaml"],
        b"svc:\n  port: 80\n  tags: [a, b]\n",
    );
    assert!(yaml.status.success());
    assert_eq!(yaml.stdout, b"{\"port\":80,\"tags\":[\"a\",\"b\"]}\n");
}

#[test]
fn count_prints_direct_children_without_a_trailing_newline() {
    const DOC: &[u8] = br#"{"arr":[1,[2,3],{"k":1}],"obj":{"a":{"x":1,"y":2},"b":1},"ea":[],"eo":{},"s":"v","z":null,"list":[{"id":"p"},{"id":"q"}]}"#;
    for (key, expected) in [
        ("/arr", "3"),
        ("/obj", "2"),
        ("/ea", "0"),
        ("/eo", "0"),
        ("/obj/a", "2"),
        ("/arr/1", "2"),
    ] {
        let output = run_with_stdin(&["count", "--raw", "-", key], DOC);
        assert_eq!(output.status.code(), Some(0), "{key}: {output:?}");
        assert_eq!(output.stdout, expected.as_bytes(), "{key}");
        assert!(output.stderr.is_empty(), "{key}");
    }
    let by_identity = run_with_stdin(
        &[
            "count",
            "--raw",
            "-",
            "/list",
            "--id-at",
            "/list",
            "--id-field",
            "id",
        ],
        DOC,
    );
    assert_eq!(by_identity.stdout, b"2");
    #[cfg(feature = "toml")]
    {
        let toml = run_with_stdin(
            &["count", "--raw", "-", "/pkg", "--input-format", "toml"],
            b"[pkg]\na = 1\nb = 2\nc = 3\n",
        );
        assert_eq!(toml.stdout, b"3");
    }
}

#[test]
fn count_refuses_scalars_and_reports_misses_unless_missing_ok() {
    const DOC: &[u8] = br#"{"s":"v","n":1,"z":null,"o":{"k":1}}"#;
    for key in ["/s", "/n"] {
        let output = run_with_stdin(&["count", "--raw", "-", key], DOC);
        assert_eq!(output.status.code(), Some(1), "{key}");
        assert!(output.stdout.is_empty(), "{key}");
        assert_eq!(error_code(&output), "document_not_container", "{key}");
        // --missing-ok only forgives absence, never a scalar.
        let output = run_with_stdin(&["count", "--raw", "-", key, "--missing-ok"], DOC);
        assert_eq!(error_code(&output), "document_not_container", "{key}");
    }
    let missing = run_with_stdin(&["count", "--raw", "-", "/nope"], DOC);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert_eq!(error_code(&missing), "document_path_not_found");
    for key in ["/nope", "/o/nope/deeper"] {
        let forgiven = run_with_stdin(&["count", "--raw", "-", key, "--missing-ok"], DOC);
        assert_eq!(forgiven.status.code(), Some(0), "{key}");
        assert_eq!(forgiven.stdout, b"0", "{key}");
    }

    let temp_dir = TempDir::new().unwrap();
    let absent = temp_dir.path().join("absent.json");
    for extra in [&[][..], &["--missing-ok"][..]] {
        let mut args = vec!["count", "--raw", absent.to_str().unwrap(), "/a"];
        args.extend_from_slice(extra);
        let output = run(&args);
        assert_eq!(output.status.code(), Some(1), "{extra:?}");
        assert!(output.stdout.is_empty(), "{extra:?}");
        assert_eq!(error_code(&output), "file_io_failed");
    }
    let parse = run_with_stdin(&["count", "--raw", "-", "/a"], b"{broken");
    assert_eq!(parse.status.code(), Some(1));
    assert_eq!(error_code(&parse), "document_parse_failed");
}

#[test]
fn values_null_frames_records_with_nul_like_paths() {
    for (data, expected) in [
        (br#"["a","b\nc",""]"#.as_slice(), b"a\0b\nc\0\0".as_slice()),
        (b"[]", b""),
    ] {
        let o = run_with_stdin(&["query", "--raw", "-", "--to", "nul"], data);
        assert!(o.status.success(), "{o:?}");
        assert_eq!(o.stdout, expected);
    }
}

#[test]
fn a_constructor_names_the_member_and_the_format_it_refuses() {
    let secret = run_with_stdin(
        &[
            "object",
            "--raw",
            "--field",
            "api_key_secret",
            "--text-file",
            "-",
        ],
        b"canary",
    );
    let error = &json_stderr(&secret)["error"];
    assert_eq!(error["code"], "document_secret_redacted");
    assert_eq!(error["path"], "/api_key_secret");
    assert!(!error.to_string().contains("canary"));

    for args in [
        ["array", "--raw", "--json", "null", "--to", "toml"].as_slice(),
        &[
            "object", "--raw", "--field", "a", "--json", "null", "--to", "toml",
        ],
    ] {
        let error = &json_stderr(&run(args))["error"];
        assert_eq!(error["code"], "document_unrepresentable");
        assert_eq!(error["format"], "toml");
    }
}

#[test]
fn text_that_is_not_utf8_says_where_it_ends_whatever_it_came_from() {
    let temp = TempDir::new().unwrap();
    let file = temp.path().join("a.json");
    std::fs::write(&file, b"a\xffb").unwrap();
    let file = file.to_str().unwrap();
    for output in [
        run(&["get", file]),
        run(&["text", "find", file, "--text", "a"]),
        run_with_stdin(&["get", "-"], b"a\xffb"),
        run_with_stdin(&["text", "find", "-", "--text", "a"], b"a\xffb"),
    ] {
        let error = &json_stderr(&output)["error"];
        assert_eq!(error["code"], "input_not_utf8");
        assert_eq!(error["valid_bytes"], 1, "{error}");
    }
}

#[test]
fn path_output_reads_back_the_original_node() {
    for key in [
        "a.b", "a\\b", "a/b", "a~b", "~1", "*", "a b", "a\nb", "-", "",
    ] {
        let doc = serde_json::json!({ "outer": { key: "found" } }).to_string();
        let joined = run(&["path", "--raw", "outer", key]);
        assert_eq!(joined.status.code(), Some(0), "{key:?}: {joined:?}");
        assert!(joined.stderr.is_empty(), "{key:?}");
        assert!(
            !joined.stdout.ends_with(b"\n") || key.ends_with('\n'),
            "{key:?}"
        );
        let joined = String::from_utf8(joined.stdout).unwrap();
        let read = run_with_stdin(
            &["read", "--raw", "--to", "text", "-", &joined],
            doc.as_bytes(),
        );
        assert_eq!(read.status.code(), Some(0), "{key:?}: {joined:?}");
        assert_eq!(read.stdout, b"found", "{key:?}: {joined:?}");
    }
}

// ═══════════════════════════════════════════
// A path through a scalar leads to no value, like a missing key
// ═══════════════════════════════════════════

const SCALAR_MIDDLE_DOC: &[u8] = br#"{"b":1,"c":{"version":"2"},"s":"text","z":null}"#;

// ═══════════════════════════════════════════
// Empty input and non-regular files name the way out
// ═══════════════════════════════════════════

#[test]
fn test_empty_stdin_is_document_empty_naming_stdin() {
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/x",
            "--input-format",
            "json",
        ],
        b"",
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = json_stderr(&output)["error"].clone();
    assert_eq!(error["code"], "document_empty");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("stdin is empty"),
        "{error}"
    );
}

#[test]
fn test_empty_file_is_document_empty_naming_the_path() {
    let temp_dir = TempDir::new().unwrap();
    let path = write_temp(&temp_dir, "empty.json", "");
    let output = run(&["read", "--raw", "--to", "text", &path, "/x"]);
    let error = json_stderr(&output)["error"].clone();
    assert_eq!(error["code"], "document_empty");
    assert!(
        error["message"].as_str().unwrap().contains(&path),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn a_special_file_points_at_stdin_only_where_stdin_is_taken() {
    let json = ["--input-format", "json"];
    for (arguments, hint) in [
        (
            &["read", "--raw", "--to", "text", "/dev/null", "/x"][..],
            "pass `-` to read stdin",
        ),
        (&["lint", "/dev/null"], "pass `-` to read stdin"),
        // An edit changes a file in place, so it refuses `-`.
        (&["set", "/dev/null", "/a", "--json", "2"], ""),
    ] {
        let output = run(&[arguments, &json].concat());
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        let error = json_stderr(&output)["error"].clone();
        assert_eq!(error["code"], "file_unsupported_operation", "{error}");
        assert_eq!(error["reason"], "special_file", "{error}");
        assert_eq!(error["file"], "/dev/null", "{error}");
        assert_eq!(error["hint"].as_str().unwrap_or_default(), hint, "{error}");
    }
}

// A `null` at a container position is "no value": `--missing-ok` reads it as
// empty, without the flag it is `document_null_value`. A real scalar stays a
// type error.
#[cfg(feature = "yaml")]
#[test]
fn null_at_a_container_position_follows_missing_ok() {
    let dir = TempDir::new().unwrap();
    let json = write_temp(&dir, "nulls.json", r#"{"items":null,"label":"x"}"#);
    let yaml = write_temp(&dir, "nulls.yaml", "items:\nlabel: x\n");
    for file in [&json, &yaml] {
        for args in [
            vec!["count", "--raw", file.as_str(), "/items"],
            vec!["keys", "--raw", "--to", "lines", file.as_str(), "/items"],
            vec!["paths", "--raw", "--to", "lines", file.as_str(), "/items"],
        ] {
            let output = run(&args);
            assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
            assert_eq!(error_code(&output), "document_null_value", "{args:?}");
            assert!(output.stdout.is_empty(), "{args:?}");

            let mut tolerant = args.clone();
            tolerant.push("--missing-ok");
            let output = run(&tolerant);
            assert_eq!(output.status.code(), Some(0), "{tolerant:?}: {output:?}");
            let expected: &[u8] = if args[0] == "count" { b"0" } else { b"" };
            assert_eq!(output.stdout, expected, "{tolerant:?}");
        }
        let output = run(&["count", "--raw", file, "/label", "--missing-ok"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(error_code(&output), "document_not_container");
        let output = run(&["assert", "has", file, "/items"]);
        assert!(output.status.success(), "{output:?}");
    }
}

#[test]
fn count_without_a_key_counts_the_document_root() {
    let dir = TempDir::new().unwrap();
    let array = write_temp(&dir, "root.json", r#"[{"name":"a"},{"name":"b"}]"#);
    let object = write_temp(&dir, "root-object.json", r#"{"a":1,"b":2,"c":3}"#);
    let output = run(&["count", "--raw", &array]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"2");
    let output = run(&["count", "--raw", &object]);
    assert_eq!(output.stdout, b"3");
    let output = run_with_stdin(&["count", "--raw", "-"], br#"[1,2,3,4]"#);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"4");

    let output = run(&["count", "--raw", &array, "--missing-ok"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "cli_invalid_argument_value");
}

#[cfg(feature = "plist")]
#[test]
fn xml_plist_on_stdin_names_the_flag() {
    let expected = "failed to parse JSON: the input is a property list";
    for input in [
        &b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict/></plist>"[..],
        b"  <plist version=\"1.0\"><dict/></plist>",
        b"<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"x\"><plist/>",
    ] {
        let output = run_with_stdin(&["read", "--raw", "--to", "text", "-", "/Name"], input);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let error = json_stderr(&output)["error"].clone();
        assert_eq!(error["code"], "document_parse_failed");
        assert_eq!(error["message"].as_str().unwrap(), expected);
    }
}

fn error_code(output: &std::process::Output) -> String {
    json_stderr(output)["error"]["code"]
        .as_str()
        .unwrap()
        .to_string()
}

#[cfg(feature = "toml")]
#[test]
fn toml_array_of_tables_is_edited_by_index_and_by_identity() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(
        &dir,
        "tables.toml",
        "[[items]]\nname = \"one\"\n\n# second\n[[items]]\nname = \"two\"\n",
    );
    let ok = |arguments: &[&str]| {
        let output = run(arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
    };
    let declared = ["--id-at", "/items", "--id-field", "name"];
    ok(&["set", &path, "/items/1/name", "second"]);
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &path, "/items/1/name"]).stdout,
        b"second"
    );
    // Renaming through the identity would leave the address naming nothing.
    let mut args = vec!["set", path.as_str(), "/items/one/name", "first"];
    args.extend(declared);
    assert_eq!(error_code(&run(&args)), "document_identity_changed");
    ok(&["set", &path, "/items/0/name", "first"]);
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &path, "/items/0/name"]).stdout,
        b"first"
    );
    ok(&["add", &path, "/items", "--json", r#"{"name":"three"}"#]);
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &path, "/items/2/name"]).stdout,
        b"three"
    );
    let mut args = vec!["unset", path.as_str(), "/items/first"];
    args.extend(declared);
    ok(&args);
    ok(&["unset", &path, "/items/0"]);
    let rest = std::fs::read_to_string(&path).unwrap();
    assert_eq!(rest, "\n[[items]]\nname = \"three\"\n");
}

/// A node that aliases share cannot be edited without changing every alias, so
/// afdata refuses under its own code and wording; a mapping that only inherits
/// a key through `<<` gets an overriding entry of its own.
#[cfg(feature = "yaml")]
#[test]
fn yaml_shared_nodes_are_refused_by_afdata_and_merged_keys_are_overridden() {
    let dir = TempDir::new().unwrap();
    let source = "base: &b\n  k: 1\nm:\n  <<: *b\nref: *b\n";
    let path = write_temp(&dir, "shared.yaml", source);
    for arguments in [
        vec!["set", &path, "/base/k", "--text", "z"],
        vec!["unset", &path, "/base/k"],
        vec!["set", &path, "/ref/k", "--text", "z"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert_eq!(error_code(&output), "document_shared_node", "{arguments:?}");
        let response = json_stderr(&output);
        let message = response["error"]["message"].as_str().unwrap();
        for leaked in ["materialise", "parse error", "splice"] {
            assert!(!message.contains(leaked), "{message}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }
    // Replacing the alias site itself is the documented way out.
    let output = run(&["set", &path, "/ref", "--text", "own", "--replace"]);
    assert!(output.status.success(), "{output:?}");
    // A key the mapping only inherits is written as an entry of its own.
    let output = run(&["set", &path, "/m/k", "--text", "z"]);
    assert!(output.status.success(), "{output:?}");
    let output = run(&["set", &path, "/m/fresh", "x"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "base: &b\n  k: 1\nm:\n  <<: *b\n  k: z\n  fresh: x\nref: own\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &path, "/base/k"]).stdout,
        b"1"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &path, "/m/k"]).stdout,
        b"z"
    );
}

/// New members follow the file's own line endings and indentation unit.
#[test]
fn json_inserts_follow_the_files_line_endings_and_indentation() {
    let dir = TempDir::new().unwrap();
    let crlf = write_temp(
        &dir,
        "crlf.json",
        "{\r\n  \"c\": {\r\n    \"d\": 1\r\n  }\r\n}\r\n",
    );
    let output = run(&["set", &crlf, "/c/e", "--json", "{\"f\":[1]}"]);
    assert!(output.status.success(), "{output:?}");
    let text = std::fs::read(&crlf).unwrap();
    let bare_newlines = text
        .iter()
        .enumerate()
        .filter(|(index, byte)| **byte == b'\n' && (*index == 0 || text[*index - 1] != b'\r'))
        .count();
    assert_eq!(bare_newlines, 0, "{:?}", String::from_utf8_lossy(&text));

    let tabs = write_temp(&dir, "tabs.json", "{\n\t\"c\": {\n\t\t\"d\": 1\n\t}\n}\n");
    let output = run(&["set", &tabs, "/c/e", "--json", "{\"f\":[1]}"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&tabs).unwrap(),
        "{\n\t\"c\": {\n\t\t\"d\": 1,\n\t\t\"e\": {\n\t\t\t\"f\": [\n\t\t\t\t1\n\t\t\t]\n\t\t}\n\t}\n}\n"
    );
}

/// JSON text handed on the command line (`--default-json`, `--json`) that does not
/// parse is an argument error too.
#[test]
fn malformed_embedded_json_is_an_argument_error() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "doc.json", "{\"a\":1}");
    for arguments in [
        vec![
            "read",
            "--raw",
            file.as_str(),
            "/missing",
            "--default-json",
            "{bad",
        ],
        vec!["array", "--raw", "--json", "{bad"],
        vec!["object", "--raw", "--field", "a", "--json", "{bad"],
        vec!["emit", "result", "--json", "{bad"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert_eq!(
            error_code(&output),
            "cli_invalid_argument_value",
            "{arguments:?}"
        );
    }
}

/// `--max-input-bytes` bounds a document read from stdin exactly as it bounds
/// one read from a file.
#[test]
fn max_file_bytes_caps_stdin() {
    let document = b"{\"a\":1,\"pad\":\"xxxxxxxxxxxxxxxxxxxx\"}";
    for arguments in [
        vec![
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/a",
            "--max-input-bytes",
            "8",
        ],
        vec!["lint", "-", "--max-input-bytes", "8"],
        vec![
            "validate",
            "-",
            "--contract",
            "event",
            "--max-input-bytes",
            "8",
        ],
        vec!["render", "-", "--max-input-bytes", "8"],
        #[cfg(feature = "skill")]
        vec!["skill", "validate", "-", "--max-input-bytes", "8"],
    ] {
        let output = run_with_stdin(&arguments, document);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert_eq!(error_code(&output), "input_too_large", "{arguments:?}");
    }
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/a",
            "--max-input-bytes",
            "4096",
        ],
        document,
    );
    assert_eq!(output.stdout, b"1");
}

/// With every protocol event routed to stderr nothing is written to stdout, so
/// a stdout file sink is a contradiction: refused, and no empty file is left.
#[cfg(feature = "stream-redirect")]
#[test]
fn stdout_file_with_output_to_stderr_is_refused_without_creating_it() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "doc.json", "{\"a\":1}");
    let sink = dir.path().join("out.log");
    let output = run(&[
        "get",
        &file,
        "/a",
        "--output-to",
        "stderr",
        "--stdout-file",
        sink.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "cli_unregistered_combination");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("--stdout-file cannot be combined with --output-to stderr"));
    assert!(!sink.exists());
}

#[cfg(feature = "toml")]
#[test]
fn toml_cli_saves_only_round_trippable_values() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "sample.toml", "n = 0\n");
    let output = run(&["set", &path, "/n", "--json", "9007199254740993.0"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("document_write_would_corrupt"),
        "{output:?}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "n = 0\n");

    std::fs::write(&path, "[a.b]\nleaf = 1\n").unwrap();
    let output = run(&["unset", &path, "/a/b"]);
    assert!(output.status.success(), "{output:?}");
    let output = run(&["read", "--raw", &path]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"{\"a\":{}}\n");
}

#[cfg(unix)]
#[test]
fn set_preserves_unix_owner_group_and_mode() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, fchown};

    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "group.json", "{\"a\":1}\n");
    let file = std::fs::File::open(&path).unwrap();
    let original = file.metadata().unwrap();
    let groups = std::process::Command::new("id").arg("-G").output().unwrap();
    assert!(groups.status.success());
    let groups = String::from_utf8(groups.stdout).unwrap();
    if let Some(group) = groups
        .split_whitespace()
        .filter_map(|value| value.parse().ok())
        .find(|group| *group != original.gid())
    {
        fchown(&file, None, Some(group)).unwrap();
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o640))
        .unwrap();
    let expected = file.metadata().unwrap();
    let output = run(&["set", &path, "/b", "--json", "2"]);
    assert!(output.status.success(), "{output:?}");
    let actual = std::fs::metadata(&path).unwrap();
    assert_eq!(actual.uid(), expected.uid());
    assert_eq!(actual.gid(), expected.gid());
    assert_eq!(actual.mode() & 0o777, 0o640);
}

#[cfg(feature = "ini")]
#[test]
fn ini_preserves_bom_and_keeps_section_comments_attached() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "port.ini", "\u{feff}port=8080\r\n");
    let output = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &path,
        "/port",
        "--default-text",
        "80",
    ]);
    assert_eq!(output.stdout, b"8080");
    assert!(run(&["set", &path, "/port", "9090"]).status.success());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "\u{feff}port=9090\r\n"
    );

    let path = write_temp(
        &dir,
        "sections.ini",
        "\u{feff}[a]\nx=1\n\n; about b\n[b]\ny=2\n",
    );
    assert!(run(&["set", &path, "/a/new", "v"]).status.success());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "\u{feff}[a]\nx=1\nnew=v\n\n; about b\n[b]\ny=2\n"
    );
    assert!(run(&["unset", &path, "/a"]).status.success());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "\u{feff}\n; about b\n[b]\ny=2\n"
    );
}

/// Everything a read returns can be written back in one piece: an array of
/// tables and an INI section are values like any other.
#[cfg(all(feature = "toml", feature = "ini"))]
#[test]
fn an_array_of_tables_and_an_ini_section_are_replaced_whole() {
    let dir = TempDir::new().unwrap();
    let tables = "a = 1\n\n# first\n[[t]]\nn = 1 # one\n\n# second\n[[t]]\nn = 2\n\n[z]\nk = 1\n";
    let ini = "top = 1\n\n[s]\n# about a\na = 1\nb = 2\n\n[t]\nk = v\n";
    for (name, source, path, json, expected) in [
        (
            "a.toml",
            tables,
            "/t",
            r#"[{"n":3},{"n":2},{"n":4}]"#,
            "a = 1\n\n# first\n[[t]]\nn = 3 # one\n\n# second\n[[t]]\nn = 2\n\n[[t]]\nn = 4\n\n[z]\nk = 1\n",
        ),
        (
            "b.toml",
            tables,
            "/t",
            r#"[{"n":1}]"#,
            "a = 1\n\n# first\n[[t]]\nn = 1 # one\n\n[z]\nk = 1\n",
        ),
        (
            "a.ini",
            ini,
            "/s",
            r#"{"a":"5","c":"3"}"#,
            "top = 1\n\n[s]\n# about a\na = 5\nc=3\n\n[t]\nk = v\n",
        ),
        (
            "b.ini",
            ini,
            "/new",
            "{}",
            "top = 1\n\n[s]\n# about a\na = 1\nb = 2\n\n[t]\nk = v\n\n[new]\n",
        ),
    ] {
        let file = write_temp(&dir, name, source);
        let output = run(&["set", &file, path, "--json", json]);
        assert!(output.status.success(), "{name}: {output:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected, "{name}");
    }
    for json in ["[]", "[1]", "5"] {
        let file = write_temp(&dir, "c.toml", tables);
        let output = run(&["set", &file, "/t", "--replace", "--json", json]);
        assert!(output.status.success(), "{json}: {output:?}");
        assert_eq!(
            run(&["read", "--raw", &file, "/t"]).stdout,
            format!("{json}\n").as_bytes()
        );
        assert_eq!(
            run(&["read", "--raw", "--to", "text", &file, "/z/k"]).stdout,
            b"1"
        );
    }
}

/// The comments a file opens with stay first when its first entry arrives, and
/// a file holding nothing else can receive one.
#[test]
fn a_first_entry_goes_below_the_comments_the_file_opens_with() {
    let dir = TempDir::new().unwrap();
    for (name, value, before, after) in [
        ("a.toml", "2", "# header", "# header\ntop = 2\n"),
        ("b.toml", "2", "# header\r\n", "# header\r\ntop = 2\r\n"),
        (
            "c.toml",
            "2",
            "# header\n\n# about t\n[t]\nz = 1\n",
            "# header\n\ntop = 2\n# about t\n[t]\nz = 1\n",
        ),
        ("a.ini", "\"2\"", "# header\n", "# header\ntop=2\n"),
        (
            "b.ini",
            "\"2\"",
            "; header\n\n[t]\nz=1\n",
            "; header\n\ntop=2\n[t]\nz=1\n",
        ),
        ("a.env", "\"2\"", "# header\n", "# header\ntop=2\n"),
        ("a.yaml", "2", "# header\n", "# header\ntop: 2\n"),
        ("b.yaml", "2", "", "top: 2\n"),
    ] {
        let path = write_temp(&dir, name, before);
        let output = run(&["set", &path, "/top", "--json", value]);
        assert!(output.status.success(), "{name}: {output:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after, "{name}");
    }
    let path = write_temp(&dir, "null.json", "null");
    let output = run(&["set", &path, "/top", "2"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        json_stderr(&output)["error"]["code"],
        "document_type_mismatch"
    );
}

/// A byte-order mark is about the file, not about its format: every reader
/// skips it and every edit keeps it.
#[test]
fn a_byte_order_mark_is_skipped_by_reads_and_kept_by_edits() {
    let dir = TempDir::new().unwrap();
    for (name, format, before, after) in [
        ("a.json", "json", "{\"a\":\"1\"}", "{\"a\":\"2\"}"),
        ("a.yaml", "yaml", "a: \"1\"\n", "a: \"2\"\n"),
        ("a.toml", "toml", "a = \"1\"\n", "a = \"2\"\n"),
        ("a.env", "dotenv", "a=1\n", "a=2\n"),
        ("a.ini", "ini", "a=1\n", "a=2\n"),
        (
            "a.md",
            "yaml-frontmatter",
            "---\na: \"1\"\n---\n# T\n",
            "---\na: \"2\"\n---\n# T\n",
        ),
        (
            "b.md",
            "toml-frontmatter",
            "+++\na = \"1\"\n+++\n# T\n",
            "+++\na = \"2\"\n+++\n# T\n",
        ),
    ] {
        let path = write_temp(&dir, name, &format!("\u{feff}{before}"));
        let read = run(&[
            "read",
            "--raw",
            "--to",
            "text",
            &path,
            "/a",
            "--input-format",
            format,
        ]);
        assert_eq!(read.stdout, b"1", "{name}: {read:?}");
        let set = run(&["set", &path, "/a", "--text", "2", "--input-format", format]);
        assert!(set.status.success(), "{name}: {set:?}");
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, format!("\u{feff}{after}"), "{name}");
    }
    for (format, source, path, expected) in [
        ("jsonl", "\u{feff}{\"a\":1}\n{\"a\":2}\n", "/0/a", "1"),
        ("markdown", "\u{feff}# T\n", "/h1/0/text", "T"),
    ] {
        let arguments = [
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            path,
            "--input-format",
            format,
        ];
        let read = run_with_stdin(&arguments, source.as_bytes());
        assert_eq!(read.stdout, expected.as_bytes(), "{format}: {read:?}");
    }
    for command in [
        &["lint", "-"][..],
        &["render", "-"],
        &["validate", "-", "--contract", "event"],
    ] {
        let event = "\u{feff}{\"kind\":\"result\",\"result\":{}}";
        let output = run_with_stdin(command, event.as_bytes());
        assert!(output.status.success(), "{command:?}: {output:?}");
    }
}

#[cfg(feature = "toml")]
#[test]
fn unset_preserves_toml_header_before_a_key_or_table() {
    let dir = TempDir::new().unwrap();
    for (file, source, remaining) in [
        ("key.toml", "# File header\n\na = 1\nb = 2\n", "b = 2\n"),
        (
            "table.toml",
            "# File header\n\n[a]\nx = 1\n\n[b]\ny = 2\n",
            "\n[b]\ny = 2\n",
        ),
    ] {
        let path = write_temp(&dir, file, source);
        let output = run(&["unset", &path, "/a"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("# File header\n\n{remaining}")
        );
    }
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_writes_quote_legacy_scalar_spellings() {
    let dir = TempDir::new().unwrap();
    for source in [
        "keep: ok\nexisting: before\n",
        "{keep: ok, existing: before}\n",
    ] {
        let path = write_temp(&dir, "legacy.yaml", source);
        for args in [
            vec!["set", &path, "/existing", "no"],
            vec!["set", &path, "/yes", "on"],
            vec![
                "set",
                &path,
                "/nested",
                "--json",
                r#"{"off":"y","n":"2024-01-01","value":"1_000"}"#,
            ],
        ] {
            let output = run(&args);
            assert!(output.status.success(), "{output:?}");
        }
        let output = std::fs::read_to_string(&path).unwrap();
        for spelling in ["no", "yes", "on", "off", "y", "n", "2024-01-01", "1_000"] {
            assert!(
                output.contains(&format!("\"{spelling}\"")),
                "{spelling}: {output}"
            );
        }
        assert!(output.contains("keep: ok"), "{output}");
    }
}

#[cfg(feature = "yaml")]
#[test]
fn a_non_finite_number_is_refused_alike_in_every_output_format() {
    let input = b"config:\n  offsets: [1, .inf]\n  offset_secret: .nan\n";
    let reading = |arguments: &[&str]| {
        run_with_stdin(&[arguments, &["--input-format", "yaml"]].concat(), input)
    };
    for format in ["json", "yaml", "plain"] {
        for (path, place) in [
            ("/config", "/config/offsets/1"),
            ("/config/offsets/1", "/config/offsets/1"),
        ] {
            let output = reading(&["get", "-", path, "--output", format]);
            assert_eq!(output.status.code(), Some(1), "{format} {path}");
            assert!(output.stdout.is_empty(), "{format} {path}");
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains("document_non_finite_number"), "{error}");
            assert!(error.contains(&format!("`{place}`")), "{error}");
        }
        // What redaction masks is no number any more.
        let output = reading(&["get", "-", "/config/offset_secret", "--output", format]);
        assert!(output.status.success(), "{output:?}");
    }
    for path in ["/config/offsets", "/config/offsets/1"] {
        let error = json_stderr(&reading(&["read", "--raw", "-", path]))["error"].clone();
        assert_eq!(error["code"], "document_non_finite_number");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("`/config/offsets/1`"), "{message}");
    }
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_multiple_documents_diagnostic_identifies_the_second_document() {
    let output = run_with_stdin(
        &["get", "-", "--input-format", "yaml"],
        b"a: 1\n---\nb: 2\n",
    );
    let error = json_stderr(&output)["error"].clone();
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("multiple documents") && message.contains("line 2"),
        "{message}"
    );
}

#[test]
fn json_removal_and_append_keep_local_spacing() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(
        &dir,
        "spacing.json",
        "{\"z\": 0, \"a\": [1, 2, 3], \"items\":[{\"id\":\"a\"}]}\n",
    );
    for args in [
        vec!["unset", &path, "/z"],
        vec!["unset", &path, "/a/1"],
        vec![
            "add",
            &path,
            "/items",
            "--json",
            r#"{"id":"b"}"#,
            "--id-at",
            "/items",
            "--id-field",
            "id",
        ],
    ] {
        let output = run(&args);
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\"a\": [1, 3], \"items\":[{\"id\":\"a\"},{\"id\":\"b\"}]}\n"
    );
}

/// `add` and `unset` reach the list through the same walk `get` uses, so a
/// parent named by its identity is accepted and an ambiguous one is refused.
#[test]
fn keyed_add_and_unset_share_the_read_addressing_of_their_parent() {
    let dir = TempDir::new().unwrap();
    let declared = [
        "--id-at",
        "/a",
        "--id-field",
        "id",
        "--id-at",
        "/a/y/items",
        "--id-field",
        "id",
    ];
    let call = |arguments: &[&str]| {
        let mut arguments = arguments.to_vec();
        arguments.extend(declared);
        run(&arguments)
    };
    let ambiguous = "{\"a\":[{\"id\":\"y\",\"items\":[]},{\"id\":\"y\",\"items\":[]}]}\n";
    let path = write_temp(&dir, "ambiguous.json", ambiguous);
    for arguments in [
        vec!["get", path.as_str(), "/a/y/items"],
        vec![
            "add",
            path.as_str(),
            "/a/y/items",
            "--json",
            r#"{"id":"z"}"#,
        ],
        vec!["unset", path.as_str(), "/a/y/items/z"],
    ] {
        let output = call(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert_eq!(
            error_code(&output),
            "document_ambiguous_match",
            "{arguments:?}"
        );
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), ambiguous);

    let empty = "{\"a\":[{\"id\":\"x\",\"items\":[]},{\"id\":\"y\",\"items\":[]}]}\n";
    let path = write_temp(&dir, "named.json", empty);
    let output = call(&["add", &path, "/a/y/items", "--json", r#"{"id":"z"}"#]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\"a\":[{\"id\":\"x\",\"items\":[]},{\"id\":\"y\",\"items\":[{\"id\":\"z\"}]}]}\n"
    );
    let output = call(&["unset", &path, "/a/y/items/z"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), empty);
}

/// A whole-number float that reads back as the same f64 is not a corrupted
/// write; a decimal the float cannot hold still is, and says what failed.
#[cfg(feature = "toml")]
#[test]
fn toml_large_whole_number_floats_are_written_and_inexact_decimals_refused() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "w.toml", "x = 1\n");
    for (path_in, value) in [
        ("/b", "1e23"),
        ("/c", "1e300"),
        ("/d", "1.7976931348623157e308"),
        ("/e", "{\"x\":1e23}"),
    ] {
        let output = run(&["set", path.as_str(), path_in, "--json", value]);
        assert_eq!(output.status.code(), Some(0), "{path_in}: {output:?}");
    }
    let before = std::fs::read_to_string(&path).unwrap();
    let output = run(&[
        "set",
        path.as_str(),
        "/f",
        "--json",
        "0.10000000000000000001",
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let response = json_stderr(&output);
    assert_eq!(response["error"]["code"], "document_write_would_corrupt");
    let message = response["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("did not read back as the requested document")
            && !message.contains("parser rejects"),
        "{message}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

/// A refused YAML edit says why. Merge keys are named only when one is the
/// reason; a tagged set that cannot take the edit is not blamed on them.
#[cfg(feature = "yaml")]
#[test]
fn yaml_refusal_names_its_real_reason() {
    let dir = TempDir::new().unwrap();
    let contents = "a: !!set {x, y}\n";
    let path = write_temp(&dir, "refused.yaml", contents);
    let output = run(&["set", path.as_str(), "/a/z", "x"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let response = json_stderr(&output);
    assert_eq!(response["error"]["code"], "document_unsupported_operation");
    let message = response["error"]["message"].as_str().unwrap();
    assert!(message.contains("requested value"), "{message}");
    assert!(!message.contains("merge"), "{message}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
}

#[test]
fn validate_checks_a_local_schema_and_enforces_the_input_limit() {
    let directory = TempDir::new().unwrap();
    let schema = write_temp(
        &directory,
        "sample.schema.json",
        r#"{"$id":"sample.schema.json","type":"object","required":["name"],"properties":{"name":{"type":"string"}}}"#,
    );
    let good = run_with_stdin(
        &["validate", "-", "--schema", &schema],
        br#"{"name":"sample"}"#,
    );
    assert!(good.status.success(), "{good:?}");
    let invalid = run_with_stdin(
        &["validate", "-", "--schema", &schema],
        br#"{"name":["secret canary"]}"#,
    );
    let finding = &json_stderr(&invalid)["error"]["violations"][0];
    assert_eq!(finding["pointer"], "/name");
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains("secret canary"));
    let too_large = run_with_stdin(
        &[
            "validate",
            "-",
            "--schema",
            &schema,
            "--max-input-bytes",
            "4",
        ],
        br#"{"name":"sample"}"#,
    );
    assert_eq!(too_large.status.code(), Some(1));
}

#[test]
fn type_reports_json_shapes_without_disclosing_values() {
    for (source, expected) in [
        (b"{}".as_slice(), "object"),
        (b"[]", "array"),
        (b"\"secret\"", "string"),
        (b"1.25", "number"),
        (b"true", "boolean"),
        (b"null", "null"),
    ] {
        let output = run_with_stdin(&["type", "--raw", "-"], source);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, expected.as_bytes());
    }
    let output = run_with_stdin(
        &["type", "--raw", "-", "/nested"],
        br#"{"nested":[],"password_secret":"hidden"}"#,
    );
    assert!(output.status.success());
    assert_eq!(output.stdout, b"array");
    let missing = run_with_stdin(&["type", "--raw", "-", "/absent"], b"{}");
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert_eq!(error_code(&missing), "document_path_not_found");
}

#[cfg(unix)]
#[test]
fn object_combines_stdin_and_inherited_descriptor() {
    let output = Command::new("bash")
        .args([
            "-c",
            r#"exec "$1" object --raw --field base --json-file - --field record --json-fd 3 <<<'true' 3<<<'{"a":1}'"#,
            "test",
            env!("CARGO_BIN_EXE_afdata"),
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        json_stdout(&output),
        serde_json::json!({"base": true, "record": {"a": 1}})
    );
}

/// Everything argv can judge is judged before a source is read: the missing
/// file would be a different error.
#[test]
fn constructors_validate_before_reading() {
    for args in [
        &[
            "array",
            "--raw",
            "--json-file",
            "/nonexistent/a",
            "--json",
            "{",
        ][..],
        &[
            "object",
            "--raw",
            "--field",
            "a",
            "--json-file",
            "/nonexistent/a",
            "--field",
            "b",
            "--json",
            "{",
        ],
        &[
            "object",
            "--raw",
            "--field",
            "a",
            "--json-file",
            "/nonexistent/a",
            "--field",
            "a",
            "x",
        ],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(error_code(&output), "cli_invalid_argument_value");
    }
}

/// `--max-input-bytes` moves the budget in both directions, and the
/// too-large error names it as the way out. One small document under a cap
/// a few bytes either side of its size checks every command that reads a
/// document FILE, so a command that forgets to pass the flag through fails here.
#[test]
fn max_input_bytes_sets_the_document_read_budget() {
    let dir = TempDir::new().unwrap();
    let config_path = write_temp(
        &dir,
        "budget.json",
        r#"{"plain_value":1,"items":[{"id":"existing"}],"drop":true}"#,
    );
    let commands: Vec<Vec<&str>> = vec![
        vec!["lint", config_path.as_str()],
        vec!["get", config_path.as_str()],
        vec!["read", "--raw", config_path.as_str()],
        vec![
            "read",
            "--raw",
            "--to",
            "text",
            config_path.as_str(),
            "/plain_value",
        ],
        vec![
            "query",
            "--raw",
            config_path.as_str(),
            "--within",
            "/items",
            "--select",
            "/id",
        ],
        vec!["type", "--raw", config_path.as_str()],
        vec!["count", "--raw", config_path.as_str()],
        vec!["paths", "--raw", "--to", "lines", config_path.as_str()],
        vec!["keys", "--raw", "--to", "lines", config_path.as_str()],
        vec!["set", config_path.as_str(), "/plain_value", "--json", "2"],
        vec!["add", config_path.as_str(), "/items", "new"],
        vec!["unset", config_path.as_str(), "/drop"],
    ];
    for arguments in &commands {
        let command = arguments[0];
        let original = std::fs::read(&config_path).unwrap();
        // Edits grow and shrink the file, so each command gets a budget cut
        // to the size it is about to read.
        let size = original.len() as u64;
        let short = (size - 1).to_string();
        let exact = size.to_string();
        let mut too_small = arguments.clone();
        too_small.extend(["--max-input-bytes", short.as_str()]);
        let output = run(&too_small);
        assert_eq!(output.status.code(), Some(1), "{command}: {output:?}");
        let response = json_stderr(&output);
        assert_eq!(
            response["error"]["code"], "input_too_large",
            "{command}: {response}"
        );
        assert!(
            response["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("--max-input-bytes"),
            "{command}: {response}"
        );
        assert_eq!(
            std::fs::read(&config_path).unwrap(),
            original,
            "{command} wrote over budget"
        );

        let mut enough = arguments.clone();
        enough.extend(["--max-input-bytes", exact.as_str()]);
        let output = run(&enough);
        assert_eq!(output.status.code(), Some(0), "{command}: {output:?}");
    }
}

/// The budget is one total for the call: the document and every value source
/// draw on it together.
#[test]
fn max_input_bytes_is_cumulative_across_the_document_and_its_sources() {
    let dir = TempDir::new().unwrap();
    let document = "{\"a\":0}\n";
    let target = write_temp(&dir, "doc.json", document);
    let source = write_temp(&dir, "value.txt", "12345");
    let exact = (document.len() + 5).to_string();
    let short = (document.len() + 4).to_string();
    let refused = run(&[
        "set",
        &target,
        "/b",
        "--text-file",
        &source,
        "--max-input-bytes",
        &short,
    ]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(refused.stdout.is_empty());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), document);
    let accepted = run(&[
        "set",
        &target,
        "/b",
        "--text-file",
        &source,
        "--max-input-bytes",
        &exact,
    ]);
    assert_eq!(accepted.status.code(), Some(0), "{accepted:?}");

    // Two small sources that together pass the limit.
    let over = run(&[
        "array",
        "--raw",
        "--text-file",
        &source,
        "--text-file",
        &source,
        "--max-input-bytes",
        "9",
    ]);
    assert_eq!(over.status.code(), Some(1), "{over:?}");
    assert!(over.stdout.is_empty());
    let fits = run(&[
        "array",
        "--raw",
        "--text-file",
        &source,
        "--text-file",
        &source,
        "--max-input-bytes",
        "10",
    ]);
    assert_eq!(fits.stdout, b"[\"12345\",\"12345\"]\n", "{fits:?}");
}

/// `-` is not an append position: it cannot address an array, is an ordinary
/// key in an object, and `add` is how an array grows.
#[test]
fn dash_is_not_an_append_position() {
    let dir = TempDir::new().unwrap();
    let cases = [
        ("list.json", "{\"a\":[1,2]}\n"),
        #[cfg(feature = "toml")]
        ("list.toml", "a = [1, 2]\n"),
    ];
    for (name, contents) in cases {
        let path = write_temp(&dir, name, contents);
        for arguments in [
            vec!["unset", path.as_str(), "/a/-"],
            vec!["get", path.as_str(), "/a/-"],
            vec!["set", path.as_str(), "/a/-", "3"],
        ] {
            let output = run(&arguments);
            assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
            assert_eq!(
                error_code(&output),
                "document_invalid_path",
                "{arguments:?}"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
    }
    let path = write_temp(&dir, "object.json", "{\"o\":{}}\n");
    assert!(run(&["set", &path, "/o/-", "v"]).status.success());
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &path, "/o/-"]).stdout,
        b"v"
    );
}

/// An identity that is literally `-` is selected like any other once the array
/// declares it.
#[test]
fn an_identity_spelled_like_an_index_or_dash_is_exact() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(
        &dir,
        "list.json",
        r#"{"a":[{"id":"z","v":1},{"id":"-","v":2},{"id":"0","v":3},{"id":"01","v":4}]}"#,
    );
    for (key, expected) in [("-", "2"), ("0", "3"), ("01", "4")] {
        let address = format!("/a/{key}/v");
        let output = run(&[
            "read",
            "--raw",
            "--to",
            "text",
            &path,
            &address,
            "--id-at",
            "/a",
            "--id-field",
            "id",
        ]);
        assert_eq!(output.stdout, expected.as_bytes(), "{key}: {output:?}");
    }
    // Undeclared, the same segment is an index.
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &path, "/a/0/v"]).stdout,
        b"1"
    );
}

/// `-` in `--id-at` declares the array under every element at once, for reads,
/// names and writes alike.
#[test]
fn one_declaration_identifies_the_arrays_under_every_element() {
    let dir = TempDir::new().unwrap();
    let source = r#"{"g":[{"id":"a","m":[{"n":"x","v":1}]},{"id":"b","m":[{"n":"y","v":2}]}]}"#;
    let path = write_temp(&dir, "nested.json", source);
    let every = ["--id-at", "/g/-/m", "--id-field", "n"];
    let outer = ["--id-at", "/g", "--id-field", "id"];
    let call = |command: &str, rest: &[&str]| {
        let prefix = match command {
            "value" => vec!["read", "--raw", "--to", "text"],
            "keys" => vec!["keys", "--raw", "--to", "lines"],
            _ => vec![command],
        };
        run(&[prefix.as_slice(), &[path.as_str()], rest].concat())
    };

    assert_eq!(
        call("value", &[&["/g/1/m/y/v"][..], &every].concat()).stdout,
        b"2"
    );
    assert_eq!(
        call("value", &[&["/g/b/m/y/v"][..], &every, &outer].concat()).stdout,
        b"2"
    );
    assert_eq!(
        call("keys", &[&["/g/0/m"][..], &every].concat()).stdout,
        b"x\n"
    );
    // The new member is held to the identity of the array it joins.
    let taken = call(
        "add",
        &[&["/g/0/m", "--json", r#"{"n":"x"}"#][..], &every].concat(),
    );
    assert_eq!(error_code(&taken), "document_identity_exists");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    let set = call(
        "set",
        &[&["/g/b/m/y/v", "--json", "3"][..], &every, &outer].concat(),
    );
    assert!(set.status.success(), "{set:?}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        source.replace(r#""v":2"#, r#""v":3"#)
    );
    // Which of two declarations holds for /g/0/m would depend on their order.
    let one = ["--id-at", "/g/0/m", "--id-field", "v"];
    let both = call("get", &[&["/g"][..], &every, &one].concat());
    assert_eq!(both.status.code(), Some(1), "{both:?}");
    // In PATH itself `-` still addresses nothing.
    assert!(!call("value", &["/g/-/id"]).status.success());
}

#[test]
fn identity_declarations_come_in_unambiguous_pairs() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "list.json", r#"{"a":[],"b":[]}"#);
    for extra in [
        &["--id-at", "/a"][..],
        &["--id-field", "id"][..],
        &["--id-field", "id", "--id-at", "/a"][..],
        &["--id-at", "/a", "--id-at", "/b", "--id-field", "id"][..],
        &[
            "--id-at",
            "/a",
            "--id-field",
            "id",
            "--id-at",
            "/a",
            "--id-field",
            "n",
        ][..],
    ] {
        let mut arguments = vec!["get", path.as_str()];
        arguments.extend(extra);
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty());
    }
    let both = run(&[
        "get",
        &path,
        "--id-at",
        "/a",
        "--id-field",
        "id",
        "--id-at",
        "/b",
        "--id-field",
        "n",
    ]);
    assert!(both.status.success(), "{both:?}");
    // An empty declared array keeps its declaration: a miss, never an index.
    let miss = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &path,
        "/a/0",
        "--id-at",
        "/a",
        "--id-field",
        "id",
    ]);
    assert_eq!(miss.status.code(), Some(1), "{miss:?}");
    assert_eq!(error_code(&miss), "document_identity_not_found");
}

/// Removed spellings are refused while parsing argv, leaving the file alone.
#[test]
fn removed_spellings_are_refused() {
    let dir = TempDir::new().unwrap();
    let source = "{\"items\":[]}\n";
    let path = write_temp(&dir, "doc.json", source);
    for arguments in [
        vec!["json", path.as_str()],
        vec!["remove", path.as_str(), "/items", "a"],
        vec!["set", path.as_str(), "/a", "1", "--value-type", "number"],
        vec!["set", path.as_str(), "/a", "--secret-from", "stdin"],
        vec!["add", path.as_str(), "/items", "a", "--slug-field", "id"],
        vec![
            "keys",
            "--raw",
            "--to",
            "lines",
            path.as_str(),
            "/items",
            "--slugs",
        ],
        vec!["get", path.as_str(), "--max-file-bytes", "9"],
        vec![
            "read",
            "--raw",
            "--to",
            "text",
            path.as_str(),
            "/a",
            "--default=x",
        ],
        vec!["read", "--raw", path.as_str(), "/a", "--default=1"],
        vec![
            "keys",
            "--raw",
            "--to",
            "lines",
            path.as_str(),
            "/items",
            "--null",
        ],
        vec!["object", "--raw", "--json-from", "a=stdin"],
        vec!["object", "--raw", "--merge-from", "file"],
        vec!["object", "--raw", "a=b"],
        vec!["array", "--raw", "--json-from", "stdin"],
        vec!["lint", path.as_str(), "--schema"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

/// The value is the result itself, whatever its JSON type, and redaction
/// follows its own field names.
#[test]
fn emit_result_carries_the_value_itself() {
    for (json, expected) in [
        ("null", serde_json::Value::Null),
        ("false", serde_json::json!(false)),
        ("-3", serde_json::json!(-3)),
        ("[1,\"a\"]", serde_json::json!([1, "a"])),
        (
            r#"{"message":"m","a_secret":"x"}"#,
            serde_json::json!({"message":"m","a_secret":"***"}),
        ),
    ] {
        let output = run(&["emit", "result", "--json", json]);
        assert!(output.status.success(), "{json}: {output:?}");
        let response = json_stdout(&output);
        assert_eq!(response["result"], expected, "{json}");
        assert!(response.as_object().unwrap().contains_key("result"));
    }
    let piped = run_with_stdin(&["emit", "result", "--json-file", "-"], b"[2]");
    assert_eq!(json_stdout(&piped)["result"], serde_json::json!([2]));
    for arguments in [
        vec!["emit", "result"],
        vec!["emit", "result", "a", "--json", "1"],
        vec!["emit", "result", "--text", "a", "--text", "b"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty());
    }
}

/// A path is empty or starts with `/`; a dotted spelling is not a path.
#[test]
fn a_path_that_is_not_a_json_pointer_is_a_usage_error() {
    for path in ["a", "a.b", "/a~2", "/a~"] {
        let output = run_with_stdin(
            &["read", "--raw", "--to", "text", "-", path],
            br#"{"a":{"b":1}}"#,
        );
        assert_eq!(output.status.code(), Some(1), "{path}: {output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(error_code(&output), "cli_invalid_argument_value", "{path}");
    }
}

/// `--each` takes the children of one container in order and writes every PATH
/// under each, so one child's values are adjacent.
#[test]
fn values_jsonl_preserves_scalar_types_and_escapes_each_record_on_one_line() {
    let o = run_with_stdin(
        &["query", "--raw", "-", "--to", "jsonl", "--select", "/v"],
        br#"[{"v":"a\nb"},{"v":3},{"v":true},{"v":null}]"#,
    );
    assert_eq!(o.stdout, b"\"a\\nb\"\n3\ntrue\nnull\n", "{o:?}");
}

#[test]
fn all_row_formats_reject_bad_late_fields_before_output() {
    for fmt in ["csv", "tsv", "jsonl", "lines", "nul"] {
        for (data, code) in [
            (br#"[{"v":"a"},{}]"#.as_slice(), "document_path_not_found"),
            (
                br#"[{"v":"a"},{"v":{"key_secret":"canary"}}]"#.as_slice(),
                "document_secret_redacted",
            ),
        ] {
            let o = run_with_stdin(
                &["query", "--raw", "-", "--select", "/v", "--to", fmt],
                data,
            );
            assert_eq!(error_code(&o), code, "{o:?}");
            assert!(o.stdout.is_empty());
        }
    }
}

#[test]
fn test_query_expands_each_child_of_a_collection() {
    let data = br#"{"groups":[{"items":[{"id":"b"},{"id":"a"}]},{"items":[{"id":"c"}]}]}"#;
    let out = run_with_stdin(
        &[
            "query", "--raw", "-", "--within", "/groups", "--items", "/items", "--select", "/id",
            "--to", "lines",
        ],
        data,
    );
    assert_eq!(out.stdout, b"b\na\nc\n", "{out:?}");
}

#[test]
fn a_star_is_an_ordinary_key() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(
        &temp_dir,
        "config.json",
        "{\"a\":{\"*\":1},\"b\":{\"*\":2}}\n",
    );
    let output = run_with_stdin(
        &["query", "--raw", "--to", "lines", "-", "--select", "/*"],
        br#"[{"*":1},{"*":2}]"#,
    );

    assert_eq!(output.stdout, b"1\n2\n", "{output:?}");
    assert_eq!(
        run(&["paths", "--raw", "--to", "lines", &config_path, "/a"]).stdout,
        b"/a/*\n"
    );
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &config_path, "/a/*"]).stdout,
        b"1"
    );
    let output = run(&["read", "--raw", &config_path, "/*/*"]);
    assert_eq!(error_code(&output), "document_path_not_found");
}

#[test]
fn test_typed_values_set_their_own_type() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{}\n");

    let null = run(&["set", &config_path, "/a", "--json", "null"]);
    assert!(null.status.success(), "{null:?}");
    let value = run(&["read", "--raw", "--to", "text", &config_path, "/a"]);
    assert_eq!(value.status.code(), Some(1));
    assert!(value.stdout.is_empty());
    assert_eq!(json_stderr(&value)["error"]["code"], "document_null_value");
    let defaulted = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &config_path,
        "/a",
        "--default-text",
        "fallback",
    ]);
    assert!(defaulted.status.success(), "{defaulted:?}");
    assert_eq!(defaulted.stdout, b"fallback");

    // Bare TEXT does not overwrite null.
    let guarded = run(&["set", &config_path, "/a", "replacement"]);
    assert_eq!(guarded.status.code(), Some(1), "{guarded:?}");

    for (path, json, kind) in [
        ("/b", "true", "boolean"),
        ("/c", "[1,2,3]", "array"),
        ("/d", "\"8080\"", "string"),
        ("/e", "-5", "number"),
    ] {
        let output = run(&["set", &config_path, path, "--json", json]);
        assert!(output.status.success(), "{path}: {output:?}");
        assert_eq!(
            run(&["type", "--raw", &config_path, path]).stdout,
            kind.as_bytes(),
            "{path}"
        );
    }
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &config_path, "/d"]).stdout,
        b"8080"
    );
}

/// A container keeps its kind unless `--replace` says otherwise.
#[test]
fn test_overwriting_a_container_needs_replace() {
    let temp_dir = TempDir::new().unwrap();
    let source = r#"{"deps":["a","b","c"],"cfg":{"x":1}}"#;
    let config_path = write_temp(&temp_dir, "config.json", source);

    for (key, kind) in [("/deps", "array"), ("/cfg", "object")] {
        for value in [
            &["hello"][..],
            &["--text", "hello"][..],
            &["--json", "1"][..],
            &["--json", "null"][..],
        ] {
            let mut arguments = vec!["set", config_path.as_str(), key];
            arguments.extend(value);
            let guarded = run(&arguments);
            assert_eq!(guarded.status.code(), Some(1), "{arguments:?}: {guarded:?}");
            assert!(guarded.stdout.is_empty());
            let response = json_stderr(&guarded);
            assert_eq!(response["error"]["code"], "document_kind_change");
            assert_eq!(response["error"]["actual_kind"], kind);
            let hint = response["error"]["hint"].as_str().expect("hint");
            assert!(hint.contains("Inspect"), "{hint}");
        }
    }
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), source);

    // The same kind needs no flag; another kind takes it.
    let same = run(&["set", &config_path, "/deps", "--json", r#"["x"]"#]);
    assert!(same.status.success(), "{same:?}");
    let replaced = run(&["set", &config_path, "/cfg", "--text", "off", "--replace"]);
    assert!(replaced.status.success(), "{replaced:?}");
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &config_path, "/cfg"]).stdout,
        b"off"
    );
}

/// Writing the value a path already holds changes nothing, and so does
/// removing what is not there.
#[test]
fn unchanged_edits_report_changed_false_and_leave_the_bytes() {
    let dir = TempDir::new().unwrap();
    let source = "{ \"a\" : 1.50 , \"s\":\"x\", \"l\":[] }\n";
    let path = write_temp(&dir, "doc.json", source);
    for (arguments, code) in [
        (
            vec!["set", path.as_str(), "/a", "--json", "1.50"],
            "document_set",
        ),
        (vec!["set", path.as_str(), "/s", "x"], "document_set"),
        (vec!["unset", path.as_str(), "/nope"], "document_unset"),
        (
            vec!["unset", path.as_str(), "/nope/deeper"],
            "document_unset",
        ),
        (vec!["unset", path.as_str(), "/l/3"], "document_unset"),
    ] {
        let output = run(&arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        let result = json_stdout(&output)["result"].clone();
        assert_eq!(result["code"], code, "{arguments:?}");
        assert_eq!(result["changed"], false, "{arguments:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }
}

#[test]
fn add_appends_one_value_to_an_existing_array_only() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\"items\":[],\"s\":1,\"o\":{}}\n";
    let config_path = write_temp(&temp_dir, "config.json", source);
    for (path, code) in [
        ("/nope", "document_path_not_found"),
        ("/s", "document_type_mismatch"),
        ("/o", "document_type_mismatch"),
        ("", "document_type_mismatch"),
    ] {
        let output = run(&["add", &config_path, path, "x"]);
        assert_eq!(output.status.code(), Some(1), "{path}: {output:?}");
        assert_eq!(error_code(&output), code, "{path}");
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), source);
    }
    // A plain array takes the same value twice.
    for _ in 0..2 {
        assert!(run(&["add", &config_path, "/items", "x"]).status.success());
    }
    assert_eq!(
        run(&["count", "--raw", &config_path, "/items"]).stdout,
        b"2"
    );
}

/// An identity is opaque: nothing about its spelling is judged, only that a
/// path can spell it and that no other element has the same spelling.
#[test]
fn add_takes_any_string_identity_and_refuses_a_broken_one() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "config.json", "{\"items\":[]}\n");
    let add = |json: &str| {
        run(&[
            "add",
            &config_path,
            "/items",
            "--json",
            json,
            "--id-at",
            "/items",
            "--id-field",
            "id",
        ])
    };
    for identifier in ["", "7", "-", "01", "a.b", "a/b", "é 日"] {
        let output = add(&serde_json::json!({"id": identifier}).to_string());
        assert!(output.status.success(), "{identifier:?}: {output:?}");
    }
    for json in [r#"{"id":8}"#, r#"{"id":-9007199254740991}"#] {
        let output = add(json);
        assert!(output.status.success(), "{json}: {output:?}");
    }
    let accepted = std::fs::read_to_string(&config_path).unwrap();
    for (json, code) in [
        (r#"{"id":"7"}"#, "document_identity_exists"),
        // A path spells 7 and "7" alike.
        (r#"{"id":7}"#, "document_identity_exists"),
        (r#"{"id":"8"}"#, "document_identity_exists"),
        (r#"{"id":9.5}"#, "document_identity_invalid"),
        (r#"{"id":9007199254740992}"#, "document_identity_invalid"),
        (r#"{"id":true}"#, "document_identity_invalid"),
        (r#"{"id":null}"#, "document_identity_invalid"),
        (r#"{"other":"x"}"#, "document_identity_invalid"),
        (r#""bare""#, "document_identity_invalid"),
    ] {
        let output = add(json);
        assert_eq!(output.status.code(), Some(1), "{json}: {output:?}");
        assert_eq!(error_code(&output), code, "{json}");
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), accepted);
    }
}

#[test]
fn numeric_identities_are_exact_where_declared_and_indices_elsewhere() {
    let dir = TempDir::new().unwrap();
    let source = r#"{"srv":[{"id":"1","v":"first"},{"id":"0","v":"second"}]}"#;
    let file = write_temp(&dir, "config.json", source);
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/srv/1/v"]).stdout,
        b"second"
    );
    let declared = ["--id-at", "/srv", "--id-field", "id"];
    let mut args = vec!["read", "--raw", "--to", "text", file.as_str(), "/srv/1/v"];
    args.extend(declared);
    assert_eq!(run(&args).stdout, b"first");
    let mut args = vec!["unset", file.as_str(), "/srv/1"];
    args.extend(declared);
    let output = run(&args);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        run(&["read", "--raw", "--to", "text", &file, "/srv/0/v"]).stdout,
        b"second"
    );
}

#[test]
fn an_integer_identity_is_spelled_as_its_decimal_text() {
    let declared = ["--id-at", "/srv", "--id-field", "id"];
    let read = |command: &[&str], source: &str| {
        run_with_stdin(&[command, &declared[..]].concat(), source.as_bytes())
    };
    let source = r#"{"srv":[{"id":10,"v":"ten"},{"id":-2,"v":"minus"},{"id":"a","v":"text"}]}"#;
    assert_eq!(
        read(&["read", "--raw", "--to", "text", "-", "/srv/10/v"], source).stdout,
        b"ten"
    );
    assert_eq!(
        read(&["read", "--raw", "--to", "text", "-", "/srv/-2/v"], source).stdout,
        b"minus"
    );
    assert_eq!(
        read(&["keys", "--raw", "--to", "lines", "-", "/srv"], source).stdout,
        b"10\n-2\na\n"
    );
    assert_eq!(
        error_code(&read(
            &["read", "--raw", "--to", "text", "-", "/srv/010/v"],
            source
        )),
        "document_identity_not_found"
    );
    // One path would name both elements.
    let both = r#"{"srv":[{"id":7,"v":"number"},{"id":"7","v":"text"}]}"#;
    assert_eq!(
        error_code(&read(
            &["read", "--raw", "--to", "text", "-", "/srv/7/v"],
            both
        )),
        "document_ambiguous_match"
    );
}

/// Adding an identity twice is an error; removing what is absent is not.
#[test]
fn test_idempotency_add_existing_is_an_error_and_absent_unset_is_unchanged() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\"items\":[{\"id\":\"a\"}]}\n";
    let config_path = write_temp(&temp_dir, "config.json", source);

    let duplicate = run(&[
        "add",
        &config_path,
        "/items",
        "--json",
        r#"{"id":"a"}"#,
        "--id-at",
        "/items",
        "--id-field",
        "id",
    ]);
    assert_eq!(duplicate.status.code(), Some(1));
    assert!(duplicate.stdout.is_empty());
    assert_eq!(error_code(&duplicate), "document_identity_exists");

    for arguments in [
        vec![
            "unset",
            &config_path,
            "/items/nope",
            "--id-at",
            "/items",
            "--id-field",
            "id",
        ],
        vec!["unset", &config_path, "/nope"],
    ] {
        let output = run(&arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        assert_eq!(json_stdout(&output)["result"]["changed"], false);
    }
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), source);
}

#[test]
fn test_identity_with_a_dot_or_slash_uses_the_normal_path_escape() {
    let temp_dir = TempDir::new().unwrap();
    let config_path = write_temp(&temp_dir, "dotted.json", "{\"items\":[]}\n");
    let declared = ["--id-at", "/items", "--id-field", "id"];
    for (identifier, address) in [("case.add", "/items/case.add"), ("a/b~c", "/items/a~1b~0c")] {
        let item = serde_json::json!({"id": identifier, "name": "value"}).to_string();
        let mut args = vec!["add", config_path.as_str(), "/items", "--json", &item];
        args.extend(declared);
        assert!(run(&args).status.success(), "{identifier}");

        let name = format!("{address}/name");
        let mut args = vec![
            "read",
            "--raw",
            "--to",
            "text",
            config_path.as_str(),
            name.as_str(),
        ];
        args.extend(declared);
        assert_eq!(run(&args).stdout, b"value", "{identifier}");

        let mut args = vec![
            "paths",
            "--raw",
            "--to",
            "lines",
            config_path.as_str(),
            "/items",
        ];
        args.extend(declared);
        assert_eq!(run(&args).stdout, format!("{address}\n").as_bytes());

        let mut args = vec!["unset", config_path.as_str(), address];
        args.extend(declared);
        assert!(run(&args).status.success(), "{identifier}");
    }
    assert_eq!(
        std::fs::read_to_string(config_path).unwrap(),
        "{\"items\":[]}\n"
    );
}

#[test]
fn test_unset_refuses_a_duplicate_identity_without_changing_source() {
    let temp_dir = TempDir::new().unwrap();
    let cases = [
        (
            "duplicates.json",
            "{\n  \"items\": [\n    {\"id\": \"same\", \"secret\": \"first\"},\n    {\"id\": \"same\", \"secret\": \"second\"}\n  ]\n}\n",
        ),
        #[cfg(feature = "yaml")]
        (
            "duplicates.yaml",
            "items:\n  - id: same\n    secret: first\n  - id: same\n    secret: second\n",
        ),
    ];

    for (name, source) in cases {
        let config_path = write_temp(&temp_dir, name, source);
        let removed = run(&[
            "unset",
            &config_path,
            "/items/same",
            "--id-at",
            "/items",
            "--id-field",
            "id",
        ]);

        assert_eq!(removed.status.code(), Some(1), "{name}: {removed:?}");
        assert_eq!(error_code(&removed), "document_ambiguous_match");
        assert!(!String::from_utf8_lossy(&removed.stderr).contains("first"));
        assert!(!String::from_utf8_lossy(&removed.stderr).contains("second"));
        assert_eq!(std::fs::read_to_string(config_path).unwrap(), source);
    }
}

/// A declaration over something that is not an array is a structural fault.
#[test]
fn test_identity_declared_on_a_non_array_is_a_structural_error() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\"items\":\"not an array\"}\n";
    let config_path = write_temp(&temp_dir, "scalar-items.json", source);

    let removed = run(&[
        "unset",
        &config_path,
        "/items/same",
        "--id-at",
        "/items",
        "--id-field",
        "id",
    ]);

    assert_eq!(removed.status.code(), Some(1), "{removed:?}");
    assert_eq!(error_code(&removed), "document_type_mismatch");
    assert_eq!(std::fs::read_to_string(config_path).unwrap(), source);
}

#[test]
fn test_keyed_edits_on_a_nested_path() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\n  \"cfg\": {\n    \"users\": [\n      {\"uid\": \"a\", \"role\": \"admin\"}\n    ]\n  }\n}\n";
    let config_path = write_temp(&temp_dir, "config.json", source);

    let added = run(&[
        "add",
        &config_path,
        "/cfg/users",
        "--json",
        r#"{"uid":"bob","role":"dev"}"#,
        "--id-at",
        "/cfg/users",
        "--id-field",
        "uid",
    ]);
    assert!(added.status.success(), "{added:?}");
    let removed = run(&[
        "unset",
        &config_path,
        "/cfg/users/a",
        "--id-at",
        "/cfg/users",
        "--id-field",
        "uid",
    ]);
    assert!(removed.status.success(), "{removed:?}");
    let parsed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(
        parsed["cfg"]["users"],
        serde_json::json!([{"uid":"bob","role":"dev"}])
    );
}

/// A secret never sits on argv: every literal spelling is refused at a
/// protected destination, and the error never suggests one or repeats it.
#[test]
fn a_secret_cannot_be_written_from_argv() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\"list_secret\":[],\"db\":{},\"PASSWORD\":\"\"}\n";
    let config_path = write_temp(&temp_dir, "secrets.json", source);
    let canary = "argv_canary";
    let object = r#"{"inner_secret":"argv_canary"}"#;
    let url = "https://u:argv_canary@h/";
    for arguments in [
        vec!["set", &config_path, "/password_secret", canary],
        vec!["set", &config_path, "/password_secret", "--text", canary],
        vec![
            "set",
            &config_path,
            "/password_secret",
            "--json",
            "\"argv_canary\"",
        ],
        vec![
            "set",
            &config_path,
            "/PASSWORD",
            canary,
            "--secret-name",
            "PASSWORD",
        ],
        vec!["set", &config_path, "/db", "--json", object],
        vec!["set", &config_path, "/home_url", url],
        vec!["add", &config_path, "/list_secret", canary],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(error_code(&output), "document_secret_argv", "{arguments:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains(canary), "{stderr}");
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), source);
    }
    // Nothing secret is on argv for a blank.
    for value in [&["--text", ""][..], &["--json", "null"][..]] {
        let mut arguments = vec!["set", config_path.as_str(), "/password_secret"];
        arguments.extend(value);
        let output = run(&arguments);
        assert!(output.status.success(), "{arguments:?}: {output:?}");
    }
}

/// `--text-prompt` only feeds secret destinations.
#[test]
fn a_prompt_is_refused_at_an_open_destination() {
    let temp_dir = TempDir::new().unwrap();
    let source = "{\"name\":\"demo\"}\n";
    let config_path = write_temp(&temp_dir, "config.json", source);
    let output = run(&["set", config_path.as_str(), "/name", "--text-prompt"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "cli_invalid_argument_value");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), source);
    // A command whose value gets no name does not take it at all.
    for arguments in [
        vec!["array", "--raw", "--text-prompt"],
        vec!["emit", "result", "--text-prompt"],
    ] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
    }
}

#[test]
fn a_secret_never_replaces_a_collection_without_replace() {
    let dir = TempDir::new().unwrap();
    let original = "{\"db\":{\"host\":\"h\"}}\n";
    let path = write_temp(&dir, "s.json", original);
    let output = afdata()
        .args([
            "set",
            path.as_str(),
            "/db",
            "--text-env",
            "AFDATA_TEST_SECRET",
            "--secret-name",
            "db",
        ])
        .env("AFDATA_TEST_SECRET", "x")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "document_kind_change");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn test_read_commands_can_address_a_keyed_list_by_identity() {
    let document =
        br#"{"identities":[{"identity":"me","email":"a@x"},{"identity":"you","email":"b@x"}]}"#;
    let declared = ["--id-at", "/identities", "--id-field", "identity"];
    let read = |arguments: &[&str], document: &[u8]| {
        let mut arguments = arguments.to_vec();
        arguments.extend(declared);
        run_with_stdin(&arguments, document)
    };

    // Undeclared, an array takes indices only.
    let refused = run_with_stdin(
        &["read", "--raw", "--to", "text", "-", "/identities/me/email"],
        document,
    );
    assert_eq!(error_code(&refused), "document_invalid_path");

    let resolved = read(
        &["read", "--raw", "--to", "text", "-", "/identities/me/email"],
        document,
    );
    assert!(resolved.status.success(), "{resolved:?}");
    assert_eq!(resolved.stdout, b"a@x");
    let keys = read(
        &["keys", "--raw", "--to", "lines", "-", "/identities/you"],
        document,
    );
    assert_eq!(keys.stdout, b"email\nidentity\n", "{keys:?}");
    let names = read(
        &["keys", "--raw", "--to", "lines", "-", "/identities"],
        document,
    );
    assert_eq!(names.stdout, b"me\nyou\n", "{names:?}");
    let got = read(&["get", "-", "/identities/you/email"], document);
    assert_eq!(json_stdout(&got)["result"]["value"], "b@x");

    let missing = read(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/identities/nobody/email",
        ],
        document,
    );
    assert_eq!(error_code(&missing), "document_identity_not_found");

    let duplicates =
        br#"{"identities":[{"identity":"me","email":"first"},{"identity":"me","email":"second"}]}"#;
    let ambiguous = read(
        &["read", "--raw", "--to", "text", "-", "/identities/me/email"],
        duplicates,
    );
    assert!(!ambiguous.status.success(), "{ambiguous:?}");
    assert_eq!(error_code(&ambiguous), "document_ambiguous_match");
    assert!(!String::from_utf8_lossy(&ambiguous.stderr).contains("first"));
    assert!(!String::from_utf8_lossy(&ambiguous.stderr).contains("second"));

    // An identity that is missing, or that no path spells exactly, is a
    // structural fault, not a miss.
    for broken in [
        &br#"{"identities":[{"other":1}]}"#[..],
        br#"{"identities":[{"identity":3.5}]}"#,
    ] {
        let output = read(&["assert", "has", "-", "/identities/me"], broken);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(error_code(&output), "document_identity_invalid");
    }
}

/// Every address `paths` emits under a declared identity reads and writes
/// back under the same declaration.
#[test]
fn test_identified_paths_round_trip_through_the_write_verbs() {
    let temp_dir = TempDir::new().unwrap();
    let file = write_temp(
        &temp_dir,
        "identities.json",
        r#"{"identities":[{"identity":"me","email":"a@b.c"},{"identity":"you","email":"d@e.f"}]}"#,
    );
    let declared = ["--id-at", "/identities", "--id-field", "identity"];
    let call = |arguments: &[&str]| {
        let mut arguments = arguments.to_vec();
        arguments.extend(declared);
        run(&arguments)
    };

    let listed = call(&["paths", "--raw", "--to", "lines", &file, "/identities/me"]);
    assert!(listed.status.success(), "{listed:?}");
    assert_eq!(
        listed.stdout,
        b"/identities/me/email\n/identities/me/identity\n"
    );

    let written = call(&["set", &file, "/identities/me/email", "z"]);
    assert!(written.status.success(), "{written:?}");
    assert_eq!(
        call(&[
            "read",
            "--raw",
            "--to",
            "text",
            &file,
            "/identities/me/email"
        ])
        .stdout,
        b"z"
    );
    assert_eq!(
        call(&[
            "read",
            "--raw",
            "--to",
            "text",
            &file,
            "/identities/you/email"
        ])
        .stdout,
        b"d@e.f"
    );

    let removed = call(&["unset", &file, "/identities/me/email"]);
    assert!(removed.status.success(), "{removed:?}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        r#"{"identities":[{"identity":"me"},{"identity":"you","email":"d@e.f"}]}"#
    );
}

#[test]
fn test_write_verbs_refuse_ambiguous_and_missing_identities() {
    let temp_dir = TempDir::new().unwrap();
    let file = write_temp(
        &temp_dir,
        "dupes.json",
        r#"{"xs":[{"id":"me","v":1},{"id":"me","v":2}]}"#,
    );
    let before = std::fs::read_to_string(&file).unwrap();

    for verb in [
        vec!["set", &file, "/xs/me/v", "--json", "9"],
        vec!["unset", &file, "/xs/me/v"],
    ] {
        let mut arguments = verb.clone();
        arguments.extend(["--id-at", "/xs", "--id-field", "id"]);
        let refused = run(&arguments);
        assert!(!refused.status.success(), "{verb:?}: {refused:?}");
        assert_eq!(error_code(&refused), "document_ambiguous_match", "{verb:?}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

    let file = write_temp(&temp_dir, "one.json", r#"{"xs":[{"id":"me","v":1}]}"#);
    let missing = run(&[
        "set",
        &file,
        "/xs/nobody/v",
        "x",
        "--id-at",
        "/xs",
        "--id-field",
        "id",
    ]);
    assert_eq!(error_code(&missing), "document_identity_not_found");
}

/// The same edit through a format whose writer preserves source.
#[cfg(feature = "yaml")]
#[test]
fn test_identified_write_preserves_yaml_source() {
    let temp_dir = TempDir::new().unwrap();
    let file = write_temp(
        &temp_dir,
        "hosts.yaml",
        "# fleet\nhosts:\n  - name: alpha   # first\n    port: 1\n  - name: beta\n    port: 2\n",
    );
    let written = run(&[
        "set",
        &file,
        "/hosts/beta/port",
        "--json",
        "9",
        "--id-at",
        "/hosts",
        "--id-field",
        "name",
    ]);
    assert!(written.status.success(), "{written:?}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# fleet\nhosts:\n  - name: alpha   # first\n    port: 1\n  - name: beta\n    port: 9\n"
    );
}

/// Markdown names its blocks and sections by their text; naming a field with
/// `--id-field` is the more specific statement, and it means exact match.
#[cfg(feature = "markdown")]
#[test]
fn test_explicit_identity_overrides_the_format_rule() {
    let temp_dir = TempDir::new().unwrap();
    let readme = write_temp(&temp_dir, "README.md", "# T\n\n## A Quick Look\n\nx.\n");
    let builtin = run(&[
        "read",
        "--raw",
        "--to",
        "text",
        &readme,
        "/h1/0/h2/look/text",
        "--input-format",
        "markdown",
    ]);
    assert_eq!(String::from_utf8_lossy(&builtin.stdout), "A Quick Look");

    let declared = |path: &str| {
        run(&[
            "read",
            "--raw",
            "--to",
            "text",
            &readme,
            path,
            "--input-format",
            "markdown",
            "--id-at",
            "/h1/0/h2",
            "--id-field",
            "text",
        ])
    };
    let exact = declared("/h1/0/h2/look/text");
    assert!(!exact.status.success(), "{exact:?}");
    assert_eq!(error_code(&exact), "document_identity_not_found");
    let full = declared("/h1/0/h2/A Quick Look/text");
    assert_eq!(String::from_utf8_lossy(&full.stdout), "A Quick Look");
}

#[test]
fn test_keys_and_paths_list_declared_identities() {
    let temp_dir = TempDir::new().unwrap();
    let path = write_temp(
        &temp_dir,
        "runtimes.json",
        "{\"runtimes\":[{\"name\":\"alpha 2.0\",\"ok\":true},{\"name\":\"beta\",\"ok\":false}]}\n",
    );
    let declared = ["--id-at", "/runtimes", "--id-field", "name"];
    let call = |arguments: &[&str]| {
        let mut arguments = arguments.to_vec();
        arguments.extend(declared);
        run(&arguments)
    };
    let keys = call(&["keys", "--raw", "--to", "lines", &path, "/runtimes"]);
    assert_eq!(keys.stdout, b"alpha 2.0\nbeta\n", "{keys:?}");
    let paths = call(&["paths", "--raw", "--to", "lines", &path, "/runtimes"]);
    assert_eq!(paths.stdout, b"/runtimes/alpha 2.0\n/runtimes/beta\n");
    let got = call(&[
        "read",
        "--raw",
        "--to",
        "text",
        &path,
        "/runtimes/alpha 2.0/ok",
    ]);
    assert_eq!(got.stdout, b"true", "{got:?}");
    assert_eq!(
        run(&["keys", "--raw", "--to", "lines", &path, "/runtimes"]).stdout,
        b"0\n1\n"
    );
}

/// A declaration reaches one array: nested arrays still take indices.
#[test]
fn test_identity_declaration_does_not_leak_into_nested_arrays() {
    let temp_dir = TempDir::new().unwrap();
    let ports = write_temp(
        &temp_dir,
        "ports.json",
        "{\"servers\":[{\"name\":\"web\",\"ports\":[80,443]},{\"name\":\"db\",\"ports\":[5432]}]}\n",
    );
    let declared = ["--id-at", "/servers", "--id-field", "name"];
    for (command, expected) in [("keys", "0\n1\n"), ("count", "2")] {
        let mut args = vec![command, "--raw", ports.as_str(), "/servers/web/ports"];
        if command == "keys" {
            args.extend(["--to", "lines"]);
        }
        args.extend(declared);
        let output = run(&args);
        assert_eq!(output.stdout, expected.as_bytes(), "{output:?}");
    }
}

#[test]
fn test_identity_listing_errors_leave_stdout_empty() {
    let temp_dir = TempDir::new().unwrap();
    for (name, contents, code) in [
        (
            "missing.json",
            "{\"a\":[{\"name\":\"x\"},{\"other\":1}]}\n",
            "document_identity_invalid",
        ),
        (
            "fraction.json",
            "{\"a\":[{\"name\":3.5}]}\n",
            "document_identity_invalid",
        ),
        (
            "dup.json",
            "{\"a\":[{\"name\":\"x\"},{\"name\":\"y\"},{\"name\":\"x\"}]}\n",
            "document_ambiguous_match",
        ),
    ] {
        let path = write_temp(&temp_dir, name, contents);
        for command in ["keys", "paths"] {
            let out = run(&[
                command,
                "--raw",
                &path,
                "/a",
                "--id-at",
                "/a",
                "--id-field",
                "name",
            ]);
            assert_eq!(out.status.code(), Some(1), "{name}: {out:?}");
            assert!(out.stdout.is_empty());
            assert_eq!(error_code(&out), code, "{name} {command}");
        }
    }
}

#[test]
fn object_rejects_a_repeated_field() {
    let output = run(&[
        "object", "--raw", "--field", "email", "1", "--field", "email", "2",
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(error_code(&output), "cli_invalid_argument_value");
}

#[test]
fn object_takes_any_field_name() {
    for field in ["", "a=b", "a.b", "a#b", "two words", "é", "--key"] {
        let flag = format!("--field={field}");
        let output = run(&["object", "--raw", &flag, "v"]);
        assert!(output.status.success(), "{field:?}: {output:?}");
        let parsed = json_stdout(&output);
        assert_eq!(parsed[field], "v", "{field:?}");
    }
}

#[test]
fn object_rejects_bad_json_duplicates_and_unpaired_fields() {
    for arguments in [
        &["object", "--raw", "--field", "a", "--json", "{nope"][..],
        &["object", "--raw", "--field", "a", "1", "--field", "a", "2"],
        &[
            "object", "--raw", "--field", "a", "1", "--field", "a", "--json", "2",
        ],
        &["object", "--raw", "no-field"],
        &["object", "--raw", "--field", "a"],
        &["object", "--raw", "--field", "a", "--field", "b", "x"],
        &["object", "--raw", "--field", "a", "x", "y"],
        &["object", "--raw", "--json", "1"],
        &["object", "--raw", "--field", "a", "--reveal-secret", "x"],
    ] {
        assert_usage_rejected(&run(arguments));
    }
}

#[test]
fn a_new_document_takes_no_secret_from_argv() {
    let nested = r#"{"a":[{"api_key_secret":"sk-canary"}]}"#;
    let url = "https://user:sk-canary@example.com/";
    for (arguments, place) in [
        (
            &["object", "--raw", "--field", "api_key_secret", "sk-canary"][..],
            "`/api_key_secret`",
        ),
        (
            &[
                "object",
                "--raw",
                "--field",
                "api_key_secret",
                "--text",
                "sk-canary",
            ],
            "`/api_key_secret`",
        ),
        // Revealing is for a value this call read, not for one already shown.
        (
            &[
                "object",
                "--raw",
                "--reveal-secret",
                "--field",
                "k",
                "--json",
                nested,
            ],
            "`/k`",
        ),
        (
            &["object", "--raw", "--field", "site_url", url],
            "`/site_url`",
        ),
        (
            &[
                "object",
                "--raw",
                "--secret-name",
                "pin",
                "--field",
                "pin",
                "sk-canary",
            ],
            "`/pin`",
        ),
        (&["array", "--raw", "x", "--json", nested], "`/1`"),
    ] {
        let output = run(arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        let error = &json_stderr(&output)["error"];
        assert_eq!(error["code"], "document_secret_argv", "{arguments:?}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(place), "{message}");
        assert!(!message.contains("sk-canary"), "{message}");
    }
    // An absent secret is not one.
    for (item, expected) in [
        (&["--text", ""][..], serde_json::json!("")),
        (&["--json", "null"], serde_json::Value::Null),
    ] {
        let output = run(&[&["object", "--raw", "--field", "api_key_secret"][..], item].concat());
        assert_eq!(json_stdout(&output)["api_key_secret"], expected, "{item:?}");
    }
}

/// `emit` prints a redacted event, so it masks where a faithful document
/// refuses: a failure report must not itself fail over what it reports.
#[test]
fn emit_data_carries_one_value_under_the_output_contract() {
    let output = run(&[
        "emit",
        "data",
        "--json",
        r#"{"id":1,"api_key_secret":"sk"}"#,
    ]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        json_stdout(&output),
        serde_json::json!({"kind":"data","data":{"id":1,"api_key_secret":"***"}})
    );
    let output = run(&["emit", "data", "x", "--output-to", "stderr"]);
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(json_stderr(&output)["data"], "x");
}

/// `trace` sits beside the payload for every kind, redacted like it, and is
/// written only when it says something.
#[test]
fn emit_writes_a_trace_for_every_kind() {
    let kinds: [(&str, &[&str]); 5] = [
        ("log", &["info", "m"]),
        ("progress", &["m"]),
        ("data", &["m"]),
        ("result", &["m"]),
        ("error", &["c", "m"]),
    ];
    for (kind, own) in kinds {
        let emit = |rest: &[&str]| {
            let mut args = vec!["emit", kind, "--output-to", "stdout"];
            args.extend(own);
            args.extend(rest);
            let output = run(&args);
            assert_eq!(
                output.status.code(),
                Some(i32::from(kind == "error")),
                "{output:?}"
            );
            json_stdout(&output)
        };
        let plain = emit(&[]);
        assert_eq!(emit(&["--trace", "{}"]), plain, "{kind}");
        let traced = emit(&["--trace", r#"{"duration_ms":3,"api_secret":"canary"}"#]);
        assert_eq!(traced[kind], plain[kind], "{kind}");
        assert_eq!(
            traced["trace"],
            serde_json::json!({"duration_ms":3,"api_secret":"***"}),
            "{kind}"
        );
        let timed = emit(&["--trace", r#"{"step":"a"}"#, "--timestamp-now"]);
        assert_eq!(timed["trace"]["step"], "a", "{kind}");
        assert!(timed["trace"]["timestamp_epoch_ms"].is_u64(), "{timed}");

        for refused in ["[1]", "1", "{bad"] {
            let mut args = vec!["emit", kind];
            args.extend(own);
            args.extend(["--trace", refused]);
            let output = run(&args);
            assert_eq!(
                output.status.code(),
                Some(1),
                "{kind} {refused}: {output:?}"
            );
            assert!(output.stdout.is_empty(), "{kind} {refused}");
            assert_eq!(
                error_code(&output),
                "cli_invalid_argument_value",
                "{kind} {refused}"
            );
        }
    }
}

/// One item means the same value in every command that takes one.
#[test]
fn an_item_reads_the_same_through_every_channel_and_command() {
    let dir = TempDir::new().unwrap();
    let text = "line\n\\back é";
    let text_file = write_temp(&dir, "value.txt", text);
    let json_file = write_temp(&dir, "value.json", r#"{"a":[1,null]}"#);
    let structured = serde_json::json!({"a":[1,null]});
    let cases: [(&[&str], serde_json::Value); 4] = [
        (&["--text-file", &text_file], serde_json::json!(text)),
        (&["--json-file", &json_file], structured.clone()),
        (&["--text", text], serde_json::json!(text)),
        (&["--json", r#"{"a":[1,null]}"#], structured),
    ];
    for (item, expected) in cases {
        let mut args = vec!["array", "--raw"];
        args.extend(item);
        assert_eq!(
            json_stdout(&run(&args)),
            serde_json::json!([expected]),
            "{item:?}"
        );
        let mut args = vec!["object", "--raw", "--field", "k"];
        args.extend(item);
        assert_eq!(
            json_stdout(&run(&args)),
            serde_json::json!({ "k": expected }),
            "{item:?}"
        );
        let mut args = vec!["emit", "result"];
        args.extend(item);
        assert_eq!(json_stdout(&run(&args))["result"], expected, "{item:?}");

        let target = write_temp(&dir, "doc.json", "{\"l\":[]}\n");
        let mut args = vec!["set", target.as_str(), "/k"];
        args.extend(item);
        assert!(run(&args).status.success(), "{item:?}");
        let mut args = vec!["add", target.as_str(), "/l"];
        args.extend(item);
        assert!(run(&args).status.success(), "{item:?}");
        assert_eq!(
            json_stdout(&run(&["read", "--raw", &target])),
            serde_json::json!({"k": expected, "l": [expected]}),
            "{item:?}"
        );
    }
}

/// An external value that is protected, or lands somewhere protected, is
/// refused whole, never masked.
#[test]
fn constructors_refuse_protected_external_data_without_reveal() {
    for (arguments, stdin) in [
        (
            &["object", "--raw", "--field", "k_secret", "--json-file", "-"][..],
            &b"\"canary\""[..],
        ),
        (
            &["object", "--raw", "--field", "k", "--json-file", "-"],
            br#"{"t_secret":"canary"}"#,
        ),
        (
            &["array", "--raw", "--json-file", "-"],
            br#"{"t_secret":"canary"}"#,
        ),
        (
            &["object", "--raw", "--field", "home_url", "--text-file", "-"],
            b"https://u:canary@h/",
        ),
        (
            &[
                "object",
                "--raw",
                "--field",
                "TOKEN",
                "--text-file",
                "-",
                "--secret-name",
                "TOKEN",
            ],
            b"canary",
        ),
    ] {
        let output = run_with_stdin(arguments, stdin);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert_eq!(error_code(&output), "document_secret_redacted");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));

        let mut revealed = arguments.to_vec();
        revealed.insert(2, "--reveal-secret");
        let output = run_with_stdin(&revealed, stdin);
        assert!(output.status.success(), "{revealed:?}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("canary"));
    }
}

#[test]
fn construction_and_read_verbs_reject_output_options() {
    for args in [
        &["object", "--raw", "--output", "yaml"][..],
        &["object", "--raw", "--output-to", "stdout"][..],
        &["array", "--raw", "--output", "yaml"][..],
        &["array", "--raw", "--output-to", "stderr"][..],
        &["read", "--raw", "-", "--output", "yaml"][..],
        &["read", "--raw", "-", "--output-to", "stdout"][..],
        &["bool", "has", "--raw", "-", "/a", "--output", "yaml"][..],
        &["count", "--raw", "-", "/a", "--output", "yaml"][..],
        &["count", "--raw", "-", "/a", "--output-to", "stdout"][..],
    ] {
        assert_usage_rejected(&run_with_stdin(args, b"{\"a\":1}"));
    }
}

#[test]
fn read_prints_bare_subtrees_and_round_trips() {
    let temp_dir = TempDir::new().unwrap();
    let path = write_temp(
        &temp_dir,
        "doc.json",
        r#"{"obj":{"k":[1,2.50],"s":"v"},"arr":[1,"two"],"str":"hi","n":3}"#,
    );
    for (key, expected) in [
        ("/obj", r#"{"k":[1,2.50],"s":"v"}"#),
        ("/arr", r#"[1,"two"]"#),
        ("/str", r#""hi""#),
        ("/n", "3"),
        ("/obj/k/1", "2.50"),
    ] {
        let output = run(&["read", "--raw", &path, key]);
        assert!(output.status.success(), "{key}");
        assert_eq!(output.stdout, format!("{expected}\n").as_bytes(), "{key}");
        let again = run_with_stdin(&["read", "--raw", "-"], &output.stdout);
        assert_eq!(again.stdout, output.stdout, "{key}");
    }
    let whole = run(&["read", "--raw", &path]);
    assert!(whole.status.success());
    let again = run_with_stdin(&["read", "--raw", "-"], &whole.stdout);
    assert_eq!(again.stdout, whole.stdout);

    let missing = run(&["read", "--raw", &path, "/nope"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert_eq!(error_code(&missing), "document_path_not_found");
}

/// `read --to` converts, exactly or not at all.
#[cfg(all(feature = "toml", feature = "yaml"))]
#[test]
fn read_to_another_format_is_exact_or_refused() {
    let source = br#"{"a":{"b":[1,"true"]},"s":"no"}"#;
    for format in ["json", "yaml", "toml"] {
        let written = run_with_stdin(&["read", "--raw", "-", "--to", format], source);
        assert!(written.status.success(), "{format}: {written:?}");
        let back = run_with_stdin(
            &["read", "--raw", "-", "--input-format", format],
            &written.stdout,
        );
        assert_eq!(
            json_stdout(&back),
            serde_json::from_slice::<serde_json::Value>(source).unwrap(),
            "{format}"
        );
    }
    for (format, input) in [
        ("toml", &br#"{"a":null}"#[..]),
        ("toml", b"[1]"),
        ("dotenv", br#"{"a":1}"#),
        ("ini", br#"{"a":{"b":{"c":"d"}}}"#),
    ] {
        let output = run_with_stdin(&["read", "--raw", "-", "--to", format], input);
        assert_eq!(output.status.code(), Some(1), "{format}: {output:?}");
        assert!(output.stdout.is_empty(), "{format}");
    }
}

#[test]
fn read_refuses_protected_data_where_get_masks_it() {
    const DOC: &[u8] = br#"{"db":{"host":"h","pass_secret":"hunter2"},"top_secret":"t"}"#;
    for path in ["", "/db", "/db/pass_secret", "/top_secret"] {
        let output = run_with_stdin(&["read", "--raw", "-", path], DOC);
        assert_eq!(output.status.code(), Some(1), "{path}: {output:?}");
        assert!(output.stdout.is_empty(), "{path}");
        assert_eq!(error_code(&output), "document_secret_redacted", "{path}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("hunter2"));
    }
    assert_eq!(
        run_with_stdin(&["read", "--raw", "-", "/db/host"], DOC).stdout,
        b"\"h\"\n"
    );
    let masked = run_with_stdin(&["get", "-", "/db"], DOC);
    assert_eq!(
        json_stdout(&masked)["result"]["value"]["pass_secret"],
        "***"
    );

    let revealed = run_with_stdin(&["read", "--raw", "-", "/db", "--reveal-secret"], DOC);
    assert_eq!(
        revealed.stdout,
        b"{\"host\":\"h\",\"pass_secret\":\"hunter2\"}\n"
    );
    // A string that merely equals the mask is data and passes.
    assert_eq!(
        run_with_stdin(&["read", "--raw", "-"], br#"{"a":"***"}"#).stdout,
        b"{\"a\":\"***\"}\n"
    );
}

#[test]
fn read_default_replaces_a_missing_or_null_path_with_compact_json() {
    const DOC: &[u8] = br#"{"o":{"k":1},"z":null,"list":[{"id":"x","v":1}]}"#;
    // The default is parsed and re-serialized, not echoed byte for byte.
    for key in ["/missing", "/o/missing/deeper", "/z"] {
        let output = run_with_stdin(
            &["read", "--raw", "-", key, "--default-json", "[ 1 , 2 ]"],
            DOC,
        );
        assert_eq!(output.status.code(), Some(0), "{key}: {output:?}");
        assert_eq!(output.stdout, b"[1,2]\n", "{key}");
        assert!(output.stderr.is_empty(), "{key}");
    }
    let named = run_with_stdin(
        &[
            "read",
            "--raw",
            "-",
            "/list/nope",
            "--id-at",
            "/list",
            "--id-field",
            "id",
            "--default-json",
            "{}",
        ],
        DOC,
    );
    assert_eq!(named.status.code(), Some(0), "{named:?}");
    assert_eq!(named.stdout, b"{}\n");

    // A present value ignores the default.
    let present = run_with_stdin(&["read", "--raw", "-", "/o", "--default-json", "[]"], DOC);
    assert_eq!(present.stdout, b"{\"k\":1}\n");
    let present = run_with_stdin(
        &["read", "--raw", "-", "/list/0/v", "--default-json", "[]"],
        DOC,
    );
    assert_eq!(present.stdout, b"1\n");
}

#[test]
fn read_default_does_not_hide_ambiguity_bad_defaults_or_unreadable_documents() {
    const DOC: &[u8] = br#"{"list":[{"id":"x"},{"id":"x"}],"s":"v"}"#;
    let ambiguous = run_with_stdin(
        &[
            "read",
            "--raw",
            "-",
            "/list/x",
            "--id-at",
            "/list",
            "--id-field",
            "id",
            "--default-json",
            "[]",
        ],
        DOC,
    );
    assert_eq!(ambiguous.status.code(), Some(1));
    assert!(ambiguous.stdout.is_empty());
    assert_eq!(error_code(&ambiguous), "document_ambiguous_match");

    // An invalid default is refused even when the path exists.
    for key in ["/s", "/missing"] {
        let bad = run_with_stdin(&["read", "--raw", "-", key, "--default-json", "{bad"], DOC);
        assert_eq!(bad.status.code(), Some(1), "{key}");
        assert!(bad.stdout.is_empty(), "{key}");
        assert_eq!(error_code(&bad), "cli_invalid_argument_value", "{key}");
    }

    let temp_dir = TempDir::new().unwrap();
    let absent = temp_dir.path().join("absent.json");
    let unreadable = run(&[
        "read",
        "--raw",
        absent.to_str().unwrap(),
        "/a",
        "--default-json",
        "[]",
    ]);
    assert_eq!(unreadable.status.code(), Some(1));
    assert!(unreadable.stdout.is_empty());
    assert_eq!(error_code(&unreadable), "file_io_failed");

    let parse = run_with_stdin(
        &["read", "--raw", "-", "/a", "--default-json", "[]"],
        b"{broken",
    );
    assert_eq!(parse.status.code(), Some(1));
    assert!(parse.stdout.is_empty());
    assert_eq!(error_code(&parse), "document_parse_failed");

    // Without --default-json a miss is still an error.
    let plain = run_with_stdin(&["read", "--raw", "-", "/missing"], DOC);
    assert_eq!(error_code(&plain), "document_path_not_found");
}

#[test]
fn query_requires_parent_and_projected_paths() {
    for parent in ["/missing", "/rows"] {
        let o = run_with_stdin(
            &[
                "query", "--raw", "-", "--within", parent, "--select", "/absent",
            ],
            br#"{"rows":[{}]}"#,
        );
        assert_eq!(error_code(&o), "document_path_not_found");
        assert!(o.stdout.is_empty());
    }
}

#[test]
fn path_encodes_each_segment_and_none_names_the_root() {
    for (arguments, expected) in [
        (&["path", "--raw"][..], ""),
        (&["path", "--raw", ""], "/"),
        (
            &["path", "--raw", "packages", "", "version"],
            "/packages//version",
        ),
        (&["path", "--raw", "a/b", "c~d"], "/a~1b/c~0d"),
    ] {
        let output = run(arguments);
        assert_eq!(output.status.code(), Some(0), "{arguments:?}: {output:?}");
        assert_eq!(output.stdout, expected.as_bytes(), "{arguments:?}");
    }
    for args in [
        &["path", "--raw", "a", "--output", "yaml"][..],
        &["path", "--raw", "a", "--output-to", "stdout"][..],
    ] {
        let output = run(args);
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn a_fallback_never_covers_a_path_through_a_scalar_or_null() {
    for arguments in [
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/b/version",
            "--default-text",
            "bare",
        ][..],
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/z/version",
            "--default-text",
            "bare",
        ],
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/b/version",
            "--default-text",
            "",
        ],
        &["query", "--raw", "-", "--within", "/b/x"],
        &["read", "--raw", "-", "/s/version", "--default-json", "[]"],
        &[
            "keys",
            "--raw",
            "--to",
            "lines",
            "-",
            "/z/version",
            "--missing-ok",
        ],
        &["count", "--raw", "-", "/s/version", "--missing-ok"],
    ] {
        let output = run_with_stdin(arguments, SCALAR_MIDDLE_DOC);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert_eq!(
            error_code(&output),
            "document_type_mismatch",
            "{arguments:?}"
        );
    }
    // The reachable shape still reads normally.
    let output = run_with_stdin(
        &[
            "read",
            "--raw",
            "--to",
            "text",
            "-",
            "/c/version",
            "--default-text",
            "bare",
        ],
        SCALAR_MIDDLE_DOC,
    );
    assert_eq!(output.stdout, b"2");
}

#[test]
fn read_default_needs_a_path() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "doc.json", r#"{"a":1}"#);
    let output = run(&["read", "--raw", &file]);
    assert_eq!(output.stdout, b"{\"a\":1}\n");
    let output = run(&["read", "--raw", &file, "/missing", "--default-json", "[]"]);
    assert_eq!(output.stdout, b"[]\n");
    let output = run(&["read", "--raw", &file, "--default-json", "[]"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "cli_unregistered_combination");
}

#[cfg(feature = "toml")]
#[test]
fn toml_inline_array_of_tables_takes_add_and_unset() {
    let dir = TempDir::new().unwrap();
    let path = write_temp(&dir, "inline.toml", "deps = [{ name = \"a\" }]\n");
    let output = run(&["add", &path, "/deps", "--json", r#"{"name":"b"}"#]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        run(&["read", "--raw", &path, "/deps"]).stdout,
        b"[{\"name\":\"a\"},{\"name\":\"b\"}]\n"
    );
    let output = run(&[
        "unset",
        &path,
        "/deps/a",
        "--id-at",
        "/deps",
        "--id-field",
        "name",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        run(&["read", "--raw", &path, "/deps"]).stdout,
        b"[{\"name\":\"b\"}]\n"
    );
}

/// A malformed `--json` is an argument error: exit 1, decided before the
/// target is opened, so a missing file does not change the answer.
#[test]
fn malformed_json_is_an_argument_error_before_any_io() {
    let dir = TempDir::new().unwrap();
    let existing = write_temp(&dir, "doc.yaml", "a: 1\n");
    let missing = dir.path().join("missing.yaml");
    let missing = missing.to_str().unwrap();
    for target in [existing.as_str(), missing] {
        for value in ["abc", "{bad", "1 2"] {
            for arguments in [
                vec!["set", target, "/a", "--json", value],
                vec!["add", target, "/a", "--json", value],
            ] {
                let output = run(&arguments);
                assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
                assert_eq!(error_code(&output), "cli_invalid_argument_value");
                let message = json_stderr(&output)["error"]["message"]
                    .as_str()
                    .unwrap()
                    .to_string();
                assert!(!message.contains(value), "{message}");
            }
        }
    }
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "a: 1\n");
}

#[test]
fn validate_checks_built_in_contracts_only_when_named() {
    let spec = agent_first_data::cli::CliSpec::new("sample", "1.0.0")
        .command(agent_first_data::cli::CommandSpec::root());
    let spec = serde_json::to_vec(&spec).unwrap();
    let output = run_with_stdin(&["validate", "-", "--contract", "cli-spec"], &spec);
    assert!(output.status.success(), "{output:?}");

    let help = run(&["--help", "--output", "json"]);
    assert!(help.status.success(), "{help:?}");
    let output = run_with_stdin(&["validate", "-", "--contract", "cli-help"], &help.stdout);
    assert!(output.status.success(), "{output:?}");
    let mut bad_help = json_stdout(&help);
    bad_help["result"]["help"]["command_path"] = serde_json::Value::Null;
    let output = run_with_stdin(
        &["validate", "-", "--contract", "cli-help"],
        &serde_json::to_vec(&bad_help).unwrap(),
    );
    assert_eq!(
        json_stderr(&output)["error"]["violations"][0]["pointer"],
        "/result/help/command_path"
    );

    // Nothing is judged until the call says against what.
    for arguments in [
        vec!["validate", "-"],
        vec!["validate", "-", "--contract", "other"],
        vec![
            "validate",
            "-",
            "--contract",
            "cli-spec",
            "--schema",
            "x.json",
        ],
    ] {
        let output = run_with_stdin(&arguments, &spec);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}: {output:?}");
    }
}

/// A registry that satisfies the schema is still wrong when it cannot be
/// built, so `validate` builds it and reports the rule that refused.
#[test]
fn validate_reports_the_rule_that_keeps_a_registry_from_building() {
    let registry = |argument: serde_json::Value| {
        let spec = serde_json::json!({
            "$schema": agent_first_data::cli::CLI_SPEC_SCHEMA,
            "name": "console",
            "lifecycle_output": {"kind": "raw"},
            "commands": [{
                "command_path": [],
                "arguments": [&argument],
                "combinations": [{
                    "combination_id": "run",
                    "action_id": "run",
                    "optional": [argument["argument_id"]],
                    "output": {"kind": "raw"},
                }],
            }],
        });
        run_with_stdin(
            &["validate", "-", "--contract", "cli-spec"],
            &serde_json::to_vec(&spec).unwrap(),
        )
    };
    let option = |id: &str, name: &str, value_type: &str| {
        serde_json::json!({
            "argument_id": id,
            "syntax": {"kind": "long", "name": name},
            "value_type": {"kind": value_type},
            "value_name": "VALUE",
        })
    };
    let output = registry(option("wait_ms", "--wait-ms", "integer"));
    assert!(output.status.success(), "{output:?}");

    let mut defaulted = option("token_secret", "--token-secret", "string");
    defaulted["default"] = serde_json::json!("canary");
    for (argument, rule) in [
        (
            option("wait_ms", "--wait-ms", "string"),
            "value_type_contradicts_name",
        ),
        (defaulted, "sensitive_default"),
        // `redact_argv` sees the spelling, so it has to say what the id says.
        (
            option("token_secret", "--token", "string"),
            "invalid_long_argument",
        ),
    ] {
        let output = registry(argument);
        assert_eq!(output.status.code(), Some(1), "{rule}: {output:?}");
        let violation = &json_stderr(&output)["error"]["violations"][0];
        assert_eq!(violation["rule_id"], rule, "{output:?}");
        assert_eq!(violation["pointer"], "", "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));
    }
}

#[test]
fn constructors_take_values_from_files_and_stdin_in_argument_order() {
    let folder = TempDir::new().unwrap();
    let file = write_temp(&folder, "record.json", r#"{"a":2}"#);
    let output = run_with_stdin(
        &[
            "array",
            "--raw",
            "first",
            "--json-file",
            &file,
            "--json",
            "false",
            "--json-file",
            "-",
            "last",
        ],
        b"[42]",
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        json_stdout(&output),
        serde_json::json!(["first", {"a":2}, false, [42], "last"])
    );
    let output = run_with_stdin(
        &[
            "object",
            "--raw",
            "--field",
            "record",
            "--json-file",
            &file,
            "--field",
            "text",
            "--text-file",
            "-",
        ],
        b"true",
    );
    assert_eq!(
        json_stdout(&output),
        serde_json::json!({"record":{"a":2},"text":"true"})
    );
}

#[test]
fn constructors_report_source_errors() {
    type ErrorCase<'a> = (&'a [&'a str], &'a [u8], i32, &'a str, &'a str);
    let cases: &[ErrorCase<'_>] = &[
        (
            &["--json-file", "-", "--text-file", "-"],
            b"{}",
            2,
            "cli_invalid_argument_value",
            "stdin may only be named once",
        ),
        (
            &["--json-fd", "7", "--text-fd", "7"],
            b"",
            2,
            "cli_invalid_argument_value",
            "may only be named once",
        ),
        (
            &["--json-file", ""],
            b"",
            2,
            "cli_invalid_argument_value",
            "not empty",
        ),
        (
            &["--json-file", "-", "--max-input-bytes", "2"],
            b"[12]",
            1,
            "input_too_large",
            "stdin",
        ),
        (
            &["--json-file", "-"],
            b"[",
            1,
            "document_parse_failed",
            "failed to parse JSON at line 1 column 1",
        ),
        (
            &["--json-file", "/nonexistent/value.json"],
            b"",
            1,
            "file_io_failed",
            "value.json",
        ),
    ];
    for &(args, input, status, code, detail) in cases {
        let output = run_with_stdin(&[&["array", "--raw"], args].concat(), input);
        assert_eq!(
            output.status.code(),
            Some(i32::from(status != 0)),
            "{args:?}: {output:?}"
        );
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(error_code(&output), code, "{args:?}");
        let diagnostic = json_stderr(&output);
        assert!(
            diagnostic["error"]["message"]
                .as_str()
                .unwrap()
                .contains(detail),
            "{diagnostic}"
        );
    }
}

/// A name declares the type of its value to the commands that write one, by the
/// rule `lint` applies, and a refused write leaves the file alone.
#[test]
fn a_write_is_held_to_what_the_name_declares() {
    let dir = TempDir::new().unwrap();
    let source = "open_hours = {monday = \"9-17\"}\nold_ms = \"5\"\nretry_ms = [1]\nratio = inf\n";
    let file = write_temp(&dir, "a.toml", source);
    let refused: &[&[&str]] = &[
        &["set", &file, "/timeout_ms", "5000"],
        &["set", &file, "/size_bytes", "--json", "\"8 MB\""],
        &["set", &file, "/old_ms", "6"],
        &["set", &file, "/server", "--json", "{\"timeout_ms\":\"5\"}"],
        &["set", &file, "/wait_ms/first", "--json", "1"],
        &["add", &file, "/retry_ms", "2"],
        &[
            "edit", &file, "--set", "/a", "--json", "1", "--set", "/b_ms", "--text", "2",
        ],
        &["set", &file, "/link", "--json", "5", "--url-name", "link"],
        &["object", "--raw", "--field", "timeout_ms", "5000"],
        &["array", "--raw", "--json", "{\"timeout_ms\":\"5\"}"],
    ];
    for args in refused {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(error_code(&output), "document_suffix_mismatch", "{args:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source, "{args:?}");
    }
    // `--json` is advised only where it would have been accepted.
    let advice = |value: &str| {
        let output = run(&["set", &file, "/timeout_ms", value]);
        json_stderr(&output)["error"]["hint"].to_string()
    };
    assert!(advice("5000").contains("pass it with --json"));
    assert!(advice("5s").contains("correct the value"));

    let accepted: &[&[&str]] = &[
        &["set", &file, "/timeout_ms", "--json", "5000"],
        // What the document already breaks is not this write's doing.
        &["set", &file, "/open_hours/monday", "10-18"],
        &["set", &file, "/old_ms", "5"],
        &[
            "set",
            &file,
            "/contact_us",
            "Write to us",
            "--foreign-at",
            "",
        ],
        &["set", &file, "/id", "--json", "9007199254740993"],
        &["unset", &file, "/old_ms"],
        &["object", "--raw", "--field", "timeout_ms", "--json", "5000"],
    ];
    for args in accepted {
        let output = run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    // Text stands for a number in a format that has only text.
    let env = write_temp(&dir, "a.env", "A=1\n");
    assert!(run(&["set", &env, "/TIMEOUT_MS", "5000"]).status.success());
    let output = run(&["set", &env, "/TIMEOUT_MS", "5s"]);
    assert_eq!(error_code(&output), "document_suffix_mismatch");
}

#[test]
fn guarded_sets_check_the_current_value_before_reading_a_replacement() {
    let dir = TempDir::new().unwrap();
    let original = r#"{ "enabled":false, "n":null, "pin_secret":"hidden" }"#;
    let f = write_temp(&dir, "guard.json", original);
    for (path, guard, code) in [
        (
            "/missing/name",
            "--require-existing",
            "document_path_not_found",
        ),
        (
            "/missing",
            "--require-type=string",
            "document_path_not_found",
        ),
        (
            "/enabled",
            "--require-type=number",
            "document_type_mismatch",
        ),
        (
            "/pin_secret",
            "--require-type=string",
            "document_secret_redacted",
        ),
        (
            "/pin_secret",
            "--require-type=object",
            "document_secret_redacted",
        ),
    ] {
        let out = run(&["set", &f, path, guard, "--text-file", "never-opened"]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        assert_eq!(json_stderr(&out)["error"]["code"], code, "{out:?}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("hidden"));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), original);
    }
    let out = run(&["set", &f, "/n", "--require-type", "null", "--json", "1"]);
    assert!(out.status.success(), "{out:?}");
    let out = run(&["set", &f, "/n", "--require-existing", "--json", "1"]);
    assert_eq!(json_stdout(&out)["result"]["changed"], false);
    let out = run(&["set", &f, "/n", "--require-type", "int", "--json", "2"]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn guarded_reads_check_source_types_before_converting_or_framing() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(
        &dir,
        "data.json",
        r#"{"a":true,"b":"true","n":8.0,"x":null,"r":[{"ok":false},{"ok":"true"}]}"#,
    );
    let scalar = |path, kind| {
        run(&[
            "read",
            "--raw",
            "--to",
            "text",
            &file,
            path,
            "--require-type",
            kind,
        ])
    };
    assert_eq!(scalar("/a", "boolean").stdout, b"true");
    assert_eq!(scalar("/b", "string").stdout, b"true");
    let read = run(&["read", "--raw", &file, "/r", "--require-type", "array"]);
    assert!(read.status.success(), "{read:?}");

    for result in [
        scalar("/b", "boolean"),
        scalar("/x", "string"),
        scalar("/n", "integer"),
        run(&["read", "--raw", &file, "/a", "--require-type", "number"]),
        run(&[
            "query",
            "--raw",
            &file,
            "--within",
            "/r",
            "--require",
            "/ok",
            "--type",
            "boolean",
            "--select",
            "/ok",
            "--to",
            "nul",
        ]),
    ] {
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
        assert_eq!(
            json_stderr(&result)["error"]["code"],
            "document_type_mismatch"
        );
    }
}

#[test]
fn guarded_reads_respect_disclosure_and_never_invent_a_value() {
    let dir = TempDir::new().unwrap();
    let file = write_temp(&dir, "data.json", r#"{"token_secret":"private","a":true}"#);
    {
        let command = "read";
        let check = |path| run(&[command, "--raw", &file, path, "--require-type", "number"]);
        for (path, code) in [
            ("/missing", "document_path_not_found"),
            ("/token_secret", "document_secret_redacted"),
        ] {
            let result = check(path);
            assert_eq!(result.status.code(), Some(1), "{result:?}");
            assert!(result.stdout.is_empty());
            assert_eq!(json_stderr(&result)["error"]["code"], code);
            assert!(!String::from_utf8_lossy(&result.stderr).contains("private"));
        }
        let fallback = if command == "read" {
            "--default-json"
        } else {
            "--default-text"
        };
        let result = run(&[
            command,
            "--raw",
            &file,
            "/missing",
            fallback,
            "1",
            "--require-type",
            "number",
        ]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
    }
    {
        let command = "read";
        let result = run(&[command, "--raw", &file, "/a", "--require-type", "object"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
    }
}

#[test]
fn integer_guard_refines_number_without_changing_equality_or_raw_type() {
    let dir = TempDir::new().unwrap();
    for (old, integer) in [
        ("8", true),
        ("-7", true),
        ("18446744073709551616", true),
        ("8.0", false),
        ("8e0", false),
        ("8.5", false),
        ("18446744073709551616.00", false),
    ] {
        let original = format!(r#"{{ "n": {old} }}"#);
        let file = write_temp(&dir, "data.json", &original);
        assert_eq!(run(&["type", "--raw", &file, "/n"]).stdout, b"number");
        {
            let command = "read";
            let out = run(&[command, "--raw", &file, "/n", "--require-type", "integer"]);
            assert_eq!(out.status.success(), integer, "{old}: {out:?}");
            if !integer {
                assert!(out.stdout.is_empty());
            }
        }
        let result = run(&[
            "set",
            &file,
            "/n",
            "--require-type",
            "integer",
            "--json",
            "16",
        ]);
        assert_eq!(result.status.success(), integer, "{old}: {result:?}");
        if !integer {
            assert_eq!(
                json_stderr(&result)["error"]["code"],
                "document_type_mismatch"
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
            let result = run(&[
                "set",
                &file,
                "/n",
                "--require-type",
                "number",
                "--json",
                "16",
            ]);
            assert!(result.status.success(), "{result:?}");
        }
        assert_eq!(std::fs::read_to_string(file).unwrap(), r#"{ "n": 16 }"#);
    }
    let file = write_temp(&dir, "data.json", r#"{"n":8.0}"#);
    let out = run(&[
        "set",
        &file,
        "/n",
        "--expect",
        "/n",
        "--equals-json",
        "8",
        "--json",
        "16",
    ]);
    assert!(out.status.success(), "{out:?}");
}

#[cfg(feature = "yaml")]
#[test]
fn guarded_scalar_transition_preserves_yaml_and_rejects_floats() {
    let dir = TempDir::new().unwrap();
    for old in ["8", "8.0", "8e0", "9", "\"8\"", "false", "null"] {
        let original =
            format!("# 茶\r\npool:\r\n  size: {old}  # size: 8\r\n\r\nother:\r\n  size: 8");
        let file = write_temp(&dir, "config.yaml", &original);
        let out = run(&[
            "set",
            &file,
            "/pool/size",
            "--require-type",
            "integer",
            "--expect",
            "/pool/size",
            "--equals-json",
            "8",
            "--json",
            "16",
        ]);
        assert_eq!(out.status.success(), old == "8", "{old}: {out:?}");
        let expected = if old == "8" {
            original.replacen("size: 8", "size: 16", 1)
        } else {
            original
        };
        assert_eq!(std::fs::read_to_string(file).unwrap(), expected);
    }
}

#[test]
fn integer_guard_checks_the_staged_value_before_reading_replacement() {
    let dir = TempDir::new().unwrap();
    let original = r#"{"n":8}"#;
    let file = write_temp(&dir, "data.json", original);
    let out = run(&[
        "edit",
        &file,
        "--require-type",
        "integer",
        "--set",
        "/n",
        "--json",
        "9.5",
        "--set",
        "/n",
        "--json-file",
        "never-opened",
    ]);
    assert_eq!(json_stderr(&out)["error"]["code"], "document_type_mismatch");
    assert_eq!(std::fs::read_to_string(file).unwrap(), original);
}

#[test]
fn edit_checks_each_set_against_the_staged_document_and_commits_none_on_failure() {
    let dir = TempDir::new().unwrap();
    let original = r#"{"a":"before","b":42}"#;
    let f = write_temp(&dir, "edit.json", original);
    for args in [
        vec![
            "--require-type",
            "string",
            "--set",
            "/a",
            "--text",
            "after",
            "--set",
            "/b",
            "--text",
            "oops",
        ],
        vec![
            "--require-existing",
            "--unset",
            "/a",
            "--set",
            "/a",
            "--text",
            "after",
        ],
    ] {
        let out = run(&[&["edit", &f][..], &args].concat());
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), original);
    }
    let out = run(&[
        "edit",
        &f,
        "--require-type",
        "number",
        "--set",
        "/b",
        "--json",
        "7",
        "--unset",
        "/a",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), r#"{"b":7}"#);
}

#[test]
fn edit_checks_staged_values_without_disclosing_or_publishing_on_failure() {
    let dir = TempDir::new().unwrap();
    let original = r#"{"a":1,"b":true,"token_secret":"canary"}"#;
    let file = write_temp(&dir, "edit.json", original);
    for (path, channel, expected) in [
        ("/a", "--json", "1"),
        ("/b", "--text", "true"),
        ("/missing", "--json", "null"),
        ("/token_secret", "--text", "canary"),
    ] {
        let out = run(&[
            "edit", &file, "--set", "/a", "--json", "2", "--expect", path, channel, expected,
        ]);
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("canary"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    }
    let out = run(&[
        "edit",
        &file,
        "--expect",
        "/b",
        "--equals-json",
        "true",
        "--set",
        "/a",
        "--json",
        "2",
        "--expect",
        "/a",
        "--equals-json",
        "2",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        original.replace('1', "2")
    );
}
