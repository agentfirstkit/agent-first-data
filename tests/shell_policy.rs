#![cfg(all(unix, feature = "cli", feature = "file"))]
#![allow(clippy::unwrap_used)]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(dir: &Path, op: &str, mode: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_afdata"))
        .current_dir(dir)
        .args(["shell", op, "job.sh", "--mode", mode])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn all_branches_and_commands_are_checked_before_any_write() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path();
    fs::write(path.join("in.json"), r#"{"ok":true}"#).unwrap();
    for bad in [
        "echo '[' > report",
        "x=$(mktemp)",
        "eval 'afdata read --raw in.json'",
        "source evil",
        "bash -c true",
        "afdata shell exec --raw -- true",
        "afdata shell run job.sh --mode strict",
        "afdata shell check --shell powershell job.sh",
        "afdata read --raw in.json --no-such-flag",
        "afdata read --raw in.json --stdout-file report",
        "afdata read --raw in.json && true",
        "afdata read --raw in.json | cat",
        "afdata set in.json /ok --json false | afdata save report",
        "afdata get in.json /ok | afdata save report",
        "afdata select /ok --from-json in.json | afdata save report --result",
        "if afdata_test equals in.json /ok --equals-json true; then\nafdata read --raw in.json\nelse\nfind .\nfi",
        "afdata read --raw in.json `date`",
        "afdata read --raw \"$(date)\"",
        "\"$1\" read in.json",
        "afdata read --raw in.json |",
        "afdata read --raw in.json; exit 0",
    ] {
        fs::write(
            path.join("job.sh"),
            format!("afdata set in.json /ok --json false\n{bad}\n"),
        )
        .unwrap();
        for op in ["check", "run"] {
            let output = invoke(path, op, "strict", &["--arg", "afdata"]);
            assert_eq!(output.status.code(), Some(1), "{bad}: {output:?}");
            let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(
                error["error"]["code"], "shell_check_failed",
                "{bad}: {error}"
            );
            assert!(error["error"]["violations"][0]["line"].as_u64().unwrap() >= 2);
            assert_eq!(
                fs::read_to_string(path.join("in.json")).unwrap(),
                r#"{"ok":true}"#
            );
            assert!(!path.join("report").exists());
        }
    }
}

#[test]
fn bound_arguments_are_data_and_conditions_distinguish_errors() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path();
    fs::write(
        path.join("job.sh"),
        r#"#!/bin/bash
set -euo pipefail
root="$1"
if afdata_test equals "$root/in.json" /ok --equals-json true; then
    afdata set "$root/in.json" /name --text="$2"
else
    afdata set "$root/in.json" /name --text off
fi
"#,
    )
    .unwrap();
    let value = "$(bad) | echo > report";
    let args = ["--arg", ".", "--arg", value];
    for (field, expected) in [("true", value), ("false", "off")] {
        let original = format!(r#"{{"ok":{field},"name":"before"}}"#);
        fs::write(path.join("in.json"), &original).unwrap();
        let check = invoke(path, "check", "strict", &args);
        assert!(check.status.success(), "{check:?}");
        assert_eq!(fs::read_to_string(path.join("in.json")).unwrap(), original);
        let out = invoke(path, "run", "strict", &args);
        assert!(out.status.success(), "{out:?}");
        let doc: serde_json::Value =
            serde_json::from_slice(&fs::read(path.join("in.json")).unwrap()).unwrap();
        assert_eq!(doc["name"], expected);
        assert!(!path.join("report").exists());
    }
    fs::write(path.join("in.json"), "{}").unwrap();
    let out = invoke(path, "run", "strict", &args);
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(path.join("in.json")).unwrap(), "{}");
}

