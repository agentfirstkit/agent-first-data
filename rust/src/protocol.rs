use crate::formatting::json_string;
use crate::violation::Violation;
use serde::Serialize;
use serde_json::Value;
use std::fmt;

// ═══════════════════════════════════════════
// Event Type
// ═══════════════════════════════════════════

/// An SDK-built AFDATA protocol v1 event envelope.
///
/// Wraps the complete JSON envelope and provides access to the underlying value.
/// The builders accept only what an envelope can hold, so every event is
/// protocol-valid.
///
/// It has no `Display`: it holds its secrets as they are. [`render`](crate::render)
/// writes it for a person or a log with them masked, and
/// [`as_value`](Self::as_value) and `Serialize` hand it over whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Event(Value);

impl Event {
    /// Access the underlying JSON value.
    pub fn as_value(&self) -> &Value {
        &self.0
    }

    /// Convert into the underlying JSON value.
    pub fn into_value(self) -> Value {
        self.0
    }
}

impl TryFrom<Value> for Event {
    type Error = Violation;

    fn try_from(value: Value) -> Result<Self, Self::Error> {
        validate_protocol_event(&value)?;
        Ok(Self(value))
    }
}

impl From<Event> for Value {
    fn from(event: Event) -> Self {
        event.0
    }
}

/// Log level enumeration (serialized as lowercase).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    /// CLI emission and the optional tracing adapter share the same canonical
    /// level spelling. Keep the helper out of a core-only build so that
    /// `--no-default-features` remains free of dead code.
    #[cfg(any(feature = "cli", feature = "tracing"))]
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

type Object = serde_json::Map<String, Value>;

/// Assemble one envelope. An empty trace is left out: it says nothing, and its
/// presence would suggest that execution context was recorded.
fn envelope(kind: &str, payload: Value, trace: Trace) -> Event {
    let trace = trace.into_members();
    let mut obj = Object::new();
    obj.insert("kind".to_string(), Value::String(kind.to_string()));
    obj.insert(kind.to_string(), payload);
    if !trace.is_empty() {
        obj.insert("trace".to_string(), Value::Object(trace));
    }
    Event(Value::Object(obj))
}

/// An event's trace while it is being built. The time an event is stamped with
/// is kept apart from the members the caller sets as a whole, so neither step
/// undoes the other, in whichever order they come.
#[derive(Default)]
struct Trace {
    members: Object,
    timestamp_epoch_ms: Option<i64>,
}

impl Trace {
    fn set<K: Into<String>, V: Into<Value>>(&mut self, members: impl IntoIterator<Item = (K, V)>) {
        self.members = members
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
    }

    fn into_members(mut self) -> Object {
        if let Some(timestamp) = self.timestamp_epoch_ms {
            self.members
                .insert("timestamp_epoch_ms".to_string(), timestamp.into());
        }
        self.members
    }
}

fn now_epoch_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

// ═══════════════════════════════════════════
// Event Builder
// ═══════════════════════════════════════════

/// Builder for a result, data, progress or log event: a payload of any shape,
/// and an optional trace.
///
/// An error's payload has fields of its own, so it has its own
/// [`ErrorBuilder`].
pub struct EventBuilder {
    kind: &'static str,
    payload: Value,
    trace: Trace,
}

impl EventBuilder {
    fn new(kind: &'static str, payload: Value) -> Self {
        Self {
            kind,
            payload,
            trace: Trace::default(),
        }
    }

    /// Set the trace from its members: a `serde_json::Map`, or pairs such as
    /// `[("duration_ms", 12)]`.
    pub fn trace<K: Into<String>, V: Into<Value>>(
        mut self,
        members: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.trace.set(members);
        self
    }

    /// Record the current time as `trace.timestamp_epoch_ms`.
    pub fn timestamp_now(self) -> Self {
        self.timestamp_epoch_ms(now_epoch_ms())
    }

    /// Record a time, in milliseconds since the Unix epoch, as
    /// `trace.timestamp_epoch_ms`. It takes the place of a member of that name
    /// given to `trace`.
    pub fn timestamp_epoch_ms(mut self, timestamp_epoch_ms: i64) -> Self {
        self.trace.timestamp_epoch_ms = Some(timestamp_epoch_ms);
        self
    }

