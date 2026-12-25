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
    assert_eq!(output.status.code(), Some(status), "{output:?}");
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
    struct Volume(PathBuf);
    impl Drop for Volume {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(&self.0)
                .status();
        }
    }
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
    let _volume = Volume(mount.clone());

    let here = |args: &[&str]| outer.command(args).current_dir(&mount).output().unwrap();
    fs::write(mount.join("f"), "text").unwrap();
    fs::create_dir(mount.join("d")).unwrap();
    for source in ["f", "d"] {
        for verb in ["copy", "rename"] {
            let error = failure(&here(&["file", verb, source, "new"]), 1, UNSUPPORTED);
            assert!(error["hint"].as_str().unwrap().contains("--replace"));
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
        ("d\na", "guard_contains_newline"),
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
    dir.refused(
        &["file", "remove", "d", "--under", "a\nb"],
        1,
        "guard_contains_newline",
    );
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
    // A search changes nothing anyway, and is not told to run itself.
    for text in ["x.y", "absent-text"] {
        let args = ["text", "find", "a", "--text", text, "--count", "3"];
        let hint = dir.refused(&args, 1, "text_count_mismatch")["hint"].to_string();
        assert!(
            !hint.contains("changed") && !hint.contains("text find"),
            "{hint}"
        );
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
fn find_asserts_a_count_and_reads_stdin() {
    let dir = Dir::new();
    dir.write("a", "one\n");
    assert_eq!(
        dir.ok(&["text", "find", "a", "--text", "two"])["match_count"],
        0
    );
    dir.ok(&["text", "find", "a", "--text", "two", "--count", "0"]);
    dir.ok(&["text", "find", "a", "--text", "one", "--count", "1"]);
    dir.refused(
        &["text", "find", "a", "--text", "one", "--count", "0"],
        1,
        "text_count_mismatch",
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
        assert_eq!(output.status.code(), Some(2), "{output:?}");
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
