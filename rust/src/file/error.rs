//! What can go wrong with a file, for everything in this crate that opens,
//! reads, writes or moves one.

use crate::{ErrorBuilder, json_error};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The code of an input over the caller's byte limit, wherever it came from.
pub(crate) const INPUT_TOO_LARGE: &str = "input_too_large";
/// The code of an input that had to be UTF-8 text and is not.
pub(crate) const INPUT_NOT_UTF8: &str = "input_not_utf8";

/// What kind of entry is at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    /// A pipe, socket, device, or anything else that is not data at rest.
    Special,
}

impl EntryKind {
    pub(crate) fn of(file_type: fs::FileType) -> Self {
        if file_type.is_symlink() {
            Self::Symlink
        } else if file_type.is_dir() {
            Self::Directory
        } else if file_type.is_file() {
            Self::File
        } else {
            Self::Special
        }
    }

    /// The kind in one word: `file`, `directory`, `symlink` or `special`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Symlink => "symlink",
            Self::Special => "special",
        }
    }
}

/// Why working with a file failed. Each variant has one stable
/// [`code`](Self::code), whichever operation met it, and none holds any of the
/// file's contents.
#[derive(Debug)]
pub enum FileError {
    /// Something is already at the target. Nothing was changed.
    TargetExists { path: PathBuf, kind: EntryKind },
    /// What was asked for is not something done to this entry. Nothing was
    /// changed.
    Unsupported { path: PathBuf, reason: Unsupported },
    /// The file is larger than the caller allowed.
    TooLarge { path: PathBuf, max_bytes: u64 },
    /// The file is not UTF-8 from byte `valid_up_to` on.
    NotUtf8 { path: PathBuf, valid_up_to: usize },
    /// A directory was not removed completely. Removing it again continues.
    RemoveIncomplete { path: PathBuf, source: io::Error },
    /// The target is in place, but that it would survive a crash is not
    /// confirmed.
    CommitUncertain { path: PathBuf, source: io::Error },
    /// No trash can take this target. Nothing was changed.
    TrashUnavailable { path: PathBuf, reason: String },
    /// The entry is gone and did not reach the trash.
    TrashNotReversible { path: PathBuf, reason: String },
    /// The trash stopped at an unknown point; look before doing anything else.
    TrashIncomplete { path: PathBuf, reason: String },
    /// The system refused a rename, and nothing was changed. What refused it may
    /// be either place, and the system does not say which.
    Rename {
        path: PathBuf,
        target_path: PathBuf,
        source: io::Error,
    },
    /// The system refused, and the target was not touched. `action` names the
    /// step, and `path` what that step was about.
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

/// The requests [`FileError::Unsupported`] refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// The entry is a symbolic link where only what it leads to would do.
    Symlink,
    /// The entry is a directory where only a file would do.
    Directory,
    /// A pipe, socket or device.
    SpecialFile,
    /// Changing what the file holds, while it has other hard links that would
    /// keep the old contents.
    HardLinked,
    /// The target is the source or lies inside it.
    TargetInsideSource,
    /// A directory in place of an existing file.
    ReplaceWithDirectory,
    /// A rename to another volume.
    CrossVolume,
    /// The filesystem cannot install something without replacing.
    NoExclusiveRename,
}

impl Unsupported {
    /// The reason as one stable word for a program to branch on.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Symlink => "symlink",
            Self::Directory => "directory",
            Self::SpecialFile => "special_file",
            Self::HardLinked => "hard_linked",
            Self::TargetInsideSource => "target_inside_source",
            Self::ReplaceWithDirectory => "replace_with_directory",
            Self::CrossVolume => "cross_volume",
            Self::NoExclusiveRename => "no_exclusive_rename",
        }
    }

    const fn message(self) -> &'static str {
        match self {
            Self::Symlink => "it is a symbolic link",
            Self::Directory => "it is a directory",
            Self::SpecialFile => "it is a pipe, socket, device, or other special file",
            Self::HardLinked => "it has other hard links, which would keep the old contents",
            Self::TargetInsideSource => "the target is the source itself or lies inside it",
            Self::ReplaceWithDirectory => "a directory cannot take the place of a file",
            Self::CrossVolume => "the target is on another volume",
            Self::NoExclusiveRename => {
                "this filesystem cannot guarantee that an existing target is left alone"
            }
        }
    }

    const fn hint(self) -> Option<&'static str> {
        match self {
            Self::Symlink => Some("write the real path of what the link leads to"),
            _ => None,
        }
    }
}

