//! Optional process stdout/stderr file redirection.
//!
//! This is a CLI/deployment helper, not an AFDATA protocol formatter. It
//! redirects stdout and/or stderr to caller-provided files without converting
//! diagnostics such as Rust panic output into JSON.

use crate::file::{EntryKind, FileError, Unsupported};
use crate::{ErrorBuilder, json_error};
use std::fs::{File, OpenOptions};
use std::io;
#[cfg(any(unix, windows))]
use std::io::Write;
use std::path::{Path, PathBuf};

/// Canonical CLI argument for redirecting stdout.
pub const STDOUT_FILE_ARG: &str = "--stdout-file";

/// Canonical CLI argument for redirecting stderr.
pub const STDERR_FILE_ARG: &str = "--stderr-file";

/// Which process streams go to a file; none by default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamRedirectConfig {
    /// File receiving stdout bytes, if stdout redirection is enabled.
    pub stdout_file: Option<PathBuf>,
    /// File receiving stderr bytes, if stderr redirection is enabled.
    pub stderr_file: Option<PathBuf>,
}

/// A process stream that can go to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirectedStream {
    Stdout,
    Stderr,
}

impl RedirectedStream {
    /// The id of the argument that names this stream's file.
    #[must_use]
    pub const fn argument_id(self) -> &'static str {
        match self {
            Self::Stdout => "stdout_file",
            Self::Stderr => "stderr_file",
        }
    }
}

/// Why process streams could not be redirected. They are left as they were.
#[derive(Debug)]
pub enum StreamRedirectError {
    /// The file for `stream` could not be opened for appending.
    File {
        stream: RedirectedStream,
        error: FileError,
    },
    /// This process already redirects its streams.
    AlreadyInstalled,
    /// Streams are redirected on Unix and Windows.
    UnsupportedPlatform,
    /// The system refused to exchange the descriptors.
    Descriptor(io::Error),
}

impl StreamRedirectError {
    /// The stable error code; that of a file is the one it has everywhere else.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::File { error, .. } => error.code(),
            Self::AlreadyInstalled | Self::UnsupportedPlatform | Self::Descriptor(_) => {
                "output_setup_failed"
            }
        }
    }
}

impl std::fmt::Display for StreamRedirectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File { error, .. } => error.fmt(f),
            Self::AlreadyInstalled => f.write_str("stream redirection already installed"),
            Self::UnsupportedPlatform => {
                f.write_str("stream redirection is only supported on Unix and Windows")
            }
            Self::Descriptor(error) => write!(f, "redirect the process streams: {error}"),
        }
    }
}

impl std::error::Error for StreamRedirectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File { error, .. } => Some(error),
            Self::Descriptor(error) => Some(error),
            Self::AlreadyInstalled | Self::UnsupportedPlatform => None,
        }
    }
}

impl From<io::Error> for StreamRedirectError {
    fn from(error: io::Error) -> Self {
        Self::Descriptor(error)
    }
}

/// The error event of a failed redirection. For a file it is that of the file,
/// with `argument_id` saying which of the two it was.
impl From<&StreamRedirectError> for ErrorBuilder {
    fn from(error: &StreamRedirectError) -> Self {
        match error {
            StreamRedirectError::File { stream, error } => {
                Self::from(error).field("argument_id", stream.argument_id().into())
            }
            _ => json_error(error.code(), &error.to_string()),
        }
    }
}

/// Guard for installed stream redirection.
///
/// Keep this value alive for as long as stdout/stderr should stay redirected.
/// On drop it restores the original process streams.
#[cfg_attr(not(any(unix, windows)), derive(Clone, Debug, PartialEq, Eq))]
pub struct InstalledStreamRedirect {
    /// File receiving stdout bytes, if stdout redirection is enabled.
    pub stdout_file: Option<PathBuf>,
    /// File receiving stderr bytes, if stderr redirection is enabled.
    pub stderr_file: Option<PathBuf>,
    #[cfg(windows)]
    targets: Vec<windows::Target>,
    #[cfg(unix)]
    stdout_restore: Option<std::os::fd::OwnedFd>,
    #[cfg(unix)]
    stderr_restore: Option<std::os::fd::OwnedFd>,
}

