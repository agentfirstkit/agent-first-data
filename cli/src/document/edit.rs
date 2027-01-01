//! In-place edits: `set`, `add`, `unset`, and `edit`, which commits several at
//! once. Each edit checks its target before it consumes input, and a call
//! commits one atomic change or none.

use super::condition::Condition;
use super::read::{Access, query};
use super::{
    CommandError, DocumentOptions, TypeRequirement, checked_path, entry_path, file_argument,
    finish_edit, refuse_misfit, refuse_open_prompt, refuse_secret_on_argv, requested,
};
use crate::input::{named_input, open_options};
use crate::item::{self, Budget, Channels, Input};
use agent_first_data::Redactor;
use agent_first_data::cli::{CliStop, ProcessEmitter, ResolvedInvocation};
use agent_first_data::document::{
    Addressing, BareOverwrite, Document, DocumentError, DocumentFile, PathStep, Records,
    Value as DocumentValue, guard_bare_overwrite, join_path, locate_with_route, parse_path,
};
use agent_first_data::lint::LintOptions;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone)]
struct SetOptions {
    create: bool,
    expect: Option<DocumentValue>,
    replace: bool,
    require_existing: bool,
    require_type: Option<TypeRequirement>,
}

impl SetOptions {
    fn bind(invocation: &ResolvedInvocation) -> Result<Self, CliStop> {
        Ok(Self {
            create: invocation.declares("create_key") && invocation.flag("create_key")?,
            expect: None,
            replace: invocation.flag("replace")?,
            require_existing: invocation.flag("require_existing")?,
            require_type: TypeRequirement::bind(invocation)?,
        })
    }

    fn access(&self) -> Access {
        if self.require_type.is_some() || self.expect.is_some() {
            Access::Value
        } else if self.require_existing || self.create {
            Access::Presence
        } else {
            Access::Reveal
        }
    }

    fn check(
        &self,
        document: &Document,
        path: &str,
        existing: Option<&DocumentValue>,
    ) -> Result<(), CommandError> {
        if self.create || self.access() == Access::Reveal {
            return Ok(());
        }
        let current = existing.ok_or_else(|| DocumentError::PathNotFound {
            path: path.to_owned(),
        })?;
        if let Some(expected) = &self.expect {
            check_expected(path, current, expected)?;
        }
        if let Some(requirement) = &self.require_type {
            requirement.check(Some(document), path, current)?;
        }
        Ok(())
    }
}

fn check_expected(
    path: &str,
    current: &DocumentValue,
    expected: &DocumentValue,
) -> Result<(), CommandError> {
    if !current.equivalent(expected) {
        return Err(CommandError::runtime(
            "expectation_failed",
            "Current value differs from the expected value",
        )
        .field("path", path));
    }
    Ok(())
}

#[derive(Clone)]
enum Edit {
    Expect(Condition),
    Set { input: Input, options: SetOptions },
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
    guards: Guards,
    verb: Verb,
    schema: Option<PathBuf>,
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
    let mut guards = Guards::bind(invocation)?;
    let unset = |argument: &str, path: &str| {
        let path = if guards.filters.is_empty() {
            entry_path(argument, path)?
        } else {
            checked_path(argument, path)?
        };
        Ok((path, Edit::Unset))
    };
    let (verb, edits) = match invocation.action_id() {
        "set" => {
            let path = entry_path("PATH", invocation.text("path")?)?;
            let input = one()?;
            let options = SetOptions::bind(invocation)?;
            if options.create
                && (options.require_type.is_some()
                    || options.require_existing
                    || options.expect.is_some()
                    || options.replace)
            {
                return Err(CliStop::invalid_argument(
                    "Conflicting creation and update guards",
                    "Use --create-key alone for a missing member",
                ));
            }
            (Verb::Set, vec![(path, Edit::Set { input, options })])
        }
        "add" => {
            let path = checked_path("PATH", invocation.text("path")?)?;
            let input = one()?;
            (Verb::Add, vec![(path, Edit::Add { input })])
        }
        "unset" => (Verb::Unset, vec![unset("PATH", invocation.text("path")?)?]),
        _ => (
            Verb::Edit,
            bind_several(invocation, |path| unset("--unset", path))?,
        ),
    };
    let options = DocumentOptions::from_invocation(invocation)?;
    let mut edits = edits;
    for (index, condition) in guards.expects.drain(..).rev() {
        edits.insert(index, (condition.path.clone(), Edit::Expect(condition)));
    }
    // No subsequent step may address the row that shifts into a removed slot.
    if edits
        .iter()
        .rev()
        .skip(1)
        .any(|(path, edit)| path.is_empty() && matches!(edit, Edit::Unset))
    {
        return Err(CliStop::invalid_argument(
            "Cannot edit a removed row",
            "Remove the whole row only as the last step",
        ));
    }
    let paths = edits
        .iter()
        .map(|(path, _)| requested(path))
        .collect::<Result<Vec<_>, _>>()?;
    options.require_in_scope(&paths)?;
    Ok(EditCommand {
        file,
        guards,
        verb,
        schema: if invocation.declares("schema") {
            invocation.optional_text("schema")?.map(PathBuf::from)
        } else {
            None
        },
        edits,
        options,
    })
}

