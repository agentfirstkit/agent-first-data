use crate::advisories;
use crate::input::json::{JsonInput, emit_parse_error, parse_json_or_jsonl};
use crate::input::{read_document_input, read_input_or_stdin, require_compiled_format};
use crate::output::{build_error_event, document_error_builder};
use agent_first_data::document::Format as DocumentFormat;
use agent_first_data::{LintOptions, ProcessEmitter, json_error, json_result, lint_value};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn run(
    input: &Path,
    resolved: Option<DocumentFormat>,
    schema: bool,
    violations_only: bool,
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    if resolved.is_none()
        && let Err(error) = require_compiled_format(input)
    {
        return emitter.finish(build_error_event(document_error_builder(&error)), 1);
    }
    // An unrecognized extension or stdin defaults to JSON/JSONL.
    let effective = resolved
        .or_else(|| {
            if input == Path::new("-") {
                None
            } else {
                DocumentFormat::detect(input)
            }
        })
        .unwrap_or(DocumentFormat::Json);
    let untyped = Some(effective) == DocumentFormat::from_cli_name("dotenv")
        || Some(effective) == DocumentFormat::from_cli_name("ini");
    let mut options = LintOptions::new().untyped_text_scalars(untyped);
    if schema {
        options = options.schema_properties();
    }
    let mut violations = Vec::new();
    let mut advisories = Vec::new();
    let mut check = |value: &Value, prefix: &str| {
        let mut findings = lint_value(value, options);
        if !prefix.is_empty() {
            for finding in &mut findings {
                finding.pointer.insert_str(0, prefix);
            }
        }
        violations.extend(findings);
        if !violations_only {
            advisories.extend(advisories::advisories(value, prefix, schema, untyped));
        }
    };
    if effective == DocumentFormat::Json {
        let text = match read_input_or_stdin(input, max_bytes) {
            Ok(text) => text,
            Err(builder) => return emitter.finish(build_error_event(*builder), 1),
        };
        let parsed = match parse_json_or_jsonl(&text) {
            Ok(parsed) => parsed,
            Err(err) => return emit_parse_error(err, emitter),
        };
        match parsed {
            JsonInput::Single(value) => {
                check(&value, "");
            }
            JsonInput::Lines(values) => {
                for (idx, value) in values.iter().enumerate() {
                    check(value, &format!("/{}", idx + 1));
                }
            }
        }
    } else {
        let (value, _doc_format) = match read_document_input(input, Some(effective), max_bytes) {
            Ok(pair) => pair,
            Err(err) => {
                return emitter.finish(build_error_event(document_error_builder(&err)), 1);
            }
        };
        let json_value = match Value::try_from(value) {
            Ok(value) => value,
            Err(error) => {
                let event = build_error_event(json_error(error.code(), &error.redacted_message()));
                return emitter.finish(event, 1);
            }
        };
        check(&json_value, "");
    }
    if violations.is_empty() {
        let result =
            json_result(json!({"ok": true, "violations": violations, "advisories": advisories}));
        emitter.finish(result.build(), 0)
    } else {
        let error = json_error("lint_failed", "lint failed")
            .fields(json!({"violations": violations, "advisories": advisories}));
        emitter.finish(build_error_event(error), 1)
    }
}
