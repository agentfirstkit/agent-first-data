use super::{CommandError, DocumentOptions, finish_edit, read_file, usage_stop};
use crate::arguments::{nonempty_text, optional_string, unique_pairs};
use agent_first_data::document::{
    BareOverwrite, DocumentError, DocumentFile, Value as DocumentValue, ValueType, get_path_ref,
    guard_bare_overwrite, value_from_type,
};
use agent_first_data::{
    CliStop, ProcessEmitter, ResolvedInvocation, SourceScheme, SourceSet, ValueSource,
};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(crate) enum EditCommand {
    Set {
        file: PathBuf,
        key: String,
        value: SetValue,
        options: DocumentOptions,
    },
    Unset {
        file: PathBuf,
        key: String,
        options: DocumentOptions,
    },
    Add {
        file: PathBuf,
        key: String,
        slug: String,
        slug_field: String,
        fields: Vec<(String, DocumentValue)>,
        options: DocumentOptions,
    },
    Remove {
        file: PathBuf,
        key: String,
        slug: String,
        slug_field: String,
        options: DocumentOptions,
    },
}

impl EditCommand {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        match self {
            Self::Set {
                file,
                key,
                value,
                options,
            } => finish_edit(set_value(&file, &key, value, &options), &options, emitter),
            Self::Unset { file, key, options } => {
                finish_edit(unset_value(&file, &key, &options), &options, emitter)
            }
            Self::Add {
                file,
                key,
                slug,
                slug_field,
                fields,
                options,
            } => finish_edit(
                add_element(&file, &key, &slug, &slug_field, &fields, &options),
                &options,
                emitter,
            ),
            Self::Remove {
                file,
                key,
                slug,
                slug_field,
                options,
            } => finish_edit(
                remove_element(&file, &key, &slug, &slug_field, &options),
                &options,
                emitter,
            ),
        }
    }
}

/// What `set` writes.
pub(crate) enum SetValue {
    /// A bare VALUE: always a string, and guarded against overwriting
    /// anything that is not already one.
    Bare(String),
    /// An explicit `--value-type`, already applied to its VALUE: a malformed
    /// one is an argument error and never reaches the target.
    Typed(DocumentValue),
    /// A `--secret-from` source, classified but not yet read.
    Secret(ValueSource),
}

pub(crate) fn bind_set(invocation: &ResolvedInvocation) -> Result<EditCommand, CliStop> {
    let value = match invocation.combination_id() {
        // Classified now, before the target is opened: a malformed `fd:` or an
        // unknown source is an argument error and must win over file I/O. The
        // secret itself is read only after the target passes its checks.
        "set-secret" => SetValue::Secret(
            parse_secret_from(invocation.text("secret_from")?).map_err(CommandError::into_stop)?,
        ),
        combination => {
            let value = match combination {
                "set-value" => Some(invocation.text("value")?.to_string()),
                _ => None,
            };
            // `--value-type string` is the default; only an explicit one
            // lifts the bare-VALUE overwrite guard.
            if invocation.was_explicit("value_type")? {
                let name = invocation.text("value_type")?;
                let value_type = ValueType::parse(name).ok_or_else(|| {
                    usage_stop(format!(
                        "invalid --value-type `{name}`; expected string, number, bool, null, or json"
                    ))
                })?;
                SetValue::Typed(value_from_type(value_type, value.as_deref()).map_err(|error| {
                    CliStop::invalid_argument(
                        &error.redacted_message(),
                        "pass VALUE in the form --value-type names; `afdata set --help` lists the types",
                    )
                })?)
            } else {
                SetValue::Bare(value.ok_or_else(|| {
                    usage_stop("set requires VALUE, --value-type null, or --secret-from")
                })?)
            }
        }
    };
    Ok(EditCommand::Set {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        value,
        options: DocumentOptions::from_invocation(
            invocation,
            optional_string(invocation, "slug_field")?,
            Vec::new(),
        )?,
    })
}

pub(crate) fn bind_unset(invocation: &ResolvedInvocation) -> Result<EditCommand, CliStop> {
    Ok(EditCommand::Unset {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        options: DocumentOptions::from_invocation(
            invocation,
            optional_string(invocation, "slug_field")?,
            Vec::new(),
        )?,
    })
}

