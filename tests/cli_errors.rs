//! One fact, one error code: whichever command meets it, with the details in
//! fields.

#![cfg(all(unix, feature = "cli", feature = "file", feature = "skill"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use serde_json::{Value, json};
use std::io::Write as _;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// What a program is told, whatever it ran.
struct Fact {
    name: &'static str,
    exit: i32,
    code: &'static str,
    /// Members of the error besides `code`.
    fields: Value,
    stdin: &'static [u8],
    calls: &'static [&'static [&'static str]],
}

fn run(dir: &Path, args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_afdata"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that refuses its arguments may be gone already.
    let _ = child.stdin.take().unwrap().write_all(stdin);
    child.wait_with_output().unwrap()
}

fn check(dir: &Path, facts: &[Fact]) {
    for fact in facts {
        for args in fact.calls {
            let output = run(dir, args, fact.stdin);
            let context = format!("{}: {args:?}: {output:?}", fact.name);
            assert_eq!(
                output.status.code(),
                Some(i32::from(fact.exit != 0)),
                "{context}"
            );
            assert!(output.stdout.is_empty(), "{context}");
            let event: Value = serde_json::from_slice(&output.stderr).expect(&context);
            assert_eq!(event["error"]["code"], fact.code, "{context}");
            for (name, value) in fact.fields.as_object().unwrap() {
                let found = &event["error"][name];
                // The `file` commands name the absolute path they checked.
                let same = match (name.as_str(), found.as_str(), value.as_str()) {
                    ("file", Some(found), Some(file)) => Path::new(found).ends_with(file),
                    _ => found == value,
                };
                assert!(same, "{name}: {context}");
            }
        }
    }
}

fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let put = |name: &str, contents: &[u8]| std::fs::write(dir.path().join(name), contents);
    put("d.json", b"{\"a\":1,\"list\":[1]}").unwrap();
    put("bad.json", b"{\"a\":1,\n \"b\":}").unwrap();
    put("empty.json", b"").unwrap();
    put("latin.json", b"{\"a\":\"\xff\"}").unwrap();
    put("denied.json", b"{}").unwrap();
    std::fs::create_dir(dir.path().join("dir.json")).unwrap();
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    symlink("d.json", dir.path().join("link.json")).unwrap();
    dir
}

#[test]
fn reading_fails_with_one_code_per_fact() {
    let dir = workspace();
    check(
        dir.path(),
        &[
            Fact {
                name: "no such file",
                exit: 1,
                code: "file_io_failed",
                fields: json!({"file": "absent.json", "reason": "not_found"}),
                stdin: b"",
                calls: &[
                    &["get", "absent.json"],
                    &["read", "--raw", "--to", "text", "absent.json", "/a"],
                    &["keys", "--raw", "--to", "lines", "absent.json"],
                    &["set", "absent.json", "/a", "--json", "1"],
                    &["edit", "absent.json", "--unset", "/a"],
                    &["lint", "absent.json"],
                    &["render", "absent.json"],
                    &["validate", "absent.json", "--contract", "event"],
                    &["validate", "d.json", "--schema", "absent.json"],
                    &["array", "--raw", "--text-file", "absent.json"],
                    &["array", "--raw", "--json-file", "absent.json"],
                    &["set", "d.json", "/b", "--text-file", "absent.json"],
                    &["emit", "result", "--json-file", "absent.json"],
                    &["text", "find", "absent.json", "--text", "x"],
                    &["text", "find", "d.json", "--text-file", "absent.json"],
                    &["text", "replace", "absent.json", "--old", "a", "--new", "b"],
                    &["cli", "resolve", "--spec-file", "absent.json"],
                    &["skill", "validate", "absent.json"],
                    &["file", "copy", "absent.json", "new.json"],
                    &["file", "rename", "absent.json", "new.json"],
                ],
            },
            Fact {
                name: "a directory where a file must be",
                exit: 1,
                code: "file_unsupported_operation",
                fields: json!({"file": "dir.json", "reason": "directory", "retryable": false}),
                stdin: b"",
                calls: &[
                    &["get", "dir.json"],
                    &["set", "dir.json", "/a", "--json", "1"],
                    &["lint", "dir.json"],
                    &["validate", "d.json", "--schema", "dir.json"],
                    &["array", "--raw", "--text-file", "dir.json"],
                    &["text", "find", "dir.json", "--text", "x"],
                    &["text", "replace", "dir.json", "--old", "a", "--new", "b"],
                    &["cli", "resolve", "--spec-file", "dir.json"],
                ],
            },
            // An extension that names no format does not change the fact.
            Fact {
                name: "no such file, by a name without a format",
                exit: 1,
                code: "file_io_failed",
                fields: json!({"file": "absent", "reason": "not_found"}),
                stdin: b"",
                calls: &[
                    &["get", "absent"],
                    &["count", "--raw", "absent"],
                    &["set", "absent", "/a", "b"],
                    &["lint", "absent"],
                    &["render", "absent"],
                    &["validate", "absent", "--contract", "event"],
                ],
            },
            Fact {
                name: "a directory, by a name without a format",
                exit: 1,
                code: "file_unsupported_operation",
                fields: json!({"file": "folder", "reason": "directory"}),
                stdin: b"",
                calls: &[
                    &["get", "folder"],
                    &["count", "--raw", "folder"],
                    &["set", "folder", "/a", "b"],
                    &["lint", "folder"],
                    &["render", "folder"],
                    &["validate", "folder", "--contract", "event"],
                ],
            },
            Fact {
                name: "a file over the limit",
                exit: 1,
                code: "input_too_large",
                fields: json!({
                    "file": "d.json",
                    "max_bytes": 4,
                    "hint": "raise the limit with --max-input-bytes BYTES",
                }),
                stdin: b"",
                calls: &[
                    &["get", "d.json", "--max-input-bytes", "4"],
                    &[
                        "set",
                        "d.json",
                        "/a",
                        "--json",
                        "2",
                        "--max-input-bytes",
                        "4",
                    ],
                    &["lint", "d.json", "--max-input-bytes", "4"],
                    &[
                        "validate",
                        "d.json",
                        "--schema",
                        "d.json",
                        "--max-input-bytes",
                        "4",
                    ],
                    &[
                        "array",
                        "--raw",
                        "--text-file",
                        "d.json",
                        "--max-input-bytes",
                        "4",
                    ],
                    &[
                        "text",
                        "find",
                        "d.json",
                        "--text",
                        "x",
                        "--max-input-bytes",
                        "4",
                    ],
                    &["skill", "validate", "d.json", "--max-input-bytes", "4"],
                ],
            },
            Fact {
                name: "stdin over the limit",
                exit: 1,
                code: "input_too_large",
                fields: json!({"source": "stdin", "max_bytes": 4}),
                stdin: b"[1,2,3]",
                calls: &[
                    &["get", "-", "--max-input-bytes", "4"],
                    &["lint", "-", "--max-input-bytes", "4"],
                    &[
                        "array",
                        "--raw",
                        "--json-file",
                        "-",
                        "--max-input-bytes",
                        "4",
                    ],
                    &["text", "find", "-", "--text", "x", "--max-input-bytes", "4"],
                ],
            },
            Fact {
                name: "not UTF-8",
                exit: 1,
                code: "input_not_utf8",
                fields: json!({"file": "latin.json", "retryable": false}),
                stdin: b"",
                calls: &[
                    &["get", "latin.json"],
                    &["set", "latin.json", "/a", "--json", "1"],
                    &["lint", "latin.json"],
                    &["array", "--raw", "--text-file", "latin.json"],
                    &["array", "--raw", "--json-file", "latin.json"],
                    &["text", "find", "latin.json", "--text", "x"],
                    &["text", "replace", "latin.json", "--old", "a", "--new", "b"],
                    &["cli", "resolve", "--spec-file", "latin.json"],
                    &["skill", "validate", "latin.json"],
                ],
            },
        ],
    );
}

