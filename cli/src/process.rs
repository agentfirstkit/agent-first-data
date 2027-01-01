//! Execute argv directly. A rejected child never publishes stdout.
use crate::{command::Command, document::CommandError, output::Publication};
use agent_first_data::cli::{
    ArgSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter, ResolvedInvocation,
};
use std::{
    io::{self, Read, Seek},
    process::{Command as Program, Stdio},
    time::{Duration, Instant},
};

pub(super) fn spec(raw: &OutputSpec) -> CommandSpec {
    CommandSpec::new(["shell", "exec"])
        .about("Run PROGRAM directly and publish stdout only on the expected exit")
        .reference_note(
            "Use -- before PROGRAM and its arguments. Stdin is closed and stderr \
             inherited. Stdout must reach EOF before the deadline, with a 16 MiB \
             acceptance limit. Timeouts terminate the child and attempt to stop \
             descendants.",
        )
        .arg(
            ArgSpec::positional("argv", 0, "PROGRAM")
                .repeatable()
                .about("After --, program and args. Stdout limit 16 MiB"),
        )
        .arg(
            ArgSpec::option("--timeout-ms", "MS")
                .integer_in(1..=86400000)
                .default_integer(30000)
                .about("Wall time limit"),
        )
        .arg(
            ArgSpec::option("--expect-exit", "CODE")
                .integer_in(0..=255)
                .default_integer(0)
                .about("Accepted exit status"),
        )
        .arg(Publication::arg())
        .arg(Publication::replace())
        .combination(
            Combination::new("run")
                .action("run")
                .required(["argv"])
                .optional(["timeout_ms", "expect_exit", "output_file", "replace"])
                .output(raw.clone()),
        )
}

pub(super) struct Run {
    program: std::ffi::OsString,
    args: Vec<String>,
    timeout: Duration,
    expected: i32,
    output: Publication,
}

pub(super) fn bind(a: &ResolvedInvocation) -> Result<Command, CliStop> {
    let mut args = crate::arguments::repeated_strings(a, "argv")?.into_iter();
    let program = args
        .next()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| CliStop::invalid_argument("Missing executable", "Supply -- PROGRAM"))?;
    Ok(Command::Run(Run {
        program: program.into(),
        args: args.collect(),
        timeout: Duration::from_millis(a.integer("timeout_ms")?),
        output: Publication::bind(a)?,
        expected: a.integer("expect_exit")?,
    }))
}

fn stop(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(pid) = i32::try_from(child.id()) {
        // SAFETY: the child was launched in its own group and has not been reaped.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        let _ = Program::new(std::path::PathBuf::from(root).join("System32/taskkill.exe"))
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .output();
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Run {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let exit = self.expected;
        match self.execute(None, false) {
            Ok((Publication::Event, data, _)) => match String::from_utf8(data) {
                Ok(stdout) => {
                    emitter.finish_result(serde_json::json!({"stdout":stdout,"exit_code":exit}))
                }
                Err(_) => CommandError::runtime("invalid_utf8", "Use --raw for binary output")
                    .finish(None, emitter),
            },
            Ok((output, data, _)) => output.publish_text(emitter, &data),
            Err(error) => error.finish(None, emitter),
        }
    }
    pub(super) fn stage(
        program: std::path::PathBuf,
        args: Vec<String>,
        input: Option<Vec<u8>>,
        predicate: bool,
    ) -> Result<(Vec<u8>, bool), CommandError> {
        let run = Self {
            program: program.into_os_string(),
            args,
            timeout: Duration::from_secs(30),
            expected: 0,
            output: Publication::Stdout,
        };
        run.execute(input, predicate)
            .map(|(_, stdout, ok)| (stdout, ok))
    }

    fn execute(
        self,
        input: Option<Vec<u8>>,
        predicate: bool,
    ) -> Result<(Publication, Vec<u8>, bool), CommandError> {
        let io_error = |error: io::Error| CommandError::runtime("run_failed", error.to_string());
        let too_large = || {
            CommandError::runtime("run_output_too_large", "Child stdout limit exceeded")
                .field("limit_bytes", LIMIT)
        };
        const LIMIT: u64 = 16 * 1024 * 1024;

        let mut cmd = Program::new(self.program);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let start = Instant::now();
        let stdin = if let Some(bytes) = input {
            use std::io::Write;
            let mut stream = tempfile::tempfile().map_err(io_error)?;
            stream.write_all(&bytes).map_err(io_error)?;
            stream.rewind().map_err(io_error)?;
            Stdio::from(stream)
        } else {
            Stdio::null()
        };
        let mut child = cmd
            .args(self.args)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(io_error)?;
        let Some(stdout) = child.stdout.take() else {
            stop(&mut child);
            return Err(io_error(io::Error::other("Missing stdout pipe")));
        };
        // Drain concurrently so a full pipe cannot deadlock wait. EOF is a
        // second completion condition, independent of the direct child's exit.
        let (send, recv) = std::sync::mpsc::channel();
        if let Err(error) = std::thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            let result = stdout
                .take(LIMIT + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes);
            let _ = send.send(result);
        }) {
            stop(&mut child);
            return Err(io_error(error));
        }
        let mut exit = None;
        let mut data = None;
        loop {
            if exit.is_none() {
                match child.try_wait() {
                    Ok(status) => exit = status,
                    Err(e) => {
                        stop(&mut child);
                        return Err(io_error(e));
                    }
                }
            }
            if data.is_none() {
                match recv.try_recv() {
                    Ok(Ok(bytes)) if bytes.len() as u64 <= LIMIT => data = Some(bytes),
                    Err(std::sync::mpsc::TryRecvError::Empty) => (),
                    other => {
                        if exit.is_none() {
                            stop(&mut child)
                        }
                        return Err(match other {
                            Ok(Ok(_)) => too_large(),
                            Ok(Err(e)) => io_error(e),
                            Err(_) => io_error(io::Error::other("Output reader failed")),
                        });
                    }
                }
            }
            if let (Some(status), Some(bytes)) = (exit, &mut data) {
                if status.code() != Some(self.expected) {
                    let failure = CommandError::runtime(
                        "run_unexpected_exit",
                        format!("Unexpected child {status}"),
                    )
                    .field("expected_exit_code", self.expected)
                    .field("exit_code", status.code());
                    #[cfg(unix)]
                    let failure = {
                        use std::os::unix::process::ExitStatusExt;
                        if let Some(signal) = status.signal() {
                            failure.field("signal", signal)
                        } else {
                            failure
                        }
                    };
                    return Err(failure);
                }
                let answer = if predicate {
                    match bytes.as_slice() {
                        b"true" => true,
                        b"false" => false,
                        _ => {
                            return Err(CommandError::runtime(
                                "invalid_boolean",
                                "Expected true or false",
                            ));
                        }
                    }
                } else {
                    true
                };
                return Ok((self.output, std::mem::take(bytes), answer));
            }
            if start.elapsed() >= self.timeout {
                if exit.is_none() {
                    stop(&mut child)
                }
                return Err(CommandError::runtime(
                    "run_timeout",
                    "Child exit and stdout EOF required before the deadline",
                )
                .field("timeout_ms", self.timeout.as_millis() as u64));
            }
            std::thread::sleep(
                Duration::from_millis(5).min(self.timeout.saturating_sub(start.elapsed())),
            );
        }
    }
}
