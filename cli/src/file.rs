//! `afdata file`: act on files themselves. Every operand is a path, and every
//! constraint on it is an option.

use crate::arguments::optional_string;
use crate::command::Command;
use crate::output::{build_error_event, write_raw};
use agent_first_data::cli::{
    ArgSpec, CliHandler, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter,
    ResolvedInvocation,
};
use agent_first_data::file::ExistingTarget;
use agent_first_data::file::{
    self, CheckedPath, Cleared, EntryKind, FileError, Guard, GuardError, Placed, Unsupported,
};
use agent_first_data::{ErrorBuilder, json_error};
use serde_json::{Value, json};
use std::path::Path;

const CONTAINMENT: [&str; 2] = ["under", "under_tmp"];

fn with_containment(command: CommandSpec) -> CommandSpec {
    command
        .arg(ArgSpec::option("--under", "ROOT").nonempty().about(
            "Require every location this changes to be strictly inside ROOT, such as . for the \
             current directory",
        ))
        .arg(ArgSpec::flag("--under-tmp").about(
            "Require every location this changes to be strictly inside the system temporary area",
        ))
}

/// `file guard`, `remove` and `trash`: one path, which need not exist.
fn one_path(name: &str, about: &str, output: &OutputSpec) -> CommandSpec {
    let action = format!("file_{name}");
    with_containment(
        CommandSpec::new(["file", name]).about(about).arg(
            ArgSpec::positional("path", 0, "PATH")
                .nonempty()
                .about("The entry itself, never followed"),
        ),
    )
    .combination(
        Combination::new(format!("file-{name}"))
            .action(action)
            .required(["path"])
            .optional(CONTAINMENT)
            .output(output.clone()),
    )
}

/// `file copy` and `rename`: a source, and the final path it gets.
fn two_paths(
    name: &str,
    about: &str,
    note: &str,
    source: &str,
    output: &OutputSpec,
) -> CommandSpec {
    let action = format!("file_{name}");
    with_containment(
        CommandSpec::new(["file", name])
            .about(about)
            .reference_note(note)
            .arg(
                ArgSpec::positional("source", 0, "SRC")
                    .nonempty()
                    .about(source),
            )
            .arg(
                ArgSpec::positional("target", 1, "DST").nonempty().about(
                    "The final path, never a directory to put SRC into; its parent must exist",
                ),
            )
            .arg(
                ArgSpec::flag("--replace")
                    .about("Allow replacing a regular file, which passes its permissions on"),
            ),
    )
    .combination(
        Combination::new(format!("file-{name}"))
            .action(action)
            .required(["source", "target"])
            .optional(CONTAINMENT)
            .optional(["replace"])
            .output(output.clone()),
    )
}

pub(super) fn commands(raw: &OutputSpec, protocol: &OutputSpec) -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(["file"])
            .about("Copy, rename, remove, trash, or guard files themselves")
            .reference_note(
                "Every location a command changes is refused when it is empty, has a `..` \
                 segment, or is the filesystem root, the home or current directory, or an \
                 ancestor of one of those. `--under` and `--under-tmp` add to that, and both \
                 hold when both are given.",
            ),
        two_paths(
            "copy",
            "Copy a file or directory to exactly DST, which must not exist",
            "The copy appears complete or not at all, with SRC's permissions but not its times, \
             ownership, or access lists. Links inside a directory are copied as links. SRC is \
             only read, so no containment applies to it.",
            "File or directory to copy",
            protocol,
        ),
        two_paths(
            "rename",
            "Rename a file or directory to exactly DST, which must not exist",
            "It happens in one step or not at all, within one volume. For another volume, write \
             `afdata file copy SRC DST && afdata file remove SRC`.",
            "File or directory to rename",
            protocol,
        ),
        one_path(
            "remove",
            "Remove a file, a directory with its contents, or a link itself; succeeds when \
             nothing is there",
            protocol,
        ),
        one_path(
            "trash",
            "Move an entry to the system trash, or fail without deleting it; succeeds when \
             nothing is there",
            protocol,
        ),
        one_path(
            "guard",
            "Check a path that another command will change, and print it absolute with no \
             trailing newline",
            raw,
        ),
    ]
}

