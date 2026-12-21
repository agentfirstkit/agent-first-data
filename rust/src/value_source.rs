//! Reading a value from the source the caller chose, and the policy that
//! separates a printable value from a credential.
//!
//! Which sources a command offers is declared in the CLI core, one option per
//! channel ([`crate::cli_spec::SourcedArg`]). This is the other half: doing the
//! read, and deciding what may then be done with the result.
//!
//! Nothing about a source is specific to secrets. What differs is what may be
//! done with the result, and that difference is carried by the *return type*
//! rather than by a flag someone can forget:
//!
//! - [`ValueSource::read`] answers a [`String`].
//! - [`ValueSource::read_secret`] answers a
//!   [`SecretString`](crate::secret::SecretString), which cannot be
//!   printed, logged, or serialized without calling `expose_secret` or
//!   `serialize_exposed`.
//!
//! Every source yields UTF-8 text verbatim. Selecting a value inside a document
//! is the document layer's job, not a source's. Every read is capped: an
//! unbounded read of a caller-named path is a denial of service regardless of
//! what the bytes turn out to be.

use crate::cli_spec::{SourceError, ValueSource};
use crate::secret::SecretString;
use zeroize::Zeroize as _;

/// 16 MiB read limit for file-backed value sources, and the CLI's default
/// document budget.
///
/// Library callers of [`DocumentFile::open_capped`] choose their own budget.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Credential streams and prompts retain their smaller bound.
const MAX_STREAM_BYTES: usize = 1024 * 1024;

type Result<T> = std::result::Result<T, SourceError>;

impl ValueSource {
    /// Read the value.
    ///
    pub fn read(&self) -> Result<String> {
        self.read_capped(MAX_FILE_BYTES)
    }

    /// Read a printable value with a caller-selected byte limit.
    pub fn read_capped(&self, max_bytes: u64) -> Result<String> {
        read_with(self, max_bytes, max_bytes)
    }

    /// Read the value as a secret.
    ///
    /// The result cannot be printed without [`SecretString::expose_secret`],
    /// and streams and prompts keep a 1 MiB bound.
    ///
    /// A read that fails after bytes arrived — over the cap, not UTF-8 —
    /// zeroes them before reporting the error. What the read cannot reach
    /// stays outside that promise: the process environment a variable is
    /// copied from, the argument vector a literal came from, and an earlier
    /// allocation left behind when a growing read buffer was reallocated.
    pub fn read_secret(&self) -> Result<SecretString> {
        read_with(self, MAX_FILE_BYTES, MAX_STREAM_BYTES as u64).map(SecretString::new)
    }
}

/// `stream_bytes` bounds what arrives over a pipe or descriptor.
fn read_with(source: &ValueSource, max_bytes: u64, stream_bytes: u64) -> Result<String> {
    let value = match source {
        ValueSource::Literal(value) => Ok(value.clone()),
        ValueSource::Env(name) => std::env::var(name).map_err(|error| {
            let reason = match error {
                std::env::VarError::NotPresent => "is unset",
                std::env::VarError::NotUnicode(_) => "is not valid UTF-8",
            };
            SourceError::unreadable(format!("environment variable `{name}` {reason}"))
        }),
        ValueSource::File(path) => crate::document::file::read_capped_file(
            path,
            max_bytes,
            crate::document::SymlinkPolicy::Follow,
        )
        .map_err(|error| match error {
            crate::document::DocumentError::TooLarge { .. } => {
                SourceError::too_large(error.redacted_message())
            }
            _ => SourceError::unreadable(error.redacted_message()),
        }),
        ValueSource::Stdin => {
            read_stream_with_limit(std::io::stdin().lock(), "stdin", stream_bytes)
        }
        ValueSource::Fd(number) => read_fd(*number, stream_bytes),
        ValueSource::Prompt => read_prompt(),
    }?;
    if value.len() as u64 > max_bytes {
        let mut value = value;
        value.zeroize();
        return Err(SourceError::too_large(format!(
            "source value exceeds {max_bytes} bytes"
        )));
    }
    Ok(value)
}

