//! Copying a file or a directory tree into a name of its own.

mod metadata;

use super::operations::{Placed, inspect, inspect_replaced, inspect_source, require_parent};
use super::{CheckedPath, EntryKind, FileError, Unsupported, guard};
use crate::atomic_file::{
    AtomicWrite, allocate_beside, not_installed, parent_and_name, rename_exclusive, sync_parent,
};
use crate::file::{ExistingTarget, SymlinkPolicy};
use crate::open_file::open_regular;
use std::collections::HashMap;
use std::fs::{self, File, Permissions};
use std::io;
use std::path::{Path, PathBuf};

/// Copy a regular file or a directory to exactly `target`.
///
/// The copy is built under a private name beside `target` and appears complete
/// or not at all. It takes the source's permissions; times, ownership, extended
/// attributes and access lists are not carried over. Symbolic links inside a
/// directory are copied as links. A directory holding a pipe, socket or device
/// is refused before anything is written.
///
/// Under [`ExistingTarget::Replace`] a replaced file keeps its own permissions.
///
/// `source` is only read, so no [`Guard`](super::Guard) judges it.
pub fn copy(
    source: &Path,
    target: &CheckedPath,
    existing_target: ExistingTarget,
) -> Result<Placed, FileError> {
    CopyOptions::default().copy(source, target, existing_target)
}

/// Copy a regular file, comparing the staged bytes with its source before
/// installing the destination. Directory copies do not support this mode.
pub fn copy_verified(
    source: &Path,
    target: &CheckedPath,
    existing_target: ExistingTarget,
) -> Result<Placed, FileError> {
    CopyOptions {
        verify_content: true,
        ..Default::default()
    }
    .copy(source, target, existing_target)
}

/// Optional checks and metadata for a copy. The default matches [copy].
/// Requested attributes apply to regular files and directories, never link targets.
#[derive(Debug, Default, Clone, Copy)]
pub struct CopyOptions {
    /// Compare the staged bytes before publication. Single regular files only.
    pub verify_content: bool,
    /// Carry access and modification times as observed when the source is opened.
    pub preserve_times: bool,
    /// Carry the owner and group. The caller must have permission to assign them.
    pub preserve_owner: bool,
    /// Carry the native access ACL. On Windows this is the discretionary ACL.
    pub preserve_acl: bool,
}

impl CopyOptions {
    /// Like [copy], applying the requested attributes before publishing the copy.
    /// Replacing a file keeps its permissions. Transferring ownership or an
    /// access list requires a new destination.
    pub fn copy(
        self,
        source: &Path,
        target: &CheckedPath,
        existing_target: ExistingTarget,
    ) -> Result<Placed, FileError> {
        if existing_target == ExistingTarget::Replace && self.copies_security() {
            return Err(FileError::io(
                "replace with source security",
                target.as_path(),
                io::ErrorKind::InvalidInput.into(),
            ));
        }
        // Rebuilt from its components, a trailing separator no longer makes the
        // system follow a link that is the source itself.
        let source: PathBuf = source.components().collect();
        let metadata = inspect_source(&source)?;
        let source = fs::canonicalize(&source)
            .map(guard::plain_form)
            .map_err(|error| FileError::io("resolve", &source, error))?;
        let new_path = target.as_new_name();
        require_parent(&new_path)?;
        if target.as_path().starts_with(&source) {
            return Err(FileError::unsupported(
                &source,
                Unsupported::TargetInsideSource,
            ));
        }
        // Known before the work of copying; the installation decides.
        let replaced = match existing_target {
            ExistingTarget::Replace => inspect_replaced(target.as_path(), &metadata)?.is_some(),
            ExistingTarget::Refuse if inspect(target.as_path())?.is_some() => {
                return Err(FileError::target_exists(target.as_path()));
            }
            ExistingTarget::Refuse => false,
        };
        let target_path = if replaced {
            target.as_path().to_path_buf()
        } else {
            new_path
        };
        if metadata.is_dir() {
            if self.verify_content {
                return Err(FileError::io(
                    "verify a regular file",
                    &source,
                    io::ErrorKind::IsADirectory.into(),
                ));
            }
            copy_directory(&source, &target_path, self)?;
        } else {
            copy_file(&source, &target_path, existing_target, self)?;
        }
        Ok(Placed {
            source_path: source,
            target_path,
            replaced,
        })
    }
}