#[test]
fn a_permission_that_is_missing_is_told_apart_from_a_file_that_is() {
    let dir = workspace();
    let denied = dir.path().join("denied.json");
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&denied).is_ok() {
        // The superuser reads anything.
        return;
    }
    check(
        dir.path(),
        &[Fact {
            name: "permission denied",
            exit: 1,
            code: "file_io_failed",
            fields: json!({"file": "denied.json", "reason": "permission_denied"}),
            stdin: b"",
            calls: &[
                &["get", "denied.json"],
                &["set", "denied.json", "/a", "--json", "1"],
                &["lint", "denied.json"],
                &["validate", "d.json", "--schema", "denied.json"],
                &["array", "--raw", "--text-file", "denied.json"],
                &["text", "find", "denied.json", "--text", "x"],
                &["file", "copy", "denied.json", "new.json"],
            ],
        }],
    );
}

#[test]
fn a_document_that_does_not_parse_is_one_fact() {
    let dir = workspace();
    check(
        dir.path(),
        &[
            Fact {
                name: "bad JSON",
                exit: 1,
                code: "document_parse_failed",
                fields: json!({"file": "bad.json", "line": 2, "column": 6, "retryable": false}),
                stdin: b"",
                calls: &[
                    &["get", "bad.json"],
                    &["set", "bad.json", "/a", "--json", "1"],
                    &["lint", "bad.json"],
                    &["render", "bad.json"],
                    &["validate", "bad.json", "--contract", "event"],
                    &["validate", "d.json", "--schema", "bad.json"],
                    &["array", "--raw", "--json-file", "bad.json"],
                    &["set", "d.json", "/b", "--json-file", "bad.json"],
                    &["cli", "resolve", "--spec-file", "bad.json"],
                ],
            },
            Fact {
                name: "a repeated key, on a stream",
                exit: 1,
                code: "document_parse_failed",
                fields: json!({"source": "stdin", "line": 1, "column": 8}),
                stdin: b"{\"a\":1,\"a\":2}",
                calls: &[
                    &["get", "-"],
                    &["lint", "-"],
                    &["validate", "-", "--contract", "event"],
                    &["array", "--raw", "--json-file", "-"],
                    &["cli", "resolve", "--spec-file", "-"],
                ],
            },
            Fact {
                name: "a bad line of JSON Lines",
                exit: 1,
                code: "document_parse_failed",
                fields: json!({"source": "stdin", "line": 2}),
                stdin: b"{\"a\":1}\n{\"a\":\n",
                calls: &[
                    &["get", "-", "--input-format", "jsonl"],
                    &["lint", "-", "--input-format", "jsonl"],
                    &["render", "-", "--input-format", "jsonl"],
                    &[
                        "validate",
                        "-",
                        "--contract",
                        "event",
                        "--input-format",
                        "jsonl",
                    ],
                ],
            },
            Fact {
                name: "an empty file",
                exit: 1,
                code: "document_empty",
                fields: json!({"file": "empty.json", "retryable": false}),
                stdin: b"",
                calls: &[
                    &["get", "empty.json"],
                    &["set", "empty.json", "/a", "--json", "1"],
                    &["lint", "empty.json"],
                    &["validate", "empty.json", "--contract", "event"],
                    &["validate", "d.json", "--schema", "empty.json"],
                    &["array", "--raw", "--json-file", "empty.json"],
                    &["cli", "resolve", "--spec-file", "empty.json"],
                ],
            },
        ],
    );
}

