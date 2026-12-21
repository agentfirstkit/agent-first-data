//! Agent-First Data (AFDATA) output formatting and protocol templates.
//!
//! Public APIs, grouped by concern (see each item's own docs for details;
//! the full symbol list is the crate root's own rustdoc index, not repeated
//! here — it drifts out of sync with a hand-maintained count otherwise):
//! - Protocol v1 builders: [`json_result`], [`json_error`], [`json_progress`], [`json_log`]
//!   (each returns a builder; call `.build()`)
//! - Protocol reader: [`decode_protocol_event`] parses and base-validates one protocol
//!   line into a typed [`DecodedEvent`]
//! - Redaction: [`redacted_value`] / [`Redactor::value`] (JSON values), [`redact_url_secrets`] /
//!   [`Redactor::url`] (URL strings), [`redact_urls_in_text`] / [`Redactor::urls_in_text`]
//!   (explicit prose URL spans), [`redact_argv`] / [`Redactor::argv`] (command lines) —
//!   `Redactor` carries custom `secret_names`/`url_names`/`reveal_names`/`policy`;
//!   [`Redactor::value_at`] / [`Redactor::is_secret_path`] judge one selected value by
//!   its original route ([`document::PathStep`], from [`document::locate`]), so it reads
//!   exactly as it does inside the whole redacted document
//! - Output rendering: [`render`] — the single `value × format × options → String` entry point
//!   for JSON, YAML, and plain (logfmt) output
//! - Parse utilities: [`normalize_utc_offset`], [`is_valid_rfc3339_date`],
//!   [`is_valid_rfc3339_time`], [`is_valid_rfc3339`], [`is_valid_bcp47`], [`is_valid_slug`]
//! - (feature `slug`): [`slugify`] generates one path segment from text under an explicit
//!   [`SlugConfig`], portable `_slug` by default; [`validate_slug`] checks an existing value
//!   against a [`SlugValidationPolicy`]
//! - Closed-world CLI compiler: [`CliSpec`], [`CommandSpec`], [`ArgSpec`],
//!   [`Combination`], and [`OutputSpec`] generate parsing, typed
//!   [`ResolvedInvocation`] values, output plans, and help-v2 from one registry;
//!   [`CliMain`] runs a registry CLI's whole lifecycle from `main`.
//! - Established CLI utilities: [`cli_parse_output`], [`cli_parse_log_filters`]
//!   (returns [`LogFilters`]) and [`CliEmitter`] (events, raw bytes, exit code).
//! - Domain errors and validation: [`ErrorSpec`] / [`ErrorCatalog`] declare
//!   stable public errors; [`lint_value`] and the `assert_*` helpers validate
//!   deterministic field contracts, protocol events and rendered output in tests.
//! - Documents: [`document::Document`] provides source-preserving in-memory
//!   edits and typed [`document::Document::decode`]; [`document::DocumentFile`]
//!   adds capped reads, safe first creation, atomic commits, and
//!   [`document::DocumentFile::edit_and_validate`].
//! - Secrets in memory (Rust only): [`secret::SecretString`] holds a credential
//!   that cannot be printed, serialized, or compared in variable time and is
//!   wiped on drop; [`secret::serialize_exposed`] is its explicit exit into a
//!   payload. The `_secret` field-name suffix keeps the same value out of
//!   rendered output in every language.
//! - (feature `skill`): [`skill::validate_skill`] / [`skill::validate_skill_named`] — strict
//!   Agent Skills `SKILL.md` front-matter validation
//! - (feature `skill-admin`): [`skill::run_skill_admin`] — install/uninstall/status a spore's
//!   embedded Agent Skill in the standard skill folders or one explicit directory; returns a typed
//!   [`skill::SkillReport`]. With `cli`, [`skill::skill_cli_commands`] and [`skill::SkillCliRequest`] mount the
//!   standard `skill status` / `install` / `uninstall` verbs on a program's own CLI
//! - (feature `tracing`): [`afdata_tracing::AfdataLayer`] is a composable AFDATA
//!   logging layer with injectable writers and a nested-value
//!   [`afdata_tracing::StructuredLogHandle`]; [`afdata_tracing::try_init`] is
//!   the global-subscriber convenience entry point.
//!
//! The shared cross-language contract (which of these exist, under what name, in each of
//! Rust/Python/TypeScript/Go) is tracked in `spec/api-surface.json` and cross-checked by
//! `scripts/validate_api_surface.py`.

#[cfg(feature = "tracing")]
pub mod afdata_tracing;

#[cfg(feature = "stream-redirect")]
pub mod stream_redirect;

#[cfg(feature = "skill")]
pub mod skill;

/// Format-independent document values (dot-path access, typed coercion, and
/// pluggable JSON/TOML/YAML/dotenv/INI backends, plus a read-only Markdown
/// block reader).
pub mod document;

