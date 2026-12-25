fn main() {
    println!("cargo:rustc-env=DISPLAY_NAME=Agent-First Data");
    println!("cargo:rustc-env=GIT_SHA={}", git_sha());
}

/// The commit this package's source is at: the last one that touched it, so a
/// commit elsewhere in the repository leaves it alone. `-dirty` follows when a
/// tracked file differs from that commit. `"unknown"` when git does not track
/// the package (a crates.io source tarball, for example).
fn git_sha() -> String {
    let Some(sha) = git(&["log", "-1", "--format=%h", "--", "."]).filter(|sha| !sha.is_empty())
    else {
        return "unknown".to_string();
    };
    let clean = git(&["status", "--porcelain", "--untracked-files=no", "--", "."])
        .is_some_and(|changes| changes.is_empty());
    if clean {
        // Cargo's default holds: run again when a file of the package changes.
        return sha;
    }
    // Committing the changes alters no file, so watch for the commit as well.
    // Naming one path turns Cargo's default off, hence the files.
    for listing in [
        &["ls-files", "--", "."][..],
        &["rev-parse", "--git-path", "logs/HEAD"],
    ] {
        for path in git(listing).unwrap_or_default().lines() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    format!("{sha}-dirty")
}

fn git(args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["--no-optional-locks", "-c", "core.quotePath=false"])
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_string())
}
