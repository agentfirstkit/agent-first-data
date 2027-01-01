//! `validate`: records held to one named contract or one local schema.
//!
//! What a record is held to and how the input is read are separate choices. The
//! input is read as `lint` and `render` read theirs, one logical record at
//! a time for JSON Lines and tables. An event stream is the one contract about several
//! records together: the lines are its events, or a document's array is.

use crate::document::CommandError;
use crate::input::{named_input, read_document, read_records};
use crate::item::Budget;
use agent_first_data::cli::{BuiltCliSpec, CliSpec, ProcessEmitter, ValueSource, build_afdata_cli};
use agent_first_data::document::{Format as DocumentFormat, Records};
use agent_first_data::schema::{Schema, emit_validation_result};
use agent_first_data::{Violation, validate_protocol_event, validate_protocol_stream};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The `--contract` spellings.
pub(super) const CONTRACTS: [&str; 4] = ["event", "event-stream", "cli-spec", "cli-help"];

/// What INPUT is held to.
pub(super) enum Against {
    Event,
    EventStream,
    CliSpec,
    CliHelp,
    Schema(PathBuf),
}

impl Against {
    /// The contract one of [`CONTRACTS`] names.
    pub(super) fn contract(name: &str) -> Option<Self> {
        Some(match name {
            "event" => Self::Event,
            "event-stream" => Self::EventStream,
            "cli-spec" => Self::CliSpec,
            "cli-help" => Self::CliHelp,
            _ => return None,
        })
    }
}

pub(super) fn run(
    input: &Path,
    input_format: Option<DocumentFormat>,
    against: &Against,
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let source = named_input(input);
    let mut budget = Budget::new(max_bytes);
    let schema = match against {
        Against::Event | Against::EventStream => None,
        Against::CliSpec => Some(registry_schema()),
        Against::CliHelp => Some(Schema::from_json(include_str!(
            "../../spec/cli-help-v4.schema.json"
        ))),
        Against::Schema(path) => {
            let input = named_input(path);
            match read_schema(&input, &mut budget) {
                Ok(schema) => Some(Ok(schema)),
                Err(error) => return error.finish(Some(&input), emitter),
            }
        }
    };
    let schema = match schema.transpose() {
        Ok(schema) => schema,
        Err(violation) => return emit_validation_result(Err(vec![violation]), &source, emitter),
    };
    let records = match read_records(input, input_format, budget.remaining()) {
        Ok((records, _)) => records,
        Err(event) => return emitter.finish(*event, 1),
    };
    let result = match (against, &schema) {
        (Against::EventStream, _) => check_stream(records),
        (Against::CliHelp, Some(current)) => {
            // A stream can include events from tools built against the previous contract.
            let previous =
                match Schema::from_json(include_str!("../../spec/cli-help-v3.schema.json")) {
                    Ok(schema) => schema,
                    Err(error) => {
                        return emit_validation_result(Err(vec![error]), &source, emitter);
                    }
                };
            records.check(|record| {
                if record.pointer("/result/help/$schema").and_then(Value::as_str)
                    == Some("https://agentfirstkit.com/spec/agent-first-data/cli-help-v3.schema.json#/$defs/help")
                {
                    previous.validate(record)
                } else {
                    current.validate(record)
                }
            })
        }
        (Against::CliSpec, Some(schema)) => {
            records.check(|record| build_registry(read_registry(schema, record)?).map(|_| ()))
        }
        (_, Some(schema)) => records.check(|record| schema.validate(record)),
        (_, None) => records
            .check(|record| validate_protocol_event(record).map_err(|violation| vec![violation])),
    };
    emit_validation_result(result, &source, emitter)
}

/// A schema of the caller's own. One that cannot be read or used is no verdict
/// on INPUT, so it is an error and not a violation.
pub(crate) fn read_schema(
    input: &ValueSource,
    budget: &mut Budget,
) -> Result<Schema, CommandError> {
    let document = read_document(input, Some(DocumentFormat::Json), budget)?;
    Schema::from_value(document.to_json()?)
        .and_then(|schema| schema.check_definition().map(|()| schema))
        .map_err(|violation| {
            CommandError::runtime("schema_definition_invalid", violation.message)
                .field("path", violation.pointer)
        })
}

pub(crate) fn registry_schema() -> Result<Schema, Violation> {
    Schema::from_json(include_str!("../../spec/cli-spec-v3.schema.json"))
}

/// A registry is written by hand, so a member it does not know is a mistake
/// and not an extension: ignored, a misspelled constraint would constrain
/// nothing. `cli resolve` runs exactly what passes here.
pub(crate) fn read_registry(schema: &Schema, record: &Value) -> Result<CliSpec, Vec<Violation>> {
    schema.validate(record)?;
    serde_json::from_value(record.clone())
        .map_err(|error| refused("cli_spec_schema_mismatch", &error.to_string()))
}

/// What a registry's parts mean together — a combination naming an argument
/// that exists, one shape per command line — is the compiler's to judge.
pub(crate) fn build_registry(spec: CliSpec) -> Result<BuiltCliSpec, Vec<Violation>> {
    build_afdata_cli(spec).map_err(|error| refused(error.rule, &error.message))
}

fn refused(rule: &str, message: &str) -> Vec<Violation> {
    vec![Violation::new(rule, "", message)]
}

fn check_stream(records: Records) -> Result<(), Vec<Violation>> {
    let events = match records {
        Records::Lines(events) | Records::Document(Value::Array(events)) => events,
        Records::Document(_) => {
            let mut violation = Violation::new(
                "stream_not_a_sequence",
                "",
                "an event stream is JSON Lines or an array of events, and this is one document",
            );
            violation.hint = Some(
                "pass --input-format jsonl for one event per line, or --contract event for one \
                 event"
                    .to_owned(),
            );
            return Err(vec![violation]);
        }
    };
    validate_protocol_stream(&events)
}