#[test]
fn what_cannot_be_changed_is_refused_alike() {
    let dir = workspace();
    check(
        dir.path(),
        &[
            Fact {
                name: "a symbolic link",
                exit: 1,
                code: "file_unsupported_operation",
                fields: json!({
                    "file": "link.json",
                    "reason": "symlink",
                    "hint": "write the real path of what the link leads to",
                }),
                stdin: b"",
                calls: &[
                    &["set", "link.json", "/a", "--json", "2"],
                    &["add", "link.json", "/list", "--json", "2"],
                    &["unset", "link.json", "/a"],
                    &["edit", "link.json", "--unset", "/a"],
                    &["text", "replace", "link.json", "--old", "a", "--new", "b"],
                    &["skill", "validate", "link.json"],
                ],
            },
            Fact {
                name: "stdin",
                exit: 2,
                code: "cli_invalid_argument_value",
                fields: json!({"hint": "pass the file to change"}),
                stdin: b"{}",
                calls: &[
                    &["set", "-", "/a", "--json", "2"],
                    &["add", "-", "/list", "--json", "2"],
                    &["unset", "-", "/a"],
                    &["edit", "-", "--unset", "/a"],
                    &["text", "replace", "-", "--old", "a", "--new", "b"],
                ],
            },
        ],
    );
    assert_eq!(
        std::fs::read(dir.path().join("d.json")).unwrap(),
        b"{\"a\":1,\"list\":[1]}"
    );
}

/// An unset variable expands to nothing, and no command takes that for a path.
#[test]
fn an_empty_path_is_a_usage_error_everywhere() {
    let dir = workspace();
    check(
        dir.path(),
        &[Fact {
            name: "an empty path",
            exit: 2,
            code: "cli_invalid_argument_value",
            fields: json!({}),
            stdin: b"",
            calls: &[
                &["get", ""],
                &["read", "--raw", ""],
                &["read", "--raw", "--to", "text", "", "/a"],
                &["query", "", "--select", "/a"],
                &["assert", "has", "", "/a"],
                &["assert", "contains", "", "--text", "x"],
                &["type", "--raw", "", "/a"],
                &["count", "--raw", ""],
                &["keys", "--raw", "--to", "lines", ""],
                &["paths", "--raw", "--to", "lines", ""],
                &["set", "", "/a", "--json", "1"],
                &["add", "", "/a", "--json", "1"],
                &["unset", "", "/a"],
                &["edit", "", "--unset", "/a"],
                &["set", "d.json", "/a", "--text-file", ""],
                &["array", "--raw", "--json-file", ""],
                &["emit", "result", "--json-file", ""],
                &["lint", ""],
                &["render", ""],
                &["validate", "", "--contract", "event"],
                &["validate", "d.json", "--schema", ""],
                &["text", "find", "", "--text", "x"],
                &["text", "find", "d.json", "--text-file", ""],
                &["text", "replace", "", "--old", "a", "--new", "b"],
                &["file", "copy", "", "new.json"],
                &["file", "copy", "d.json", ""],
                &["file", "rename", "", "new.json"],
                &["file", "rename", "d.json", ""],
                &["file", "remove", ""],
                &["file", "remove", "d.json", "--under", ""],
                &["file", "trash", ""],
                &["file", "guard", "--raw", ""],
                &["skill", "validate", ""],
                &["cli", "resolve", "--spec-file", ""],
            ],
        }],
    );
    // Empty text is a value like any other.
    let output = run(
        dir.path(),
        &[
            "text", "replace", "d.json", "--old", "\"a\":1,", "--new", "",
        ],
        b"",
    );
    assert!(output.status.success(), "{output:?}");
}

