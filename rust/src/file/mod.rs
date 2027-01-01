//! Reading, writing, copying, renaming, removing and trashing files without
//! surprises.
//!
//! The usual tools and `std::fs` do different things depending on what happens
//! to be at the target: a copy lands inside an existing directory, a rename
//! covers an existing file or an empty directory, an empty path component turns
//! a cleanup of one entry into a cleanup of its parent. Each operation here says
//! what it will do, and fails if that is not what would happen.
//!
//! - A target is the final path. Nothing is ever placed inside it, and its
//!   parent must exist.
//! - An existing target is refused unless the caller passes
//!   [`ExistingTarget::Replace`], which replaces
//!   one regular file.
//! - A location that is changed or cleared is a `CheckedPath`, which only a
//!   `Guard` makes.
//! - `copy` and `rename` state a change from one situation to another and
//!   fail if repeated. `remove` and `trash` state an outcome, so an entry
//!   that is already gone is a success with `changed` false.
//!
//! [`read_capped_file`] reads one regular file up to a limit, and
//! [`write_atomic`] and [`AtomicWrite`] install a whole one, so that a crash
//! never exposes half of it.
//!
//! `copy`, `rename`, `remove`, `trash` and `Guard` need the feature `file`; the
//! rest is always here. [`FileError`] is the one error of everything in this
//! crate that touches a file, text files and document files included.

#[cfg(feature = "file")]
mod copy;
mod error;
#[cfg(feature = "file")]
mod guard;
#[cfg(feature = "file")]
mod operations;
#[cfg(feature = "file")]
mod rename;
#[cfg(feature = "file")]
mod trash;

pub use crate::atomic_file::{AtomicWrite, ExistingTarget, write_atomic};
pub use crate::open_file::{SymlinkPolicy, read_capped_file};
#[cfg(feature = "file")]
pub use copy::{CopyOptions, copy, copy_verified};
pub(crate) use error::INPUT_NOT_UTF8;
pub use error::{EntryKind, FileError, Unsupported};
#[cfg(feature = "cli")]
pub(crate) use error::{INPUT_TOO_LARGE, io_reason};
#[cfg(feature = "file")]
pub use guard::{CheckedPath, Containment, Guard, GuardError};
#[cfg(feature = "file")]
pub use operations::{Cleared, Placed, remove};
#[cfg(feature = "file")]
pub use rename::{rename, rename_preserving_source_mode};
#[cfg(feature = "file")]
pub use trash::trash;
