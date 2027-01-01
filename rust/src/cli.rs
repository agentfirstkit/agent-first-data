//! Everything a command-line program needs: the closed-world registry and its
//! typed invocation, the lifecycle from `main`, and the emitter that writes
//! events, raw bytes and the exit code.

pub use crate::cli_afdata::{
    CliHandler, CliMain, CliStop, PreparedCli, ProcessEmitter, build_afdata_cli, cli_error_event,
    cli_help_event, cli_invocation_invalid_event, cli_output_setup_failed_event,
    cli_output_write_failed_event, cli_version_event, render_cli_reference, run_with_plan,
};
pub use crate::cli_spec::{
    ArgGroup, ArgSpec, ArgSyntax, ArgValueType, BoundCliSpec, BoundInvocation, BoundOutcome,
    BuiltCliSpec, CLI_HELP_SCHEMA, CLI_SPEC_SCHEMA, CliError, CliErrorRule, CliHelp, CliOutcome,
    CliShape, CliSpec, CliSpecError, CliValue, Combination, CommandSpec, FixedValue,
    InvocationReadError, InvocationReadProblem, Occurrence, OutputPlan, OutputSpec, ResolvedDocs,
    ResolvedHelp, ResolvedInvocation, ResolvedVersion, SourceBinding, SourceChannel, SourcedArg,
    SyntheticInvocation, ValueSource,
};
pub use crate::output::OutputTo;
pub use crate::value_source::SourceError;

use crate::output::OutputFormat;
use crate::protocol::{
    Event, LogLevel, json_data, json_error, json_log, json_progress, json_result,
    validate_protocol_event,
};
use crate::redaction::Redactor;
use crate::violation::Violation;
use serde_json::Value;

// ═══════════════════════════════════════════
// Public API: CLI Helpers
// ═══════════════════════════════════════════

/// Parsed and normalized log filters (trimmed, lowercased, deduplicated).
///
/// Normalization is ASCII-only in every SDK: entries are trimmed of ASCII
/// whitespace (space, tab, LF, FF, CR) and only ASCII letters are lowercased.
/// Event names are identifiers, and Unicode case mapping and whitespace sets
/// differ between runtimes, so a filter must not select different events
/// depending on which SDK parsed it.
///
/// Semantics (a stable contract):
/// - An **empty** set emits no logs (filtering is opt-in, not opt-out).
/// - The single wildcard word `"all"` emits every log. (`"*"` is not special —
///   there is one wildcard spelling, not two.)
/// - Otherwise a log is emitted iff its lowercased event name **starts with**
///   any filter string (prefix match).
///
/// Consequence to know: a mistyped filter simply matches nothing, so it
/// silently emits no output — that is the documented behavior, not a bug.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFilters(Vec<String>);

impl LogFilters {
    /// Create a new LogFilters from filter strings. Entries are trimmed
    /// (ASCII whitespace), lowercased (ASCII letters), and de-duplicated; empty
    /// entries are dropped. The set is immutable afterwards.
    pub fn new<I, S>(filters: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out: Vec<String> = Vec::new();
        for entry in filters {
            let s = entry.as_ref().trim_ascii().to_ascii_lowercase();
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        }
        Self(out)
    }

    /// Check if an event should be logged based on these filters.
    ///
    /// Returns `false` if empty (no logs). Returns `true` if the set contains
    /// the wildcard word `"all"`. Otherwise returns `true` iff the lowercased
    /// event name starts with any filter (prefix match).
    pub fn enabled(&self, event: &str) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let event_lower = event.to_ascii_lowercase();
        if self.0.contains(&"all".to_string()) {
            return true;
        }
        self.0.iter().any(|filter| event_lower.starts_with(filter))
    }

    /// Check if this filter set is empty (no filters configured).
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Access the underlying filter strings as a slice.
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

/// Error returned by [`CliEmitter`].
#[derive(Debug)]
pub enum CliEmitterError {
    /// The event breaks a protocol rule: its own shape, or its place in the
    /// stream (`stream_non_terminal_after_terminal`,
    /// `stream_duplicate_terminal`). Nothing was written.
    Validation(Violation),
    /// Writing the event to the underlying writer failed.
    Write(std::io::Error),
}

