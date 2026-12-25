//! Handing an entry to the platform's own trash.
//!
//! The system owns the trash: where entries go, how name collisions resolve,
//! when they expire, and how they are restored. This only finds the entry point
//! and refuses when there is none, or when it would delete instead. It never
//! falls back to deleting, because being reversible is all this promises.

use super::operations::{Cleared, inspect};
use super::{CheckedPath, FileError};
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Move an entry to the trash, from which the person using this computer can
/// restore it.
///
/// A target that does not exist is a success, and a symbolic link goes itself.
/// Where no trash can take the target the error is
/// [`FileError::TrashUnavailable`] and nothing has changed.
///
/// For things a person owns. Build output and scratch space are meant to
/// disappear and belong to [`remove`](super::remove).
pub fn trash(target: &CheckedPath) -> Result<Cleared, FileError> {
    let path = target.as_path();
    let changed = inspect(path)?.is_some();
    if changed {
        send(path)?;
    }
    Ok(Cleared {
        target_path: path.to_path_buf(),
        changed,
    })
}

/// Run an entry point without letting it read or write this process's streams.
/// `None` when it is not installed.
fn run(path: &Path, command: &mut Command) -> Result<Option<Output>, FileError> {
    match command.stdin(Stdio::null()).output() {
        Ok(output) => Ok(Some(output)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(FileError::io("run the trash command for", path, error)),
    }
}

fn unavailable(path: &Path, reason: impl Into<String>) -> FileError {
    FileError::TrashUnavailable {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

fn incomplete(path: &Path, reason: impl Into<String>) -> FileError {
    FileError::TrashIncomplete {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

/// What an entry point said about a failure, or its exit status.
fn said(output: &Output) -> String {
    let text = [&output.stdout, &output.stderr]
        .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(": ");
    if text.is_empty() {
        output.status.to_string()
    } else {
        text
    }
}

/// An entry point failed: the entry is still there, or it is not known where
/// it went.
fn failed(path: &Path, output: &Output) -> FileError {
    match inspect(path) {
        Ok(Some(_)) => FileError::io(
            "move to the trash",
            path,
            std::io::Error::other(said(output)),
        ),
        _ => incomplete(path, said(output)),
    }
}

#[cfg(not(windows))]
fn send(path: &Path) -> Result<(), FileError> {
    const ENTRY_POINTS: [&[&str]; 3] = [&["trash"], &["gio", "trash"], &["trash-put"]];
    for words in ENTRY_POINTS {
        let mut command = Command::new(words[0]);
        // No `--`: the `trash` of macOS takes it for a file name. A checked path is absolute,
        // so it never reads as an option.
        command.args(&words[1..]).arg(path);
        let Some(output) = run(path, &mut command)? else {
            continue;
        };
        if !output.status.success() {
            return Err(failed(path, &output));
        }
        return match inspect(path)? {
            None => Ok(()),
            Some(_) => Err(incomplete(
                path,
                format!("`{}` reported success but it is still there", words[0]),
            )),
        };
    }
    Err(unavailable(path, "no trash is available on this host"))
}

/// Windows ships no trash command, and the obvious PowerShell recipe is
/// actively wrong: `Microsoft.VisualBasic.FileIO.FileSystem.DeleteFile(...,
/// SendToRecycleBin)` was measured on Windows 11 deleting outright, with
/// nothing reaching the Recycle Bin, in precisely the sessions a program runs
/// in, where no desktop exists. `IFileOperation` is the interface Explorer
/// itself drives, and it recycles from a session with no desktop.
///
/// What Windows provides no call for is *failing* when it cannot recycle. Every
/// route that cannot reach the bin deletes the entry permanently and reports
/// success: a UNC path, a network drive, the per-volume NukeOnDelete switch,
/// the NoRecycleFiles policy, and an entry larger than the bin's quota, each
/// measured on a real host. So the script decides each before anything is
/// touched. The commands used elsewhere fail closed by themselves.
///
/// Exit codes: 10 refused and nothing touched; 11 the operation failed and the
/// entry is as it was; 12 the entry is gone but never reached the bin.
///
/// The script is handed over as a file rather than on stdin: `-Command -` was
/// measured running the part it had read, silently discarding the rest and
/// exiting 0. The operand travels in the environment, so that no quoting rule
/// applies to it.
#[cfg(windows)]
fn send(path: &Path) -> Result<(), FileError> {
    const SCRIPT: &str = include_str!("trash.ps1");

    let script = ScriptFile::create(SCRIPT)
        .map_err(|error| FileError::io("prepare the trash script for", path, error))?;
    for shell in ["powershell", "pwsh"] {
        let mut command = Command::new(shell);
        command
            .args(["-NoProfile", "-NonInteractive"])
            .args(["-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script.path)
            .env("AFDATA_TRASH_TARGET", path);
        let Some(output) = run(path, &mut command)? else {
            continue;
        };
        return script_verdict(path, &output);
    }
    Err(unavailable(
        path,
        "PowerShell is not available on this host",
    ))
}

/// Read the answer of the Windows script.
#[cfg(any(windows, test))]
fn script_verdict(path: &Path, output: &Output) -> Result<(), FileError> {
    /// Printed as the script's last act, so that stopping early and exiting 0
    /// is not taken for success.
    const COMPLETED: &[u8] = b"AFDATA-TRASH-OK";
    match output.status.code() {
        Some(0) if output.stdout == COMPLETED => Ok(()),
        Some(0) => Err(incomplete(
            path,
            "the trash script exited 0 without running to completion",
        )),
        Some(10) => Err(unavailable(path, said(output))),
        Some(12) => Err(FileError::TrashNotReversible {
            path: path.to_path_buf(),
            reason: said(output),
        }),
        _ => Err(failed(path, output)),
    }
}

/// The script on disk for as long as PowerShell needs it.
#[cfg(windows)]
struct ScriptFile {
    path: std::path::PathBuf,
}

#[cfg(windows)]
impl ScriptFile {
    fn create(source: &str) -> std::io::Result<Self> {
        use std::io::Write as _;
        // `create_new` never opens a file someone else prepared, and nothing
        // is written to one.
        let created = crate::atomic_file::allocate_beside(
            &std::env::temp_dir(),
            "afdata-trash",
            |candidate| {
                let path = candidate.with_extension("ps1");
                std::fs::File::create_new(&path).map(|file| (path, file))
            },
        );
        let (_, (path, mut file)) = created.map_err(std::io::Error::other)?;
        let script = Self { path };
        file.write_all(source.as_bytes())?;
        Ok(script)
    }
}

#[cfg(windows)]
impl Drop for ScriptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exited(code: i32, stdout: &str) -> Output {
        #[cfg(unix)]
        let status = std::os::unix::process::ExitStatusExt::from_raw(code << 8);
        #[cfg(windows)]
        let status = std::os::windows::process::ExitStatusExt::from_raw(code as u32);
        Output {
            status,
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    /// Judged on every platform: a mapping that only a Windows runner checks is
    /// one nobody checks while writing it.
    #[test]
    fn every_answer_of_the_windows_script_has_its_own_error() {
        let dir = tempfile::tempdir().unwrap();
        let present = dir.path().join("present");
        std::fs::write(&present, "").unwrap();
        let gone = dir.path().join("gone");
        let code = |path: &Path, output| script_verdict(path, &output).map_err(|e| e.code());

        assert_eq!(code(&gone, exited(0, "AFDATA-TRASH-OK")), Ok(()));
        for (path, output, expected) in [
            (&present, exited(0, ""), "trash_incomplete"),
            (&present, exited(10, "switched off"), "trash_unavailable"),
            (&present, exited(11, "aborted"), "file_io_failed"),
            (&gone, exited(11, "aborted"), "trash_incomplete"),
            (&gone, exited(12, "nothing arrived"), "trash_not_reversible"),
        ] {
            assert_eq!(code(path, output), Err(expected));
        }
        let error = script_verdict(&gone, &exited(12, "nothing arrived")).unwrap_err();
        assert!(error.to_string().contains("nothing arrived"));
    }
}
