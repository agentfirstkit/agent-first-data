#![cfg(all(feature = "cli", feature = "file", feature = "schema-validate"))]

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn afdata() -> &'static str {
    env!("CARGO_BIN_EXE_afdata")
}

fn run_json(args: &[&str]) -> Value {
    let out = Command::new(afdata())
        .args(args)
        .output()
        .expect("run afdata");
    assert!(
        out.status.success(),
        "afdata {:?} failed: stderr={}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid json stdout")
}

fn run_raw(args: &[&str]) -> String {
    let out = Command::new(afdata())
        .args(args)
        .output()
        .expect("run afdata");
    assert!(
        out.status.success(),
        "afdata {:?} failed: stderr={}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn write_file(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, contents).expect("write file");
}

#[test]
fn file_list_exclude_dir_and_max_depth() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(tmp.path(), "a.sh", "#!/bin/bash\n");
    write_file(tmp.path(), "sub/b.sh", "#!/bin/bash\n");
    write_file(tmp.path(), "sub/deep/c.sh", "#!/bin/bash\n");
    write_file(tmp.path(), "target/d.sh", "#!/bin/bash\n");
    write_file(tmp.path(), "node_modules/e.sh", "#!/bin/bash\n");

    let root = tmp.path().to_str().expect("utf8");
    let pruned = run_raw(&[
        "file",
        "list",
        root,
        "--recursive",
        "--suffix",
        ".sh",
        "--exclude-dir",
        "target",
        "--exclude-dir",
        "node_modules",
        "--relative",
        "--raw",
        "--to",
        "lines",
    ]);
    assert_eq!(pruned, "a.sh\nsub/b.sh\nsub/deep/c.sh\n");

    let depth2 = run_raw(&[
        "file",
        "list",
        root,
        "--recursive",
        "--suffix",
        ".sh",
        "--exclude-dir",
        "target",
        "--exclude-dir",
        "node_modules",
        "--max-depth",
        "2",
        "--relative",
        "--raw",
        "--to",
        "lines",
    ]);
    assert_eq!(depth2, "a.sh\nsub/b.sh\n");
}

#[test]
fn file_hash_sha256_sha512_raw_and_stdin() {
    let tmp = TempDir::new().expect("tempdir");
    let path = tmp.path().join("sample.txt");
    fs::write(&path, b"abc").expect("write");
    let p = path.to_str().expect("utf8");

    let raw256 = run_raw(&["file", "hash", p, "--raw"]);
    assert_eq!(
        raw256,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let raw512 = run_raw(&["file", "hash", p, "--algorithm", "sha512", "--raw"]);
    assert_eq!(
        raw512,
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );

    let event = run_json(&["file", "hash", p]);
    assert_eq!(event["kind"], "result");
    assert_eq!(event["result"]["code"], "file_hashed");
    assert_eq!(event["result"]["algorithm"], "sha256");
    assert_eq!(event["result"]["hash"], raw256);
    assert_eq!(event["result"]["size_bytes"], 3);

    // Lint the emitted event to verify AFDATA naming compliance.
    let mut lint = Command::new(afdata())
        .args(["lint", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn lint");
    lint.stdin
        .as_mut()
        .expect("stdin")
        .write_all(serde_json::to_vec(&event).expect("json").as_slice())
        .expect("write stdin");
    let lint_out = lint.wait_with_output().expect("wait lint");
    assert!(
        lint_out.status.success(),
        "lint failed: {}",
        String::from_utf8_lossy(&lint_out.stderr)
    );

    // Stdin hashing (`-`).
    let mut child = Command::new(afdata())
        .args(["file", "hash", "-", "--raw"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hash stdin");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"abc")
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait hash stdin");
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).expect("utf8"), raw256);

    // --expect matching (case-insensitive) succeeds.
    let ok = run_raw(&[
        "file",
        "hash",
        p,
        "--expect",
        &raw256.to_ascii_uppercase(),
        "--raw",
    ]);
    assert_eq!(ok, raw256);

    // --expect mismatching fails with structured hash_mismatch error.
    let bad_hex = "0".repeat(64);
    let fail = Command::new(afdata())
        .args(["file", "hash", p, "--expect", &bad_hex])
        .output()
        .expect("run mismatch");
    assert!(!fail.status.success());
    let err: Value = serde_json::from_slice(&fail.stderr).expect("error json");
    assert_eq!(err["error"]["code"], "hash_mismatch");
    assert_eq!(err["error"]["expected_hash"], bad_hex);
    assert_eq!(err["error"]["actual_hash"], raw256);
}

#[test]
fn text_find_directory_with_exclude_and_regex() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(tmp.path(), "a.sh", "echo ok\nfoo_bar 1\n");
    write_file(tmp.path(), "sub/b.sh", "foo_baz 2\necho hi\nfoo_qux 3\n");
    write_file(tmp.path(), "target/ignored.sh", "foo_ignored 9\n");
    write_file(tmp.path(), "note.txt", "foo_txt 4\n");

    let root = tmp.path().to_str().expect("utf8");
    let event = run_json(&[
        "text",
        "find",
        "--directory",
        root,
        "--recursive",
        "--suffix",
        ".sh",
        "--exclude-dir",
        "target",
        "--relative",
        "--regex",
        "--text",
        "foo_[a-z]+",
        "--count",
        "3",
    ]);
    assert_eq!(event["result"]["code"], "text_found");
    assert_eq!(event["result"]["file_count"], 2);
    assert_eq!(event["result"]["matched_file_count"], 2);
    assert_eq!(event["result"]["match_count"], 3);
    assert_eq!(event["result"]["matches"][0]["file"], "a.sh");
    assert_eq!(
        event["result"]["matches"][0]["start_lines"],
        serde_json::json!([2])
    );
    assert_eq!(event["result"]["matches"][1]["file"], "sub/b.sh");
    assert_eq!(
        event["result"]["matches"][1]["start_lines"],
        serde_json::json!([1, 3])
    );
}

#[test]
fn text_find_capture_indexed_named_and_raw() {
    let tmp = TempDir::new().expect("tempdir");
    write_file(
        tmp.path(),
        "version.go",
        "package afdata\nconst Version = \"0.46.0\"\n",
    );
    let p = tmp.path().join("version.go");
    let p_str = p.to_str().expect("utf8");

    let raw = run_raw(&[
        "text",
        "find",
        p_str,
        "--regex",
        "--text",
        r#"(?m)^const Version = "([^"]+)"$"#,
        "--capture",
        "1",
        "--count",
        "1",
        "--raw",
    ]);
    assert_eq!(raw, "0.46.0");

    let named = run_json(&[
        "text",
        "find",
        p_str,
        "--regex",
        "--text",
        r#"(?m)^const Version = "(?P<ver>[^"]+)"$"#,
        "--capture",
        "ver",
        "--count",
        "1",
    ]);
    assert_eq!(named["result"]["captures"], serde_json::json!(["0.46.0"]));
    assert_eq!(named["result"]["match_count"], 1);
}