/// The edits of `edit`: `--set PATH`, `--expect PATH` and `--add PATH` with the value after
/// each, and `--unset PATH`, interleaved as argv has them.
fn bind_several(
    invocation: &ResolvedInvocation,
    unset: impl Fn(&str) -> Result<(String, Edit), CliStop>,
) -> Result<Vec<(String, Edit)>, CliStop> {
    if !invocation.declares("set") {
        return invocation.texts("unset")?.into_iter().map(unset).collect();
    }
    let options = SetOptions::bind(invocation)?;
    if (options.replace || options.require_existing || options.require_type.is_some())
        && invocation.texts("set")?.is_empty()
    {
        return Err(CliStop::invalid_argument(
            "set options require at least one --set",
            "supply --set or drop --replace, --require-existing, --require-type and --require-source-type",
        ));
    }
    if invocation
        .occurrences(&["set", "replace_at", "add", "unset"])?
        .is_empty()
    {
        return Err(CliStop::invalid_argument(
            "An edit needs a change",
            "Use assert equals for a check alone, or include --set, --replace-at, --add or --unset",
        ));
    }
    // The registry puts one value right after every keyed argument.
    let mut inputs = item::bind(invocation, Channels::Assigned)?.into_iter();
    invocation
        .occurrences(&["set", "replace_at", "add", "unset"])?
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
                (
                    entry_path("--set", path)?,
                    Edit::Set {
                        input,
                        options: SetOptions {
                            replace: options.replace || occurrence.argument_id == "replace_at",
                            ..options.clone()
                        },
                    },
                )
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
            guards,
            verb,
            schema,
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

        for guard in &guards.when {
            if !guard.evaluate(document.value(), "", addressing, &redactor)? {
                return Ok(
                    serde_json::json!({"code":verb.code(),"changed":false,"skipped":true,"file":file}),
                );
            }
        }
        let mut bases = guards.rows(&document, addressing, &redactor)?;
        if matches!(edits.last(), Some((path, Edit::Unset)) if path.is_empty()) {
            // Remove higher indexes first so all paths still identify the original rows.
            bases.reverse();
        }
        let before = document.source().to_owned();
        let mut paths = Vec::with_capacity(edits.len());
        let mut edits = edits;
        if bases.len() > 1 {
            for (_, edit) in &mut edits {
                if let Edit::Set { input, .. } | Edit::Add { input } = edit
                    && !input.is_literal()
                {
                    if input.is_prompt() {
                        return Err(CommandError::runtime(
                            "invalid_prompt",
                            "Cannot prompt for several records",
                        ));
                    }
                    let text = input.is_text();
                    let value = input.clone().read(&mut budget)?;
                    *input = Input::Resolved(value, text);
                }
            }
        }
        for base in bases {
            for (path, edit) in edits.iter().cloned() {
                let path = format!("{base}{path}");
                let mutation = !matches!(edit, Edit::Expect(_));
                stage(
                    &mut document,
                    &path,
                    edit,
                    addressing,
                    &redactor,
                    &lint,
                    &mut budget,
                )?;
                if mutation {
                    paths.push(path);
                }
            }
        }
        if let Some(path) = schema {
            if super::holds_protected(&redactor, &mut Vec::new(), document.value()) {
                return Err(CommandError::runtime(
                    "document_secret_redacted",
                    "A schema cannot probe protected values",
                ));
            }
            let validator = crate::validate::read_schema(&named_input(&path), &mut budget)?;
            Records::of(&document)?
                .check(|record| validator.validate(record))
                .map_err(|issues| {
                    CommandError::runtime(
                        "staged_schema_failed",
                        "Staged document does not match the schema",
                    )
                    .field("violation_count", issues.len())
                })?;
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
            ("skipped".to_owned(), Value::Bool(false)),
        ])))
    }
}

