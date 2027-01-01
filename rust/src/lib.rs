//! Agent-First Data (AFDATA) output formatting and protocol templates.
//!
//! The crate root holds what every program shares, whatever features it has:
//! protocol events, redaction, rendering and format validation.
//! Each larger concern is a module of its own.
//! - Protocol v1 builders: [`json_result`], [`json_error`], [`json_data`], [`json_progress`],
//!   [`json_log`] (each returns a builder; call `.build()`)
//! - Protocol reader: [`decode_protocol_event`] parses and base-validates one protocol
//!   line into a typed [`DecodedEvent`]
//! - Redaction: [`redacted_value`] / [`Redactor::value`] (JSON values), [`redact_url_secrets`] /
//!   [`Redactor::url`] (URL strings), [`redact_urls_in_text`] / [`Redactor::urls_in_text`]
//!   (explicit prose URL spans), [`redact_argv`] / [`Redactor::argv`] (command lines) —
//!   [`Names`] says what a caller knows about names it did not choose, for `Redactor`
//!   and for [`lint::LintOptions`] alike; [`Redactor::value_at`] / [`Redactor::is_secret_path`] judge one selected value by
//!   its original route ([`document::PathStep`], from [`document::locate`]), so it reads
//!   exactly as it does inside the whole redacted document
//! - Output rendering: [`render`] — the single `value × format × redactor → String` entry point
//!   for JSON, YAML, and plain (one line of `path=value` pairs) output
//! - Parse utilities: [`normalize_utc_offset`], [`is_valid_rfc3339_date`],
//!   [`is_valid_rfc3339_time`], [`is_valid_rfc3339`], [`is_valid_bcp47`], [`is_valid_slug`]
//! - [`lint`]: [`lint::lint_value`] and the `assert_*` helpers hold a value to what
//!   its field names declare. Lint, protocol and schema checks all report [`Violation`]s.
//! - [`slug`] (feature `slug`): [`slug::slugify`] generates one path segment from text
//!   under an explicit [`slug::SlugConfig`], portable `_slug` by default;
//!   [`slug::validate_slug`] checks an existing value against a
//!   [`slug::SlugValidationPolicy`]
//! - [`cli`] (feature `cli`): [`cli::CliSpec`], [`cli::CommandSpec`], [`cli::ArgSpec`],
//!   [`cli::Combination`], and [`cli::OutputSpec`] generate parsing, typed
//!   [`cli::ResolvedInvocation`] values, output plans, and help-v4 from one registry;
//!   [`cli::CliMain`] runs a registry CLI's whole lifecycle from `main`, and
//!   [`cli::CliEmitter`] writes events, raw bytes and the exit code.
//! - [`schema`] (feature `schema-validate`): offline JSON Schema validation.
//! - Documents: [`document::Document`] provides source-preserving in-memory
//!   edits and typed [`document::Document::decode`]; [`document::DocumentFile`]
//!   adds capped reads, safe first creation, and atomic commits checked by the
//!   caller's own model ([`document::DocumentFile::edit`]).
//! - Files: [`file::write_atomic`] and [`file::AtomicWrite`] install a whole file, and
//!   [`text::TextFile`] replaces exact text held to a stated count. Every
//!   failure to read or change a file, here and below, is a [`file::FileError`].
//! - [`file`] (feature `file`): [`file::copy`], [`file::rename`], [`file::remove`] and
//!   [`file::trash`] change only a location that a [`file::Guard`] has checked, and refuse an
//!   existing target unless told to replace it ([`file::ExistingTarget`]).
//! - Secrets in memory (Rust only): [`secret::SecretString`] holds a credential
//!   that cannot be printed, serialized, or compared in variable time and is
//!   wiped on drop; [`secret::serialize_exposed`] is its explicit exit into a
//!   payload. The `_secret` field-name suffix keeps the same value out of
//!   rendered output in every language.
//! - (feature `skill`): [`skill::validate_skill`] / [`skill::validate_skill_named`] —
//!   Agent Skills `SKILL.md` front-matter validation, reported as [`Violation`]s
//! - (feature `skill-admin`): [`skill::run_skill_admin`] — install/uninstall/status a spore's
//!   embedded Agent Skill in the standard skill folders or one explicit directory; returns a typed
//!   [`skill::SkillReport`]. With `cli`, [`skill::skill_cli_commands`] and [`skill::SkillCliRequest`] mount the
//!   standard `skill status` / `install` / `uninstall` verbs on a program's own CLI
//! - (feature `tracing`): [`tracing::AfdataLayer`] is a composable AFDATA
//!   logging layer with injectable writers and a nested-value
//!   [`tracing::StructuredLogHandle`]; [`tracing::try_init`] is
//!   the global-subscriber convenience entry point.
//!
//! The shared cross-language contract (which of these exist, under what name, in each of
//! Rust/Python/TypeScript/Go) is tracked in `spec/api-surface.json` and cross-checked by
//! `scripts/validate_api_surface.py`.

#[cfg(feature = "tracing")]
pub mod tracing;

#[cfg(feature = "stream-redirect")]
pub mod stream_redirect;

#[cfg(feature = "skill")]
pub mod skill;

/// Format-independent document values (JSON Pointer access, typed coercion, and
/// pluggable JSON/TOML/YAML/dotenv/INI backends, plus a read-only Markdown
/// block reader).
pub mod document;

#[cfg(feature = "schema-validate")]
pub mod schema;

pub mod secret;

#[cfg(feature = "cli")]
mod value_source;

// The closed-world CLI compiler: spec types, build gates, argv resolution, and
// the help-v4 model. Nothing else in this crate may reference it — only the
// adapter below does — which `cargo build --no-default-features` proves.
#[cfg(feature = "cli")]
mod cli_spec;

#[cfg(feature = "cli")]
pub mod cli;

// The one place the compiler and AFDATA meet.
#[cfg(feature = "cli")]
mod cli_afdata;

mod open_file;

pub mod file;

pub mod text;

// The one atomic file installation every writer in this crate goes through.
mod atomic_file;
mod formatting;
pub mod lint;
mod lint_input;
mod names;
mod output;
mod protocol;
mod redaction;
#[cfg(feature = "slug")]
pub mod slug;
mod slug_value;
mod suffix;
mod validation;
mod violation;

pub use formatting::render;
pub use names::Names;
pub use output::OutputFormat;
pub use protocol::{
    DecodedData, DecodedError, DecodedEvent, DecodedLog, DecodedProgress, DecodedResult,
    ErrorBuilder, Event, EventBuilder, EventDecodeError, LogLevel, build_cli_error,
    decode_protocol_envelope, decode_protocol_event, json_data, json_error, json_log,
    json_progress, json_result, validate_protocol_event, validate_protocol_stream,
};
pub use redaction::{
    Redactor, redact_argv, redact_url_secrets, redact_urls_in_text, redacted_value,
};
pub use validation::{
    is_valid_bcp47, is_valid_rfc3339, is_valid_rfc3339_date, is_valid_rfc3339_time, is_valid_slug,
    normalize_utc_offset,
};
pub use violation::Violation;

#[cfg(test)]
mod tests;

// The guide is compiled and run with the documentation tests.
#[cfg(all(doctest, feature = "file", feature = "slug", feature = "tracing"))]
#[doc = include_str!("../README.md")]
struct Guide;
