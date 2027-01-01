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

const DEFAULT_OUTPUT_LIMIT: u64 = 16 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;

pub(super) fn spec(raw: &OutputSpec) -> CommandSpec {
    CommandSpec::new(["shell", "exec"])
        .about("Run PROGRAM directly and publish stdout only on the expected exit")
        .reference_note(
            "Use -- before PROGRAM and its arguments. Stdin is closed. In default mode \
             stderr is inherited and stdout must reach EOF before the deadline within \
             --max-output-bytes (default 16 MiB). With --quiet, both stdout and stderr are \
             buffered to a temporary file without a byte limit, discarded on the expected \
             exit, and replayed to stderr on failure; there is no default timeout unless \
             --timeout-ms is passed. Timeouts terminate the child and attempt to stop \
             descendants.",
        )
        .arg(
            ArgSpec::positional("argv", 0, "PROGRAM")
                .repeatable()
                .about("After --, program and args"),
        )
        .arg(
            ArgSpec::option("--timeout-ms", "MS")
                .integer_in(1..=86400000)
                .about("Wall time limit [30000; unlimited with --quiet]"),
        )
        .arg(
            ArgSpec::option("--max-output-bytes", "BYTES")
                .integer_in(1..=ArgSpec::MAX_INTEGER)
                .default_integer(DEFAULT_OUTPUT_LIMIT as i64)
                .about("Maximum captured stdout bytes"),
        )
        .arg(
            ArgSpec::flag("--quiet").about(
                "Silence stdout and stderr on expected exit; replay combined output to stderr on failure",
            ),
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
                .about("Capture stdout and publish only on expected exit")
                .required(["argv"])
                .optional([
                    "timeout_ms",
                    "max_output_bytes",
                    "expect_exit",
                    "output_file",
                    "replace",
                ])
                .output(raw.clone()),
        )
        .combination(
            Combination::new("run-quiet")
                .action("run")
                .about("Buffer stdout and stderr silently; replay to stderr only on failure")
                .required(["quiet", "argv"])
                .optional(["timeout_ms", "expect_exit"])
                .output(raw.clone()),
        )
}

pub(super) struct Run {
    program: std::ffi::OsString,
    args: Vec<String>,
    timeout: Option<Duration>,
    max_output_bytes: u64,
    quiet: bool,
    expected: i32,
    output: Publication,
}

pub(super) fn bind(a: &ResolvedInvocation) -> Result<Command, CliStop> {
    let mut args = crate::arguments::repeated_strings(a, "argv")?.into_iter();
    let program = args
        .next()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| CliStop::invalid_argument("Missing executable", "Supply -- PROGRAM"))?;
    let quiet = a.declares("quiet") && a.flag("quiet")?;
    let timeout_ms: Option<u64> = a.optional_integer("timeout_ms")?;
    let timeout = match (quiet, timeout_ms) {
        (_, Some(ms)) => Some(Duration::from_millis(ms)),
        (true, None) => None,
        (false, None) => Some(Duration::from_millis(DEFAULT_TIMEOUT_MS)),
    };
    let max_output_bytes = if a.declares("max_output_bytes") {
        a.integer("max_output_bytes")?
    } else {
        DEFAULT_OUTPUT_LIMIT
    };
    Ok(Command::Run(Run {
        program: program.into(),
        args: args.collect(),
        timeout,
        max_output_bytes,
        quiet,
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
        let quiet = self.quiet;
        match self.execute(None, false) {
            Ok((Publication::Event, data, _)) => {
                if quiet {
                    return emitter.finish_result(serde_json::json!({"exit_code": exit}));
                }
                match String::from_utf8(data) {
                    Ok(stdout) => {
                        emitter.finish_result(serde_json::json!({"stdout":stdout,"exit_code":exit}))
                    }
                    Err(_) => CommandError::runtime("invalid_utf8", "Use --raw for binary output")
                        .finish(None, emitter),
                }
            }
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
            timeout: Some(Duration::from_secs(30)),
            max_output_bytes: DEFAULT_OUTPUT_LIMIT,
            quiet: false,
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
        if self.quiet {
            return self.execute_quiet(input);
        }
        let io_error = |error: io::Error| CommandError::runtime("run_failed", error.to_string());
        let limit = self.max_output_bytes;
        let too_large = || {
            CommandError::runtime("run_output_too_large", "Child stdout limit exceeded")
                .field("limit_bytes", limit)
                .hint(
                    "raise the limit with --max-output-bytes BYTES, or pass --quiet to buffer \
                     output to a temporary file",
                )
        };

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
                .take(limit.saturating_add(1))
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
                    Ok(Ok(bytes)) if bytes.len() as u64 <= limit => data = Some(bytes),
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
                    return Err(unexpected_exit(status, self.expected));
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
            if let Some(timeout) = self.timeout {
                if start.elapsed() >= timeout {
                    if exit.is_none() {
                        stop(&mut child)
                    }
                    return Err(CommandError::runtime(
                        "run_timeout",
                        "Child exit and stdout EOF required before the deadline",
                    )
                    .field("timeout_ms", timeout.as_millis() as u64));
                }
                std::thread::sleep(
                    Duration::from_millis(5).min(timeout.saturating_sub(start.elapsed())),
                );
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn execute_quiet(
        self,
        input: Option<Vec<u8>>,
    ) -> Result<(Publication, Vec<u8>, bool), CommandError> {
        let io_error = |error: io::Error| CommandError::runtime("run_failed", error.to_string());
        let mut capture = tempfile::tempfile().map_err(io_error)?;
        let stdout_file = capture.try_clone().map_err(io_error)?;
        let stderr_file = capture.try_clone().map_err(io_error)?;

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
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .spawn()
            .map_err(io_error)?;

        let status = if let Some(timeout) = self.timeout {
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => {
                        if start.elapsed() >= timeout {
                            stop(&mut child);
                            replay_to_stderr(&mut capture);
                            return Err(CommandError::runtime(
                                "run_timeout",
                                "Child exit required before the deadline",
                            )
                            .field("timeout_ms", timeout.as_millis() as u64));
                        }
                        std::thread::sleep(
                            Duration::from_millis(5).min(timeout.saturating_sub(start.elapsed())),
                        );
                    }
                    Err(e) => {
                        stop(&mut child);
                        return Err(io_error(e));
                    }
                }
            }
        } else {
            child.wait().map_err(io_error)?
        };

        if status.code() != Some(self.expected) {
            replay_to_stderr(&mut capture);
            return Err(unexpected_exit(status, self.expected));
        }
        Ok((self.output, Vec::new(), true))
    }
}

fn unexpected_exit(status: std::process::ExitStatus, expected: i32) -> CommandError {
    let failure =
        CommandError::runtime("run_unexpected_exit", format!("Unexpected child {status}"))
            .field("expected_exit_code", expected)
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
    failure
}

/// Replay the child's buffered raw stdout+stderr (the `--quiet` equivalent of
/// `Stdio::inherit()`) before the structured failure event is emitted.
#[allow(clippy::disallowed_methods)]
fn replay_to_stderr(file: &mut std::fs::File) {
    if file.rewind().is_ok() {
        let stderr = io::stderr();
        let mut lock = stderr.lock();
        let _ = io::copy(file, &mut lock);
    }
}
