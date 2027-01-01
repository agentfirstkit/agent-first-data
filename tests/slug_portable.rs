#![cfg(all(feature = "slug", feature = "cli"))]

use agent_first_data::lint::{LintOptions, lint_field_value};
use agent_first_data::slug::{
    GeneratedSlug, SlugConfig, SlugValidationPolicy, SlugValue, slugify, validate_generated_slug,
    validate_slug,
};
use agent_first_data::{is_valid_slug, validate_protocol_event};
use serde_json::{Value, json};
use std::process::{Command, Output, Stdio};
use std::{io::Write, process::Child};

fn afdata(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_afdata"))
        .args(args)
        .output()
        .unwrap()
}

fn lint(input: &Value, flags: &[&str]) -> Output {
    let mut child: Child = Command::new(env!("CARGO_BIN_EXE_afdata"))
        .args(["lint", "-"])
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{input}").unwrap();
    child.wait_with_output().unwrap()
}

fn event(bytes: &[u8]) -> Value {
    let value: Value = serde_json::from_slice(bytes).unwrap();
    validate_protocol_event(&value).unwrap();
    value
}

#[test]
fn default_generation_passes_shared_validation_and_is_stable() {
    let config = SlugConfig::default();
    let rows = [
        ("  Cafe\u{301}... 世界!  ", "café-世界"),
        ("नमस्ते ไม่ใช่", "नमस्ते-ไม่ใช่"),
        ("a\u{034f}b", "a-b"),
        ("foo_bar.jpeg", "foo_bar-jpeg"),
        ("User@Example.com", "user-example-com"),
    ];
    for (input, expected) in rows {
        let generated = slugify(input, &config).unwrap();
        assert!(matches!(generated.slug, GeneratedSlug::Portable(_)));
        assert_eq!(generated.slug.as_str(), expected);
        validate_generated_slug(expected, &config).unwrap();
        assert!(is_valid_slug(expected));

        let first = afdata(&["slug", "generate", "--raw", "--", input]);
        let second = afdata(&["slug", "generate", "--raw", "--", input]);
        assert!(first.status.success(), "{:?}", first.stderr);
        assert_eq!(first.stdout, second.stdout);
        assert_eq!(first.stdout, expected.as_bytes());

        let repeat = afdata(&["slug", "generate", "--raw", "--", expected]);
        assert!(repeat.status.success(), "{:?}", repeat.stderr);
        assert_eq!(repeat.stdout, expected.as_bytes());
        assert!(
            afdata(&["slug", "validate", "--", expected])
                .status
                .success()
        );
    }

    let long = "猫".repeat(86);
    let truncated = slugify(&long, &config).unwrap();
    assert_eq!(truncated.slug.as_str(), "猫".repeat(85));
    let output = afdata(&["slug", "generate", "--raw", "--max-bytes", "4", "--", "aก้"]);
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, b"a");
}

