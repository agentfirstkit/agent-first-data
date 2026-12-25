//! File-backed document reads, validation, and atomic commits.

#[cfg(test)]
mod tests;
mod write;

use write::{write_atomic, write_atomic_create};

#[cfg(test)]
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(test)]
use super::Value;
pub use super::source::Document;
use super::{DocumentError, DocumentResult, Format};
use crate::atomic_file::replaceable_file;
use crate::file::{ExistingTarget, FileError, SymlinkPolicy};
use crate::open_file::read_capped_file_bytes;

/// Options for a safe first commit with [`DocumentFile::create_atomic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreateOptions {
    existing_target: ExistingTarget,
    unix_mode: Option<u32>,
}

impl CreateOptions {
    /// Create with no-clobber semantics and unix mode `0o600` for a new file.
    ///
    /// Replacing an existing target preserves that target's mode unless
    /// `unix_mode` asks for a specific one.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            existing_target: ExistingTarget::Refuse,
            unix_mode: None,
        }
    }

    /// Set the target's unix permission bits.
    ///
    /// The value must contain only the low `0o777` permission bits. Setting it
    /// also applies the mode when replacing an existing file, which otherwise
    /// keeps its own. Unix only, as [`AtomicWrite::unix_mode`] is.
    ///
    /// [`AtomicWrite::unix_mode`]: crate::file::AtomicWrite::unix_mode
    #[cfg(unix)]
    #[must_use]
    pub const fn unix_mode(mut self, unix_mode: u32) -> Self {
        self.unix_mode = Some(unix_mode);
        self
    }

    /// What to do when the target already exists; by default, fail with
    /// [`FileError::TargetExists`].
    #[must_use]
    pub const fn existing_target(mut self, existing_target: ExistingTarget) -> Self {
        self.existing_target = existing_target;
        self
    }

    /// The mode to apply, given whether the target already exists.
    const fn effective_unix_mode(&self, target_exists: bool) -> Option<u32> {
        match self.unix_mode {
            Some(mode) => Some(mode),
            // Replacing must not silently re-permission a file the caller did
            // not ask about: `save()` preserves the original, and a second
            // write path with the opposite rule would quietly widen a 0600
            // secrets file to the create default, or narrow a shared one.
            None if target_exists => None,
            None => Some(0o600),
        }
    }
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self::new()
    }
}

/// The most [`DocumentFile::open`] reads unless
/// [`OpenOptions::max_bytes`] says otherwise.
pub const DEFAULT_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// How [`DocumentFile::open`] reads a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenOptions {
    format: Option<Format>,
    max_bytes: u64,
    symlinks: SymlinkPolicy,
}

impl OpenOptions {
    /// The format the file's extension names, at most [`DEFAULT_MAX_BYTES`],
    /// symbolic links followed.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            format: None,
            max_bytes: DEFAULT_MAX_BYTES,
            symlinks: SymlinkPolicy::Follow,
        }
    }

    /// Read the file as `format`, whatever its extension says.
    #[must_use]
    pub const fn format(mut self, format: Format) -> Self {
        self.format = Some(format);
        self
    }

    /// Refuse a file larger than `max_bytes`.
    #[must_use]
    pub const fn max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Whether the final path component may be a symbolic link.
    #[must_use]
    pub const fn symlinks(mut self, policy: SymlinkPolicy) -> Self {
        self.symlinks = policy;
        self
    }
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self::new()
    }
}

/// How [`DocumentFile::edit`] installs the edited file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditOptions {
    unix_mode: Option<u32>,
}

impl EditOptions {
    /// Keep the file's own permissions.
    #[must_use]
    pub const fn new() -> Self {
        Self { unix_mode: None }
    }

    /// Install the file with these unix permission bits instead of its own.
    ///
    /// The value must contain only the low `0o777` permission bits. Unix only,
    /// as [`AtomicWrite::unix_mode`] is.
    ///
    /// [`AtomicWrite::unix_mode`]: crate::file::AtomicWrite::unix_mode
    #[cfg(unix)]
    #[must_use]
    pub const fn unix_mode(mut self, unix_mode: u32) -> Self {
        self.unix_mode = Some(unix_mode);
        self
    }
}

/// A file-backed [`Document`]: the in-memory document plus the path it was
/// read from.
///
/// All reads and source-preserving edits come from [`Document`] through
/// [`std::ops::Deref`]/[`std::ops::DerefMut`]; `DocumentFile` adds only the file
/// boundary — reading on [`open`](DocumentFile::open) and an atomic,
/// symlink-guarded commit on [`save`](DocumentFile::save) /
/// [`edit`](DocumentFile::edit).
#[derive(Debug, Clone)]
pub struct DocumentFile {
    doc: Document,
    path: PathBuf,
}

impl DocumentFile {
    /// Open and parse `path`.
    ///
    /// The format is the one `options` states, otherwise the one the file
    /// extension names (see [`Format::for_path`]). Reading is always allowed —
    /// this does not run the mutation guard.
    ///
    /// Only a regular file is read, and never more than the options' byte
    /// limit. The file is opened exactly once; both metadata and contents come
    /// from that same handle, so replacing or growing the path cannot bypass
    /// the limit.
    ///
    /// Unix opens with `O_NONBLOCK`, so a special file such as a FIFO cannot
    /// block before metadata rejects it.
    pub fn open(path: impl AsRef<Path>, options: OpenOptions) -> DocumentResult<DocumentFile> {
        let path = path.as_ref().to_path_buf();
        // The file first: a name that leads nowhere has no format to ask about.
        let bytes = read_capped_file_bytes(&path, options.max_bytes, options.symlinks)?;
        let format = resolve_format(&path, options.format)?;
        let doc =
            Document::from_bytes(bytes, format, &path.display().to_string()).map_err(|error| {
                match error {
                    DocumentError::NotUtf8 { valid_up_to, .. } => FileError::NotUtf8 {
                        path: path.clone(),
                        valid_up_to,
                    }
                    .into(),
                    other => other,
                }
            })?;
        Ok(DocumentFile { doc, path })
    }

