//! Project one afdata child into its caller's event stream. Only the caller
//! publishes data and success. Never replay arbitrary process diagnostics.
use crate::command::Command;
use agent_first_data::{
    OutputFormat,
    cli::{
        ArgSpec, CliOutcome, CliStop, Combination, CommandSpec, OutputSpec, OutputTo,
        ProcessEmitter, ResolvedInvocation,
    },
    decode_protocol_envelope,
};
use std::{
    io::Read,
    process::{Command as Program, Stdio},
};

pub(super) fn spec() -> CommandSpec {
    CommandSpec::new(["shell","step"])
        .about("Run an internal afdata operation without publishing its data or success")
        .reference_note("For script authors. Supply -- followed by afdata arguments. The child uses its default output channels. Logs, progress and one failure go to the calling script's selected destination. The caller owns the final result.")
        .arg(ArgSpec::positional("argv",0,"ARG").repeatable().about("After --, subcommand and args with default output"))
        .combination(Combination::new("shell-step").action("shell_step").required(["argv"])
            .output(OutputSpec::protocol(["json","yaml","plain"],["split","stdout","stderr"],"json","split")))
}

pub(super) struct Step {
    args: Vec<String>,
}

pub(super) fn bind(a: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Step(Step {
        args: crate::arguments::repeated_strings(a, "argv")?,
    }))
}

impl Step {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        match self.execute(emitter) {
            Ok(status) => status,
            Err(stop) => {
                let (event, code) = stop.into_parts();
                emitter.finish(event, code)
            }
        }
    }

    fn execute(&self, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
        let fail = |code: &'static str, message: &'static str| {
            crate::document::CommandError::runtime(code, message).into_stop()
        };
        let unavailable = || fail("child_process_failed", "Could not run the afdata step");
        let invalid = || {
            fail(
                "child_invalid_output",
                "Expected only afdata diagnostics and at most one terminal error",
            )
        };
        let registry = crate::registry::build().map_err(|_| unavailable())?;
        let CliOutcome::Run(invocation) = registry
            .resolve_from(std::iter::once("afdata").chain(self.args.iter().map(String::as_str)))
            .map_err(|mut error| {
                if error.rule == agent_first_data::cli::CliErrorRule::UnknownCommand {
                    error.hint = "shell step runs afdata subcommands only; run `afdata --help` for subcommands, or use `afdata shell exec -- PROGRAM ...` for external programs".to_owned();
                }
                CliStop::from(error)
            })?
        else {
            return Err(CliStop::invalid_argument(
                "A step requires an operation",
                "Pass -- followed by afdata arguments",
            ));
        };
        let plan = invocation.output_plan();
        if plan.stdout_file().is_some()
            || plan.stderr_file().is_some()
            || plan
                .output_format()
                .is_some_and(|v| v != OutputFormat::Json)
            || plan.output_to().is_some_and(|v| v != OutputTo::Split)
            || invocation.action_id() == "shell_step"
        {
            return Err(CliStop::invalid_argument(
                "Invalid child operation or output routing",
                "Use default child output",
            ));
        }
        let mut child = Program::new(std::env::current_exe().map_err(|_| unavailable())?)
            .args(&self.args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| unavailable())?;
        let mut buf = Vec::new();
        let limit = agent_first_data::document::DEFAULT_MAX_BYTES;
        let read = child
            .stderr
            .take()
            .ok_or_else(unavailable)?
            .take(limit + 1)
            .read_to_end(&mut buf);
        if read.is_err() || buf.len() as u64 > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(invalid());
        }
        let status = child.wait().map_err(|_| unavailable())?;
        let mut terminal = None;
        for line in std::str::from_utf8(&buf).map_err(|_| invalid())?.lines() {
            if terminal.is_some() {
                return Err(invalid());
            }
            let event = decode_protocol_envelope(line).map_err(|_| invalid())?;
            match event["kind"].as_str() {
                Some("log" | "progress") => {
                    emitter.emit_validated_value(event).map_err(|_| invalid())?
                }
                Some("error") => terminal = Some(event),
                _ => return Err(invalid()),
            }
        }
        if let Some(error) = terminal {
            emitter.emit_validated_value(error).map_err(|_| invalid())?;
            return Ok(1);
        }
        if status.success() {
            return Ok(0);
        }
        Err(fail(
            "child_process_failed",
            "The afdata step failed without an error event",
        ))
    }
}