/// Bytes a failed read received are wiped before the error is reported: the
/// same read serves [`ValueSource::read_secret`].
fn utf8_or_wipe(bytes: Vec<u8>, message: impl FnOnce() -> SourceError) -> Result<String> {
    String::from_utf8(bytes).map_err(|error| {
        error.into_bytes().zeroize();
        message()
    })
}

/// Verbatim, including any trailing newline: a value may legitimately end in
/// whitespace, and this crate cannot tell that from a shell that added one.
/// Use `printf '%s'` rather than `echo`.
fn read_stream_with_limit<R: std::io::Read>(
    reader: R,
    source: &str,
    max_bytes: u64,
) -> Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    if let Err(error) = reader
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
    {
        bytes.zeroize();
        return Err(SourceError::unreadable(format!(
            "read from {source}: {error}"
        )));
    }
    if bytes.len() as u64 > max_bytes {
        bytes.zeroize();
        return Err(SourceError::too_large(format!(
            "{source} exceeds {max_bytes} bytes"
        )));
    }
    utf8_or_wipe(bytes, || {
        SourceError::unreadable(format!("{source} must carry valid UTF-8"))
    })
}

#[cfg(unix)]
fn read_fd(number: i32, max_bytes: u64) -> Result<String> {
    #[cfg(feature = "libc")]
    let file = {
        use std::os::fd::FromRawFd;

        // Duplicate the caller-owned descriptor: `read(&self)` must not close
        // a handle it did not create, and leaving the number in `ValueSource`
        // after closing it could make a later call read an unrelated descriptor
        // that the process reused.
        // SAFETY: `dup` accepts any integer and reports an invalid descriptor as
        // `-1`. `from_raw_fd` is called only for the new descriptor it returned.
        let duplicated = unsafe { libc::dup(number) };
        if duplicated < 0 {
            return Err(SourceError::unreadable(format!(
                "open file descriptor {number}: {}",
                std::io::Error::last_os_error()
            )));
        }
        // SAFETY: `duplicated` is a fresh owned descriptor from successful
        // `dup`, transferred exactly once into `File`.
        unsafe { std::fs::File::from_raw_fd(duplicated) }
    };
    #[cfg(not(feature = "libc"))]
    let file = std::fs::File::open(format!("/dev/fd/{number}")).map_err(|error| {
        SourceError::unreadable(format!("open file descriptor {number}: {error}"))
    })?;
    read_stream_with_limit(file, "file descriptor", max_bytes)
}

#[cfg(not(unix))]
fn read_fd(_number: i32, _max_bytes: u64) -> Result<String> {
    Err(SourceError::unreadable(
        "the `fd` source is unsupported on this platform",
    ))
}

#[cfg(all(unix, feature = "libc"))]
fn read_prompt() -> Result<String> {
    use std::io::Write;

    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|error| {
            SourceError::unreadable(format!("open the controlling terminal: {error}"))
        })?;
    let restore_tty = tty.try_clone().map_err(|error| {
        SourceError::unreadable(format!("prepare terminal echo restoration: {error}"))
    })?;
    // Armed before the terminal changes and dropped after it is put back, so no
    // interrupt can leave it silent.
    let _interrupts = terminal_attributes(&tty)
        .and_then(|original| InterruptGuard::arm(&tty, original))
        .map_err(|error| SourceError::unreadable(format!("prepare for interrupts: {error}")))?;
    let original = disable_terminal_echo(&tty)
        .map_err(|error| SourceError::unreadable(format!("disable terminal echo: {error}")))?;
    let _echo = EchoGuard {
        tty: restore_tty,
        original,
    };
    write!(tty, "Value: ")
        .map_err(|error| SourceError::unreadable(format!("write the prompt: {error}")))?;
    let value = read_terminal_line(
        &mut tty,
        original.c_cc[libc::VERASE],
        original.c_cc[libc::VKILL],
        original.c_cc[libc::VEOF],
    );
    // The newline the person typed is the terminator, not part of the value.
    let _ = writeln!(tty);
    value
}