    /// Build the event. This builder cannot fail.
    pub fn build(self) -> Event {
        envelope(self.kind, self.payload, self.trace)
    }
}

/// Fluent builder: start building a result event.
pub fn json_result(payload: Value) -> EventBuilder {
    EventBuilder::new("result", payload)
}

/// Fluent builder: start building a data event, one part of the output the
/// caller asked for, delivered before the terminal event.
///
/// An event whose loss would cost the caller something it needs is `data`; one
/// that only says how the work is going is [`json_progress`]. Output that fits
/// in one event stays a single [`json_result`].
pub fn json_data(payload: Value) -> EventBuilder {
    EventBuilder::new("data", payload)
}

/// Fluent builder: start building a progress event.
pub fn json_progress(payload: Value) -> EventBuilder {
    EventBuilder::new("progress", payload)
}

/// Fluent builder: start building a log event.
pub fn json_log(payload: Value) -> EventBuilder {
    EventBuilder::new("log", payload)
}

// ═══════════════════════════════════════════
// Error Builder
// ═══════════════════════════════════════════

/// Builder for error events.
pub struct ErrorBuilder {
    code: String,
    message: String,
    retryable: Option<bool>,
    hint: Option<String>,
    fields: Object,
    trace: Trace,
    violation: Option<Violation>,
}

impl ErrorBuilder {
    /// Say whether the same call may succeed if repeated. The event carries
    /// `retryable` only when this, or a `None` turned `Some`, has said so:
    /// absent means nobody has judged it, which is not the same as `false`.
    pub fn retryable(mut self, retryable: impl Into<Option<bool>>) -> Self {
        if let Some(retryable) = retryable.into() {
            self.retryable = Some(retryable);
        }
        self
    }

    /// Set the hint. `None` and an empty hint leave it as it was.
    pub fn hint<'a>(mut self, hint: impl Into<Option<&'a str>>) -> Self {
        if let Some(hint) = hint.into().filter(|hint| !hint.is_empty()) {
            self.hint = Some(hint.to_string());
        }
        self
    }

    /// Add one extension field.
    pub fn field(mut self, name: &str, value: Value) -> Self {
        if matches!(name, "code" | "message" | "hint" | "retryable") {
            self.violation.get_or_insert_with(|| {
                Violation::new(
                    "error_field_reserved",
                    format!("/error/{name}"),
                    format!("extension field {} is reserved", json_string(name)),
                )
            });
        } else {
            self.fields.insert(name.to_string(), value);
        }
        self
    }

    /// Add every member of a value that serializes to a JSON object as an
    /// extension field.
    pub fn fields<T: Serialize>(mut self, fields: T) -> Self {
        if let Ok(Value::Object(members)) = serde_json::to_value(fields) {
            return members
                .into_iter()
                .fold(self, |builder, (name, value)| builder.field(&name, value));
        }
        self.violation.get_or_insert_with(|| {
            Violation::new(
                "error_not_object",
                "/error",
                "error fields must serialize to a JSON object",
            )
        });
        self
    }

    /// Set the trace from its members: a `serde_json::Map`, or pairs such as
    /// `[("duration_ms", 12)]`.
    pub fn trace<K: Into<String>, V: Into<Value>>(
        mut self,
        members: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        self.trace.set(members);
        self
    }

    /// Record the current time as `trace.timestamp_epoch_ms`.
    pub fn timestamp_now(self) -> Self {
        self.timestamp_epoch_ms(now_epoch_ms())
    }

    /// Record a time, in milliseconds since the Unix epoch, as
    /// `trace.timestamp_epoch_ms`. It takes the place of a member of that name
    /// given to `trace`.
    pub fn timestamp_epoch_ms(mut self, timestamp_epoch_ms: i64) -> Self {
        self.trace.timestamp_epoch_ms = Some(timestamp_epoch_ms);
        self
    }

    /// Build the event, or say which protocol rule it breaks: the first call
    /// that could not be honoured, else what [`validate_protocol_event`] finds.
    pub fn build(self) -> Result<Event, Violation> {
        if let Some(violation) = self.violation {
            return Err(violation);
        }

        let mut error_obj = self.fields;
        error_obj.insert("code".to_string(), Value::String(self.code));
        error_obj.insert("message".to_string(), Value::String(self.message));
        if let Some(retryable) = self.retryable {
            error_obj.insert("retryable".to_string(), Value::Bool(retryable));
        }
        if let Some(h) = self.hint {
            error_obj.insert("hint".to_string(), Value::String(h));
        }

        let event = envelope("error", Value::Object(error_obj), self.trace);
        validate_protocol_event(event.as_value())?;
        Ok(event)
    }
}

