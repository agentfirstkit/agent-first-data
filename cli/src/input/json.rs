use crate::output::build_error_event;
use agent_first_data::document::Format as DocumentFormat;
use agent_first_data::{ProcessEmitter, json_error};
use serde_json::{Value, json};

pub(crate) enum JsonInput {
    Single(Value),
    Lines(Vec<Value>),
}

pub(crate) struct JsonParseError {
    code: &'static str,
    message: String,
    hint: Option<String>,
    line: Option<usize>,
}

pub(crate) fn parse_json_or_jsonl(text: &str) -> Result<JsonInput, JsonParseError> {
    if text.trim().is_empty() {
        return Err(JsonParseError {
            code: "json_parse_failed",
            message: "input is empty".to_string(),
            hint: Some("provide a JSON value or JSONL stream".to_string()),
            line: None,
        });
    }
    match strict_json(text) {
        Ok(value) => Ok(JsonInput::Single(value)),
        Err(whole_error) => {
            let mut values = Vec::new();
            for (idx, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                match strict_json(line) {
                    Ok(value) => values.push(value),
                    Err(line_error) => {
                        return Err(JsonParseError {
                            code: "jsonl_parse_failed",
                            message: format!("line {} is not valid JSON: {line_error}", idx + 1),
                            hint: Some(format!("complete JSON parse failed first: {whole_error}")),
                            line: Some(idx + 1),
                        });
                    }
                }
            }
            if values.is_empty() {
                Err(JsonParseError {
                    code: "json_parse_failed",
                    message: whole_error.to_string(),
                    hint: Some("provide a JSON value or JSONL stream".to_string()),
                    line: None,
                })
            } else {
                Ok(JsonInput::Lines(values))
            }
        }
    }
}
/// JSON as the document reader accepts it: a repeated key is refused rather
/// than resolved by keeping the last one.
fn strict_json(text: &str) -> Result<Value, String> {
    DocumentFormat::Json
        .load(text)
        .map_err(|error| error.to_string())?;
    serde_json::from_str(text).map_err(|error| error.to_string())
}

pub(crate) fn emit_parse_error(err: JsonParseError, emitter: &mut ProcessEmitter) -> u8 {
    let mut fields = serde_json::Map::new();
    if let Some(line) = err.line {
        fields.insert("line".to_string(), json!(line));
    }
    let mut builder = json_error(err.code, &err.message);
    if let Some(hint) = err.hint.as_deref() {
        builder = builder.hint(hint);
    }
    builder = builder.fields(Value::Object(fields));
    emitter.finish(build_error_event(builder), 1)
}
