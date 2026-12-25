//! Closed-reader probe, run by `tests/closed_reader_e2e.sh`.
//!
//! Without an argument it writes a large raw payload to the process stdout,
//! then finishes with an `error` event and the intended exit code 3. With
//! `diagnostics` it sends progress to stderr first, then one data event to
//! stdout, then the same ending.

use agent_first_data::cli::{CliEmitter, OutputTo};
use agent_first_data::{OutputFormat, build_cli_error};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut emitter = CliEmitter::from_output_to(OutputTo::Split, OutputFormat::Json);
    if std::env::args().nth(1).as_deref() == Some("diagnostics") {
        let _ = emitter.emit_progress("one");
        let _ = emitter.emit_progress("two");
        let _ = emitter.emit_data("kept".into());
    } else {
        let _ = emitter.write_raw(&vec![b'x'; 2 * 1024 * 1024]);
    }
    ExitCode::from(emitter.finish(build_cli_error("intended failure", None), 3))
}
