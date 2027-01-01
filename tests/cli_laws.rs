//! Laws of the document CLI, checked over generated documents, keys, paths and
//! values. The generator is a small seeded PRNG, so every run visits the same
//! cases and a failure names the seed that reproduces it.

#![cfg(all(
    unix,
    feature = "cli",
    feature = "toml",
    feature = "yaml",
    feature = "dotenv",
    feature = "ini"
))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use agent_first_data::document::{Format, Value};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const ROUNDS: u64 = 60;

/// xorshift64*.
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % bound
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

fn run(args: &[&str], stdin: &[u8], dir: &Path) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_afdata"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A refused call may exit before reading.
    let _ = child.stdin.take().unwrap().write_all(stdin);
    child.wait_with_output().unwrap()
}

/// Pieces that have meaning in some path, format, shell or protocol syntax.
const PIECES: &[&str] = &[
    "a", "Z", "0", "1", "00", "/", "~", "~0", "~1", "*", "-", ".", " ", "=", "#", ";", ":", "\"",
    "'", "\\", "[", "]", "{", "}", "$", "&", "!", "?", "|", "%", "é", "漢", "😀", "\t",
];

fn key(random: &mut Random) -> String {
    let length = random.below(4);
    (0..length).map(|_| *random.pick(PIECES)).collect()
}

fn scalar(random: &mut Random) -> Value {
    const TEXTS: &[&str] = &[
        "",
        "false",
        "true",
        "null",
        "0",
        "01",
        "1.5",
        "a\nb",
        "back\\slash",
        "\"q\"",
        " pad ",
        "- x",
        "a: b",
        "# no",
        "$HOME",
        "`x`",
        "é漢😀",
        "~",
        "yes",
        "2026-11-08",
        "***",
        "\r\n",
    ];
    const NUMBERS: &[&str] = &[
        "0",
        "-1",
        "42",
        "9223372036854775807",
        "18446744073709551615",
        "99999999999999999999999",
        "1.5",
        "-0.0",
        "1e3",
        "0.1",
        "0.1000000000000000000001",
        "1.50",
        "1e400",
    ];
    match random.below(5) {
        0 => Value::Null,
        1 => Value::Bool(random.below(2) == 0),
        2 => Format::Json.load(random.pick::<&str>(NUMBERS)).unwrap(),
        _ => Value::String((*random.pick(TEXTS)).to_owned()),
    }
}

fn tree(random: &mut Random, depth: usize) -> Value {
    match if depth == 0 { 0 } else { random.below(4) } {
        2 => Value::Array(
            (0..random.below(4))
                .map(|_| tree(random, depth - 1))
                .collect(),
        ),
        3 => object(random, depth - 1),
        _ => scalar(random),
    }
}

/// An object under plain keys, so that no field name makes anything secret.
fn object(random: &mut Random, depth: usize) -> Value {
    let mut map = BTreeMap::new();
    for _ in 0..random.below(4) {
        let name = random.pick(&["a", "b", "c", "k 1", "d.e"]);
        map.insert((*name).to_owned(), tree(random, depth));
    }
    Value::Object(map)
}

fn json(value: &Value) -> String {
    serde_json::to_string(&serde_json::Value::try_from(value).unwrap()).unwrap()
}

fn parsed(format: Format, bytes: &[u8]) -> Value {
    let text = std::str::from_utf8(bytes).unwrap();
    format.load(text).unwrap_or_else(|error| {
        panic!("{} output does not parse: {error}: {text:?}", format.name())
    })
}

fn refused(output: &Output, context: &str) {
    assert_eq!(
        output.status.code().map(|c| c == 1 || c == 2),
        Some(true),
        "{context}: {output:?}"
    );
    assert!(output.stdout.is_empty(), "{context}: {output:?}");
}

