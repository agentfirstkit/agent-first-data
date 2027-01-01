//! Completion and event selection shared by predicates and collection commands.
use crate::document::CommandError as Error;
use agent_first_data::{decode_protocol_envelope, document::Value};
type ResultOf<T> = Result<T, Error>;

/// Only an explicit --from item source addresses the complete event.
#[derive(Clone, Copy)]
pub(crate) enum Selection {
    ResultEvent,
    ResultPayload,
    #[cfg(feature = "file")]
    Data {
        counted: bool,
    },
}

pub(crate) fn consume(
    text: &str,
    source: Selection,
    mut visit: impl FnMut(&Value) -> ResultOf<()>,
) -> ResultOf<()> {
    let mut complete = false;
    #[cfg(feature = "file")]
    let mut count = 0u64;
    let mut upstream = None;
    let mut selection = Ok(());
    for (index, line) in text.lines().enumerate() {
        let at = |error: Error| error.field("line", index + 1);
        if complete {
            return Err(at(Error::runtime(
                "stream_after_terminal",
                "Unexpected input after the terminal result",
            )));
        }
        let mut event = decode_protocol_envelope(line).map_err(|_| {
            at(Error::runtime(
                "stream_invalid_event",
                "Expected one protocol-v1 event per line",
            )
            .hint("Pass FILE or - directly for a JSON array"))
        })?;
        match event["kind"].as_str() {
            Some("log" | "progress") => (),
            Some("data") => {
                #[cfg(feature = "file")]
                {
                    count += 1;
                }
                // Keep reading to the terminal. A producer failure takes
                // precedence over selection errors in a partial response.
                if selection.is_ok() {
                    selection = match source {
                        #[cfg(feature = "file")]
                        Selection::Data { .. } => visit(&event["data"].take().into()).map_err(at),
                        Selection::ResultEvent | Selection::ResultPayload => {
                            Err(at(Error::runtime(
                                "stream_unexpected_data",
                                "Cannot discard data when consuming a result",
                            )))
                        }
                    };
                }
            }
            Some("result") => {
                #[cfg(feature = "file")]
                if matches!(source, Selection::Data { counted: true }) {
                    if event["result"].get("code").and_then(|v| v.as_str()) != Some("collection") {
                        return Err(at(Error::runtime("stream_expected_collection","Expected a collection terminal")
                            .hint("Use --result for a terminal value or --uncounted-events for an external data sequence")));
                    }
                    if event["result"].get("item_count").and_then(|v| v.as_u64()) != Some(count) {
                        return Err(at(Error::runtime(
                            "stream_count_mismatch",
                            "Terminal item_count must equal the number of data events",
                        )
                        .field("actual_count", count)));
                    }
                }
                complete = true;
                if selection.is_ok() {
                    selection = match source {
                        Selection::ResultEvent => visit(&event.into()).map_err(at),
                        Selection::ResultPayload => {
                            visit(&event["result"].take().into()).map_err(at)
                        }
                        #[cfg(feature = "file")]
                        Selection::Data { .. } => Ok(()),
                    };
                }
            }
            Some("error") => {
                let error = agent_first_data::Event::try_from(event).map_err(|_| {
                    at(Error::runtime(
                        "stream_invalid_event",
                        "Invalid error event",
                    ))
                })?;
                complete = true;
                upstream = Some(error);
            }
            _ => {
                return Err(at(Error::runtime(
                    "stream_invalid_event",
                    "Unknown event kind",
                )));
            }
        }
    }
    if !complete {
        return Err(Error::runtime(
            "stream_missing_terminal",
            "No terminal result. Upstream output is incomplete",
        ));
    }
    if let Some(error) = upstream {
        return Err(Error::Upstream(error));
    }
    selection
}
