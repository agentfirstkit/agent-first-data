use crate::input::read_records;
use crate::names::Names;
use crate::output::write_raw;
use agent_first_data::cli::ProcessEmitter;
use agent_first_data::document::{Format as DocumentFormat, Records};
use agent_first_data::{OutputFormat, render};
use std::path::Path;

pub(super) fn run(
    input: &Path,
    input_format: Option<DocumentFormat>,
    names: &Names,
    max_bytes: u64,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let format = emitter.format();
    let (records, _) = match read_records(input, input_format, max_bytes) {
        Ok(read) => read,
        Err(event) => return emitter.finish(*event, 1),
    };
    let redactor = names.redactor();
    match records {
        Records::Document(value) => {
            write_raw(emitter, render(&value, format, &redactor).as_bytes())
        }
        Records::Lines(values) => {
            let mut out = String::new();
            for (idx, value) in values.iter().enumerate() {
                let rendered = render(value, format, &redactor);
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