/// A value the operand's name rules out is the same usage error through every
/// channel, and is repeated by none.
#[test]
fn a_name_holds_its_value_whatever_the_channel() {
    const REGISTRY: &str = r#"{"$schema":"https://agentfirstkit.com/spec/agent-first-data/cli-spec-v3.schema.json","name":"console",
"lifecycle_output":{"kind":"raw"},"commands":[{"command_path":[],"arguments":[
 {"argument_id":"timeout_ms","syntax":{"kind":"long","name":"--timeout-ms"},"value_type":{"kind":"string"},"value_name":"MS","source":{"operand":"timeout_ms","channel":"argv"}},
 {"argument_id":"timeout_ms_env","syntax":{"kind":"long","name":"--timeout-ms-env"},"value_type":{"kind":"string"},"value_name":"VAR","source":{"operand":"timeout_ms","channel":"env"}},
 {"argument_id":"timeout_ms_file","syntax":{"kind":"long","name":"--timeout-ms-file"},"value_type":{"kind":"string"},"value_name":"PATH","source":{"operand":"timeout_ms","channel":"file"}},
 {"argument_id":"timeout_ms_fd","syntax":{"kind":"long","name":"--timeout-ms-fd"},"value_type":{"kind":"integer","range":[3,99]},"value_name":"N","source":{"operand":"timeout_ms","channel":"fd"}},
 {"argument_id":"token_secret_env","syntax":{"kind":"long","name":"--token-secret-env"},"value_type":{"kind":"string"},"value_name":"VAR","source":{"operand":"token_secret","channel":"env"}},
 {"argument_id":"token_secret_file","syntax":{"kind":"long","name":"--token-secret-file"},"value_type":{"kind":"string"},"value_name":"PATH","source":{"operand":"token_secret","channel":"file"}}],
"combinations":[{"combination_id":"run","action_id":"run",
 "optional":["timeout_ms","timeout_ms_env","timeout_ms_file","timeout_ms_fd","token_secret_env","token_secret_file"],
 "groups":[{"members":["timeout_ms","timeout_ms_env","timeout_ms_file","timeout_ms_fd"]},{"members":["token_secret_env","token_secret_file"]}],
 "output":{"kind":"raw"}}]}]}"#;
    let dir = tempfile::tempdir().unwrap();
    let resolve = |value: &str, option: &[&str]| {
        std::fs::write(dir.path().join("value"), value).unwrap();
        // The shell opens descriptor 3 on the file.
        let mut child = Command::new("bash")
            .args(["-c", "exec 3<value; exec \"$@\"", "bash"])
            .arg(env!("CARGO_BIN_EXE_afdata"))
            .args(["cli", "resolve", "--read-sources", "--spec", REGISTRY, "--"])
            .args(option)
            .current_dir(dir.path())
            .env("VALUE", value)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(value.as_bytes());
        child.wait_with_output().unwrap()
    };
    let unfit = "5s-CANARY";
    for (value, option) in [
        ("5000", &["--timeout-ms", "5000"]),
        ("5000", &["--timeout-ms-env", "VALUE"]),
        ("5000", &["--timeout-ms-file", "value"]),
        ("5000", &["--timeout-ms-file", "-"]),
        ("5000", &["--timeout-ms-fd", "3"]),
    ] {
        let output = resolve(value, option);
        assert!(output.status.success(), "{option:?}: {output:?}");
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer["kind"], "result", "{option:?}");
        assert_eq!(
            answer["result"]["values"]["timeout_ms"], value,
            "{option:?}"
        );
    }
    for (option, source) in [
        (["--timeout-ms", unfit], ""),
        (["--timeout-ms-env", "VALUE"], "env VALUE"),
        (["--timeout-ms-file", "value"], "file value"),
        (["--timeout-ms-file", "-"], "stdin"),
        (["--timeout-ms-fd", "3"], "fd 3"),
    ] {
        let output = resolve(unfit, &option);
        assert_eq!(output.status.code(), Some(1), "{option:?}: {output:?}");
        let text = String::from_utf8(output.stderr).unwrap();
        assert!(!text.contains("CANARY"), "{text}");
        let event: Value = serde_json::from_str(&text).unwrap();
        let error = &event["error"];
        assert_eq!(error["code"], "cli_invalid_argument_value", "{text}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("decimal numeric"), "{text}");
        assert_eq!(
            error["source"].as_str().unwrap_or_default(),
            source,
            "{text}"
        );
    }
    // A secret's name declares that it is one, and any text will do.
    for option in [
        ["--token-secret-env", "VALUE"],
        ["--token-secret-file", "value"],
    ] {
        assert!(resolve(unfit, &option).status.success(), "{option:?}");
    }
    // A failure to read one never shows it either.
    std::fs::write(dir.path().join("latin"), b"CANARY\xff").unwrap();
    let output = resolve(unfit, &["--token-secret-file", "latin"]);
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        text.contains("input_not_utf8") && !text.contains("CANARY"),
        "{text}"
    );
}