/// Fluent builder: start building an error event.
///
/// An empty `code` or `message` is reported by [`ErrorBuilder::build`].
pub fn json_error(code: &str, message: &str) -> ErrorBuilder {
    ErrorBuilder {
        code: code.to_string(),
        message: message.to_string(),
        retryable: None,
        hint: None,
        fields: Object::new(),
        trace: Trace::default(),
        violation: None,
    }
}

// ═══════════════════════════════════════════
// CLI Helper
// ═══════════════════════════════════════════

/// Build a CLI error event with optional hint.
///
/// Always returns a valid `kind:"error"` event with code `"cli_error"`,
/// `retryable: false`, and no `trace`: the same command line fails the same
/// way. An empty `message` is replaced with a generic placeholder so the
/// returned event stays valid without panicking.
pub fn build_cli_error(message: &str, hint: Option<&str>) -> Event {
    let message = if message.is_empty() {
        "unspecified error"
    } else {
        message
    };
    match json_error("cli_error", message)
        .hint(hint)
        .retryable(false)
        .build()
    {
        Ok(event) => event,
        // Unreachable in practice (non-empty code+message, no reserved fields);
        // construct a minimal valid envelope directly rather than panic.
        Err(_) => {
            let mut error_obj = serde_json::Map::new();
            error_obj.insert("code".to_string(), Value::String("cli_error".to_string()));
            error_obj.insert(
                "message".to_string(),
                Value::String("unspecified error".to_string()),
            );
            error_obj.insert("retryable".to_string(), Value::Bool(false));
            envelope("error", Value::Object(error_obj), Trace::default())
        }
    }
}

// ═══════════════════════════════════════════
// Validation
// ═══════════════════════════════════════════

/// Validate one protocol v1 event envelope.
///
/// Returns the first [`Violation`] found, or `Ok(())`. Its `rule_id` is one of
/// `event_not_object`, `kind_invalid`, `kind_unsupported`, `payload_missing`,
/// `unexpected_field`, `trace_not_object`, `error_not_object`,
/// `error_code_invalid`, `error_message_invalid`, `error_hint_invalid` and
/// `error_retryable_invalid`.
pub fn validate_protocol_event(event: &Value) -> Result<(), Violation> {
    let Some(obj) = event.as_object() else {
        return Err(Violation::new(
            "event_not_object",
            "",
            "event must be a JSON object",
        ));
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return Err(Violation::new(
            "kind_invalid",
            "/kind",
            "event.kind must be one of result, error, data, progress, log",
        ));
    };
    if !matches!(kind, "result" | "error" | "data" | "progress" | "log") {
        return Err(Violation::new(
            "kind_unsupported",
            "/kind",
            format!("unsupported event kind {}", json_string(kind)),
        ));
    }
    if !obj.contains_key(kind) {
        return Err(Violation::new(
            "payload_missing",
            format!("/{kind}"),
            format!("event payload field {} is required", json_string(kind)),
        ));
    }
    for key in obj.keys() {
        if key != "kind" && key != kind && key != "trace" {
            return Err(Violation::new(
                "unexpected_field",
                crate::lint_input::join_pointer("", key),
                format!("unexpected top-level field {}", json_string(key)),
            ));
        }
    }
    if let Some(trace) = obj.get("trace")
        && !trace.is_object()
    {
        return Err(Violation::new(
            "trace_not_object",
            "/trace",
            "event.trace must be a JSON object when present",
        ));
    }
    if kind == "error" {
        validate_error_payload(obj.get("error"))?;
    }
    Ok(())
}