    /// Safely create and commit a new file-backed document.
    ///
    /// The document must already have passed a supported parser through
    /// [`Document::parse`]. Its source is parsed once more before any write,
    /// then written to a private same-directory temporary file, fsynced, and
    /// atomically installed. The default [`CreateOptions`] never replaces an
    /// existing path; replacement must be explicitly requested.
    ///
    /// The document's format must match what the path resolves to, so a commit
    /// cannot produce a file [`open`](DocumentFile::open) would then reject.
    pub fn create_atomic(
        path: impl AsRef<Path>,
        document: Document,
        options: CreateOptions,
    ) -> DocumentResult<DocumentFile> {
        let path = path.as_ref().to_path_buf();
        document.ensure_writable("create")?;
        // Resolving the path's own format is what `open` does; disagreeing here
        // would install a document that only this call can read back.
        let path_format = resolve_format(&path, None)?;
        if path_format != document.format() {
            return Err(DocumentError::unsupported(
                document.format().cli_name(),
                "create",
                format!(
                    "path resolves to {}, so the created file could not be reopened",
                    path_format.name()
                ),
            ));
        }
        document.validate_round_trip()?;
        ensure_unix_mode(options.unix_mode)?;
        write_atomic_create(&path, document.source().as_bytes(), options)?;
        Ok(DocumentFile {
            doc: document,
            path,
        })
    }

    /// The file path this document was opened from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Preflight-check that this document format is writable and this file is
    /// safe to mutate — not a symlink, and on unix not hardlinked — without
    /// performing any write.
    ///
    /// [`save`](DocumentFile::save) runs this same guard before it writes, so
    /// calling it directly is only useful to front-run a *separate* side effect
    /// with the same guarantee — e.g. a CLI reading a secret from stdin for a
    /// `set` should refuse an unsafe target before consuming that input.
    pub fn ensure_mutable(&self, operation: &str) -> DocumentResult<()> {
        self.doc.ensure_writable(operation)?;
        replaceable_file(&self.path)?;
        Ok(())
    }
}

impl DocumentFile {
    /// Edit, check and commit the document in one step.
    ///
    /// `edit` works on a copy. `check` then judges the edited copy, and what it
    /// returns is returned here: [`Document::decode`] for a typed model,
    /// [`Document::decode_against`] for one a schema accepts, or
    /// `|_| Ok(())` when there is nothing to check.
    ///
    /// A failed edit, a failed check, and every pre-install write failure leave
    /// both this handle and the file in their original state. No partial file
    /// is observable. If the final parent directory fsync fails after the
    /// rename, a complete new file may already be installed even though
    /// durability could not be confirmed; reopen the file after that error.
    pub fn edit<T>(
        &mut self,
        options: EditOptions,
        edit: impl FnOnce(&mut Document) -> DocumentResult<()>,
        check: impl FnOnce(&Document) -> DocumentResult<T>,
    ) -> DocumentResult<T> {
        let mut draft = self.doc.clone();
        edit(&mut draft)?;
        let checked = check(&draft)?;
        self.install(&draft, options)?;
        self.doc = draft;
        Ok(checked)
    }

    /// Persist the document — every edit staged since [`open`](DocumentFile::open)
    /// — to its path in a single atomic write.
    ///
    /// The mutation verbs (`set`/`unset`/`add`) stage their
    /// source-preserving edit in memory and do **not** touch disk; this is the
    /// one commit point. That lets a caller apply several edits and inspect the
    /// result via [`value`](Document::value) (e.g. deserialize-and-validate)
    /// before any bytes are written. The complete edit set is installed together.
    ///
    /// Saves are last-writer-wins: if two handles edit the same file, the later
    /// save replaces the earlier one. Callers must serialize concurrent edits
    /// themselves; saving does not compare the file to the handle's original
    /// snapshot.
    pub fn save(&self) -> DocumentResult<()> {
        self.install(&self.doc, EditOptions::new())
    }

    fn install(&self, document: &Document, options: EditOptions) -> DocumentResult<()> {
        document.ensure_writable("save")?;
        document.validate_round_trip()?;
        ensure_unix_mode(options.unix_mode)?;
        write_atomic(&self.path, document.source().as_bytes(), options.unix_mode)?;
        Ok(())
    }
}

impl std::ops::Deref for DocumentFile {
    type Target = Document;

    fn deref(&self) -> &Document {
        &self.doc
    }
}

impl std::ops::DerefMut for DocumentFile {
    fn deref_mut(&mut self) -> &mut Document {
        &mut self.doc
    }
}

fn resolve_format(path: &Path, format_override: Option<Format>) -> DocumentResult<Format> {
    format_override.map_or_else(|| Format::for_path(path), Ok)
}

fn ensure_unix_mode(unix_mode: Option<u32>) -> DocumentResult<()> {
    crate::atomic_file::validate_unix_mode(unix_mode).map_err(|error| {
        DocumentError::InvalidArgument {
            detail: error.to_string(),
        }
    })
}
