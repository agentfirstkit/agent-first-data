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
    ("text lines",&["text","lines","d.json"],&["text","lines"],&["text","lines","missing"]),
    ("bool compare",&["bool","compare","d.json","/a","--gt","0"],&["bool","compare"],&["bool","compare","d.json","/l","--gt","0"]),
    ("assert compare",&["assert","compare","d.json","/a","--gt","0"],&["assert","compare"],&["assert","compare","d.json","/a","--lt","0"]),
    ("file stage",&["file","stage","--directory",".","--suffix","absent","--destination","s"],&["file","stage"],&["file","stage","--directory","absent","--destination","s"]),
    ("summarize", &["summarize","--raw","empty.json"], &["summarize","--raw"], &["summarize","--raw","d.json"]),
    ("merge", &["merge","--raw","d.json","bool.json"], &["merge","--raw","d.json"], &["merge","--raw","d.json","empty.json"]),
    ("add", &["add", "d.json", "/l", "x"], &["add", "d.json", "/l"], &["add", "d.json", "/a", "x"]),
    ("array", &["array","--raw", "x"], &["array","--raw", "--json", "{"], &["array","--raw", "--text-file", "absent"]),
    ("assert contains", &["assert", "contains", "d.json", "--text", "a"], &["assert", "contains", "d.json"], &["assert", "contains", "d.json", "--text", "z"]),
    ("assert same-bytes", &["assert","same-bytes","d.json","d.json"], &["assert","same-bytes"], &["assert","same-bytes","d.json","bool.json"]),
    ("assert file-hash", &["assert","file-hash","d.json","--equals","0000000000000000000000000000000000000000000000000000000000000000","--not"], &["assert","file-hash","d.json","--equals","short"], &["assert","file-hash","d.json","--equals","0000000000000000000000000000000000000000000000000000000000000000"]),
    ("assert equals", &["assert", "equals", "d.json", "/a", "--equals-json", "1"], &["assert", "equals", "d.json", "/a"], &["assert", "equals", "d.json", "/a", "--equals-json", "2"]),
    ("assert has", &["assert", "has", "d.json", "/a"], &["assert", "has"], &["assert", "has", "d.json", "/z"]),
    ("assert has-line", &["assert", "has-line", "d.json", "--text", "{\"a\":1,\"l\":[]}"], &["assert", "has-line", "d.json", "--text", "a\n"], &["assert", "has-line", "d.json", "--text", "a"]),
    ("cli resolve", &["cli", "resolve", "--spec-file", "spec.json"], &["cli", "resolve"], &["cli", "resolve", "--spec", "{}"]),
    ("count", &["count","--raw", "d.json"], &["count","--raw"], &["count","--raw", "d.json", "/a"]),
    ("edit", &["edit", "d.json", "--set", "/a", "--json", "2"], &["edit", "d.json"], &["edit", "d.json", "--unset", "/a/b"]),
    ("emit data", &["emit", "data", "x"], &["emit", "data"], &["emit", "data", "--text-file", "absent"]),
    ("emit error",&["emit", "error", "c", "m"], &["emit", "error", "c"], &[]),
    ("emit log", &["emit", "log", "info", "m"], &["emit", "log", "loud", "m"], &[]),
    ("emit progress", &["emit", "progress", "m", "--field", "done_files", "--json", "3"], &["emit", "progress", "m", "--field", "done_files", "--json", "x"], &[]),
    ("emit result", &["emit", "result", "x"], &["emit", "result"], &["emit", "result", "--text-file", "absent"]),
    ("file copy", &["file", "copy", "d.json", "new"], &["file", "copy", "d.json"], &["file", "copy", "d.json", "event.json"]),
    ("file guard", &["file","guard","--raw", "d.json"], &["file","guard","--raw", "x", "y"], &["file","guard","--raw", "/"]),
    ("file hash", &["file", "hash", "--raw", "d.json"], &["file", "hash", "--raw", "--algorithm", "md5", "d.json"], &["file", "hash", "--raw", "absent.json"]),
    ("query", &["query","--raw","--files","list.json","--root",".","--select","/a"], &["query","--raw"], &["query","--raw","--files","absent.json","--root","."]),
    ("plan check", &["plan","check","plan.json"], &["plan","check"], &["plan","check","d.json"]),
    ("plan apply", &["plan","apply","plan.json"], &["plan","apply"], &["plan","apply","d.json"]),
    ("shell exec", &["shell","exec","--raw","--","git","--version"], &["shell","exec","--raw"], &["shell","exec","--raw","--","missing-executable-for-test"]),
    ("file list", &["file","list","--raw", "."], &["file","list","--raw"], &["file","list","--raw", "d.json"]),
    ("file remove", &["file", "remove", "d.json"], &["file", "remove"], &["file", "remove", "/"]),
    ("file rename", &["file", "rename", "d.json", "new"], &["file", "rename", "d.json", "new/"], &["file", "rename", "d.json", "event.json"]),
    ("file trash", &["file", "trash", "absent"], &["file", "trash"], &["file", "trash", "/"]),
    ("get", &["get", "d.json"], &["get"], &["get", "d.json", "/z"]),
    ("keys", &["keys","--raw","--to","lines", "d.json"], &["keys","--raw","--to","lines"], &["keys","--raw","--to","lines", "d.json", "/a"]),
    ("lint", &["lint", "d.json"], &["lint"], &["lint", "absent.json"]),
    ("object", &["object","--raw", "--field", "a", "x"], &["object","--raw", "x"], &["object","--raw", "--field", "a", "--text-file", "absent"]),
    ("path", &["path","--raw", "a"], &["path","--raw", "--nul"], &[]),
    ("paths", &["paths","--raw","--to","lines", "d.json"], &["paths","--raw","--to","lines"], &["paths","--raw","--to","lines", "d.json", "/a"]),
    ("read", &["read","--raw", "d.json"], &["read","--raw"], &["read","--raw", "d.json", "/z"]),
    ("render", &["render", "d.json"], &["render"], &["render", "absent.json"]),
    ("set", &["set", "d.json", "/n", "x"], &["set", "d.json", "/n"], &["set", "d.json", "/a/b", "x"]),
    ("shell step", &["shell","step","--","get","d.json"], &["shell","step"], &["shell","step","--","get","absent.json"]),
    ("shell powershell", &["shell","powershell"], &["shell","powershell","extra"], &[]),
    ("shell zsh", &["shell", "zsh"], &["shell", "zsh", "extra"], &[]),
    ("shell bash", &["shell", "bash"], &["shell", "bash", "extra"], &[]),
    ("shell run", &["shell","run","guarded.sh","--mode","strict"], &["shell","run","ok.sh"], &["shell","run","bad.sh","--mode","strict"]),
    ("shell check", &["shell", "check", "ok.sh"], &["shell", "check"], &["shell", "check", "bad.sh"]),
    ("skill install", &["skill", "install", "--skills-dir", SKILLS], &["skill", "install", "--nope"], &["skill", "install", "--skills-dir", "d.json"]),
    ("skill status", &["skill", "status", "--skills-dir", SKILLS], &["skill", "status", "--force"], &[]),
    ("skill uninstall", &["skill", "uninstall", "--skills-dir", SKILLS], &["skill", "uninstall", "--nope"], &["skill", "uninstall", "--skills-dir", "d.json"]),
    ("skill validate", &["skill", "validate", "s"], &["skill", "validate"], &["skill", "validate", "d.json"]),
    ("slug generate", &["slug","generate","--raw", "A b"], &["slug","generate","--raw"], &["slug","generate","--raw", "!!!"]),
    ("slug validate", &["slug", "validate", "a"], &["slug", "validate"], &["slug", "validate", "a/b"]),
    ("bool contains", &["bool", "contains", "d.json", "--text", "a"], &["bool","contains"], &["bool","contains","missing.json","--text","a"]),
    ("bool same-bytes", &["bool","same-bytes","d.json","d.json"], &["bool","same-bytes"], &["bool","same-bytes","missing.json","d.json"]),
    ("bool file-hash", &["bool","file-hash","d.json","--equals","0000000000000000000000000000000000000000000000000000000000000000"], &["bool","file-hash","d.json","--equals","short"], &["bool","file-hash","missing.json","--equals","0000000000000000000000000000000000000000000000000000000000000000"]),
    ("bool equals", &["bool", "equals", "d.json", "/a", "--equals-json", "1"], &["bool","equals"], &["bool","equals","missing.json","/a","--equals-json","1"]),
    ("bool has", &["bool", "has", "d.json", "/a"], &["bool","has"], &["bool","has","missing.json","/a"]),
    ("bool has-line", &["bool", "has-line", "d.json", "--text", "z", "--not"], &["bool","has-line"], &["bool","has-line","missing.json","--text","a"]),
    ("text find", &["text", "find", "d.json", "--text", "a"], &["text", "find", "d.json"], &["text", "find", "absent.json", "--text", "a"]),
    ("text replace", &["text", "replace", "d.json", "--old", "a", "--new", "b"], &["text", "replace", "d.json", "--old", "a"], &["text", "replace", "d.json", "--old", "z", "--new", "b"]),
    ("type", &["type","--raw", "d.json"], &["type","--raw"], &["type","--raw", "d.json", "/z"]),
    ("unset", &["unset", "d.json", "/a"], &["unset", "d.json"], &["unset", "d.json", "/a/b"]),
    ("validate", &["validate", "event.json", "--contract", "event"], &["validate", "event.json"], &["validate", "d.json", "--contract", "event"]),
];

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in [
        ("empty.json", "[]"),
        ("list.json", r#"["d.json"]"#),
        (
            "plan.json",
            r#"{"operations":[{"operation":"set","file":"d.json","path":"/a","value":2}]}"#,
        ),
        ("d.json", "{\"a\":1,\"l\":[]}"),
        (
            "event.json",
            "{\"kind\":\"result\",\"result\":1,\"trace\":{}}",
        ),
        (
            "spec.json",
            r#"{"$schema":"https://agentfirstkit.com/spec/agent-first-data/cli-spec-v3.schema.json","name":"console","lifecycle_output":{"kind":"raw"},
                "commands":[{"command_path":[],"arguments":[],"combinations":[
                 {"combination_id":"run","action_id":"run","output":{"kind":"raw"}}]}]}"#,
        ),
        ("s/SKILL.md", "---\nname: s\ndescription: d\n---\nbody\n"),
        ("bool.json", r#"{"a":true,"b":false}"#),
        ("guarded.sh", "afdata read --raw d.json\n"),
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
        assert_eq!(output.status.code(), Some(1), "{action}: {output:?}");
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
            assert_eq!(output.status.code(), Some(1), "{action}: {output:?}");
        } else {
            let output = run(dir.path(), failing);
            let code = output.status.code().unwrap();
            assert!(code != 0 && code != 2, "{action}: {output:?}");
            assert!(!output.stderr.is_empty(), "{action}: {output:?}");
        }
    }
}

