//! `afdata file` and `afdata text` as a program sees them, and the parts of the
//! `file` module only Rust can reach.

#![cfg(all(feature = "cli", feature = "file"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use agent_first_data::file::ExistingTarget;
use agent_first_data::file::{self, Guard};
use serde_json::{Value, json};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Dir {
    temp: tempfile::TempDir,
}

impl Dir {
    fn new() -> Self {
        Self {
            temp: tempfile::tempdir().unwrap(),
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let path = self.at(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.at(name)).unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_afdata"));
        command
            .args(args)
            .current_dir(self.temp.path())
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"].take()
    }

    /// The error of a call that must exit `status` with `code`.
    fn refused(&self, args: &[&str], status: i32, code: &str) -> Value {
        failure(&self.run(args), status, code)
    }
}

fn failure(output: &Output, status: i32, code: &str) -> Value {
    assert_eq!(
        output.status.code(),
        Some(i32::from(status != 0)),
        "{output:?}"
    );
    assert!(output.stdout.is_empty(), "{output:?}");
    let error = serde_json::from_slice::<Value>(&output.stderr).unwrap()["error"].take();
    assert_eq!(error["code"], code, "{output:?}");
    error
}

const UNSUPPORTED: &str = "file_unsupported_operation";

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

#[cfg(unix)]
fn chmod(path: &Path, bits: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

// ═══════════════════════════════════════════
// Targets
// ═══════════════════════════════════════════

#[test]
fn metadata_filters_are_shared_by_scans_and_writes() {
    use std::time::{Duration, UNIX_EPOCH};
    let d = Dir::new();
    let stamp = UNIX_EPOCH + Duration::from_secs(1_704_067_200);
    let set_time = |path: PathBuf, t| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(t)
            .unwrap()
    };
    set_time(d.write("in/a.json", r#"{"n":1}"#), stamp);
    set_time(d.write("in/small.json", "{}"), stamp);
    set_time(d.write("in/large.json", r#"{"n":30}"#), stamp);
    set_time(
        d.write("in/b.json", r#"{"n":2}"#),
        stamp + Duration::from_secs(1),
    );
    set_time(
        d.write("in/c.json", r#"{"n":3}"#),
        stamp - Duration::from_secs(1),
    );
    let criteria = [
        "--min-bytes",
        "7",
        "--max-bytes",
        "7",
        "--modified-since",
        "2024-01-01T00:00:00Z",
        "--modified-before",
        "2024-01-01T01:00:01+01:00",
    ];
    let filtered = |args: &[&str]| {
        let output = d.command(args).args(criteria).output().unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(
        filtered(&["file", "list", "--raw", "in", "--relative"]),
        json!(["a.json"])
    );
    assert_eq!(
        filtered(&["query", "--raw", "--directory", "in", "--select", "/n"]),
        json!([1])
    );
    assert_eq!(
        filtered(&["summarize", "--raw", "--directory", "in", "--number", "/n"])[0]["sum"],
        1
    );
    fs::create_dir(d.at("out")).unwrap();
    fs::File::options()
        .write(true)
        .open(d.at("in/a.json"))
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(stamp))
        .unwrap();
    filtered(&[
        "file",
        "stage",
        "--directory",
        "in",
        "--destination",
        "out",
        "--preserve",
        "times",
    ]);
    assert_eq!(
        fs::metadata(d.at("out/a.json"))
            .unwrap()
            .modified()
            .unwrap(),
        stamp
    );
    assert_eq!(fs::read_dir(d.at("out")).unwrap().count(), 1);
    assert_eq!(
        fs::metadata(d.at("out/a.json"))
            .unwrap()
            .accessed()
            .unwrap(),
        stamp
    );
    filtered(&[
        "plan",
        "apply",
        "--directory",
        "in",
        "--set",
        "/n",
        "--json",
        "9",
    ]);
    assert_eq!(d.text("in/a.json"), r#"{"n":9}"#);
    assert_eq!(d.text("in/b.json"), r#"{"n":2}"#);
    for extra in [
        vec!["--modified-before", "yesterday"],
        vec!["--min-bytes", "3", "--max-bytes", "2"],
        vec!["--permissions", "988"],
    ] {
        let output = d
            .command(&["file", "list", "--raw", "missing"])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
    }
}

#[cfg(unix)]
#[test]
fn exact_mode_and_explicit_metadata_survive_copy() {
    use std::os::unix::fs::MetadataExt;
    use std::time::{Duration, UNIX_EPOCH};
    let d = Dir::new();
    let a = d.write("src/sub/a", "example");
    let b = d.write("src/b", "other");
    chmod(&a, 0o640);
    chmod(&b, 0o600);
    let stamp = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let time = fs::FileTimes::new().set_modified(stamp).set_accessed(stamp);
    let output = d.run(&[
        "file",
        "list",
        "--raw",
        "src",
        "--recursive",
        "--permissions",
        "0640",
        "--relative",
    ]);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!(["sub/a"])
    );
    for (src, dst, check) in [("src/sub/a", "one", "one"), ("src", "tree", "tree/sub/a")] {
        for path in [&a, &d.at("src/sub")] {
            fs::File::open(path).unwrap().set_times(time).unwrap();
        }
        d.ok(&[
            "file",
            "copy",
            src,
            dst,
            "--preserve",
            "times",
            "--preserve",
            "owner",
            "--preserve",
            "acl",
        ]);
        let original = fs::metadata(&a).unwrap();
        let copy = fs::metadata(d.at(check)).unwrap();
        assert_eq!((copy.uid(), copy.gid()), (original.uid(), original.gid()));
        assert_eq!(mode(&d.at(check)), 0o640);
        assert_eq!(copy.modified().unwrap(), stamp);
        assert_eq!(copy.accessed().unwrap(), stamp);
        assert_eq!(d.text(check), "example");
    }
    assert_eq!(
        fs::metadata(d.at("tree/sub")).unwrap().accessed().unwrap(),
        stamp
    );
    assert_eq!(
        fs::metadata(d.at("tree/sub")).unwrap().modified().unwrap(),
        stamp
    );
    let output = d.run(&[
        "file",
        "copy",
        "src/b",
        "one",
        "--replace",
        "--preserve",
        "owner",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(d.text("one"), "example");
}

#[cfg(target_os = "macos")]
#[test]
fn explicit_acl_preservation_copies_an_access_entry() {
    let d = Dir::new();
    let file = d.write("source", "original");
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "everyone allow readattr"])
            .arg(file)
            .status()
            .unwrap()
            .success()
    );
    d.ok(&["file", "copy", "source", "dest", "--preserve", "acl"]);
    let list = Command::new("/bin/ls")
        .arg("-le")
        .arg(d.at("dest"))
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&list.stdout).contains("everyone allow readattr"),
        "{list:?}"
    );
    assert_eq!(d.text("dest"), "original");
}

#[cfg(target_os = "macos")]
#[test]
fn explicit_acl_preservation_does_not_add_inherited_permissions() {
    let d = Dir::new();
    d.write("source", "plain");
    fs::create_dir(d.at("out")).unwrap();
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "everyone allow readattr,file_inherit"])
            .arg(d.at("out"))
            .status()
            .unwrap()
            .success()
    );
    let has_entry = |name| {
        let list = Command::new("/bin/ls")
            .arg("-le")
            .arg(d.at(name))
            .output()
            .unwrap();
        assert!(list.status.success());
        String::from_utf8_lossy(&list.stdout).contains("everyone")
    };
    d.write("out/control", "control");
    assert!(has_entry("out/control"));
    assert!(!has_entry("source"));
    d.ok(&["file", "copy", "source", "out/copy", "--preserve", "acl"]);
    assert!(!has_entry("out/copy"));
}

#[test]
fn an_existing_target_of_any_kind_is_refused_and_untouched() {
    for verb in ["copy", "rename"] {
        for source in ["file", "tree"] {
            let dir = Dir::new();
            dir.write("file", "new");
            dir.write("tree/inner", "new");
            dir.write("old", "old");
            dir.write("full/keep", "old");
            fs::create_dir(dir.at("empty")).unwrap();
            let mut targets = vec![
                ("old", "file"),
                ("full", "directory"),
                ("empty", "directory"),
            ];
            if cfg!(unix) {
                #[cfg(unix)]
                std::os::unix::fs::symlink("nowhere", dir.at("dangling")).unwrap();
                targets.push(("dangling", "symlink"));
            }
            let before = dir.names();
            for (target, kind) in targets {
                let error = dir.refused(&["file", verb, source, target], 1, "file_target_exists");
                assert_eq!(error["target_kind"], kind);
                assert_eq!(
                    error["hint"].as_str().unwrap().contains("DIRECTORY/NAME"),
                    kind == "directory"
                );
            }
            assert_eq!(dir.names(), before, "{verb} {source}");
            assert_eq!(dir.text("file"), "new");
            assert_eq!(dir.text("tree/inner"), "new");
            assert_eq!(dir.text("old"), "old");
            assert_eq!(fs::read_dir(dir.at("full")).unwrap().count(), 1);
            assert_eq!(fs::read_dir(dir.at("empty")).unwrap().count(), 0);
        }
    }
}

#[test]
fn copying_a_directory_twice_fails_instead_of_nesting() {
    let dir = Dir::new();
    dir.write("src/a/b", "text");
    fs::create_dir(dir.at("src/empty")).unwrap();
    let result = dir.ok(&["file", "copy", "src", "dst"]);
    assert_eq!(result["code"], "file_copied");
    assert_eq!(result["replaced"], false);
    assert!(Path::new(result["target_path"].as_str().unwrap()).ends_with("dst"));
    dir.refused(&["file", "copy", "src", "dst"], 1, "file_target_exists");
    assert_eq!(dir.text("dst/a/b"), "text");
    assert!(dir.at("dst/empty").is_dir());
    assert!(!dir.at("dst/src").exists());
    assert_eq!(dir.names(), ["dst", "src"]);
}

#[test]
fn a_target_is_the_final_path_and_its_parent_must_exist() {
    let dir = Dir::new();
    dir.write("f", "x");
    fs::create_dir(dir.at("d")).unwrap();
    for verb in ["copy", "rename"] {
        for target in ["d/", "new/", "d/."] {
            dir.refused(
                &["file", verb, "f", target],
                2,
                "cli_invalid_argument_value",
            );
        }
        dir.refused(&["file", verb, "", "new"], 2, "cli_invalid_argument_value");
        dir.refused(&["file", verb, "f", "absent/f"], 1, "file_io_failed");
        dir.refused(&["file", verb, "d", "f/new"], 1, "file_io_failed");
        dir.refused(&["file", verb, "absent", "new"], 1, "file_io_failed");
        for target in ["d", "d/sub"] {
            dir.refused(&["file", verb, "d", target], 1, UNSUPPORTED);
        }
    }
    assert_eq!(dir.names(), ["d", "f"]);
    assert_eq!(fs::read_dir(dir.at("d")).unwrap().count(), 0);
}

#[test]
fn a_file_is_neither_copied_nor_renamed_onto_itself() {
    let dir = Dir::new();
    dir.write("f", "x");
    for verb in ["copy", "rename"] {
        for args in [&["f", "f"][..], &["f", "./f", "--replace"]] {
            let args = [&["file", verb], args].concat();
            dir.refused(&args, 1, UNSUPPORTED);
        }
    }
    assert_eq!(dir.text("f"), "x");
}

// ═══════════════════════════════════════════
// --replace
// ═══════════════════════════════════════════

#[test]
fn replace_takes_a_file_and_creates_a_missing_one() {
    for (verb, keeps_source) in [("copy", true), ("rename", false)] {
        let dir = Dir::new();
        dir.write("new", "new");
        dir.write("old", "old");
        let result = dir.ok(&["file", verb, "new", "old", "--replace"]);
        assert_eq!(result["replaced"], true);
        assert_eq!(dir.text("old"), "new");
        assert_eq!(dir.at("new").exists(), keeps_source);

        let result = dir.ok(&["file", verb, "old", "fresh", "--replace"]);
        assert_eq!(result["replaced"], false);
        assert_eq!(dir.text("fresh"), "new");
    }
}

#[test]
fn replace_never_involves_a_directory() {
    for verb in ["copy", "rename"] {
        let dir = Dir::new();
        dir.write("file", "f");
        dir.write("tree/a", "a");
        fs::create_dir(dir.at("empty")).unwrap();
        for (source, target) in [("file", "empty"), ("tree", "empty"), ("tree", "file")] {
            dir.refused(&["file", verb, source, target, "--replace"], 1, UNSUPPORTED);
        }
        assert_eq!(dir.names(), ["empty", "file", "tree"]);
        assert_eq!(dir.text("file"), "f");
    }
}

#[cfg(unix)]
#[test]
fn replace_keeps_the_permissions_of_the_replaced_file() {
    for verb in ["copy", "rename"] {
        let dir = Dir::new();
        chmod(&dir.write("new", "new"), 0o644);
        chmod(&dir.write("old", "old"), 0o600);
        dir.ok(&["file", verb, "new", "old", "--replace"]);
        assert_eq!(dir.text("old"), "new");
        assert_eq!(mode(&dir.at("old")), 0o600, "{verb}");
    }
}

#[cfg(unix)]
#[test]
fn replace_refuses_links_at_the_target() {
    for verb in ["copy", "rename"] {
        let dir = Dir::new();
        dir.write("new", "new");
        dir.write("old", "old");
        fs::hard_link(dir.at("old"), dir.at("hard")).unwrap();
        std::os::unix::fs::symlink("old", dir.at("soft")).unwrap();
        for target in ["hard", "soft"] {
            dir.refused(&["file", verb, "new", target, "--replace"], 1, UNSUPPORTED);
        }
        assert_eq!(dir.text("old"), "old");
        assert_eq!(dir.names(), ["hard", "new", "old", "soft"]);
    }
}

// ═══════════════════════════════════════════
// Sources
// ═══════════════════════════════════════════

#[cfg(unix)]
#[test]
fn a_linked_or_special_source_is_refused() {
    let dir = Dir::new();
    dir.write("real/a", "a");
    std::os::unix::fs::symlink("real", dir.at("link")).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(dir.at("pipe"))
            .status()
            .unwrap()
            .success()
    );
    for verb in ["copy", "rename"] {
        for source in ["link", "link/", "link/.", "pipe"] {
            dir.refused(&["file", verb, source, "new"], 1, UNSUPPORTED);
        }
    }
    fs::rename(dir.at("pipe"), dir.at("real/pipe")).unwrap();
    dir.refused(&["file", "copy", "real", "new"], 1, UNSUPPORTED);
    assert_eq!(dir.names(), ["link", "real"]);
}

#[cfg(unix)]
#[test]
fn a_copied_directory_keeps_links_and_permissions() {
    let dir = Dir::new();
    chmod(&dir.write("src/tool", "run"), 0o755);
    chmod(&dir.write("src/locked/a", "a"), 0o400);
    std::os::unix::fs::symlink("../elsewhere", dir.at("src/link")).unwrap();
    chmod(&dir.at("src/locked"), 0o500);
    chmod(&dir.at("src"), 0o550);

    dir.ok(&["file", "copy", "src", "dst"]);
    let copied = [
        mode(&dir.at("dst")),
        mode(&dir.at("dst/tool")),
        mode(&dir.at("dst/locked")),
        mode(&dir.at("dst/locked/a")),
    ];
    let link = fs::read_link(dir.at("dst/link")).unwrap();
    for root in ["src", "dst"] {
        chmod(&dir.at(root), 0o755);
        chmod(&dir.at(root).join("locked"), 0o755);
    }
    assert_eq!(copied, [0o550, 0o755, 0o500, 0o400]);
    assert_eq!(link, Path::new("../elsewhere"));
}

#[cfg(unix)]
#[test]
fn a_copy_that_fails_midway_leaves_nothing_behind() {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        // Root reads everything, so nothing here would fail.
        return;
    }
    let dir = Dir::new();
    dir.write("src/a", "a");
    dir.write("src/sub/b", "b");
    chmod(&dir.write("src/sub/unreadable", "c"), 0o000);
    chmod(&dir.at("src/sub"), 0o500);
    dir.refused(&["file", "copy", "src", "dst"], 1, "file_io_failed");
    dir.refused(
        &["file", "copy", "src/sub/unreadable", "dst"],
        1,
        "file_io_failed",
    );
    chmod(&dir.at("src/sub"), 0o700);
    assert_eq!(dir.names(), ["src"]);
}