fn validate_error_payload(error: Option<&Value>) -> Result<(), Violation> {
    let Some(error) = error.and_then(Value::as_object) else {
        return Err(Violation::new(
            "error_not_object",
            "/error",
            "event.error must be a JSON object",
        ));
    };
    match error.get("code").and_then(Value::as_str) {
        Some(code) if !code.is_empty() => {}
        _ => {
            return Err(Violation::new(
                "error_code_invalid",
                "/error/code",
                "event.error.code must be a non-empty string",
            ));
        }
    }
    match error.get("message").and_then(Value::as_str) {
        Some(message) if !message.is_empty() => {}
        _ => {
            return Err(Violation::new(
                "error_message_invalid",
                "/error/message",
                "event.error.message must be a non-empty string",
            ));
        }
    }
    if error.get("hint").is_some_and(|hint| !hint.is_string()) {
        return Err(Violation::new(
            "error_hint_invalid",
            "/error/hint",
            "event.error.hint must be a string when present",
        ));
    }
    // Absent is "unknown"; a value of the wrong type is not, and decoding it as
    // absent would turn `"retryable":"false"` into a silent "maybe".
    if error
        .get("retryable")
        .is_some_and(|retryable| !retryable.is_boolean())
    {
        return Err(Violation::new(
            "error_retryable_invalid",
            "/error/retryable",
            "event.error.retryable must be a boolean when present",
        ));
    }
    Ok(())
}

/// Validate one structured CLI execution's event stream:
/// `(log | progress | data)* -> exactly one (result | error) -> end`.
///
/// Unlike [`validate_protocol_event`], this collects every violation across
/// the whole stream instead of failing fast on the first one; per-event
/// violation pointers are prefixed with the event's index (`/{idx}{pointer}`).
/// The stream's own `rule_id`s are `stream_non_terminal_after_terminal`,
/// `stream_duplicate_terminal` and `stream_missing_terminal`.
pub fn validate_protocol_stream(events: &[Value]) -> Result<(), Vec<Violation>> {
    let mut violations = Vec::new();
    let mut terminal_seen = false;
    for (idx, event) in events.iter().enumerate() {
        if let Err(mut violation) = validate_protocol_event(event) {
            violation.pointer.insert_str(0, &format!("/{idx}"));
            violations.push(violation);
        }
        match event.get("kind").and_then(Value::as_str) {
            Some("log" | "progress" | "data") => {
                if terminal_seen {
                    violations.push(Violation::new(
                        "stream_non_terminal_after_terminal",
                        format!("/{idx}"),
                        "non-terminal event after terminal",
                    ));
                }
            }
            Some("result" | "error") => {
                if terminal_seen {
                    violations.push(Violation::new(
                        "stream_duplicate_terminal",
                        format!("/{idx}"),
                        "duplicate terminal event",
                    ));
                } else {
                    terminal_seen = true;
                }
            }
            _ => {} // an invalid/absent kind is already recorded by validate_protocol_event above
        }
    }
    if !terminal_seen {
        violations.push(Violation::new(
            "stream_missing_terminal",
            String::new(),
            "event stream must contain exactly one terminal result or error",
        ));
    }
    violations.is_empty().then_some(()).ok_or(violations)
}

// ═══════════════════════════════════════════
// Reader API: decode_protocol_event
// ═══════════════════════════════════════════

/// A decoded, valid AFDATA protocol v1 event, typed by kind.
#[derive(Clone, Debug, PartialEq)]
pub enum DecodedEvent {
    Result(DecodedResult),
    Error(DecodedError),
    Data(DecodedData),
    Progress(DecodedProgress),
    Log(DecodedLog),
}

/// Decoded `kind:"result"` event.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedResult {
    /// The raw `result` payload value.
    pub result: Value,
    /// The raw `trace` object, when present.
    pub trace: Option<Value>,
}

/// Decoded `kind:"error"` event.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedError {
    pub code: String,
    pub message: String,
    pub retryable: Option<bool>,
    pub hint: Option<String>,
    /// Payload keys beyond `code`, `message`, `retryable`, `hint`.
    pub fields: serde_json::Map<String, Value>,
    /// The raw `trace` object, when present.
    pub trace: Option<Value>,
}

/// Decoded `kind:"data"` event.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedData {
    /// The raw `data` payload value.
    pub data: Value,
    /// The raw `trace` object, when present.
    pub trace: Option<Value>,
}

/// Decoded `kind:"progress"` event.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedProgress {
    /// The raw `progress` payload value.
    pub progress: Value,
    /// The raw `trace` object, when present.
    pub trace: Option<Value>,
}

/// Decoded `kind:"log"` event.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedLog {
    /// The raw `log` payload value.
    pub log: Value,
    /// The raw `trace` object, when present.
    pub trace: Option<Value>,
}

