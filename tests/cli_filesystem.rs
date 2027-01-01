//! What the CLI does at the edges of the filesystem and of its streams: links,
//! special files, permissions, concurrent writers, a commit that cannot be
//! confirmed, and input that stops early.

#![cfg(all(
    unix,
    feature = "cli",
    feature = "toml",
    feature = "yaml",
    feature = "plist",
    feature = "skill"
))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_afdata"));
    command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// The output of a child that must not block.
fn finished(mut child: Child, context: &str) -> Output {
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("{context}: blocked");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

fn run(dir: &Path, args: &[&str]) -> Output {
    finished(command(dir, args).spawn().unwrap(), &args.join(" "))
}

fn fed(dir: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = command(dir, args).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    finished(child, &args.join(" "))
}

fn event(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|_| panic!("{output:?}"))
}

fn refused(output: &Output, code: &str, context: &str) {
    assert!(output.stdout.is_empty(), "{context}: {output:?}");
    assert_eq!(event(output)["error"]["code"], code, "{context}");
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn set_mode(path: &Path, bits: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
}

const DOC: &str = "{\"a\":1,\"list\":[1]}";

const EDITS: &[&[&str]] = &[
    &["set", "PATH", "/a", "--json", "2"],
    &["add", "PATH", "/list", "--json", "2"],
    &["unset", "PATH", "/a"],
];

fn on<'a>(edit: &[&'a str], path: &'a str) -> Vec<&'a str> {
    edit.iter()
        .map(|&arg| if arg == "PATH" { path } else { arg })
        .collect()
}

#[test]
fn a_symlink_is_read_through_and_never_edited() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("real.json"), DOC).unwrap();
    symlink("real.json", dir.path().join("link.json")).unwrap();
    assert_eq!(
        run(
            dir.path(),
            &["read", "--raw", "--to", "text", "link.json", "/a"]
        )
        .stdout,
        b"1"
    );
    for edit in EDITS {
        let output = run(dir.path(), &on(edit, "link.json"));
        refused(&output, "file_unsupported_operation", edit[0]);
    }
    assert!(dir.path().join("link.json").is_symlink());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("real.json")).unwrap(),
        DOC
    );
    assert_eq!(names(dir.path()), ["link.json", "real.json"]);
}

#[test]
fn special_files_are_refused_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("d.json"), DOC).unwrap();
    let fifo = std::ffi::CString::new(dir.path().join("f.json").as_os_str().as_bytes()).unwrap();
    // SAFETY: the CString lives through the call and names this test's path.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    for special in ["f.json", "/dev/zero", "/dev/null"] {
        for args in [
            &["read", "--raw", special, "--input-format", "json"][..],
            &["array", "--raw", "--text-file", special],
            &["array", "--raw", "--json-file", special],
            &["set", "d.json", "/a", "--json-file", special],
            &["validate", "d.json", "--schema", special],
            &["lint", special],
            &["render", special],
        ] {
            let output = run(dir.path(), args);
            assert!(!output.status.success(), "{args:?}: {output:?}");
            assert!(
                !output.stdout.windows(4).any(|part| part == b"\"ok\""),
                "{args:?}: {output:?}"
            );
        }
        for edit in EDITS {
            let output = run(dir.path(), &on(edit, special));
            assert_eq!(output.status.code(), Some(1), "{special}: {output:?}");
            assert!(output.stdout.is_empty(), "{special}: {output:?}");
        }
    }
    assert_eq!(names(dir.path()), ["d.json", "f.json"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("d.json")).unwrap(),
        DOC
    );
}

#[test]
fn a_refused_encoding_touches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.json");
    std::fs::write(&path, "{\"a\":null}").unwrap();
    set_mode(&path, 0o640);
    let before = std::fs::metadata(&path).unwrap();
    let output = run(dir.path(), &["read", "--raw", "d.json", "--to", "toml"]);
    refused(&output, "document_unrepresentable", "read --to toml");
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":null}");
    assert_eq!(
        (after.ino(), after.mode(), after.mtime_nsec()),
        (before.ino(), before.mode(), before.mtime_nsec())
    );
    assert_eq!(names(dir.path()), ["d.json"]);
}

