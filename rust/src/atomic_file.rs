//! One atomic file installation, shared by every writer in this crate.
//!
//! Installing a file so that a crash can never expose a half-written one is a
//! fixed sequence — private same-directory temporary file, write, permissions,
//! fsync the file, atomically install it over the target, fsync the directory
//! entry — and each step has a way to be got subtly wrong. Writing that
//! sequence a second time somewhere else is how one copy ends up durable and
//! the other only looks it: a `rename` that is never followed by a parent
//! directory fsync returns success while the new directory entry may still be
//! lost to a power cut.
//!
//! So the sequence lives here once, with the one rule for what may be replaced
//! ([`replaceable`]) and the one way to install without replacing
//! ([`rename_exclusive`]).

use crate::file::{EntryKind, FileError, Unsupported};
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Atomically replace a regular file, preserving its permissions. On Unix a
/// new file starts owner-only (`0600`); Windows has no mode bits, so a new file
/// takes the directory's inherited ACL. Symbolic links, directories and special
/// files are refused; the parent directory must already exist. When only the
/// final directory sync fails, the new file is in place and the error is
/// [`FileError::CommitUncertain`].
///
/// This is the default form of [`AtomicWrite`]; use that for explicit
/// permission bits or a write that refuses an existing target.
///
/// Only this name is replaced. The new file is renamed over the path, so
/// another hard link to the old file keeps the old bytes, which is what makes a
/// link a cheap snapshot. Whoever edits a file for all of its names wants the
/// refusal of [`DocumentFile`](crate::document::DocumentFile) instead.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FileError> {
    AtomicWrite::new(bytes).write(path)
}

pub(crate) fn validate_unix_mode(mode: Option<u32>) -> std::io::Result<()> {
    if let Some(mode) = mode
        && mode & !0o777 != 0
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("unix mode {mode:o} contains bits outside 0o777"),
        ));
    }
    Ok(())
}

/// What to do when something is already at the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingTarget {
    /// Fail and leave it untouched, whatever it is: a file, a directory, or a
    /// symbolic link that leads nowhere. The operating system decides, in the
    /// same step that installs, so nothing can appear in between.
    Refuse,
    /// Replace a regular file and keep its permissions. A symbolic link, a
    /// directory and a special file are refused. An operation that changes what
    /// a file holds, rather than one name of it, refuses a hard-linked file too
    /// (Unix).
    Replace,
}

/// The rule for changing what a file holds: a regular file with one name. Any
/// other name of it would silently keep the old contents. The metadata comes
/// back so that ownership and permissions can be kept; `None` when nothing is
/// there.
pub(crate) fn replaceable(path: &Path) -> Result<Option<fs::Metadata>, FileError> {
    let regular = replaceable_name(path)?;
    #[cfg(unix)]
    if let Some(metadata) = &regular {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.nlink() > 1 {
            return Err(FileError::unsupported(path, Unsupported::HardLinked));
        }
    }
    Ok(regular)
}

/// [`replaceable`] for a file that was read and so must still be there.
pub(crate) fn replaceable_file(path: &Path) -> Result<fs::Metadata, FileError> {
    replaceable(path)?
        .ok_or_else(|| FileError::io("inspect", path, std::io::ErrorKind::NotFound.into()))
}

/// The rule for replacing one name: it leads to a regular file.
fn replaceable_name(path: &Path) -> Result<Option<fs::Metadata>, FileError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(FileError::io("inspect", path, error)),
    };
    let refused = |reason| Err(FileError::unsupported(path, reason));
    match EntryKind::of(metadata.file_type()) {
        EntryKind::File => Ok(Some(metadata)),
        EntryKind::Symlink => refused(Unsupported::Symlink),
        EntryKind::Directory => refused(Unsupported::Directory),
        EntryKind::Special => refused(Unsupported::SpecialFile),
    }
}

