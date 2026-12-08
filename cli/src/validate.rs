use crate::input::json::{JsonInput, emit_parse_error, parse_json_or_jsonl};
use crate::input::read_input_or_stdin;
use crate::output::build_error_event;
use agent_first_data::document::Format as DocumentFormat;
use agent_first_data::{
    ProcessEmitter, ProtocolViolation, json_error, json_result, validate_protocol_event,
    validate_protocol_stream,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn run(
    input: &Path,
    schema: Option<&Path>,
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
    if let Some(schema) = schema {
        let result = validate_local_schema(path, &text, schema, max_bytes);
        return agent_first_data::schema::emit_validation_result(result, emitter);
    }
    let parsed = parse_json_or_jsonl(&text);
    if !strict
        && !per_event
        && let Some(result) = recognize_schema_input(path, &text, parsed.as_ref().ok())
    {
        return agent_first_data::schema::emit_validation_result(result, emitter);
    }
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
    schema_path: &Path,
    max_bytes: u64,
) -> Result<(), agent_first_data::schema::Findings> {
    use agent_first_data::schema::{Schema, SchemaViolation, parse_input};

    let source = agent_first_data::document::read_capped_file(
        schema_path,
        max_bytes,
        agent_first_data::document::SymlinkPolicy::Follow,
    )
    .map_err(|_| {
        vec![SchemaViolation::new(
            "schema_definition_unreadable",
            "",
            "Could not read the local schema within the input limit",
        )]
    })?;
    let schema = Schema::standalone(&source).map_err(|error| vec![error])?;
    let value =
        parse_input(text, path.and_then(DocumentFormat::detect)).map_err(|error| vec![error])?;
    schema.validate(&value)
}

fn recognize_schema_input(
    path: Option<&Path>,
    text: &str,
    parsed: Option<&JsonInput>,
) -> Option<Result<(), agent_first_data::schema::Findings>> {
    use agent_first_data::schema::{Schema, SchemaRegistry, parse_input};

    let format = path.and_then(DocumentFormat::detect);
    let structured_file = format.is_some_and(|format| format != DocumentFormat::Json);
    let draft;
    let value = match parsed {
        Some(JsonInput::Lines(_)) => return None,
        Some(JsonInput::Single(value)) => value,
        None => {
            draft = match parse_input(text, format) {
                Ok(value) => value,
                Err(error) if structured_file => return Some(Err(vec![error])),
                Err(_) => return None,
            };
            &draft
        }
    };
    let protocol_event = parsed.is_some() && (value.is_array() || value.get("kind").is_some());
    let registry = (|| {
        let help = Schema::from_json(include_str!("../../spec/cli-help-v2.schema.json"))?
            .fingerprint(|value| {
                value.pointer("/result/help/schema").and_then(Value::as_str) == Some("cli-help-v2")
            });
        SchemaRegistry::new()
            .with(Schema::from_json(include_str!(
                "../../spec/cli-spec-v1.schema.json"
            ))?)?
            .with(help)
    })();
    let registry = match registry {
        Ok(registry) => registry,
        Err(error) => return Some(Err(vec![error])),
    };
    let recognized = registry.identify(path, value);
    if recognized
        .as_ref()
        .is_ok_and(|schema| schema.id().ends_with("/cli-help-v2.schema.json"))
        || (!protocol_event
            && ((parsed.is_none() && structured_file)
                || value.get("$schema").is_some()
                || recognized
                    .err()
                    .is_none_or(|error| error.code == "schema_ambiguous")))
    {
        return Some(registry.validate_value(path, value));
    }
    None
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
