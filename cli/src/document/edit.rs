//! In-place edits: `set`, `add`, `unset`, and `edit`, which commits several at
//! once. Each edit checks its target before it consumes input, and a call
//! commits one atomic change or none.

use super::{
    CommandError, DocumentOptions, checked_path, entry_path, file_argument, finish_edit,
    refuse_misfit, refuse_open_prompt, refuse_secret_on_argv, requested,
};
use crate::input::{named_input, open_options};
use crate::item::{self, Budget, Channels, Input};
use agent_first_data::Redactor;
use agent_first_data::cli::{CliStop, ProcessEmitter, ResolvedInvocation};
use agent_first_data::document::{
    Addressing, BareOverwrite, DocumentError, DocumentFile, PathStep, Value as DocumentValue,
    guard_bare_overwrite, join_path, locate_with_route, parse_path,
};
use agent_first_data::lint::LintOptions;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) enum Edit {
    Set { input: Input, replace: bool },
    Add { input: Input },
    Unset,
}

/// Which command asked, for the shape of its answer.
#[derive(Clone, Copy)]
enum Verb {
    Set,
    Add,
    Unset,
    Edit,
}

impl Verb {
    const fn code(self) -> &'static str {
        match self {
            Self::Set => "document_set",
            Self::Add => "document_added",
            Self::Unset => "document_unset",
            Self::Edit => "document_edited",
        }
    }
}

pub(crate) struct EditCommand {
    file: PathBuf,
    verb: Verb,
    /// In command-line order; only `edit` has more than one.
    edits: Vec<(String, Edit)>,
    options: DocumentOptions,
}

pub(crate) fn bind(invocation: &ResolvedInvocation) -> Result<EditCommand, CliStop> {
    let file = file_argument(invocation)?;
    if file == Path::new("-") {
        return Err(CliStop::invalid_argument(
            "`-` is not a valid FILE for an edit, which changes a file in place",
            "pass the file to change",
        ));
    }
    let one = || -> Result<Input, CliStop> {
        let (_, input) = item::bind(invocation, Channels::Named)?
            .pop()
            .ok_or_else(item::missing)?;
        Ok(input)
    };
    let (verb, edits) = match invocation.action_id() {
        "set" => {
            let path = entry_path("PATH", invocation.text("path")?)?;
            let input = one()?;
            let replace = invocation.flag("replace")?;
            (Verb::Set, vec![(path, Edit::Set { input, replace })])
        }
        "add" => {
            let path = checked_path("PATH", invocation.text("path")?)?;
            let input = one()?;
            (Verb::Add, vec![(path, Edit::Add { input })])
        }
        "unset" => {
            let path = entry_path("PATH", invocation.text("path")?)?;
            (Verb::Unset, vec![(path, Edit::Unset)])
        }
        _ => (Verb::Edit, bind_several(invocation)?),
    };
    let options = DocumentOptions::from_invocation(invocation)?;
    let paths = edits
        .iter()
        .map(|(path, _)| requested(path))
        .collect::<Result<Vec<_>, _>>()?;
    options.require_in_scope(&paths)?;
    Ok(EditCommand {
        file,
        verb,
        edits,
        options,
    })
}

/// The edits of `edit`: `--set PATH` and `--add PATH` with the value after
/// each, and `--unset PATH`, interleaved as argv has them.
fn bind_several(invocation: &ResolvedInvocation) -> Result<Vec<(String, Edit)>, CliStop> {
    let unset = |path: &str| Ok((entry_path("--unset", path)?, Edit::Unset));
    if !invocation.declares("set") {
        return invocation.texts("unset")?.into_iter().map(unset).collect();
    }
    let replace = invocation.flag("replace")?;
    if replace && invocation.texts("set")?.is_empty() {
        return Err(CliStop::invalid_argument(
            "--replace is about --set, and there is none",
            "drop --replace",
        ));
    }
    // The registry puts one value right after every `--set` and `--add`.
    let mut inputs = item::bind(invocation, Channels::Assigned)?.into_iter();
    invocation
        .occurrences(&["set", "add", "unset"])?
        .into_iter()
        .map(|occurrence| {
            let path = occurrence.text.unwrap_or_default();
            if occurrence.argument_id == "unset" {
                return unset(path);
            }
            let (_, input) = inputs.next().ok_or_else(item::missing)?;
            Ok(if occurrence.argument_id == "add" {
                (checked_path("--add", path)?, Edit::Add { input })
            } else {
                (entry_path("--set", path)?, Edit::Set { input, replace })
            })
        })
        .collect()
}

impl EditCommand {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let document = named_input(&self.file);
        finish_edit(self.apply(), &document, emitter)
    }

    fn apply(self) -> Result<Value, CommandError> {
        let EditCommand {
            file,
            verb,
            edits,
            options,
        } = self;
        let mut budget = options.budget();
        let mut document = DocumentFile::open(
            &file,
            open_options(options.input_format, budget.remaining()),
        )?;
        budget.charge(document.source().len());
        document.declare_identities(options.identities.iter().cloned());
        let format = document.format();
        let addressing = options.addressing(format);
        let redactor = options.redactor();
        let lint = options.lint_options(format);
        // Guard the target before consuming a stream or a prompt.
        document.ensure_mutable("edit")?;

        let before = document.source().to_owned();
        let mut paths = Vec::with_capacity(edits.len());
        for (path, edit) in edits {
            stage(
                &mut document,
                &path,
                edit,
                addressing,
                &redactor,
                &lint,
                &mut budget,
            )?;
            paths.push(path);
        }
        let changed = document.source() != before;
        if changed {
            document.save()?;
        }
        let place = match (verb, paths.as_slice()) {
            (Verb::Set | Verb::Add | Verb::Unset, [path]) => {
                ("path".to_owned(), Value::from(path.as_str()))
            }
            _ => ("paths".to_owned(), Value::from(paths)),
        };
        Ok(Value::Object(serde_json::Map::from_iter([
            ("code".to_owned(), Value::from(verb.code())),
            ("format".to_owned(), Value::from(format.cli_name())),
            (
                "file".to_owned(),
                Value::from(document.path().display().to_string()),
            ),
            place,
            ("changed".to_owned(), Value::from(changed)),
        ])))
    }
}

