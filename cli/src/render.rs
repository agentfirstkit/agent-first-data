use crate::input::json::{JsonInput, emit_parse_error, parse_json_or_jsonl};
use crate::input::read_input_or_stdin;
use crate::output::{build_error_event, write_raw};
use agent_first_data::{OutputFormat, OutputOptions, PlainStyle, ProcessEmitter, Redactor, render};
use std::path::Path;

pub(super) fn run(
    input: &Path,
    secret_names: &[String],
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let format = emitter.format();
    let text = match read_input_or_stdin(input, max_bytes) {
        Ok(text) => text,
        Err(builder) => return emitter.finish(build_error_event(*builder), 1),
    };
    let parsed = match parse_json_or_jsonl(&text) {
        Ok(parsed) => parsed,
        Err(err) => return emit_parse_error(err, emitter),
    };
    let output_options = OutputOptions {
        redaction: Redactor::new().secret_names(secret_names.iter().cloned()),
        style: PlainStyle::default(),
    };
    match parsed {
        JsonInput::Single(value) => {
            write_raw(emitter, render(&value, format, &output_options).as_bytes())
        }
        JsonInput::Lines(values) => {
            let mut out = String::new();
            for (idx, value) in values.iter().enumerate() {
                let rendered = render(value, format, &output_options);
                if idx > 0 && format == OutputFormat::Yaml {
                    out.push_str("---\n");
                    out.push_str(rendered.strip_prefix("---\n").unwrap_or(&rendered));
                } else {
                    out.push_str(&rendered);
                }
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            write_raw(emitter, out.as_bytes())
        }
    }
}
