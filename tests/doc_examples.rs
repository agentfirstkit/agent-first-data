//! The CLI examples in the guide and the README, run against the built binary.
//!
//! `<!-- file: NAME -->` before a fenced block, or `<!-- file: NAME` around the
//! content itself, writes a fixture. A `console` block is a transcript: every
//! `$ ` line is run and must print exactly the lines under it. A `bash` block
//! directly after a fixture comment or `<!-- runs -->` must succeed.

#![cfg(all(
    unix,
    feature = "cli",
    feature = "toml",
    feature = "yaml",
    feature = "dotenv",
    feature = "markdown"
))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

fn shell(interpreter: &str, script: &str, dir: &Path) -> std::process::Output {
    let binaries = Path::new(env!("CARGO_BIN_EXE_afdata")).parent().unwrap();
    let path = format!(
        "{}:{}",
        binaries.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    Command::new(interpreter)
        .arg("-c")
        .arg(script)
        .current_dir(dir)
        .env("PATH", path)
        .output()
        .unwrap()
}

/// The lines up to `end`, which is consumed.
fn until<'a>(lines: &mut impl Iterator<Item = &'a str>, end: &str) -> String {
    let mut block = String::new();
    for line in lines {
        if line == end {
            return block;
        }
        block.push_str(line);
        block.push('\n');
    }
    panic!("no closing `{end}`");
}

fn transcript(block: &str, dir: &Path, document: &str) -> usize {
    let mut steps: Vec<(&str, String)> = Vec::new();
    for line in block.lines() {
        if let Some(command) = line.strip_prefix("$ ") {
            steps.push((command, String::new()));
        } else {
            let (_, expected) = steps.last_mut().expect("output before any command");
            expected.push_str(line);
            expected.push('\n');
        }
    }
    for (command, expected) in &steps {
        let output = shell("/bin/sh", &format!("exec 2>&1\n{command}"), dir);
        let printed = String::from_utf8(output.stdout).unwrap();
        // A transcript cannot show whether the last line was terminated.
        assert_eq!(
            printed.strip_suffix('\n').unwrap_or(&printed),
            expected.strip_suffix('\n').unwrap_or(expected),
            "{document}: {command}"
        );
        assert_eq!(
            output.status.success(),
            !expected.contains("\"kind\":\"error\""),
            "{document}: {command}: {:?}",
            output.status
        );
    }
    steps.len()
}

/// Run a document's examples, returning how many commands or scripts ran.
fn run_examples(document: &str, dir: &Path) -> usize {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join(document)).unwrap();
    std::fs::write(dir.join("README.md"), &text).unwrap();
    let mut lines = text.lines();
    let mut fixture: Option<String> = None;
    let mut runs = false;
    let mut count = 0;
    while let Some(line) = lines.next() {
        if line == "<!-- runs -->" {
            runs = true;
        } else if let Some(rest) = line.strip_prefix("<!-- file: ") {
            if let Some(name) = rest.strip_suffix(" -->") {
                fixture = Some(name.to_owned());
            } else {
                std::fs::write(dir.join(rest), until(&mut lines, "-->")).unwrap();
                runs = true;
            }
        } else if let Some(language) = line.strip_prefix("```") {
            let block = until(&mut lines, "```");
            if let Some(name) = fixture.take() {
                std::fs::write(dir.join(name), block).unwrap();
            } else if language == "console" {
                count += transcript(&block, dir, document);
            } else if language == "bash" && runs {
                let output = shell("/bin/bash", &format!("set -eu\n{block}"), dir);
                assert!(output.status.success(), "{document}: {block}{output:?}");
                count += 1;
            }
            runs = false;
        }
    }
    assert!(
        fixture.is_none(),
        "{document}: a fixture comment with no block"
    );
    count
}

#[test]
fn guide_examples_print_what_they_show() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run_examples("docs/document-cli.md", dir.path()) >= 15);
}

#[test]
fn readme_document_examples_run() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(run_examples("README.md", dir.path()), 4);
    let release = std::fs::read_to_string(dir.path().join("release.yaml")).unwrap();
    assert!(
        release.starts_with("# Rollout config — comments and key order survive\n"),
        "expected YAML comment to survive: {release}"
    );
    assert!(release.contains("api_key_secret: \"sk-live-9f2a\"\n"));
    assert!(release.contains("state: \"live\"\n"));
    assert!(release.contains("max_latency_ms: 120\n"));
}
