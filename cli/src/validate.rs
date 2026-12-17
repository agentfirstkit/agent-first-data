use crate::input::json::{JsonInput, emit_parse_error, parse_json_or_jsonl};
use crate::input::{read_input_or_stdin, read_text, require_compiled_format};
use crate::output::{build_error_event, document_error_builder};
use agent_first_data::document::{DocumentError, Format as DocumentFormat};
use agent_first_data::{
    ProcessEmitter, ProtocolViolation, json_error, json_result, validate_protocol_event,
    validate_protocol_stream,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn run(
    input: &Path,
    schema: Option<&Path>,
    contract: Option<&str>,
    strict: bool,
    per_event: bool,
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let text = match read_input_or_stdin(input, max_bytes) {
        Ok(text) => text,
        Err(builder) => return emitter.finish(build_error_event(*builder), 1),
    };
    let path = (input != Path::new("-")).then_some(input);
    if (schema.is_some() || contract.is_some())
        && let Err(error) = require_compiled_format(input)
    {
        return emitter.finish(build_error_event(document_error_builder(&error)), 1);
    }
    if let Some(schema) = schema {
        let remaining = max_bytes.saturating_sub(text.len() as u64);
        // Running out of budget is a fact about the call, not about the schema.
        let source = match read_text(schema, remaining) {
            Err(error @ DocumentError::TooLarge { .. }) => {
                return emitter.finish(build_error_event(document_error_builder(&error)), 1);
            }
            source => source,
        };
        let result = validate_local_schema(path, &text, source);
        return agent_first_data::schema::emit_validation_result(result, emitter);
    }
    if let Some(contract) = contract {
        let result = validate_contract(path, &text, contract);
        return agent_first_data::schema::emit_validation_result(result, emitter);
    }
    let parsed = parse_json_or_jsonl(&text);
    let parsed = match parsed {
        Ok(parsed) => parsed,
        Err(err) => return emit_parse_error(err, emitter),
    };
    let mut findings = Vec::new();
    if per_event {
        match parsed {
            JsonInput::Single(Value::Array(events)) | JsonInput::Lines(events) => {
                for (idx, event) in events.iter().enumerate() {
                    validate_one_event(event, strict, &format!("/{idx}"), &mut findings);
                }
            }
            JsonInput::Single(value) => validate_one_event(&value, strict, "", &mut findings),
        }
        return emit_validation(findings, emitter);
    }
    match parsed {
        JsonInput::Single(Value::Array(events)) | JsonInput::Lines(events) => {
            if let Err(violations) = validate_protocol_stream(&events, strict) {
                findings.extend(violations);
            }
        }
        JsonInput::Single(value) => validate_single_input(value, strict, &mut findings),
    }
    emit_validation(findings, emitter)
}

fn validate_local_schema(
    path: Option<&Path>,
    text: &str,
    schema: Result<String, DocumentError>,
) -> Result<(), agent_first_data::schema::Findings> {
    use agent_first_data::schema::{Schema, SchemaViolation, parse_input};

    let source = schema.map_err(|error| {
        vec![SchemaViolation::new(
            "schema_definition_unreadable",
            "",
            format!("Could not read the local schema: {error}"),
        )]
    })?;
    let schema = Schema::standalone(&source).map_err(|error| vec![error])?;
    let value =
        parse_input(text, path.and_then(DocumentFormat::detect)).map_err(|error| vec![error])?;
    schema.validate(&value)
}

fn validate_contract(
    path: Option<&Path>,
    text: &str,
    contract: &str,
) -> Result<(), agent_first_data::schema::Findings> {
    use agent_first_data::schema::{Schema, parse_input};

    let source = match contract {
        "cli-spec" => include_str!("../../spec/cli-spec-v1.schema.json"),
        _ => include_str!("../../spec/cli-help-v2.schema.json"),
    };
    let schema = Schema::from_json(source).map_err(|error| vec![error])?;
    let value =
        parse_input(text, path.and_then(DocumentFormat::detect)).map_err(|error| vec![error])?;
    schema.validate(&value)
}

fn validate_single_input(value: Value, strict: bool, findings: &mut Vec<ProtocolViolation>) {
    let kind = value.get("kind").and_then(Value::as_str);
    if matches!(kind, Some("log" | "progress")) {
        if let Err(vs) = validate_protocol_stream(&[value], strict) {
            findings.extend(vs);
        }
        return;
    }
    validate_one_event(&value, strict, "", findings);
}

fn validate_one_event(
    value: &Value,
    strict: bool,
    pointer: &str,
    findings: &mut Vec<ProtocolViolation>,
) {
    if let Err(mut violation) = validate_protocol_event(value, strict) {
        violation.pointer.insert_str(0, pointer);
        findings.push(violation);
    }
}

fn emit_validation(violations: Vec<ProtocolViolation>, emitter: &mut ProcessEmitter) -> u8 {
    if violations.is_empty() {
        return emitter.finish(json_result(json!({"ok": true, "findings": []})).build(), 0);
    }
    let findings: Vec<_> = violations
        .into_iter()
        .map(|v| {
            json!({
                "rule_id": v.rule, "severity": "error", "pointer": v.pointer, "message": v.message,
            })
        })
        .collect();
    let error =
        json_error("validation_failed", "validation failed").fields(json!({"findings": findings}));
    emitter.finish(build_error_event(error), 1)
}
