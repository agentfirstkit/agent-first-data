//! `set --text-prompt` on a real pseudo-terminal: what reaches the file, and
//! the state the terminal is left in however the question ends.

#![cfg(all(unix, feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const LIMIT: usize = 1024 * 1024;
const WAIT: Duration = Duration::from_secs(60);
const ORIGINAL: &str = "{\"token_secret\":\"old\"}\n";

fn pty() -> (File, File) {
    // Concurrent `openpty` calls fail on macOS.
    static ALLOCATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one_at_a_time = ALLOCATION.lock().unwrap();
    let (mut master, mut slave) = (0, 0);
    // SAFETY: both out-pointers are live; the optional arguments are null.
    let status = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    let failure = std::io::Error::last_os_error();
    assert_eq!(status, 0, "openpty: {failure}");
    for fd in [master, slave] {
        // SAFETY: `fd` was just opened here.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    // SAFETY: each descriptor is fresh and owned exactly once.
    unsafe {
        (
            File::from(OwnedFd::from_raw_fd(master)),
            File::from(OwnedFd::from_raw_fd(slave)),
        )
    }
}

struct Asked {
    status: ExitStatus,
    /// Everything the terminal showed.
    screen: Vec<u8>,
    file: String,
    restored: bool,
}

/// Run `set d.json /token_secret --text-prompt` with a new terminal as its
/// controlling terminal, and type `keys` once the question is on screen.
fn ask(keys: &[u8]) -> Asked {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("d.json"), ORIGINAL).unwrap();
    let (master, slave) = pty();
    let slave_fd = slave.as_raw_fd();
    // A shell leads the session and outlives the program, so that it can report
    // the terminal as the program left it.
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            r#"trap : INT QUIT; "$0" "$@"; status=$?; stty -a </dev/tty >modes; exit $status"#,
            env!("CARGO_BIN_EXE_afdata"),
        ])
        .args(["set", "d.json", "/token_secret", "--text-prompt"])
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            // A test runner started in the background hands down these two
            // ignored, and an ignored signal stays ignored by design.
            for signal in [libc::SIGINT, libc::SIGQUIT] {
                if libc::signal(signal, libc::SIG_DFL) == libc::SIG_ERR {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if libc::setsid() < 0 || libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();

    let mut reader = master.try_clone().unwrap();
    let (send, receive) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut chunk = [0_u8; 4096];
        while let Ok(read @ 1..) = reader.read(&mut chunk) {
            if send.send(chunk[..read].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut screen = Vec::new();
    while !screen.windows(7).any(|window| window == b"Value: ") {
        screen.extend(receive.recv_timeout(WAIT).expect("the question"));
    }
    // Written aside: a child that stops reading must not block the test.
    let mut writer = master.try_clone().unwrap();
    let keys = keys.to_vec();
    std::thread::spawn(move || {
        let _ = writer.write_all(&keys);
    });
    let deadline = Instant::now() + WAIT;
    let status = loop {
        screen.extend(receive.try_iter().flatten());
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the prompt never returned");
        std::thread::sleep(Duration::from_millis(5));
    };
    while let Ok(more) = receive.recv_timeout(Duration::from_millis(100)) {
        screen.extend(more);
    }
    Asked {
        status,
        screen,
        file: std::fs::read_to_string(dir.path().join("d.json")).unwrap(),
        restored: {
            let modes = std::fs::read_to_string(dir.path().join("modes")).unwrap();
            ["icanon", "isig", "echo"]
                .iter()
                .all(|mode| modes.split_whitespace().any(|word| word == *mode))
        },
    }
}

fn written(value: &str) -> String {
    format!("{{\"token_secret\":\"{value}\"}}\n")
}

fn shows(screen: &[u8], text: &str) -> bool {
    screen
        .windows(text.len())
        .any(|window| window == text.as_bytes())
}

#[test]
fn an_answer_is_written_without_being_shown() {
    let asked = ask(b"hunter2\n");
    assert!(asked.status.success());
    assert_eq!(asked.file, written("hunter2"));
    assert!(!shows(&asked.screen, "hunter2"));
    assert!(asked.restored);
}

#[test]
fn the_line_keeps_its_editing_keys() {
    // Erase takes one character, however many bytes; kill takes the line.
    let asked = ask("wrong\u{15}ab\u{e9}\u{7f}c\r".as_bytes());
    assert!(asked.status.success(), "{:?}", asked.status);
    assert_eq!(asked.file, written("abc"));
}

#[test]
fn an_answer_longer_than_a_terminal_line_arrives_whole() {
    let value = "k".repeat(16 * 1024);
    let asked = ask(format!("{value}\n").as_bytes());
    assert!(asked.status.success(), "{:?}", asked.status);
    assert_eq!(asked.file, written(&value));
    assert!(asked.restored);
}

#[test]
fn an_answer_over_the_limit_changes_nothing() {
    let asked = ask(format!("{}\n", "k".repeat(LIMIT + 1)).as_bytes());
    assert_eq!(asked.status.code(), Some(1));
    assert_eq!(asked.file, ORIGINAL);
    assert!(asked.restored);
}

#[test]
fn end_of_input_cancels_and_restores_the_terminal() {
    let asked = ask(b"\x04");
    assert_eq!(asked.status.code(), Some(1));
    assert_eq!(asked.file, ORIGINAL);
    assert!(asked.restored);
}

#[test]
fn an_interrupt_restores_the_terminal() {
    for (keys, signal) in [(b"abc\x03", libc::SIGINT), (b"abc\x1c", libc::SIGQUIT)] {
        let asked = ask(keys);
        assert_eq!(asked.status.code(), Some(128 + signal));
        assert_eq!(asked.file, ORIGINAL);
        assert!(asked.restored, "echo left off after signal {signal}");
    }
}
