//! Where one value comes from, declared as separate options.
//!
//! An argument value on argv is visible to every process on the machine
//! (`ps`), lands in shell history, and reaches any log that echoes the command.
//! For a credential that is a leak; for a large or awkward value it is merely
//! unpleasant. Both are answered by offering other ways in, and each way is its
//! own option, so a value is never inspected to guess where it points:
//!
//! ```text
//! --NAME VALUE          the value itself
//! --NAME-env VAR        an environment variable
//! --NAME-file PATH      a whole file, verbatim; `-` is standard input
//! --NAME-fd N           an inherited file descriptor, N >= 3
//! --NAME-prompt         asked for on the controlling terminal, without echo
//! ```
//!
//! [`SourcedArg`] declares the options a host chooses to offer for one logical
//! operand and the [`ArgGroup`](super::ArgGroup) that makes them exclusive.
//! A host with a channel of its own declares an ordinary option and adds it to
//! the same group.
//!
//! This file is the *declaration* only: nothing here opens a file, and nothing
//! here knows what a secret is. Reading a source, and the policy that separates
//! a printable value from a credential, is
//! `crate::value_source`'s.

use super::{ArgGroup, ArgSpec, ArgValueType};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// One way of supplying an operand. Each is a separate option.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceChannel {
    /// The value itself, on argv.
    Argv,
    /// An environment variable named on argv.
    Env,
    /// A file named on argv; `-` is standard input.
    File,
    /// An inherited file descriptor.
    Fd,
    /// The controlling terminal, without echo.
    Prompt,
}

impl SourceChannel {
    /// The suffix the channel adds to the operand's long name.
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Argv => "",
            Self::Env => "-env",
            Self::File => "-file",
            Self::Fd => "-fd",
            Self::Prompt => "-prompt",
        }
    }
}

/// Which logical operand an argument feeds, and through which channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceBinding {
    /// The operand's argument id, shared by all its channels.
    pub operand: String,
    pub channel: SourceChannel,
}

/// One logical operand and the channels it is offered through.
///
/// ```
/// # use agent_first_data::cli::{SourceChannel, SourcedArg};
/// let token = SourcedArg::new("--token-secret", [SourceChannel::Env, SourceChannel::File])
///     .about("Bearer token");
/// assert_eq!(token.args().len(), 2);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct SourcedArg {
    long: String,
    channels: Vec<SourceChannel>,
    about: Option<String>,
    value_name: Option<String>,
    repeatable: bool,
}

impl SourcedArg {
    /// Offer `long` through `channels`, in the order help lists them.
    pub fn new<I>(long: impl Into<String>, channels: I) -> Self
    where
        I: IntoIterator<Item = SourceChannel>,
    {
        let mut unique = Vec::new();
        for channel in channels {
            if !unique.contains(&channel) {
                unique.push(channel);
            }
        }
        Self {
            long: long.into(),
            channels: unique,
            about: None,
            value_name: None,
            repeatable: false,
        }
    }

    /// What the value is. Stated once; each channel says only how it arrives.
    #[must_use]
    pub fn about(mut self, about: impl Into<String>) -> Self {
        self.about = super::nonempty(about.into());
        self
    }

    /// The value placeholder of the direct option.
    #[must_use]
    pub fn value_name(mut self, value_name: impl Into<String>) -> Self {
        self.value_name = super::nonempty(value_name.into());
        self
    }

    /// Accept any number of values, kept in command-line order.
    #[must_use]
    pub fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    /// The logical argument id every channel binds to.
    #[must_use]
    pub fn operand(&self) -> String {
        self.long.trim_start_matches("--").replace('-', "_")
    }

    /// One argument per channel.
    #[must_use]
    pub fn args(&self) -> Vec<ArgSpec> {
        let value_name = self.value_name.as_deref().unwrap_or("VALUE");
        self.channels
            .iter()
            .map(|&channel| {
                let long = format!("{}{}", self.long, channel.suffix());
                let (mut argument, how) = match channel {
                    SourceChannel::Argv => (ArgSpec::option(long, value_name), None),
                    SourceChannel::Env => (
                        ArgSpec::option(long, "VAR"),
                        Some("from an environment variable"),
                    ),
                    SourceChannel::File => (
                        ArgSpec::option(long, "PATH"),
                        Some("from a file, or - for stdin"),
                    ),
                    SourceChannel::Fd => (
                        ArgSpec::option(long, "N").integer_in(3..=i64::from(i32::MAX)),
                        Some("from an inherited file descriptor"),
                    ),
                    SourceChannel::Prompt => (
                        ArgSpec::flag(long),
                        Some("asked for on the terminal without echo"),
                    ),
                };
                argument.about = match (&self.about, how) {
                    // When the direct spelling names the operand, its other
                    // channels need only say how to supply the same value.
                    (_, Some(_)) if self.channels.contains(&SourceChannel::Argv) => match channel {
                        SourceChannel::Env => Some("Environment variable".into()),
                        SourceChannel::File => Some("- for stdin".into()),
                        SourceChannel::Fd => Some("FD >= 3".into()),
                        SourceChannel::Prompt => Some("Hidden prompt".into()),
                        SourceChannel::Argv => None,
                    },
                    (Some(about), Some(how)) => Some(format!("{about}, {how}")),
                    (Some(about), None) => Some(about.clone()),
                    (None, Some(how)) => Some(how.to_string()),
                    (None, None) => None,
                };
                if self.repeatable && argument.value_type != ArgValueType::Flag {
                    argument.repeatable = true;
                }
                argument.source = Some(SourceBinding {
                    operand: self.operand(),
                    channel,
                });
                argument
            })
            .collect()
    }

