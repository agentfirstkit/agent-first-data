#![cfg(all(feature = "cli", feature = "file"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]
//! CLI integration tests for `afdata raw file guard PATH`.
//!
//! These are black-box, subprocess-based (unlike `rust/src/file/guard.rs`'s own
//! `#[cfg(test)]` unit tests, which inject a fabricated cwd/home/temp-roots
//! and never touch this process's real environment). Here the point is the
//! opposite: prove the *real* `std::env::current_dir()` / `$HOME` /
//! platform-temp-area reading in `Guard::check` behaves
//! correctly, and that spoofing `TMPDIR`/`TMP`/`TEMP` on the *child* process
//! (safe — it never touches this test process's own environment) changes
//! nothing about the verdict of `--under-tmp`.

use std::path::Path;
use std::process::Command;

fn afdata() -> Command {
    Command::new(env!("CARGO_BIN_EXE_afdata"))
}

fn run(args: &[&str]) -> std::process::Output {
    afdata().args(args).output().expect("failed to run afdata")
}

fn json_stderr(output: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&output.stderr)
        .unwrap_or_else(|err| panic!("stderr is not JSON: {err}: {:?}", output.stderr))
}

fn error_code(output: &std::process::Output) -> String {
    json_stderr(output)["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("no error.code in {:?}", output.stderr))
        .to_string()
}

/// A guarded path always comes back as one absolute path with no trailing
/// newline (raw bytes, for a shell variable).
fn assert_guard_ok(output: &std::process::Output, expected: &Path) {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let stdout = String::from_utf8(output.stdout.clone()).expect("stdout is not UTF-8");
    assert!(!stdout.ends_with('\n'), "{stdout:?}");
    assert_eq!(Path::new(&stdout), plain_form(expected), "{stdout:?}");
}

/// Callers build their expectations with `std::fs::canonicalize`, which on
/// Windows answers in the `\\?\` verbatim form. The command deliberately does
/// not: that spelling is refused by the shell's own item API and reads as a UNC
/// share to .NET, so a guarded operand carrying it is one no downstream verb can
/// use. The contract itself is pinned in the unit test
/// `windows_output_is_the_drive_form_not_the_verbatim_one`; this only keeps the
/// expectations here speaking the same language.
#[cfg(windows)]
fn plain_form(path: &Path) -> std::path::PathBuf {
    use std::ffi::OsString;
    use std::path::{Component, Prefix};

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path.to_path_buf();
    };
    let Prefix::VerbatimDisk(letter) = prefix.kind() else {
        return path.to_path_buf();
    };
    let mut plain = OsString::from(format!("{}:", letter as char));
    plain.push(components.as_path().as_os_str());
    std::path::PathBuf::from(plain)
}

#[cfg(not(windows))]
fn plain_form(path: &Path) -> &Path {
    path
}

fn assert_guard_failed(output: &std::process::Output, expected_code: &str) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        output.stdout.is_empty(),
        "guard leaked to stdout on failure: {output:?}"
    );
    assert_eq!(error_code(output), expected_code, "{output:?}");
}

// ═══════════════════════════════════════════
// Base checks and the shared reject set
// ═══════════════════════════════════════════

#[cfg(windows)]
#[test]
fn rooted_paths_without_a_drive_are_ambiguous_as_operands_and_roots() {
    for path in ["/c/Users/example", r"\Users\example"] {
        assert_guard_failed(
            &run(&["file", "guard", "--raw", path]),
            "guard_unnamed_drive",
        );
        assert_guard_failed(
            &run(&["file", "guard", "--raw", "child", "--under", path]),
            "guard_unnamed_drive",
        );
    }
}

#[test]
fn path_type_accepts_a_real_directory_outside_the_reject_set() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let output = run(&["file", "guard", "--raw", elsewhere.to_str().unwrap()]);
    let expected = std::fs::canonicalize(&elsewhere).unwrap();
    assert_guard_ok(&output, &expected);
}

#[test]
fn empty_value_is_rejected_without_touching_the_filesystem() {
    let output = run(&["file", "guard", "--raw", ""]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "cli_invalid_argument_value");
}