/// Rename `from` to `to` in one step that fails if anything is at `to`.
///
/// An ordinary rename replaces a file, and quietly puts a directory over an
/// empty one. Checking first would leave a gap, and would refuse a rename that
/// only changes case. So the operating system judges. Where it or the
/// filesystem has no such operation the error is
/// [`Unsupported`](std::io::ErrorKind::Unsupported).
pub(crate) fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    exclusive::rename(from, to)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android"
))]
mod exclusive {
    use std::ffi::CString;
    use std::io::{Error, ErrorKind, Result};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    pub(super) fn rename(from: &Path, to: &Path) -> Result<()> {
        let from = CString::new(from.as_os_str().as_bytes())?;
        let to = CString::new(to.as_os_str().as_bytes())?;
        if call(&from, &to) == 0 {
            return Ok(());
        }
        let error = Error::last_os_error();
        // A filesystem without the flag answers EINVAL on Linux and ENOTSUP on
        // macOS; a kernel without the call answers ENOSYS. The callers have
        // already refused the other EINVAL, a directory moved into itself.
        Err(match error.raw_os_error() {
            Some(libc::EINVAL | libc::ENOTSUP | libc::ENOSYS) => Error::new(
                ErrorKind::Unsupported,
                "this filesystem cannot rename without replacing",
            ),
            _ => error,
        })
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn call(from: &CString, to: &CString) -> i32 {
        // SAFETY: both arguments are NUL-terminated and outlive the call.
        unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn call(from: &CString, to: &CString) -> libc::c_long {
        // The system call itself: not every libc wraps it.
        // SAFETY: both paths are NUL-terminated and outlive the call, and the
        // other arguments are the ones renameat2(2) documents.
        unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
    }
}

#[cfg(windows)]
mod exclusive {
    use std::io::{Error, Result};
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;

    /// Return only once the rename is on disk.
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }

    pub(super) fn rename(from: &Path, to: &Path) -> Result<()> {
        let from = wide(from)?;
        let to = wide(to)?;
        // Neither MOVEFILE_REPLACE_EXISTING nor MOVEFILE_COPY_ALLOWED: an
        // existing target and another volume are both errors.
        // SAFETY: both buffers are NUL-terminated and outlive the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    /// The verbatim absolute form, which has no length limit.
    fn wide(path: &Path) -> Result<Vec<u16>> {
        let absolute = std::path::absolute(path)?;
        let text = absolute.as_os_str();
        let drive = matches!(
            absolute.components().next(),
            Some(std::path::Component::Prefix(prefix))
                if matches!(prefix.kind(), std::path::Prefix::Disk(_))
        );
        let mut units: Vec<u16> = Vec::new();
        if drive {
            units.extend(r"\\?\".encode_utf16());
        }
        units.extend(text.encode_wide());
        if units.contains(&0) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        units.push(0);
        Ok(units)
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android",
    windows
)))]
mod exclusive {
    use std::path::Path;

    pub(super) fn rename(_from: &Path, _to: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "this platform cannot rename without replacing",
        ))
    }
}

/// Install a finished temporary file where nothing may exist yet.
///
/// Where the filesystem has no exclusive rename, a hard link is refused by an
/// existing target just as firmly. Only a file can be linked, and only a
/// private temporary file may briefly have two names, so this belongs to
/// installing a new file and to nothing else.
fn install_new_file(temp_path: &Path, path: &Path) -> std::io::Result<()> {
    match rename_exclusive(temp_path, path) {
        Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
            if let Err(link_error) = fs::hard_link(temp_path, path) {
                // Where links are missing too, nothing is left to try. Linux
                // answers EPERM for a filesystem without them.
                return Err(match link_error.kind() {
                    std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied => error,
                    #[cfg(unix)]
                    _ if link_error.raw_os_error() == Some(libc::ENOTSUP) => error,
                    _ => link_error,
                });
            }
            // The file is installed from here on. Failing to unlink the
            // temporary link leaves a stray file, but reporting an error would
            // tell the caller the commit did not happen, and a retry would then
            // refuse a target that this call in fact created.
            let _ = fs::remove_file(temp_path);
            Ok(())
        }
        other => other,
    }
}

/// The failure of a last step that was not allowed to replace anything.
pub(crate) fn not_installed(target: &Path, error: std::io::Error) -> FileError {
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => FileError::target_exists(target),
        std::io::ErrorKind::Unsupported => {
            FileError::unsupported(target, Unsupported::NoExclusiveRename)
        }
        _ => FileError::io("install", target, error),
    }
}