    /// The group that keeps the channels exclusive (or, for a repeatable
    /// operand, ordered).
    #[must_use]
    pub fn group(&self) -> ArgGroup {
        let mut group = ArgGroup::new(self.args().into_iter().map(|a| a.argument_id));
        group.repeatable = self.repeatable;
        group
    }
}

/// Where one value is, decided from argv and read on demand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueSource {
    Literal(String),
    Env(String),
    /// A whole file, verbatim.
    File(PathBuf),
    Stdin,
    Fd(i32),
    Prompt,
}

impl ValueSource {
    /// The source a channel option names. `text` is absent only for the flag
    /// channel. A parser outside the registry uses this so both read one
    /// option spelling the same way. The error is what the channel requires of
    /// `text`: a mistake in the argument, like any other value it refuses.
    pub fn from_channel(channel: SourceChannel, text: Option<&str>) -> Result<Self, &'static str> {
        let text = text.unwrap_or_default();
        Ok(match channel {
            SourceChannel::Argv => Self::Literal(text.to_string()),
            SourceChannel::Env => {
                if text.is_empty() || text.contains(['=', '\0']) {
                    return Err("an environment variable name must be nonempty, without `=`");
                }
                Self::Env(text.to_string())
            }
            SourceChannel::File => match text {
                "" => return Err("a file path must not be empty"),
                "-" => Self::Stdin,
                path => Self::File(PathBuf::from(path)),
            },
            SourceChannel::Fd => Self::Fd(
                text.parse()
                    .map_err(|_| "a descriptor must be a number >= 3")?,
            ),
            SourceChannel::Prompt => Self::Prompt,
        })
    }

    /// The member that names this source in an event: `file` with the path as
    /// given, or `source` with [`describe`](Self::describe).
    #[must_use]
    pub fn event_field(&self) -> (&'static str, String) {
        match self {
            Self::File(path) => ("file", path.display().to_string()),
            source => ("source", source.describe()),
        }
    }

    /// How this source is named where a result, a log, or an error may be read
    /// by someone else. Never the value it resolves to.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Literal(_) => "direct".to_string(),
            Self::Env(name) => format!("env {name}"),
            Self::File(path) => format!("file {}", path.display()),
            Self::Stdin => "stdin".to_string(),
            Self::Fd(number) => format!("fd {number}"),
            Self::Prompt => "prompt".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_channel_is_its_own_option() {
        let token = SourcedArg::new(
            "--token",
            [
                SourceChannel::Argv,
                SourceChannel::Env,
                SourceChannel::File,
                SourceChannel::Fd,
                SourceChannel::Prompt,
            ],
        );
        let ids: Vec<_> = token.args().into_iter().map(|a| a.argument_id).collect();
        assert_eq!(
            ids,
            [
                "token",
                "token_env",
                "token_file",
                "token_fd",
                "token_prompt"
            ]
        );
        assert_eq!(token.group().members, ids);
    }

    #[test]
    fn a_value_is_never_parsed_for_a_source() {
        for text in ["env:NAME", "file:/x", "stdin", "literal:x", ""] {
            assert_eq!(
                ValueSource::from_channel(SourceChannel::Argv, Some(text)),
                Ok(ValueSource::Literal(text.to_string()))
            );
        }
    }

    #[test]
    fn a_dash_file_is_stdin_and_a_bad_name_is_refused() {
        assert_eq!(
            ValueSource::from_channel(SourceChannel::File, Some("-")),
            Ok(ValueSource::Stdin)
        );
        assert_eq!(
            ValueSource::from_channel(SourceChannel::File, Some("./-")),
            Ok(ValueSource::File(PathBuf::from("./-")))
        );
        for (channel, text) in [
            (SourceChannel::Env, ""),
            (SourceChannel::Env, "A=B"),
            (SourceChannel::File, ""),
        ] {
            assert!(ValueSource::from_channel(channel, Some(text)).is_err());
        }
    }
}