impl std::fmt::Display for CliEmitterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(v) => write!(f, "{v}"),
            Self::Write(err) => write!(f, "failed to write CLI event: {err}"),
        }
    }
}

impl CliEmitterError {
    /// Return the underlying writer error, when event emission failed during I/O.
    pub const fn io_error(&self) -> Option<&std::io::Error> {
        match self {
            Self::Write(err) => Some(err),
            Self::Validation(_) => None,
        }
    }

    /// Return the underlying writer error kind, when available.
    pub fn io_error_kind(&self) -> Option<std::io::ErrorKind> {
        self.io_error().map(std::io::Error::kind)
    }
}

impl std::error::Error for CliEmitterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Validation(violation) => Some(violation),
            Self::Write(err) => Some(err),
        }
    }
}

impl From<std::io::Error> for CliEmitterError {
    fn from(err: std::io::Error) -> Self {
        Self::Write(err)
    }
}

impl From<Violation> for CliEmitterError {
    fn from(violation: Violation) -> Self {
        Self::Validation(violation)
    }
}

/// Stateful emitter for structured CLI executions.
///
/// Every command emits the same stream — any number of `log`, `progress` and
/// `data`, then one `result` or `error` — and an emitter says where it goes
/// ([`OutputTo`] selects, see the spec's CLI Event Framing):
///
/// - [`CliEmitter::split`] — what the caller asked for (`data`, `result` and
///   raw bytes) goes to the output writer, everything said about the run
///   (`error`, `progress`, `log`) to the diagnostic writer. A shell capture or
///   pipe then never mistakes a failure for output. Order holds within each
///   writer, not between them.
/// - [`CliEmitter::merged`] — every event goes to the one writer, for a reader
///   that needs the order of everything and branches on `kind`.
///
/// [`CliEmitter::from_output_to`] and [`CliEmitter::from_plan`] build either
/// wired to the process streams;
/// [`with_redactor`](Self::with_redactor) sets how events are redacted.
///
/// Emitting after a terminal event or emitting a second terminal event is an
/// error. An `error`, `progress` or `log` event whose reader has gone is
/// dropped: nobody is there to be told, and that changes neither the output nor
/// the outcome. Every other failed write is returned *and* remembered, so
/// whoever owns the process exit can settle it once with
/// [`exit_code`](Self::exit_code): a closed reader of the output is success, any
/// other failure is exit 1 with `output_write_failed` on the diagnostic stream.
/// A failed output write ends all writing; a failed diagnostic write ends only
/// the diagnostics.
pub struct CliEmitter<W: std::io::Write> {
    writer: W,
    diagnostic: Option<Box<dyn std::io::Write>>,
    write_failure_diagnostic: Option<Box<dyn std::io::Write>>,
    format: OutputFormat,
    redactor: Redactor,
    terminal_emitted: bool,
    error_emitted: bool,
    output_failure: Option<std::io::ErrorKind>,
    diagnostic_failure: Option<std::io::ErrorKind>,
    failure_reported: bool,
}

impl<W: std::io::Write> CliEmitter<W> {
    /// Every event, including `error`, goes to `writer`, in the order emitted.
    pub fn merged(writer: W, format: OutputFormat) -> Self {
        Self {
            writer,
            diagnostic: None,
            write_failure_diagnostic: None,
            format,
            redactor: Redactor::new(),
            terminal_emitted: false,
            error_emitted: false,
            output_failure: None,
            diagnostic_failure: None,
            failure_reported: false,
        }
    }

    /// `data`, `result` and raw bytes go to `output`; `error`, `progress` and
    /// `log` go to `diagnostic`.
    pub fn split(
        output: W,
        diagnostic: impl std::io::Write + 'static,
        format: OutputFormat,
    ) -> Self {
        let mut emitter = Self::merged(output, format);
        emitter.diagnostic = Some(Box::new(diagnostic));
        emitter
    }

