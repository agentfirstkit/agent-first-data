//! The whole command surface, discovered through machine help: every action has
//! a success, a refused invocation, and a runtime failure, and the syntax of
//! fields and values survives a real shell array.

#![cfg(all(
    unix,
    feature = "cli",
    feature = "file",
    feature = "slug",
    feature = "skill-admin",
    feature = "toml",
    feature = "stream-redirect"
))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::collections::BTreeSet;
use std::process::{Command, Output, Stdio};

fn run(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_afdata"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Every command path that help shows a call shape for.
fn actions(dir: &std::path::Path, path: &[String], found: &mut BTreeSet<String>) {
    let mut args: Vec<&str> = path.iter().map(String::as_str).collect();
    args.push("--help");
    let output = run(dir, &args);
    let event: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let help = &event["result"]["help"];
    if let Some(shapes) = help["shapes"].as_array() {
        let name = path.join(" ");
        for shape in shapes {
            let usage = shape["usage"].as_str().unwrap();
            assert!(usage.starts_with(&format!("afdata {name}")), "{usage}");
        }
        found.insert(name);
    }
    for child in help["subcommands"].as_array().into_iter().flatten() {
        let child = child.as_str().unwrap();
        let words: Vec<String> = child
            .split_whitespace()
            .skip(1)
            .take_while(|word| *word != "--help")
            .map(str::to_owned)
            .collect();
        actions(dir, &words, found);
    }
}

const SKILLS: &str = "skills";

/// Action, a call that succeeds, a call refused from argv alone, and a call
/// that fails while running.
type Args = &'static [&'static str];
type Case = (&'static str, Args, Args, Args);
#[rustfmt::skip]
const CASES: &[Case] = &[
    ("add", &["add", "d.json", "/l", "x"], &["add", "d.json", "/l"], &["add", "d.json", "/a", "x"]),
    ("array", &["array", "x"], &["array", "--json", "{"], &["array", "--text-file", "absent"]),
    ("assert contains", &["assert", "contains", "d.json", "--text", "a"], &["assert", "contains", "d.json"], &["assert", "contains", "d.json", "--text", "z"]),
    ("assert equals", &["assert", "equals", "d.json", "/a", "--json", "1"], &["assert", "equals", "d.json", "/a"], &["assert", "equals", "d.json", "/a", "--json", "2"]),
    ("assert has", &["assert", "has", "d.json", "/a"], &["assert", "has"], &["assert", "has", "d.json", "/z"]),
    ("assert has-line", &["assert", "has-line", "d.json", "--text", "{\"a\":1,\"l\":[]}"], &["assert", "has-line", "d.json", "--text", "a\n"], &["assert", "has-line", "d.json", "--text", "a"]),
    ("cli resolve", &["cli", "resolve", "--spec-file", "spec.json"], &["cli", "resolve"], &["cli", "resolve", "--spec", "{}"]),
    ("count", &["count", "d.json"], &["count"], &["count", "d.json", "/a"]),
    ("edit", &["edit", "d.json", "--set", "/a", "--json", "2"], &["edit", "d.json"], &["edit", "d.json", "--unset", "/a/b"]),
    ("emit data", &["emit", "data", "x"], &["emit", "data"], &["emit", "data", "--text-file", "absent"]),
    ("emit error",&["emit", "error", "c", "m"], &["emit", "error", "c"], &[]),
    ("emit log", &["emit", "log", "info", "m"], &["emit", "log", "loud", "m"], &[]),
    ("emit progress", &["emit", "progress", "m", "--field", "done_files", "--json", "3"], &["emit", "progress", "m", "--field", "done_files", "--json", "x"], &[]),
    ("emit result", &["emit", "result", "x"], &["emit", "result"], &["emit", "result", "--text-file", "absent"]),
    ("file copy", &["file", "copy", "d.json", "new"], &["file", "copy", "d.json"], &["file", "copy", "d.json", "event.json"]),
    ("file guard", &["file", "guard", "d.json"], &["file", "guard", "x", "y"], &["file", "guard", "/"]),
    ("file remove", &["file", "remove", "d.json"], &["file", "remove"], &["file", "remove", "/"]),
    ("file rename", &["file", "rename", "d.json", "new"], &["file", "rename", "d.json", "new/"], &["file", "rename", "d.json", "event.json"]),
    ("file trash", &["file", "trash", "absent"], &["file", "trash"], &["file", "trash", "/"]),
    ("get", &["get", "d.json"], &["get"], &["get", "d.json", "/z"]),
    ("keys", &["keys", "d.json"], &["keys"], &["keys", "d.json", "/a"]),
    ("lint", &["lint", "d.json"], &["lint"], &["lint", "absent.json"]),
    ("object", &["object", "--field", "a", "x"], &["object", "x"], &["object", "--field", "a", "--text-file", "absent"]),
    ("path", &["path", "a"], &["path", "--nul"], &[]),
    ("paths", &["paths", "d.json"], &["paths"], &["paths", "d.json", "/a"]),
    ("read", &["read", "d.json"], &["read"], &["read", "d.json", "/z"]),
    ("render", &["render", "d.json"], &["render"], &["render", "absent.json"]),
    ("set", &["set", "d.json", "/n", "x"], &["set", "d.json", "/n"], &["set", "d.json", "/a/b", "x"]),
    ("shell bash", &["shell", "bash"], &["shell", "bash", "extra"], &[]),
    ("shell check", &["shell", "check", "ok.sh"], &["shell", "check"], &["shell", "check", "bad.sh"]),
    ("skill install", &["skill", "install", "--skills-dir", SKILLS], &["skill", "install", "--nope"], &["skill", "install", "--skills-dir", "d.json"]),
    ("skill status", &["skill", "status", "--skills-dir", SKILLS], &["skill", "status", "--force"], &[]),
    ("skill uninstall", &["skill", "uninstall", "--skills-dir", SKILLS], &["skill", "uninstall", "--nope"], &["skill", "uninstall", "--skills-dir", "d.json"]),
    ("skill validate", &["skill", "validate", "s"], &["skill", "validate"], &["skill", "validate", "d.json"]),
    ("slug generate", &["slug", "generate", "A b"], &["slug", "generate"], &["slug", "generate", "!!!"]),
    ("slug validate", &["slug", "validate", "a"], &["slug", "validate"], &["slug", "validate", "a/b"]),
    ("test contains", &["test", "contains", "d.json", "--text", "a"], &["test", "contains", "absent.json", "--text", "a"], &["test", "contains", "d.json", "--text", "z"]),
    ("test equals", &["test", "equals", "d.json", "/a", "--json", "1"], &["test", "equals", "d.json", "/z", "--json", "1"], &["test", "equals", "d.json", "/a", "--text", "1"]),
    ("test has", &["test", "has", "d.json", "/a"], &["test", "has", "d.json", "/a/b"], &["test", "has", "d.json", "/z"]),
    ("test has-line", &["test", "has-line", "d.json", "--text", "z", "--not"], &["test", "has-line", "d.json"], &["test", "has-line", "d.json", "--text", "z"]),
    ("text find", &["text", "find", "d.json", "--text", "a"], &["text", "find", "d.json"], &["text", "find", "absent.json", "--text", "a"]),
    ("text replace", &["text", "replace", "d.json", "--old", "a", "--new", "b"], &["text", "replace", "d.json", "--old", "a"], &["text", "replace", "d.json", "--old", "z", "--new", "b"]),
    ("type", &["type", "d.json"], &["type"], &["type", "d.json", "/z"]),
    ("unset", &["unset", "d.json", "/a"], &["unset", "d.json"], &["unset", "d.json", "/a/b"]),
    ("validate", &["validate", "event.json", "--contract", "event"], &["validate", "event.json"], &["validate", "d.json", "--contract", "event"]),
    ("value", &["value", "d.json", "/a"], &["value", "d.json"], &["value", "d.json", "/l"]),
    ("values", &["values", "d.json", "/a"], &["values", "d.json"], &["values", "d.json", "/z"]),
];

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in [
        ("d.json", "{\"a\":1,\"l\":[]}"),
        (
            "event.json",
            "{\"kind\":\"result\",\"result\":1,\"trace\":{}}",
        ),
        (
            "spec.json",
            r#"{"$schema":"https://agentfirstkit.com/spec/agent-first-data/cli-spec-v2.schema.json","name":"console","lifecycle_output":{"kind":"raw"},
                "commands":[{"command_path":[],"arguments":[],"combinations":[
                 {"combination_id":"run","action_id":"run","output":{"kind":"raw"}}]}]}"#,
        ),
        ("s/SKILL.md", "---\nname: s\ndescription: d\n---\nbody\n"),
        ("ok.sh", "run ${a[@]+\"${a[@]}\"}\n"),
        ("bad.sh", "run \"${a[@]}\"\n"),
    ] {
        let file = dir.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    dir
}

