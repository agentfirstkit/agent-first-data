use agent_first_data::cli::{ProcessEmitter, SourceError, ValueSource};
use agent_first_data::document::DocumentError;
use agent_first_data::file::{ExistingTarget, FileError, Unsupported};
use agent_first_data::{ErrorBuilder, Event, build_cli_error};

/// Raw bytes onto the result stream. A failed write is remembered by the
/// emitter and settled into the exit code by [`agent_first_data::cli::CliMain`].
pub(super) fn write_raw(emitter: &mut ProcessEmitter, bytes: &[u8]) -> u8 {
    let _settled_by_exit_code = emitter.write_raw(bytes);
    0
}

/// Build an error event without an `expect`. The error builders here always use
/// non-empty literal codes/messages and non-reserved fields, so `build()` cannot
/// actually fail; on the impossible error we fall back to `build_cli_error` so the
/// function stays total and panic-free.
pub(super) fn build_error_event(builder: ErrorBuilder) -> Event {
    match builder.build() {
        Ok(event) => event,
        Err(err) => build_cli_error(&err.to_string(), None),
    }
}

const RAISE_LIMIT: &str = "raise the limit with --max-input-bytes BYTES";

// A library error says what happened. What follows adds the option of this
// program that answers it.

/// A file failure in a command that takes `--max-input-bytes`.
pub(super) fn file_error(error: &FileError) -> ErrorBuilder {
    let limit = matches!(error, FileError::TooLarge { .. }).then_some(RAISE_LIMIT);
    ErrorBuilder::from(error).hint(limit)
}

/// An input that could not be read, by an option or operand that takes `-`.
pub(super) fn source_error(error: &SourceError) -> ErrorBuilder {
    let hint = match error {
        SourceError::File(FileError::Unsupported {
            reason: Unsupported::SpecialFile,
            ..
        }) => "pass `-` to read stdin",
        SourceError::File(error) => return file_error(error),
        SourceError::TooLarge { .. } => RAISE_LIMIT,
        _ => return error.into(),
    };
    ErrorBuilder::from(error).hint(hint)
}

/// A document failure. `input` is where the document came from, unless the
/// failure is about an address alone.
pub(super) fn document_error(error: &DocumentError, input: Option<&ValueSource>) -> ErrorBuilder {
    let builder = match error {
        // Names its own file.
        DocumentError::File(error) => return file_error(error),
        DocumentError::FormatUnknown { .. } => {
            ErrorBuilder::from(error).hint("pass --input-format FORMAT")
        }
        DocumentError::Parse(parse) if parse.detected_format.is_some() => {
            let format = parse.detected_format;
            if let Some(format) = format {
                let hint = format!("read it with --input-format {}", format.cli_name());
                ErrorBuilder::from(error).hint(hint.as_str())
            } else {
                error.into()
            }
        }
        _ => error.into(),
    };
    about(builder, input)
}

/// Name the input an error is about, as the library's own errors do: `file`
/// for a file, `source` for anything else.
pub(super) fn about(builder: ErrorBuilder, input: Option<&ValueSource>) -> ErrorBuilder {
    match input {
        None => builder,
        Some(source) => {
            let (name, value) = source.event_field();
            builder.field(name, value.into())
        }
    }
}

/// Publish a completed byte sequence. Stream sinks append, while an explicit
/// result file is installed in one operation after validation.
pub(crate) enum Publication {
    Stdout,
    Event,
    #[cfg(feature = "file")]
    File(agent_first_data::file::CheckedPath, ExistingTarget),
    #[cfg(not(feature = "file"))]
    File(std::path::PathBuf, ExistingTarget),
}

// Compare resolved directories even when neither output exists yet.
fn destination(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    if path.try_exists()? {
        return path.canonicalize();
    }
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    Ok(parent.canonicalize()?.join(name))
}

impl Publication {
    pub(crate) fn arg() -> agent_first_data::cli::ArgSpec {
        agent_first_data::cli::ArgSpec::option("--output-file", "FILE")
            .nonempty()
            .about("Publish atomically, refusing existing files unless --replace")
    }

    pub(crate) fn replace() -> agent_first_data::cli::ArgSpec {
        agent_first_data::cli::ArgSpec::flag("--replace")
            .about("Permit replacing an existing output file")
    }

