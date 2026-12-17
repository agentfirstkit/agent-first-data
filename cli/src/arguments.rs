use agent_first_data::{CliStop, ResolvedInvocation};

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