#[test]
fn a_skill_folder_that_cannot_be_used_fails_as_the_file_failure_it_is() {
    let dir = workspace();
    check(
        dir.path(),
        &[Fact {
            name: "a file where the skills directory must be",
            exit: 1,
            code: "file_io_failed",
            fields: json!({"reason": "not_a_directory"}),
            stdin: b"",
            calls: &[
                &["skill", "status", "--skills-dir", "d.json"],
                &["skill", "install", "--skills-dir", "d.json"],
                &["skill", "uninstall", "--skills-dir", "d.json"],
            ],
        }],
    );

    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    // The superuser reads anything.
    if std::fs::read_dir(&locked).is_err() {
        check(
            dir.path(),
            &[Fact {
                name: "a skills directory nobody may look into",
                exit: 1,
                code: "file_io_failed",
                fields: json!({"reason": "permission_denied"}),
                stdin: b"",
                calls: &[
                    &["skill", "status", "--skills-dir", "locked"],
                    &["skill", "install", "--skills-dir", "locked"],
                    &["skill", "uninstall", "--skills-dir", "locked"],
                ],
            }],
        );
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_skill_file_that_is_no_text_is_someone_elses() {
    let dir = workspace();
    let skill = dir.path().join("skills/agent-first-data");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), b"\xff").unwrap();
    check(
        dir.path(),
        &[Fact {
            name: "a skill file that is not UTF-8",
            exit: 1,
            code: "skill_refused",
            fields: json!({}),
            stdin: b"",
            calls: &[
                &["skill", "install", "--skills-dir", "skills"],
                &["skill", "uninstall", "--skills-dir", "skills"],
            ],
        }],
    );
    let status = run(
        dir.path(),
        &["skill", "status", "--skills-dir", "skills"],
        b"",
    );
    let event: Value = serde_json::from_slice(&status.stdout).unwrap();
    let target = &event["result"]["targets"][0];
    assert_eq!(target["installed"], true, "{event}");
    assert_eq!(target["managed"], false, "{event}");
    assert_eq!(target["valid"], false, "{event}");
}

#[test]
fn an_address_that_fails_is_in_fields_and_not_only_in_the_message() {
    let dir = workspace();
    let doc = br#"{"items":[{"id":"a"},{"id":"b"}],"twins":[{"id":"a"},{"id":"a"}],"s":"x","n":null,"k_secret":{"a":1}}"#;
    std::fs::write(dir.path().join("t.json"), doc).unwrap();
    std::fs::write(dir.path().join("t.env"), b"A=1\n").unwrap();
    std::fs::write(dir.path().join("t.md"), b"# T\n\n## Same\n\n## Same\n").unwrap();
    let fact = |name, exit, code, fields, calls| Fact {
        name,
        exit,
        code,
        fields,
        stdin: b"",
        calls,
    };
    check(
        dir.path(),
        &[
            fact(
                "no such member",
                1,
                "document_path_not_found",
                json!({"path": "/s2", "file": "t.json"}),
                &[
                    &["get", "t.json", "/s2"],
                    &["read", "--raw", "--to", "text", "t.json", "/s2"],
                ],
            ),
            fact(
                "no such dotenv key",
                1,
                "document_path_not_found",
                json!({"path": "/B", "file": "t.env"}),
                &[
                    &["get", "t.env", "/B"],
                    &["read", "--raw", "--to", "text", "t.env", "/B"],
                ],
            ),
            fact(
                "no member on the way",
                1,
                "document_path_not_found",
                json!({"path": "/s2", "file": "t.json"}),
                &[&["get", "t.json", "/s2/deeper"]],
            ),
            fact(
                "an index past the end",
                1,
                "document_path_not_found",
                json!({"path": "/items/9", "length": 2}),
                &[&["get", "t.json", "/items/9"]],
            ),
            fact(
                "no element by that identifier",
                1,
                "document_identity_not_found",
                json!({"path": "/items", "identifier": "z"}),
                &[&[
                    "get",
                    "t.json",
                    "/items/z",
                    "--id-at",
                    "/items",
                    "--id-field",
                    "id",
                ]],
            ),
            fact(
                "one identifier for two elements",
                1,
                "document_ambiguous_match",
                json!({"path": "/twins", "id_field": "id", "indices": [0, 1]}),
                &[&[
                    "get",
                    "t.json",
                    "/twins/a",
                    "--id-at",
                    "/twins",
                    "--id-field",
                    "id",
                ]],
            ),
            fact(
                "one word for two headings",
                1,
                "document_ambiguous_match",
                json!({"path": "/h1/0/h2", "segment": "same", "indices": [0, 1]}),
                &[&["get", "t.md", "/h1/0/h2/same", "--input-format", "markdown"]],
            ),
            fact(
                "a path through a scalar",
                1,
                "document_type_mismatch",
                json!({"path": "/s", "actual_kind": "string"}),
                &[
                    &["get", "t.json", "/s/x"],
                    &["read", "--raw", "--to", "text", "t.json", "/s/x"],
                ],
            ),
            fact(
                "a scalar has no children",
                1,
                "document_not_container",
                json!({"path": "/s", "actual_kind": "string"}),
                &[
                    &["keys", "--raw", "--to", "lines", "t.json", "/s"],
                    &["count", "--raw", "t.json", "/s"],
                ],
            ),
            fact(
                "only an array takes another element",
                1,
                "document_type_mismatch",
                json!({"path": "/s", "expected_kind": "array", "actual_kind": "string"}),
                &[
                    &["add", "t.json", "/s", "x"],
                    &[
                        "edit", "t.json", "--set", "/new", "--text", "x", "--add", "/s", "--text",
                        "x",
                    ],
                ],
            ),
            fact(
                "an object is a container and still no array",
                1,
                "document_type_mismatch",
                json!({"path": "", "expected_kind": "array", "actual_kind": "object"}),
                &[&["add", "t.json", "", "x"]],
            ),
            fact(
                "an index no array has",
                1,
                "document_invalid_path",
                json!({"path": "/items/00"}),
                &[&["get", "t.json", "/items/00"]],
            ),
            fact(
                "null where something was to be",
                1,
                "document_null_value",
                json!({"path": "/n"}),
                &[
                    &["keys", "--raw", "--to", "lines", "t.json", "/n"],
                    &["read", "--raw", "--to", "text", "t.json", "/n"],
                ],
            ),
            fact(
                "a collection is no scalar",
                1,
                "document_not_scalar",
                json!({"path": "/items", "actual_kind": "array"}),
                &[&["read", "--raw", "--to", "text", "t.json", "/items"]],
            ),
            fact(
                "a write that changes the kind",
                2,
                "document_kind_change",
                json!({"path": "/items", "actual_kind": "array"}),
                &[&["set", "t.json", "/items", "--json", "1"]],
            ),
            // The kind of a secret is not said, and neither is it in a field.
            fact(
                "a write that changes the kind of a secret",
                2,
                "document_kind_change",
                json!({"path": "/k_secret", "actual_kind": null}),
                &[&["set", "t.json", "/k_secret", "--json", "null"]],
            ),
            fact(
                "a value its name rules out",
                2,
                "document_suffix_mismatch",
                json!({"path": "/wait_ms"}),
                &[&["set", "t.json", "/wait_ms", "5s"]],
            ),
            fact(
                "a secret on argv",
                2,
                "document_secret_argv",
                json!({"path": "/pin_secret"}),
                &[&["set", "t.json", "/pin_secret", "x"]],
            ),
            fact(
                "an edit the format cannot make, among others it can",
                1,
                "document_unsupported_operation",
                json!({"path": "/B", "format": "dotenv", "operation": "set"}),
                &[
                    &["set", "t.env", "/B", "--json", "6"],
                    &[
                        "edit", "t.env", "--set", "/A", "--text", "5", "--set", "/B", "--json", "6",
                    ],
                ],
            ),
            fact(
                "a protected value read raw",
                1,
                "document_secret_redacted",
                json!({"path": "/k_secret"}),
                &[&["read", "--raw", "t.json", "/k_secret"]],
            ),
        ],
    );
}