#[test]
fn path_encoding_and_decoding_are_inverse() {
    let dir = tempfile::tempdir().unwrap();
    for seed in 0..ROUNDS {
        let random = &mut Random::new(seed);
        let segments: Vec<String> = (0..1 + random.below(3)).map(|_| key(random)).collect();
        let mut argv = vec!["path", "--raw", "--"];
        argv.extend(segments.iter().map(String::as_str));
        let output = run(&argv, b"", dir.path());
        assert!(output.status.success(), "seed {seed}: {output:?}");
        let path = String::from_utf8(output.stdout).unwrap();

        let document = segments
            .iter()
            .rev()
            .fold(Value::String("leaf".to_owned()), |inner, name| {
                Value::Object(BTreeMap::from([(name.clone(), inner)]))
            });
        let output = run(
            &["read", "--raw", "--to", "text", "-", &path],
            json(&document).as_bytes(),
            dir.path(),
        );
        assert_eq!(
            output.stdout, b"leaf",
            "seed {seed}: {segments:?} {output:?}"
        );
    }
}

#[test]
fn listed_paths_and_keys_read_back() {
    let dir = tempfile::tempdir().unwrap();
    for seed in 0..ROUNDS {
        let random = &mut Random::new(seed);
        let parent = key(random);
        let mut children = BTreeMap::new();
        for index in 0..random.below(5) {
            let mut name = key(random);
            if random.below(6) == 0 {
                name.push('\n');
            }
            children.insert(name, Value::String(format!("v{index}")));
        }
        let document = json(&Value::Object(BTreeMap::from([(
            parent.clone(),
            Value::Object(children.clone()),
        )])));
        let path = agent_first_data::document::join_path(&[parent]);

        let list = |command| {
            let output = run(
                &[command, "--raw", "-", &path, "--to", "nul"],
                document.as_bytes(),
                dir.path(),
            );
            assert!(output.status.success(), "seed {seed}: {output:?}");
            let text = String::from_utf8(output.stdout).unwrap();
            text.split_terminator('\0')
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let names = list("keys");
        assert_eq!(
            names,
            children.keys().cloned().collect::<Vec<_>>(),
            "seed {seed}"
        );
        for (child, name) in list("paths").iter().zip(&names) {
            let output = run(
                &["read", "--raw", "-", child],
                document.as_bytes(),
                dir.path(),
            );
            assert!(output.status.success(), "seed {seed}: {child:?} {output:?}");
            assert_eq!(
                parsed(Format::Json, &output.stdout),
                children[name],
                "seed {seed}"
            );
        }

        // Line framing either carries every name whole or writes nothing.
        let output = run(
            &["keys", "--raw", "--to", "lines", "-", &path],
            document.as_bytes(),
            dir.path(),
        );
        if names.iter().any(|name| name.contains('\n')) {
            refused(&output, "a name with a newline");
        } else {
            let lines: String = names.iter().map(|name| format!("{name}\n")).collect();
            assert_eq!(output.stdout, lines.as_bytes(), "seed {seed}");
        }
    }
}

const EDITABLE: &[(Format, &str, &str)] = &[
    (
        Format::Json,
        "d.json",
        "{\n  \"list\": [1],\n  \"keep\": \"x\"\n}\n",
    ),
    (Format::Toml, "d.toml", "# keep\nlist = [1]\nkeep = \"x\"\n"),
    (Format::Yaml, "d.yaml", "# keep\nlist:\n  - 1\nkeep: x\n"),
];

#[test]
fn a_set_value_reads_back_and_setting_it_again_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut accepted = 0;
    for seed in 0..ROUNDS * 2 {
        let random = &mut Random::new(seed);
        let &(_, file, source) = random.pick(EDITABLE);
        let value = tree(random, 2);
        let path = *random.pick(&["/new", "/keep", "/list/0", "/deep/er"]);
        let file_path = dir.path().join(file);
        std::fs::write(&file_path, source).unwrap();

        let literal = format!("--json={}", json(&value));
        let argv = ["set", file, path, &literal, "--replace"];
        let first = run(&argv, b"", dir.path());
        let after = std::fs::read_to_string(&file_path).unwrap();
        if !first.status.success() {
            refused(&first, "set");
            assert_eq!(after, source, "seed {seed}: refused, yet written");
            continue;
        }
        accepted += 1;
        let read = run(&["read", "--raw", file, path], b"", dir.path());
        assert!(read.status.success(), "seed {seed}: {read:?} {after}");
        assert!(
            parsed(Format::Json, &read.stdout).equivalent(&value),
            "seed {seed}: {file} {path} {literal}: {read:?} {after}"
        );

        let again = run(&argv, b"", dir.path());
        assert!(again.status.success(), "seed {seed}: {again:?}");
        assert!(
            String::from_utf8_lossy(&again.stdout).contains("\"changed\":false"),
            "seed {seed}: {file} {path} {literal}: {again:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            after,
            "seed {seed}"
        );
    }
    assert!(accepted > ROUNDS, "too few edits succeeded: {accepted}");
}

