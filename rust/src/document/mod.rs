//! Format-independent document values: JSON Pointer locate/set/append/unset,
//! type-directed CLI-string coercion, declared array identities, and typed serde
//! adapters, backed by pluggable JSON/TOML/YAML/dotenv/INI format readers
//! and writers, plus a read-only CommonMark block reader.
//!
//! # Features
//!
//! JSON support is always compiled in — `agent_first_data` already depends on
//! `serde_json` as a core dependency.
//!
//! - **toml**: Enable TOML format support (format-preserving with toml_edit)
//! - **yaml**: Enable YAML format support with CST-backed source-preserving mutation
//! - **dotenv**: Enable source-preserving dotenv format support
//! - **ini**: Enable INI Core v1 format support
//! - **markdown**: Enable the read-only CommonMark block reader
//! - **libc**: Enable nonblocking and atomic no-follow document opens on unix
//!
//! This module never redacts values on decode/encode/save — it returns and
//! saves raw values as-is; redaction is the caller's responsibility.

pub mod coerce;
pub mod error;
pub mod file;
pub mod identity;
pub mod path;
mod source;
pub mod traverse;
pub mod typed;
pub mod value;

pub mod format;

pub use coerce::{
    BareOverwrite, ScalarKind, ValueType, coerce_toward, coerce_values_toward,
    guard_bare_overwrite, scalar_kind, value_from_type, value_matches_type,
};
pub use error::{DocumentError, DocumentResult};
#[cfg(any(feature = "cli", feature = "schema-validate"))]
pub use file::read_capped_file;
pub use file::{CreateMode, CreateOptions, Document, DocumentFile, SymlinkPolicy};
pub use identity::{Addressing, ArrayIdentity, check_identities, identifiers};
pub use path::{PathStep, join_path, parse_path};
pub use traverse::{
    Located, children, get_path, get_path_ref, locate, locate_with_route, resolve_path, set_path,
    unset_path,
};
pub use typed::{from_value, to_value};
pub use value::Value;
pub(crate) use value::non_finite_spelling;

pub use format::Format;