#[cfg(feature = "schema-validate")]
pub mod schema;
#[cfg(feature = "schema-validate")]
pub use schema::{Schema, SchemaRegistry, SchemaViolation};
#[cfg(feature = "cli")]
pub use schema::{run_validate_cli, validate_cli_command};

pub mod secret;

/// Reading a value from the source the caller chose — an environment variable,
/// a file, a stream, a terminal prompt — and the policy that separates a
/// printable value from a credential. Which sources a command offers is
/// declared with [`SourcedArg`]; what may be done with the result is carried by
/// the return type, [`secret::SecretString`].
#[cfg(feature = "cli")]
pub mod value_source;

mod error_catalog;

// The closed-world CLI compiler: spec types, build gates, argv resolution, and
// the help-v2 model. Nothing else in this crate may reference it — only the
// adapter below does — which `cargo build --no-default-features` proves.
#[cfg(feature = "cli")]
mod cli_spec;

// The AFDATA CLI surface: output format parsing, the emitter, and version
// payloads.
#[cfg(feature = "cli")]
mod cli;

// The one place the compiler and AFDATA meet.
#[cfg(feature = "cli")]
mod cli_afdata;

// The one atomic file installation every writer in this crate goes through.
mod atomic_file;
pub use atomic_file::{AtomicError, AtomicStep, AtomicWrite, write_atomic};
mod formatting;
mod lint;
mod lint_input;
mod output;
mod protocol;
mod redaction;
#[cfg(feature = "slug")]
mod slug;
mod slug_value;
pub use slug_value::PortableSlugRule;
mod suffix;
#[cfg(feature = "slug")]
pub use slug::{
    AllowedCharacterSet, DelimiterConflict, DotHandlingPolicy, EmptyOutputPolicy, GeneratedSlug,
    GeneratedSlugRule, SlugConfig, SlugError, SlugNormalization, SlugResult, SlugValidationPolicy,
    SlugValue, TransliterationPolicy, slugify, validate_generated_slug, validate_slug,
};
mod validation;

#[cfg(feature = "cli")]
pub use cli::{
    CliEmitter, CliEmitterError, LogFilters, build_cli_version, cli_parse_log_filters,
    cli_parse_output, cli_render_version,
};
#[cfg(feature = "cli")]
pub use cli_afdata::{
    CliHandler, CliMain, CliStop, PreparedCli, ProcessEmitter, build_afdata_cli, cli_error_event,
    cli_help_event, cli_invocation_invalid_event, cli_output_setup_failed_event,
    cli_output_write_failed_event, cli_version_event, render_cli_reference, run_with_plan,
};
#[cfg(feature = "cli")]
pub use cli_spec::{
    ArgGroup, ArgSpec, ArgSyntax, ArgValueType, BoundCliSpec, BoundInvocation, BoundOutcome,
    BuiltCliSpec, CliError, CliErrorRule, CliHelpV2, CliOutcome, CliShape, CliSpec, CliSpecError,
    CliValue, Combination, CommandSpec, ExitCodeSpec, FixedValue, InvocationReadError,
    InvocationReadProblem, Occurrence, OutputLifecycle, OutputPlan, OutputSpec, ResolvedDocs,
    ResolvedHelp, ResolvedInvocation, ResolvedVersion, SourceBinding, SourceChannel, SourceError,
    SourcedArg, SyntheticInvocation, ValueSource,
};
pub use error_catalog::{ErrorCatalog, ErrorCatalogError, ErrorSpec};
pub use formatting::render;
pub use lint::{
    LintFinding, LintOptions, RedactionCanaryError, assert_no_lint_findings,
    assert_redaction_canary_absent, assert_strict_event, lint_field_value, lint_value,
};
pub use output::OutputFormat;
#[cfg(feature = "cli")]
pub use output::OutputTo;
pub use protocol::{
    BuildError, DecodedError, DecodedEvent, DecodedLog, DecodedProgress, DecodedResult,
    ErrorBuilder, Event, EventDecodeError, LogBuilder, LogLevel, ProgressBuilder,
    ProtocolViolation, ResultBuilder, build_cli_error, decode_protocol_event, json_error, json_log,
    json_progress, json_result, validate_protocol_event, validate_protocol_stream,
};
pub use redaction::{
    OutputOptions, PlainStyle, RedactionPolicy, Redactor, redact_argv, redact_url_secrets,
    redact_urls_in_text, redacted_value,
};
pub use validation::{
    is_valid_bcp47, is_valid_rfc3339, is_valid_rfc3339_date, is_valid_rfc3339_time, is_valid_slug,
    normalize_utc_offset,
};

#[cfg(test)]
pub(crate) use formatting::{extract_currency_code, format_bytes_human, format_with_commas};

#[cfg(test)]
mod tests;