#[test]
fn add_appends_exactly_one_element() {
    let dir = tempfile::tempdir().unwrap();
    let mut accepted = 0;
    for seed in 0..ROUNDS {
        let random = &mut Random::new(seed);
        let &(format, file, source) = random.pick(EDITABLE);
        std::fs::write(dir.path().join(file), source).unwrap();
        let mut expected = vec![Value::Integer(1)];
        for _ in 0..3 {
            // A repeated element is still a new element.
            let value = if random.below(3) == 0 {
                expected[0].clone()
            } else {
                tree(random, 1)
            };
            let before = std::fs::read_to_string(dir.path().join(file)).unwrap();
            let literal = format!("--json={}", json(&value));
            let output = run(&["add", file, "/list", &literal], b"", dir.path());
            let after = std::fs::read_to_string(dir.path().join(file)).unwrap();
            if !output.status.success() {
                refused(&output, "add");
                assert_eq!(after, before, "seed {seed}");
                continue;
            }
            accepted += 1;
            expected.push(value);
            let list = parsed(format, after.as_bytes())
                .get("list")
                .unwrap()
                .clone();
            assert!(
                list.equivalent(&Value::Array(expected.clone())),
                "seed {seed}: {file} {literal}: {after}"
            );
        }
    }
    assert!(accepted > ROUNDS, "too few appends succeeded: {accepted}");
}

#[test]
fn after_unset_the_path_is_absent() {
    let dir = tempfile::tempdir().unwrap();
    for seed in 0..ROUNDS {
        let random = &mut Random::new(seed);
        let mut map = BTreeMap::new();
        for _ in 0..1 + random.below(4) {
            map.insert(key(random), scalar(random));
        }
        let name = map.keys().nth(random.below(map.len())).unwrap().clone();
        let path = agent_first_data::document::join_path(&[name]);
        std::fs::write(dir.path().join("d.json"), json(&Value::Object(map))).unwrap();

        let has = |dir| {
            run(&["assert", "has", "d.json", &path], b"", dir)
                .status
                .code()
        };
        assert_eq!(has(dir.path()), Some(0), "seed {seed}");
        let output = run(&["unset", "d.json", &path], b"", dir.path());
        assert!(output.status.success(), "seed {seed}: {output:?}");
        assert_eq!(has(dir.path()), Some(1), "seed {seed}");
        let after = std::fs::read(dir.path().join("d.json")).unwrap();
        let again = run(&["unset", "d.json", &path], b"", dir.path());
        assert!(String::from_utf8_lossy(&again.stdout).contains("\"changed\":false"));
        assert_eq!(std::fs::read(dir.path().join("d.json")).unwrap(), after);
    }
}

#[test]
fn a_new_encoding_is_faithful_or_refused() {
    let dir = tempfile::tempdir().unwrap();
    let formats = [
        Format::Json,
        Format::Toml,
        Format::Yaml,
        Format::Dotenv,
        Format::Ini,
    ];
    let mut accepted = [0; 5];
    for seed in 0..ROUNDS * 3 {
        let random = &mut Random::new(seed);
        let depth = random.below(3);
        let value = object(random, depth);
        let index = random.below(formats.len());
        let format = formats[index];
        let output = run(
            &["read", "--raw", "-", "--to", format.cli_name()],
            json(&value).as_bytes(),
            dir.path(),
        );
        if !output.status.success() {
            refused(&output, format.name());
            assert_ne!(
                format,
                Format::Json,
                "seed {seed}: JSON holds every JSON value"
            );
            continue;
        }
        accepted[index] += 1;
        let back = run(
            &["read", "--raw", "-", "--input-format", format.cli_name()],
            &output.stdout,
            dir.path(),
        );
        assert!(back.status.success(), "seed {seed}: {back:?}");
        assert!(
            parsed(Format::Json, &back.stdout).equivalent(&value),
            "seed {seed}: {} changed {}: {output:?} {back:?}",
            format.name(),
            json(&value)
        );
    }
    assert!(accepted.iter().all(|&count| count > 0), "{accepted:?}");
}