// Reading a secret with the echo still on is not a degraded read, it is the
// wrong one — the value ends up on the screen and in whatever recorded it. So a
// build that cannot turn echo off refuses the source instead.
#[cfg(all(unix, not(feature = "libc")))]
fn read_prompt() -> Result<String> {
    Err(SourceError::unreadable(
        "the `prompt` source needs Cargo feature `libc` to turn terminal echo off",
    ))
}

#[cfg(windows)]
fn read_prompt() -> Result<String> {
    use std::io::Write as _;

    // `CONIN$` and `CONOUT$` are this process's own console, the way `/dev/tty`
    // is its controlling terminal: they are the console whatever stdin and
    // stdout were redirected to, which is the whole reason a prompt does not
    // read stdin. Input has to be opened for writing as well — `SetConsoleMode`
    // is a write to the input buffer's settings, not a read of them.
    let input = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("CONIN$")
        .map_err(|error| SourceError::unreadable(format!("open the console input: {error}")))?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .open("CONOUT$")
        .map_err(|error| SourceError::unreadable(format!("open the console output: {error}")))?;
    let restore_console = input.try_clone().map_err(|error| {
        SourceError::unreadable(format!("prepare console echo restoration: {error}"))
    })?;
    let restore_output = output.try_clone().map_err(|error| {
        SourceError::unreadable(format!("prepare console echo restoration: {error}"))
    })?;
    let original = disable_console_echo(&input)
        .map_err(|error| SourceError::unreadable(format!("disable console echo: {error}")))?;
    let _echo = EchoGuard {
        console: restore_console,
        output: restore_output,
        original,
    };
    write!(output, "Value: ")
        .map_err(|error| SourceError::unreadable(format!("write the prompt: {error}")))?;
    let value = read_console_line(&input);
    // The newline the person typed is the terminator, not part of the value.
    // With echo off the console printed nothing for it either, so the cursor is
    // still on the prompt line until this is written.
    let _ = writeln!(output);
    value
}

#[cfg(all(not(unix), not(windows)))]
fn read_prompt() -> Result<String> {
    Err(SourceError::unreadable(
        "the `prompt` source is unsupported on this platform",
    ))
}

/// The console API this needs, declared rather than depended on.
///
/// Three functions from `kernel32`, which is already linked into every Windows
/// program. A crate wrapping the whole Win32 surface would be a dependency —
/// and a supply chain — for what fits here in fifteen lines, and this spore
/// already reaches the known-folder API the same way.
#[cfg(windows)]
mod windows_console {
    use std::ffi::c_void;

    /// Keystrokes are echoed as they are typed. Clearing this bit is the entire
    /// point of the module.
    pub(super) const ENABLE_ECHO_INPUT: u32 = 0x0004;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub(super) fn GetConsoleMode(console: *mut c_void, mode: *mut u32) -> i32;
        pub(super) fn SetConsoleMode(console: *mut c_void, mode: u32) -> i32;
        pub(super) fn ReadConsoleW(
            console: *mut c_void,
            buffer: *mut u16,
            units_to_read: u32,
            units_read: *mut u32,
            input_control: *mut c_void,
        ) -> i32;
    }
}

/// Turn echo off on the console, returning the mode to put back.
///
/// The unix note about not spawning `stty` applies here for the same reasons,
/// and so does the one about verifying: `SetConsoleMode` rejects the whole mode
/// word or accepts it, but what the console ends up with is still worth reading
/// back — `ENABLE_ECHO_INPUT` is only honoured alongside `ENABLE_LINE_INPUT`,
/// so a console already in raw mode can take the call and echo anyway.
#[cfg(windows)]
fn disable_console_echo(console: &std::fs::File) -> std::io::Result<u32> {
    let original = console_mode(console)?;
    set_console_mode(console, original & !windows_console::ENABLE_ECHO_INPUT)?;
    if console_mode(console)? & windows_console::ENABLE_ECHO_INPUT != 0 {
        // Put back what was there before refusing: a half-applied change is
        // still a change.
        let _ = set_console_mode(console, original);
        return Err(std::io::Error::other("console echo is still enabled"));
    }
    Ok(original)
}