pub(super) fn handlers() -> [(&'static str, CliHandler<Command>); 5] {
    [
        ("file_copy", bind),
        ("file_rename", bind),
        ("file_remove", bind),
        ("file_trash", bind),
        ("file_guard", bind),
    ]
}

pub(crate) struct FileCommand {
    verb: Verb,
    under: Option<String>,
    under_tmp: bool,
}

enum Verb {
    Copy(Placement),
    Rename(Placement),
    Remove(String),
    Trash(String),
    Guard(String),
}

struct Placement {
    source: String,
    target: String,
    existing_target: ExistingTarget,
}

fn bind(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let path = || invocation.text("path").map(str::to_owned);
    let verb = match invocation.action_id() {
        "file_copy" => Verb::Copy(placement(invocation)?),
        "file_rename" => Verb::Rename(placement(invocation)?),
        "file_remove" => Verb::Remove(path()?),
        "file_trash" => Verb::Trash(path()?),
        _ => Verb::Guard(path()?),
    };
    Ok(Command::File(FileCommand {
        verb,
        under: optional_string(invocation, "under")?,
        under_tmp: invocation.flag("under_tmp")?,
    }))
}

fn placement(invocation: &ResolvedInvocation) -> Result<Placement, CliStop> {
    let target = invocation.text("target")?;
    // Elsewhere this spelling means "put it inside", which is not on offer.
    let bare = target.trim_suffix('.');
    if target.ends_with(std::path::is_separator)
        || (bare.len() > 1 && bare.ends_with(std::path::is_separator))
    {
        return Err(CliStop::invalid_argument(
            "DST must not end in a path separator, because it is the final path",
            "write the complete name, such as DIRECTORY/NAME",
        ));
    }
    Ok(Placement {
        source: invocation.text("source")?.to_owned(),
        target: target.to_owned(),
        existing_target: if invocation.flag("replace")? {
            ExistingTarget::Replace
        } else {
            ExistingTarget::Refuse
        },
    })
}

/// Why a command did nothing or stopped. A refused argument is named by its id:
/// `rename` changes two locations, and a blank one has no path to show.
enum Failure {
    /// `guard` prints the path for `$(...)`, which drops trailing newlines. The
    /// other commands use such a name as it is.
    TrailingNewline,
    Guard(&'static str, GuardError),
    File(FileError),
}

impl From<FileError> for Failure {
    fn from(error: FileError) -> Self {
        Self::File(error)
    }
}

impl FileCommand {
    pub(super) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let result = match &self.verb {
            Verb::Guard(path) => match self.check("path", path) {
                // `$(...)` drops trailing newlines, so the caller would get
                // the name of another file.
                Ok(checked) if ends_with_newline(&checked) => Err(Failure::TrailingNewline),
                Ok(checked) => {
                    return write_raw(emitter, checked.as_path().as_os_str().as_encoded_bytes());
                }
                Err(failure) => Err(failure),
            },
            Verb::Copy(place) => self.check("target", &place.target).and_then(|target| {
                let source = Path::new(&place.source);
                Ok(placed(
                    "file_copied",
                    &file::copy(source, &target, place.existing_target)?,
                ))
            }),
            Verb::Rename(place) => self.check("source", &place.source).and_then(|source| {
                let target = self.check("target", &place.target)?;
                Ok(placed(
                    "file_renamed",
                    &file::rename(&source, &target, place.existing_target)?,
                ))
            }),
            Verb::Remove(path) => self
                .check("path", path)
                .and_then(|target| Ok(cleared("file_removed", &file::remove(&target)?))),
            Verb::Trash(path) => self
                .check("path", path)
                .and_then(|target| Ok(cleared("file_trashed", &file::trash(&target)?))),
        };
        match result {
            Ok(payload) => emitter.finish_result(payload),
            Err(failure) => {
                let error = failure.describe(self.places_directory());
                emitter.finish(build_error_event(error), 1)
            }
        }
    }

    /// Whether what the command puts at DST is a directory, which never takes
    /// the place of anything.
    fn places_directory(&self) -> bool {
        match &self.verb {
            Verb::Copy(place) | Verb::Rename(place) => Path::new(&place.source).is_dir(),
            _ => false,
        }
    }

    /// Hold the location that argument `operand` names to every rule.
    fn check(&self, operand: &'static str, path: &str) -> Result<CheckedPath, Failure> {
        let mut guard = Guard::new();
        if let Some(root) = &self.under {
            guard = guard.under(root);
        }
        if self.under_tmp {
            guard = guard.under_tmp();
        }
        guard.check(path).map_err(|error| match error {
            GuardError::File(error) => Failure::File(error),
            GuardError::InvalidRoot => Failure::Guard("under", error),
            // The path is judged first, so another one is the root.
            GuardError::UnnamedDrive { path: ref named } if named != Path::new(path) => {
                Failure::Guard("under", error)
            }
            error => Failure::Guard(operand, error),
        })
    }
}

fn ends_with_newline(checked: &CheckedPath) -> bool {
    let path = checked.as_path().as_os_str();
    path.as_encoded_bytes().ends_with(b"\n")
}

fn placed(code: &str, placed: &Placed) -> Value {
    json!({
        "code": code,
        "source_path": placed.source_path.display().to_string(),
        "target_path": placed.target_path.display().to_string(),
        "replaced": placed.replaced,
    })
}

fn cleared(code: &str, cleared: &Cleared) -> Value {
    json!({
        "code": code,
        "target_path": cleared.target_path.display().to_string(),
        "changed": cleared.changed,
    })
}

impl Failure {
    fn describe(&self, places_directory: bool) -> ErrorBuilder {
        match self {
            Self::TrailingNewline => json_error(
                "guard_trailing_newline",
                "a path that ends with a newline cannot be printed: `$(...)` would drop it",
            )
            .field("argument_id", "path".into())
            .retryable(false),
            Self::Guard(argument_id, error) => {
                ErrorBuilder::from(error).field("argument_id", (*argument_id).into())
            }
            Self::File(error) => ErrorBuilder::from(error).hint(hint(error, places_directory)),
        }
    }
}

const REMOVE_FIRST: &str = "remove DST first with `afdata file remove`";

/// The option or command of this program that answers a failure.
fn hint(error: &FileError, places_directory: bool) -> Option<&'static str> {
    Some(match error {
        FileError::TargetExists {
            kind: EntryKind::Directory,
            ..
        }
        | FileError::Unsupported {
            reason: Unsupported::Directory,
            ..
        } => {
            "DST is the final path: write DIRECTORY/NAME to place SRC inside it, or remove it \
             first with `afdata file remove`"
        }
        FileError::TargetExists {
            kind: EntryKind::File,
            ..
        } if !places_directory => "pass --replace to replace it",
        FileError::TargetExists { .. } => REMOVE_FIRST,
        FileError::Unsupported { reason, .. } => match reason {
            Unsupported::CrossVolume => {
                "write `afdata file copy SRC DST && afdata file remove SRC`"
            }
            Unsupported::NoExclusiveRename => {
                "for a single file, pass --replace to allow replacing one that appears meanwhile"
            }
            Unsupported::ReplaceWithDirectory => REMOVE_FIRST,
            _ => return None,
        },
        FileError::TrashUnavailable { .. } => {
            "use `afdata file remove` if deleting it for good is what you mean"
        }
        _ => return None,
    })
}
