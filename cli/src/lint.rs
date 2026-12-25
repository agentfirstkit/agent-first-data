use crate::input::{named_input, read_records};
use crate::output::{about, build_error_event};
use agent_first_data::cli::ProcessEmitter;
use agent_first_data::document::Format as DocumentFormat;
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
    let (records, format) = match read_records(input, input_format, max_bytes) {
        Ok(read) => read,
        Err(event) => return emitter.finish(*event, 1),
    };
    let source = named_input(input);
    let options = options.untyped_text_scalars(format.is_untyped_text());
    let checked = records.check(|record| {
        let violations = lint_value(record, &options);
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    });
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