    pub(crate) fn bind(
        args: &agent_first_data::cli::ResolvedInvocation,
    ) -> Result<Self, agent_first_data::cli::CliStop> {
        use agent_first_data::cli::CliStop;
        let supplied =
            |id| -> Result<bool, CliStop> { Ok(args.declares(id) && args.was_explicit(id)?) };
        let raw = supplied("raw")?;
        if !supplied("output_file")? {
            if supplied("replace")? || supplied("under")? || supplied("under_tmp")? {
                return Err(CliStop::invalid_argument(
                    "Missing destination",
                    "Specify --output-file",
                ));
            }
            if !raw && (supplied("to")? || supplied("reveal_secret")?) {
                return Err(CliStop::invalid_argument(
                    "Export option requires a destination",
                    "Use --raw or --output-file",
                ));
            }
            return Ok(if raw { Self::Stdout } else { Self::Event });
        }
        if raw {
            return Err(CliStop::invalid_argument(
                "Two export destinations",
                "Use --raw or --output-file",
            ));
        }
        let path = args.text("output_file")?;
        if args.output_plan().stdout_file().is_some() {
            return Err(agent_first_data::cli::CliStop::invalid_argument(
                "Two destinations for the same output",
                "Use --output-file to replace or --stdout-file to append",
            ));
        }
        if let Some(log) = args.output_plan().stderr_file() {
            let resolve = |p: &std::path::Path| {
                destination(p).map_err(|_| {
                    agent_first_data::cli::CliStop::invalid_argument(
                        "Cannot resolve output locations",
                        "Use existing directories for both files",
                    )
                })
            };
            if resolve(log)? == resolve(std::path::Path::new(path))? {
                return Err(agent_first_data::cli::CliStop::invalid_argument(
                    "Diagnostics and result share a file",
                    "Use a separate --stderr-file",
                ));
            }
        }
        let existing = if !args.flag("replace")? {
            ExistingTarget::Refuse
        } else {
            ExistingTarget::Replace
        };
        #[cfg(feature = "file")]
        let path = {
            let mut guard = agent_first_data::file::Guard::new();
            if supplied("under")? {
                guard = guard.under(args.text("under")?);
            }
            if supplied("under_tmp")? {
                guard = guard.under_tmp();
            }
            guard.check(path).map_err(|error| {
                let builder = ErrorBuilder::from(&error).field("argument_id", "output_file".into());
                CliStop::new(build_error_event(builder), 1)
            })?
        };
        #[cfg(not(feature = "file"))]
        let path = std::path::PathBuf::from(path);
        Ok(Self::File(path, existing))
    }

    /// A repeated scan must not feed the previous result back into the job.
    #[cfg(feature = "file")]
    pub(crate) fn protect_inputs(
        &self,
        paths: &[std::path::PathBuf],
    ) -> Result<(), crate::document::CommandError> {
        use crate::document::CommandError;
        let Self::File(output, _) = self else {
            return Ok(());
        };
        let resolve = |error: std::io::Error| {
            CommandError::runtime("file_resolution_failed", error.to_string())
        };
        let result = match output.as_path().canonicalize() {
            Ok(path) => path,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(resolve(e)),
        };
        for path in paths {
            if path.canonicalize().map_err(resolve)? == result {
                return Err(CommandError::runtime(
                    "output_is_input",
                    "The result file is also an input",
                )
                .field("file", path.display().to_string())
                .hint("Write outside the selection or narrow the input set"));
            }
        }
        Ok(())
    }

    pub(crate) fn publish_text(self, emitter: &mut ProcessEmitter, bytes: &[u8]) -> u8 {
        if matches!(self, Self::Event) {
            return match std::str::from_utf8(bytes) {
                Ok(value) => emitter.finish_result(serde_json::json!({"value":value})),
                Err(_) => crate::document::CommandError::runtime(
                    "invalid_utf8",
                    "Use --raw or --output-file for binary output",
                )
                .finish(None, emitter),
            };
        }
        self.publish(emitter, bytes)
    }

    pub(crate) fn publish(self, emitter: &mut ProcessEmitter, bytes: &[u8]) -> u8 {
        if matches!(self, Self::Event) {
            return match serde_json::from_slice::<serde_json::Value>(bytes) {
                Ok(value) => emitter.finish_result(serde_json::json!({"value":value})),
                Err(_) => crate::document::CommandError::runtime(
                    "invalid_output",
                    "Cannot represent the value as JSON",
                )
                .finish(None, emitter),
            };
        }
        let Self::File(path, existing) = self else {
            return write_raw(emitter, bytes);
        };
        let path = path.as_path();
        match agent_first_data::file::AtomicWrite::new(bytes)
            .existing_target(existing)
            .write(path)
        {
            Ok(()) => emitter.finish_result(
                serde_json::json!({"code":"published","file":path,"written_bytes":bytes.len()}),
            ),
            Err(e) => emitter.finish(build_error_event(ErrorBuilder::from(&e)), 1),
        }
    }
}
