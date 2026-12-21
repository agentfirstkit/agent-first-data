//! Handle-based bounded UTF-8 reads and atomic no-follow policy.
use super::SymlinkPolicy;
use crate::document::{DocumentError, DocumentResult};
use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::path::Path;
use zeroize::Zeroize as _;

pub(super) fn open_read_handle(path: &Path, symlink_policy: SymlinkPolicy) -> DocumentResult<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(all(unix, feature = "libc"))]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // Opening a FIFO for reading can otherwise block before handle
        // metadata gets the chance to reject it as non-regular. O_NONBLOCK has
        // no effect on ordinary regular-file reads.
        let mut flags = libc::O_NONBLOCK;
        if symlink_policy == SymlinkPolicy::NoFollow {
            flags |= libc::O_NOFOLLOW;
        }
        options.custom_flags(flags);
    }
    #[cfg(all(unix, not(feature = "libc")))]
    {
        if symlink_policy == SymlinkPolicy::NoFollow {
            return Err(DocumentError::UnsupportedOperation {
                format: "filesystem".to_string(),
                operation: "open".to_string(),
                detail: "atomic no-follow reads require Cargo feature `libc` on unix".to_string(),
            });
        }
        // Without `O_NONBLOCK`, opening a FIFO blocks until a writer appears,
        // before handle metadata can reject it. A path check first is racy
        // but keeps the ordinary case from hanging; the handle is still
        // checked after the open.
        if let Ok(metadata) = std::fs::metadata(path)
            && !metadata.is_file()
        {
            return Err(DocumentError::IoError {
                detail: format!("`{}` is not a regular file", path.display()),
            });
        }
    }
    #[cfg(windows)]
    if symlink_policy == SymlinkPolicy::NoFollow {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(any(unix, windows)))]
    if symlink_policy == SymlinkPolicy::NoFollow {
        return Err(DocumentError::UnsupportedOperation {
            format: "filesystem".to_string(),
            operation: "open".to_string(),
            detail: "atomic no-follow reads are unavailable on this platform".to_string(),
        });
    }
    let file = options.open(path).map_err(|error| DocumentError::IoError {
        detail: format!("read `{}`: {error}", path.display()),
    })?;
    #[cfg(windows)]
    if symlink_policy == SymlinkPolicy::NoFollow {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        let metadata = file.metadata().map_err(|error| DocumentError::IoError {
            detail: format!("inspect `{}`: {error}", path.display()),
        })?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(DocumentError::IoError {
                detail: format!("`{}` is a reparse point", path.display()),
            });
        }
    }
    Ok(file)
}

#[cfg(any(feature = "cli", feature = "schema-validate"))]
pub(super) fn read_capped_source(
    file: File,
    path: &Path,
    max_bytes: u64,
) -> DocumentResult<String> {
    inspect_capped_source(&file, path, max_bytes)?;
    read_capped_contents(file, path, max_bytes)
}

pub(super) fn read_capped_source_bytes(
    file: File,
    path: &Path,
    max_bytes: u64,
) -> DocumentResult<Vec<u8>> {
    inspect_capped_source(&file, path, max_bytes)?;
    read_capped_bytes(file, path, max_bytes)
}

pub(super) fn inspect_capped_source(
    file: &File,
    path: &Path,
    max_bytes: u64,
) -> DocumentResult<()> {
    let metadata = file.metadata().map_err(|error| DocumentError::IoError {
        detail: format!("inspect `{}`: {error}", path.display()),
    })?;
    if !metadata.is_file() {
        return Err(DocumentError::IoError {
            detail: format!("`{}` is not a regular file", path.display()),
        });
    }
    if metadata.len() > max_bytes {
        return Err(DocumentError::TooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }
    Ok(())
}

#[cfg(any(feature = "cli", feature = "schema-validate", all(test, unix)))]
pub(super) fn read_capped_contents(
    file: File,
    path: &Path,
    max_bytes: u64,
) -> DocumentResult<String> {
    let bytes = read_capped_bytes(file, path, max_bytes)?;
    String::from_utf8(bytes).map_err(|error| {
        let valid_up_to = error.utf8_error().valid_up_to();
        error.into_bytes().zeroize();
        DocumentError::IoError {
            detail: format!(
                "read `{}`: document is not UTF-8 (valid through byte {valid_up_to})",
                path.display(),
            ),
        }
    })
}

pub(super) fn read_capped_bytes(
    file: File,
    path: &Path,
    max_bytes: u64,
) -> DocumentResult<Vec<u8>> {
    let read_limit = max_bytes.saturating_add(1);
    // A budget is a ceiling, not an allocation hint: small configuration files
    // must not allocate a megabyte merely because that much would be allowed.
    //
    // Bytes a failed read received are wiped before the error is reported: a
    // capped read also serves credential files.
    let mut bytes = Vec::new();
    if let Err(error) = file.take(read_limit).read_to_end(&mut bytes) {
        bytes.zeroize();
        return Err(DocumentError::IoError {
            detail: format!("read `{}`: {error}", path.display()),
        });
    }
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
        bytes.zeroize();
        return Err(DocumentError::TooLarge {
            path: path.display().to_string(),
            max_bytes,
        });
    }
    Ok(bytes)
}