#[cfg(windows)]
fn console_mode(console: &std::fs::File) -> std::io::Result<u32> {
    use std::os::windows::io::AsRawHandle as _;

    let mut mode = 0u32;
    // SAFETY: `console` is a live open handle for the duration of the call, and
    // `mode` is a writable `u32` the API fills in on success.
    let status = unsafe { windows_console::GetConsoleMode(console.as_raw_handle(), &mut mode) };
    if status == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(mode)
}

#[cfg(windows)]
fn set_console_mode(console: &std::fs::File, mode: u32) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle as _;

    // SAFETY: `console` is a live open handle for the duration of the call, and
    // `mode` is passed by value.
    let status = unsafe { windows_console::SetConsoleMode(console.as_raw_handle(), mode) };
    if status == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Read one line of UTF-16 from the console.
///
/// Deliberately not the `Read` implementation on the same handle: that goes
/// through `ReadFile`, which answers bytes in the console's current input code
/// page. On a console whose code page is not UTF-8 — the default on most
/// installs outside the US — a value with any character beyond ASCII comes back
/// as different bytes, and this crate would then either refuse it as invalid
/// UTF-8 or accept a silently different secret. `ReadConsoleW` answers UTF-16,
/// which converts losslessly.
#[cfg(windows)]
fn read_console_line(console: &std::fs::File) -> Result<String> {
    use std::os::windows::io::AsRawHandle as _;

    // Enough to hold any accepted value plus the shortest overlong one, so
    // exceeding the cap is detected here rather than truncated into a valid
    // read: a UTF-16 sequence is never longer in units than its UTF-8 encoding
    // is in bytes, and the extra units cover CRLF.
    let mut buffer = vec![0u16; MAX_STREAM_BYTES + 4];
    let units_to_read = u32::try_from(buffer.len())
        .map_err(|_| SourceError::unreadable("the console read buffer does not fit a request"))?;
    let mut units_read = 0u32;
    // SAFETY: `console` is a live open handle, `buffer` is a writable
    // allocation of exactly `units_to_read` `u16`s, and `units_read` is a
    // writable `u32`. The input-control argument is optional and null here.
    let status = unsafe {
        windows_console::ReadConsoleW(
            console.as_raw_handle(),
            buffer.as_mut_ptr(),
            units_to_read,
            &mut units_read,
            std::ptr::null_mut(),
        )
    };
    let text = if status == 0 {
        Err(SourceError::unreadable(format!(
            "read from the console: {}",
            std::io::Error::last_os_error()
        )))
    } else {
        buffer
            .get(..units_read as usize)
            .ok_or_else(|| SourceError::unreadable("the console reported reading past its buffer"))
            .and_then(|units| {
                String::from_utf16(units)
                    .map_err(|_| SourceError::unreadable("the console answered malformed UTF-16"))
            })
    };
    // The UTF-16 units are a copy of the answer; so is the decoded text once
    // the line reader has produced its own.
    buffer.zeroize();
    let mut text = text?;
    // The same cap and the same line ending handling as every other prompt.
    let value = read_prompt_line(std::io::Cursor::new(text.as_bytes()));
    text.zeroize();
    value
}

/// Turn echo off on `tty`, returning the settings to put back.
///
/// This talks to the terminal directly rather than running `stty`. Spawning
/// anything here means resolving a name through `PATH` immediately before a
/// secret is typed, and it makes the one thing standing between the value and
/// the screen depend on a program being installed. `tcsetattr` also reports
/// success when it applied only some of what was asked, so what it did is read
/// back and checked rather than assumed.
#[cfg(all(unix, feature = "libc"))]
fn disable_terminal_echo(tty: &std::fs::File) -> std::io::Result<libc::termios> {
    let original = terminal_attributes(tty)?;
    let mut quiet = original;
    // Not canonical: a terminal line discipline truncates a long line (at 1024
    // bytes on macOS, 4095 on Linux), so the line is assembled here instead.
    // Signals stay on.
    quiet.c_lflag &= !(libc::ECHO | libc::ICANON);
    quiet.c_cc[libc::VMIN] = 1;
    quiet.c_cc[libc::VTIME] = 0;
    set_terminal_attributes(tty, &quiet)?;
    if terminal_attributes(tty)?.c_lflag & libc::ECHO != 0 {
        // Put back what was there before refusing: a half-applied change is
        // still a change.
        let _ = set_terminal_attributes(tty, &original);
        return Err(std::io::Error::other("terminal echo is still enabled"));
    }
    Ok(original)
}