/// Make one edit in memory.
fn stage(
    document: &mut DocumentFile,
    path: &str,
    edit: Edit,
    addressing: Addressing<'_>,
    redactor: &Redactor,
    lint: &LintOptions,
    budget: &mut Budget,
) -> Result<(), CommandError> {
    refuse_beneath_secret_leaf(document, path, addressing, redactor)?;
    match edit {
        Edit::Unset => {
            document.unset(path)?;
        }
        Edit::Add { input } => {
            let (mut route, found) = locate_with_route(document.value(), path, addressing)?;
            let target = found?;
            if !matches!(target, DocumentValue::Array(_)) {
                if redactor.is_secret_path(&route) {
                    return Err(CommandError::runtime(
                        "document_secret_redacted",
                        format!("path `{path}` names a secret, and `add` needs an array there"),
                    )
                    .field("path", path));
                }
                return Err(DocumentError::TypeMismatch {
                    path: path.to_string(),
                    expected: "array".to_string(),
                    got: target.kind_name().to_string(),
                }
                .into());
            }
            route.push(PathStep::Element);
            refuse_open_prompt(&input, path, redactor.is_secret_path(&route))?;
            let (literal, text) = (input.is_literal(), input.is_text());
            let value = input.read(budget)?;
            if literal {
                refuse_secret_on_argv(redactor, &mut route, &value, path)?;
            }
            refuse_misfit(lint, &route, route.len() - 1, &value, text, path)?;
            document.add(path, value)?;
        }
        Edit::Set { input, replace } => {
            let (mut route, found) = locate_with_route(document.value(), path, addressing)?;
            let existing = match found {
                Ok(value) => Some(value.clone()),
                // Only a missing object member can be created. A document with
                // nothing in it may have a first one; the library knows.
                Err(DocumentError::PathNotFound { .. }) => None,
                Err(DocumentError::NotTraversable { .. }) if document.value().is_null() => None,
                Err(error) => return Err(error.into()),
            };
            let secret = redactor.is_secret_path(&route);
            refuse_open_prompt(&input, path, secret)?;
            if input.is_text() {
                refuse_overwrite(path, existing.as_ref(), &input, replace, secret)?;
            }
            let (literal, text) = (input.is_literal(), input.is_text());
            let value = input.read(budget)?;
            if let Some(existing) = &existing {
                let kind_change = existing.kind_name() != value.kind_name();
                if is_container(existing) && kind_change && !replace {
                    return Err(replace_required(path, existing, secret));
                }
            }
            if literal {
                refuse_secret_on_argv(redactor, &mut route, &value, path)?;
            }
            if existing.as_ref() != Some(&value) {
                let present = nodes_present(document, path, addressing)?;
                refuse_misfit(lint, &route, present, &value, text, path)?;
                document.set(path, value)?;
            }
        }
    }
    Ok(())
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
                )
                .field("path", path));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

/// How many nodes on the way to `path` the document already holds.
fn nodes_present(
    document: &DocumentFile,
    path: &str,
    addressing: Addressing<'_>,
) -> Result<usize, CommandError> {
    let segments = parse_path(path)?;
    for depth in 1..segments.len() {
        let prefix = join_path(&segments[..depth]);
        if locate_with_route(document.value(), &prefix, addressing)?
            .1
            .is_err()
        {
            return Ok(depth - 1);
        }
    }
    Ok(segments.len().saturating_sub(1))
}

fn is_container(value: &DocumentValue) -> bool {
    matches!(value, DocumentValue::Array(_) | DocumentValue::Object(_))
}

fn replace_required(path: &str, existing: &DocumentValue, secret: bool) -> CommandError {
    let held = if secret {
        "a secret".to_string()
    } else {
        format!("an {}", existing.kind_name())
    };
    let message = format!("`{path}` holds {held}, which a different kind of value would replace");
    kind_change(path, existing, secret, message).hint("pass --replace to put it there")
}

/// A write that would change what kind of value is there without saying so.
/// What kind a secret is stays unsaid.
fn kind_change(
    path: &str,
    existing: &DocumentValue,
    secret: bool,
    message: String,
) -> CommandError {
    let error = CommandError::refused("document_kind_change", message).field("path", path);
    if secret {
        error
    } else {
        error.field("actual_kind", existing.kind_name())
    }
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
    let (Some(existing), Err(overwrite)) = (existing, guard_bare_overwrite(existing)) else {
        return Ok(());
    };
    match overwrite {
        BareOverwrite::Container if !replace => Err(replace_required(path, existing, secret)),
        BareOverwrite::Scalar if matches!(input, Input::Bare(_)) => {
            let held = if secret {
                "secret"
            } else {
                existing.kind_name()
            };
            let message = format!("bare TEXT would turn the {held} at `{path}` into a string");
            Err(kind_change(path, existing, secret, message)
                .hint("pass --text to do that, or --json to keep the type"))
        }
        BareOverwrite::Container | BareOverwrite::Scalar => Ok(()),
    }
}