    /// Redact every event with this redactor. It sees the whole event, so its
    /// routes start at the payload's name, such as `result`.
    #[must_use]
    pub fn with_redactor(mut self, redactor: Redactor) -> Self {
        self.redactor = redactor;
        self
    }

    /// Change the redactor of an emitter someone else built — the one a CLI
    /// entry hands to its handler, for a command that decides its redaction
    /// policy from its own arguments.
    pub fn set_redactor(&mut self, redactor: Redactor) {
        self.redactor = redactor;
    }

    /// The format events are rendered in.
    pub const fn format(&self) -> OutputFormat {
        self.format
    }

    /// Emit a typed Event (unified entry for all event kinds).
    ///
    /// Accepts only SDK-constructed Event; for dynamic JSON, use emit_validated_value.
    pub fn emit(&mut self, event: Event) -> Result<(), CliEmitterError> {
        let value = event.into_value();
        self.write_event(value)
    }

    /// Validate dynamic JSON as a protocol event, then redact, format and
    /// write it.
    pub fn emit_validated_value(&mut self, value: Value) -> Result<(), CliEmitterError> {
        self.write_event(value)
    }

    /// Convenience: build and emit a result event.
    pub fn emit_result(&mut self, payload: Value) -> Result<(), CliEmitterError> {
        self.emit(json_result(payload).build())
    }

    /// Convenience: build and emit an error event.
    pub fn emit_error(&mut self, code: &str, message: &str) -> Result<(), CliEmitterError> {
        self.emit(json_error(code, message).build()?)
    }

    /// Convenience: build and emit a data event.
    pub fn emit_data(&mut self, payload: Value) -> Result<(), CliEmitterError> {
        self.emit(json_data(payload).build())
    }

    /// Convenience: build and emit a progress event.
    pub fn emit_progress(&mut self, message: &str) -> Result<(), CliEmitterError> {
        self.emit(json_progress(serde_json::json!({ "message": message })).build())
    }

    /// Convenience: build and emit a log event.
    pub fn emit_log(&mut self, level: LogLevel, message: &str) -> Result<(), CliEmitterError> {
        self.emit(
            json_log(serde_json::json!({
            "level": level.as_str(),
            "message": message,
            }))
            .build(),
        )
    }

    /// Write bytes that are not an event to the output writer, unchanged.
    ///
    /// Not everything a CLI emits is an event. `--docs` renders a Markdown
    /// reference, `--output plain` help a human catalog, `shell bash` a
    /// sourceable script, and a raw-output command its own bytes: their
    /// consumer is `>` or `source`, so a protocol envelope would be wrong. They
    /// still go through the emitter, so the routing and the exit policy for a
    /// failed write are the same ones every event gets.
    pub fn write_raw(&mut self, bytes: &[u8]) -> Result<(), CliEmitterError> {
        self.ensure_open(false)?;
        self.ensure_writable()?;
        self.writer
            .write_all(bytes)
            .and_then(|()| self.writer.flush())
            .map_err(|error| {
                self.output_failure = Some(error.kind());
                CliEmitterError::Write(error)
            })
    }

    /// Write the invocation's final raw bytes and settle its exit code.
    pub fn finish_raw(&mut self, bytes: &[u8]) -> u8 {
        let result = self.write_raw(bytes);
        self.terminal_emitted = true;
        let intended = u8::from(matches!(result, Err(CliEmitterError::Validation(_))));
        self.exit_code(intended)
    }

    /// Emit `event` as the terminal event and resolve the process exit code.
    ///
    /// A refused event — a protocol violation or a second terminal event — is
    /// the command's own failure and returns `1`. Otherwise this is
    /// [`exit_code`](Self::exit_code) with `success_code` (protocol v1
    /// normalizes every non-zero status to `1`).
    pub fn finish(&mut self, event: Event, success_code: u8) -> u8 {
        match self.emit(event) {
            Ok(()) | Err(CliEmitterError::Write(_)) => self.exit_code(success_code),
            Err(CliEmitterError::Validation(_)) => self.exit_code(1),
        }
    }

