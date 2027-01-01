//! `afdata test` and `afdata assert`: what 0, 1 and 2 mean, and that `--not`
//! never turns "could not be judged" into an answer.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{Value, json};
use std::io::Write as _;
use std::process::{Command, Output, Stdio};

struct Dir(tempfile::TempDir);

impl Dir {
    fn new(files: &[(&str, &[u8])]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in files {
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        Self(dir)
    }

    fn run(&self, args: &[&str], stdin: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_afdata"))
            .args(args)
            .current_dir(self.0.path())
            .env("WANTED", "hunter2-canary")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let bytes = stdin.to_vec();
        let writer = std::thread::spawn(move || input.write_all(&bytes));
        let output = child.wait_with_output().unwrap();
        let _ = writer.join().unwrap();
        output
    }

    /// The answer of `question` from `bool` and from `assert`, checked to be
    /// the same one, reported by each in its own way.
    fn ask(&self, question: &[&str], stdin: &[u8]) -> (i32, Value) {
        let test = self.run(&[&["bool"], question].concat(), stdin);
        let assertion = self.run(&[&["assert"], question].concat(), stdin);
        let error = |o: &Output| -> Value {
            assert_eq!(o.status.code(), Some(1));
            assert!(o.stdout.is_empty());
            serde_json::from_slice::<Value>(&o.stderr).unwrap()["error"].clone()
        };
        if !test.status.success() {
            let e = error(&test);
            assert_eq!(e["code"], error(&assertion)["code"]);
            return (2, e);
        }
        let matched = serde_json::from_slice::<Value>(&test.stdout).unwrap()["result"]["matched"]
            .as_bool()
            .unwrap();
        assert!(test.stderr.is_empty());
        if matched {
            assert!(assertion.status.success());
            (0, Value::Null)
        } else {
            let e = error(&assertion);
            assert_eq!(e["code"], "assertion_failed");
            assert_eq!(e["retryable"], false);
            (1, e)
        }
    }

    /// `question` answers `code`, and its negation the opposite.
    fn answers(&self, question: &[&str], stdin: &[u8], code: i32) {
        assert_eq!(self.ask(question, stdin).0, code, "{question:?}");
        let negated = [question, &["--not"]].concat();
        assert_eq!(self.ask(&negated, stdin).0, 1 - code, "{negated:?}");
    }

    /// `question` cannot be judged, negated or not.
    fn unjudged(&self, question: &[&str], stdin: &[u8], code: &str) {
        for question in [question.to_vec(), [question, &["--not"]].concat()] {
            let (exit, error) = self.ask(&question, stdin);
            assert_eq!(exit, 2, "{question:?}: {error}");
            assert_eq!(error["code"], code, "{question:?}: {error}");
        }
    }
}

const DOC: &[u8] = br#"{"s":"v","n":8080,"t":true,"z":null,"o":{"k":1,"j":[1,2]},
"rows":[{"id":"a","port":80},{"id":"b"},{"id":"c","port":null}],"deep":[{"x":1},2],
"pin_secret":"hunter2-canary","off_secret":null,
"home_url":"https://u:canary@h/","keys":[{"api_secret":"canary"}]}"#;