#[test]
fn every_action_succeeds_refuses_and_fails() {
    let mut found = BTreeSet::new();
    actions(fixture().path(), &[], &mut found);
    let tabled: BTreeSet<String> = CASES.iter().map(|case| case.0.to_owned()).collect();
    assert_eq!(found, tabled);

    for &(action, success, refused, failing) in CASES {
        let dir = fixture();
        let output = run(dir.path(), success);
        // `emit error` succeeds in emitting a failure.
        let expected = i32::from(action == "emit error");
        assert_eq!(output.status.code(), Some(expected), "{action}: {output:?}");

        let dir = fixture();
        let output = run(dir.path(), refused);
        assert_eq!(output.status.code(), Some(2), "{action}: {output:?}");
        assert!(output.stdout.is_empty(), "{action}: {output:?}");

        let dir = fixture();
        if failing.is_empty() {
            // These only fail when their output cannot be written: a zero
            // file-size limit refuses the first byte.
            let output = Command::new("sh")
                .args([
                    "-c",
                    r#"trap '' XFSZ; ulimit -f 0; exec "$0" "$@" > out 2>&1"#,
                    env!("CARGO_BIN_EXE_afdata"),
                ])
                .args(success)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(4), "{action}: {output:?}");
        } else {
            let output = run(dir.path(), failing);
            let code = output.status.code().unwrap();
            assert!(code != 0 && code != 2, "{action}: {output:?}");
            // To `test` a no is an answer; anywhere else it is a failure to
            // report.
            let silent = action.starts_with("test ");
            assert_eq!(output.stderr.is_empty(), silent, "{action}: {output:?}");
        }
    }
}