#[cfg(all(unix, feature = "libc"))]
fn terminal_attributes(tty: &std::fs::File) -> std::io::Result<libc::termios> {
    use std::os::fd::AsRawFd as _;

    let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `tty` is a live open descriptor for the duration of the call, and
    // `tcgetattr` initializes the whole `termios` it is given on success.
    let status = unsafe { libc::tcgetattr(tty.as_raw_fd(), attributes.as_mut_ptr()) };
    if status != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `tcgetattr` reported success, so the value is initialized.
    Ok(unsafe { attributes.assume_init() })
}

#[cfg(all(unix, feature = "libc"))]
fn set_terminal_attributes(tty: &std::fs::File, attributes: &libc::termios) -> std::io::Result<()> {
    use std::os::fd::AsRawFd as _;

    // `TCSAFLUSH` discards input typed before the change took effect, so
    // keystrokes racing the switch cannot be echoed after it.
    // SAFETY: `tty` is a live open descriptor and `attributes` is an
    // initialized `termios` that outlives the call.
    let status = unsafe { libc::tcsetattr(tty.as_raw_fd(), libc::TCSAFLUSH, attributes) };
    if status != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// One line typed at a terminal that is in neither echo nor canonical mode, with
/// the editing keys that mode would have honoured. Input past the cap is still
/// consumed to the end of the line, so none of it reaches whatever reads next.
#[cfg(all(unix, feature = "libc"))]
fn read_terminal_line<R: std::io::Read>(
    mut reader: R,
    erase: u8,
    kill: u8,
    end: u8,
) -> Result<String> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let mut byte = [0_u8];
        let read = match reader.read(&mut byte) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                line.zeroize();
                return Err(SourceError::unreadable(format!(
                    "read from the terminal: {error}"
                )));
            }
        };
        let byte = byte[0];
        if read == 0 || byte == end {
            if line.is_empty() {
                return Err(SourceError::unreadable(
                    "the terminal closed before a value was entered",
                ));
            }
            break;
        }
        if byte == b'\n' || byte == b'\r' {
            break;
        }
        if byte == erase || byte == 0x08 {
            // One character: its continuation bytes, then its first byte.
            while line.pop().is_some_and(|last| last & 0xc0 == 0x80) {}
        } else if byte == kill {
            // Wiped rather than cleared: a buffer that stays this one's
            // capacity is wiped again when the value drops, but bytes a
            // later push overwrites only partially would linger here.
            line.zeroize();
        } else if line.len() < MAX_STREAM_BYTES {
            line.push(byte);
        } else {
            too_long = true;
        }
    }
    if too_long {
        line.zeroize();
        return Err(SourceError::unreadable(format!(
            "prompt exceeds {MAX_STREAM_BYTES} bytes"
        )));
    }
    utf8_or_wipe(line, || {
        SourceError::unreadable("the terminal answer must be valid UTF-8")
    })
}

/// The terminal an interrupt has to put back, and how it was.
#[cfg(all(unix, feature = "libc"))]
static ASKING: std::sync::atomic::AtomicPtr<(libc::c_int, libc::termios)> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// Restores the terminal when a signal that would end the process arrives while
/// a question is open: no destructor runs then. Only signals left at their
/// default action are taken over; a program that handles one itself keeps it.
#[cfg(all(unix, feature = "libc"))]
struct InterruptGuard {
    saved: Box<(libc::c_int, libc::termios)>,
    replaced: Vec<(libc::c_int, libc::sigaction)>,
    _one_question: std::sync::MutexGuard<'static, ()>,
}