#[test]
fn nothing_that_could_not_be_judged_is_an_answer() {
    let dir = Dir::new(&[
        ("d.json", DOC),
        ("empty.json", b""),
        ("bad.json", b"{broken"),
        ("bad.toml", b"a ="),
        ("latin.json", b"a\xffb"),
        ("unnamed", b"{}"),
    ]);
    std::fs::create_dir(dir.0.path().join("dir.json")).unwrap();
    for (file, text, document) in [
        ("absent.json", Some("file_io_failed"), "file_io_failed"),
        (
            "dir.json",
            Some("file_unsupported_operation"),
            "file_unsupported_operation",
        ),
        ("latin.json", Some("input_not_utf8"), "input_not_utf8"),
        ("empty.json", None, "document_empty"),
        ("bad.json", None, "document_parse_failed"),
        ("bad.toml", None, "document_parse_failed"),
        ("unnamed", None, "document_format_unknown"),
    ] {
        if let Some(code) = text {
            dir.unjudged(&["contains", file, "--text", "x"], b"", code);
            dir.unjudged(&["has-line", file, "--text", "x"], b"", code);
        }
        dir.unjudged(&["has", file, "/a"], b"", document);
        dir.unjudged(&["equals", file, "/a", "--equals-json", "1"], b"", document);
    }
    for question in [
        &["contains", "d.json", "--text", "x"][..],
        &["has-line", "d.json", "--text", "x"],
        &["has", "d.json", "/s"],
        &["equals", "d.json", "/s", "--equals-text", "v"],
    ] {
        let limited = [question, &["--max-input-bytes", "4"]].concat();
        dir.unjudged(&limited, b"", "input_too_large");
    }
    dir.unjudged(
        &["contains", "d.json", "--text-file", "absent"],
        b"",
        "file_io_failed",
    );
    dir.unjudged(
        &["equals", "d.json", "/s", "--equals-json", "{"],
        b"",
        "cli_invalid_argument_value",
    );
}

#[test]
fn text_is_found_literally_anywhere_or_as_a_whole_line() {
    let dir = Dir::new(&[]);
    const TEXT: &[u8] = b"a.b\r\naxb a.b\n--x\n";
    dir.answers(&["contains", "-", "--text", "a.b"], TEXT, 0);
    dir.answers(&["contains", "-", "--text", "a.c"], TEXT, 1);
    dir.answers(&["contains", "-", "--text", "b\r\na"], TEXT, 0);
    dir.answers(&["has-line", "-", "--text", "a.b"], TEXT, 0);
    dir.answers(&["has-line", "-", "--text=--x"], TEXT, 0);
    dir.answers(&["has-line", "-", "--text", "axb"], TEXT, 1);
    // What `<<<""` sends holds no line anybody can ask about.
    dir.answers(&["has-line", "-", "--text", "x"], b"\n", 1);

    for (verb, count, code) in [
        ("contains", "2", 0),
        ("contains", "1", 1),
        ("has-line", "1", 0),
        ("has-line", "0", 1),
    ] {
        let question = [verb, "-", "--text", "a.b", "--count", count];
        assert_eq!(dir.ask(&question, TEXT).0, code, "{question:?}");
    }
    let (_, error) = dir.ask(&["contains", "-", "--text", "zq", "--count", "3"], TEXT);
    assert_eq!(
        (&error["actual_count"], &error["expected_count"]),
        (&json!(0), &json!(3))
    );
    assert_eq!(error["predicate"], "contains");
    assert_eq!(error["source"], "stdin");
    assert_eq!(error["negated"], false);
    assert!(!error.to_string().contains("zq"), "{error}");
}

#[test]
fn a_text_nothing_could_match_is_refused_rather_than_absent() {
    let dir = Dir::new(&[("line", b"a\n"), ("empty", b"")]);
    for verb in ["contains", "has-line"] {
        dir.unjudged(
            &[verb, "-", "--text", ""],
            b"a\n",
            "cli_invalid_argument_value",
        );
        dir.unjudged(
            &[verb, "-", "--text-file", "empty"],
            b"a\n",
            "text_empty_search",
        );
        dir.unjudged(
            &[verb, "-", "--text-file", "-"],
            b"a\n",
            "cli_invalid_argument_value",
        );
    }
    for line in ["a\n", "a\r", "a\nb"] {
        dir.unjudged(
            &["has-line", "-", "--text", line],
            b"a\n",
            "cli_invalid_argument_value",
        );
    }
    dir.unjudged(
        &["has-line", "-", "--text-file", "line"],
        b"a\n",
        "text_invalid_line",
    );
    let (exit, error) = dir.ask(
        &["contains", "-", "--text", "a", "--not", "--count", "1"],
        b"a",
    );
    assert_eq!(exit, 2);
    assert_eq!(error["code"], "cli_unregistered_combination");
}