    /// Convenience over [`CliEmitter::finish`]: emit a `result` payload and
    /// return `0` on success.
    ///
    /// For an error, build it with [`json_error`] (`.hint(…)`, `.retryable(…)`,
    /// `.field(…)` as needed) and pass the event to [`CliEmitter::finish`] with
    /// the desired exit code.
    pub fn finish_result(&mut self, payload: Value) -> u8 {
        self.finish(json_result(payload).build(), 0)
    }

    /// The exit code a command that meant to exit `intended` must use, given
    /// everything this emitter has written.
    ///
    /// No failed write: `intended`. A closed reader (`tool | head`): `0`,
    /// silently — reading part of the output is not a failure. A closed reader
    /// of the diagnostics counts as no failed write: it says nothing about the
    /// output or the outcome. Any other failed write: `1`, after reporting
    /// `output_write_failed` once as an `error` event — on the diagnostic
    /// writer of a split emitter, or on the process's stderr when
    /// `from_output_to` merged onto stdout. A merged emitter over a writer of
    /// the caller's own has nowhere to report and leaves only the code. That
    /// report is best effort; a stderr that cannot be written leaves only the
    /// code. A library never calls `process::exit` itself — return this from
    /// `main` (`std::process::ExitCode::from(code)`).
    pub fn exit_code(&mut self, intended: u8) -> u8 {
        match self.write_failure() {
            None => u8::from(intended != 0 || self.error_emitted),
            Some(std::io::ErrorKind::BrokenPipe) => 0,
            Some(_) => {
                if !self.failure_reported {
                    self.failure_reported = true;
                    self.report_output_write_failed();
                }
                1
            }
        }
    }

    /// The kind of the failed write that settles the exit code, if any: the
    /// output's, else the diagnostics'. A diagnostic event dropped because its
    /// reader has gone is not one.
    pub const fn write_failure(&self) -> Option<std::io::ErrorKind> {
        match self.output_failure {
            Some(kind) => Some(kind),
            None => self.diagnostic_failure,
        }
    }

    fn report_output_write_failed(&mut self) {
        if self.diagnostic_failure.is_some() {
            return;
        }
        if let Some(diagnostic) = self
            .diagnostic
            .as_mut()
            .or(self.write_failure_diagnostic.as_mut())
        {
            let event = crate::cli_afdata::cli_output_write_failed_event();
            let rendered =
                crate::formatting::render(event.as_value(), self.format, &Redactor::new());
            let _unwritable = write_event_line(diagnostic.as_mut(), &rendered);
        }
    }

    /// Refuse what the stream has no place for once its terminal event is out.
    fn ensure_open(&self, terminal: bool) -> Result<(), Violation> {
        match (self.terminal_emitted, terminal) {
            (false, _) => Ok(()),
            (true, false) => Err(Violation::new(
                "stream_non_terminal_after_terminal",
                "",
                "non-terminal output after terminal event",
            )),
            (true, true) => Err(Violation::new(
                "stream_duplicate_terminal",
                "",
                "duplicate terminal event",
            )),
        }
    }

    fn ensure_writable(&self) -> Result<(), CliEmitterError> {
        match self.output_failure {
            Some(kind) => Err(CliEmitterError::Write(kind.into())),
            None => Ok(()),
        }
    }

    /// Access the underlying writer.
    pub fn into_inner(self) -> W {
        self.writer
    }