#[test]
fn finite_pipeline_and_mixed_authority() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path();
    fs::write(path.join("rows.json"), r#"[{"n":"b"},{"n":"a"}]"#).unwrap();
    fs::write(
        path.join("job.sh"),
        "afdata query rows.json --select /n |\n afdata query --from-events - --sort --output-file out.json\n",
    )
    .unwrap();
    let out = invoke(path, "run", "strict", &[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(path.join("out.json")).unwrap(),
        "[\"a\",\"b\"]\n"
    );
    fs::write(
        path.join("job.sh"),
        "afdata get rows.json /0 | afdata query --from-events - --output-file out.json --replace",
    )
    .unwrap();
    assert!(!invoke(path, "run", "strict", &[]).status.success());
    assert_eq!(
        fs::read_to_string(path.join("out.json")).unwrap(),
        "[\"a\",\"b\"]\n"
    );
    fs::write(
        path.join("job.sh"),
        "afdata get rows.json /0 | afdata query --from-events - --result --select /value/n --output-file out.json --replace",
    )
    .unwrap();
    let out = invoke(path, "run", "strict", &[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(path.join("out.json")).unwrap(),
        "[\"b\"]\n"
    );
    fs::write(path.join("job.sh"), "echo 'literal | value'\n").unwrap();
    let allow = ["--allow", "/bin/echo"];
    assert!(!invoke(path, "run", "strict", &allow).status.success());
    assert!(!invoke(path, "run", "mixed", &[]).status.success());
    let ok = invoke(path, "run", "mixed", &allow);
    assert!(ok.status.success(), "{ok:?}");
    assert_eq!(ok.stdout, b"literal | value\n");
}

#[test]
fn nested_numeric_equality_agrees_in_selection_and_edit_guards() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path();
    fs::write(path.join("rows.json"), r#"[{"n":[1.0]}]"#).unwrap();
    fs::write(
        path.join("job.sh"),
        "afdata query rows.json --where /n --equals-json '[1e0]' --require-count 1 --output-file out.json\nafdata set out.json /0/n --expect /0/n --equals-json '[1]' --json '[2]'",
    )
    .unwrap();
    let out = invoke(path, "run", "strict", &[]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        fs::read_to_string(path.join("out.json"))
            .unwrap()
            .contains('2')
    );
}

#[test]
fn bash_steps_publish_only_the_outer_terminal() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(root.join("app.json"), r#"{"live":false}"#).unwrap();
    let run = |body: &str, route: &str| {
        Command::new("/bin/bash")
            .current_dir(root)
            .env("AFDATA_BIN", env!("CARGO_BIN_EXE_afdata"))
            .env("AFDATA_OUTPUT_TO", route)
            .env("AFDATA_OUTPUT", "json")
            .arg("-c")
            .arg(format!("set -u\nsource \"$1\"\n{body}"))
            .arg("job")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/shell/afdata.sh"))
            .output()
            .unwrap()
    };
    let success = run(
        r#"
afdata_step emit data private
afdata_step read --raw --to text app.json /live
afdata_step get app.json
afdata_step emit log info ready
afdata_step emit progress processing
if afdata_test equals app.json /live --equals-json true; then exit 99; fi
afdata_step set app.json /live --json true
afdata_result done
"#,
        "stdout",
    );
    assert!(success.status.success(), "{success:?}");
    assert!(success.stderr.is_empty(), "{success:?}");
    let events: Vec<_> = String::from_utf8(success.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap()["kind"].clone())
        .collect();
    assert_eq!(events, ["log", "progress", "result"]);
    for (body, code) in [
        ("afdata_step get absent.json", "file_io_failed"),
        (
            "if afdata_test equals absent.json /live --equals-json true; then :; fi",
            "file_io_failed",
        ),
        (
            "if afdata_step assert equals app.json /live --equals-json false; then :; fi",
            "assertion_failed",
        ),
        ("afdata_step emit error blocked refused", "blocked"),
        (
            "afdata_step shell exec --raw -- /bin/sh -c 'echo canary >&2; exit 3'",
            "child_invalid_output",
        ),
    ] {
        for route in ["split", "stdout", "stderr"] {
            let output = run(
                &format!("afdata_step get app.json\n{body}\necho bad > marker"),
                route,
            );
            assert!(!output.status.success(), "{body}: {output:?}");
            assert!(!root.join("marker").exists());
            let (events, other) = if route == "stdout" {
                (&output.stdout, &output.stderr)
            } else {
                (&output.stderr, &output.stdout)
            };
            assert!(other.is_empty(), "{output:?}");
            let error: serde_json::Value = serde_json::from_slice(events).unwrap();
            assert_eq!(error["error"]["code"], code, "{body}: {output:?}");
            assert!(!error.to_string().contains("canary"));
        }
    }
}

#[test]
fn normal_check_validates_the_known_part_of_dynamic_calls() {
    let d = tempfile::tempdir().unwrap();
    let job = d.path().join("job.sh");
    for bad in [
        r#"if afdata bool equals "$file" /enabled --equals-json true; then :; fi"#,
        r#"while afdata bool has "$file" /enabled; do break; done"#,
        r#"afdata bool has "$file" /enabled && echo done"#,
        r#"afdata bool has "$file" /enabled || exit 1"#,
        r#"v=$(afdata raw unknown "$file")"#,
        r#"afdata_test 'boolean' "$file" /enabled"#,
        r#"afdata_step bogus "$file""#,
        r#"afdata_cli read --raw --bad-option "$file""#,
        r#"afdata read --raw "file with spaces" --bad-option 2>/dev/null"#,
    ] {
        fs::write(&job, format!("#!/bin/bash\n{bad}\n")).unwrap();
        let output = invoke(d.path(), "check", "normal", &[]);
        assert_eq!(output.status.code(), Some(1), "{bad}: {output:?}");
        let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        let issue = &event["error"]["violations"][0];
        assert_eq!(issue["line"], 2, "{bad}: {event}");
        if bad.contains("afdata bool ") {
            assert_eq!(issue["rule_id"], "boolean_status");
            continue;
        }
        assert_eq!(issue["rule_id"], "afdata_invocation", "{bad}: {event}");
        assert_eq!(
            issue["code"],
            if bad.contains("bad-option") {
                "cli_unknown_argument"
            } else {
                "cli_unknown_command"
            },
            "{bad}: {event}"
        );
    }
    fs::write(
        job,
        r#"afdata bool equals "$file" /enabled --equals-json true
ok=$(afdata bool has "$file" /enabled --raw) || exit 1
if afdata_test equals "$file" /enabled --equals-json true; then :; fi
afdata "$action" "$file"
afdata "$verb" --unknown
afdata get "a; file" /label 2>/dev/null
echo 'afdata bool boolean "$file"'
# afdata bool boolean "$file"
afdata_step set "$file" /enabled --json true
"#,
    )
    .unwrap();
    let output = invoke(d.path(), "check", "normal", &[]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn explicit_self_check_stops_before_the_first_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("state.json"), r#"{"ok":false}"#).unwrap();
    for (verb, success) in [("boolean", false), ("equals", true)] {
        let body = r#"source "$1"
afdata_step shell check "$0"
afdata_step set state.json /ok --json true
if false; then afdata bool VERB "$file" /ok --equals-json true >/dev/null 2>&1; fi
afdata_result done
"#
        .replace("VERB", verb);
        fs::write(root.join("job.sh"), body).unwrap();
        let out = Command::new("/bin/bash")
            .current_dir(root)
            .env("AFDATA_BIN", env!("CARGO_BIN_EXE_afdata"))
            .env("AFDATA_OUTPUT_TO", "stdout")
            .env("AFDATA_OUTPUT", "json")
            .arg("job.sh")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/shell/afdata.sh"))
            .output()
            .unwrap();
        assert_eq!(out.status.success(), success, "{out:?}");
        let event: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        if success {
            assert_eq!(event["kind"], "result");
        } else {
            assert_eq!(event["error"]["code"], "shell_check_failed");
            assert_eq!(
                event["error"]["violations"][0]["code"],
                "cli_unknown_command"
            );
        }
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("state.json")).unwrap()).unwrap();
        assert_eq!(value["ok"], success);
    }
}

#[test]
fn required_flags_are_checked_even_when_the_first_is_false() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let run = |script: &str| {
        Command::new("/bin/bash")
            .current_dir(root)
            .env("AFDATA_BIN", env!("CARGO_BIN_EXE_afdata"))
            .args([
                "-c",
                script,
                "job",
                concat!(env!("CARGO_MANIFEST_DIR"), "/shell/afdata.sh"),
            ])
            .output()
            .unwrap()
    };
    for (contents, status, answer) in [
        (r#"{"a":true,"b":true}"#, 0, "yes"),
        (r#"{"a":false,"b":true}"#, 0, "no"),
        (r#"{"a":true,"b":false}"#, 0, "no"),
        (r#"{"a":false}"#, 2, ""),
        (r#"{"a":false,"b":0}"#, 2, ""),
        (r#"{"a":false,"b":"false"}"#, 2, ""),
        ("{", 2, ""),
    ] {
        fs::write(root.join("flags.json"), contents).unwrap();
        let out = run(r#"source "$1"
a=no
if afdata_test equals flags.json /a --equals-json true; then a=yes; fi
if afdata_test equals flags.json /b --equals-json true && [ "$a" = yes ]; then printf yes; else printf no; fi"#);
        assert_eq!(
            out.status.code(),
            Some(i32::from(status != 0)),
            "{contents}: {out:?}"
        );
        assert_eq!(out.stdout, answer.as_bytes(), "{contents}");
    }
    let out = run("source \"$1\"\nafdata_test");
    assert_eq!(out.status.code(), Some(1));
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(
        error.contains("cli_unregistered_combination") && error.contains("afdata bool --help"),
        "{error}"
    );
}
