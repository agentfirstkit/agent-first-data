use agent_first_data::{CliStop, ResolvedInvocation};

use std::collections::HashSet;

pub(super) fn optional_string(
    invocation: &ResolvedInvocation,
    id: &str,
) -> Result<Option<String>, CliStop> {
    Ok(invocation.optional_text(id)?.map(str::to_owned))
}

pub(super) fn repeated_strings(
    invocation: &ResolvedInvocation,
    id: &str,
) -> Result<Vec<String>, CliStop> {
    Ok(invocation
        .texts(id)?
        .into_iter()
        .map(str::to_owned)
        .collect())
}

/// A text value that must not be empty, a constraint the registry's types do
/// not express.
pub(super) fn nonempty_text<'a>(
    invocation: &'a ResolvedInvocation,
    id: &str,
    message: &str,
    hint: &str,
) -> Result<&'a str, CliStop> {
    match invocation.text(id)? {
        "" => Err(CliStop::invalid_argument(message, hint)),
        text => Ok(text),
    }
}

/// Repeated `KEY=VALUE` pairs, refusing a key given twice — which would
/// otherwise keep only its last value.
pub(super) fn unique_pairs<'a>(
    pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    seen: &mut HashSet<&'a str>,
) -> Result<Vec<(String, String)>, CliStop> {
    let mut out = Vec::new();
    for (name, value) in pairs {
        if !seen.insert(name) {
            return Err(CliStop::invalid_argument(
                &format!("field `{name}` is given more than once"),
                "give each field once",
            ));
        }
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}
