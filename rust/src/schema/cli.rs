use std::path::Path;

use serde_json::json;

use super::{DEFAULT_MAX_BYTES, Findings, SchemaRegistry, SchemaViolation, read_input};
use crate::{
    ArgSpec, Combination, CommandSpec, OutputSpec, ProcessEmitter, ResolvedInvocation, json_error,
};

pub fn validate_cli_command(output: &OutputSpec) -> CommandSpec {
    CommandSpec::new(["validate"])
        .about("Identify and validate a document against a registered schema")
        .arg(
            ArgSpec::positional("input", 0, "FILE")
                .about("JSON, TOML, or YAML file, or - for stdin"),
        )
        .arg(
            ArgSpec::option_i64("--max-file-bytes", "BYTES")
                .range(1, i64::MAX)
                .default_i64(DEFAULT_MAX_BYTES as i64)
                .about("Largest input to read in bytes"),
        )
        .combination(
            Combination::new("validate")
                .action("validate")
                .required(["input"])
                .optional(["max_file_bytes"])
                .output(output.clone()),
        )
}

pub fn run_validate_cli(
    registry: &SchemaRegistry,
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let result = (|| {
        let invalid = |_| {
            vec![SchemaViolation::new(
                "invocation_invalid",
                "",
                "Invalid validation arguments",
            )]
        };
        let input = invocation.text("input").map_err(invalid)?;
        let limit = invocation.integer::<u64>("max_file_bytes").map_err(|_| {
            vec![SchemaViolation::new(
                "invocation_invalid",
                "",
                "Invalid input limit",
            )]
        })?;
        let path = (input != "-").then(|| Path::new(input));
        let value =
            read_input(path, std::io::stdin().lock(), limit).map_err(|error| vec![error])?;
        registry.validate_value(path, &value)
    })();
    emit_validation_result(result, emitter)
}

pub fn emit_validation_result(result: Result<(), Findings>, emitter: &mut ProcessEmitter) -> u8 {
    match result {
        Ok(()) => emitter.finish_result(json!({"ok": true, "findings": []})),
        Err(findings) => {
            let code = findings
                .first()
                .map_or("validation_failed", |finding| finding.code.as_str());
            emitter.finish(
                json_error(code, "Document validation failed")
                    .fields(json!({"findings": findings}))
                    .build()
                    .unwrap_or_else(|_| {
                        crate::cli_invocation_invalid_event("invalid validation finding code")
                    }),
                1,
            )
        }
    }
}