#[test]
fn fields_and_values_survive_a_shell_array() {
    let script = r#"
        label='two  words'
        args=(object --field '' '' --field 'a=b' "$label" --field 'k 1' --text=--x
              --field=--field --json null --field=--y '*')
        "$0" "${args[@]}"
    "#;
    let output = Command::new("/bin/bash")
        .args(["-c", script, env!("CARGO_BIN_EXE_afdata")])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"\":\"\",\"--field\":null,\"--y\":\"*\",\"a=b\":\"two  words\",\"k 1\":\"--x\"}\n",
        "{output:?}"
    );
}

#[test]
fn installing_and_uninstalling_a_skill_repeat_safely() {
    let dir = fixture();
    let mine = dir.path().join(SKILLS).join("other/SKILL.md");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "mine").unwrap();
    for verb in ["install", "install", "uninstall", "uninstall"] {
        let output = run(dir.path(), &["skill", verb, "--skills-dir", SKILLS]);
        assert!(output.status.success(), "{verb}: {output:?}");
    }
    assert!(!dir.path().join(SKILLS).join("agent-first-data").exists());
    assert_eq!(std::fs::read_to_string(mine).unwrap(), "mine");
}

/// One spelling means one arity wherever it appears: a switch is never an
/// option elsewhere.
#[test]
fn an_option_name_has_one_arity_across_commands() {
    let dir = fixture();
    let mut found = BTreeSet::new();
    actions(dir.path(), &[], &mut found);
    let mut arity = std::collections::BTreeMap::new();
    for action in found {
        let mut args: Vec<&str> = action.split(' ').collect();
        args.push("--help");
        let event: serde_json::Value =
            serde_json::from_slice(&run(dir.path(), &args).stdout).unwrap();
        for shape in event["result"]["help"]["shapes"].as_array().unwrap() {
            // Alternatives are glued with `|`, which separates words like a space.
            let usage = shape["usage"].as_str().unwrap().replace('|', " | ");
            let mut words = usage.split_whitespace().peekable();
            while let Some(word) = words.next() {
                let word = word.trim_start_matches(['[', '(']);
                let Some(start) = word.find("--") else {
                    continue;
                };
                let name: String = word[start..]
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                    .collect();
                // A switch closes its own bracket or is followed by another
                // option; anything else after it is its value.
                let valued = !word.ends_with([']', ')'])
                    && words.peek().is_some_and(|next| next.starts_with('<'));
                let previous = arity.insert(name.clone(), valued);
                assert!(
                    previous.is_none_or(|previous| previous == valued),
                    "{name} in {action}"
                );
            }
        }
    }
    assert_eq!(arity.get("--field"), Some(&true));
    assert_eq!(arity.get("--nul"), Some(&false));
}