/// Error returned by [`decode_protocol_event`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventDecodeError {
    /// `text` is not valid JSON.
    InvalidJson(String),
    /// The JSON is not a protocol event, by the rule named.
    InvalidEvent(Violation),
}

impl fmt::Display for EventDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(err) => write!(f, "invalid JSON: {err}"),
            Self::InvalidEvent(violation) => write!(f, "invalid protocol event: {violation}"),
        }
    }
}

impl std::error::Error for EventDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidJson(_) => None,
            Self::InvalidEvent(violation) => Some(violation),
        }
    }
}

/// Parse one protocol v1 line, validate it, and return a typed decoded event.
///
/// `text` is a single JSON text value (one protocol line), not a JSONL stream.
///
/// The decode rules every SDK shares come from `serde_json` here: a repeated
/// key keeps its last value, a lone surrogate `\u` escape is invalid, and
/// arrays and objects nest at most 127 deep counting the envelope (serde_json's
/// recursion limit). The other SDKs enforce the same rules explicitly, and
/// `spec/fixtures/protocol_decode.json` pins each one on both sides.
///
/// A top-level field this version does not know is ignored, so an envelope can
/// gain one without breaking its readers. [`validate_protocol_event`] still
/// refuses it: that is the producer's contract. An unknown `kind` is an error
/// here too, because a reader cannot tell whether it ends the stream.
pub fn decode_protocol_event(text: &str) -> Result<DecodedEvent, EventDecodeError> {
    let value = decode_protocol_envelope(text)?;
    // Validation above guarantees the envelope is an object with a
    // recognized `kind`; the `ok_or_else` fallbacks below are defensive only.
    let malformed = || {
        EventDecodeError::InvalidEvent(Violation::new(
            "event_not_object",
            "",
            "event passed validation but has an unexpected shape",
        ))
    };
    let obj = value.as_object().ok_or_else(malformed)?;
    let trace = obj.get("trace").cloned();
    match obj.get("kind").and_then(Value::as_str) {
        Some("result") => Ok(DecodedEvent::Result(DecodedResult {
            result: obj.get("result").cloned().unwrap_or(Value::Null),
            trace,
        })),
        Some("error") => {
            let mut fields = obj
                .get("error")
                .and_then(Value::as_object)
                .ok_or_else(malformed)?
                .clone();
            let code = fields
                .remove("code")
                .and_then(|v| v.as_str().map(str::to_string))
                .ok_or_else(malformed)?;
            let message = fields
                .remove("message")
                .and_then(|v| v.as_str().map(str::to_string))
                .ok_or_else(malformed)?;
            let retryable = fields.remove("retryable").and_then(|v| v.as_bool());
            let hint = fields
                .remove("hint")
                .and_then(|v| v.as_str().map(str::to_string));
            Ok(DecodedEvent::Error(DecodedError {
                code,
                message,
                retryable,
                hint,
                fields,
                trace,
            }))
        }
        Some("data") => Ok(DecodedEvent::Data(DecodedData {
            data: obj.get("data").cloned().unwrap_or(Value::Null),
            trace,
        })),
        Some("progress") => Ok(DecodedEvent::Progress(DecodedProgress {
            progress: obj.get("progress").cloned().unwrap_or(Value::Null),
            trace,
        })),
        Some("log") => Ok(DecodedEvent::Log(DecodedLog {
            log: obj.get("log").cloned().unwrap_or(Value::Null),
            trace,
        })),
        _ => Err(malformed()),
    }
}

/// Decode a protocol event as a JSON object, retaining kind, payload and trace.
/// Applies the same reader rules as [`decode_protocol_event`].
pub fn decode_protocol_envelope(text: &str) -> Result<Value, EventDecodeError> {
    let mut value: Value =
        serde_json::from_str(text).map_err(|err| EventDecodeError::InvalidJson(err.to_string()))?;
    if let Some(event) = value.as_object_mut()
        && let Some(kind) = event.get("kind").and_then(Value::as_str).map(str::to_owned)
    {
        event.retain(|key, _| key == "kind" || *key == kind || key == "trace");
    }
    validate_protocol_event(&value).map_err(EventDecodeError::InvalidEvent)?;

    Ok(value)
}
