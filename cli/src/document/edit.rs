//! In-place edits: `set`, `add`, `unset`. Each checks the target before it
//! consumes input, and commits one atomic change.

use super::{
    CommandError, DocumentOptions, checked_path, file_argument, finish_edit, holds_protected,
    requested, usage_stop,
};
use crate::item::{self, Channels, Input};
use agent_first_data::document::{
    Addressing, DocumentError, DocumentFile, PathStep, Value as DocumentValue, join_path,
    locate_with_route, parse_path,
};
use agent_first_data::{CliStop, ProcessEmitter, Redactor, ResolvedInvocation};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) enum Edit {
    Set { input: Input, replace: bool },
    Add { input: Input },
    Unset,
}

pub(crate) struct EditCommand {
    file: PathBuf,
    path: String,
    edit: Edit,
    options: DocumentOptions,
}

pub(crate) fn bind(invocation: &ResolvedInvocation) -> Result<EditCommand, CliStop> {
    let file = file_argument(invocation)?;
    if file == Path::new("-") {
        return Err(usage_stop(
            "`-` is not a valid FILE for an edit; an edit changes a file in place",
        ));
    }
    let one = |channels| -> Result<Input, CliStop> {
        item::bind(invocation, channels)?
            .pop()
            .map(|(_, input)| input)
            .ok_or_else(|| usage_stop("one value is required"))
    };
    let edit = match invocation.action_id() {
        "set" => Edit::Set {
            input: one(Channels::Protected)?,
            replace: invocation.flag("replace")?,
        },
        "add" => Edit::Add {
            input: one(Channels::Open)?,
        },
        _ => Edit::Unset,
    };
    let path = checked_path(invocation.text("path")?)?;
    let options = DocumentOptions::from_invocation(invocation)?;
    options.require_in_scope(&[requested(&path)?])?;
    Ok(EditCommand {
        file,
        path,
        edit,
        options,
    })
}

impl EditCommand {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let EditCommand {
            file,
            path,
            edit,
            options,
        } = self;
        finish_edit(apply(&file, &path, edit, &options), &options, emitter)
    }
}

fn apply(
    file: &Path,
    path: &str,
    edit: Edit,
    options: &DocumentOptions,
) -> Result<Value, CommandError> {
    let mut budget = options.budget();
    let mut document = DocumentFile::open_capped(file, options.input_format, budget.remaining())?;
    budget.charge(document.source().len());
    let format = document.format();
    let identities = options.identities();
    let addressing = options.addressing(format, &identities);
    let redactor = options.redactor();
    // Guard the target before consuming a stream or a prompt.
    document.ensure_mutable(match edit {
        Edit::Set { .. } => "set",
        Edit::Add { .. } => "add",
        Edit::Unset => "unset",
    })?;

    refuse_beneath_secret_leaf(&document, path, addressing, &redactor)?;

    let (code, changed) = match edit {
        Edit::Unset => (
            "document_unset",
            document.unset_addressed(path, addressing)?,
        ),
        Edit::Add { input } => {
            let (mut route, found) = locate_with_route(document.value(), path, addressing)?;
            let target = found?;
            if !matches!(target, DocumentValue::Array(_)) {
                if redactor.is_secret_path(&route) {
                    return Err(CommandError::runtime(
                        "document_secret_redacted",
                        format!("path `{path}` names a secret, and `add` needs an array there"),
                    ));
                }
                return Err(DocumentError::NotContainer {
                    path: path.to_string(),
                    got: target.kind_name().to_string(),
                }
                .into());
            }
            route.push(PathStep::Element);
            let literal = input.is_literal();
            let value = input.read(&mut budget)?;
            if literal && holds_protected(&redactor, &mut route, &value) && !is_blank(&value) {
                return Err(secret_on_argv(path));
            }
            document.add_addressed(path, value, addressing)?;
            ("document_added", true)
        }
        Edit::Set { input, replace } => {
            let (mut route, found) = locate_with_route(document.value(), path, addressing)?;
            let existing = match found {
                Ok(value) => Some(value.clone()),
                // Only a missing object member can be created.
                Err(DocumentError::UnknownSegment { .. } | DocumentError::PathNotFound { .. }) => {
                    None
                }
                Err(error) => return Err(error.into()),
            };
            let secret = redactor.is_secret_path(&route);
            if input.is_protected_source() && !secret {
                return Err(CommandError::Usage(format!(
                    "--text-env and --text-prompt carry secrets, and `{path}` is not a secret \
                     field; name it with --secret-name, or pass the value another way"
                )));
            }
            if input.is_text() {
                refuse_overwrite(path, existing.as_ref(), &input, replace, secret)?;
            }
            let literal = input.is_literal();
            let value = input.read(&mut budget)?;
            if let Some(existing) = &existing {
                let kind_change = existing.kind_name() != value.kind_name();
                if is_container(existing) && kind_change && !replace {
                    return Err(replace_required(path, existing, secret));
                }
            }
            if literal && holds_protected(&redactor, &mut route, &value) && !is_blank(&value) {
                return Err(secret_on_argv(path));
            }
            if existing.as_ref() == Some(&value) {
                ("document_set", false)
            } else {
                let before = document.source().to_owned();
                document.set_addressed(path, value, addressing)?;
                ("document_set", document.source() != before)
            }
        }
    };
    if changed {
        document.save()?;
    }
    Ok(Value::Object(serde_json::Map::from_iter([
        ("code".to_owned(), Value::from(code)),
        ("format".to_owned(), Value::from(format.cli_name())),
        (
            "file".to_owned(),
            Value::from(document.path().display().to_string()),
        ),
        ("path".to_owned(), Value::from(path)),
        ("changed".to_owned(), Value::from(changed)),
    ])))
}