#[cfg(any(unix, windows))]
impl std::fmt::Debug for InstalledStreamRedirect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstalledStreamRedirect")
            .field("stdout_file", &self.stdout_file)
            .field("stderr_file", &self.stderr_file)
            .finish_non_exhaustive()
    }
}

#[cfg(unix)]
impl Drop for InstalledStreamRedirect {
    fn drop(&mut self) {
        let _ = io::stdout().flush();

        if let Some(stdout_restore) = &self.stdout_restore {
            let _ = unix::redirect_fd(libc::STDOUT_FILENO, stdout_restore.as_raw_fd());
        }
        if let Some(stderr_restore) = &self.stderr_restore {
            let _ = unix::redirect_fd(libc::STDERR_FILENO, stderr_restore.as_raw_fd());
        }

        self.stdout_restore.take();
        self.stderr_restore.take();
        mark_uninstalled();
    }
}

#[cfg(unix)]
use std::os::fd::AsRawFd;

/// Install stdout/stderr redirection from a resolved [`crate::cli::OutputPlan`].
///
/// The registry has already judged the command line, so the plan carries the
/// file sinks and nothing reads argv a second time.
///
/// Returns `Ok(None)` when the plan names no file sink.
#[cfg(feature = "cli")]
pub fn install_from_plan(
    plan: &crate::cli::OutputPlan,
) -> Result<Option<InstalledStreamRedirect>, StreamRedirectError> {
    let config = StreamRedirectConfig {
        stdout_file: plan.stdout_file().map(Path::to_path_buf),
        stderr_file: plan.stderr_file().map(Path::to_path_buf),
    };
    if config == StreamRedirectConfig::default() {
        return Ok(None);
    }
    install(&config).map(Some)
}