const CANARY: &str = "CANARY7f3a";

#[test]
fn raw_reads_and_diagnostics_never_leak_a_planted_secret() {
    let dir = tempfile::tempdir().unwrap();
    for seed in 0..ROUNDS * 4 {
        let random = &mut Random::new(seed);
        let secret = Value::String(CANARY.to_owned());
        let nested = Value::Object(BTreeMap::from([(format!("{CANARY}k"), secret.clone())]));
        let planted = match random.below(4) {
            0 => ("api_secret", secret.clone()),
            1 => ("vault_secret", nested),
            2 => (
                "home_url",
                Value::String(format!("https://u:{CANARY}@example.com/x")),
            ),
            _ => ("pin", secret.clone()),
        };
        let row = Value::Object(BTreeMap::from([
            ("id".to_owned(), Value::String("r".to_owned())),
            (planted.0.to_owned(), planted.1),
        ]));
        let document = json(&Value::Object(BTreeMap::from([
            ("rows".to_owned(), Value::Array(vec![row])),
            ("plain".to_owned(), Value::String("p".to_owned())),
        ])));

        let base = format!("/rows/0/{}", planted.0);
        let path = random
            .pick(&[
                String::new(),
                "/rows".to_owned(),
                "/rows/0".to_owned(),
                base.clone(),
                format!("{base}/{CANARY}x"),
                format!("{base}/0"),
            ])
            .clone();
        let command = *random.pick(&[
            "get", "read", "value", "values", "has", "equals", "type", "count", "keys", "paths",
            "each",
        ]);
        let mut argv = match command {
            "each" => vec!["raw", "values", "-", "", "--each", &path],
            "has" => vec!["assert", "has", "-", &path, "--not"],
            "equals" => vec!["assert", "equals", "-", &path, "--equals-json", "null"],
            _ => vec![command, "-", &path],
        };
        argv.extend(["--secret-name", "pin"]);
        // Identifying rows by the planted field must not disclose it either.
        if random.below(3) == 0 && path.starts_with("/rows") {
            argv.extend(["--id-at", "/rows", "--id-field", planted.0]);
        }
        let output = run(&argv, document.as_bytes(), dir.path());
        for stream in [&output.stdout, &output.stderr] {
            // The one name the caller typed may come back; nothing else may.
            let text = String::from_utf8_lossy(stream).replace(&format!("{CANARY}x"), "");
            assert!(!text.contains(CANARY), "seed {seed}: {argv:?} -> {text}");
        }
    }
}

#[test]
fn a_rejected_edit_leaves_every_byte() {
    let dir = tempfile::tempdir().unwrap();
    let mut rejected = 0;
    for seed in 0..ROUNDS * 3 {
        let random = &mut Random::new(seed);
        let &(_, file, source) = random.pick(EDITABLE);
        let file_path = dir.path().join(file);
        std::fs::write(&file_path, source).unwrap();
        let path = *random.pick(&[
            "",
            "/",
            "/list",
            "/list/0",
            "/list/9",
            "/list/-",
            "/list/00",
            "/keep",
            "/keep/x",
            "/absent",
            "/absent/x",
            "/~",
            "bare",
            "/x_secret",
        ]);
        let literal = format!("--json={}", json(&tree(random, 2)));
        let argv: Vec<&str> = match random.below(4) {
            0 => vec!["set", file, path, &literal],
            1 => vec!["set", file, path, "text"],
            2 => vec!["add", file, path, &literal],
            _ => vec!["unset", file, path],
        };
        let output = run(&argv, b"", dir.path());
        let after = std::fs::read_to_string(&file_path).unwrap();
        if !output.status.success() {
            rejected += 1;
            refused(&output, "edit");
            assert_eq!(after, source, "seed {seed}: {argv:?}");
        }
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            EDITABLE
                .iter()
                .filter(|(_, name, _)| dir.path().join(name).exists())
                .count(),
            "seed {seed}: a temporary file stayed behind"
        );
    }
    assert!(rejected > ROUNDS, "too few rejections: {rejected}");
}