#[cfg(all(unix, feature = "libc"))]
extern "C" fn restore_terminal_and_die(signal: libc::c_int) {
    let saved = ASKING.load(std::sync::atomic::Ordering::SeqCst);
    // SAFETY: a non-null pointer is the live allocation an armed guard owns;
    // `tcsetattr` and `raise` are async-signal-safe. `SA_RESETHAND` has already
    // put the default action back, so raising again ends the process.
    unsafe {
        if let Some((terminal, original)) = saved.as_ref() {
            libc::tcsetattr(*terminal, libc::TCSAFLUSH, original);
        }
        libc::raise(signal);
    }
}

#[cfg(all(unix, feature = "libc"))]
impl InterruptGuard {
    fn arm(tty: &std::fs::File, original: libc::termios) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd as _;

        static QUESTION: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let one_question = QUESTION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut guard = Self {
            saved: Box::new((tty.as_raw_fd(), original)),
            replaced: Vec::new(),
            _one_question: one_question,
        };
        ASKING.store(&mut *guard.saved, std::sync::atomic::Ordering::SeqCst);
        for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: `sigaction` is plain data for which zero is valid, and
            // both pointers are live for each call.
            unsafe {
                let mut current: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, std::ptr::null(), &mut current) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if current.sa_sigaction != libc::SIG_DFL {
                    continue;
                }
                let mut ours: libc::sigaction = std::mem::zeroed();
                ours.sa_sigaction =
                    restore_terminal_and_die as extern "C" fn(libc::c_int) as libc::sighandler_t;
                ours.sa_flags = libc::SA_RESETHAND | libc::SA_NODEFER;
                libc::sigemptyset(&mut ours.sa_mask);
                if libc::sigaction(signal, &ours, std::ptr::null_mut()) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                guard.replaced.push((signal, current));
            }
        }
        Ok(guard)
    }
}

#[cfg(all(unix, feature = "libc"))]
impl Drop for InterruptGuard {
    fn drop(&mut self) {
        for (signal, previous) in &self.replaced {
            // SAFETY: `previous` is what `sigaction` reported for this signal.
            unsafe { libc::sigaction(*signal, previous, std::ptr::null_mut()) };
        }
        ASKING.store(std::ptr::null_mut(), std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(any(windows, test))]
fn read_prompt_line<R: std::io::BufRead>(reader: R) -> Result<String> {
    use std::io::BufRead;

    // Leave room for CRLF beyond the value cap. `Take` bounds `read_line`'s
    // allocation even when the terminal never sends a newline.
    let mut limited = reader.take((MAX_STREAM_BYTES + 2) as u64);
    let mut value = String::new();
    let read = match limited.read_line(&mut value) {
        Ok(read) => read,
        Err(error) => {
            value.zeroize();
            return Err(SourceError::unreadable(format!(
                "read from the terminal: {error}"
            )));
        }
    };
    if read == 0 {
        return Err(SourceError::unreadable(
            "the terminal closed before a value was entered",
        ));
    }
    // Truncated in place rather than copied, so the answer has one buffer.
    let ending = match value.strip_suffix('\n') {
        Some(line) => value.len() - line.trim_suffix('\r').len(),
        None => 0,
    };
    value.truncate(value.len() - ending);
    if value.len() > MAX_STREAM_BYTES {
        value.zeroize();
        return Err(SourceError::unreadable(format!(
            "prompt exceeds {MAX_STREAM_BYTES} bytes"
        )));
    }
    Ok(value)
}

/// Puts terminal echo back however the read ended, including on a panic.
#[cfg(all(unix, feature = "libc"))]
struct EchoGuard {
    tty: std::fs::File,
    original: libc::termios,
}

#[cfg(all(unix, feature = "libc"))]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        use std::io::Write as _;

        if set_terminal_attributes(&self.tty, &self.original).is_ok() {
            return;
        }
        // The terminal was borrowed and must be handed back. Failing quietly
        // leaves the person typing into a shell that shows nothing and looks
        // broken, with no clue why. Said on the terminal itself, which is where
        // the damage is, rather than through the caller's structured output.
        let _ = writeln!(
            &mut self.tty,
            "\nwarning: could not restore terminal echo; run `stty echo` to fix this terminal"
        );
    }
}

