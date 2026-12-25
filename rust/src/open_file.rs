//! Opening and reading a file without trusting what is at its name.
//!
//! What is read is judged through its handle, not its path, so what was judged
//! is what is read. Every read has a limit: a path the caller was given can lead
//! to a file of any size.

use crate::file::{EntryKind, FileError, Unsupported};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read as _, Result};
use std::path::Path;
use zeroize::Zeroize as _;

/// Whether a capped file read may follow a symbolic link.
///
/// [`NoFollow`](SymlinkPolicy::NoFollow) is implemented with the operating
/// system's atomic `O_NOFOLLOW` open on unix. Windows opens the final component
/// itself and rejects reparse points by inspecting that handle. Other platforms
/// answer with an error of the kind [`Unsupported`](std::io::ErrorKind::Unsupported)
/// rather than pretending a check-before-open sequence provides the same
/// guarantee.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SymlinkPolicy {
    /// Follow a symbolic link in the same way as [`std::fs::File::open`].
    #[default]
    Follow,
    /// Refuse a symbolic-link final path component atomically.
    NoFollow,
}

/// Read one regular file whole, as UTF-8, up to `max_bytes`.
pub fn read_capped_file(
    path: &Path,
    max_bytes: u64,
    symlinks: SymlinkPolicy,
) -> std::result::Result<String, FileError> {
    String::from_utf8(read_capped_file_bytes(path, max_bytes, symlinks)?).map_err(|error| {
        let valid_up_to = error.utf8_error().valid_up_to();
        error.into_bytes().zeroize();
        FileError::NotUtf8 {
            path: path.to_path_buf(),
            valid_up_to,
        }
    })
}

/// Read one regular file whole, up to `max_bytes`.
pub(crate) fn read_capped_file_bytes(
    path: &Path,
    max_bytes: u64,
    symlinks: SymlinkPolicy,
) -> std::result::Result<Vec<u8>, FileError> {
    let (file, metadata) = open_regular(path, symlinks)?;
    if metadata.len() > max_bytes {
        return Err(FileError::too_large(path, max_bytes));
    }
    read_capped(file, path, max_bytes)
}

/// Read an open file to its end. It may have grown since it was judged.
///
/// Bytes a failed read received are wiped before the error is reported: the
/// same read serves credential files.
fn read_capped(file: File, path: &Path, max_bytes: u64) -> std::result::Result<Vec<u8>, FileError> {
    // The limit is a ceiling, not an allocation hint: a small file must not
    // take a megabyte merely because that much would be allowed.
    let mut bytes = Vec::new();
    if let Err(error) = file
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
    {
        bytes.zeroize();
        return Err(FileError::io("read", path, error));
    }
    if bytes.len() as u64 > max_bytes {
        bytes.zeroize();
        return Err(FileError::too_large(path, max_bytes));
    }
    Ok(bytes)
}

/// Open a regular file and say what its handle is.
pub(crate) fn open_regular(
    path: &Path,
    symlinks: SymlinkPolicy,
) -> std::result::Result<(File, Metadata), FileError> {
    let opened = match symlinks {
        SymlinkPolicy::Follow => open(path),
        SymlinkPolicy::NoFollow => open_no_follow(path),
    };
    let refused = |reason| Err(FileError::unsupported(path, reason));
    let file = match opened {
        Ok(file) => file,
        // Each system has its own error for a link that must not be followed.
        Err(_) if symlinks == SymlinkPolicy::NoFollow && path.is_symlink() => {
            return refused(Unsupported::Symlink);
        }
        // Windows does not open a directory at all.
        Err(_) if cfg!(windows) && path.is_dir() => return refused(Unsupported::Directory),
        Err(error) => return Err(FileError::io("open", path, error)),
    };
    let metadata = file
        .metadata()
        .map_err(|error| FileError::io("inspect", path, error))?;
    match EntryKind::of(metadata.file_type()) {
        EntryKind::File => Ok((file, metadata)),
        EntryKind::Directory => refused(Unsupported::Directory),
        EntryKind::Symlink => refused(Unsupported::Symlink),
        EntryKind::Special => refused(Unsupported::SpecialFile),
    }
}

/// Open what `path` leads to, following a symbolic link.
fn open(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // Opening a FIFO for reading can otherwise block before handle
        // metadata gets the chance to reject it as non-regular. O_NONBLOCK has
        // no effect on ordinary regular-file reads.
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

/// Open the entry at `path` itself, refusing a symbolic link in the same step.
#[cfg(unix)]
fn open_no_follow(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(windows)]
fn open_no_follow(path: &Path) -> Result<File> {
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "it is a reparse point",
        ));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_no_follow(_path: &Path) -> Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic no-follow reads are unavailable on this platform",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_read_uses_the_open_handle_when_the_path_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, "original").unwrap();
        let (file, _) = open_regular(&path, SymlinkPolicy::Follow).unwrap();

        std::fs::rename(&path, dir.path().join("moved.json")).unwrap();
        std::fs::write(&path, "replacement").unwrap();

        assert_eq!(read_capped(file, &path, 64).unwrap(), b"original");
    }

    #[test]
    fn a_read_holds_a_file_that_grew_after_it_was_judged_to_the_limit() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, "{}").unwrap();
        let (file, metadata) = open_regular(&path, SymlinkPolicy::Follow).unwrap();
        assert_eq!(metadata.len(), 2);

        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"123")
            .unwrap();

        let error = read_capped(file, &path, 4).unwrap_err();
        assert!(matches!(error, FileError::TooLarge { max_bytes: 4, .. }));
    }
}