#[test]
fn fields_and_values_survive_a_shell_array() {
    let script = r#"
        label='two  words'
        args=(object --raw --field '' '' --field 'a=b' "$label" --field 'k 1' --text=--x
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

#[cfg(feature = "yaml")]
#[test]
fn script_examples_run_as_published() {
    let work = tempfile::tempdir().unwrap();
    let dir = work.path();
    let install = run(dir, &["skill", "install", "--skills-dir", SKILLS]);
    assert!(install.status.success(), "{install:?}");
    let installed = dir.join(SKILLS).join("agent-first-data");
    let bash = include_str!("../docs/script-examples.md");
    let workflows = std::fs::read_to_string(installed.join("references/workflows.md")).unwrap();
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_afdata"))
        .parent()
        .unwrap();
    let mut paths = vec![bin.to_owned()];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(paths).unwrap();
    let fence = "```";
    let mut examples = 0;
    let mut repeated_flags = Vec::new();
    let python = workflows
        .split(fence)
        .skip(1)
        .step_by(2)
        .filter(|block| block.starts_with("python\n"));
    for block in bash.split(fence).skip(1).step_by(2).chain(python) {
        let (language, code) = block.split_once('\n').unwrap();
        let setup = match language {
            "bash" => {
                r#"set -e
file=job.json old=old new=new src=src out=out dir=src report=list.json config=config.json
"#
            }
            "python" => "config, target, src, out = 'config.json', 'job.json', 'src', 'out'\n",
            _ => continue,
        };
        let temp = tempfile::tempdir_in(dir).unwrap();
        let cwd = temp.path();
        for subdir in ["src", "out"] {
            std::fs::create_dir(cwd.join(subdir)).unwrap();
        }
        for (name, value) in [
            ("job.json", r#"{"mode":"draft","keep":"old"}"#),
            ("app.json", r#"{"mode":"draft"}"#),
            ("flag.json", r#"{ "active": false }"#),
            ("config.yaml", "pool:\r\n  size: 8 # workers\r\n"),
            ("service.toml", "[server]\nhost = \"old\" # local\n"),
            ("config.json", r#"{"enabled":true,"approved":true}"#),
            (
                "groups.json",
                r#"[{"members":[{"name":"b","active":true},{"name":"a","active":true},{"name":"b","active":true},{"name":"z","active":false}]}]"#,
            ),
            ("jobs.csv", "id,state\n\"x,y\",ok\nz,skip\n"),
            ("rows.jsonl", "{\"id\":1,\"size\":2}\n"),
            ("src/a", "one"),
            ("src/b", "two"),
            ("src/.a.txt", "hidden"),
        ] {
            std::fs::write(cwd.join(name), value).unwrap();
        }
        std::fs::write(cwd.join("example"), format!("{setup}{code}")).unwrap();
        let run_example = || {
            let program = if language == "bash" {
                "/bin/bash"
            } else {
                "python3"
            };
            Command::new(program)
                .current_dir(cwd)
                .env("PATH", &path)
                .env("AFDATA_BIN", env!("CARGO_BIN_EXE_afdata"))
                .arg("example")
                .output()
                .unwrap()
        };
        let output = run_example();
        assert!(output.status.success(), "{output:?}");
        let contents = |name: &str| std::fs::read_to_string(cwd.join(name)).unwrap();
        if code.contains("flag.json") {
            let enabled = r#"{ "active": true }"#;
            assert_eq!(contents("flag.json"), enabled);
            let repeat = run_example();
            repeated_flags.push(repeat.status.success());
            if repeat.status.success() {
                let event: serde_json::Value = serde_json::from_slice(&repeat.stdout).unwrap();
                assert_eq!(event["result"]["changed"], false);
            }
            assert_eq!(contents("flag.json"), enabled);
            for invalid in [r#"{"active":"false"}"#, "{}", "{"] {
                std::fs::write(cwd.join("flag.json"), invalid).unwrap();
                assert!(!run_example().status.success());
                assert_eq!(contents("flag.json"), invalid);
            }
        } else if language == "python" && code.contains("--files") {
            assert_eq!(contents("out/a"), "one");
            assert_eq!(contents("out/b"), "two");
        } else if code.contains("config.yaml") {
            assert_eq!(contents("config.yaml"), "pool:\r\n  size: 16 # workers\r\n");
            assert_eq!(contents("app.json"), r#"{"mode":"ready"}"#);
            assert_eq!(
                contents("service.toml"),
                "[server]\nhost = \"localhost\" # local\n"
            );
            assert_eq!(contents("job.json"), r#"{"mode":"draft","keep":"new"}"#);
        } else if code.contains("query") {
            assert_eq!(contents("names.json").trim(), r#"["a","b"]"#);
            assert_eq!(
                contents("ready.csv").replace("\r\n", "\n"),
                "job\n\"x,y\"\n"
            );
            assert_eq!(output.stdout, b"1\t2\n");
        } else if code.contains("file list") {
            assert_eq!(contents("list.json").trim(), r#"[".a.txt"]"#);
            assert_eq!(contents("out/a"), "one");
            assert_eq!(contents("out/b"), "two");
            assert_eq!(contents("out/single"), "one");
        } else {
            assert_eq!(contents("job.json"), r#"{"mode":"ready","keep":"old"}"#);
        }
        examples += 1;
    }
    assert_eq!(repeated_flags, [true, false]);
    assert_eq!(examples, 8);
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
        if verb == "install" {
            let installed = dir.path().join(SKILLS).join("agent-first-data");
            let body = std::fs::read_to_string(installed.join("SKILL.md")).unwrap();
            // Installation adds its ownership record just below the front matter.
            let source = include_str!("../skills/agent-first-data/SKILL.md");
            let (front, content) = source.split_once("\n---\n").unwrap();
            assert!(body.starts_with(front) && body.ends_with(content));
            for name in body
                .split("](references/")
                .skip(1)
                .filter_map(|s| s.split_once(')').map(|v| v.0))
                .map(|link| link.split_once('#').map_or(link, |(file, _)| file))
            {
                let relative = std::path::Path::new("references").join(name);
                let expected = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("skills/agent-first-data")
                    .join(&relative);
                assert_eq!(
                    std::fs::read(installed.join(relative)).unwrap(),
                    std::fs::read(expected).unwrap()
                );
            }
            let config = dir.path().join("app.json");
            std::fs::write(&config, r#"{"enabled":false}"#).unwrap();
            assert!(
                run(
                    dir.path(),
                    &[
                        "set",
                        "app.json",
                        "/enabled",
                        "--require-type",
                        "boolean",
                        "--json",
                        "true"
                    ]
                )
                .status
                .success()
            );
        }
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
        let help = &event["result"]["help"];
        // Shared numeric options can be declared by their default alone.
        for scope in std::iter::once(help).chain(help["shapes"].as_array().into_iter().flatten()) {
            for (name, value) in scope["defaults"].as_object().into_iter().flatten() {
                if name.starts_with("--") && value.is_number() {
                    assert_ne!(
                        arity.insert(name.clone(), true),
                        Some(false),
                        "{name} in {action}"
                    );
                }
            }
        }
        let usages = help["shapes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| &s["usage"]);
        for syntax in usages.chain(help["options"].as_array().into_iter().flatten()) {
            // Alternatives are glued with `|`, which separates words like a space.
            let usage = syntax.as_str().unwrap().replace('|', " | ");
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
                if name == "--number" {
                    assert_eq!(valued, action == "summarize");
                    continue;
                }
                if name == "--all" {
                    assert_eq!(
                        valued,
                        action.starts_with("bool ") || action.starts_with("assert "),
                        "{action}"
                    );
                    continue;
                }
                let previous = arity.insert(name.clone(), valued);
                assert!(
                    previous.is_none_or(|previous| previous == valued),
                    "{name} in {action}"
                );
            }
        }
    }
    assert_eq!(arity.get("--field"), Some(&true));
    assert_eq!(arity.get("--max-input-bytes"), Some(&true));
    assert_eq!(arity.get("--read-sources"), Some(&false));
}
