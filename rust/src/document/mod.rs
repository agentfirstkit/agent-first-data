//! Format-independent document values: JSON Pointer locate/set/append/unset,
//! type-directed CLI-string coercion, declared array identities, and typed serde
//! adapters, backed by pluggable JSON/CSV/TSV/TOML/YAML/dotenv/INI format readers
//! and writers, plus a read-only CommonMark block reader.
//!
//! # Features
//!
//! JSON, JSON Lines, CSV and TSV are always available. Both table formats
//! use the `csv` crate to read and write string records.
//!
//! - **toml**: Enable TOML format support (format-preserving with toml_edit)
//! - **yaml**: Enable YAML format support with CST-backed source-preserving mutation
//! - **dotenv**: Enable source-preserving dotenv format support
//! - **ini**: Enable INI Core v1 format support
//! - **markdown**: Enable the read-only CommonMark block reader
//!
//! This module never redacts values on decode/encode/save — it returns and
//! saves raw values as-is; redaction is the caller's responsibility.

mod coerce;
mod error;
mod file;
mod identity;
mod parse_error;
mod path;
mod records;
mod source;
mod traverse;
mod typed;
mod value;

mod format;

pub use coerce::{
    BareOverwrite, ValueType, coerce_toward, coerce_values_toward, guard_bare_overwrite,
    value_from_type, value_matches_type,
};
pub use error::{DocumentError, DocumentResult, ParseError};
pub use file::{
    CreateOptions, DEFAULT_MAX_BYTES, Document, DocumentFile, EditOptions, OpenOptions,
};
pub use identity::{Addressing, ArrayIdentity, check_identities, identifiers};
pub use path::{PathStep, join_path, parse_path};
pub use records::Records;
pub use traverse::{
    Located, children, get_path, get_path_ref, locate, locate_with_route, resolve_path, set_path,
    unset_path,
};
pub use typed::{from_value, to_value};
pub use value::Value;

#[cfg(feature = "skill")]
pub(crate) use format::yaml_frontmatter;
pub use format::{Format, TableFormat};