pub(crate) struct Guards {
    pub(crate) when: Vec<Condition>,
    pub(crate) filters: Vec<Condition>,
    pub(crate) expects: Vec<(usize, Condition)>,
    within: String,
    count: Option<usize>,
}
impl Guards {
    pub(crate) fn bind(a: &ResolvedInvocation) -> Result<Self, CliStop> {
        let mut guards = Self {
            when: vec![],
            filters: vec![],
            expects: vec![],
            within: String::new(),
            count: Some(1),
        };
        let ids: Vec<_> = [
            "when_has",
            "when_missing",
            "where_has",
            "where_missing",
            "expect_has",
            "expect_missing",
            "when",
            "where",
            "expect",
            "add",
            "set",
            "unset",
            "replace_at",
        ]
        .into_iter()
        .chain(super::condition::EQUALITY)
        .chain(super::condition::ORDERED)
        .filter(|id| a.declares(id))
        .collect();
        let mut key = None;
        let mut index = 0;
        for arg in a.occurrences(&ids)? {
            let text = arg.text.unwrap_or_default();
            match arg.argument_id {
                "when_has" | "when_missing" => guards
                    .when
                    .push(Condition::presence(text, arg.argument_id == "when_has")?),
                "where_has" | "where_missing" => guards
                    .filters
                    .push(Condition::presence(text, arg.argument_id == "where_has")?),
                "expect_has" | "expect_missing" => guards.expects.push((
                    index,
                    Condition::presence(text, arg.argument_id == "expect_has")?,
                )),
                "when" | "where" | "expect" => key = Some((arg.argument_id, text)),
                "add" | "set" | "unset" | "replace_at" => index += 1,
                id => {
                    let (role, path) = key.take().ok_or_else(item::missing)?;
                    let cond = Condition::new(path, id, text)?;
                    match role {
                        "when" => guards.when.push(cond),
                        "where" => guards.filters.push(cond),
                        _ => guards.expects.push((index, cond)),
                    }
                }
            }
        }
        if a.declares("within") {
            let within = a.optional_text("within")?;
            if guards.filters.is_empty()
                && (within.is_some() || a.flag("all")? || a.was_explicit("count")?)
            {
                return Err(CliStop::invalid_argument(
                    "Missing filter",
                    "Use --where with row options",
                ));
            }
            if !guards.filters.is_empty() && !a.texts("id_at")?.is_empty() {
                return Err(CliStop::invalid_argument(
                    "Conflicting row addressing",
                    "Choose --where or --id-at",
                ));
            }
            guards.within = checked_path("--within", within.unwrap_or(""))?;
            guards.count = if a.flag("all")? {
                None
            } else {
                Some(a.optional_integer("count")?.unwrap_or(1))
            };
        }
        Ok(guards)
    }
    fn rows(
        &self,
        doc: &DocumentFile,
        addressing: Addressing<'_>,
        redactor: &Redactor,
    ) -> Result<Vec<String>, CommandError> {
        if self.filters.is_empty() {
            return Ok(vec![String::new()]);
        }
        let root = doc.value();
        let array = query(root, &self.within, addressing, redactor, Access::Value)?.1?;
        super::condition::check_type(array, &self.within, "array")?;
        let mut selected = Vec::new();
        for i in 0..array.as_array().map_or(0, Vec::len) {
            let base = format!("{}/{i}", self.within);
            let mut hit = true;
            for filter in &self.filters {
                if !filter.evaluate(root, &base, addressing, redactor)? {
                    hit = false;
                    break;
                }
            }
            if hit {
                selected.push(base);
            }
        }
        if self
            .count
            .map_or(selected.is_empty(), |n| n != selected.len())
        {
            return Err(CommandError::runtime(
                "count_mismatch",
                "Unexpected number of matching rows",
            )
            .field("matched_count", selected.len())
            .field("expected_count", self.count));
        }
        Ok(selected)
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
        Edit::Expect(condition) => {
            if !condition.evaluate_at(document.value(), path, addressing, redactor)? {
                return Err(CommandError::runtime(
                    "expectation_failed",
                    "The staged value did not satisfy the condition",
                )
                .field("path", path));
            }
        }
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
        Edit::Set { input, options } => {
            let (mut route, found) = query(
                document.value(),
                path,
                addressing,
                redactor,
                options.access(),
            )?;
            let existing = match found {
                Ok(value) => Some(value.clone()),
                // Only a missing object member can be created. A document with
                // nothing in it may have a first one; the library knows.
                Err(DocumentError::PathNotFound { .. }) => None,
                Err(DocumentError::NotTraversable { .. }) if document.value().is_null() => None,
                Err(error) => return Err(error.into()),
            };
            let secret = redactor.is_secret_path(&route);
            if let Some(expected) = &options.expect {
                refuse_secret_on_argv(redactor, &mut route, expected, path)?;
                if existing
                    .as_ref()
                    .is_some_and(|v| super::holds_protected(redactor, &mut route, v))
                {
                    return Err(CommandError::runtime(
                        "document_secret_redacted",
                        "Cannot compare a protected value",
                    ));
                }
            }
            if options.create {
                if existing.is_some() {
                    return Err(CommandError::runtime(
                        "member_exists",
                        "Creation requires an absent member",
                    )
                    .field("path", path));
                }
                let mut parts = parse_path(path)?;
                if parts.pop().is_none() {
                    return Err(CommandError::runtime(
                        "invalid_parent",
                        "Expected an object member",
                    ));
                }
                let parent = join_path(&parts);
                let (_, value) = query(
                    document.value(),
                    &parent,
                    addressing,
                    redactor,
                    Access::Value,
                )?;
                if !matches!(value?, DocumentValue::Object(_)) {
                    return Err(CommandError::runtime(
                        "invalid_parent",
                        "Expected an existing object parent",
                    ));
                }
            }
            options.check(document, path, existing.as_ref())?;
            let replace = options.replace;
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
            if !existing.as_ref().is_some_and(|v| v.equivalent(&value)) {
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
    kind_change(path, existing, secret, message)
        .hint("Inspect the existing container and choose a narrower path")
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

#[cfg(feature = "file")]
pub(crate) fn stage_set(
    doc: &mut DocumentFile,
    path: &str,
    input: Input,
    require_type: Option<String>,
    require_existing: bool,
    expect: Option<Value>,
    budget: &mut Budget,
) -> Result<(), CommandError> {
    let format = doc.format();
    doc.ensure_mutable("edit")?;
    let options = SetOptions {
        create: false,
        require_type: require_type.map(TypeRequirement::Value),
        require_existing,
        replace: false,
        expect: expect.map(Into::into),
    };
    let edit = Edit::Set { input, options };
    stage(
        doc,
        path,
        edit,
        Addressing::identified(&[]).with_heading_field(format.heading_field()),
        &Redactor::new(),
        &LintOptions::new().untyped_text_scalars(format.is_untyped_text()),
        budget,
    )
}

#[cfg(feature = "file")]
pub(crate) fn stage_add(
    doc: &mut DocumentFile,
    path: &str,
    value: DocumentValue,
    budget: &mut Budget,
) -> Result<(), CommandError> {
    let format = doc.format();
    stage(
        doc,
        path,
        Edit::Add {
            input: Input::Local(value),
        },
        Addressing::identified(&[]).with_heading_field(format.heading_field()),
        &Redactor::new(),
        &LintOptions::new().untyped_text_scalars(format.is_untyped_text()),
        budget,
    )
}