#[cfg(unix)]
#[test]
fn only_a_newline_that_command_substitution_drops_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join("line-one\nline-two");
    let output = run(&["file", "guard", "--raw", inner.to_str().unwrap()]);
    let expected = std::fs::canonicalize(dir.path()).unwrap();
    assert_guard_ok(&output, &expected.join("line-one\nline-two"));
    for name in ["end\n", "end\r\n"] {
        let output = run(&[
            "file",
            "guard",
            "--raw",
            dir.path().join(name).to_str().unwrap(),
        ]);
        assert_guard_failed(&output, "guard_trailing_newline");
    }
}

#[test]
fn an_all_whitespace_value_is_rejected_as_empty() {
    let output = run(&["file", "guard", "--raw", "   "]);
    assert_guard_failed(&output, "guard_empty_value");
}

#[test]
fn a_value_starting_with_a_dash_survives_the_argv_boundary_as_an_absolute_path() {
    let dir = tempfile::tempdir().unwrap();
    let dashed = dir.path().join("-rf");
    std::fs::create_dir(&dashed).unwrap();

    // Bare, it is argv's problem before it is the guard's: the closed-world
    // parser reads it as an unknown short flag and fails closed.
    let bare = afdata()
        .current_dir(dir.path())
        .args(["file", "guard", "--raw", "-rf"])
        .output()
        .unwrap();
    assert_eq!(bare.status.code(), Some(1), "{bare:?}");
    assert!(bare.stdout.is_empty(), "{bare:?}");

    // Passed as a value, it comes back absolute — which is the whole point:
    // no output of this command can ever be read as an option by the verb
    // downstream of it.
    let separated = afdata()
        .current_dir(dir.path())
        .args(["file", "guard", "--raw", "--", "-rf"])
        .output()
        .unwrap();
    assert_guard_ok(&separated, &std::fs::canonicalize(&dashed).unwrap());
}

#[test]
fn a_value_with_spaces_and_a_quote_passes_through_intact() {
    let dir = tempfile::tempdir().unwrap();
    let awkward = dir.path().join("a b'c d");
    std::fs::create_dir(&awkward).unwrap();
    let output = run(&["file", "guard", "--raw", awkward.to_str().unwrap()]);
    assert_guard_ok(&output, &std::fs::canonicalize(&awkward).unwrap());
}