#[test]
fn the_current_directory_can_be_copied_but_not_renamed() {
    let dir = Dir::new();
    dir.write("here/a", "a");
    let here = |args: &[&str]| {
        dir.command(args)
            .current_dir(dir.at("here"))
            .output()
            .unwrap()
    };
    let target = dir.at("there");
    let target = target.to_str().unwrap();
    failure(
        &here(&["file", "rename", ".", target]),
        1,
        "guard_rejected_target",
    );
    let output = here(&["file", "copy", ".", target]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(dir.text("there/a"), "a");
}

// ═══════════════════════════════════════════
// rename
// ═══════════════════════════════════════════

#[test]
fn a_rename_may_change_only_the_case() {
    let dir = Dir::new();
    dir.write("Readme", "text");
    for flags in [&[][..], &["--replace"]] {
        let result = dir.ok(&[&["file", "rename", "Readme", "README"], flags].concat());
        assert_eq!(result["code"], "file_renamed");
        assert_eq!(result["replaced"], false);
        assert_eq!(dir.names(), ["README"]);
        dir.ok(&["file", "rename", "README", "Readme"]);
        assert_eq!(dir.names(), ["Readme"]);
    }
}

#[test]
fn rename_moves_a_directory_whole_and_only_once() {
    let dir = Dir::new();
    dir.write("a/inner", "text");
    fs::create_dir(dir.at("into")).unwrap();
    dir.ok(&["file", "rename", "a", "into/b"]);
    assert_eq!(dir.text("into/b/inner"), "text");
    dir.refused(&["file", "rename", "a", "into/b"], 1, "file_io_failed");
}

/// `/dev/shm` is a filesystem of its own on Linux.
#[cfg(target_os = "linux")]
#[test]
fn a_rename_to_another_volume_is_refused_and_the_hint_works() {
    use std::os::unix::fs::MetadataExt as _;
    let dir = Dir::new();
    let other = tempfile::tempdir_in("/dev/shm").unwrap();
    let device = |path: &Path| fs::metadata(path).unwrap().dev();
    assert_ne!(device(other.path()), device(dir.temp.path()));
    dir.write("file", "f");
    dir.write("tree/a", "a");
    fs::write(other.path().join("old"), "old").unwrap();
    for source in ["file", "tree"] {
        let target = other.path().join(source);
        let target = target.to_str().unwrap();
        let error = dir.refused(&["file", "rename", source, target], 1, UNSUPPORTED);
        assert!(error["hint"].as_str().unwrap().contains("file copy"));
        assert!(!Path::new(target).exists());
        dir.ok(&["file", "copy", source, target]);
        dir.ok(&["file", "remove", source]);
        assert!(Path::new(target).exists());
    }
    chmod(&dir.write("new", "new"), 0o644);
    let old = other.path().join("old");
    chmod(&old, 0o600);
    let args = ["file", "rename", "new", old.to_str().unwrap(), "--replace"];
    dir.refused(&args, 1, UNSUPPORTED);
    assert_eq!(mode(&dir.at("new")), 0o644);
}

/// exFAT has neither an exclusive rename nor hard links.
#[cfg(target_os = "macos")]
#[test]
fn a_filesystem_that_cannot_refuse_an_existing_target_says_so() {
    let hdiutil = |args: &[&str], paths: &[&Path]| {
        let status = Command::new("hdiutil").args(args).args(paths).status();
        assert!(status.unwrap().success(), "hdiutil {args:?}");
    };
    let outer = Dir::new();
    let (image, mount) = (outer.at("volume.dmg"), outer.at("mount"));
    fs::create_dir(&mount).unwrap();
    let create = [
        "create", "-quiet", "-size", "8m", "-fs", "ExFAT", "-volname", "AFDATA",
    ];
    hdiutil(&create, &[&image]);
    let attach = ["attach", "-quiet", "-nobrowse", "-mountpoint"];
    hdiutil(&attach, &[&mount, &image]);
    struct DetachOnDrop(std::path::PathBuf);
    impl Drop for DetachOnDrop {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(&self.0)
                .status();
        }
    }
    let _volume = DetachOnDrop(mount.clone());

    let here = |args: &[&str]| outer.command(args).current_dir(&mount).output().unwrap();
    fs::write(mount.join("f"), "text").unwrap();
    fs::create_dir(mount.join("d")).unwrap();
    for source in ["f", "d"] {
        for verb in ["copy", "rename"] {
            let error = failure(&here(&["file", verb, source, "new"]), 1, UNSUPPORTED);
            assert!(error["hint"].as_str().unwrap().contains("exclusive rename"));
            assert!(!mount.join("new").exists());
        }
    }
    let names = || {
        fs::read_dir(&mount)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
    };
    assert!(!names().any(|name| name.to_string_lossy().contains("tmp")));
    for args in [["file", "copy", "f", "g"], ["file", "rename", "f", "h"]] {
        let output = here(&[&args[..], &["--replace"]].concat());
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(mount.join(args[3])).unwrap(), "text");
    }
}

/// Whoever creates the target while others race for it, exactly one succeeds.
#[test]
fn only_one_of_many_racing_renames_wins() {
    let dir = Dir::new();
    let sources: Vec<_> = (0..16)
        .map(|n| dir.write(&format!("s{n}/inner"), &n.to_string()))
        .map(|inner| inner.parent().unwrap().to_path_buf())
        .collect();
    let guard = Guard::new().under(dir.temp.path());
    let target = guard.check(dir.at("target")).unwrap();
    let barrier = std::sync::Barrier::new(sources.len());
    let (guard, target, barrier) = (&guard, &target, &barrier);
    let results: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = sources
            .iter()
            .map(|source| {
                scope.spawn(move || {
                    let source = guard.check(source).unwrap();
                    barrier.wait();
                    file::rename(&source, target, ExistingTarget::Refuse)
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    for error in results.into_iter().filter_map(Result::err) {
        assert_eq!(error.code(), "file_target_exists");
    }
    assert_eq!(dir.names().len(), sources.len());
}

// ═══════════════════════════════════════════
// Containment
// ═══════════════════════════════════════════

#[test]
fn containment_covers_every_location_that_changes() {
    let dir = Dir::new();
    dir.write("in/a", "a");
    dir.write("out/b", "b");
    let outside = "guard_outside_containment";
    let run = |args: &[&str]| dir.run(&[args, &["--under", "in"]].concat());

    failure(&run(&["file", "rename", "in/a", "out/a"]), 1, outside);
    failure(&run(&["file", "rename", "out/b", "in/b"]), 1, outside);
    failure(&run(&["file", "copy", "in/a", "out/a"]), 1, outside);
    failure(&run(&["file", "remove", "out/b"]), 1, outside);
    failure(&run(&["file", "remove", "in"]), 1, outside);
    failure(&run(&["file", "trash", "out/b"]), 1, outside);
    assert!(run(&["file", "copy", "out/b", "in/b"]).status.success());
    assert!(run(&["file", "rename", "in/b", "in/c"]).status.success());
    assert!(run(&["file", "remove", "in/c"]).status.success());
    assert_eq!(dir.text("in/a"), "a");
    assert_eq!(dir.text("out/b"), "b");
}

#[test]
fn a_rename_source_is_held_to_the_basic_rules() {
    let dir = Dir::new();
    dir.write("d/a", "a");
    for (source, code) in [
        ("  ", "guard_empty_value"),
        ("d/..", "guard_traversal_segment"),
        (".", "guard_rejected_target"),
    ] {
        dir.refused(&["file", "rename", source, "new"], 1, code);
    }
    let home = dir.at("d");
    let output = dir
        .command(&["file", "rename", "d", "new"])
        .env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, &home)
        .output()
        .unwrap();
    failure(&output, 1, "guard_rejected_target");
}

#[cfg(unix)]
#[test]
fn a_newline_is_part_of_a_name() {
    let dir = Dir::new();
    dir.write("in\nto/a\nb", "a");
    let run = |args: &[&str]| dir.ok(&[args, &["--under", "in\nto"]].concat());
    run(&["file", "copy", "in\nto/a\nb", "in\nto/c\n"]);
    run(&["file", "rename", "in\nto/a\nb", "in\nto/d\r\ne"]);
    assert_eq!(dir.text("in\nto/c\n"), "a");
    assert_eq!(dir.text("in\nto/d\r\ne"), "a");
    assert_eq!(run(&["file", "remove", "in\nto/c\n"])["changed"], true);
    assert!(!dir.at("in\nto/c\n").exists());
    assert_eq!(dir.text("in\nto/d\r\ne"), "a");
}

// ═══════════════════════════════════════════
// remove and trash
// ═══════════════════════════════════════════

#[test]
fn remove_states_an_outcome_and_can_be_repeated() {
    let dir = Dir::new();
    dir.write("tree/a/b", "x");
    dir.write("file", "x");
    for target in ["tree", "file"] {
        let first = dir.ok(&["file", "remove", target]);
        assert_eq!(first["code"], "file_removed");
        assert_eq!(first["changed"], true);
        assert_eq!(dir.ok(&["file", "remove", target])["changed"], false);
    }
    assert!(dir.names().is_empty());
}

#[test]
fn remove_deletes_a_read_only_file() {
    let dir = Dir::new();
    for name in ["file", "tree/file"] {
        let path = dir.write(name, "x");
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
    }
    dir.ok(&["file", "remove", "file"]);
    dir.ok(&["file", "remove", "tree"]);
    assert!(dir.names().is_empty());
}

#[test]
fn remove_never_follows_a_link() {
    let dir = Dir::new();
    dir.write("outside/keep", "x");
    fs::create_dir(dir.at("tree")).unwrap();
    for link in ["link", "tree/link"] {
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.at("outside"), dir.at(link)).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(dir.at("outside"), dir.at(link)).unwrap();
    }
    dir.ok(&["file", "remove", "link"]);
    dir.ok(&["file", "remove", "tree"]);
    assert_eq!(dir.names(), ["outside"]);
    assert_eq!(dir.text("outside/keep"), "x");
}

#[cfg(unix)]
#[test]
fn a_partly_removed_directory_says_so_and_can_be_finished() {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        // Root may remove anything.
        return;
    }
    let dir = Dir::new();
    dir.write("tree/locked/a", "x");
    dir.write("tree/b", "x");
    chmod(&dir.at("tree/locked"), 0o500);
    dir.refused(&["file", "remove", "tree"], 1, "file_remove_incomplete");
    assert!(dir.at("tree/locked/a").exists());
    chmod(&dir.at("tree/locked"), 0o700);
    assert_eq!(dir.ok(&["file", "remove", "tree"])["changed"], true);
}

/// The entry point is a stub on PATH: what is tested is which one is called,
/// with what, and how its answer is read. That the system's own command takes
/// what it is given is `trash_reaches_the_macos_trash`.
#[cfg(unix)]
#[test]
fn trash_calls_the_first_entry_point_there_is_and_believes_only_the_result() {
    let dir = Dir::new();
    let bin = dir.at("bin");
    fs::create_dir(&bin).unwrap();
    let stub = |name: &str, script: &str| {
        chmod(
            &dir.write(&format!("bin/{name}"), &format!("#!/bin/sh\n{script}\n")),
            0o755,
        );
    };
    let trash = || {
        dir.command(&["file", "trash", "victim"])
            .env("PATH", &bin)
            .output()
            .unwrap()
    };
    let code = |status, code| failure(&trash(), status, code);

    dir.write("victim", "x");
    code(1, "trash_unavailable");
    assert_eq!(dir.text("victim"), "x");

    let take = r#"printf '%s ' "$@" > log; for last; do :; done; /bin/mv -- "$last" taken"#;
    stub("trash-put", take);
    let output = trash();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["result"]["code"], "file_trashed");
    assert_eq!(result["result"]["changed"], true);
    let victim = fs::canonicalize(dir.temp.path()).unwrap().join("victim");
    assert_eq!(dir.text("log"), format!("{} ", victim.display()));

    // Nothing there: nothing is called.
    fs::remove_file(dir.at("log")).unwrap();
    let result: Value = serde_json::from_slice(&trash().stdout).unwrap();
    assert_eq!(result["result"]["changed"], false);
    assert!(!dir.at("log").exists());

    dir.write("victim", "x");
    stub("gio", take);
    assert!(trash().status.success());
    assert_eq!(dir.text("log"), format!("trash {} ", victim.display()));

    dir.write("victim", "x");
    stub("trash", "exit 0");
    code(1, "trash_incomplete");
    stub("trash", "echo no room >&2; exit 3");
    let error = code(1, "file_io_failed");
    assert!(error["message"].as_str().unwrap().contains("no room"));
    assert_eq!(dir.text("victim"), "x");
    stub("trash", "/bin/rm victim; exit 3");
    code(1, "trash_incomplete");
}

/// A stub takes whatever it is given; the system's own command need not.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "leaves a file in the trash of whoever runs it; run through scripts/test.sh trash"]
fn trash_reaches_the_macos_trash() {
    let dir = Dir::new();
    dir.write("afdata-trash-test", "x");
    let output = dir
        .command(&["file", "trash", "afdata-trash-test"])
        .env("PATH", "/usr/bin")
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    assert_eq!(result["result"]["code"], "file_trashed");
    assert_eq!(result["result"]["changed"], true);
    assert!(dir.names().is_empty());
}

#[cfg(windows)]
#[test]
fn trash_reaches_the_recycle_bin() {
    let dir = Dir::new();
    dir.write("a victim", "x");
    let result = dir.ok(&["file", "trash", "a victim"]);
    assert_eq!(result["changed"], true);
    assert!(dir.names().is_empty());
}

/// Linux allows any bytes in a name; macOS filesystems require UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_works_from_rust() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = Dir::new();
    let name = |bytes| dir.temp.path().join(std::ffi::OsStr::from_bytes(bytes));
    fs::write(name(b"a\xff"), "x").unwrap();
    let guard = Guard::new().under(dir.temp.path());
    let copied = guard.check(name(b"b\xff")).unwrap();
    file::copy(&name(b"a\xff"), &copied, ExistingTarget::Refuse).unwrap();
    let renamed = guard.check(name(b"c\n\xff")).unwrap();
    file::rename(&copied, &renamed, ExistingTarget::Refuse).unwrap();
    assert_eq!(fs::read(name(b"c\n\xff")).unwrap(), b"x");
    assert!(file::remove(&renamed).unwrap().changed);
}