/// The class of a system error, as one stable word.
pub(crate) fn io_reason(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "not_found",
        io::ErrorKind::PermissionDenied => "permission_denied",
        io::ErrorKind::NotADirectory => "not_a_directory",
        io::ErrorKind::StorageFull => "storage_full",
        io::ErrorKind::ReadOnlyFilesystem => "read_only_filesystem",
        _ => "other",
    }
}

impl FileError {
    /// The stable error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::TargetExists { .. } => "file_target_exists",
            Self::Unsupported { .. } => "file_unsupported_operation",
            Self::TooLarge { .. } => INPUT_TOO_LARGE,
            Self::NotUtf8 { .. } => INPUT_NOT_UTF8,
            Self::RemoveIncomplete { .. } => "file_remove_incomplete",
            Self::CommitUncertain { .. } => "file_commit_uncertain",
            Self::TrashUnavailable { .. } => "trash_unavailable",
            Self::TrashNotReversible { .. } => "trash_not_reversible",
            Self::TrashIncomplete { .. } => "trash_incomplete",
            Self::Rename { .. } | Self::Io { .. } => "file_io_failed",
        }
    }

    /// The path the failure is about.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::TargetExists { path, .. }
            | Self::Unsupported { path, .. }
            | Self::TooLarge { path, .. }
            | Self::NotUtf8 { path, .. }
            | Self::RemoveIncomplete { path, .. }
            | Self::CommitUncertain { path, .. }
            | Self::TrashUnavailable { path, .. }
            | Self::TrashNotReversible { path, .. }
            | Self::TrashIncomplete { path, .. }
            | Self::Rename { path, .. }
            | Self::Io { path, .. } => path,
        }
    }

    /// The case within the code, as one stable word: which request
    /// `file_unsupported_operation` refuses, or the class of the system's
    /// error, `other` when it has no word here. `None` where the code says it
    /// all.
    #[must_use]
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Unsupported { reason, .. } => Some(reason.name()),
            Self::Io { source, .. }
            | Self::Rename { source, .. }
            | Self::CommitUncertain { source, .. }
            | Self::RemoveIncomplete { source, .. } => Some(io_reason(source)),
            _ => None,
        }
    }

    /// Whether repeating the same call can succeed: `None` where what the
    /// system did may not repeat.
    #[must_use]
    pub const fn retryable(&self) -> Option<bool> {
        match self {
            Self::Io { .. }
            | Self::Rename { .. }
            | Self::CommitUncertain { .. }
            | Self::RemoveIncomplete { .. }
            | Self::TrashIncomplete { .. } => None,
            _ => Some(false),
        }
    }

    /// Whether the new contents may be in place already. After every other
    /// failure the target holds what it held.
    #[must_use]
    pub const fn commit_uncertain(&self) -> bool {
        matches!(self, Self::CommitUncertain { .. })
    }

    /// What to do about it, where that is the same for every caller.
    #[must_use]
    pub const fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Unsupported { reason, .. } => reason.hint(),
            Self::RemoveIncomplete { .. } => Some("correct what stopped it, then remove it again"),
            Self::TrashNotReversible { .. } => Some("it cannot be restored from the trash"),
            Self::TrashIncomplete { .. } => Some("check whether it still exists before retrying"),
            _ => None,
        }
    }

    pub(crate) fn io(action: &'static str, path: &Path, source: io::Error) -> Self {
        Self::Io {
            action,
            path: path.to_path_buf(),
            source,
        }
    }

    pub(crate) fn unsupported(path: &Path, reason: Unsupported) -> Self {
        Self::Unsupported {
            path: path.to_path_buf(),
            reason,
        }
    }

    pub(crate) fn too_large(path: &Path, max_bytes: u64) -> Self {
        Self::TooLarge {
            path: path.to_path_buf(),
            max_bytes,
        }
    }

    /// The target, already known to be taken, described by what is there.
    pub(crate) fn target_exists(path: &Path) -> Self {
        Self::TargetExists {
            path: path.to_path_buf(),
            // It can only be missing if it was removed since the refusal.
            kind: fs::symlink_metadata(path).map_or(EntryKind::File, |metadata| {
                EntryKind::of(metadata.file_type())
            }),
        }
    }
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.path().display();
        match self {
            Self::TargetExists { kind, .. } => {
                write!(f, "`{path}` already exists ({})", kind.name())
            }
            Self::Unsupported { reason, .. } => {
                write!(f, "refusing `{path}`: {}", reason.message())
            }
            Self::TooLarge { max_bytes, .. } => {
                write!(f, "`{path}` is larger than the {max_bytes} bytes allowed")
            }
            Self::NotUtf8 { valid_up_to, .. } => {
                write!(
                    f,
                    "`{path}` is not UTF-8 (valid through byte {valid_up_to})"
                )
            }
            Self::RemoveIncomplete { source, .. } => {
                write!(f, "`{path}` may be only partly removed: {source}")
            }
            Self::CommitUncertain { source, .. } => {
                write!(
                    f,
                    "`{path}` is in place, but may not survive a crash: {source}"
                )
            }
            Self::TrashUnavailable { reason, .. } => {
                write!(f, "`{path}` cannot go to the trash: {reason}")
            }
            Self::TrashNotReversible { reason, .. } => {
                write!(f, "`{path}` is gone and did not reach the trash: {reason}")
            }
            Self::TrashIncomplete { reason, .. } => {
                write!(f, "whether `{path}` reached the trash is unknown: {reason}")
            }
            Self::Rename {
                target_path,
                source,
                ..
            } => write!(
                f,
                "rename `{path}` to `{}`: {source}",
                target_path.display()
            ),
            Self::Io { action, source, .. } => write!(f, "{action} `{path}`: {source}"),
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RemoveIncomplete { source, .. }
            | Self::CommitUncertain { source, .. }
            | Self::Rename { source, .. }
            | Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// For a function that returns [`io::Result`]: the same failure under the
/// [`io::ErrorKind`] that names it, or the one the system gave.
impl From<FileError> for io::Error {
    fn from(error: FileError) -> Self {
        let kind = match &error {
            FileError::TargetExists { .. } => io::ErrorKind::AlreadyExists,
            FileError::Unsupported { reason, .. } => match reason {
                Unsupported::Directory => io::ErrorKind::IsADirectory,
                Unsupported::CrossVolume => io::ErrorKind::CrossesDevices,
                Unsupported::NoExclusiveRename => io::ErrorKind::Unsupported,
                _ => io::ErrorKind::InvalidInput,
            },
            FileError::TooLarge { .. } => io::ErrorKind::FileTooLarge,
            FileError::NotUtf8 { .. } => io::ErrorKind::InvalidData,
            FileError::RemoveIncomplete { source, .. }
            | FileError::CommitUncertain { source, .. }
            | FileError::Rename { source, .. }
            | FileError::Io { source, .. } => source.kind(),
            FileError::TrashUnavailable { .. }
            | FileError::TrashNotReversible { .. }
            | FileError::TrashIncomplete { .. } => io::ErrorKind::Other,
        };
        Self::new(kind, error)
    }
}

/// The error event of a file failure: `file` is the path, `reason` the case
/// within the code, and the rest what the variant holds.
impl From<&FileError> for ErrorBuilder {
    fn from(error: &FileError) -> Self {
        let mut builder = json_error(error.code(), &error.to_string())
            .retryable(error.retryable())
            .hint(error.hint())
            .field("file", error.path().display().to_string().into());
        if let Some(reason) = error.reason() {
            builder = builder.field("reason", reason.into());
        }
        match error {
            FileError::TargetExists { kind, .. } => {
                builder.field("target_kind", kind.name().into())
            }
            FileError::Rename { target_path, .. } => {
                builder.field("target_path", target_path.display().to_string().into())
            }
            FileError::TooLarge { max_bytes, .. } => {
                builder.field("max_bytes", (*max_bytes).into())
            }
            FileError::NotUtf8 { valid_up_to, .. } => {
                builder.field("valid_bytes", (*valid_up_to).into())
            }
            _ => builder,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn as_an_io_error_it_keeps_its_kind_its_text_and_itself() {
        let path = Path::new("a/b");
        for (error, kind) in [
            (
                FileError::io("open", path, io::ErrorKind::NotFound.into()),
                io::ErrorKind::NotFound,
            ),
            (FileError::too_large(path, 8), io::ErrorKind::FileTooLarge),
            (
                FileError::unsupported(path, Unsupported::Directory),
                io::ErrorKind::IsADirectory,
            ),
            (
                FileError::unsupported(path, Unsupported::Symlink),
                io::ErrorKind::InvalidInput,
            ),
            (FileError::target_exists(path), io::ErrorKind::AlreadyExists),
        ] {
            let (text, code) = (error.to_string(), error.code());
            let error = io::Error::from(error);
            assert_eq!(error.kind(), kind);
            assert_eq!(error.to_string(), text);
            let inner = error.get_ref().unwrap().downcast_ref::<FileError>();
            assert_eq!(inner.unwrap().code(), code);
        }
    }
}