/// One atomic file write and its options: [`write_atomic`] is the default form.
///
/// ```no_run
/// # use agent_first_data::file::{AtomicWrite, ExistingTarget, FileError};
/// # use std::path::Path;
/// # fn demo() -> Result<(), FileError> {
/// let secret = AtomicWrite::new(b"token_secret = \"...\"\n");
/// #[cfg(unix)]
/// let secret = secret.unix_mode(0o600);
/// let secret = secret.existing_target(ExistingTarget::Refuse);
/// match secret.write(Path::new("credentials.toml")) {
///     Err(FileError::TargetExists { .. }) => { /* keep the file that is there */ }
///     other => other?,
/// }
/// # Ok(()) }
/// ```
///
/// By default the write replaces a regular file and keeps that file's own
/// permissions; a new file starts owner-only on Unix. The options:
///
/// - [`unix_mode`](Self::unix_mode) sets explicit permission bits on the new file, over
///   either default. Unix only: Windows has no mode bits, so the method does
///   not exist there and a caller that needs one writes the `cfg(unix)` itself
///   rather than have the request silently ignored. A new Windows file takes
///   the directory's inherited ACL.
/// - [`existing_target`](Self::existing_target) set to
///   [`ExistingTarget::Refuse`] refuses an existing target of any kind. The
///   target is never touched; the refusal is
///   [`FileError::TargetExists`].
///
/// Every form keeps the full sequence: private same-directory temporary file,
/// write, permissions, file fsync, atomic install, directory fsync.
#[derive(Debug, Clone)]
pub struct AtomicWrite<'a> {
    bytes: &'a [u8],
    existing_target: ExistingTarget,
    unix_mode: Option<u32>,
    /// What a file that replaces nothing gets instead of owner-only.
    new_file_permissions: Option<fs::Permissions>,
    /// `Some` when the caller has already inspected the target under its own
    /// policy and hands over the metadata to keep; `None` lets
    /// [`write`](Self::write) inspect it.
    caller_guarded: Option<Option<fs::Metadata>>,
}

impl<'a> AtomicWrite<'a> {
    /// A write of the complete new contents with the default behavior.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            existing_target: ExistingTarget::Replace,
            unix_mode: None,
            new_file_permissions: None,
            caller_guarded: None,
        }
    }

    /// Give the new file these permission bits (`0o600`), overriding both the
    /// replaced file's permissions and the owner-only default. Unix only.
    #[cfg(unix)]
    #[must_use]
    pub fn unix_mode(mut self, unix_mode: u32) -> Self {
        self.unix_mode = Some(unix_mode);
        self
    }

    /// What to do when something is already at the path; by default, replace
    /// it. A refusal is [`FileError::TargetExists`], including
    /// when the name is taken while the new contents are being written.
    #[must_use]
    pub fn existing_target(mut self, existing_target: ExistingTarget) -> Self {
        self.existing_target = existing_target;
        self
    }

    /// Write `self` to `path`. Every failure before the install leaves the
    /// original untouched and removes the temporary file. After the install only
    /// the parent directory's fsync can fail: [`FileError::CommitUncertain`]
    /// means the new file is in place without confirmed durability.
    pub fn write(self, path: &Path) -> Result<(), FileError> {
        self.write_with(path, |file, bytes| file.write_all(bytes))
    }

    /// Crate-internal: set unix bits without the `cfg(unix)` the public
    /// [`unix_mode`](Self::unix_mode) carries; ignored where the platform has none.
    pub(crate) fn with_unix_mode(mut self, unix_mode: Option<u32>) -> Self {
        self.unix_mode = unix_mode;
        self
    }

    /// Crate-internal: permissions for a file that replaces nothing.
    #[cfg(feature = "file")]
    pub(crate) fn with_new_file_permissions(mut self, permissions: fs::Permissions) -> Self {
        self.new_file_permissions = Some(permissions);
        self
    }

    /// Crate-internal: the caller has already judged the target and supplies
    /// its metadata for ownership and permission preservation.
    pub(crate) fn with_target_metadata(mut self, metadata: Option<fs::Metadata>) -> Self {
        self.caller_guarded = Some(metadata);
        self
    }

    /// [`write`](Self::write) with contents that `write` produces, so that a
    /// large file need not be held in memory.
    pub(crate) fn write_with(
        mut self,
        path: &Path,
        write: impl FnOnce(&mut File, &[u8]) -> std::io::Result<()>,
    ) -> Result<(), FileError> {
        validate_unix_mode(self.unix_mode)
            .map_err(|error| FileError::io("set the permissions of", path, error))?;
        if let Some(metadata) = self.caller_guarded.take() {
            return install_with_writer(path, &self, metadata, write);
        }
        // A refusing write never looks at the target: whatever is there, even a
        // symlink or directory, is "exists" and is refused by the install.
        let metadata = match self.existing_target {
            ExistingTarget::Refuse => None,
            ExistingTarget::Replace => replaceable_name(path)?,
        };
        install_with_writer(path, &self, metadata, write)
    }
}

