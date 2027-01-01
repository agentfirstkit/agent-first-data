//! Completion and event selection shared by predicates and collection commands.
use crate::document::CommandError as Error;
#[cfg(feature = "file")]
use agent_first_data::cli::ValueSource;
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

struct StreamState {
    source: Selection,
    complete: bool,
    #[cfg(feature = "file")]
    count: u64,
    upstream: Option<agent_first_data::Event>,
    selection: ResultOf<()>,
}

impl StreamState {
    fn new(source: Selection) -> Self {
        Self {
            source,
            complete: false,
            #[cfg(feature = "file")]
            count: 0,
            upstream: None,
            selection: Ok(()),
        }
    }

    fn push_line(
        &mut self,
        line_no: usize,
        line: &str,
        visit: &mut impl FnMut(&Value) -> ResultOf<()>,
    ) -> ResultOf<()> {
        let at = |error: Error| error.field("line", line_no);
        if self.complete {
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
                    self.count += 1;
                }
                // Keep reading to the terminal. A producer failure takes
                // precedence over selection errors in a partial response.
                if self.selection.is_ok() {
                    self.selection = match self.source {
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
                if matches!(self.source, Selection::Data { counted: true }) {
                    if event["result"].get("code").and_then(|v| v.as_str()) != Some("collection") {
                        return Err(at(Error::runtime("stream_expected_collection","Expected a collection terminal")
                            .hint("Use --result for a terminal value or --uncounted-events for an external data sequence")));
                    }
                    if event["result"].get("item_count").and_then(|v| v.as_u64())
                        != Some(self.count)
                    {
                        return Err(at(Error::runtime(
                            "stream_count_mismatch",
                            "Terminal item_count must equal the number of data events",
                        )
                        .field("actual_count", self.count)));
                    }
                }
                self.complete = true;
                if self.selection.is_ok() {
                    self.selection = match self.source {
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
                self.complete = true;
                self.upstream = Some(error);
            }
            _ => {
                return Err(at(Error::runtime(
                    "stream_invalid_event",
                    "Unknown event kind",
                )));
            }
        }
        Ok(())
    }

    fn finish(self) -> ResultOf<()> {
        if !self.complete {
            return Err(Error::runtime(
                "stream_missing_terminal",
                "No terminal result. Upstream output is incomplete",
            ));
        }
        if let Some(error) = self.upstream {
            return Err(Error::Upstream(error));
        }
        self.selection
    }
}

pub(crate) fn consume(
    text: &str,
    source: Selection,
    mut visit: impl FnMut(&Value) -> ResultOf<()>,
) -> ResultOf<()> {
    let mut state = StreamState::new(source);
    for (index, line) in text.lines().enumerate() {
        state.push_line(index + 1, line, &mut visit)?;
    }
    state.finish()
}

#[cfg(feature = "file")]
pub(crate) fn consume_streaming(
    input: &ValueSource,
    max_line_bytes: u64,
    source: Selection,
    mut visit: impl FnMut(&Value) -> ResultOf<()>,
) -> ResultOf<()> {
    let mut state = StreamState::new(source);
    crate::input::for_each_line_capped(input, max_line_bytes, |line_no, line| {
        state.push_line(line_no, line, &mut visit)
    })
    .map_err(|error| match error {
        Error::Document(agent_first_data::document::DocumentError::File(
            agent_first_data::file::FileError::NotUtf8 { .. },
        )) => Error::runtime("stream_invalid_utf8", "Expected UTF-8 events"),
        other => other,
    })?;
    state.finish()
}