/// Several arguments of one call can be paths, so a malformed one is named. What
/// it held is not repeated: a misplaced value may be a secret.
#[test]
fn a_malformed_path_is_a_usage_error_that_names_its_argument() {
    let dir = workspace();
    for (argument, args) in [
        ("PATH", &["read", "d.json", "canary"][..]),
        ("--within", &["query", "d.json", "--within", "canary"]),
        ("--foreign-at", &["get", "d.json", "--foreign-at", "canary"]),
        (
            "--id-at",
            &["get", "d.json", "--id-at", "canary", "--id-field", "id"],
        ),
        (
            "--unset",
            &["edit", "d.json", "--unset", "/a", "--unset", "canary"],
        ),
        ("--unset", &["edit", "d.json", "--unset", ""]),
        ("--set", &["edit", "d.json", "--set", "", "--json", "{}"]),
    ] {
        let output = run(dir.path(), args, b"");
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        let error = &event["error"];
        assert_eq!(error["code"], "cli_invalid_argument_value", "{args:?}");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(&format!("`{argument}`")), "{message}");
        assert!(!event.to_string().contains("canary"), "{event}");
    }
}

/// Either verdict on an input says which input it is about.
#[test]
fn a_verdict_names_its_input() {
    let dir = workspace();
    std::fs::write(dir.path().join("bad_ms.json"), br#"{"wait_ms":"5s"}"#).unwrap();
    std::fs::write(
        dir.path().join("log.json"),
        br#"{"kind":"log","log":{"message":"m"}}"#,
    )
    .unwrap();
    for (args, passed) in [
        (&["lint", "d.json"][..], true),
        (&["lint", "bad_ms.json"], false),
        (&["validate", "log.json", "--contract", "event"], true),
        (&["validate", "d.json", "--contract", "event"], false),
    ] {
        let output = run(dir.path(), args, b"");
        assert_eq!(output.status.success(), passed, "{args:?}: {output:?}");
        let (stream, kind) = if passed {
            (&output.stdout, "result")
        } else {
            (&output.stderr, "error")
        };
        let event: Value = serde_json::from_slice(stream).unwrap();
        assert_eq!(event[kind]["file"], args[1], "{event}");
    }
}

/// `rename` changes two locations, so a refusal says which argument it is about,
/// and what the message says of the case is in fields.
#[test]
fn a_refused_location_is_in_fields_and_not_only_in_the_message() {
    let dir = workspace();
    std::fs::create_dir(dir.path().join("in")).unwrap();
    std::fs::write(dir.path().join("out"), b"x").unwrap();
    symlink("/etc", dir.path().join("in/link")).unwrap();
    let real = std::fs::canonicalize(dir.path()).unwrap();
    let root = real.join("in").display().to_string();
    let link_target = std::fs::canonicalize("/etc").unwrap().display().to_string();
    let fact = |code, fields, calls| Fact {
        name: "a refused location",
        exit: 1,
        code,
        fields,
        stdin: b"",
        calls,
    };
    check(
        dir.path(),
        &[
            fact(
                "guard_empty_value",
                json!({"argument_id": "target", "file": null}),
                &[
                    &["file", "rename", "out", " "],
                    &["file", "copy", "out", " "],
                ],
            ),
            fact(
                "guard_empty_value",
                json!({"argument_id": "source"}),
                &[&["file", "rename", " ", "new"]],
            ),
            fact(
                "guard_trailing_newline",
                json!({"argument_id": "path"}),
                &[&["file", "guard", "--raw", "out\n"]],
            ),
            fact(
                "guard_invalid_root",
                json!({"argument_id": "under"}),
                &[&["file", "remove", "out", "--under", " "]],
            ),
            fact(
                "guard_traversal_segment",
                json!({"argument_id": "path", "file": "in/../out"}),
                &[
                    &["file", "remove", "in/../out"],
                    &["file", "guard", "--raw", "in/../out"],
                ],
            ),
            fact(
                "guard_rejected_target",
                json!({"argument_id": "source", "file": "/", "root": null}),
                &[&["file", "rename", "/", "new"]],
            ),
            fact(
                "guard_outside_containment",
                json!({"argument_id": "path", "file": "out", "root": root}),
                &[&["file", "remove", "out", "--under", "in"]],
            ),
            fact(
                "guard_symlink_escapes_containment",
                json!({"file": "in/link", "root": root, "link_target": link_target}),
                &[&["file", "guard", "--raw", "in/link", "--under", "in"]],
            ),
        ],
    );
    assert!(dir.path().join("out").exists());
}

/// One document in three formats: the kind of a value is what `type` answers,
/// whatever variant its format is read into.
#[test]
fn a_kind_has_one_name_in_every_format() {
    let dir = tempfile::tempdir().unwrap();
    for (file, text) in [
        ("k.json", "{\"whole\":3,\"part\":1.5,\"flag\":true}"),
        ("k.yaml", "whole: 3\npart: 1.5\nflag: true\n"),
        ("k.toml", "whole = 3\npart = 1.5\nflag = true\n"),
    ] {
        std::fs::write(dir.path().join(file), text).unwrap();
        for path in ["/whole", "/part", "/flag"] {
            let kind = run(dir.path(), &["type", "--raw", file, path], b"");
            let error = run(dir.path(), &["count", "--raw", file, path], b"");
            let event: Value = serde_json::from_slice(&error.stderr).unwrap();
            assert_eq!(
                event["error"]["actual_kind"].as_str().unwrap().as_bytes(),
                kind.stdout,
                "{file} {path}: {event}"
            );
        }
    }
}

#[test]
fn a_schema_that_cannot_be_used_says_where() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("d.json"), b"1").unwrap();
    std::fs::write(
        dir.path().join("s.json"),
        br#"{"properties":{"a":{"minimum":"CANARY"}}}"#,
    )
    .unwrap();
    check(
        dir.path(),
        &[Fact {
            name: "a schema that breaks its own rules",
            exit: 1,
            code: "schema_definition_invalid",
            fields: json!({
                "file": "s.json",
                "path": "/properties/a/minimum",
                "message": "Invalid schema definition: does not satisfy the type constraint",
            }),
            stdin: b"",
            calls: &[&["validate", "d.json", "--schema", "s.json"]],
        }],
    );
}