#[test]
fn portable_validation_and_dots_are_explicit() {
    let output = afdata(&[
        "slug",
        "generate",
        "--raw",
        "--no-lowercase",
        "--dots",
        "preserve",
        "--",
        ".Cargo.toml...",
    ]);
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, b".Cargo.toml");

    for (value, expected) in [("icon@2x.png", true), ("@\u{0301}", false)] {
        assert_eq!(
            validate_slug(value, SlugValidationPolicy::Portable).is_ok(),
            expected
        );
        assert_eq!(SlugValue::try_from(value.to_owned()).is_ok(), expected);
        assert_eq!(
            afdata(&["slug", "validate", "--", value]).status.success(),
            expected
        );
    }

    let long = "é".repeat(128);
    for (value, rule, character) in [
        (long.as_str(), "too_long", None),
        ("-value", "leading_hyphen", Some('-')),
        ("value.", "trailing_dot", Some('.')),
        ("CON.txt", "reserved_device_name", None),
        ("@́", "unattached_mark", Some('́')),
        ("x/y", "disallowed_character", Some('/')),
    ] {
        let output = afdata(&["slug", "validate", "--", value]);
        assert_eq!(output.status.code(), Some(1));
        let event = event(&output.stderr);
        assert_eq!(event["error"]["code"], "invalid_portable_slug");
        assert_eq!(event["error"]["rule_id"], rule);
        assert_eq!(
            event["error"].get("character").cloned(),
            character.map(|c| json!(c))
        );
        // A rejected character may be invisible, so it is also named.
        assert_eq!(
            event["error"].get("character_code_point").cloned(),
            character.map(|c| json!(format!("U+{:04X}", u32::from(c))))
        );

        let findings = lint_field_value("folder_slug", &json!(value), &LintOptions::new());
        // `lint` explains it in the same words, without the rule's name.
        let said = event["error"]["message"].as_str().unwrap();
        let reason = findings[0].message.split_once("segment: ").unwrap().1;
        assert!(said.contains(reason), "{said}: {reason}");
        assert!(!reason.contains(rule), "{reason}");
    }

    let output = afdata(&[
        "slug",
        "generate",
        "--raw",
        "--max-bytes",
        "8",
        "--no-byte-limit",
        "x",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        event(&output.stderr)["error"]["code"],
        "cli_unregistered_combination"
    );
    assert!(
        afdata(&[
            "slug",
            "validate",
            "--policy",
            "local-path",
            "--",
            "CON.txt"
        ])
        .status
        .success()
    );
    // Nothing to keep is its own code, and only generation offers the fallback.
    let output = afdata(&["slug", "generate", "--raw", "--", "!!!"]);
    assert_eq!(output.status.code(), Some(1));
    let error = &event(&output.stderr)["error"];
    assert_eq!(error["code"], "empty_path_segment");
    assert!(
        error["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("--fallback"))
    );
    // A policy that accepts every value is not a check, so validate has none.
    let output = afdata(&["slug", "validate", "--policy", "none", "--", "x"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        event(&output.stderr)["error"]["code"],
        "cli_invalid_argument_value"
    );
    for (option, value, code, rule) in [
        (
            "--fallback",
            "Bad",
            "fallback_violates_config",
            "not_lowercase",
        ),
        (
            "--fallback",
            "a--b",
            "fallback_violates_config",
            "repeated_delimiter",
        ),
        (
            "--delimiter",
            "a",
            "ambiguous_replacement_delimiter",
            "kept_by_character_set",
        ),
    ] {
        let output = afdata(&["slug", "generate", "--raw", option, value, "--", "Good"]);
        assert_eq!(output.status.code(), Some(1));
        let error = &event(&output.stderr)["error"];
        assert_eq!(error["code"], code);
        assert_eq!(error["rule_id"], rule);
    }
}

#[test]
fn slug_lint_judges_segments_and_leaves_normalization_alone() {
    let cases: Vec<(String, bool)> =
        serde_json::from_str(include_str!("../spec/fixtures/slug.json")).unwrap();
    for (slug, valid) in cases {
        assert_eq!(
            lint_field_value("folder_slug", &json!(slug), &LintOptions::new()).is_empty(),
            valid,
            "{slug:?}"
        );
    }
    let input = json!({"folder_slug": ["Café", "Cafe\u{301}"]});
    let output = lint(&input, &[]);
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(
        event(&output.stdout)["result"],
        json!({"code": "lint_passed", "source": "stdin"})
    );

    let schema = json!({"properties": {"folder_slug": {"type": "integer"}}});
    let output = lint(&schema, &["--schema-document"]);
    assert_eq!(output.status.code(), Some(1));
}

/// The message says what is wrong in words; the rule's name is its own field.
#[test]
fn a_refused_slug_is_explained_in_words() {
    for (value, said) in [
        ("-a", "it starts with a hyphen"),
        ("a.", "it ends in a dot"),
        ("con", "a device name that Windows reserves"),
        ("a/b", "`.` or `@`: `/` (U+002F)"),
        ("\u{301}a", "follows no letter or digit: U+0301"),
        (&"a".repeat(256), "it is longer than 255 bytes"),
    ] {
        let error = validate_slug(value, SlugValidationPolicy::Portable).unwrap_err();
        let message = error.to_string();
        assert!(message.contains(said), "{message}");
        assert!(!message.contains(error.rule_id().unwrap()), "{message}");
    }
}