/// The smallest `NAME_MAX` across the platforms this runs on.
const MAX_NAME_BYTES: usize = 255;

/// Compose a temporary file name that stays within one path component's limit.
///
/// The marker, pid, and attempt add about 35 bytes. A target whose own name is
/// close to `NAME_MAX` would push the composed name past it, and the failure
/// would surface at install time — after the caller had already done its work,
/// on a file it opened successfully. Truncating the stem keeps the write
/// possible; uniqueness still comes from the pid and attempt, with `create_new`
/// retrying the rare collision.
fn temp_file_name(file_name: &str, pid: u32, attempt: u32) -> String {
    let suffix = format!(".afdata.{pid}.{attempt}.tmp");
    // One byte for the leading dot that hides the temporary file.
    let mut budget = MAX_NAME_BYTES
        .saturating_sub(suffix.len() + 1)
        .min(file_name.len());
    while budget > 0 && !file_name.is_char_boundary(budget) {
        budget -= 1;
    }
    let stem = &file_name[..budget];
    format!(".{stem}{suffix}")
}

/// Split a target into the directory the temporary file must share with it and
/// the target's own name, which only labels the temporary file and so may lose
/// what is not UTF-8. Sharing the directory is what makes the final install a
/// rename within one filesystem, which is the atomic operation this relies on.
pub(crate) fn parent_and_name(path: &Path) -> Result<(&Path, String), FileError> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            Ok((parent, name.to_string_lossy().into_owned()))
        }
        _ => Err(FileError::io(
            "find the parent directory of",
            path,
            std::io::Error::new(std::io::ErrorKind::NotFound, "it has none"),
        )),
    }
}

/// Create a private temporary entry beside the target, under the first free
/// name.
pub(crate) fn allocate_beside<T>(
    parent: &Path,
    file_name: &str,
    create: impl Fn(&Path) -> std::io::Result<T>,
) -> Result<(PathBuf, T), FileError> {
    let failed = |error| FileError::io("create a temporary entry in", parent, error);
    let pid = std::process::id();
    for attempt in 0..32_u32 {
        let candidate = parent.join(temp_file_name(file_name, pid, attempt));
        match create(&candidate) {
            Ok(created) => return Ok((candidate, created)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(failed(error)),
        }
    }
    Err(failed(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "every name tried is taken",
    )))
}

fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // Nothing may read the new contents through the temporary name before
        // the caller's own permissions are applied below.
        options.mode(0o600);
    }
    options.open(path)
}

/// Record a directory entry that has just changed, so that `target`, which is
/// in place, survives a crash.
#[cfg(unix)]
pub(crate) fn sync_parent(parent: &Path, target: &Path) -> Result<(), FileError> {
    File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| FileError::CommitUncertain {
            path: target.to_path_buf(),
            source,
        })
}

#[cfg(not(unix))]
pub(crate) fn sync_parent(_parent: &Path, _target: &Path) -> Result<(), FileError> {
    // Rust does not expose a portable directory handle on non-unix targets.
    // The file itself is still synced before its atomic installation.
    Ok(())
}