#[cfg(any(unix, windows))]
static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(unix, windows))]
fn mark_uninstalled() {
    INSTALLED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Install stdout/stderr redirection for a resolved config.
/// On Windows this changes the process standard handles. It cannot change
/// handles cached earlier by callers or by a separate C runtime.
#[cfg(any(unix, windows))]
pub fn install(
    config: &StreamRedirectConfig,
) -> Result<InstalledStreamRedirect, StreamRedirectError> {
    use std::sync::atomic::Ordering;
    INSTALLED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .map_err(|_| StreamRedirectError::AlreadyInstalled)?;
    #[cfg(unix)]
    let result = unix::install_once(config);
    #[cfg(windows)]
    let result = windows::install_once(config);
    if result.is_err() {
        mark_uninstalled();
    }
    result
}

/// Install stdout/stderr redirection for a resolved config.
#[cfg(not(any(unix, windows)))]
pub fn install(
    config: &StreamRedirectConfig,
) -> Result<InstalledStreamRedirect, StreamRedirectError> {
    let _ = config;
    Err(StreamRedirectError::UnsupportedPlatform)
}

// On unsupported targets `install` returns before ever calling this, but it stays
// compiled so `File`/`OpenOptions` remain used there.
#[cfg_attr(not(any(unix, windows)), allow(dead_code))]
fn open_append(path: &Path) -> Result<File, FileError> {
    let opening = |error| FileError::io("open", path, error);
    let mut options = OpenOptions::new();
    options.append(true);
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => match EntryKind::of(metadata.file_type()) {
            EntryKind::File => {}
            EntryKind::Symlink => return Err(FileError::unsupported(path, Unsupported::Symlink)),
            EntryKind::Directory => {
                return Err(FileError::unsupported(path, Unsupported::Directory));
            }
            EntryKind::Special => {
                return Err(FileError::unsupported(path, Unsupported::SpecialFile));
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            options.create_new(true);
        }
        Err(error) => return Err(opening(error)),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path).map_err(opening)
}

#[cfg(unix)]
mod unix {
    use super::{
        InstalledStreamRedirect, PathBuf, RedirectedStream, StreamRedirectConfig,
        StreamRedirectError, Write, io, open_append,
    };
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

    const STDOUT_FD: RawFd = libc::STDOUT_FILENO;
    const STDERR_FD: RawFd = libc::STDERR_FILENO;

    pub(super) fn install_once(
        config: &StreamRedirectConfig,
    ) -> Result<InstalledStreamRedirect, StreamRedirectError> {
        let mut stdout_target = prepare_target(
            STDOUT_FD,
            RedirectedStream::Stdout,
            config.stdout_file.as_ref(),
        )?;
        let mut stderr_target = prepare_target(
            STDERR_FD,
            RedirectedStream::Stderr,
            config.stderr_file.as_ref(),
        )?;

        let _ = io::stdout().flush();

        if let Some(target) = &stdout_target {
            redirect_fd(STDOUT_FD, target.file.as_raw_fd())?;
        }
        if let Some(target) = &stderr_target
            && let Err(err) = redirect_fd(STDERR_FD, target.file.as_raw_fd())
        {
            if let Some(stdout_target) = &stdout_target {
                let _ = redirect_fd(STDOUT_FD, stdout_target.restore.as_raw_fd());
            }
            return Err(err.into());
        }

        Ok(InstalledStreamRedirect {
            stdout_file: config.stdout_file.clone(),
            stderr_file: config.stderr_file.clone(),
            stdout_restore: stdout_target.take().map(|target| target.restore),
            stderr_restore: stderr_target.take().map(|target| target.restore),
        })
    }

    struct PreparedTarget {
        file: std::fs::File,
        restore: OwnedFd,
    }

    fn prepare_target(
        target_fd: RawFd,
        stream: RedirectedStream,
        path: Option<&PathBuf>,
    ) -> Result<Option<PreparedTarget>, StreamRedirectError> {
        let Some(path) = path else {
            return Ok(None);
        };
        let file =
            open_append(path).map_err(|error| StreamRedirectError::File { stream, error })?;
        let restore = dup_fd(target_fd)?;
        Ok(Some(PreparedTarget { file, restore }))
    }

    fn dup_fd(fd: RawFd) -> io::Result<OwnedFd> {
        let duped = unsafe { libc::dup(fd) };
        if duped < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = unsafe { OwnedFd::from_raw_fd(duped) };
        set_cloexec(owned.as_raw_fd())?;
        Ok(owned)
    }

    pub(super) fn redirect_fd(target_fd: RawFd, replacement_fd: RawFd) -> io::Result<()> {
        let rc = unsafe { libc::dup2(replacement_fd, target_fd) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn set_cloexec(fd: RawFd) -> io::Result<()> {
        let current = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if current < 0 {
            return Err(io::Error::last_os_error());
        }
        let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, current | libc::FD_CLOEXEC) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::{
        File, InstalledStreamRedirect, RedirectedStream, StreamRedirectConfig, StreamRedirectError,
        Write, io, open_append,
    };
    use std::os::windows::io::AsRawHandle;

    const STD_OUTPUT_HANDLE: u32 = (-11_i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12_i32) as u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> isize;
        fn SetStdHandle(kind: u32, handle: isize) -> i32;
    }

    // SetStdHandle borrows its file. Keep it open until the original
    // process handle has been restored, also on partial installation.
    pub(super) struct Target {
        kind: u32,
        previous: isize,
        file: File,
        installed: bool,
    }

    impl Drop for Target {
        fn drop(&mut self) {
            if self.installed {
                // SAFETY: this is the original handle of this stream.
                unsafe {
                    SetStdHandle(self.kind, self.previous);
                }
            }
        }
    }

    pub(super) fn install_once(
        config: &StreamRedirectConfig,
    ) -> Result<InstalledStreamRedirect, StreamRedirectError> {
        let mut targets = Vec::new();
        for (kind, stream, path) in [
            (
                STD_OUTPUT_HANDLE,
                RedirectedStream::Stdout,
                &config.stdout_file,
            ),
            (
                STD_ERROR_HANDLE,
                RedirectedStream::Stderr,
                &config.stderr_file,
            ),
        ] {
            let Some(path) = path else {
                continue;
            };
            let file =
                open_append(path).map_err(|error| StreamRedirectError::File { stream, error })?;
            // SAFETY: kind is one of the two standard output selectors.
            let previous = unsafe { GetStdHandle(kind) };
            if previous == -1 {
                return Err(io::Error::last_os_error().into());
            }
            targets.push(Target {
                kind,
                previous,
                file,
                installed: false,
            });
        }
        let _ = io::stdout().flush();
        for target in &mut targets {
            // SAFETY: the target owns this open file for the guard lifetime.
            if unsafe { SetStdHandle(target.kind, target.file.as_raw_handle() as isize) } == 0 {
                return Err(io::Error::last_os_error().into());
            }
            target.installed = true;
        }
        Ok(InstalledStreamRedirect {
            stdout_file: config.stdout_file.clone(),
            stderr_file: config.stderr_file.clone(),
            targets,
        })
    }
}

#[cfg(windows)]
impl Drop for InstalledStreamRedirect {
    fn drop(&mut self) {
        let _ = io::stdout().flush();
        self.targets.clear();
        mark_uninstalled();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_methods)]
    #![allow(clippy::expect_used)]

    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[cfg(any(unix, windows))]
    use std::{
        env, fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };

    /// Test helper: install a redirection to explicit paths.
    #[cfg(any(unix, windows))]
    fn install_paths(
        stdout_file: Option<PathBuf>,
        stderr_file: Option<PathBuf>,
    ) -> Result<InstalledStreamRedirect, StreamRedirectError> {
        install(&StreamRedirectConfig {
            stdout_file,
            stderr_file,
        })
    }

    #[cfg(not(any(unix, windows)))]
    #[test]
    fn install_reports_unsupported_on_non_unix() {
        let config = StreamRedirectConfig {
            stdout_file: Some(PathBuf::from("stdout.log")),
            stderr_file: None,
        };
        let err = install(&config).expect_err("non-unix install must be unsupported");
        assert!(matches!(err, StreamRedirectError::UnsupportedPlatform));
        assert!(err.to_string().contains("only supported on Unix"));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn install_redirects_stdout_and_stderr_in_child_process() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "afdata-stream-redirect-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp directory");
        let stdout_file = dir.join("stdout.log");
        let stderr_file = dir.join("stderr.log");
        fs::write(&stdout_file, "existing stdout\n").expect("prewrite stdout file");

        let status = Command::new(env::current_exe().expect("current test executable"))
            .arg("--exact")
            .arg("stream_redirect::tests::stream_redirect_child_writes_to_files")
            .arg("--nocapture")
            .env("AFDATA_STREAM_REDIRECT_CHILD", "1")
            .env("AFDATA_STREAM_REDIRECT_STDOUT", &stdout_file)
            .env("AFDATA_STREAM_REDIRECT_STDERR", &stderr_file)
            .status()
            .expect("run child test process");
        assert!(status.success(), "child test process failed: {status}");

        assert_eq!(
            fs::read_to_string(&stdout_file).expect("read stdout file"),
            "existing stdout\nstdout bytes\n"
        );
        assert_eq!(
            fs::read_to_string(&stderr_file).expect("read stderr file"),
            "stderr bytes\n"
        );
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&stderr_file)
                .expect("stderr metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn install_rejects_symbolic_link_targets() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "afdata-stream-redirect-symlink-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp directory");
        let real_file = dir.join("real.log");
        let symlink_file = dir.join("stdout.log");
        fs::write(&real_file, "").expect("create real file");
        symlink(&real_file, &symlink_file).expect("create symlink");

        let err =
            install_paths(Some(symlink_file), None).expect_err("symlink target must be rejected");
        assert!(
            matches!(
                err,
                StreamRedirectError::File {
                    stream: RedirectedStream::Stdout,
                    error: FileError::Unsupported {
                        reason: Unsupported::Symlink,
                        ..
                    }
                }
            ),
            "{err}"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn install_drop_flushes_and_restores_stdout_in_child_process() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "afdata-stream-redirect-restore-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp directory");
        let stdout_file = dir.join("stdout.log");

        let output = Command::new(env::current_exe().expect("current test executable"))
            .arg("--exact")
            .arg("stream_redirect::tests::stream_redirect_child_restores_stdout_after_drop")
            .arg("--nocapture")
            .env("AFDATA_STREAM_REDIRECT_RESTORE_CHILD", "1")
            .env("AFDATA_STREAM_REDIRECT_STDOUT", &stdout_file)
            .output()
            .expect("run child test process");
        assert!(
            output.status.success(),
            "child test process failed: status={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );

        assert_eq!(
            fs::read_to_string(&stdout_file).expect("read stdout file"),
            "redirected before drop\n"
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("stdout after restore\n"),
            "restored stdout should reach parent capture: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn install_reports_existing_redirect_and_recovers_after_drop_in_child_process() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after unix epoch")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "afdata-stream-redirect-reinstall-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp directory");
        let stdout_file = dir.join("stdout.log");
        let stderr_file = dir.join("stderr.log");

        let output = Command::new(env::current_exe().expect("current test executable"))
            .arg("--exact")
            .arg("stream_redirect::tests::stream_redirect_child_reinstalls_after_drop")
            .arg("--nocapture")
            .env("AFDATA_STREAM_REDIRECT_REINSTALL_CHILD", "1")
            .env("AFDATA_STREAM_REDIRECT_STDOUT", &stdout_file)
            .env("AFDATA_STREAM_REDIRECT_STDERR", &stderr_file)
            .output()
            .expect("run child test process");
        assert!(
            output.status.success(),
            "child test process failed: status={} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );

        assert_eq!(
            fs::read_to_string(&stdout_file).expect("read stdout file"),
            "first redirect still usable\n"
        );
        assert_eq!(
            fs::read_to_string(&stderr_file).expect("read stderr file"),
            "stderr after reinstall\n"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn stream_redirect_child_writes_to_files() {
        if env::var_os("AFDATA_STREAM_REDIRECT_CHILD").is_none() {
            return;
        }
        let stdout_file =
            PathBuf::from(env::var_os("AFDATA_STREAM_REDIRECT_STDOUT").expect("stdout path"));
        let stderr_file =
            PathBuf::from(env::var_os("AFDATA_STREAM_REDIRECT_STDERR").expect("stderr path"));
        let _redirect =
            install_paths(Some(stdout_file), Some(stderr_file)).expect("install stream redirect");
        io::stdout()
            .write_all(b"stdout bytes\n")
            .expect("write stdout bytes");
        io::stderr()
            .write_all(b"stderr bytes\n")
            .expect("write stderr bytes");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn stream_redirect_child_restores_stdout_after_drop() {
        if env::var_os("AFDATA_STREAM_REDIRECT_RESTORE_CHILD").is_none() {
            return;
        }
        let stdout_file =
            PathBuf::from(env::var_os("AFDATA_STREAM_REDIRECT_STDOUT").expect("stdout path"));
        let redirect = install_paths(Some(stdout_file), None).expect("install stream redirect");
        io::stdout()
            .write_all(b"redirected before drop\n")
            .expect("write redirected stdout bytes");
        drop(redirect);
        io::stdout()
            .write_all(b"stdout after restore\n")
            .expect("write restored stdout bytes");
        io::stdout().flush().expect("flush restored stdout");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn stream_redirect_child_reinstalls_after_drop() {
        if env::var_os("AFDATA_STREAM_REDIRECT_REINSTALL_CHILD").is_none() {
            return;
        }
        let stdout_file =
            PathBuf::from(env::var_os("AFDATA_STREAM_REDIRECT_STDOUT").expect("stdout path"));
        let stderr_file =
            PathBuf::from(env::var_os("AFDATA_STREAM_REDIRECT_STDERR").expect("stderr path"));
        let first = install_paths(Some(stdout_file), None).expect("install first stream redirect");
        io::stdout()
            .write_all(b"first redirect still usable\n")
            .expect("write first redirected stdout bytes");

        let err = install_paths(None, Some(stderr_file.clone()))
            .expect_err("second install must report an active redirect");
        assert!(
            matches!(err, StreamRedirectError::AlreadyInstalled),
            "{err}"
        );

        drop(first);
        let second = install_paths(None, Some(stderr_file))
            .expect("install second stream redirect after drop");
        io::stderr()
            .write_all(b"stderr after reinstall\n")
            .expect("write reinstalled stderr bytes");
        drop(second);
    }
}