/// The permissions a copy takes: on Unix without the set-id and sticky bits,
/// which belong to an owner and place the copy does not share.
fn copied_permissions(metadata: &fs::Metadata) -> Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        Permissions::from_mode(metadata.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    metadata.permissions()
}

fn copy_file(
    source: &Path,
    target: &Path,
    existing_target: ExistingTarget,
    options: CopyOptions,
) -> Result<(), FileError> {
    let (mut input, metadata) = open_regular(source, SymlinkPolicy::NoFollow)?;
    let writer = AtomicWrite::new(&[]).existing_target(existing_target);
    // With a security transfer the mode must be set before the new owner
    // or ACL can take away the ability to set permissions.
    let writer = if options.copies_security() {
        writer
    } else {
        writer.with_new_file_permissions(copied_permissions(&metadata))
    };
    writer.write_with(target, |output, _| {
        io::copy(&mut input, &mut *output)?;
        if options.verify_content {
            compare_staged(&mut input, output)?;
        }
        if options.copies_security() {
            output.set_permissions(copied_permissions(&metadata))?;
        }
        options.restore(&input, &metadata, output)
    })
}

fn compare_staged(input: &mut File, staged: &mut File) -> io::Result<()> {
    use std::io::{Read, Seek};
    input.rewind()?;
    staged.rewind()?;
    let mut expected = [0; 16384];
    let mut actual = [0; 16384];
    loop {
        let len = input.read(&mut expected)?;
        staged.read_exact(&mut actual[..len])?;
        if expected[..len] != actual[..len] || (len == 0 && staged.read(&mut actual)? != 0) {
            return Err(io::Error::other("Staged copy differs from source"));
        }
        if len == 0 {
            return Ok(());
        }
    }
}

type DirectorySnapshots = HashMap<PathBuf, fs::Metadata>;

fn copy_directory(source: &Path, target: &Path, options: CopyOptions) -> Result<(), FileError> {
    let snapshots = preflight(source, options.preserve_times)?;
    let (parent, name) = parent_and_name(target)?;
    let (staged, ()) = allocate_beside(parent, &name, create_private_directory)?;
    // Permissions wait until every entry is written: a read-only directory
    // accepts none.
    let mut directories = vec![(staged.clone(), source.to_path_buf())];
    let result = fill(source, &staged, &mut directories, options)
        .and_then(|()| finish_directories(&directories, options, &snapshots))
        .and_then(|()| {
            rename_exclusive(&staged, target).map_err(|error| not_installed(target, error))
        });
    if let Err(error) = result {
        discard(&staged, &directories);
        return Err(error);
    }
    sync_parent(parent, target)
}