pub(crate) fn bind_add(invocation: &ResolvedInvocation) -> Result<EditCommand, CliStop> {
    let slug_field = nonempty_text(
        invocation,
        "slug_field",
        "--slug-field must not be empty",
        "name the field that identifies each element",
    )?;
    let slug = invocation.text("slug")?;
    let mut seen = HashSet::new();
    // add's FIELD=VALUE is always a string, the same zero-coercion rule as
    // set's bare VALUE — no separate type syntax.
    let fields = unique_pairs(invocation.key_values("fields")?, &mut seen)?
        .into_iter()
        .map(|(name, value)| (name, DocumentValue::String(value)))
        .collect();
    Ok(EditCommand::Add {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        slug: slug.to_string(),
        slug_field: slug_field.to_string(),
        fields,
        // `add`/`remove` take their own `--slug-field` as a concern of the
        // edit; this context drives reading and output only.
        options: DocumentOptions::from_invocation(invocation, None, Vec::new())?,
    })
}

pub(crate) fn bind_remove(invocation: &ResolvedInvocation) -> Result<EditCommand, CliStop> {
    Ok(EditCommand::Remove {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        slug: invocation.text("slug")?.to_string(),
        slug_field: invocation.text("slug_field")?.to_string(),
        options: DocumentOptions::from_invocation(invocation, None, Vec::new())?,
    })
}

fn guard_string_write(
    doc: &DocumentFile,
    key: &str,
    options: &DocumentOptions,
) -> Result<(), BareOverwrite> {
    let existing = get_path_ref(doc.value(), key, options.addressing(doc.format())).ok();
    guard_bare_overwrite(existing)
}

/// How a refused overwrite would have changed what is there.
fn overwrite_verb(overwrite: BareOverwrite) -> &'static str {
    match overwrite {
        BareOverwrite::Container(_) => "discard",
        BareOverwrite::Scalar(_) => "change",
    }
}

/// Reject a literal `-` FILE for a mutation command (D1): unlike read
/// commands (where FILE `-` means stdin), mutation commands never read
/// stdin, so `-` has no meaning and is a usage error rather than a silent
/// attempt to open a file literally named `-`.
fn open_for_edit(file: &Path, options: &DocumentOptions) -> Result<DocumentFile, CommandError> {
    if file == Path::new("-") {
        return Err(CommandError::Usage(
            "`-` is not a valid FILE for a mutation command; mutation commands never read stdin"
                .to_string(),
        ));
    }
    Ok(DocumentFile::open_capped(
        file,
        options.input_format,
        options.max_bytes,
    )?)
}

/// Check the target before reading a secret source, then stage and commit the edit.
fn set_value(
    file: &Path,
    key: &str,
    value: SetValue,
    options: &DocumentOptions,
) -> Result<Value, CommandError> {
    let mut doc = open_for_edit(file, options)?;
    // Guard the target before consuming a `--secret-from stdin`/`prompt`/`fd:N`
    // source: an unsafe target (symlink, or on unix a hardlink) must be
    // rejected before the secret is read, not after.
    doc.ensure_mutable("set")?;

    let new_value = match value {
        SetValue::Secret(secret_source) => {
            // A secret is always a string, so it gets the bare VALUE guard — and
            // before the source is read. Naming `db` for `db.password` used to
            // replace the whole mapping with the secret.
            if let Err(overwrite) = guard_string_write(&doc, key, options) {
                let inside = match overwrite {
                    BareOverwrite::Container(_) => "address a field inside it, or ",
                    BareOverwrite::Scalar(_) => "",
                };
                return Err(CommandError::Usage(format!(
                    "--secret-from would silently {verb} the {found} at `{key}`; \
                 {inside}unset `{key}` first to replace it deliberately",
                    verb = overwrite_verb(overwrite),
                    found = overwrite.found(),
                )));
            }
            DocumentValue::String(read_secret_from(&secret_source)?)
        }
        SetValue::Typed(value) => value,
        SetValue::Bare(raw) => {
            // Heterogeneous-overwrite guard: a bare VALUE is always a string, so writing one over
            // anything that is not already a string rewrites what is there — an
            // argument error, not a coercion decision. Only a brand-new key or an
            // existing string is unguarded. Containers are included: replacing an
            // array with a string used to exit 0 and discard every element.
            if let Err(overwrite) = guard_string_write(&doc, key, options) {
                let verb = overwrite_verb(overwrite);
                let keep_instruction = if overwrite.found() == "null" {
                    "pass --value-type null without VALUE to keep it".to_string()
                } else {
                    format!("pass --value-type {} to keep it", overwrite.keeps())
                };
                return Err(CommandError::Usage(format!(
                    "bare VALUE would silently {verb} the {found} at `{key}`; \
                 {keep_instruction}, or pass --value-type string to replace it explicitly",
                    found = overwrite.found(),
                )));
            }
            DocumentValue::String(raw)
        }
    };

    let addressing = options.addressing(doc.format());
    doc.set_addressed(key, new_value, addressing)?;
    commit_edit(&doc, "document_set", key, None)
}