// ═══════════════════════════════════════════
// text
// ═══════════════════════════════════════════

#[test]
fn text_is_counted_the_same_way_by_find_and_replace() {
    let dir = Dir::new();
    let content = "x.y\nxzy x.y\n$& .* \\1\n";
    dir.write("a", content);
    let found = dir.ok(&["text", "find", "a", "--text", "x.y"]);
    assert_eq!(
        found,
        json!({"code": "text_found", "file": "a", "match_count": 2, "start_lines": [1, 2]})
    );
    for (count, given) in [("1", None), ("1", Some("1")), ("3", Some("3"))] {
        let mut args = vec!["text", "replace", "a", "--old", "x.y", "--new", "n"];
        args.extend(given.iter().flat_map(|given| ["--count", given]));
        let error = dir.refused(&args, 1, "text_count_mismatch");
        assert_eq!(error["expected_count"].to_string(), count);
        assert_eq!(error["actual_count"], 2);
        assert_eq!(dir.text("a"), content);
    }
    let error = dir.refused(
        &["text", "replace", "a", "--old", "absent-text", "--new", "n"],
        1,
        "text_count_mismatch",
    );
    assert!(!error.to_string().contains("absent-text"));

    let args = [
        "text",
        "replace",
        "a",
        "--old",
        "x.y",
        "--new",
        r"$& .* \1",
        "--count",
        "2",
    ];
    assert_eq!(
        dir.ok(&args),
        json!({"code": "text_replaced", "file": "a", "replaced_count": 2, "changed": true})
    );
    dir.ok(&[
        "text",
        "replace",
        "a",
        "--old",
        "$& .* \\1\n$&",
        "--new",
        "",
    ]);
    assert_eq!(dir.text("a"), "$& .* \\1\nxzy  .* \\1\n");
}