/// Permission bits follow the replaced file; whether it may be replaced is the
/// directory's decision.
#[test]
fn permissions_decide_what_an_edit_can_do() {
    // SAFETY: `geteuid` has no preconditions.
    let root = unsafe { libc::geteuid() } == 0;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.json");
    std::fs::write(&path, DOC).unwrap();

    set_mode(&path, 0o400);
    let output = run(dir.path(), &["set", "d.json", "/a", "--json", "2"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(mode(&path), 0o400);

    set_mode(&path, 0o600);
    std::fs::write(&path, DOC).unwrap();
    set_mode(dir.path(), 0o500);
    let denied = run(dir.path(), &["set", "d.json", "/a", "--json", "2"]);
    set_mode(dir.path(), 0o700);
    set_mode(&path, 0o000);
    let unreadable = run(dir.path(), &["set", "d.json", "/a", "--json", "2"]);
    set_mode(&path, 0o600);
    // Root ignores permission bits, so only an ordinary user sees refusals.
    if !root {
        refused(&denied, "file_io_failed", "read-only directory");
        refused(&unreadable, "file_io_failed", "unreadable file");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DOC);
    }
    assert_eq!(names(dir.path()), ["d.json"]);
}

/// A directory that can be written and searched but not read lets the rename
/// happen and then refuses to be synchronized.
#[test]
fn a_commit_that_cannot_be_confirmed_is_not_reported_as_unwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.json");
    std::fs::write(&path, DOC).unwrap();
    set_mode(dir.path(), 0o300);
    let readable = std::fs::read_dir(dir.path()).is_ok();
    let output = run(dir.path(), &["set", "d.json", "/a", "--json", "2"]);
    set_mode(dir.path(), 0o700);
    // SAFETY: `geteuid` has no preconditions.
    if readable {
        assert_eq!(unsafe { libc::geteuid() }, 0, "only root reads mode 0300");
        return;
    }
    refused(&output, "file_commit_uncertain", "set");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\"a\":2,\"list\":[1]}"
    );
    assert_eq!(names(dir.path()), ["d.json"]);
}

/// Writers that race may lose each other's change; none can tear the file or
/// leave a temporary behind.
#[test]
fn concurrent_writers_leave_one_complete_document() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("d.json");
    std::fs::write(&path, "{\"list\":[]}").unwrap();
    let mut writers: Vec<Child> = (0..24)
        .map(|_| {
            command(dir.path(), &["add", "d.json", "/list", "--json", "1"])
                .spawn()
                .unwrap()
        })
        .collect();
    while writers
        .iter_mut()
        .any(|writer| writer.try_wait().unwrap().is_none())
    {
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).expect("a reader sees a whole file");
    }
    for writer in writers {
        let output = writer.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let text = std::fs::read_to_string(&path).unwrap();
    let document: serde_json::Value = serde_json::from_str(&text).unwrap();
    let length = document["list"].as_array().unwrap().len();
    assert!((1..=24).contains(&length), "{text}");
    assert_eq!(names(dir.path()), ["d.json"]);
}

#[test]
fn input_that_is_not_utf8_is_refused_on_every_channel() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bad"), [b'"', 0xff, b'"']).unwrap();
    std::fs::write(dir.path().join("d.json"), "{\"k_secret\":\"old\"}").unwrap();
    for args in [
        &["array", "--raw", "--text-file", "bad"][..],
        &["array", "--raw", "--json-file", "bad"],
        &["read", "--raw", "bad", "--input-format", "json"],
    ] {
        let output = run(dir.path(), args);
        refused(&output, "input_not_utf8", args[0]);
    }
    let output = fed(dir.path(), &["array", "--raw", "--text-file", "-"], &[0xff]);
    refused(&output, "input_not_utf8", "stdin");
    let output = command(
        dir.path(),
        &["set", "d.json", "/k_secret", "--text-env", "V"],
    )
    .env("V", std::ffi::OsStr::from_bytes(&[0xff]))
    .output()
    .unwrap();
    refused(&output, "input_not_utf8", "environment");
}

#[test]
fn a_yaml_alias_bomb_is_refused() {
    let mut bomb = String::from("a: &a [x,x,x,x,x,x,x,x,x]\n");
    for (previous, name) in ('a'..'i').zip('b'..='i') {
        let aliases = vec![format!("*{previous}"); 9].join(",");
        bomb.push_str(&format!("{name}: &{name} [{aliases}]\n"));
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("bomb.yaml"), bomb).unwrap();
    let output = run(dir.path(), &["count", "--raw", "bomb.yaml"]);
    refused(&output, "document_parse_failed", "count");
}

