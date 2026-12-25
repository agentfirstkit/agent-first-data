use agent_first_data::cli::{CliStop, ResolvedInvocation};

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
