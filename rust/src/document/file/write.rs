//! Atomic replacement or creation of document files.
use super::CreateOptions;
use crate::atomic_file::{replaceable, replaceable_file};
use crate::file::{AtomicWrite, ExistingTarget, FileError};
use std::path::Path;

/// Write `bytes` over the file at `path`, keeping its permissions unless
/// `unix_mode` replaces them.
pub(super) fn write_atomic(
    path: &Path,
    bytes: &[u8],
    unix_mode: Option<u32>,
) -> Result<(), FileError> {
    AtomicWrite::new(bytes)
        .with_target_metadata(Some(replaceable_file(path)?))
        .with_unix_mode(unix_mode)
        .write(path)
}

pub(super) fn write_atomic_create(
    path: &Path,
    bytes: &[u8],
    options: CreateOptions,
) -> Result<(), FileError> {
    // A refusing write never looks at the target: the installation judges it.
    let replaced = match options.existing_target {
        ExistingTarget::Refuse => None,
        ExistingTarget::Replace => replaceable(path)?,
    };
    // A replace with no explicit mode keeps the target's own permissions,
    // exactly as `save()` does; only a first creation falls back to 0o600.
    let unix_mode = options.effective_unix_mode(replaced.is_some());
    AtomicWrite::new(bytes)
        .with_target_metadata(replaced)
        .with_unix_mode(unix_mode)
        .existing_target(options.existing_target)
        .write(path)
}