/// Give the temporary file the replaced file's owner and group, as far as that
/// keeps access where it was.
///
/// The owner is restored when the process may; a writer that is not the owner
/// cannot give a file away, and becoming its owner widens nothing, because the
/// owner bits then apply to the one who could already write it. The group is
/// different: installed under another group, the group bits would hand this
/// content to that group. So a group that cannot be restored refuses the write,
/// unless the final `mode` grants the group nothing.
#[cfg(unix)]
pub(crate) fn preserve_ownership(
    file: &File,
    target: &fs::Metadata,
    mode: u32,
) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, fchown};
    let current = file.metadata()?;
    let uid = (current.uid() != target.uid()).then_some(target.uid());
    let gid = (current.gid() != target.gid()).then_some(target.gid());
    if uid.is_none() && gid.is_none() {
        return Ok(());
    }
    let denied = |error: &std::io::Error| error.kind() == std::io::ErrorKind::PermissionDenied;
    let result = match fchown(file, uid, gid) {
        Err(error) if uid.is_some() && gid.is_some() && denied(&error) => fchown(file, None, gid),
        Err(error) if uid.is_some() && gid.is_none() && denied(&error) => Ok(()),
        other => other,
    };
    match result {
        Err(error) if mode & 0o070 == 0 && denied(&error) => Ok(()),
        other => other,
    }
}

fn write_temp(
    mut temp_file: File,
    temp_path: &Path,
    target: &Path,
    request: &AtomicWrite<'_>,
    metadata: Option<fs::Metadata>,
    write: impl FnOnce(&mut File, &[u8]) -> std::io::Result<()>,
) -> Result<(), FileError> {
    let failed = |action| move |error| FileError::io(action, target, error);
    write(&mut temp_file, request.bytes).map_err(failed("write"))?;
    if let Some(metadata) = metadata {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = request
                .unix_mode
                .unwrap_or_else(|| metadata.permissions().mode());
            preserve_ownership(&temp_file, &metadata, mode)
                .map_err(failed("keep the owner and group of"))?;
        }
        if request.unix_mode.is_none() {
            temp_file
                .set_permissions(metadata.permissions())
                .map_err(failed("keep the permissions of"))?;
        }
    } else if let Some(permissions) = &request.new_file_permissions {
        temp_file
            .set_permissions(permissions.clone())
            .map_err(failed("set the permissions of"))?;
    }
    #[cfg(unix)]
    if let Some(unix_mode) = request.unix_mode {
        use std::os::unix::fs::PermissionsExt as _;
        temp_file
            .set_permissions(fs::Permissions::from_mode(unix_mode))
            .map_err(failed("set the permissions of"))?;
    }
    temp_file
        .sync_all()
        .map_err(|error| FileError::io("fsync", temp_path, error))
}