/// The producer of a pipeline must be able to write all it has.
#[test]
fn a_pipe_is_read_to_its_end_after_the_answer_is_known() {
    let text = format!("needle\n{}", "x\n".repeat(1 << 19));
    for verb in ["contains", "has-line"] {
        for text_after in [false, true] {
            let mut child = Command::new(env!("CARGO_BIN_EXE_afdata"))
                .args(["bool", verb, "-", "--text", "needle"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            input.write_all(text.as_bytes()).unwrap();
            if text_after {
                input.write_all(b"tail").unwrap();
            }
            drop(input);
            assert_eq!(child.wait().unwrap().code(), Some(0));
        }
    }
}

#[test]
fn has_tells_absence_from_a_path_that_cannot_be_asked_about() {
    let dir = Dir::new(&[]);
    for path in [
        "",
        "/s",
        "/o/k",
        "/z",
        "/rows/0",
        "/pin_secret",
        "/off_secret",
    ] {
        dir.answers(&["has", "-", path], DOC, 0);
    }
    for path in ["/gone", "/gone/child", "/rows/9", "/gone_secret"] {
        dir.answers(&["has", "-", path], DOC, 1);
    }
    for path in ["/s/child", "/z/child"] {
        dir.unjudged(&["has", "-", path], DOC, "document_type_mismatch");
    }
    // A name beneath a secret is refused alike, there or not.
    for path in ["/keys/0/api_secret/x", "/pin_secret/x"] {
        dir.unjudged(&["has", "-", path], DOC, "document_secret_redacted");
    }
    dir.unjudged(&["has", "-", "s"], DOC, "cli_invalid_argument_value");
}

#[test]
fn equality_is_of_typed_values() {
    let dir = Dir::new(&[]);
    for (path, option, value, code) in [
        ("/n", "--json", "8080", 0),
        ("/n", "--json", "8080.0", 0),
        ("/n", "--json", "\"8080\"", 2),
        ("/n", "--text", "8080", 2),
        ("/t", "--json", "true", 0),
        ("/t", "--text", "true", 2),
        ("/s", "--text", "v", 0),
        ("/z", "--json", "null", 0),
        ("/o", "--json", r#"{"j":[1,2],"k":1.0}"#, 0),
        ("/o", "--json", r#"{"j":[2,1],"k":1}"#, 1),
    ] {
        let q = [
            "equals",
            "-",
            path,
            if option == "--json" {
                "--equals-json"
            } else {
                "--equals-text"
            },
            value,
        ];
        if code == 2 {
            dir.unjudged(&q, DOC, "document_type_mismatch");
        } else {
            dir.answers(&q, DOC, code);
        }
    }
    let (_, error) = dir.ask(&["equals", "-", "/n", "--equals-text", "8080"], DOC);
    assert_eq!(error["expected_kind"], "string");
    assert_eq!(error["actual_kind"], "number");
    assert_eq!(error["path"], "/n");
    // A misspelled path must not pass as "not equal".
    dir.unjudged(
        &["equals", "-", "/sevrer", "--equals-json", "1"],
        DOC,
        "document_path_not_found",
    );
}

#[test]
fn each_asks_every_child() {
    let dir = Dir::new(&[]);
    dir.answers(&["has", "-", "/port", "--any", "/rows"], DOC, 0);
    dir.answers(&["has", "-", "/gone", "--any", "/rows"], DOC, 1);
    dir.unjudged(
        &[
            "equals",
            "-",
            "/port",
            "--any",
            "/rows",
            "--equals-json",
            "80",
        ],
        DOC,
        "document_path_not_found",
    );
    dir.answers(
        &["equals", "-", "--any", "/o/j", "--equals-json", "2"],
        DOC,
        0,
    );
    for (parent, code) in [
        ("/gone", "document_path_not_found"),
        ("/s", "document_not_container"),
        ("/z", "document_null_value"),
        // The first child answers yes, and the second is still at fault.
        ("/deep", "document_type_mismatch"),
    ] {
        dir.unjudged(&["has", "-", "/x", "--any", parent], DOC, code);
        dir.unjudged(
            &["equals", "-", "/x", "--any", parent, "--equals-json", "1"],
            DOC,
            code,
        );
    }
    dir.unjudged(
        &[
            "equals",
            "-",
            "/api_secret",
            "--any",
            "/keys",
            "--equals-text",
            "x",
        ],
        DOC,
        "document_secret_redacted",
    );

    // JSONL rows are ordinary documents.
    const EVENTS: &[u8] = b"{\"kind\":\"error\",\"error\":{\"code\":\"x\"}}\n";
    let coded = |code| {
        [
            "equals",
            "-",
            "/error/code",
            "--any",
            "",
            "--input-format",
            "jsonl",
            "--equals-text",
            code,
        ]
    };
    dir.answers(&coded("x"), EVENTS, 0);
    dir.answers(&coded("y"), EVENTS, 1);
    let (_, error) = dir.ask(&coded("y"), EVENTS);
    assert_eq!(
        (&error["any"], &error["path"]),
        (&json!(""), &json!("/error/code"))
    );
}

#[test]
fn a_secret_is_never_confirmed_by_guessing() {
    let dir = Dir::new(&[]);
    for path in ["/pin_secret", "/home_url", "/keys", ""] {
        dir.unjudged(
            &["equals", "-", path, "--equals-text", "guess"],
            DOC,
            "document_secret_redacted",
        );
    }
    let named = [
        "equals",
        "-",
        "/s",
        "--equals-text",
        "v",
        "--secret-name",
        "s",
    ];
    dir.unjudged(&named, DOC, "document_secret_redacted");
    dir.unjudged(
        &[
            "equals",
            "-",
            "/pin_secret",
            "--equals-text",
            "guess",
            "--reveal-secret",
        ],
        DOC,
        "cli_unknown_argument",
    );
    // Unset, there is nothing to protect.
    dir.answers(
        &["equals", "-", "/off_secret", "--equals-json", "null"],
        DOC,
        0,
    );
    let (_, error) = dir.ask(
        &[
            "equals",
            "-",
            "/pin_secret",
            "--equals-text",
            "guess",
            "--not",
        ],
        DOC,
    );
    assert!(!error.to_string().contains("canary"), "{error}");
}

#[test]
fn same_bytes_streams_large_files_and_honors_explicit_limit() {
    let dir = Dir::new(&[]);
    let mut payload = vec![b'a'; 10 * 1024 * 1024];
    std::fs::write(dir.0.path().join("left.bin"), &payload).unwrap();
    std::fs::write(dir.0.path().join("right.bin"), &payload).unwrap();
    // Two 10 MiB files total 20 MiB (> 16 MiB) and must compare cleanly.
    dir.answers(&["same-bytes", "left.bin", "right.bin"], b"", 0);

    // Differ only at the final byte.
    *payload.last_mut().unwrap() = b'b';
    std::fs::write(dir.0.path().join("diff.bin"), &payload).unwrap();
    dir.answers(&["same-bytes", "left.bin", "diff.bin"], b"", 1);

    // Stdin streaming comparison.
    let small = vec![b'q'; 128 * 1024];
    std::fs::write(dir.0.path().join("small.bin"), &small).unwrap();
    dir.answers(&["same-bytes", "-", "small.bin"], &small, 0);
    dir.answers(&["same-bytes", "-", "small.bin"], b"different", 1);

    // Explicit --max-input-bytes still caps total bytes read.
    dir.unjudged(
        &[
            "same-bytes",
            "small.bin",
            "small.bin",
            "--max-input-bytes",
            "8",
        ],
        b"",
        "input_too_large",
    );
}