#[test]
fn a_home_reached_through_a_symlink_is_still_in_the_reject_set() {
    let dir = tempfile::tempdir().unwrap();
    let real_home = dir.path().join("real_home");
    std::fs::create_dir(&real_home).unwrap();
    let home_link = dir.path().join("home_link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_home, &home_link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&real_home, &home_link).unwrap();

    // `$HOME` handed out through a symlink is routine (a CI or sandbox home
    // under a symlinked temp area). The reject set must still recognize the
    // real directory it names.
    let output = afdata()
        .env(
            if cfg!(windows) { "USERPROFILE" } else { "HOME" },
            &home_link,
        )
        .args(["file", "guard", "--raw", real_home.to_str().unwrap()])
        .output()
        .unwrap();
    assert_guard_failed(&output, "guard_rejected_target");
}

#[test]
fn filesystem_root_is_rejected() {
    #[cfg(unix)]
    let root = "/";
    #[cfg(windows)]
    let root = "C:\\";
    let output = run(&["file", "guard", "--raw", root]);
    assert_guard_failed(&output, "guard_rejected_target");
}

#[test]
fn home_directory_and_its_parent_are_rejected() {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(std::path::PathBuf::from);
    let Some(home) = home else {
        // No home directory in this environment (e.g. a stripped container) —
        // there is nothing to assert, and skipping here is not a vacuous pass:
        // the reject-set behavior for a *present* HOME is covered by every
        // other invocation in this file inheriting the test runner's real one.
        return;
    };
    let output = run(&["file", "guard", "--raw", home.to_str().unwrap()]);
    assert_guard_failed(&output, "guard_rejected_target");

    if let Some(parent) = home.parent() {
        let output = run(&["file", "guard", "--raw", parent.to_str().unwrap()]);
        assert_guard_failed(&output, "guard_rejected_target");
    }
}

#[test]
fn cwd_itself_and_its_parent_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested");
    std::fs::create_dir(&nested).unwrap();

    let output = afdata()
        .current_dir(&nested)
        .args(["file", "guard", "--raw", "."])
        .output()
        .unwrap();
    assert_guard_failed(&output, "guard_rejected_target");

    let output = afdata()
        .current_dir(&nested)
        .args(["file", "guard", "--raw", nested.to_str().unwrap()])
        .output()
        .unwrap();
    assert_guard_failed(&output, "guard_rejected_target");

    let output = afdata()
        .current_dir(&nested)
        .args(["file", "guard", "--raw", dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert_guard_failed(&output, "guard_rejected_target");
}

// ═══════════════════════════════════════════
// `--under .`: the current directory
// ═══════════════════════════════════════════

#[test]
fn under_dot_accepts_children_and_rejects_outsiders() {
    let cwd_dir = tempfile::tempdir().unwrap();
    let child = cwd_dir.path().join("child");
    std::fs::create_dir(&child).unwrap();

    let inside = afdata()
        .current_dir(cwd_dir.path())
        .args(["file", "guard", "--raw", "child", "--under", "."])
        .output()
        .unwrap();
    let expected = std::fs::canonicalize(&child).unwrap();
    assert_guard_ok(&inside, &expected);

    let outside_dir = tempfile::tempdir().unwrap();
    let outside = afdata()
        .current_dir(cwd_dir.path())
        .args([
            "file",
            "guard",
            "--raw",
            outside_dir.path().to_str().unwrap(),
        ])
        .args(["--under", "."])
        .output()
        .unwrap();
    assert_guard_failed(&outside, "guard_outside_containment");
}

#[test]
fn under_dot_follows_a_mid_script_cd() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let first_child = first.join("only-under-first");
    std::fs::create_dir(&first_child).unwrap();

    // A value that is a real child of `first` must be rejected once the
    // process's cwd has moved to `second` — `--under .` tracks the *current*
    // directory, not whichever one the script started in.
    let output = afdata()
        .current_dir(&second)
        .args(["file", "guard", "--raw", first_child.to_str().unwrap()])
        .args(["--under", "."])
        .output()
        .unwrap();
    assert_guard_failed(&output, "guard_outside_containment");
}

// ═══════════════════════════════════════════
// `--under-tmp` and environment independence
// ═══════════════════════════════════════════

/// A manually created (not `tempfile`-tracked) directory under one of this
/// platform's *fixed* system temp roots, removed on drop. Distinct from
/// `tempfile::tempdir()`, which resolves through `std::env::temp_dir()` —
/// itself `TMPDIR`/`TMP`/`TEMP`-sensitive — and so cannot be trusted to land
/// under a recognized root once a test starts spoofing those variables.
struct RealSystemTempChild {
    path: std::path::PathBuf,
}

impl RealSystemTempChild {
    fn new(name: &str) -> Self {
        #[cfg(target_os = "macos")]
        let base = Path::new("/private/tmp");
        #[cfg(all(unix, not(target_os = "macos")))]
        let base = Path::new("/tmp");
        #[cfg(windows)]
        let base = Path::new(r"C:\Windows\Temp");
        let path = base.join(format!("afdata-guard-e2e-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap_or_else(|err| {
            panic!("failed to create fixture under the real system temp area {base:?}: {err}")
        });
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RealSystemTempChild {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn tmp_path_recognizes_the_real_temp_area_regardless_of_spoofed_tmpdir_env() {
    let real = RealSystemTempChild::new("real-root");
    let child = real.path().join("work");
    std::fs::create_dir(&child).unwrap();
    let expected = std::fs::canonicalize(&child).unwrap();

    let spoofed_target = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(std::path::PathBuf::from);

    for tmpdir_override in [
        spoofed_target
            .as_deref()
            .map(|p| p.to_str().unwrap().to_string()),
        Some(String::new()),
    ]
    .into_iter()
    .flatten()
    {
        let output = afdata()
            .env("TMPDIR", &tmpdir_override)
            .env("TMP", &tmpdir_override)
            .env("TEMP", &tmpdir_override)
            .args([
                "file",
                "guard",
                "--raw",
                "--under-tmp",
                child.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_guard_ok(&output, &expected);
    }

    let output = afdata()
        .env_remove("TMPDIR")
        .env_remove("TMP")
        .env_remove("TEMP")
        .args([
            "file",
            "guard",
            "--raw",
            "--under-tmp",
            child.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_guard_ok(&output, &expected);
}

#[test]
fn tmp_path_rejects_a_mktemp_result_from_a_tmpdir_pointed_at_the_checkout() {
    let fixture = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let fake_temp_root = fixture.path();
    // Simulate `TMPDIR=<checkout> mktemp -d`: a real directory, physically outside
    // every recognized system temp root, that a spoofed `TMPDIR` would make a
    // naive (env-trusting) implementation accept.
    let fake_mktemp_result = fake_temp_root.join("fake-mktemp-result");
    std::fs::create_dir(&fake_mktemp_result).unwrap();

    let output = afdata()
        .env("TMPDIR", fake_temp_root)
        .env("TMP", fake_temp_root)
        .env("TEMP", fake_temp_root)
        .args([
            "file",
            "guard",
            "--raw",
            "--under-tmp",
            fake_mktemp_result.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert_guard_failed(&output, "guard_outside_containment");
}

#[test]
fn tmp_path_rejects_a_real_directory_outside_every_root() {
    // A real, existing subdirectory of the checkout: never a system temp
    // root, and (unlike `CARGO_MANIFEST_DIR` itself, which is the test
    // process's inherited cwd) not in the shared reject set either, so this
    // isolates the `--under-tmp` containment check specifically.
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("cli");
    let output = run(&[
        "file",
        "guard",
        "--raw",
        "--under-tmp",
        target.to_str().unwrap(),
    ]);
    assert_guard_failed(&output, "guard_outside_containment");
}

#[cfg(target_os = "macos")]
#[test]
fn tmp_path_recognizes_var_tmp_through_its_symlink_to_private_var_tmp() {
    // No fixture is created: containment only needs the existing prefix
    // (`/var/tmp`, itself a symlink to `/private/var/tmp` on every real
    // macOS system) to resolve; the nonexistent leaf passes lexically.
    let output = run(&[
        "file",
        "guard",
        "--raw",
        "--under-tmp",
        "/var/tmp/afdata-guard-e2e-nonexistent-probe",
    ]);
    let expected = Path::new("/private/var/tmp/afdata-guard-e2e-nonexistent-probe");
    assert_guard_ok(&output, expected);
}

// ═══════════════════════════════════════════
// Symlinks: final segment is guarded as itself
// ═══════════════════════════════════════════

#[cfg(unix)]
#[test]
fn final_symlink_segment_is_guarded_not_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let target_dir = dir.path().join("target_dir");
    std::fs::create_dir(&target_dir).unwrap();
    let link = dir.path().join("link_name");
    std::os::unix::fs::symlink(&target_dir, &link).unwrap();

    let output = run(&["file", "guard", "--raw", link.to_str().unwrap()]);
    let canonical_dir = std::fs::canonicalize(dir.path()).unwrap();
    assert_guard_ok(&output, &canonical_dir.join("link_name"));
}

/// A link stored in decomposed form (`cafe` + U+0301) and addressed in
/// composed form (U+00E9). APFS answers to both, so the guard must report the
/// one entry it found rather than refuse because no name compares equal; a
/// filesystem that does not normalize finds nothing under the composed name,
/// which is then a missing leaf kept as typed.
#[cfg(unix)]
#[test]
fn a_symlink_addressed_in_another_unicode_normalization_is_guarded() {
    let dir = tempfile::tempdir().unwrap();
    let canonical_dir = std::fs::canonicalize(dir.path()).unwrap();
    let target_dir = canonical_dir.join("target_dir");
    std::fs::create_dir(&target_dir).unwrap();
    let stored = "cafe\u{301}";
    let typed = "caf\u{e9}";
    std::os::unix::fs::symlink(&target_dir, canonical_dir.join(stored)).unwrap();

    let lookup = std::fs::symlink_metadata(canonical_dir.join(typed));
    #[cfg(target_os = "macos")]
    let expected = {
        assert!(lookup.unwrap().file_type().is_symlink());
        canonical_dir.join(stored)
    };
    #[cfg(not(target_os = "macos"))]
    let expected = {
        assert_eq!(lookup.unwrap_err().kind(), std::io::ErrorKind::NotFound);
        canonical_dir.join(typed)
    };

    let output = run(&[
        "file",
        "guard",
        "--raw",
        canonical_dir.join(typed).to_str().unwrap(),
    ]);
    assert_guard_ok(&output, &expected);
}

/// An execute-only parent can be traversed but not listed. A link in it must
/// pass the way a real directory beside it does, rather than fail because the
/// listing used to find its spelling is not permitted.
#[cfg(unix)]
#[test]
fn a_symlink_in_an_execute_only_directory_is_guarded() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let canonical_dir = std::fs::canonicalize(dir.path()).unwrap();
    let parent = canonical_dir.join("exec_only");
    std::fs::create_dir(&parent).unwrap();
    let real = parent.join("real_dir");
    std::fs::create_dir(&real).unwrap();
    let link = parent.join("link_name");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o311)).unwrap();

    let real_output = run(&["file", "guard", "--raw", real.to_str().unwrap()]);
    let link_output = run(&["file", "guard", "--raw", link.to_str().unwrap()]);
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_guard_ok(&real_output, &real);
    assert_guard_ok(&link_output, &link);
}

#[cfg(unix)]
#[test]
fn a_symlink_inside_the_temp_area_pointing_out_of_it_is_rejected() {
    let real = RealSystemTempChild::new("escape-link");
    // An existing directory of the checkout, not `tempfile::tempdir()`: the
    // latter resolves through `std::env::temp_dir()` and so would land under
    // a recognized temp root, which is not an escape at all.
    let escape_target = Path::new(env!("CARGO_MANIFEST_DIR")).join("cli");
    let link = real.path().join("escape_link");
    std::os::unix::fs::symlink(&escape_target, &link).unwrap();

    // The link itself is inside the temp area, so containment holds for `rm`.
    // But `>`/`chmod`/`cp` follow it, and would then act on a directory the
    // `--under-tmp` option promised was out of reach.
    let output = run(&[
        "file",
        "guard",
        "--raw",
        "--under-tmp",
        link.to_str().unwrap(),
    ]);
    assert_guard_failed(&output, "guard_symlink_escapes_containment");
    assert!(escape_target.exists());
}

// ═══════════════════════════════════════════
// `--under`: a containment root the caller names
// ═══════════════════════════════════════════

#[test]
fn under_root_accepts_a_child_and_rejects_an_outsider() {
    let anchor = tempfile::tempdir().unwrap();
    let child = anchor.path().join("build");
    std::fs::create_dir(&child).unwrap();

    let inside = run(&[
        "file",
        "guard",
        "--raw",
        child.to_str().unwrap(),
        "--under",
        anchor.path().to_str().unwrap(),
    ]);
    assert_guard_ok(&inside, &std::fs::canonicalize(&child).unwrap());

    let outside = tempfile::tempdir().unwrap();
    let rejected = run(&[
        "file",
        "guard",
        "--raw",
        outside.path().to_str().unwrap(),
        "--under",
        anchor.path().to_str().unwrap(),
    ]);
    assert_guard_failed(&rejected, "guard_outside_containment");
}

#[test]
fn a_blank_under_root_is_rejected_rather_than_silently_meaning_cwd() {
    let anchor = tempfile::tempdir().unwrap();
    let child = anchor.path().join("build");
    std::fs::create_dir(&child).unwrap();

    // The accident this exists for: `--under "$UNSET_VAR"`.
    let under = |blank: &str| {
        afdata()
            .current_dir(anchor.path())
            .args([
                "file",
                "guard",
                "--raw",
                child.to_str().unwrap(),
                "--under",
                blank,
            ])
            .output()
            .unwrap()
    };
    let output = under("");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(error_code(&output), "cli_invalid_argument_value");
    assert_guard_failed(&under("   "), "guard_invalid_root");
}

/// The accident that motivated refusing `..` outright, taken from a real
/// dogfood site: a caller removing `"$dir/$name"` anchors `--under` at a root
/// *above* `$dir`, and a `$name` of `..` then walks out of `$dir` while
/// staying inside the root. Containment reports no violation because none
/// occurred — the operand really is under the root. It is simply not the
/// directory the caller was addressing.
#[test]
fn a_traversal_segment_is_refused_before_normalization_can_launder_it() {
    let anchor = tempfile::tempdir().unwrap();
    let inner = anchor.path().join("public");
    std::fs::create_dir(&inner).unwrap();

    let escaped = inner.join("..");
    let output = run(&[
        "file",
        "guard",
        "--raw",
        escaped.to_str().unwrap(),
        "--under",
        anchor.path().to_str().unwrap(),
    ]);
    assert_guard_failed(&output, "guard_traversal_segment");

    // Naming the same directory directly is not what is being refused, so the
    // rule cannot be satisfied by accident: this one is refused for its own
    // reason, being the containment root itself.
    let root_itself = run(&[
        "file",
        "guard",
        "--raw",
        anchor.path().to_str().unwrap(),
        "--under",
        anchor.path().to_str().unwrap(),
    ]);
    assert_guard_failed(&root_itself, "guard_outside_containment");
}

#[test]
fn a_traversal_segment_is_refused_under_every_containment_and_position() {
    let anchor = tempfile::tempdir().unwrap();
    let inner = anchor.path().join("nested");
    std::fs::create_dir(&inner).unwrap();

    for value in [
        inner.join("..").to_str().unwrap().to_string(),
        inner.join("../sibling").to_str().unwrap().to_string(),
        "../relative".to_string(),
    ] {
        for containment in [&[][..], &["--under-tmp"]] {
            let output = afdata()
                .current_dir(anchor.path())
                .args(["file", "guard", "--raw", &value])
                .args(containment)
                .output()
                .unwrap();
            assert_guard_failed(&output, "guard_traversal_segment");
        }
    }
}

/// ROOT is a position to compare against, not an operand a verb acts on, and
/// it is resolved in full — so traversal inside it changes nothing about what
/// is protected and must not be refused. Pinned so the VALUE rule is not
/// widened to ROOT by symmetry.
#[test]
fn a_traversal_segment_inside_the_under_root_is_accepted() {
    let anchor = tempfile::tempdir().unwrap();
    let inner = anchor.path().join("public");
    let child = inner.join("blog");
    std::fs::create_dir_all(&child).unwrap();

    let root_via_traversal = inner.join("..").join("public");
    let output = run(&[
        "file",
        "guard",
        "--raw",
        child.to_str().unwrap(),
        "--under",
        root_via_traversal.to_str().unwrap(),
    ]);
    assert_guard_ok(&output, &std::fs::canonicalize(&child).unwrap());
}

// ═══════════════════════════════════════════
// CLI-shape contract: strict single value
// ═══════════════════════════════════════════

#[test]
fn extra_positional_arguments_are_a_usage_error() {
    let output = run(&["file", "guard", "--raw", "one", "two"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(
        error_code(&output),
        "cli_unexpected_positional",
        "{output:?}"
    );
}

#[test]
fn missing_value_argument_is_a_usage_error() {
    let output = run(&["file", "guard", "--raw"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[test]
fn guard_rejects_a_non_default_output_argument() {
    let output = run(&["file", "guard", "--raw", "/tmp", "--output", "json"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        error_code(&output),
        "cli_unregistered_combination",
        "{output:?}"
    );
}

#[test]
fn guard_rejects_a_non_default_output_to_argument() {
    let output = run(&["file", "guard", "--raw", "/tmp", "--output-to", "stdout"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        error_code(&output),
        "cli_unregistered_combination",
        "{output:?}"
    );
}

// ═══════════════════════════════════════════
// Regression probe: a rejected target is provably untouched
// ═══════════════════════════════════════════

#[test]
fn a_rejected_target_is_not_named_in_stdout_for_a_downstream_verb_to_consume() {
    let dir = tempfile::tempdir().unwrap();
    let sentinel = dir.path().join("sentinel.txt");
    std::fs::write(&sentinel, b"do not delete me").unwrap();

    // `dir` is not itself rejected (it is a real directory outside the
    // reject set), so use its ancestor chain by pointing cwd *at* the
    // directory whose deletion we want to prove `guard` would never enable:
    // cwd itself is always in the reject set.
    let output = afdata()
        .current_dir(dir.path())
        .args(["file", "guard", "--raw", "."])
        .output()
        .unwrap();
    assert_guard_failed(&output, "guard_rejected_target");
    assert!(
        sentinel.exists(),
        "fixture must survive a rejected guard call"
    );
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not delete me");
}