/// INPUT may be a directory, so both verdicts name the file they are about.
#[test]
fn a_judged_skill_is_named_like_any_other_input() {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("good", "---\nname: good\ndescription: Use it.\n---\n"),
        ("bad", "no front matter\n"),
    ] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
        std::fs::write(dir.path().join(name).join("SKILL.md"), text).unwrap();
    }
    check(
        dir.path(),
        &[Fact {
            name: "an invalid skill",
            exit: 1,
            code: "skill_invalid",
            fields: json!({"file": "bad/SKILL.md"}),
            stdin: b"",
            calls: &[&["skill", "validate", "bad"]],
        }],
    );
    let result = |args: &[&str], stdin: &[u8]| -> Value {
        let output = run(dir.path(), args, stdin);
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"].take()
    };
    let named = result(&["skill", "validate", "good"], b"");
    assert_eq!(named["file"], "good/SKILL.md", "{named}");
    let piped = b"---\nname: good\ndescription: Use it.\n---\n";
    let piped = result(&["skill", "validate", "-"], piped);
    assert_eq!(piped["source"], "stdin", "{piped}");
    assert_eq!(piped["file"], Value::Null, "{piped}");
}

/// A word nobody registered is not repeated, because it may be a secret. Which
/// one it was is said by its place.
#[test]
fn an_unregistered_word_is_named_by_its_position() {
    let dir = workspace();
    for (args, code, position) in [
        (&["canary"][..], "cli_unknown_command", 1),
        (&["file", "canary"], "cli_unknown_command", 2),
        (
            &["get", "d.json", "/a", "--canary=1"],
            "cli_unknown_argument",
            4,
        ),
        (&["get", "d.json", "-canary"], "cli_unknown_argument", 3),
        (
            &["get", "d.json", "--", "/a", "canary"],
            "cli_unexpected_positional",
            5,
        ),
        (
            &["get", "d.json", "--max-input-bytes", "canary"],
            "cli_invalid_argument_value",
            4,
        ),
        (
            &["get", "d.json", "--max-input-bytes=canary"],
            "cli_invalid_argument_value",
            3,
        ),
    ] {
        let output = run(dir.path(), args, b"");
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(event["error"]["code"], code, "{event}");
        assert_eq!(event["error"]["argument_position"], position, "{event}");
        assert!(!event.to_string().contains("canary"), "{event}");
    }
}