#[test]
fn find_answers_for_no_match_and_reads_stdin() {
    let dir = Dir::new();
    dir.write("a", "one\n");
    assert_eq!(
        dir.ok(&["text", "find", "a", "--text", "two"])["match_count"],
        0
    );
    dir.refused(
        &["text", "find", "absent", "--text", "x"],
        1,
        "file_io_failed",
    );

    let mut child = dir
        .command(&["text", "find", "-", "--text-file", "a"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"one\none\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let event: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(event["result"]["start_lines"], json!([1, 2]));
}

#[test]
fn argv_alone_refuses_what_cannot_be_meant() {
    let dir = Dir::new();
    dir.write("a", "x");
    for args in [
        &["text", "find", "a", "--text", ""][..],
        &["text", "find", "-", "--text-file", "-"],
        &["text", "replace", "a", "--old", "", "--new", "y"],
        &["text", "replace", "-", "--old", "x", "--new", "y"],
        &["text", "replace", "a", "--old-file", "-", "--new-file", "-"],
        &["text", "replace", "a", "--old-fd", "3", "--new-fd", "3"],
    ] {
        dir.refused(args, 2, "cli_invalid_argument_value");
    }
    for count in ["0", "-1"] {
        let count = format!("--count={count}");
        let output = dir.run(&["text", "replace", "a", "--old", "x", "--new", "y", &count]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
    }
    assert_eq!(dir.text("a"), "x");
}

#[test]
fn bytes_around_the_text_are_kept_and_line_endings_are_not_folded() {
    let dir = Dir::new();
    let old = "\u{feff}a\r\nb\r\nc";
    dir.write("a", old);
    let replace =
        |old: &str, new: &str| dir.run(&["text", "replace", "a", "--old", old, "--new", new]);
    failure(&replace("a\nb", "x"), 1, "text_count_mismatch");
    assert!(replace("a\r\nb", "x\ny").status.success());
    assert_eq!(dir.text("a"), "\u{feff}x\ny\r\nc");

    dir.write("a", "");
    failure(&replace("a", "x"), 1, "text_count_mismatch");
    fs::write(dir.at("a"), b"a\xff").unwrap();
    failure(&replace("a", "x"), 1, "input_not_utf8");
    assert_eq!(fs::read(dir.at("a")).unwrap(), b"a\xff");

    dir.write("a", "aaaa");
    let limited = ["text", "find", "a", "--text", "a", "--max-input-bytes"];
    dir.refused(&[&limited[..], &["3"]].concat(), 1, "input_too_large");
    dir.ok(&[&limited[..], &["4"]].concat());
    dir.refused(
        &[
            &limited[..3],
            &["--text-file", "a", "--max-input-bytes", "7"],
        ]
        .concat(),
        1,
        "input_too_large",
    );
}

#[cfg(unix)]
#[test]
fn a_text_replacement_keeps_permissions_and_refuses_links() {
    let dir = Dir::new();
    chmod(&dir.write("a", "x"), 0o640);
    let args = ["text", "replace", "a", "--old", "x", "--new", "y"];
    dir.ok(&args);
    assert_eq!(mode(&dir.at("a")), 0o640);

    let before = fs::metadata(dir.at("a")).unwrap();
    let same = dir.ok(&["text", "replace", "a", "--old", "y", "--new", "y"]);
    assert_eq!(same["changed"], false);
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&fs::metadata(dir.at("a")).unwrap()),
        std::os::unix::fs::MetadataExt::ino(&before)
    );

    std::os::unix::fs::symlink("a", dir.at("soft")).unwrap();
    fs::hard_link(dir.at("a"), dir.at("hard")).unwrap();
    for file in ["soft", "hard"] {
        let args = ["text", "replace", file, "--old", "y", "--new", "z"];
        dir.refused(&args, 1, "file_unsupported_operation");
    }
    assert_eq!(dir.text("a"), "y");
}

#[test]
fn list_includes_dotfiles_and_sorts_complete_paths_without_glob_expansion() {
    let dir = Dir::new();
    for name in [
        "d/z.json",
        "d/.hidden.json",
        "d/[1] a.json",
        "d/.sub/x.json",
        "d/y.JSON",
    ] {
        dir.write(name, "");
    }
    let paths = |args: &[&str]| {
        let out = dir.run(args);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Vec<PathBuf>>(&out.stdout).unwrap()
    };
    let args = ["file", "list", "--raw", "d", "--suffix", ".json"];
    let expected = [".hidden.json", "[1] a.json", "z.json"].map(|name| Path::new("d").join(name));
    assert_eq!(paths(&args), expected);
    let recursive = paths(&[&args[..], &["--recursive"]].concat());
    assert_eq!(recursive.len(), 4);
    assert!(recursive.contains(&Path::new("d").join(".sub").join("x.json")));
    let nul = dir.run(&[&args[..], &["--to", "nul"]].concat());
    assert!(nul.status.success());
    let expected: String = expected
        .iter()
        .map(|p| format!("{}\0", p.display()))
        .collect();
    assert_eq!(nul.stdout, expected.as_bytes());
    assert!(paths(&["file", "list", "--raw", "d", "--suffix", ".missing"]).is_empty());
    dir.refused(&["file", "list", "--raw", "d/z.json"], 1, "file_io_failed");
    dir.refused(&["file", "list", "--raw", "absent"], 1, "file_io_failed");
}

#[cfg(unix)]
#[test]
fn list_skips_symlinks_and_keeps_embedded_newlines() {
    use std::os::unix::fs::symlink;
    let dir = Dir::new();
    dir.write("d/a\nb", "");
    symlink(".", dir.at("d/loop")).unwrap();
    symlink("a\nb", dir.at("d/link")).unwrap();
    let args = ["file", "list", "--raw", "d", "--recursive", "--to", "nul"];
    let out = dir.run(&args);
    assert_eq!(out.stdout, b"d/a\nb\0");
}

#[cfg(target_os = "linux")]
#[test]
fn list_never_emits_a_lossy_or_partial_list() {
    use std::os::unix::ffi::OsStrExt;
    let dir = Dir::new();
    dir.write("d/a", "");
    let args = ["file", "list", "--raw", "d", "--to", "nul"];
    fs::write(
        dir.at("d").join(std::ffi::OsStr::from_bytes(b"bad\xff")),
        "",
    )
    .unwrap();
    dir.refused(&args, 1, "file_io_failed");
}

#[test]
fn plans_validate_all_inputs_and_group_edits_before_writing() {
    let d = Dir::new();
    let original = r#"{ "a":1,"b":false }"#;
    d.write("a.json", original);
    d.write("plan.json",r#"{"operations":[{"operation":"set","file":"a.json","path":"/a","value":2,"expect":1},{"operation":"set","file":"a.json","path":"/b","value":true,"require_type":"boolean"},{"operation":"rename","source":"src","destination":"dst"}]}"#);
    assert!(!d.run(&["plan", "apply", "plan.json"]).status.success());
    assert_eq!(d.text("a.json"), original);
    d.write("src", "text");
    assert_eq!(
        d.ok(&["plan", "check", "plan.json"])["would_change_count"],
        2
    );
    assert_eq!(d.text("a.json"), original);
    assert_eq!(d.ok(&["plan", "apply", "plan.json"])["changed_count"], 2);
    assert_eq!(d.text("dst"), "text");
    assert_eq!(d.text("a.json"), r#"{ "a":2,"b":true }"#);
    assert!(
        !d.run(&[
            "set",
            "a.json",
            "/a",
            "--expect",
            "/a",
            "--equals-json",
            "1",
            "--json",
            "3"
        ])
        .status
        .success()
    );
    d.ok(&[
        "set",
        "a.json",
        "/a",
        "--expect",
        "/a",
        "--equals-json",
        "2",
        "--json",
        "3",
    ]);
}
#[test]
fn integer_guards_agree_in_plans_and_projections() {
    let d = Dir::new();
    let first = r#"{"size":8}"#;
    d.write("pool.json", first);
    d.write("plan.json", r#"{"operations":[{"operation":"set","file":"pool.json","path":"/size","require_type":"integer","expect":8,"value":16}]}"#);
    d.ok(&["plan", "check", "plan.json"]);
    d.ok(&["plan", "apply", "plan.json"]);
    assert_eq!(d.text("pool.json"), r#"{"size":16}"#);
    let float = r#"{"size":8.0}"#;
    d.write("pool.json", float);
    for verb in ["check", "apply"] {
        d.refused(&["plan", verb, "plan.json"], 1, "document_type_mismatch");
        d.refused(
            &[
                "plan",
                verb,
                "--file",
                "pool.json",
                "--set",
                "/size",
                "--require-type",
                "integer",
                "--json",
                "16",
            ],
            1,
            "document_type_mismatch",
        );
        assert_eq!(d.text("pool.json"), float);
    }
    for args in [
        &[
            "query",
            "rows.json",
            "--select",
            "/size",
            "--require-type",
            "integer",
        ][..],
        &[
            "query",
            "--raw",
            "--input-format",
            "json",
            "rows.json",
            "--require",
            "/size",
            "--type",
            "integer",
            "--select",
            "/size",
        ],
        &[
            "query",
            "--raw",
            "--input-format",
            "json",
            "rows.json",
            "--select",
            "/size",
            "--require-type",
            "integer",
        ],
    ] {
        d.write("rows.json", &format!("[{first}]"));
        let output = d.run(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        d.write("rows.json", &format!("[{first},{float}]"));
        d.refused(args, 1, "document_type_mismatch");
    }
}

#[test]
fn json_manifests_accept_one_initial_bom_without_changing_paths_or_the_byte_limit() {
    let d = Dir::new();
    d.write("in/雪.json", "1");
    d.write("in/\u{feff}雪.json", "2");
    fs::create_dir(d.at("out")).unwrap();
    let manifest = "\u{feff}[\"\u{feff}雪.json\"]\r\n";
    d.write("paths.json", manifest);
    let collect = d.run(&["query", "--raw", "--files", "paths.json", "--root", "in"]);
    assert!(collect.status.success(), "{collect:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&collect.stdout).unwrap(),
        json!([2])
    );
    let copy = [
        "file",
        "stage",
        "--files",
        "-",
        "--root",
        "in",
        "--destination",
        "out",
    ];
    for bad in [
        format!("\u{feff}{manifest}"),
        format!(" {manifest}"),
        "\u{feff}[".to_owned(),
    ] {
        failure(&pipe_stream(&d, &copy, bad.as_bytes()), 1, "batch_failed");
    }
    let limit = (manifest.len() - 1).to_string();
    let mut limited = copy.to_vec();
    limited.extend(["--max-input-bytes", &limit]);
    assert!(
        !pipe_stream(&d, &limited, manifest.as_bytes())
            .status
            .success()
    );
    assert_eq!(fs::read_dir(d.at("out")).unwrap().count(), 0);
    let result = pipe_stream(&d, &copy, manifest.as_bytes());
    assert!(result.status.success(), "{result:?}");
    assert_eq!(d.text("out/\u{feff}雪.json"), "2");
}

#[test]
fn manifests_verify_counts_and_filter_typed_values() {
    let d = Dir::new();
    d.write("list.json", r#"["x.json","y.json"]"#);
    d.write("x.json", r#"{"ok":true,"id":"x"}"#);
    d.write("y.json", r#"{"ok":false,"id":"y"}"#);
    let args = [
        "query",
        "--files",
        "list.json",
        "--root",
        ".",
        "--where",
        "/ok",
        "--equals-json",
        "true",
        "--select",
        "/id",
        "--sort",
        "--nonempty",
        "--output-file",
        "out.json",
    ];
    let out = d.run(&args);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(d.text("out.json").trim(), r#"["x"]"#);
    d.write("y.json", r#"{"ok":"false","id":"y"}"#);
    assert!(!d.run(&args).status.success());
    assert_eq!(d.text("out.json").trim(), r#"["x"]"#);
    fs::create_dir(d.at("out")).unwrap();
    let mut args = [
        "file",
        "stage",
        "--files",
        "list.json",
        "--root",
        ".",
        "--destination",
        "out",
        "--require-count",
        "1",
    ];
    assert!(!d.run(&args).status.success());
    assert!(!d.at("out/x.json").exists());
    args[9] = "2";
    assert_eq!(d.ok(&args)["changed_count"], 2);
    assert_eq!(d.text("out/x.json"), d.text("x.json"));
}
#[test]
fn child_stdout_is_conditional_on_exit() {
    let d = Dir::new();
    let exe = env!("CARGO_BIN_EXE_afdata");
    let out = d.run(&[
        "shell", "exec", "--raw", "--", exe, "array", "--raw", "--json", "1",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!([1])
    );
    let out = d.run(&[
        "shell",
        "exec",
        "--raw",
        "--expect-exit",
        "1",
        "--",
        exe,
        "array",
        "--raw",
        "--json",
        "1",
    ]);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
}

#[test]
fn powershell_checker_uses_syntax_without_execution() {
    if !cfg!(windows) && Command::new("pwsh").arg("-Version").output().is_err() {
        return;
    }
    let d = Dir::new();
    d.write("script.ps1", "afdata file remove sentinel\nexit 0\n");
    d.write("sentinel", "safe");
    let args = ["shell", "check", "--shell", "powershell", "script.ps1"];
    failure(&d.run(&args), 1, "shell_check_failed");
    assert_eq!(d.text("sentinel"), "safe");
    d.write(
        "script.ps1",
        "afdata file remove sentinel\nexit $LASTEXITCODE\n",
    );
    d.ok(&args);
    d.ok(&[
        "shell",
        "check",
        "--shell",
        "powershell",
        "--require-command",
        "AFDATA",
        "script.ps1",
    ]);
    d.write(
        "script.ps1",
        "# afdata read --raw x\nWrite-Output 'afdata'\nRemove-Item sentinel\n",
    );
    let err = d.refused(
        &[
            "shell",
            "check",
            "--shell",
            "powershell",
            "--require-command",
            "afdata",
            "--forbid-command",
            "remove-item",
            "script.ps1",
        ],
        1,
        "shell_check_failed",
    );
    assert_eq!(err["violations"][0]["line"], 3);
    assert_eq!(err["violations"][1]["rule_id"], "missing_command");
    assert_eq!(d.text("sentinel"), "safe");
}

#[test]
fn single_copy_verifies_the_staged_bytes_before_replacing() {
    let d = Dir::new();
    let bytes = vec![47; 65539];
    fs::write(d.at("src"), &bytes).unwrap();
    d.write("target", "keep");
    let args = [
        "file",
        "copy",
        "src",
        "target",
        "--verify-content",
        "--replace",
    ];
    d.ok(&args);
    assert_eq!(fs::read(d.at("target")).unwrap(), bytes);
    fs::create_dir(d.at("folder")).unwrap();
    assert!(
        !d.run(&["file", "copy", "folder", "new", "--verify-content"])
            .status
            .success()
    );
    assert!(!d.at("new").exists());
}

#[test]
fn directory_and_manifest_use_the_same_selection_and_budgets() {
    let d = Dir::new();
    d.write("in/a.json", r#"{"id":2,"ok":true}"#);
    d.write("in/sub/.b.json", r#"{"id":1,"ok":false}"#);
    d.write("in/other.txt", "ignored");
    d.write("paths.json", "old");
    let scan = ["--suffix", ".json", "--recursive"];
    let listing = d
        .command(&["file", "list", "in", "--replace"])
        .args(scan)
        .args(["--output-file", "paths.json"])
        .output()
        .unwrap();
    assert!(
        listing.status.success() && !listing.stdout.is_empty(),
        "{listing:?}"
    );
    let query = [
        "--require",
        "/id",
        "--type",
        "number",
        "--select",
        "/id",
        "--where",
        "/ok",
        "--equals-json",
        "true",
        "--require-count",
        "1",
    ];
    let direct = d
        .command(&["query", "--raw", "--directory", "in"])
        .args(scan)
        .args(query)
        .output()
        .unwrap();
    let listed = d
        .command(&["query", "--raw", "--files", "paths.json", "--root", "."])
        .args(query)
        .output()
        .unwrap();
    assert!(
        direct.status.success() && listed.status.success(),
        "{direct:?} {listed:?}"
    );
    assert_eq!(direct.stdout, listed.stdout);
    assert_eq!(
        serde_json::from_slice::<Value>(&direct.stdout).unwrap(),
        json!([2])
    );
    d.write("in/sub/.b.json", r#"{"id":"1","ok":false}"#);
    let bad = d
        .command(&["query", "--raw", "--directory", "in"])
        .args(scan)
        .args(query)
        .output()
        .unwrap();
    assert_eq!(failure(&bad, 1, "document_type_mismatch")["path"], "/id");
    d.write("in/sub/.b.json", r#"{"ok":false}"#);
    let missing = d
        .command(&["query", "--raw", "--directory", "in"])
        .args(scan)
        .args(query)
        .output()
        .unwrap();
    let error = failure(&missing, 1, "document_path_not_found");
    assert_eq!(
        std::path::Path::new(error["file"].as_str().unwrap()),
        std::path::Path::new("in/sub/.b.json")
    );
    let previous = d.text("paths.json");
    let error = d.refused(
        &[
            "file",
            "list",
            "in",
            "--require-count",
            "9",
            "--output-file",
            "paths.json",
        ],
        1,
        "count_mismatch",
    );
    assert_eq!(error["matched_count"], 2);
    assert_eq!(d.text("paths.json"), previous);
    assert!(
        !d.run(&[
            "query",
            "--raw",
            "--directory",
            "in",
            "--suffix",
            ".json",
            "--max-input-bytes",
            "2"
        ])
        .status
        .success()
    );
}

#[test]
fn invalid_source_or_query_is_refused_even_without_matches() {
    let d = Dir::new();
    for args in [
        vec!["--directory", ".", "--files", "list.json"],
        vec!["--files", "missing.json", "--recursive"],
        vec!["--directory", ".", "--where", "/ok"],
        vec!["--directory", ".", "--where", "wrong", "--equals-json", "1"],
        vec!["--directory", ".", "--select", "wrong"],
        vec!["--directory", ".", "--numeric"],
    ] {
        let out = d.command(&["query", "--raw"]).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn directory_copy_preflights_every_basename() {
    let d = Dir::new();
    d.write("in/.a.txt", "a");
    d.write("in/sub/.a.txt", "b");
    fs::create_dir(d.at("out")).unwrap();
    let args = [
        "file",
        "stage",
        "--directory",
        "in",
        "--suffix",
        ".txt",
        "--destination",
        "out",
    ];
    let bad = d.command(&args).arg("--recursive").output().unwrap();
    assert!(!bad.status.success());
    assert!(!d.at("out/.a.txt").exists());
    assert_eq!(d.ok(&args)["changed_count"], 1);
    assert_eq!(d.text("out/.a.txt"), "a");
}

#[test]
fn stdin_plans_are_rooted_at_the_working_directory() {
    let d = Dir::new();
    d.write("settings.json", r#"{"n":1}"#);
    for verb in ["check", "apply"] {
        let mut child = d
            .command(&["plan", verb, "-", "--require-count", "1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(br#"{"operations":[{"operation":"set","file":"settings.json","path":"/n","expect":1,"value":2}]}"#).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            d.text("settings.json"),
            if verb == "check" {
                r#"{"n":1}"#
            } else {
                r#"{"n":2}"#
            }
        );
    }
}

#[test]
fn run_publishes_only_after_the_expected_exit() {
    let d = Dir::new();
    let exe = env!("CARGO_BIN_EXE_afdata");
    d.write("result", "keep");
    let args = [
        "--output-file",
        "result",
        "--",
        exe,
        "array",
        "--raw",
        "--json",
        "1",
    ];
    let rejected = d
        .command(&["shell", "exec", "--replace", "--expect-exit", "3"])
        .args(args)
        .output()
        .unwrap();
    let err = failure(&rejected, 1, "run_unexpected_exit");
    assert_eq!(err["exit_code"], 0);
    assert_eq!(err["expected_exit_code"], 3);
    assert_eq!(d.text("result"), "keep");
    let ok = d
        .command(&["shell", "exec", "--replace"])
        .args(args)
        .output()
        .unwrap();
    assert!(ok.status.success() && !ok.stdout.is_empty(), "{ok:?}");
    assert_eq!(d.text("result").trim(), "[1]");
}

#[test]
fn publication_cannot_replace_a_selected_file_or_manifest() {
    let d = Dir::new();
    d.write("files.json", "[]");
    for args in [
        &["file", "list", ".", "--output-file", "files.json"][..],
        &[
            "query",
            "--files",
            "files.json",
            "--root",
            ".",
            "--select",
            "/id",
            "--output-file",
            "files.json",
        ],
        &[
            "query",
            "--directory",
            ".",
            "--select",
            "/id",
            "--output-file",
            "files.json",
        ],
    ] {
        failure(&d.run(args), 1, "output_is_input");
        assert_eq!(d.text("files.json"), "[]");
    }
}

#[test]
fn directory_filters_match_literal_basenames_across_commands() {
    let d = Dir::new();
    fs::create_dir_all(d.at("in/sub")).unwrap();
    fs::create_dir(d.at("out")).unwrap();
    for file in [
        "in/sub/[a].json",
        "in/a.json",
        "in/[A].json",
        "in/x[a].json",
    ] {
        d.write(file, "42");
    }
    let filter = ["--recursive", "--name", "[a].json", "--suffix", ".json"];
    for (args, expected) in [
        (
            &["file", "list", "--raw", "in", "--relative"][..],
            json!(["sub/[a].json"]),
        ),
        (&["query", "--raw", "--directory", "in"][..], json!([42])),
    ] {
        let result = d.command(args).args(filter).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&result.stdout).unwrap(),
            expected
        );
    }
    d.ok(&[
        "file",
        "stage",
        "--directory",
        "in",
        "--name",
        "[a].json",
        "--recursive",
        "--destination",
        "out",
        "--require-count",
        "1",
    ]);
    assert_eq!(d.text("out/[a].json"), "42");
    let empty = d.run(&[
        "file",
        "list",
        "--raw",
        "in",
        "--recursive",
        "--name",
        "a.json",
        "--suffix",
        ".txt",
    ]);
    assert!(empty.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&empty.stdout).unwrap(),
        json!([])
    );
}

#[test]
fn shell_command_rules_apply_per_file_without_running_scripts() {
    let d = Dir::new();
    d.write(
        "one.sh",
        "if afdata assert equals cfg.json /run --equals-json true; then\n  cp a b\nfi\n",
    );
    d.write("two.sh", "# afdata read --raw cfg.json\necho afdata\n");
    let err = d.refused(
        &[
            "shell",
            "check",
            "--require-command",
            "afdata",
            "--forbid-command",
            "cp",
            "one.sh",
            "two.sh",
        ],
        1,
        "shell_check_failed",
    );
    assert_eq!(err["violations"][0]["line"], 2);
    assert_eq!(err["violations"][0]["rule_id"], "forbidden_command");
    assert_eq!(err["violations"][1]["rule_id"], "missing_command");
    assert_eq!(err["violations"][1]["file"], "two.sh");
    assert_eq!(err["violations"].as_array().unwrap().len(), 2);
    assert_eq!(
        d.run(&[
            "shell",
            "check",
            "--require-command",
            "cp",
            "--forbid-command",
            "cp",
            "missing"
        ])
        .status
        .code(),
        Some(1)
    );
    d.write(
        "run.sh",
        "value=$(afdata read --raw --to text cfg.json /state)\necho \"$value\"\n",
    );
    d.ok(&["shell", "check", "--require-command", "afdata", "run.sh"]);
    assert!(!d.at("b").exists());
}

#[test]
fn direct_plan_checks_all_files_and_refuses_conflicts_before_publish() {
    let d = Dir::new();
    let original = r#"{"n":1}"#;
    d.write("a.json", original);
    d.write("b.json", original);
    let args = |verb: &'static str, file: &'static str| {
        [
            "plan",
            verb,
            "--file",
            "a.json",
            "--file",
            file,
            "--set",
            "/n",
            "--require-type",
            "number",
            "--json",
            "2",
        ]
    };
    for file in ["a.json", "missing.json", "../escape.json"] {
        assert!(!d.run(&args("apply", file)).status.success());
        assert_eq!(d.text("a.json"), original);
    }
    assert_eq!(d.ok(&args("check", "b.json"))["would_change_count"], 2);
    assert_eq!(d.text("b.json"), original);
    assert_eq!(d.text("a.json"), original);
    assert_eq!(d.ok(&args("apply", "b.json"))["changed_count"], 2);
    assert_eq!(d.ok(&args("apply", "b.json"))["changed_count"], 0);
    assert_eq!(d.text("b.json"), r#"{"n":2}"#);
}

fn pipe_stream(dir: &Dir, args: &[&str], bytes: &[u8]) -> Output {
    let mut child = dir
        .command(&[])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn stream_rejects_incomplete_or_failed_input_before_publication() {
    let d = Dir::new();
    let data = r#"{"kind":"data","data":1}"#;
    let end = r#"{"kind":"result","result":{"code":"collection","item_count":0}}"#;
    let error =
        r#"{"kind":"error","error":{"code":"failed","message":"failure","auth_secret":"canary"}}"#;
    for text in [
        String::new(),
        data.to_owned(),
        r#"{"kind":"result","result":{}}"#.to_owned(),
        r#"{"kind":"result","result":{"code":"items_saved","item_count":0}}"#.to_owned(),
        r#"{"kind":"result","result":{"code":"collection","item_count":1}}"#.to_owned(),
        format!("{data}\n{end}"),
        format!("{data}\n{error}"),
        format!("{data}\n{{"),
        format!("{end}\n{end}"),
        format!("{end}\n{data}"),
        format!("{end}\n{error}"),
        format!("{end}\npartial"),
        format!("{data}\n\n{end}"),
        "[1,2]".to_owned(),
    ] {
        d.write("out.json", "before");
        let output = pipe_stream(
            &d,
            &[
                "query",
                "--from-events",
                "-",
                "--output-file",
                "out.json",
                "--replace",
            ],
            text.as_bytes(),
        );
        assert!(!output.status.success(), "{text}: {output:?}");
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("canary"));
        assert_eq!(d.text("out.json"), "before");
    }
    let out = pipe_stream(
        &d,
        &[
            "query",
            "--from-events",
            "-",
            "--output-file",
            "out.json",
            "--replace",
        ],
        end.as_bytes(),
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(d.text("out.json"), "[]\n");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["result"]["written_bytes"], 3);
}

#[test]
fn stream_composes_pages_with_typed_filters_and_a_final_count() {
    let d = Dir::new();
    let pages = concat!(
        "{\"kind\":\"log\",\"log\":{},\"future\":1}\r\n",
        "{\"kind\":\"data\",\"data\":{\"rows\":[{\"name\":\"茶\",\"ok\":true},{\"name\":\"b\",\"ok\":false}]}}\n",
        "{\"kind\":\"progress\",\"progress\":{}}\n",
        "{\"kind\":\"data\",\"data\":{\"rows\":[{\"name\":\"a\",\"ok\":true},{\"name\":\"茶\",\"ok\":true}]}}\n",
        "{\"kind\":\"result\",\"result\":{\"page_count\":2}}"
    );
    let args = [
        "query",
        "--from-events",
        "-",
        "--require",
        "/name",
        "--type",
        "string",
        "--select",
        "/name",
        "--where",
        "/ok",
        "--equals-json",
        "true",
        "--nonempty",
    ];
    let flatten = |text: &str| {
        pipe_stream(
            &d,
            &[
                "query",
                "--items",
                "/rows",
                "--uncounted-events",
                "--from-events",
                "-",
            ],
            text.as_bytes(),
        )
        .stdout
    };
    let first = pipe_stream(&d, &args, &flatten(pages));
    assert!(first.status.success(), "{first:?}");
    let events: Vec<Value> = String::from_utf8(first.stdout.clone())
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    agent_first_data::validate_protocol_stream(&events).unwrap();
    assert_eq!(events[0]["data"], "茶");
    assert_eq!(events[3]["result"]["item_count"], 3);
    let sink = [
        "query",
        "--from-events",
        "-",
        "--replace",
        "--unique",
        "--sort",
        "--require-count",
        "2",
        "--output-file",
        "out.json",
    ];
    let last = pipe_stream(&d, &sink, &first.stdout);
    assert!(last.status.success(), "{last:?}");
    assert_eq!(d.text("out.json"), "[\"a\",\"茶\"]\n");
    for bad in [
        pages.replace("\"b\"", "false"),
        pages.replace("false", "\"false\""),
    ] {
        let failed = pipe_stream(&d, &args, &flatten(&bad));
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
        assert!(!pipe_stream(&d, &sink, &failed.stdout).status.success());
        assert_eq!(d.text("out.json"), "[\"a\",\"茶\"]\n");
    }
}

#[test]
fn stream_keeps_input_modes_explicit_and_protects_secrets() {
    let d = Dir::new();
    let result = br#"{"kind":"result","result":{"rows":[true,null,"true",3]}}"#;
    let out = pipe_stream(
        &d,
        &[
            "query",
            "--from-events",
            "-",
            "--result",
            "--items",
            "/rows",
            "--output-file",
            "out.json",
        ],
        result,
    );
    assert!(out.status.success(), "{out:?}");
    let expected = "[true,null,\"true\",3]\n";
    assert_eq!(d.text("out.json"), expected);
    let raw = d.run(&["query", "out.json"]);
    assert!(raw.status.success(), "{raw:?}");
    for args in [
        &["--result"][..],
        &["--max-input-bytes", "8"],
        &["--require-count", "3"],
        &["--numeric", "--sort"],
    ] {
        let out = pipe_stream(
            &d,
            &[
                &["query", "--replace", "--from-events", "-"][..],
                args,
                &["--output-file", "out.json"],
            ]
            .concat(),
            &raw.stdout,
        );
        assert!(!out.status.success(), "{args:?} {out:?}");
        assert_eq!(d.text("out.json"), expected);
    }
    d.refused(
        &[
            "query",
            "--input-format",
            "json",
            "out.json",
            "--output-file",
            "out.json",
        ],
        1,
        "output_is_input",
    );
    let secret = pipe_stream(&d, &["query", "-"], br#"[{"token_secret":"canary"}]"#);
    assert!(!secret.status.success());
    assert!(secret.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&secret.stderr).contains("canary"));
}

#[test]
fn stream_composes_with_get_and_agrees_with_directory_and_manifest_sources() {
    let d = Dir::new();
    d.write(
        "input/doc.json",
        r#"{"members":[{"name":"Z"},{"name":"A"},{"name":"Z"}]}"#,
    );
    d.write("list.json", r#"["input/doc.json"]"#);
    let args = [
        "--select",
        "/name",
        "--unique",
        "--output-file",
        "names.json",
    ];
    let get = d.run(&["get", "input/doc.json", "/members"]);
    assert!(get.status.success(), "{get:?}");
    let result = pipe_stream(
        &d,
        &[
            &[
                "query",
                "--replace",
                "--from-events",
                "-",
                "--result",
                "--items",
                "/value",
            ][..],
            &args,
        ]
        .concat(),
        &get.stdout,
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(d.text("names.json"), "[\"Z\",\"A\"]\n");
    for source in [
        vec!["--directory", "input"],
        vec!["--files", "list.json", "--root", "."],
    ] {
        d.write("names.json", "old");
        let out = d
            .command(&["query", "--replace"])
            .args(source)
            .args(["--items", "/members"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(d.text("names.json"), "[\"Z\",\"A\"]\n");
    }
}

#[test]
fn json_lines_store_values_separately_from_protocol_events() {
    let d = Dir::new();
    let rows = r#"[{"v":"茶\nleaf"},{"v":false},{"v":[1,2]},{"v":null}]"#;
    let events = pipe_stream(&d, &["query", "-", "--select", "/v"], rows.as_bytes());
    assert!(events.status.success(), "{events:?}");
    assert_eq!(
        events
            .stdout
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty())
            .count(),
        5
    );
    let save = [
        "query",
        "--from-events",
        "-",
        "--output-file",
        "values.jsonl",
        "--replace",
        "--to",
        "jsonl",
    ];
    let out = pipe_stream(&d, &save, &events.stdout);
    assert!(out.status.success(), "{out:?}");
    let raw = "\"茶\\nleaf\"\nfalse\n[1,2]\nnull\n";
    assert_eq!(d.text("values.jsonl"), raw);
    d.ok(&["query", "values.jsonl", "--output-file", "values.json"]);
    assert_eq!(d.text("values.json"), "[\"茶\\nleaf\",false,[1,2],null]\n");
    for bad in [raw, "{\"kind\":\"data\",\"data\":1}\n"] {
        assert!(!pipe_stream(&d, &save, bad.as_bytes()).status.success());
        assert_eq!(d.text("values.jsonl"), raw);
    }
}

#[test]
fn string_predicates_work_the_same_for_a_query_and_a_guarded_plan() {
    let d = Dir::new();
    d.write("a.json", r#"{"id":"001","n":0}"#);
    d.write("b.json", r#"{"id":"1","n":0}"#);
    let guard = [
        "--where",
        "/id",
        "--equals-text",
        "001",
        "--require-count",
        "1",
    ];
    let get = |args: &[&str]| d.run(&[args, &guard].concat());
    let select = get(&[
        "query",
        "--select",
        "/id",
        "--directory",
        ".",
        "--suffix",
        ".json",
    ]);
    assert!(select.status.success(), "{select:?}");
    let plan = [
        "plan", "apply", "--file", "a.json", "--file", "b.json", "--set", "/n", "--json", "2",
    ];
    let skipped = d.run(
        &[
            &plan[..],
            &[
                "--when",
                "/id",
                "--equals-text",
                "001",
                "--expect-missing",
                "/n",
            ],
        ]
        .concat(),
    );
    assert!(skipped.status.success(), "{skipped:?}");
    assert_eq!(d.text("a.json"), r#"{"id":"001","n":0}"#);
    failure(
        &d.run(&[&plan[..], &["--expect-missing", "/n"]].concat()),
        1,
        "expectation_failed",
    );
    let apply = get(&plan);
    assert!(apply.status.success(), "{apply:?}");
    assert_eq!(d.text("a.json"), r#"{"id":"001","n":2}"#);
    assert_eq!(d.text("b.json"), r#"{"id":"1","n":0}"#);
    d.write("b.json", r#"{"id":1,"n":0}"#);
    failure(&get(&plan), 1, "document_type_mismatch");
}

#[test]
fn incompatible_table_options_fail_before_opening_a_source() {
    let d = Dir::new();
    for options in [
        &["--to", "csv", "--unique"][..],
        &["--to", "tsv", "--sort"],
        &["--to", "csv", "--require-type", "integer"],
        &["--where", "/id", "--equals-json", "1", "--equals-text", "1"],
        &["--where", "/id"],
    ] {
        let out = d.run(
            &[
                &["query", "--raw", "--input-format", "csv", "missing"][..],
                options,
            ]
            .concat(),
        );
        assert_eq!(out.status.code(), Some(1), "{options:?} {out:?}");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn dynamic_table_key_is_literal_and_a_failed_lookup_never_writes() {
    let d = Dir::new();
    let file = "items.csv";
    let source = "\u{feff}title,sku\r\n\"red\",-a/b~c\r\n\"other\nrow\",002";
    d.write(file, source);
    let pointer = d.run(&["path", "--raw", "--", "-a/b~c", "title"]);
    assert!(pointer.status.success());
    assert_eq!(pointer.stdout, b"/-a~1b~0c/title");
    let pointer = std::str::from_utf8(&pointer.stdout).unwrap();
    let update = [
        "set",
        file,
        pointer,
        "--id-at=",
        "--id-field",
        "sku",
        "--text=-blue",
    ];
    d.ok(&update);
    let expected = source.replace("\"red\"", "\"-blue\"");
    assert_eq!(d.text(file), expected);
    let select = [
        "query",
        "--raw",
        "--input-format",
        "csv",
        file,
        "--where",
        "/sku",
    ];
    let result = d
        .command(&select)
        .args(["--equals-text=-a/b~c", "--select", "/title"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!(["-blue"])
    );
    let separated = d
        .command(&select)
        .args(["--equals-text", "-a/b~c"])
        .output()
        .unwrap();
    let error = failure(&separated, 2, "cli_missing_argument_value");
    assert!(error["hint"].as_str().unwrap().contains("--equals-text="));
    for bad in [
        source.replace("-a/b~c", "missing"),
        source.replace("002", "-a/b~c"),
        format!("{source}\r\nagain,002"),
    ] {
        d.write(file, &bad);
        assert!(!d.run(&update).status.success());
        assert_eq!(d.text(file), bad);
    }
}

#[test]
fn table_edit_changes_only_the_target_cell_or_row() {
    let d = Dir::new();
    for (file, sep) in [("jobs.csv", ","), ("jobs.tsv", "\t")] {
        let header = format!("\u{feff}\"z/a\"{sep}id\r\n");
        let first = format!("\"left\r\nright\"{sep}\"alpha\"\r\n");
        let source = format!("{header}{first}old{sep}beta");
        d.write(file, &source);
        let changed = format!("\"new{sep}\"\"文\"\"\nend\"{sep}beta");
        let value = format!("new{sep}\"文\"\nend");
        let set = [
            "set",
            file,
            "/beta/z~1a",
            "--id-at",
            "",
            "--id-field",
            "id",
            "--text",
            &value,
        ];
        assert_eq!(d.ok(&set)["changed"], true);
        assert_eq!(d.ok(&set)["changed"], false);
        assert_eq!(d.text(file), format!("{header}{first}{changed}"));
        d.ok(&["add", file, "", "--json", r#"{"id":"003","z/a":"false"}"#]);
        assert_eq!(
            d.text(file),
            format!("{header}{first}{changed}\r\nfalse{sep}003")
        );
        d.ok(&["unset", file, "/0"]);
        let after = format!("{header}{changed}\r\nfalse{sep}003");
        assert_eq!(d.text(file), after);
        for bad in [
            &["set", file, "/0/unknown", "--text", "bad"][..],
            &["set", file, "/0/id", "--json", "42"],
            &["unset", file, "/0/id"],
            &["add", file, "", "--json", r#"{"id":"x"}"#],
            &["add", file, "", "--json", r#"{"id":"x","z/a":null}"#],
            &[
                "edit", file, "--set", "/0/id", "--text", "changed", "--unset", "/1/id",
            ],
        ] {
            let out = d.run(bad);
            assert_eq!(out.status.code(), Some(1), "{bad:?} {out:?}");
            assert_eq!(d.text(file), after);
        }
    }
}

#[test]
fn staged_table_schema_checks_every_row_before_changing_the_file() {
    let d = Dir::new();
    d.write(
        "row.json",
        r#"{"type":"object","required":["id"],"properties":{"id":{"pattern":"^[0-9]+$"}}}"#,
    );
    for file in ["items.csv", "items.tsv"] {
        let original = "id\r\n001\r\nwrong\r\n";
        d.write(file, original);
        let edit = |path: &str| {
            d.run(&[
                "edit", file, "--schema", "row.json", "--set", path, "--text", "002",
            ])
        };
        failure(&edit("/0/id"), 1, "staged_schema_failed");
        assert_eq!(d.text(file), original);
        let fixed = edit("/1/id");
        assert!(fixed.status.success(), "{fixed:?}");
        assert_eq!(d.text(file), "id\r\n001\r\n002\r\n");
        d.ok(&["validate", file, "--schema", "row.json"]);
    }
}

#[test]
fn native_tables_round_trip_named_rows_and_preserve_empty_headers() {
    let d = Dir::new();
    for (source, expected) in [
        ("z,a\r\n", "z\ta\n"),
        (
            "z,a\r\n001,\"one\ttwo\"\r\nfalse,",
            "z\ta\n001\t\"one\ttwo\"\nfalse\t\n",
        ),
    ] {
        d.write("source.csv", source);
        let out = d.run(&["read", "--raw", "source.csv", "--to", "tsv"]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected.as_bytes());
    }
    let args = ["read", "--raw", "-", "--to", "csv"];
    let valid = pipe_stream(&d, &args, br#"[{"z":"001","a":"false"}]"#);
    assert_eq!(valid.stdout, b"a,z\nfalse,001\n");
    for bad in [
        "[]",
        r#"[{"a":0}]"#,
        r#"[{"a":false}]"#,
        r#"[{"a":null}]"#,
        r#"[{"a":"x"},{"a":"y","b":""}]"#,
        r#"[{"a":"x"},{"b":"y"}]"#,
    ] {
        let out = pipe_stream(&d, &args, bad.as_bytes());
        failure(&out, 1, "document_unrepresentable");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn required_headers_are_checked_before_publication_even_without_rows() {
    let d = Dir::new();
    for (adapter, sep) in [("csv", ","), ("tsv", "\t")] {
        let args = [
            "query",
            "--input-format",
            adapter,
            "-",
            "--require-column",
            "id",
            "--require-column",
            "a/b",
            "--field",
            "id",
            "--at",
            "/id",
            "--to",
            "csv",
            "--output-file",
            "result.csv",
            "--replace",
        ];
        d.write("result.csv", "keep");
        let bad = pipe_stream(&d, &args, b"id\n");
        assert_eq!(failure(&bad, 1, "table_missing_column")["column"], "a/b");
        assert_eq!(d.text("result.csv"), "keep");
        let good = pipe_stream(
            &d,
            &args,
            format!("extra{sep}\"a/b\"{sep}id\r\n").as_bytes(),
        );
        assert!(good.status.success(), "{good:?}");
        assert_eq!(d.text("result.csv"), "id\n");
        assert_eq!(
            d.run(&[&args[..], &["--no-input-header"]].concat())
                .status
                .code(),
            Some(1)
        );
    }
    let bad = d.run(&[
        "query",
        "--raw",
        "--input-format",
        "json",
        "-",
        "--require-column",
        "id",
    ]);
    assert_eq!(bad.status.code(), Some(1));
}

#[test]
fn projections_can_check_all_rows_or_only_filter_matches() {
    let d = Dir::new();
    let data = br#"[{"ok":false},{"ok":true,"id":"yes"}]"#;
    let filter = ["--where", "/ok", "--equals-json", "true"];
    let checks = ["--require", "/id", "--type", "string"];
    for projection in [
        &["--select", "/id"][..],
        &["--field", "item", "--at", "/id"],
    ] {
        let run = |first: &[&str], second: &[&str]| {
            pipe_stream(
                &d,
                &[&["query", "--raw", "-"][..], first, second, projection].concat(),
                data,
            )
        };
        failure(&run(&checks, &filter), 1, "document_path_not_found");
        let matched = run(&filter, &checks);
        assert!(matched.status.success(), "{matched:?}");
        assert!(String::from_utf8_lossy(&matched.stdout).contains("yes"));
    }
}

#[cfg(feature = "toml")]
#[test]
fn source_guards_distinguish_native_dates_before_normalization_or_edits() {
    let d = Dir::new();
    let body =
        "clock = 2020-01-02\nquoted = '2020-01-02'\n[[rows]]\nid = 'item'\nday = 2020-01-02\n";
    d.write("input.toml", body);
    let file = "input.toml";
    assert_eq!(d.run(&["type", "--raw", file, "/clock"]).stdout, b"string");
    assert_eq!(
        d.run(&["type", "--raw", file, "/clock", "--source"]).stdout,
        b"datetime"
    );
    assert_eq!(
        d.run(&["type", "--raw", file, "/quoted", "--source"])
            .stdout,
        b"string"
    );
    assert_eq!(
        d.run(&[
            "read",
            "--raw",
            "--to",
            "text",
            file,
            "/rows/item/day",
            "--id-at",
            "/rows",
            "--id-field",
            "id",
            "--require-source-type",
            "datetime"
        ])
        .stdout,
        b"2020-01-02"
    );
    assert!(
        d.run(&["read", "--raw", file, "/clock", "--require-type", "string"])
            .status
            .success()
    );
    for args in [
        vec![
            "read",
            "--raw",
            file,
            "/quoted",
            "--require-source-type",
            "datetime",
        ],
        vec![
            "read",
            "--raw",
            file,
            "/clock",
            "--require-source-type",
            "string",
        ],
        vec![
            "set",
            file,
            "/clock",
            "--require-source-type",
            "string",
            "--text",
            "x",
        ],
        vec![
            "edit",
            file,
            "--set",
            "/clock",
            "--text",
            "x",
            "--require-source-type",
            "string",
        ],
    ] {
        d.refused(&args, 1, "document_type_mismatch");
        assert_eq!(d.text(file), body);
    }
    assert_eq!(
        d.run(&[
            "read",
            "--raw",
            "--to",
            "text",
            file,
            "/clock",
            "--require-type",
            "string",
            "--require-source-type",
            "datetime"
        ])
        .status
        .code(),
        Some(1)
    );
    d.write("post.md", &format!("+++\n{body}+++\nText\n"));
    assert_eq!(
        d.run(&[
            "type",
            "--raw",
            "post.md",
            "/clock",
            "--input-format",
            "toml-frontmatter",
            "--source"
        ])
        .stdout,
        b"datetime"
    );
    d.write("hidden.toml", "key_secret = 2020-01-02\n");
    d.refused(
        &["type", "--raw", "hidden.toml", "/key_secret", "--source"],
        1,
        "document_secret_redacted",
    );
}

#[cfg(feature = "plist")]
#[test]
fn native_property_list_kinds_survive_array_and_dictionary_decoding() {
    let d = Dir::new();
    d.write("text.plist", "<plist><dict><key>a</key><data>aGk=</data><key>a</key><string>aGk=</string><key>b</key><array><date>2020-01-02T03:04:05Z</date><data>aGk=</data></array></dict></plist>");
    let kind = |file: &str, path: &str| d.run(&["type", "--raw", file, path, "--source"]).stdout;
    assert_eq!(kind("text.plist", "/a"), b"string");
    assert_eq!(kind("text.plist", "/b/0"), b"date");
    assert_eq!(kind("text.plist", "/b/1"), b"data");
    let values = plist::Value::Array(vec![
        plist::Value::Data(vec![1, 2]),
        plist::Value::Uid(plist::Uid::new(2)),
    ]);
    values.to_file_binary(d.at("b.plist")).unwrap();
    assert_eq!(kind("b.plist", "/0"), b"data");
    assert_eq!(kind("b.plist", "/1"), b"uid");
    d.refused(
        &[
            "read",
            "--raw",
            "b.plist",
            "/1",
            "--require-source-type",
            "integer",
        ],
        1,
        "document_type_mismatch",
    );
}

#[test]
fn headerless_tables_use_every_record_and_never_guess_names() {
    let d = Dir::new();
    for (adapter, sep) in [("csv", ","), ("tsv", "\t")] {
        let args = [
            "query",
            "--raw",
            "--input-format",
            adapter,
            "-",
            "--no-input-header",
        ];
        let input = format!("x{sep}x\r\n001{sep}\"a\nb\"\r\n");
        let out = pipe_stream(&d, &args, input.as_bytes());
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"[[\"x\",\"x\"],[\"001\",\"a\\nb\"]]\n");
        assert_eq!(pipe_stream(&d, &args, b"").stdout, b"[]\n");
        let bad = pipe_stream(&d, &args, format!("x{sep}y\nz").as_bytes());
        assert!(!bad.status.success() && bad.stdout.is_empty());
    }
    let bad = d.run(&[
        "query",
        "--raw",
        "--input-format",
        "json",
        "missing",
        "--no-input-header",
    ]);
    assert_eq!(bad.status.code(), Some(1));
}

#[test]
fn tables_preserve_columns_empty_cells_and_typed_filter_boundaries() {
    let d = Dir::new();
    let source =
        "state,id,description,note\r\nok,001,\"a,b \"\"文\"\"\r\nnext\",\r\nno,002,x,other\r\n";
    d.write("jobs.csv", source);
    let out = d.run(&[
        "query",
        "--raw",
        "jobs.csv",
        "--field",
        "id",
        "--at",
        "/id",
        "--field",
        "description",
        "--at",
        "/description",
        "--no-header",
        "--to",
        "tsv",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        "001\t\"a,b \"\"文\"\"\r\nnext\"\n002\tx\n".as_bytes()
    );
    let project = [
        "query",
        "--raw",
        "--input-format",
        "csv",
        "-",
        "--where",
        "/id",
        "--equals-text",
        "001",
        "--where",
        "/note",
        "--equals-text",
        "",
        "--field",
        "z",
        "--at",
        "/id",
        "--field",
        "a",
        "--at",
        "/description",
        "--to",
        "tsv",
        "--require-count",
        "1",
    ];
    let out = pipe_stream(&d, &project, source.as_bytes());
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        "z\ta\n001\t\"a,b \"\"文\"\"\r\nnext\"\n".as_bytes()
    );
    let back = pipe_stream(
        &d,
        &[
            "query",
            "--raw",
            "--input-format",
            "tsv",
            "-",
            "--to",
            "jsonl",
        ],
        &out.stdout,
    );
    assert!(back.status.success(), "{back:?}");
    assert_eq!(
        back.stdout,
        "{\"a\":\"a,b \\\"文\\\"\\r\\nnext\",\"z\":\"001\"}\n".as_bytes()
    );
    d.refused(
        &["query", "jobs.csv", "--where", "/id", "--equals-json", "1"],
        1,
        "document_type_mismatch",
    );
    let events = d.run(&[
        "query",
        "jobs.csv",
        "--where",
        "/state",
        "--equals-text",
        "ok",
    ]);
    assert!(events.status.success(), "{events:?}");
    let saved = pipe_stream(
        &d,
        &[
            "query",
            "--from-events",
            "-",
            "--output-file",
            "one.csv",
            "--to",
            "csv",
            "--require-count",
            "1",
        ],
        &events.stdout,
    );
    assert!(saved.status.success(), "{saved:?}");
    assert_eq!(
        d.text("one.csv"),
        "description,id,note,state\n\"a,b \"\"文\"\"\r\nnext\",001,,ok\n"
    );
    d.ok(&[
        "query",
        "--output-file",
        "all.tsv",
        "jobs.csv",
        "--to",
        "tsv",
    ]);
    assert!(
        d.text("all.tsv")
            .starts_with("state\tid\tdescription\tnote\n")
    );
    for input in [source, "state,id,description,note"] {
        let out = pipe_stream(
            &d,
            &[
                "query",
                "--raw",
                "--input-format",
                "csv",
                "-",
                "--where",
                "/state",
                "--equals-text",
                "absent",
                "--to",
                "csv",
            ],
            input.as_bytes(),
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"state,id,description,note\n");
    }
}

#[test]
fn table_projection_preserves_numbers_filters_by_type_and_checks_empty_results() {
    let d = Dir::new();
    let input = br#"[{"ok":true,"id":"001","n":12345678901234567890123456789.0001},{"ok":false}]"#;
    let args = [
        "query",
        "--raw",
        "--input-format",
        "json",
        "-",
        "--where",
        "/ok",
        "--equals-json",
        "true",
        "--where",
        "/id",
        "--equals-text",
        "001",
        "--field",
        "n",
        "--at",
        "/n",
        "--field",
        "enabled",
        "--at",
        "/ok",
        "--to",
        "csv",
    ];
    let out = pipe_stream(&d, &args, input);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        b"n,enabled\n12345678901234567890123456789.0001,true\n"
    );
    let empty = pipe_stream(&d, &args, b"[]");
    assert!(empty.status.success(), "{empty:?}");
    assert_eq!(empty.stdout, b"n,enabled\n");
    failure(
        &pipe_stream(
            &d,
            &[
                "query",
                "--raw",
                "--input-format",
                "json",
                "-",
                "--to",
                "csv",
            ],
            b"[]",
        ),
        1,
        "table_columns_required",
    );
    let fields = [
        "query",
        "--raw",
        "-",
        "--field",
        "id",
        "--at",
        "/id",
        "--field",
        "v",
        "--at",
        "/v",
        "--to",
        "tsv",
        "--no-header",
    ];
    let missing = pipe_stream(
        &d,
        &fields,
        br#"[{"id":1},{"v":false},{"id":null,"v":"a\tb"}]"#,
    );
    failure(&missing, 1, "document_path_not_found");
    assert!(missing.stdout.is_empty());
}

#[test]
fn bad_tables_never_publish_a_prefix_overwrite_an_input_or_disclose_cells() {
    let d = Dir::new();
    d.write("report.tsv", "original");
    let args = [
        "query",
        "--input-format",
        "csv",
        "-",
        "--to",
        "tsv",
        "--output-file",
        "report.tsv",
    ];
    for bad in [
        "id,id\n1,2",
        "id,value\n1,CANARY\n2",
        "id\nCANARY\n\"unfinished",
        "id,token_secret\n1,CANARY",
        "id\nx\nCANARY\0",
    ] {
        let out = pipe_stream(&d, &args, bad.as_bytes());
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("CANARY"));
        assert_eq!(d.text("report.tsv"), "original");
    }
    let collect = [
        "query",
        "--raw",
        "--input-format",
        "json",
        "-",
        "--to",
        "csv",
    ];
    for bad in [
        r#"{"other":2}"#,
        r#"{"a":null}"#,
        r#"{"a":[]}"#,
        r#"{"a":{}}"#,
        r#"{"a":"\u0000"}"#,
    ] {
        let input = format!(r#"[{{"a":1}},{bad}]"#);
        for options in [&[][..], &["--output-file", "report.tsv"][..]] {
            let out = pipe_stream(&d, &[&collect[..], options].concat(), input.as_bytes());
            assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
            assert_eq!(d.text("report.tsv"), "original");
        }
    }
    let original = "id,api_secret\n1,CANARY\n";
    d.write("private.csv", original);
    for args in [
        &[
            "query",
            "--raw",
            "private.csv",
            "--field",
            "id",
            "--at",
            "/id",
            "--field",
            "key",
            "--at",
            "/api_secret",
            "--to",
            "csv",
        ][..],
        &[
            "query",
            "--raw",
            "--input-format",
            "csv",
            "private.csv",
            "--where",
            "/api_secret",
            "--equals-text",
            "x",
            "--select",
            "/id",
        ],
        &[
            "query",
            "--raw",
            "--input-format",
            "csv",
            "private.csv",
            "--to",
            "csv",
            "--field",
            "name",
            "--at",
            "/api_secret",
        ],
        &[
            "query",
            "--input-format",
            "csv",
            "private.csv",
            "--select",
            "/id",
            "--output-file",
            "private.csv",
        ],
        &[
            "query",
            "--raw",
            "--input-format",
            "csv",
            "private.csv",
            "--select",
            "/id",
            "--max-input-bytes",
            "2",
        ],
        &[
            "raw",
            "values",
            "private.csv",
            "/0/id",
            "--to",
            "tsv",
            "--to",
            "nul",
        ],
        &[
            "query",
            "--raw",
            "--input-format",
            "csv",
            "private.csv",
            "--from-json",
            "private.csv",
        ],
    ] {
        let out = d.run(args);
        assert!(
            !out.status.success() && out.stdout.is_empty(),
            "{args:?} {out:?}"
        );
        assert!(!String::from_utf8_lossy(&out.stderr).contains("CANARY"));
        assert_eq!(d.text("private.csv"), original);
    }
    let public = d.run(&[
        "query",
        "--raw",
        "--input-format",
        "csv",
        "private.csv",
        "--field",
        "name",
        "--at",
        "/id",
        "--to",
        "csv",
    ]);
    assert!(public.status.success(), "{public:?}");
    assert_eq!(public.stdout, b"name\n1\n");
}

#[test]
fn event_paths_address_payloads_only() {
    let d = Dir::new();
    let input = concat!(
        r#"{"kind":"data","trace":{"source":"demo"},"data":{"kind":"inner","rows":[1]}}"#,
        "\n",
        r#"{"kind":"result","result":{"code":"collection","item_count":1}}"#
    );
    let save = |args: &[&str]| {
        pipe_stream(
            &d,
            &[
                &[
                    "query",
                    "--from-events",
                    "-",
                    "--output-file",
                    "out.json",
                    "--replace",
                ][..],
                args,
            ]
            .concat(),
            input.as_bytes(),
        )
    };
    assert!(save(&[]).status.success());
    let rows: Value = serde_json::from_str(&d.text("out.json")).unwrap();
    assert_eq!(rows[0]["kind"], "inner");
    assert!(rows[0].get("trace").is_none());
    assert!(save(&["--select", "/rows"]).status.success());
    assert!(!save(&["--select", "/data/rows"]).status.success());
    assert_eq!(d.text("out.json"), "[[1]]\n");
    let terminal = br#"{"kind":"result","result":{"value":false}}"#;
    assert!(
        !pipe_stream(
            &d,
            &[
                "query",
                "--from-events",
                "-",
                "--select",
                "/result/value",
                "--result"
            ],
            terminal
        )
        .status
        .success()
    );
    assert!(
        pipe_stream(
            &d,
            &[
                "query",
                "--from-events",
                "-",
                "--output-file",
                "out.json",
                "--replace",
                "--result"
            ],
            terminal
        )
        .status
        .success()
    );
    let rows: Value = serde_json::from_str(&d.text("out.json")).unwrap();
    assert_eq!(rows[0]["value"], false);
}

#[test]
fn manifest_roots_lines_and_first_publication() {
    let d = Dir::new();
    d.write("src/-a", "right");
    d.write("-a", "wrong");
    d.write("src/ [b]", "other");
    fs::create_dir(d.at("out")).unwrap();
    let copy = [
        "file",
        "stage",
        "--root",
        "src",
        "--from-lines",
        "paths",
        "--leaf-only",
        "--skip-empty",
        "--destination",
        "out",
    ];
    for bad in ["-a\nmissing", "-a\n../-a", "-a\n-a", "-a\n/abs"] {
        d.write("paths", bad);
        assert!(!d.run(&copy).status.success());
        assert!(!d.at("out/-a").exists());
    }
    d.write("paths", "-a\r\n\n [b]");
    d.ok(&copy);
    assert_eq!(d.text("out/-a"), "right");
    assert_eq!(d.text("out/ [b]"), "other");
    for (lines, expected) in [
        ("", "[]"),
        ("\n", r#"[""]"#),
        (" a\r\n\nb", r#"[" a","","b"]"#),
    ] {
        d.write("lines", lines);
        let o = d.run(&["text", "lines", "--raw", "--to", "json", "lines"]);
        assert!(o.status.success(), "{o:?}");
        assert_eq!(String::from_utf8(o.stdout).unwrap().trim(), expected);
    }
    for args in [
        &["file", "list", "src"][..],
        &["query", "--directory", "src"],
    ] {
        let output = d
            .command(args)
            .args(["--suffix", ".json", "--output-file", "src/./out.json"])
            .output()
            .unwrap();
        failure(&output, 1, "output_is_input");
        assert!(!d.at("src/out.json").exists());
    }
}

#[cfg(unix)]
#[test]
fn child_exit_does_not_end_an_inherited_output_pipe() {
    let d = Dir::new();
    d.write("result", "old");
    let run = |delay: &str| {
        d.run(&[
            "shell",
            "exec",
            "--replace",
            "--timeout-ms",
            delay,
            "--output-file",
            "result",
            "--",
            "/bin/sh",
            "-c",
            "printf first; (sleep 0.25; printf last) &",
        ])
    };
    failure(&run("70"), 1, "run_timeout");
    assert_eq!(d.text("result"), "old");
    assert!(run("4000").status.success());
    assert_eq!(d.text("result"), "firstlast");
}

#[test]
fn composition_orders_constraints_and_retains_types() {
    let d = Dir::new();
    d.write(
        "rows.json",
        r#"[{"rows":[{"ok":false},{"ok":true,"n":"a\nb","b":null,"token_secret":"never"}]}]"#,
    );
    let report = |args: &[&str]| {
        d.command(&[
            "query",
            "--raw",
            "--input-format",
            "json",
            "rows.json",
            "--items",
            "/rows",
        ])
        .args(args)
        .args([
            "--field", "label", "--at", "/n", "--field", "extra", "--at", "/b",
        ])
        .output()
        .unwrap()
    };
    assert!(
        !report(&[
            "--require",
            "/n",
            "--type",
            "string",
            "--where",
            "/ok",
            "--equals-json",
            "true"
        ])
        .status
        .success()
    );
    let ok = report(&[
        "--where",
        "/ok",
        "--equals-json",
        "true",
        "--require",
        "/n",
        "--type",
        "nonempty-string",
    ]);
    assert!(ok.status.success(), "{ok:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&ok.stdout).unwrap(),
        json!([{"label":"a\nb","extra":null}])
    );
    let ambiguous = report(&[
        "--where",
        "/ok",
        "--equals-json",
        "true",
        "--require",
        "/n",
        "--type",
        "string",
        "--nonempty",
        "--select",
        "/n",
    ]);
    assert!(!ambiguous.status.success(), "{ambiguous:?}");
    assert!(
        String::from_utf8_lossy(&ambiguous.stderr).contains("nonempty-string"),
        "{ambiguous:?}"
    );
    assert!(
        !report(&[
            "--where",
            "/ok",
            "--equals-json",
            "true",
            "--secret-name",
            "n"
        ])
        .status
        .success()
    );
    d.write("words", "xyz\r\na.b\n.\n");
    let out = d.run(&[
        "text",
        "lines",
        "--raw",
        "--to",
        "json",
        "words",
        "--contains",
        ".",
    ]);
    assert_eq!(out.stdout, b"[\"a.b\",\".\"]\n");
}

#[test]
fn document_values_and_result_conditions() {
    let d = Dir::new();
    d.write("in.toml", "[cfg]\nx = 2\ntoken_secret = 'canary'\n");
    d.write("out.json", r#"{"n":1}"#);
    let set = |path: &str| {
        d.run(&[
            "set",
            "out.json",
            "/n",
            "--from-document",
            "in.toml",
            "--at",
            path,
        ])
    };
    for path in ["/cfg", "/cfg/token_secret", "/missing"] {
        let out = set(path);
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("canary"));
        assert_eq!(d.text("out.json"), r#"{"n":1}"#);
    }
    let ok = set("/cfg/x");
    assert!(ok.status.success(), "{ok:?}");
    assert!(
        d.run(&["assert", "equals", "out.json", "/n", "--equals-json", "2"])
            .status
            .success()
    );
    for (s, code) in [("true", 0), ("false", 1), ("\"false\"", 1)] {
        d.write(
            "gate",
            &format!(r#"{{"kind":"result","result":{{"ok":{s}}}}}"#),
        );
        assert_eq!(
            d.run(&[
                "assert",
                "equals",
                "gate",
                "/ok",
                "--equals-json",
                "true",
                "--result"
            ])
            .status
            .code(),
            Some(code)
        );
    }
    d.write("gate", "{\"kind\":\"result\",\"result\":true}\n{}");
    assert_eq!(
        d.run(&[
            "assert",
            "equals",
            "gate",
            "",
            "--equals-json",
            "true",
            "--result"
        ])
        .status
        .code(),
        Some(1)
    );
    d.write("empty.json", "[]");
    for (flag, code) in [("--any", 1), ("--all", 0), ("--none", 0)] {
        assert_eq!(
            d.run(&["assert", "has", "empty.json", flag, ""])
                .status
                .code(),
            Some(code)
        );
    }
    assert_eq!(
        d.run(&["bool", "same-bytes", "out.json", "absent"])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn explicit_creation_schema_and_scoped_batch() {
    let d = Dir::new();
    d.write("cfg.json", r#"{"x":[]}"#);
    let create = |path: &str| d.run(&["set", "cfg.json", path, "--create-key", "--json", "7"]);
    assert!(!create("/missing/child").status.success());
    assert!(!create("/x").status.success());
    assert!(create("/v").status.success());
    assert!(!create("/v").status.success());
    let before = d.text("cfg.json");
    d.write(
        "schema.json",
        r#"{"type":"object","required":["x"],"properties":{"x":{"type":"string"}}}"#,
    );
    let edit = |v: &str| {
        d.run(&[
            "edit",
            "cfg.json",
            "--schema",
            "schema.json",
            "--replace-at",
            "/x",
            "--json",
            v,
        ])
    };
    let no = edit("2");
    failure(&no, 1, "staged_schema_failed");
    assert_eq!(d.text("cfg.json"), before);
    let yes = edit("\"ok\"");
    assert!(yes.status.success(), "{yes:?}");
    d.write("data/x.json", r#"{"a":1}"#);
    d.write("data/sub/y.json", r#"{"a":"1"}"#);
    let apply = || {
        d.run(&[
            "plan",
            "apply",
            "--directory",
            "data",
            "--recursive",
            "--suffix",
            ".json",
            "--require-type",
            "number",
            "--set",
            "/a",
            "--json",
            "2",
            "--require-count",
            "2",
        ])
    };
    assert!(!apply().status.success());
    assert_eq!(d.text("data/x.json"), r#"{"a":1}"#);
    d.write("data/sub/y.json", r#"{"a":1}"#);
    let ok = apply();
    assert!(ok.status.success(), "{ok:?}");
    fs::create_dir_all(d.at("out/sub")).unwrap();
    d.ok(&[
        "file",
        "stage",
        "--directory",
        "data",
        "--recursive",
        "--preserve-tree",
        "--destination",
        "out",
    ]);
    assert_eq!(d.text("out/sub/y.json"), r#"{"a":2}"#);
}

#[test]
fn file_predicates_count_only_matches_before_any_write() {
    let d = Dir::new();
    d.write("src/a.json", r#"{"ok":true,"v":0}"#);
    d.write("src/b.json", r#"{"ok":false,"v":0}"#);
    fs::create_dir(d.at("out")).unwrap();
    let select = [
        "--directory",
        "src",
        "--where",
        "/ok",
        "--equals-json",
        "true",
        "--require-count",
        "1",
    ];
    d.refused(
        &[
            "file",
            "stage",
            "--destination",
            "out",
            "--directory",
            "src",
            "--where",
            "/ok",
            "--equals-json",
            "true",
        ],
        1,
        "cli_unknown_argument",
    );
    d.ok(&[
        "file",
        "stage",
        "--destination",
        "out",
        "--directory",
        "src",
        "--name",
        "a.json",
        "--require-count",
        "1",
    ]);
    let command = &[
        "plan",
        "apply",
        "--set",
        "/v",
        "--json",
        "1",
        "--require-type",
        "number",
    ][..];
    {
        let invoke = || d.command(command).args(select).output().unwrap();
        d.write("src/z.json", r#"{"ok":"false"}"#);
        assert!(!invoke().status.success());
        assert_eq!(d.text("out/a.json"), r#"{"ok":true,"v":0}"#);
        assert_eq!(d.text("src/a.json"), r#"{"ok":true,"v":0}"#);
        fs::remove_file(d.at("src/z.json")).unwrap();
        let ok = invoke();
        assert!(ok.status.success(), "{ok:?}");
    }
    assert!(!d.at("out/b.json").exists());
    assert_eq!(d.text("out/a.json"), r#"{"ok":true,"v":0}"#);
    assert_eq!(d.text("src/a.json"), r#"{"ok":true,"v":1}"#);
    assert_eq!(d.text("src/b.json"), r#"{"ok":false,"v":0}"#);
}

#[test]
fn publication_refuses_diagnostic_alias_before_creating_either_file() {
    let d = Dir::new();
    d.write("sub/rows.json", "[]");
    for report in ["report.json", "existing.json"] {
        d.write("existing.json", "original");
        let out = d.run(&[
            "query",
            "--input-format",
            "json",
            "sub/rows.json",
            "--output-file",
            report,
            "--stderr-file",
            &format!("sub/../{report}"),
        ]);
        assert!(!out.status.success());
        assert_eq!(d.text("existing.json"), "original");
        assert!(!d.temp.path().join("report.json").exists());
    }
}

#[test]
fn explicit_result_source_preserves_type_errors_and_completion() {
    let d = Dir::new();
    let args = [
        "set",
        "target.json",
        "/live",
        "--from",
        "-",
        "--at",
        "/result/value",
    ];
    let end = r#"{"kind":"result","result":{"value":true}}"#;
    let err = r#"{"kind":"error","error":{"code":"gate_failed","message":"denied","retryable":false},"trace":{"request_id":"a"}}"#;
    let data = r#"{"kind":"data","data":null}"#;
    for text in [
        String::new(),
        "{".into(),
        format!("{end}\n{end}"),
        format!("{data}\n{end}"),
        format!("{err}\n{end}"),
        format!("{data}\n{err}"),
    ] {
        d.write("target.json", r#"{"live":false}"#);
        let out = pipe_stream(&d, &args, text.as_bytes());
        assert!(!out.status.success(), "{text}: {out:?}");
        assert_eq!(d.text("target.json"), r#"{"live":false}"#);
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        if text.ends_with(err) {
            assert_eq!(error, serde_json::from_str::<Value>(err).unwrap());
        }
        if text.starts_with(err) {
            assert_eq!(error["error"]["code"], "stream_after_terminal");
        }
    }
    let out = pipe_stream(&d, &args, end.as_bytes());
    assert!(out.status.success(), "{out:?}");
    assert_eq!(d.text("target.json"), r#"{"live":true}"#);
    let out = pipe_stream(
        &d,
        &["query", "--from-events", "-", "--output-to", "stdout"],
        err.as_bytes(),
    );
    assert!(!out.status.success());
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        serde_json::from_str::<Value>(err).unwrap()
    );
}

#[test]
fn guarded_writes_check_switch_count_state_and_schema_before_commit() {
    let d = Dir::new();
    let source = r#"{"active":false,"rows":[{"v":1},{"v":2}]}"#;
    d.write("doc.json", source);
    d.write("never.json", "false");
    let base = [
        "set",
        "doc.json",
        "/v",
        "--json",
        "3",
        "--within",
        "/rows",
        "--where-has",
        "/v",
    ];
    let args = |a: &[&'static str]| [&base[..], a].concat();
    let skip = d.ok(&args(&[
        "--when",
        "/active",
        "--equals-json",
        "true",
        "--expect-missing",
        "/v",
        "--schema",
        "absent",
    ]));
    assert_eq!(skip["skipped"], true);
    assert_eq!(skip["changed"], false);
    for extra in [
        &["--count", "1"][..],
        &["--all", "--expect", "/v", "--lt", "2"],
        &["--count", "2", "--schema", "never.json"],
    ] {
        let o = d.run(&args(extra));
        assert_eq!(o.status.code(), Some(1), "{o:?}");
        assert!(o.stdout.is_empty());
        assert_eq!(d.text("doc.json"), source);
    }
    let change = args(&[
        "--when-has",
        "/active",
        "--all",
        "--expect",
        "/v",
        "--gte",
        "1",
    ]);
    assert_eq!(d.ok(&change)["changed"], true);
    let again = d.ok(&change);
    assert_eq!(again["changed"], false);
    assert_eq!(again["skipped"], false);
    assert_eq!(
        serde_json::from_str::<Value>(&d.text("doc.json")).unwrap()["rows"],
        json!([{"v":3},{"v":3}])
    );
}

#[test]
fn publication_fences_and_disclosure_are_checked_before_writing() {
    let d = Dir::new();
    d.write("safe/doc.json", r#"{"v_secret":"canary"}"#);
    d.write("outside", "keep");
    for extra in [
        &["--reveal-secret"][..],
        &["--to", "text"],
        &["--raw", "--output-file", "outside", "--replace"],
        &[
            "--output-file",
            "outside",
            "--under",
            "safe",
            "--replace",
            "--reveal-secret",
        ],
        &["--output-file", "outside", "--reveal-secret"],
    ] {
        let o = d
            .command(&["read", "safe/doc.json", "/v_secret"])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{o:?}");
        assert!(o.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&o.stderr).contains("canary"));
        assert_eq!(d.text("outside"), "keep");
    }
    let result = d.ok(&[
        "read",
        "safe/doc.json",
        "/v_secret",
        "--to",
        "text",
        "--output-file",
        "safe/out",
        "--under-tmp",
        "--reveal-secret",
        "--under",
        "safe",
    ]);
    assert_eq!(d.text("safe/out"), "canary");
    assert!(!result.to_string().contains("canary"));
}

#[test]
fn queries_keep_decimal_precision_and_compare_instants() {
    let d = Dir::new();
    d.write("rows.json",r#"[{"id":"x","n":9007199254740993,"t":"2026-01-01T01:00:00+01:00"},{"id":"y","n":9007199254740992},{"id":"x","n":1}]"#);
    let result = d.run(&[
        "query",
        "rows.json",
        "--unique-by",
        "/id",
        "--sort-by",
        "/n",
        "--numeric",
        "--offset",
        "1",
        "--limit",
        "1",
        "--raw",
    ]);
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!([{"id":"x","n":9007199254740993u64,"t":"2026-01-01T01:00:00+01:00"}])
    );
    for (path, op, value, answer) in [
        ("/0/t", "--after-rfc3339", "2026-01-01T00:00:00Z", false),
        ("/0/n", "--gt", "9007199254740992.999", true),
    ] {
        assert_eq!(
            d.ok(&["bool", "compare", "rows.json", path, op, value])["matched"],
            answer
        );
    }
}

#[test]
fn rooted_plan_checks_all_operation_kinds_and_then_rechecks_before_apply() {
    let d = Dir::new();
    d.write("root/doc.json", r#"{"items":[],"old":1}"#);
    for name in ["src", "move", "delete", "note"] {
        d.write(&format!("root/{name}"), "one");
    }
    let plan = json!({"operations":[
 {"operation":"set","file":"doc.json","path":"/a","value":1},
 {"operation":"add","file":"doc.json","path":"/items","value":2},
 {"operation":"unset","file":"doc.json","path":"/old"},
 {"operation":"edit","file":"doc.json","steps":[{"operation":"expect","path":"/a","value":1},{"operation":"set","path":"/a","value":3}]},
 {"operation":"text_replace","file":"note","old":"one","new":"two"},
 {"operation":"copy","source":"src","destination":"copy"},
 {"operation":"rename","source":"move","destination":"moved"},
 {"operation":"remove","file":"delete"}]});
    d.write("plan.json", &plan.to_string());
    let args = |verb: &'static str| {
        [
            "plan",
            verb,
            "plan.json",
            "--root",
            "root",
            "--under",
            "root",
        ]
    };
    d.ok(&args("check"));
    assert!(!d.at("root/copy").exists());
    assert_eq!(d.text("root/note"), "one");
    d.write("root/moved", "conflict");
    assert_eq!(d.run(&args("apply")).status.code(), Some(1));
    assert_eq!(d.text("root/delete"), "one");
    assert_eq!(d.text("root/note"), "one");
    fs::remove_file(d.at("root/moved")).unwrap();
    d.ok(&args("apply"));
    assert_eq!(d.text("root/copy"), "one");
    assert_eq!(d.text("root/moved"), "one");
    assert_eq!(d.text("root/note"), "two");
    assert!(!d.at("root/delete").exists());
    assert_eq!(
        serde_json::from_str::<Value>(&d.text("root/doc.json")).unwrap(),
        json!({"a":3,"items":[2]})
    );
}

#[test]
fn checked_publication_keeps_guard_diagnostics() {
    let d = Dir::new();
    d.write("safe/doc.json", "true");
    for (path, code) in [
        ("outside", "guard_outside_containment"),
        ("safe/../outside", "guard_traversal_segment"),
        (".", "guard_rejected_target"),
    ] {
        let o = d.run(&[
            "read",
            "safe/doc.json",
            "",
            "--output-file",
            path,
            "--under",
            "safe",
            "--under-tmp",
        ]);
        let error = failure(&o, 1, code);
        assert_eq!(error["argument_id"], "output_file");
    }
}

#[test]
fn filtered_row_removal_uses_original_indexes() {
    let d = Dir::new();
    for args in [
        &["unset", "rows.csv", ""][..],
        &[
            "edit",
            "rows.csv",
            "--expect",
            "/keep",
            "--equals-text",
            "n",
            "--unset",
            "",
        ],
    ] {
        d.write("rows.csv", "id,keep\n1,n\n2,y\n3,n\n4,y\n");
        d.ok(&[
            args,
            &["--where", "/keep", "--equals-text", "n", "--count", "2"],
        ]
        .concat());
        assert_eq!(d.text("rows.csv"), "id,keep\n2,y\n4,y\n");
    }
    d.write("doc.json", r#"{"items":[1,2,3]}"#);
    for args in [
        &["unset", "doc.json", ""][..],
        &[
            "edit", "doc.json", "--within", "/items", "--where", "", "--gt", "1", "--all",
            "--unset", "", "--unset", "/key",
        ],
    ] {
        assert!(!d.run(args).status.success());
        assert_eq!(d.text("doc.json"), r#"{"items":[1,2,3]}"#);
    }
    d.ok(&[
        "unset", "doc.json", "", "--within", "/items", "--where", "", "--gt", "1", "--all",
    ]);
    assert_eq!(d.text("doc.json"), r#"{"items":[1]}"#);
}

#[test]
fn predicates_address_the_result_payload() {
    let d = Dir::new();
    d.write(
        "events",
        r#"{"kind":"result","result":{"ready":true,"result":{"ready":false}}}"#,
    );
    for (path, expected) in [("/ready", true), ("/result/ready", false)] {
        let response = d.ok(&[
            "bool",
            "equals",
            "events",
            path,
            "--equals-json",
            "true",
            "--result",
        ]);
        assert_eq!(response["matched"], expected);
    }
}

#[test]
fn file_stage_replace_repeats_without_charging_file_bytes_to_input_budget() {
    let d = Dir::new();
    let payload = vec![b'x'; 10 * 1024 * 1024];
    fs::create_dir(d.at("src")).unwrap();
    fs::create_dir(d.at("dst")).unwrap();
    fs::write(d.at("src/blob.bin"), &payload).unwrap();

    let args = [
        "file",
        "stage",
        "--directory",
        "src",
        "--destination",
        "dst",
        "--replace",
    ];
    assert_eq!(d.ok(&args)["changed_count"], 1);
    // Repeating the same --replace command on a 10 MiB file used to fail
    // because source + existing destination exceeded the 16 MiB default budget.
    assert_eq!(d.ok(&args)["changed_count"], 1);
    assert_eq!(
        fs::metadata(d.at("dst/blob.bin")).unwrap().len(),
        payload.len() as u64
    );

    // `--directory` does not read a manifest, so it rejects `--max-input-bytes`.
    failure(
        &d.run(&[
            "file",
            "stage",
            "--directory",
            "src",
            "--destination",
            "dst",
            "--replace",
            "--max-input-bytes",
            "64",
        ]),
        1,
        "cli_unregistered_combination",
    );

    // `--files` accepts `--max-input-bytes` for the manifest only; the 10 MiB
    // payload is still streamed without being charged to that budget.
    d.write("manifest.json", r#"["blob.bin"]"#);
    assert_eq!(
        d.ok(&[
            "file",
            "stage",
            "--files",
            "manifest.json",
            "--root",
            "src",
            "--destination",
            "dst",
            "--replace",
            "--max-input-bytes",
            "64",
        ])["changed_count"],
        1
    );
    let entries: Vec<_> = fs::read_dir(d.at("dst"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["blob.bin"]);
}

#[test]
fn plan_copy_rename_and_remove_stream_without_charging_file_bytes_to_budget() {
    let d = Dir::new();
    let payload = vec![b'z'; 256 * 1024];
    fs::create_dir(d.at("root")).unwrap();
    for name in ["src.bin", "move.bin", "delete.bin"] {
        fs::write(d.at(&format!("root/{name}")), &payload).unwrap();
    }
    let plan = json!({
        "operations": [
            {"operation": "copy", "source": "src.bin", "destination": "copied.bin"},
            {"operation": "rename", "source": "move.bin", "destination": "moved.bin"},
            {"operation": "remove", "file": "delete.bin"}
        ]
    });
    d.write("plan.json", &plan.to_string());
    // Budget covers only the plan JSON, far smaller than any single 256 KiB file.
    d.ok(&[
        "plan",
        "apply",
        "plan.json",
        "--root",
        "root",
        "--under",
        "root",
        "--max-input-bytes",
        "2048",
    ]);
    assert_eq!(
        fs::metadata(d.at("root/copied.bin")).unwrap().len(),
        payload.len() as u64
    );
    assert_eq!(
        fs::metadata(d.at("root/moved.bin")).unwrap().len(),
        payload.len() as u64
    );
    assert!(!d.at("root/move.bin").exists());
    assert!(!d.at("root/delete.bin").exists());
    let mut entries: Vec<_> = fs::read_dir(d.at("root"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, vec!["copied.bin", "moved.bin", "src.bin"]);
}

#[test]
fn file_stage_named_files_min_count_and_accurate_errors() {
    let d = Dir::new();
    d.write("a.txt", "alpha");
    d.write("b.txt", "beta");
    d.write("not_a_dir", "file");
    fs::create_dir(d.at("out")).unwrap();

    // Multi-file copy via repeatable --file into --destination.
    let res = d.ok(&[
        "file",
        "stage",
        "--file",
        "a.txt",
        "--file",
        "b.txt",
        "--destination",
        "out",
        "--min-count",
        "2",
    ]);
    assert_eq!(res["changed_count"], 2);
    assert_eq!(d.text("out/a.txt"), "alpha");
    assert_eq!(d.text("out/b.txt"), "beta");

    // Destination is a regular file -> destination_not_directory with file field.
    let not_dir = failure(
        &d.run(&[
            "file",
            "stage",
            "--file",
            "a.txt",
            "--destination",
            "not_a_dir",
        ]),
        1,
        "destination_not_directory",
    );
    assert_eq!(not_dir["file"], "not_a_dir");

    // Destination missing -> destination_not_found with file field.
    let missing = failure(
        &d.run(&[
            "file",
            "stage",
            "--file",
            "a.txt",
            "--destination",
            "missing_dir",
        ]),
        1,
        "destination_not_found",
    );
    assert_eq!(missing["file"], "missing_dir");

    // Manifest missing file includes item_index and file path.
    fs::create_dir(d.at("root")).unwrap();
    d.write("root/ok.txt", "ok");
    d.write("manifest.json", r#"["ok.txt","css/nope.css"]"#);
    let err = failure(
        &d.run(&[
            "file",
            "stage",
            "--files",
            "manifest.json",
            "--root",
            "root",
            "--destination",
            "out",
            "--replace",
        ]),
        1,
        "batch_failed",
    );
    assert_eq!(err["item_index"], 1);
    assert!(
        err["file"].as_str().unwrap_or("").contains("nope.css"),
        "{err}"
    );

    // --min-count rejects 0 matches on both file stage and file list.
    failure(
        &d.run(&[
            "file",
            "stage",
            "--directory",
            "root",
            "--suffix",
            ".typo",
            "--destination",
            "out",
            "--min-count",
            "1",
        ]),
        1,
        "count_mismatch",
    );
    failure(
        &d.run(&[
            "file",
            "list",
            "root",
            "--suffix",
            ".typo",
            "--min-count",
            "1",
        ]),
        1,
        "count_mismatch",
    );
}

#[cfg(unix)]
#[test]
fn file_rename_preserve_source_mode_keeps_source_permissions() {
    use std::os::unix::fs::PermissionsExt as _;
    let d = Dir::new();
    d.write("src.secret", "new");
    d.write("dst.secret", "old");
    fs::set_permissions(d.at("src.secret"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(d.at("dst.secret"), fs::Permissions::from_mode(0o644)).unwrap();

    // Without --replace, --preserve-source-mode is rejected.
    failure(
        &d.run(&[
            "file",
            "rename",
            "src.secret",
            "dst.secret",
            "--preserve-source-mode",
        ]),
        1,
        "cli_invalid_argument_value",
    );

    d.ok(&[
        "file",
        "rename",
        "src.secret",
        "dst.secret",
        "--replace",
        "--preserve-source-mode",
    ]);
    assert_eq!(d.text("dst.secret"), "new");
    let mode = fs::metadata(d.at("dst.secret"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn bool_and_assert_file_hash_stream_without_error_on_bool_mismatch() {
    let d = Dir::new();
    d.write("data.txt", "hello\n");
    let digest = d.ok(&["file", "hash", "data.txt"])["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let wrong = "0".repeat(64);

    assert_eq!(
        d.ok(&["bool", "file-hash", "data.txt", "--equals", &digest])["matched"],
        true
    );
    let mismatch = d.run(&["bool", "file-hash", "data.txt", "--equals", &wrong, "--raw"]);
    assert!(mismatch.status.success(), "{mismatch:?}");
    assert_eq!(String::from_utf8_lossy(&mismatch.stdout), "false");
    assert!(mismatch.stderr.is_empty());

    assert_eq!(
        d.ok(&["bool", "file-hash", "data.txt", "--equals", &wrong, "--not"])["matched"],
        true
    );
    failure(
        &d.run(&["assert", "file-hash", "data.txt", "--equals", &wrong]),
        1,
        "assertion_failed",
    );
}

#[test]
fn query_and_lint_stream_jsonl_and_events_beyond_total_max_input_bytes() {
    let d = Dir::new();
    // 20 lines of ~40 bytes each (~800 bytes total), while max-input-bytes is 128 (per line).
    let mut jsonl = String::new();
    let mut events = String::new();
    for i in 0..20 {
        let line = format!(r#"{{"index":{i},"label":"item-{i:02}"}}"#);
        jsonl.push_str(&line);
        jsonl.push('\n');
        events.push_str(&format!(r#"{{"kind":"data","data":{line},"trace":{{}}}}"#));
        events.push('\n');
    }
    events
        .push_str(r#"{"kind":"result","result":{"code":"collection","item_count":20},"trace":{}}"#);
    events.push('\n');
    d.write("many.jsonl", &jsonl);
    d.write("many.events.jsonl", &events);

    // Total file is > 128 bytes, but each line is < 128 bytes -> both query and lint succeed!
    let out = d.run(&[
        "query",
        "many.jsonl",
        "--max-input-bytes",
        "128",
        "--select",
        "/index",
        "--raw",
        "--to",
        "lines",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().count(), 20);

    let ev_out = d.run(&[
        "query",
        "--from-events",
        "many.events.jsonl",
        "--max-input-bytes",
        "128",
        "--select",
        "/index",
        "--raw",
        "--to",
        "lines",
    ]);
    assert!(ev_out.status.success(), "{ev_out:?}");
    assert_eq!(String::from_utf8_lossy(&ev_out.stdout).lines().count(), 20);

    assert_eq!(
        d.ok(&["lint", "many.jsonl", "--max-input-bytes", "128"])["code"],
        "lint_passed"
    );

    // A single line exceeding --max-input-bytes still fails with input_too_large.
    failure(
        &d.run(&["lint", "many.jsonl", "--max-input-bytes", "10"]),
        1,
        "input_too_large",
    );
}

#[cfg(unix)]
#[test]
fn shell_exec_quiet_and_max_output_bytes_and_step_hint() {
    let d = Dir::new();

    // --quiet is silent on success (both stdout and stderr).
    let ok = d.run(&[
        "shell",
        "exec",
        "--quiet",
        "--raw",
        "--",
        "/bin/sh",
        "-c",
        "echo loud_out; echo loud_err >&2",
    ]);
    assert!(ok.status.success(), "{ok:?}");
    assert!(ok.stdout.is_empty());
    assert!(ok.stderr.is_empty());

    // --quiet replays both stdout and stderr to stderr on failure.
    let fail = d.run(&[
        "shell",
        "exec",
        "--quiet",
        "--raw",
        "--",
        "/bin/sh",
        "-c",
        "echo tsc_style_stdout_error; echo stderr_detail >&2; exit 2",
    ]);
    assert_eq!(fail.status.code(), Some(1));
    assert!(fail.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(stderr.contains("tsc_style_stdout_error"), "{stderr}");
    assert!(stderr.contains("stderr_detail"), "{stderr}");
    assert!(stderr.contains("run_unexpected_exit"), "{stderr}");

    // --max-output-bytes caps stdout and hints how to raise it.
    let capped = failure(
        &d.run(&[
            "shell",
            "exec",
            "--max-output-bytes",
            "5",
            "--",
            "/bin/sh",
            "-c",
            "printf 1234567890",
        ]),
        1,
        "run_output_too_large",
    );
    assert!(
        capped["hint"]
            .as_str()
            .unwrap_or("")
            .contains("--max-output-bytes"),
        "{capped}"
    );

    // shell step with external command hints shell exec.
    let step_err = failure(
        &d.run(&["shell", "step", "--", "nonexistent_external_tool"]),
        1,
        "cli_unknown_command",
    );
    assert!(
        step_err["hint"]
            .as_str()
            .unwrap_or("")
            .contains("shell exec"),
        "{step_err}"
    );
}