fn create_private_directory(path: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// The entries of a directory, each with its own type.
fn entries(directory: &Path) -> Result<Vec<(PathBuf, fs::FileType)>, FileError> {
    let failed = |error| FileError::io("read", directory, error);
    fs::read_dir(directory)
        .map_err(failed)?
        .map(|entry| {
            let entry = entry.map_err(failed)?;
            Ok((entry.path(), entry.file_type().map_err(failed)?))
        })
        .collect()
}

fn preflight(source: &Path, preserve_times: bool) -> Result<DirectorySnapshots, FileError> {
    let mut snapshots = DirectorySnapshots::new();
    let mut pending = vec![source.to_path_buf()];
    while let Some(directory) = pending.pop() {
        // Even the safety scan can advance a directory's access time.
        if preserve_times {
            let meta = fs::symlink_metadata(&directory)
                .map_err(|error| FileError::io("inspect", &directory, error))?;
            snapshots.insert(directory.clone(), meta);
        }
        for (path, file_type) in entries(&directory)? {
            match EntryKind::of(file_type) {
                EntryKind::Directory => pending.push(path),
                EntryKind::Special => {
                    return Err(FileError::unsupported(&path, Unsupported::SpecialFile));
                }
                EntryKind::File | EntryKind::Symlink => {}
            }
        }
    }
    Ok(snapshots)
}

/// Copy everything inside `source` into `staged`, recording each directory made
/// as `(copy, original)`, parents first.
fn fill(
    source: &Path,
    staged: &Path,
    directories: &mut Vec<(PathBuf, PathBuf)>,
    options: CopyOptions,
) -> Result<(), FileError> {
    let mut pending = vec![(source.to_path_buf(), staged.to_path_buf())];
    while let Some((from, to)) = pending.pop() {
        for (path, file_type) in entries(&from)? {
            let Some(name) = path.file_name() else {
                continue;
            };
            let copy = to.join(name);
            match EntryKind::of(file_type) {
                EntryKind::Directory => {
                    create_private_directory(&copy)
                        .map_err(|error| FileError::io("create", &copy, error))?;
                    directories.push((copy.clone(), path.clone()));
                    pending.push((path, copy));
                }
                EntryKind::File => copy_member(&path, &copy, options)?,
                EntryKind::Symlink => copy_link(&path, &copy, file_type)
                    .map_err(|error| FileError::io("copy link", &path, error))?,
                EntryKind::Special => {
                    return Err(FileError::unsupported(&path, Unsupported::SpecialFile));
                }
            }
        }
    }
    Ok(())
}

fn copy_member(source: &Path, target: &Path, options: CopyOptions) -> Result<(), FileError> {
    let (mut input, metadata) = open_regular(source, SymlinkPolicy::NoFollow)?;
    let failed = |error| FileError::io("write", target, error);
    let mut output = File::create_new(target).map_err(failed)?;
    io::copy(&mut input, &mut output).map_err(failed)?;
    output
        .set_permissions(copied_permissions(&metadata))
        .map_err(failed)?;
    options
        .restore(&input, &metadata, &output)
        .map_err(failed)?;
    sync_member(&output).map_err(failed)
}

/// Hand a file's contents to the drive. On Apple systems `sync_all` also
/// empties the drive's cache, which one call at the end does for all of them.
fn sync_member(file: &File) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use std::os::fd::AsRawFd as _;
        // SAFETY: the descriptor is open for as long as `file` is borrowed.
        if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(target_vendor = "apple"))]
    file.sync_all()
}

#[cfg(unix)]
fn copy_link(source: &Path, target: &Path, _file_type: fs::FileType) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(source)?, target)
}

#[cfg(windows)]
fn copy_link(source: &Path, target: &Path, file_type: fs::FileType) -> io::Result<()> {
    use std::os::windows::fs::{FileTypeExt as _, symlink_dir, symlink_file};
    let destination = fs::read_link(source)?;
    if file_type.is_symlink_dir() {
        symlink_dir(destination, target)
    } else {
        symlink_file(destination, target)
    }
}

#[cfg(not(any(unix, windows)))]
fn copy_link(_source: &Path, _target: &Path, _file_type: fs::FileType) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Give each copied directory its permissions and flush it, children first.
#[cfg(unix)]
fn finish_directories(
    directories: &[(PathBuf, PathBuf)],
    options: CopyOptions,
    snapshots: &DirectorySnapshots,
) -> Result<(), FileError> {
    for (copy, original) in directories.iter().rev() {
        let failed = |error| FileError::io("finish", copy, error);
        let metadata = fs::symlink_metadata(original).map_err(failed)?;
        // Opened first: the permissions may not allow it afterwards.
        let handle = File::open(copy).map_err(failed)?;
        handle
            .set_permissions(copied_permissions(&metadata))
            .map_err(failed)?;
        if options.copies_security() || options.preserve_times {
            let source = File::open(original).map_err(failed)?;
            options
                .restore(
                    &source,
                    snapshots.get(original).unwrap_or(&metadata),
                    &handle,
                )
                .map_err(failed)?;
        }
        // The root comes last and empties the drive's cache for all of them.
        if copy == &directories[0].0 {
            handle.sync_all()
        } else {
            sync_member(&handle)
        }
        .map_err(failed)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn finish_directories(
    directories: &[(PathBuf, PathBuf)],
    options: CopyOptions,
    snapshots: &DirectorySnapshots,
) -> Result<(), FileError> {
    if options.copies_security() || options.preserve_times {
        for (target, original) in directories.iter().rev() {
            metadata::directory(original, target, options, snapshots.get(original))
                .map_err(|error| FileError::io("finish", target, error))?;
        }
    }
    Ok(())
}

/// Remove an unfinished copy. A directory that already has its final
/// permissions may refuse to give up its entries, so they are opened up first.
fn discard(staged: &Path, directories: &[(PathBuf, PathBuf)]) {
    #[cfg(unix)]
    for (copy, _) in directories {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(copy, Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = directories;
    let _ = fs::remove_dir_all(staged);
}
