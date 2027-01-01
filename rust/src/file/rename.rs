//! One rename, or nothing.

use super::operations::{Placed, inspect_replaced, inspect_source, require_parent};
use super::{CheckedPath, FileError, Unsupported};
use crate::atomic_file::{not_installed, rename_exclusive, sync_parent};
use crate::file::ExistingTarget;
use std::fs;
use std::io;
use std::path::Path;

/// Give `source` the name `target`, in one step that happens or does not.
///
/// `target` is the new name, never a directory to put `source` into. Both must
/// be on one volume: a move between volumes is a [`copy`](super::copy) and a
/// [`remove`](super::remove), which can stop halfway and does not carry over
/// times, ownership or access lists, so the caller writes it as two.
///
/// Under [`ExistingTarget::Replace`] the file that was at `target` gives its
/// permissions to the one that takes its place.
pub fn rename(
    source: &CheckedPath,
    target: &CheckedPath,
    existing_target: ExistingTarget,
) -> Result<Placed, FileError> {
    rename_inner(source, target, existing_target, false)
}

/// Like [`rename`], except that under [`ExistingTarget::Replace`] the source
/// file keeps its own permissions and ownership instead of inheriting the
/// replaced target's mode.
pub fn rename_preserving_source_mode(
    source: &CheckedPath,
    target: &CheckedPath,
    existing_target: ExistingTarget,
) -> Result<Placed, FileError> {
    rename_inner(source, target, existing_target, true)
}

fn rename_inner(
    source: &CheckedPath,
    target: &CheckedPath,
    existing_target: ExistingTarget,
    preserve_source_mode: bool,
) -> Result<Placed, FileError> {
    let from = source.as_path();
    let to = target.as_new_name();
    let metadata = inspect_source(from)?;
    require_parent(&to)?;
    // The same entry under another spelling, such as another case, is still a
    // rename; the same spelling is not.
    let respelled = target.as_path() == from;
    if from == to || (!respelled && to.starts_with(from)) {
        return Err(FileError::unsupported(
            from,
            Unsupported::TargetInsideSource,
        ));
    }
    let replaced = if existing_target == ExistingTarget::Replace && !respelled {
        inspect_replaced(target.as_path(), &metadata)?
    } else {
        None
    };
    let to = match &replaced {
        Some(old) => {
            // The contents change; the name stays as it is on disk.
            if preserve_source_mode {
                replace_keeping_source_mode(from, target.as_path(), &metadata, old)?;
            } else {
                replace(from, target.as_path(), &metadata, old)?;
            }
            target.as_path().to_path_buf()
        }
        None => {
            let renamed = match rename_exclusive(from, &to) {
                // Replacing a file is allowed, so the filesystem need not be
                // able to rule it out.
                Err(error)
                    if error.kind() == io::ErrorKind::Unsupported
                        && existing_target == ExistingTarget::Replace
                        && metadata.is_file() =>
                {
                    fs::rename(from, &to)
                }
                other => other,
            };
            renamed.map_err(|error| rename_failed(from, &to, error))?;
            to
        }
    };
    for parent in [to.parent(), from.parent()].into_iter().flatten() {
        sync_parent(parent, &to)?;
        if from.parent() == to.parent() {
            break;
        }
    }
    Ok(Placed {
        source_path: from.to_path_buf(),
        target_path: to,
        replaced: replaced.is_some(),
    })
}

fn rename_failed(from: &Path, to: &Path, error: io::Error) -> FileError {
    match error.kind() {
        io::ErrorKind::CrossesDevices => FileError::unsupported(to, Unsupported::CrossVolume),
        io::ErrorKind::AlreadyExists | io::ErrorKind::Unsupported => not_installed(to, error),
        // Windows reports a directory bound for another volume as denied.
        _ if on_different_drives(from, to) => FileError::unsupported(to, Unsupported::CrossVolume),
        _ => FileError::Rename {
            path: from.to_path_buf(),
            target_path: to.to_path_buf(),
            source: error,
        },
    }
}

fn on_different_drives(from: &Path, to: &Path) -> bool {
    use std::path::Component;
    let drive = |path: &Path| match path.components().next() {
        Some(Component::Prefix(prefix)) => Some(prefix.as_os_str().to_ascii_uppercase()),
        _ => None,
    };
    drive(from) != drive(to)
}

/// Rename `from` over `to` while preserving `from`'s own permissions and
/// ownership (for atomic replacement of security-sensitive files).
#[cfg(unix)]
fn replace_keeping_source_mode(
    from: &Path,
    to: &Path,
    metadata: &fs::Metadata,
    old: &fs::Metadata,
) -> Result<(), FileError> {
    use std::os::unix::fs::MetadataExt as _;
    if metadata.dev() != old.dev() {
        return Err(FileError::unsupported(to, Unsupported::CrossVolume));
    }
    let failed = |action, path| move |error| FileError::io(action, path, error);
    let (file, _) = crate::open_file::open_regular(from, crate::file::SymlinkPolicy::NoFollow)?;
    file.sync_all().map_err(failed("fsync", from))?;
    fs::rename(from, to).map_err(|error| rename_failed(from, to, error))
}

#[cfg(not(unix))]
fn replace_keeping_source_mode(
    from: &Path,
    to: &Path,
    _metadata: &fs::Metadata,
    _old: &fs::Metadata,
) -> Result<(), FileError> {
    fs::rename(from, to).map_err(|error| rename_failed(from, to, error))
}

/// Rename the file `from` over the file `to`, which `old` describes.
#[cfg(unix)]
fn replace(
    from: &Path,
    to: &Path,
    metadata: &fs::Metadata,
    old: &fs::Metadata,
) -> Result<(), FileError> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, fchown};
    if metadata.nlink() > 1 {
        // Its permissions are about to change, under all of its names.
        return Err(FileError::unsupported(from, Unsupported::HardLinked));
    }
    if metadata.dev() != old.dev() {
        return Err(FileError::unsupported(to, Unsupported::CrossVolume));
    }
    let failed = |action, path| move |error| FileError::io(action, path, error);
    let (file, _) = crate::open_file::open_regular(from, crate::file::SymlinkPolicy::NoFollow)?;
    // What `from` was, so that a failure leaves it as it was found.
    let restore = |error| {
        let _ = fchown(&file, Some(metadata.uid()), Some(metadata.gid()));
        let _ = file.set_permissions(metadata.permissions());
        error
    };
    crate::atomic_file::preserve_ownership(&file, old, old.permissions().mode())
        .and_then(|()| file.set_permissions(old.permissions()))
        .map_err(failed("keep the permissions of", to))
        .map_err(restore)?;
    file.sync_all()
        .map_err(failed("fsync", from))
        .map_err(restore)?;
    fs::rename(from, to)
        .map_err(|error| rename_failed(from, to, error))
        .map_err(restore)
}

/// Rename the file `from` over the file `to`, which `old` describes. Its access
/// list travels with `from`, since only the read-only attribute is a permission
/// here.
#[cfg(not(unix))]
fn replace(
    from: &Path,
    to: &Path,
    metadata: &fs::Metadata,
    old: &fs::Metadata,
) -> Result<(), FileError> {
    fs::rename(from, to).map_err(|error| rename_failed(from, to, error))?;
    if metadata.permissions() != old.permissions() {
        fs::set_permissions(to, old.permissions()).map_err(|source| {
            FileError::CommitUncertain {
                path: to.to_path_buf(),
                source,
            }
        })?;
    }
    Ok(())
}