/// A path that goes through a secret scalar cannot be followed, and the
/// ordinary refusal would name the scalar's type.
fn refuse_beneath_secret_leaf(
    document: &DocumentFile,
    path: &str,
    addressing: Addressing<'_>,
    redactor: &Redactor,
) -> Result<(), CommandError> {
    let segments = parse_path(path)?;
    for depth in 1..segments.len() {
        let prefix = join_path(&segments[..depth]);
        let (route, found) = locate_with_route(document.value(), &prefix, addressing)?;
        match found {
            Ok(value) if !is_container(value) && redactor.is_secret_path(&route) => {
                return Err(CommandError::runtime(
                    "document_secret_redacted",
                    format!("path `{path}` goes through a secret that holds nothing to edit"),
                ));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

fn is_container(value: &DocumentValue) -> bool {
    matches!(value, DocumentValue::Array(_) | DocumentValue::Object(_))
}

/// Null and the empty string put no secret on argv.
fn is_blank(value: &DocumentValue) -> bool {
    value.is_null() || value.as_str() == Some("")
}

fn secret_on_argv(path: &str) -> CommandError {
    CommandError::runtime(
        "document_secret_argv",
        format!(
            "a secret cannot be written from argv to `{path}`; read it from a file, a \
             descriptor, or (with set) --text-env or --text-prompt"
        ),
    )
}

fn replace_required(path: &str, existing: &DocumentValue, secret: bool) -> CommandError {
    let held = if secret {
        "a secret".to_string()
    } else {
        format!("an {}", existing.kind_name())
    };
    CommandError::Usage(format!(
        "`{path}` holds {held}; pass --replace to put a different kind of value there"
    ))
}

/// A string over a container needs `--replace`; a bare TEXT over anything that
/// is not already a string needs the type said with `--text`.
fn refuse_overwrite(
    path: &str,
    existing: Option<&DocumentValue>,
    input: &Input,
    replace: bool,
    secret: bool,
) -> Result<(), CommandError> {
    let Some(existing) = existing else {
        return Ok(());
    };
    if is_container(existing) {
        return if replace {
            Ok(())
        } else {
            Err(replace_required(path, existing, secret))
        };
    }
    if matches!(input, Input::Bare(_)) && existing.as_str().is_none() {
        let held = if secret {
            "secret"
        } else {
            existing.kind_name()
        };
        return Err(CommandError::Usage(format!(
            "bare TEXT would turn the {held} at `{path}` into a string; pass --text to do that, \
             or --json to keep the type"
        )));
    }
    Ok(())
}
