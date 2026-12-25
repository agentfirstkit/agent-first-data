//! What the operations on entries share, and removal.

use super::{CheckedPath, EntryKind, FileError, Unsupported};
use crate::atomic_file::replaceable;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What [`copy`](super::copy) or [`rename`](super::rename) did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    pub source_path: PathBuf,
    pub target_path: PathBuf,
    /// Whether an existing file was replaced.
    pub replaced: bool,
}

/// What [`remove`] or [`trash`](super::trash) did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cleared {
    pub target_path: PathBuf,
    /// Whether anything was there to clear.
    pub changed: bool,
}

/// Remove a file, a directory with everything in it, or a symbolic link itself.
///
/// Links are never followed, neither the target nor any inside it. A target
/// that does not exist is a success. This cannot be undone;
/// [`trash`](super::trash) can.
pub fn remove(target: &CheckedPath) -> Result<Cleared, FileError> {
    let path = target.as_path();
    let cleared = |changed| Cleared {
        target_path: path.to_path_buf(),
        changed,
    };
    let Some(metadata) = inspect(path)? else {
        return Ok(cleared(false));
    };
    if metadata.is_dir() {
        return match fs::remove_dir_all(path) {
            Ok(()) => Ok(cleared(true)),
            // Someone else finished the job.
            Err(_) if matches!(inspect(path), Ok(None)) => Ok(cleared(true)),
            Err(source) => Err(FileError::RemoveIncomplete {
                path: path.to_path_buf(),
                source,
            }),
        };
    }
    match unlink(path, &metadata) {
        Ok(()) => Ok(cleared(true)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(cleared(false)),
        Err(error) => Err(FileError::io("remove", path, error)),
    }
}

#[cfg(not(windows))]
fn unlink(path: &Path, _metadata: &fs::Metadata) -> io::Result<()> {
    fs::remove_file(path)
}

/// Windows removes a link to a directory as a directory, and keeps a read-only
/// file until the attribute is cleared.
#[cfg(windows)]
fn unlink(path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt as _;
    if metadata.file_type().is_symlink_dir() {
        return fs::remove_dir(path);
    }
    match fs::remove_file(path) {
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                && metadata.is_file()
                && metadata.permissions().readonly() =>
        {
            let original = metadata.permissions();
            let mut writable = original.clone();
            #[allow(clippy::permissions_set_readonly_false)]
            writable.set_readonly(false);
            fs::set_permissions(path, writable)?;
            fs::remove_file(path).inspect_err(|_| {
                let _ = fs::set_permissions(path, original);
            })
        }
        other => other,
    }
}

/// What is at `path` itself, or `None` when nothing is.
pub(super) fn inspect(path: &Path) -> Result<Option<fs::Metadata>, FileError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(FileError::io("inspect", path, error)),
    }
}

/// The metadata of a source that can be copied or renamed. A link may lead
/// somewhere else from another directory, so it is not one.
pub(super) fn inspect_source(path: &Path) -> Result<fs::Metadata, FileError> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| FileError::io("inspect", path, error))?;
    match EntryKind::of(metadata.file_type()) {
        EntryKind::File | EntryKind::Directory => Ok(metadata),
        EntryKind::Symlink => Err(FileError::unsupported(path, Unsupported::Symlink)),
        EntryKind::Special => Err(FileError::unsupported(path, Unsupported::SpecialFile)),
    }
}

/// The file that [`ExistingTarget::Replace`](crate::file::ExistingTarget::Replace)
/// would replace, or `None` when nothing is at the target. `source` is what
/// would take its place.
pub(super) fn inspect_replaced(
    target: &Path,
    source: &fs::Metadata,
) -> Result<Option<fs::Metadata>, FileError> {
    match replaceable(target)? {
        Some(_) if source.is_dir() => Err(FileError::unsupported(
            target,
            Unsupported::ReplaceWithDirectory,
        )),
        replaced => Ok(replaced),
    }
}

/// Require the directory that will hold `target`; it is never created.
pub(super) fn require_parent(target: &Path) -> Result<&Path, FileError> {
    let missing = |error| FileError::io("find the parent directory of", target, error);
    let parent = target
        .parent()
        .ok_or_else(|| missing(io::ErrorKind::NotFound.into()))?;
    match fs::metadata(parent) {
        Ok(metadata) if metadata.is_dir() => Ok(parent),
        Ok(_) => Err(missing(io::ErrorKind::NotADirectory.into())),
        Err(error) => Err(missing(error)),
    }
}