/// What a file command suggests is something that works.
#[test]
fn a_file_hint_leads_somewhere() {
    let dir = workspace();
    for name in ["tree", "taken"] {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    std::fs::write(dir.path().join("one"), "1").unwrap();
    std::fs::write(dir.path().join("two"), "2").unwrap();
    for (args, hint) in [
        (&["file", "copy", "one", "two"][..], "Inspect DST"),
        // A directory replaces nothing, so --replace is no answer.
        (&["file", "copy", "tree", "two"], "Inspect DST"),
        (&["file", "rename", "tree", "two"], "Inspect DST"),
        (
            &["file", "rename", "tree", "two", "--replace"],
            "Inspect DST",
        ),
        (&["file", "copy", "one", "taken"], "DIRECTORY/NAME"),
        (
            &["file", "copy", "one", "taken", "--replace"],
            "DIRECTORY/NAME",
        ),
    ] {
        let output = run(dir.path(), args, b"");
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        let given = event["error"]["hint"].as_str().unwrap();
        assert!(given.contains(hint), "{args:?}: {event}");
        assert_eq!(
            given.contains("--replace"),
            hint == "--replace",
            "{args:?}: {event}"
        );
    }
}

/// Either place can refuse a rename, so the error names both.
#[cfg(unix)]
#[test]
fn a_refused_rename_names_both_places() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = workspace();
    let closed = dir.path().join("closed");
    std::fs::create_dir(&closed).unwrap();
    std::fs::write(closed.join("a"), "1").unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root is refused nothing.
    let refuses = std::fs::write(closed.join("probe"), "").is_err();
    let output = run(dir.path(), &["file", "rename", "closed/a", "b"], b"");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !refuses {
        assert!(output.status.success());
        return;
    }
    let event: Value = serde_json::from_slice(&output.stderr).unwrap();
    let error = &event["error"];
    assert_eq!(error["code"], "file_io_failed", "{event}");
    assert_eq!(error["reason"], "permission_denied", "{event}");
    assert!(error["file"].as_str().unwrap().ends_with("closed/a"));
    assert!(error["target_path"].as_str().unwrap().ends_with("/b"));
}

/// What is missing is every way to complete the call, not the first one.
#[test]
fn a_missing_choice_lists_every_way_to_complete_it() {
    let dir = workspace();
    for (args, message) in [
        (
            &["edit", "d.json"][..],
            "one of --set, --replace-at, --add, --unset is required",
        ),
        (
            &["edit", "d.json", "--replace"],
            "one of --set, --replace-at, --add is required",
        ),
        (
            &["object", "--raw", "--field", "a"],
            "each --field must be followed",
        ),
        (&["text", "replace", "t.txt"], "one of --old,"),
        (&["set", "d.json"], "missing required PATH"),
    ] {
        let output = run(dir.path(), args, b"");
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        let given = event["error"]["message"].as_str().unwrap();
        assert!(given.starts_with(message), "{args:?}: {event}");
    }
}

/// A registry written on the command line is judged there; one read from a file
/// is a document that does not parse.
#[test]
fn a_registry_that_is_not_json_is_a_usage_error_only_on_argv() {
    let dir = workspace();
    std::fs::write(dir.path().join("spec.json"), "{").unwrap();
    for (option, value, code, exit_code) in [
        ("--spec", "{", "cli_invalid_argument_value", 1),
        ("--spec-file", "spec.json", "document_parse_failed", 1),
    ] {
        let output = run(dir.path(), &["cli", "resolve", option, value, "--"], b"");
        assert_eq!(output.status.code(), Some(exit_code), "{option}");
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(event["error"]["code"], code, "{event}");
    }
}

/// The remedy for a missing command is the list of commands, not of arguments.
#[test]
fn a_missing_command_points_at_the_commands() {
    let dir = workspace();
    for (args, path) in [(&[][..], "afdata"), (&["file"], "afdata file")] {
        let output = run(dir.path(), args, b"");
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        let error = &event["error"];
        assert_eq!(error["message"], "a subcommand is required");
        assert_eq!(
            error["hint"],
            format!("run `{path} --help` to list its commands")
        );
    }
}