/// Install `request` at `path` atomically, with the caller's own guard already
/// decided: `metadata` belongs to the replaced file.
///
// The writer seam keeps disk-full, short-write, and interrupted-process
// regressions at the primitive that owns publication, without exposing a
// callback or partial-file API to callers.
fn install_with_writer(
    path: &Path,
    request: &AtomicWrite<'_>,
    metadata: Option<fs::Metadata>,
    write: impl FnOnce(&mut File, &[u8]) -> std::io::Result<()>,
) -> Result<(), FileError> {
    let (parent, file_name) = parent_and_name(path)?;
    let (temp_path, temp_file) = allocate_beside(parent, &file_name, create_private_file)?;
    let installed =
        write_temp(temp_file, &temp_path, path, request, metadata, write).and_then(|()| {
            match request.existing_target {
                ExistingTarget::Replace => fs::rename(&temp_path, path)
                    .map_err(|error| FileError::io("install", path, error)),
                ExistingTarget::Refuse => {
                    install_new_file(&temp_path, path).map_err(|error| not_installed(path, error))
                }
            }
        });
    if let Err(error) = installed {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    sync_parent(parent, path)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]
    use super::*;

    #[test]
    fn temp_name_stays_within_one_path_component() {
        let long = "x".repeat(400);
        let name = temp_file_name(&long, 1234, 0);
        assert!(name.len() <= MAX_NAME_BYTES, "{} bytes", name.len());
        assert!(name.starts_with('.'));
        assert!(name.ends_with(".tmp"));
    }

    #[test]
    fn temp_name_truncates_on_a_character_boundary() {
        let long = "é".repeat(300);
        let name = temp_file_name(&long, 1234, 0);
        assert!(name.is_char_boundary(name.len()));
        assert!(name.len() <= MAX_NAME_BYTES);
    }

    #[test]
    fn bare_relative_paths_use_the_current_directory() {
        let (parent, file_name) = parent_and_name(Path::new("config.json")).unwrap();

        assert_eq!(parent, Path::new("."));
        assert_eq!(file_name, "config.json");
    }

    #[test]
    fn replace_installs_new_bytes_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, b"old").unwrap();

        AtomicWrite::new(b"new").write(&path).unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        let strays: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(strays.is_empty(), "temporary files left behind");
    }

    /// Callers link a file to keep its old contents while the name is rewritten.
    #[cfg(unix)]
    #[test]
    fn a_hard_link_keeps_the_old_contents_when_a_name_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (path, snapshot) = (dir.path().join("file"), dir.path().join("snapshot"));
        fs::write(&path, "old").unwrap();
        fs::hard_link(&path, &snapshot).unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(fs::read_to_string(&snapshot).unwrap(), "old");
    }

    #[test]
    fn refuse_leaves_an_existing_target_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, b"original").unwrap();

        let error = AtomicWrite::new(b"new")
            .existing_target(ExistingTarget::Refuse)
            .write(&path)
            .unwrap_err();

        assert!(matches!(error, FileError::TargetExists { .. }), "{error}");
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }

    #[cfg(unix)]
    #[test]
    fn replace_swaps_a_symlink_rather_than_following_it() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"untouched").unwrap();
        let link = dir.path().join("link.txt");
        symlink(&outside, &link).unwrap();

        AtomicWrite::new(b"new")
            .with_target_metadata(None)
            .write(&link)
            .unwrap();

        assert_eq!(fs::read(&outside).unwrap(), b"untouched");
        assert!(
            !fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&link).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn explicit_unix_mode_wins_over_the_private_temporary_mode() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("readable.md");

        AtomicWrite::new(b"body")
            .unix_mode(0o644)
            .write(&path)
            .unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
    }

    #[test]
    fn a_missing_parent_directory_fails_before_any_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("absent").join("config.json");

        let error = AtomicWrite::new(b"new").write(&path).unwrap_err();

        assert!(matches!(
            &error,
            FileError::Io { path: parent, source, .. }
                if parent == path.parent().unwrap() && source.kind() == std::io::ErrorKind::NotFound
        ));
        assert!(!error.commit_uncertain());
        assert!(!path.exists());
    }
    #[test]
    fn failed_writes_preserve_previous_bytes_and_remove_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, b"old complete value").unwrap();
        for cause in [
            std::io::Error::from_raw_os_error(28),
            std::io::Error::from(std::io::ErrorKind::Interrupted),
            std::io::Error::from(std::io::ErrorKind::WriteZero),
        ] {
            let error = AtomicWrite::new(b"new")
                .write_with(&path, |file, _| {
                    file.write_all(b"partial")?;
                    Err(cause)
                })
                .unwrap_err();
            assert!(
                matches!(
                    error,
                    FileError::Io {
                        action: "write",
                        ..
                    }
                ),
                "{error}"
            );
            assert!(!error.commit_uncertain());
            assert_eq!(fs::read(&path).unwrap(), b"old complete value");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    /// Metadata of a file whose owner and group this process cannot take on,
    /// or `None` on a runner privileged enough to apply them.
    #[cfg(unix)]
    fn foreign_ownership(probe: &Path) -> Option<fs::Metadata> {
        use std::os::unix::fs::MetadataExt as _;
        let foreign = fs::metadata("/").unwrap();
        if fs::metadata(probe).unwrap().uid() == foreign.uid()
            || std::os::unix::fs::chown(probe, None, Some(foreign.gid())).is_ok()
        {
            return None;
        }
        Some(foreign)
    }

    #[cfg(unix)]
    #[test]
    fn refused_ownership_change_does_not_install_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, b"old complete value").unwrap();
        let Some(foreign) = foreign_ownership(&path) else {
            return;
        };
        // `/` grants its group access, so a group this process cannot keep
        // would hand the new contents to a different group.
        let error = AtomicWrite::new(b"new complete value")
            .with_target_metadata(Some(foreign))
            .write(&path)
            .unwrap_err();
        assert!(
            matches!(
                error,
                FileError::Io {
                    action: "keep the owner and group of",
                    ..
                }
            ),
            "{error}"
        );
        assert!(!error.commit_uncertain());
        assert_eq!(fs::read(&path).unwrap(), b"old complete value");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn unkeepable_ownership_is_accepted_when_the_mode_grants_the_group_nothing() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        fs::write(&path, b"old complete value").unwrap();
        let Some(foreign) = foreign_ownership(&path) else {
            return;
        };
        let before = fs::metadata(&path).unwrap();
        AtomicWrite::new(b"new complete value")
            .with_target_metadata(Some(foreign))
            .unix_mode(0o600)
            .write(&path)
            .unwrap();
        let after = fs::metadata(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new complete value");
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        assert_eq!(after.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn write_all_retries_short_writes_and_interruptions_before_publish() {
        struct ShortWriter<'a> {
            file: &'a mut File,
            interrupted: bool,
        }
        impl std::io::Write for ShortWriter<'_> {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                self.file.write(&bytes[..bytes.len().min(2)])
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.file.flush()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let bytes = b"new complete value";
        AtomicWrite::new(bytes)
            .write_with(&path, |file, bytes| {
                ShortWriter {
                    file,
                    interrupted: false,
                }
                .write_all(bytes)
            })
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn interrupted_process_leaves_uncommitted_temporary_file_not_target() {
        const CHILD_PATH: &str = "AFDATA_TEST_INTERRUPTED_ATOMIC_PATH";
        if let Some(path) = std::env::var_os(CHILD_PATH) {
            let _ = AtomicWrite::new(b"new").write_with(Path::new(&path), |file, _| {
                file.write_all(b"partial")?;
                file.sync_all()?;
                std::process::exit(86);
            });
            panic!("child did not reach the interrupted write");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        write_atomic(&path, b"old complete value").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "atomic_file::tests::interrupted_process_leaves_uncommitted_temporary_file_not_target"])
            .env(CHILD_PATH, &path).status().unwrap();
        assert_eq!(status.code(), Some(86));
        assert_eq!(fs::read(&path).unwrap(), b"old complete value");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        write_atomic(&path, b"new complete value").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new complete value");
    }

    #[cfg(unix)]
    #[test]
    fn public_write_refuses_a_symlink_target() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, b"untouched").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let error = AtomicWrite::new(b"x").write(&link).unwrap_err();
        assert!(
            matches!(
                error,
                FileError::Unsupported {
                    reason: Unsupported::Symlink,
                    ..
                }
            ),
            "{error}"
        );
        assert_eq!(fs::read(&outside).unwrap(), b"untouched");
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn mode_applies_to_a_new_file_and_overrides_an_existing_one() {
        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("fresh");
        AtomicWrite::new(b"x")
            .unix_mode(0o640)
            .write(&fresh)
            .unwrap();
        assert_eq!(mode_of(&fresh), 0o640);

        let existing = dir.path().join("existing");
        write_atomic(&existing, b"old").unwrap();
        AtomicWrite::new(b"new")
            .unix_mode(0o604)
            .write(&existing)
            .unwrap();
        assert_eq!(mode_of(&existing), 0o604);
        assert_eq!(fs::read(&existing).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn default_write_keeps_existing_mode_and_starts_new_files_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing");
        fs::write(&existing, b"old").unwrap();
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&existing, b"new").unwrap();
        assert_eq!(mode_of(&existing), 0o644);

        let fresh = dir.path().join("fresh");
        write_atomic(&fresh, b"x").unwrap();
        assert_eq!(mode_of(&fresh), 0o600);
    }

    #[test]
    fn refuse_creates_an_absent_target_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fresh.json");
        AtomicWrite::new(b"created")
            .existing_target(ExistingTarget::Refuse)
            .write(&path)
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"created");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn public_refuse_keeps_an_existing_target_byte_identical() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keep.json");
        fs::write(&path, b"original").unwrap();
        let error = AtomicWrite::new(b"other")
            .existing_target(ExistingTarget::Refuse)
            .write(&path)
            .unwrap_err();
        assert!(matches!(error, FileError::TargetExists { .. }), "{error}");
        assert!(!error.commit_uncertain());
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
