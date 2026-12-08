use super::{CommandError, compact_json_line, parse_embedded_json};
use crate::arguments::{repeated_strings, unique_pairs};
use agent_first_data::document::join_path;
use agent_first_data::{CliStop, ResolvedInvocation};
use serde_json::Value;
use std::collections::HashSet;

pub(crate) fn bind_path(invocation: &ResolvedInvocation) -> Result<Vec<u8>, CliStop> {
    let segments = repeated_strings(invocation, "segment")?;
    let path = join_path(&segments);
    if path.is_empty() {
        return Err(CliStop::invalid_argument(
            "SEGMENT values must form a nonempty dot-path",
            "provide a nonempty segment or two or more segments",
        ));
    }
    Ok(path.into_bytes())
}

/// `object`: argv-built JSON object. `FIELD=VALUE` is a string, `--json
/// FIELD=JSON` embeds parsed JSON; keys are literal (a `.` is not a path) and
/// split at the first `=`, as in `add`. Nothing is redacted: every byte came
/// from the caller's own argv. A `_secret` key is accepted exactly as `set`
/// accepts a bare VALUE for one; only `set --secret-from` keeps a secret out
/// of argv.
pub(crate) fn bind_object(invocation: &ResolvedInvocation) -> Result<Vec<u8>, CliStop> {
    let mut seen = HashSet::new();
    let strings = unique_pairs(invocation.key_values("fields")?, &mut seen)?;
    let embedded = unique_pairs(invocation.key_values("json")?, &mut seen)?;
    let mut object = serde_json::Map::new();
    for (name, value) in strings {
        object.insert(name, Value::String(value));
    }
    for (name, text) in embedded {
        let value = parse_embedded_json(&text, &format!("--json value for `{name}`"))?;
        object.insert(name, value);
    }
    compact_json_line(&Value::Object(object)).map_err(CommandError::into_stop)
}

/// `array`: argv-built JSON array; each VALUE is a string unless `--json`
/// parses every one as JSON text.
pub(crate) fn bind_array(invocation: &ResolvedInvocation) -> Result<Vec<u8>, CliStop> {
    let as_json = invocation.flag("json")?;
    let mut items = Vec::new();
    for value in invocation.texts("values")? {
        items.push(if as_json {
            parse_embedded_json(value, "array element")?
        } else {
            Value::String(value.to_string())
        });
    }
    compact_json_line(&Value::Array(items)).map_err(CommandError::into_stop)
}