/// Puts console echo back however the read ended, including on a panic.
///
/// Two handles rather than the unix one: `CONIN$` carries the mode to restore
/// and cannot be written to, `CONOUT$` is where anything a person should read
/// has to go.
#[cfg(windows)]
struct EchoGuard {
    console: std::fs::File,
    output: std::fs::File,
    original: u32,
}

#[cfg(windows)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        use std::io::Write as _;

        if set_console_mode(&self.console, self.original).is_ok() {
            return;
        }
        // As on unix: the console was borrowed and must be handed back, and a
        // console that shows nothing while a person types looks broken rather
        // than quiet. Windows has no `stty echo` to name — the mode belongs to
        // this console's input buffer and goes when the console does.
        let _ = writeln!(
            &mut self.output,
            "\nwarning: could not restore console echo; close this console window to get it back"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn temp_file(name: &str, content: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("afdata-value-source-{name}-{}", std::process::id()));
        std::fs::write(&path, content).expect("write test source");
        path
    }

    #[test]
    fn whole_file_sources_preserve_text_and_accept_large_documents() {
        let directory = tempfile::tempdir().expect("temporary source directory");
        let path = directory.path().join("request.json");
        let text = format!("{{\"text\":\"{}\"}}\n", "x".repeat(1300 * 1024));
        std::fs::write(&path, &text).expect("write source");
        assert_eq!(
            ValueSource::File(path).read().expect("read complete file"),
            text
        );
        assert!(
            ValueSource::File(directory.path().to_owned())
                .read()
                .is_err()
        );
    }

    #[cfg(all(unix, feature = "libc"))]
    #[test]
    fn terminal_echo_control_goes_to_the_terminal_not_to_a_program() {
        use std::io::Write as _;

        // A regular file is not a terminal. `tcsetattr` answers ENOTTY, which
        // is an answer only the terminal API can give: a spawned `stty`
        // resolved through `PATH` would report a child's exit status instead,
        // and whatever `PATH` happened to name would already have run.
        let path = std::env::temp_dir().join(format!(
            "afdata_not_a_tty_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let Ok(mut file) = std::fs::File::create(&path) else {
            return;
        };
        let _ = file.write_all(b"not a terminal");

        let error = disable_terminal_echo(&file)
            .err()
            .map(|error| error.raw_os_error());

        let _ = std::fs::remove_file(&path);
        assert_eq!(
            error,
            Some(Some(libc::ENOTTY)),
            "echo control must fail as a terminal call, not as a missing program"
        );
    }

    #[cfg(all(unix, feature = "libc"))]
    #[test]
    fn a_failed_restore_is_reported_rather_than_swallowed() {
        // The guard writes its warning to the terminal it was handed. Dropping
        // one over a non-terminal exercises the failure path end to end: it
        // must neither panic nor hang, and the file it wrote to shows that the
        // failure was announced instead of ignored.
        let path = std::env::temp_dir().join(format!(
            "afdata_echo_guard_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let Ok(file) = std::fs::File::options()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)
        else {
            return;
        };
        // SAFETY: a zeroed `termios` is a valid value to hand back to
        // `tcsetattr`; this descriptor is not a terminal, so it never reaches
        // one.
        let original = unsafe { std::mem::zeroed::<libc::termios>() };
        drop(EchoGuard {
            tty: file,
            original,
        });

        let announced = std::fs::read_to_string(&path).unwrap_or_default();
        let _ = std::fs::remove_file(&path);
        assert!(
            announced.contains("could not restore terminal echo"),
            "a terminal left without echo must say so: {announced:?}"
        );
    }

    /// The Windows counterpart of the two tests above, asserting the same two
    /// properties against the console API.
    #[cfg(windows)]
    mod windows_echo {
        use super::super::{EchoGuard, disable_console_echo};

        /// `ERROR_INVALID_HANDLE`. A regular file is not a console, and this is
        /// the console API saying so — a spawned helper resolved through `PATH`
        /// would report a child's exit status instead, and whatever `PATH`
        /// happened to name would already have run.
        const ERROR_INVALID_HANDLE: i32 = 6;

        fn scratch_file(label: &str) -> Option<(std::path::PathBuf, std::fs::File)> {
            let path = std::env::temp_dir().join(format!(
                "afdata_{label}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let file = std::fs::File::options()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .open(&path)
                .ok()?;
            Some((path, file))
        }

        #[test]
        fn echo_control_goes_to_the_console_not_to_a_program() {
            let Some((path, file)) = scratch_file("not_a_console") else {
                return;
            };

            let error = disable_console_echo(&file)
                .err()
                .and_then(|error| error.raw_os_error());

            drop(file);
            let _ = std::fs::remove_file(&path);
            assert_eq!(
                error,
                Some(ERROR_INVALID_HANDLE),
                "echo control must fail as a console call, not as a missing program"
            );
        }

        #[test]
        fn a_failed_restore_is_reported_rather_than_swallowed() {
            let Some((path, file)) = scratch_file("console_echo_guard") else {
                return;
            };
            let Ok(output) = file.try_clone() else {
                let _ = std::fs::remove_file(&path);
                return;
            };

            // Restoring over a non-console fails, which is the path under test:
            // it must neither panic nor hang, and must leave the warning behind.
            drop(EchoGuard {
                console: file,
                output,
                original: 0,
            });

            let announced = std::fs::read_to_string(&path).unwrap_or_default();
            let _ = std::fs::remove_file(&path);
            assert!(
                announced.contains("could not restore console echo"),
                "a console left without echo must say so: {announced:?}"
            );
        }
    }

    #[test]
    fn an_unset_environment_source_names_what_it_tried() {
        const ABSENT: &str = "AFDATA_TEST_ABSENT_VALUE_SOURCE";
        let error = ValueSource::Env(ABSENT.to_string())
            .read()
            .expect_err("unset");
        assert_eq!(error.code(), "value_source_unreadable");
        assert!(error.message().contains(ABSENT), "{error}");
    }

    #[test]
    fn a_stream_is_read_verbatim_and_capped() {
        assert_eq!(
            read_stream_with_limit(" v \n".as_bytes(), "test", 64).as_deref(),
            Ok(" v \n")
        );
        let oversized = vec![b'x'; MAX_STREAM_BYTES + 1];
        let error = read_stream_with_limit(oversized.as_slice(), "test", MAX_STREAM_BYTES as u64)
            .expect_err("over the cap");
        assert!(error.message().contains("exceeds"), "{error}");
    }

    #[test]
    fn prompt_eof_is_not_an_empty_answer_and_only_one_line_ending_is_removed() {
        assert!(read_prompt_line(std::io::Cursor::new(b"")).is_err());
        for (input, expected) in [
            ("\n", ""),
            ("\r\n", ""),
            ("value\r\r\n", "value\r"),
            ("value\r", "value\r"),
        ] {
            assert_eq!(
                read_prompt_line(std::io::Cursor::new(input)).expect("answer"),
                expected
            );
        }
    }

    #[test]
    fn a_prompt_line_is_bounded_before_allocation_can_grow_without_limit() {
        let exact = format!("{}\r\n", "x".repeat(MAX_STREAM_BYTES));
        assert_eq!(
            read_prompt_line(std::io::Cursor::new(exact))
                .expect("cap-sized line")
                .len(),
            MAX_STREAM_BYTES
        );
        let oversized = format!("{}\n", "x".repeat(MAX_STREAM_BYTES + 1));
        let error = read_prompt_line(std::io::Cursor::new(oversized)).expect_err("over the cap");
        assert!(error.message().contains("exceeds"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn an_fd_source_never_closes_the_callers_descriptor() {
        use std::io::{Read, Seek};
        use std::os::fd::AsRawFd;

        let path = temp_file("fd", "descriptor value");
        let mut file = std::fs::File::open(&path).expect("open test descriptor");
        let source = ValueSource::Fd(file.as_raw_fd());
        assert_eq!(source.read().as_deref(), Ok("descriptor value"));

        file.rewind()
            .expect("the caller still owns an open descriptor");
        let mut reread = String::new();
        file.read_to_string(&mut reread)
            .expect("read through caller-owned descriptor");
        assert_eq!(reread, "descriptor value");
        std::fs::remove_file(&path).expect("remove test config");
    }
}