    fn write_event(&mut self, event: Value) -> Result<(), CliEmitterError> {
        validate_protocol_event(&event)?;
        let kind = event.get("kind").and_then(Value::as_str);
        let terminal = matches!(kind, Some("result" | "error"));
        self.ensure_open(terminal)?;
        self.ensure_writable()?;
        let rendered = crate::formatting::render(&event, self.format, &self.redactor);
        // A split emitter has a diagnostic writer: what the caller asked for
        // stays on the output writer, and the rest is about the run. A merged
        // one keeps every event on its single writer.
        let about_run = !matches!(kind, Some("data" | "result"));
        let (written, failure) = match &mut self.diagnostic {
            Some(diagnostic) if about_run => (
                match self.diagnostic_failure {
                    Some(kind) => Err(kind.into()),
                    None => write_event_line(diagnostic.as_mut(), &rendered),
                },
                &mut self.diagnostic_failure,
            ),
            _ => (
                write_event_line(&mut self.writer, &rendered),
                &mut self.output_failure,
            ),
        };
        // A terminal event that failed to write still ends the command: the
        // caller's outcome is now an output failure, not a second attempt.
        if terminal {
            self.error_emitted = kind == Some("error");
            self.terminal_emitted = true;
        }
        match written {
            // Nobody is there to be told. The output may still have its reader,
            // and an error is no less one for going unread.
            Err(error) if about_run && error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            Err(error) => {
                failure.get_or_insert(error.kind());
                Err(CliEmitterError::Write(error))
            }
            Ok(()) => Ok(()),
        }
    }
}

/// Write one rendered event line (payload plus trailing newline) and flush.
///
/// In one write: stderr is unbuffered and other threads log to it, so a newline
/// written on its own lets their line land inside this one, and a reader then
/// loses both events.
fn write_event_line(writer: &mut dyn std::io::Write, rendered: &str) -> std::io::Result<()> {
    writer.write_all(format!("{rendered}\n").as_bytes())?;
    writer.flush()
}

// The emitter's own sinks are the spec's sanctioned exception to the "no
// ad-hoc stderr" rule (Channel policy): these wired constructors name the
// process streams directly, and `clippy.toml`'s `disallowed-methods` keeps
// stray writes elsewhere from bypassing this routing.
#[allow(clippy::disallowed_methods)]
impl CliEmitter<Box<dyn std::io::Write>> {
    /// The emitter a resolved plan asks for, wired to the process
    /// streams. A raw-output plan is split, with JSON diagnostics: its
    /// bytes go to stdout through [`write_raw`](Self::write_raw), its failures
    /// to stderr.
    pub fn from_plan(plan: &crate::cli_spec::OutputPlan) -> Self {
        Self::from_output_to(
            plan.output_to().unwrap_or(OutputTo::Split),
            plan.output_format().unwrap_or(OutputFormat::Json),
        )
    }

    /// The emitter a parsed [`OutputTo`] selector asks for, wired to the process
    /// streams: `Split` sends `data` and `result` to stdout and the rest to
    /// stderr; `Stdout` and `Stderr` merge every event onto that stream.
    pub fn from_output_to(selector: OutputTo, format: OutputFormat) -> Self {
        match selector {
            OutputTo::Split => Self::split(Box::new(std::io::stdout()), std::io::stderr(), format),
            OutputTo::Stdout => {
                let mut emitter = Self::merged(Box::new(std::io::stdout()), format);
                emitter.write_failure_diagnostic = Some(Box::new(std::io::stderr()));
                emitter
            }
            OutputTo::Stderr => Self::merged(Box::new(std::io::stderr()), format),
        }
    }
}

/// Build a standard CLI version event: a `kind:"result"` event whose payload is
/// `{ "code": "version", "name": <name>, "version": <version> }`, plus
/// `"display_name"`/`"build"` when given. `name` is the short/bin identity
/// (e.g. `"afdata"`); `display_name` is an optional human-facing product name
/// (e.g. `"Agent-First Data"`); `build` is an opaque caller-supplied identifier (a git
/// commit SHA, for example) — its meaning is entirely up to the caller. Both
/// are `None` or empty when unavailable, and simply absent from the payload.
pub fn build_cli_version(
    name: &str,
    display_name: Option<&str>,
    version: &str,
    build: Option<&str>,
) -> Event {
    let mut payload = serde_json::json!({
        "code": "version",
        "name": name,
        "version": version,
    });
    if let Some(display_name) = display_name.filter(|text| !text.is_empty()) {
        payload["display_name"] = Value::String(display_name.to_string());
    }
    if let Some(build) = build.filter(|text| !text.is_empty()) {
        payload["build"] = Value::String(build.to_string());
    }
    json_result(payload).build()
}