/// What a source format holds that the value model does not: each becomes a
/// string, and re-encoding does not bring the type back.
#[test]
fn source_types_project_to_strings_in_every_encoding() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("p.plist"),
        "<plist><dict><key>at</key><date>2026-01-02T03:04:05Z</date>\
         <key>blob</key><data>AAH/</data></dict></plist>",
    )
    .unwrap();
    std::fs::write(dir.path().join("t.toml"), "at = 2026-01-02T03:04:05Z\n").unwrap();
    std::fs::write(dir.path().join("y.yaml"), "1: a\ntrue: b\n").unwrap();
    for (args, expected) in [
        (
            &["read", "--raw", "p.plist"][..],
            "{\"at\":\"2026-01-02T03:04:05Z\",\"blob\":\"AAH/\"}\n",
        ),
        (
            &["read", "--raw", "p.plist", "--to", "yaml"],
            "at: \"2026-01-02T03:04:05Z\"\nblob: AAH/\n",
        ),
        (
            &["read", "--raw", "p.plist", "--to", "toml"],
            "at = \"2026-01-02T03:04:05Z\"\nblob = \"AAH/\"\n",
        ),
        (
            &["read", "--raw", "t.toml", "--to", "toml"],
            "at = \"2026-01-02T03:04:05Z\"\n",
        ),
        (
            &["read", "--raw", "y.yaml"],
            "{\"1\":\"a\",\"true\":\"b\"}\n",
        ),
    ] {
        let output = run(dir.path(), args);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{args:?}: {output:?}"
        );
    }
}

#[test]
fn a_schema_never_reaches_the_network() {
    let dir = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    std::fs::write(
        dir.path().join("s.json"),
        format!("{{\"$ref\":\"http://{address}/schema.json\"}}"),
    )
    .unwrap();
    std::fs::write(dir.path().join("d.json"), "1").unwrap();
    let output = run(dir.path(), &["validate", "d.json", "--schema", "s.json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("schema_definition_invalid"),
        "{output:?}"
    );
    assert!(listener.accept().is_err(), "the reference was fetched");
}

#[test]
fn a_stream_that_is_broken_or_cut_short_renders_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for (input, code) in [
        ("{\"a\":1}\nnot json\n", "document_parse_failed"),
        ("{\"a\":1}\n{\"a\":", "document_parse_failed"),
    ] {
        for command in ["render", "validate"] {
            let mut args = vec![command, "-", "--input-format", "jsonl"];
            if command == "validate" {
                args.extend(["--contract", "event-stream"]);
            }
            let output = fed(dir.path(), &args, input.as_bytes());
            refused(&output, code, command);
        }
    }
    let after_terminal = "{\"kind\":\"result\",\"result\":1,\"trace\":{}}\n\
                          {\"kind\":\"result\",\"result\":2,\"trace\":{}}\n";
    let args = [
        "validate",
        "-",
        "--contract",
        "event-stream",
        "--input-format",
        "jsonl",
    ];
    let output = fed(dir.path(), &args, after_terminal.as_bytes());
    refused(&output, "validation_failed", "after the terminal event");
}

#[test]
fn a_stream_without_records_is_empty_and_only_a_contract_can_miss_one() {
    let dir = tempfile::tempdir().unwrap();
    let jsonl = ["-", "--input-format", "jsonl"];
    for input in [&b""[..], b"\n \n"] {
        let rendered = fed(dir.path(), &[&["render"], &jsonl[..]].concat(), input);
        assert!(rendered.status.success(), "{rendered:?}");
        assert!(rendered.stdout.is_empty(), "{rendered:?}");
        let counted = fed(
            dir.path(),
            &[&["count", "--raw"], &jsonl[..]].concat(),
            input,
        );
        assert_eq!(counted.stdout, b"0");
        for check in [&["lint"][..], &["validate", "--contract", "event"]] {
            let checked = fed(dir.path(), &[check, &jsonl[..]].concat(), input);
            assert!(checked.status.success(), "{check:?}: {checked:?}");
        }
        let stream = ["validate", "--contract", "event-stream"];
        let output = fed(dir.path(), &[&stream[..], &jsonl].concat(), input);
        refused(&output, "validation_failed", "no terminal event");
        assert_eq!(
            event(&output)["error"]["violations"][0]["rule_id"],
            "stream_missing_terminal"
        );
        // One document is not a stream: nothing at all is no JSON value.
        let output = fed(dir.path(), &["lint", "-"], input);
        let code = if input.is_empty() {
            "document_empty"
        } else {
            "document_parse_failed"
        };
        refused(&output, code, "no document");
    }
}

#[test]
fn a_command_cancelled_while_reading_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("d.json"), DOC).unwrap();
    for args in [
        &["render", "-"][..],
        &["set", "d.json", "/a", "--json-file", "-"],
    ] {
        let mut child = command(dir.path(), args)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(b"2").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        child.kill().unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.signal().is_some(), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("d.json")).unwrap(),
        DOC
    );
    assert_eq!(names(dir.path()), ["d.json"]);
}
