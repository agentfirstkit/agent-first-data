use crate::document::CommandError;
use crate::input::{for_each_line_capped, named_input, read_records};
use crate::output::{about, build_error_event, document_error};
use agent_first_data::cli::ProcessEmitter;
use agent_first_data::document::{DocumentError, Format as DocumentFormat, ParseError};
use agent_first_data::lint::{LintOptions, lint_value};
use agent_first_data::{json_error, json_result};
use serde_json::json;
use std::path::Path;

pub(super) fn run(
    input: &Path,
    input_format: Option<DocumentFormat>,
    options: LintOptions,
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let source = named_input(input);
    let resolved_format = input_format.or_else(|| {
        if input == Path::new("-") {
            Some(DocumentFormat::Json)
        } else {
            DocumentFormat::for_path(input).ok()
        }
    });
    let checked = if resolved_format == Some(DocumentFormat::JsonLines) {
        let options = options.untyped_text_scalars(false);
        let mut violations = Vec::new();
        let mut record_index = 0usize;
        let streamed = for_each_line_capped(&source, max_bytes, |line_no, line| {
            if line.trim_ascii().is_empty() {
                return Ok(());
            }
            let doc_val = DocumentFormat::Json.load(line).map_err(|error| {
                let error = match error {
                    DocumentError::Parse(parse) => DocumentError::Parse(ParseError {
                        format: "JSON Lines",
                        line: Some(line_no),
                        ..parse
                    }),
                    other => other,
                };
                CommandError::Document(error)
            })?;
            let record = serde_json::Value::try_from(doc_val).map_err(CommandError::Document)?;
            for mut violation in lint_value(&record, &options) {
                violation.pointer.insert_str(0, &format!("/{record_index}"));
                violations.push(violation);
            }
            record_index += 1;
            Ok(())
        });
        if let Err(error) = streamed {
            if let CommandError::Document(DocumentError::Parse(parse)) = error {
                let builder = document_error(&parse.into(), Some(&source)).hint(Some(
                    "JSON Lines holds one JSON value per line; pass --input-format json for one \
                     document",
                ));
                return emitter.finish(build_error_event(builder), 1);
            }
            return error.finish(Some(&source), emitter);
        }
        violations.is_empty().then_some(()).ok_or(violations)
    } else {
        let (records, format) = match read_records(input, input_format, max_bytes) {
            Ok(read) => read,
            Err(event) => return emitter.finish(*event, 1),
        };
        let options = options.untyped_text_scalars(format.is_untyped_text());
        records.check(|record| {
            let violations = lint_value(record, &options);
            violations.is_empty().then_some(()).ok_or(violations)
        })
    };
    let Err(violations) = checked else {
        let (name, value) = source.event_field();
        let result = json_result(json!({"code": "lint_passed", name: value}));
        return emitter.finish(result.build(), 0);
    };
    // Only a value at odds with its suffix can be a name that meant something
    // else.
    let misfit = violations
        .iter()
        .any(|violation| violation.rule_id == "suffix_type_mismatch");
    let error = json_error("lint_failed", "lint failed")
        .hint(misfit.then_some(
            "a name's last words declare its value's type; correct the value, or rename a \
             field that means something else",
        ))
        .retryable(false)
        .fields(json!({"violations": violations}));
    emitter.finish(build_error_event(about(error, Some(&source))), 1)
}