/// `add`: append an element to the keyed list at dot-path `key` in `file`,
/// preserving the rest of the document's source formatting. Idempotency:
/// adding a `slug` that already exists is an error (`document_slug_exists`).
fn add_element(
    file: &Path,
    key: &str,
    slug: &str,
    slug_field: &str,
    fields: &[(String, DocumentValue)],
    options: &DocumentOptions,
) -> Result<Value, CommandError> {
    let mut doc = open_for_edit(file, options)?;
    doc.add(key, slug, slug_field, fields)?;
    commit_edit(&doc, "document_added", key, Some(slug))
}

/// `remove`: delete the element identified by `slug`/`slug_field` from the
/// keyed list at dot-path `key` in `file`, preserving the rest of the
/// document's source formatting. Idempotency: removing a `slug` that does
/// not exist is an error (`document_slug_not_found`).
fn remove_element(
    file: &Path,
    key: &str,
    slug: &str,
    slug_field: &str,
    options: &DocumentOptions,
) -> Result<Value, CommandError> {
    let mut doc = open_for_edit(file, options)?;
    doc.remove(key, slug, slug_field)?;
    commit_edit(&doc, "document_removed", key, Some(slug))
}

/// `unset`: remove the entry at dot-path `key` entirely from `file`,
/// preserving the rest of the document's source formatting. Idempotency:
/// unsetting an absent `key` is an error (`document_path_not_found`).
fn unset_value(file: &Path, key: &str, options: &DocumentOptions) -> Result<Value, CommandError> {
    let mut doc = open_for_edit(file, options)?;
    // `Document::unset` is idempotent, but the `afdata unset` CLI keeps its
    // strict contract: unsetting an absent key is a caught error, so scripts
    // can tell an actual removal from a no-op.
    let addressing = options.addressing(doc.format());
    if !doc.unset_addressed(key, addressing)? {
        return Err(DocumentError::PathNotFound {
            path: key.to_string(),
        }
        .into());
    }
    commit_edit(&doc, "document_unset", key, None)
}

fn commit_edit(
    doc: &DocumentFile,
    code: &str,
    key: &str,
    slug: Option<&str>,
) -> Result<Value, CommandError> {
    doc.save()?;
    let mut result = serde_json::Map::from_iter([
        ("code".to_owned(), Value::from(code)),
        ("format".to_owned(), Value::from(doc.format().cli_name())),
        ("key".to_owned(), Value::from(key)),
    ]);
    if let Some(slug) = slug {
        result.insert("slug".to_owned(), Value::from(slug));
    }
    result.insert(
        "path".to_owned(),
        Value::from(doc.path().display().to_string()),
    );
    Ok(Value::Object(result))
}

/// The sources `--secret-from` names.
///
/// `file:` is deliberately absent: `set` is already pointed at a document, and
/// a second document address in the same call reads as an operation on that
/// file rather than a source for the value. What this flag is for is the value
/// that must not appear on argv at all.
fn secret_from_sources() -> SourceSet {
    SourceSet::new([
        SourceScheme::Stdin,
        SourceScheme::Prompt,
        SourceScheme::Fd,
        SourceScheme::Env,
    ])
}

/// Classify the secret source without reading it.
///
/// Shape problems (an unrecognized keyword, a non-numeric `fd:`, an empty
/// `env:` name) are usage errors caught before target or source I/O.
fn parse_secret_from(spec: &str) -> Result<ValueSource, CommandError> {
    const EXPECTED: &str = "expected stdin, prompt, fd:<N>, or env:<VAR>";
    let sources = secret_from_sources();
    // A source set always documents `literal:VALUE`, which is exactly what
    // this flag refuses, so its summary is swapped for this flag's own list.
    let source = sources.parse(spec).map_err(|error| {
        let detail = error
            .to_string()
            .replace(&sources.syntax_summary(), EXPECTED);
        CommandError::Usage(format!("invalid --secret-from; {detail}"))
    })?;
    // A bare word that is not a source keyword would otherwise be taken as the
    // secret itself, which is the one thing this flag exists to avoid.
    if matches!(source, ValueSource::Literal(_)) {
        return Err(CommandError::Usage(format!(
            "invalid --secret-from; {EXPECTED}"
        )));
    }
    Ok(source)
}

/// Read a source that already passed invocation validation.
fn read_secret_from(source: &ValueSource) -> Result<String, CommandError> {
    source
        .read_secret()
        .map(|secret| secret.expose_secret().to_string())
        .map_err(|error| {
            CommandError::runtime("document_secret_source_failed", error.message().to_string())
        })
}
