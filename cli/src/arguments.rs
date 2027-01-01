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

#[cfg(feature = "file")]
pub(crate) fn expected(
    args: &ResolvedInvocation,
    id: &str,
) -> Result<Option<agent_first_data::document::Value>, CliStop> {
    args.optional_json_text(id)?
        .map(|text| {
            agent_first_data::document::value_from_type(
                agent_first_data::document::ValueType::Json,
                Some(text),
            )
            .map_err(|_| CliStop::invalid_argument("Invalid JSON", "Supply one JSON value"))
        })
        .transpose()
}
