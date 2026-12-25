//! `emit`: one protocol event built from argv.
//!
//! Each kind has the few members its own arguments spell. Every other member of
//! the payload is a `--field NAME` and the value after it, in the spelling
//! `object` builds objects with, so a detail keeps its name and its type
//! instead of being written into a message.
//!
//! The payload is what the event says; `--trace` and `--timestamp-now` write
//! the `trace` beside it, for every kind alike.

use crate::document::{CommandError, DocumentOptions};
use crate::item::{self, Channels, Input};
use crate::output::build_error_event;
use agent_first_data::cli::{CliStop, ProcessEmitter, ResolvedInvocation};
use agent_first_data::document::{ValueType, value_from_type};
use agent_first_data::{
    ErrorBuilder, Event, EventBuilder, json_data, json_error, json_log, json_progress, json_result,
};
use serde_json::{Map, Value, json};

/// One event with the values it still has to read.
pub(crate) struct Emit {
    kind: Kind,
    fields: Vec<(Option<String>, Input)>,
    trace: Trace,
    options: DocumentOptions,
}

/// What `--trace` and `--timestamp-now` say.
struct Trace {
    members: Map<String, Value>,
    timestamp_now: bool,
}

impl Trace {
    fn from_invocation(invocation: &ResolvedInvocation) -> Result<Self, CliStop> {
        let members = match invocation.optional_json_text("trace")? {
            None => Map::new(),
            Some(text) => match value_from_type(ValueType::Json, Some(text)).map(Value::try_from) {
                Ok(Ok(Value::Object(members))) => members,
                _ => {
                    return Err(CliStop::invalid_argument(
                        "--trace must be a JSON object",
                        "pass the members of the trace, for example --trace '{\"duration_ms\":12}'",
                    ));
                }
            },
        };
        Ok(Self {
            members,
            timestamp_now: invocation.flag("timestamp_now")?,
        })
    }

    fn event(self, builder: EventBuilder) -> Event {
        let builder = builder.trace(self.members);
        if self.timestamp_now {
            builder.timestamp_now().build()
        } else {
            builder.build()
        }
    }

    fn error(self, builder: ErrorBuilder) -> Event {
        let builder = builder.trace(self.members);
        build_error_event(if self.timestamp_now {
            builder.timestamp_now()
        } else {
            builder
        })
    }
}

enum Kind {
    Log(Map<String, Value>),
    Progress(Map<String, Value>),
    Error {
        code: String,
        message: String,
        hint: Option<String>,
        retryable: Option<bool>,
    },
    Data,
    Result,
}

/// The payload members an argument of `emit KIND` already spells.
const LOG_MEMBERS: [&str; 2] = ["level", "message"];
const PROGRESS_MEMBERS: [&str; 1] = ["message"];
const ERROR_MEMBERS: [&str; 4] = ["code", "message", "hint", "retryable"];

fn bind(invocation: &ResolvedInvocation, kind: Kind, members: &[&str]) -> Result<Emit, CliStop> {
    let fields = item::bind(invocation, Channels::Typed)?;
    if let Some(name) = fields
        .iter()
        .filter_map(|(name, _)| name.as_deref())
        .find(|name| members.contains(name))
    {
        return Err(CliStop::invalid_argument(
            &format!("--field cannot set `{name}`, which this event's own arguments carry"),
            "pass it as the command's own argument, or name the field differently",
        ));
    }
    Ok(Emit {
        kind,
        fields,
        trace: Trace::from_invocation(invocation)?,
        options: DocumentOptions::from_invocation(invocation)?,
    })
}

pub(crate) fn bind_log(invocation: &ResolvedInvocation) -> Result<Emit, CliStop> {
    let payload = Map::from_iter([
        ("level".to_owned(), json!(invocation.text("level")?)),
        ("message".to_owned(), json!(invocation.text("message")?)),
    ]);
    bind(invocation, Kind::Log(payload), &LOG_MEMBERS)
}

pub(crate) fn bind_progress(invocation: &ResolvedInvocation) -> Result<Emit, CliStop> {
    let payload = Map::from_iter([("message".to_owned(), json!(invocation.text("message")?))]);
    bind(invocation, Kind::Progress(payload), &PROGRESS_MEMBERS)
}

pub(crate) fn bind_error(invocation: &ResolvedInvocation) -> Result<Emit, CliStop> {
    let kind = Kind::Error {
        code: invocation.text("code")?.to_owned(),
        message: invocation.text("message")?.to_owned(),
        hint: invocation.optional_text("hint")?.map(str::to_owned),
        retryable: invocation
            .optional_text("retryable")?
            .map(|value| value == "true"),
    };
    bind(invocation, kind, &ERROR_MEMBERS)
}

pub(crate) fn bind_data(invocation: &ResolvedInvocation) -> Result<Emit, CliStop> {
    bind_value(invocation, Kind::Data)
}

pub(crate) fn bind_result(invocation: &ResolvedInvocation) -> Result<Emit, CliStop> {
    bind_value(invocation, Kind::Result)
}

/// The kinds whose payload is one value of the caller's own.
fn bind_value(invocation: &ResolvedInvocation, kind: Kind) -> Result<Emit, CliStop> {
    let fields = item::bind(invocation, Channels::Open)?;
    if fields.is_empty() {
        return Err(item::missing());
    }
    Ok(Emit {
        kind,
        fields,
        trace: Trace::from_invocation(invocation)?,
        options: DocumentOptions::from_invocation(invocation)?,
    })
}

impl Emit {
    /// Values are written as given; masking what a name protects is the
    /// event's own redaction.
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let payload = match self.kind {
            Kind::Log(_) => "log",
            Kind::Progress(_) => "progress",
            Kind::Error { .. } => "error",
            Kind::Data => "data",
            Kind::Result => "result",
        };
        emitter.set_redactor(self.options.names.redactor_below(&[payload]));
        let mut budget = self.options.budget();
        let mut values = Vec::with_capacity(self.fields.len());
        for (name, input) in self.fields {
            let value = input
                .read(&mut budget)
                .and_then(|value| Value::try_from(value).map_err(CommandError::from));
            match value {
                Ok(value) => values.push((name, value)),
                Err(error) => return error.finish(None, emitter),
            }
        }
        let trace = self.trace;
        if matches!(self.kind, Kind::Data | Kind::Result) {
            let value = values.pop().map(|(_, value)| value).unwrap_or_default();
            let builder = match self.kind {
                Kind::Data => json_data(value),
                _ => json_result(value),
            };
            return emitter.finish(trace.event(builder), 0);
        }
        let fields = values
            .into_iter()
            .filter_map(|(name, value)| Some((name?, value)));
        match self.kind {
            Kind::Log(mut payload) => {
                payload.extend(fields);
                emitter.finish(trace.event(json_log(Value::Object(payload))), 0)
            }
            Kind::Progress(mut payload) => {
                payload.extend(fields);
                emitter.finish(trace.event(json_progress(Value::Object(payload))), 0)
            }
            Kind::Error {
                code,
                message,
                hint,
                retryable,
            } => emitter.finish(
                trace.error(
                    json_error(&code, &message)
                        .hint(hint.as_deref())
                        .retryable(retryable)
                        .fields(Value::Object(fields.collect())),
                ),
                1,
            ),
            Kind::Data | Kind::Result => 0,
        }
    }
}
