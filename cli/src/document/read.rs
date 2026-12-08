use super::{
    CommandError, DocumentOptions, compact_json_line, finish_raw, parse_embedded_json, read_file,
};
use crate::arguments::{optional_string, repeated_strings};
use crate::output::write_raw;
use agent_first_data::document::{
    Addressing, DocumentError, MissingContainer, Value as DocumentValue, expand_path_pattern,
    get_path_ref, join_path, locate, locate_with_route, parse_path,
};
use agent_first_data::{CliStop, ProcessEmitter, Redactor, ResolvedInvocation};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) enum ReadCommand {
    Get {
        file: PathBuf,
        key: Option<String>,
        options: DocumentOptions,
    },
    Value {
        file: PathBuf,
        key: String,
        reveal_secret: bool,
        default: Option<String>,
        options: DocumentOptions,
    },
    Values {
        file: PathBuf,
        keys: Vec<String>,
        reveal_secret: bool,
        default: Option<String>,
        missing_ok: bool,
        null_separated: bool,
        options: DocumentOptions,
    },
    Json {
        file: PathBuf,
        key: Option<String>,
        reveal_secret: bool,
        default: Option<Value>,
        options: DocumentOptions,
    },
    Has {
        file: PathBuf,
        key: String,
        options: DocumentOptions,
    },
    Count {
        file: PathBuf,
        key: Option<String>,
        missing_ok: bool,
        options: DocumentOptions,
    },
    Enumerate {
        file: PathBuf,
        key: Option<String>,
        missing_ok: bool,
        null_separated: bool,
        listing: Listing,
        options: DocumentOptions,
    },
}

impl ReadCommand {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        match self {
            Self::Get { file, key, options } => {
                let result = get_payload(&file, key.as_deref(), &options);
                emitter.set_options(options.output_options());
                let result = result.and_then(|payload| {
                    emitter.finish_document_result(payload).map_err(|error| {
                        let error = match error {
                            DocumentError::NonFiniteNumber { path } => {
                                let path = path.strip_prefix("value.").unwrap_or("");
                                DocumentError::NonFiniteNumber {
                                    path: join_relative_path(key.as_deref(), path),
                                }
                            }
                            error => error,
                        };
                        CommandError::from(error)
                    })
                });
                match result {
                    Ok(code) => code,
                    Err(error) => error.finish(emitter),
                }
            }
            Self::Value {
                file,
                key,
                reveal_secret,
                default,
                options,
            } => finish_raw(
                read_value(&file, &key, reveal_secret, default.as_deref(), &options),
                &options,
                emitter,
            ),
            Self::Values {
                file,
                keys,
                reveal_secret,
                default,
                missing_ok,
                null_separated,
                options,
            } => finish_raw(
                read_values(
                    &file,
                    &keys,
                    reveal_secret,
                    default.as_deref(),
                    missing_ok,
                    null_separated,
                    &options,
                ),
                &options,
                emitter,
            ),
            Self::Json {
                file,
                key,
                reveal_secret,
                default,
                options,
            } => finish_raw(
                read_json(&file, key.as_deref(), reveal_secret, default, &options),
                &options,
                emitter,
            ),
            Self::Has { file, key, options } => {
                finish_raw(check_path(&file, &key, &options), &options, emitter)
            }
            Self::Count {
                file,
                key,
                missing_ok,
                options,
            } => finish_raw(
                count_children(&file, key.as_deref(), missing_ok, &options),
                &options,
                emitter,
            ),
            Self::Enumerate {
                file,
                key,
                missing_ok,
                null_separated,
                listing,
                options,
            } => run_enumerate(
                &file,
                key.as_deref(),
                &options,
                missing_ok,
                null_separated,
                listing,
                emitter,
            ),
        }
    }
}

pub(crate) fn bind_get(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    let secret_names = repeated_strings(invocation, "secret_name")?;
    let (key, slug_field) = match invocation.combination_id() {
        "get-value" => (
            Some(invocation.text("key")?.to_string()),
            optional_string(invocation, "slug_field")?,
        ),
        _ => (None, None),
    };
    Ok(ReadCommand::Get {
        file: read_file(invocation)?,
        key,
        options: DocumentOptions::from_invocation(invocation, slug_field, secret_names)?,
    })
}

pub(crate) fn bind_value(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    Ok(ReadCommand::Value {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        reveal_secret: invocation.flag("reveal_secret")?,
        default: optional_string(invocation, "default")?,
        options: DocumentOptions::from_invocation(
            invocation,
            optional_string(invocation, "slug_field")?,
            repeated_strings(invocation, "secret_name")?,
        )?,
    })
}

pub(crate) fn bind_values(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    Ok(ReadCommand::Values {
        file: read_file(invocation)?,
        keys: repeated_strings(invocation, "key")?,
        reveal_secret: invocation.flag("reveal_secret")?,
        default: optional_string(invocation, "default")?,
        missing_ok: invocation.flag("missing_ok")?,
        null_separated: invocation.flag("null")?,
        options: DocumentOptions::from_invocation(
            invocation,
            optional_string(invocation, "slug_field")?,
            repeated_strings(invocation, "secret_name")?,
        )?,
    })
}

pub(crate) fn bind_json(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    let (key, default, slug_field) = match invocation.combination_id() {
        "json-value" => (
            Some(invocation.text("key")?.to_string()),
            invocation
                .optional_text("default")?
                .map(|text| parse_embedded_json(text, "--default"))
                .transpose()?,
            optional_string(invocation, "slug_field")?,
        ),
        _ => (None, None, None),
    };
    Ok(ReadCommand::Json {
        file: read_file(invocation)?,
        key,
        reveal_secret: invocation.flag("reveal_secret")?,
        default,
        options: DocumentOptions::from_invocation(
            invocation,
            slug_field,
            repeated_strings(invocation, "secret_name")?,
        )?,
    })
}

pub(crate) fn bind_has(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    Ok(ReadCommand::Has {
        file: read_file(invocation)?,
        key: invocation.text("key")?.to_string(),
        options: DocumentOptions::from_invocation(
            invocation,
            optional_string(invocation, "slug_field")?,
            Vec::new(),
        )?,
    })
}

pub(crate) fn bind_count(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    let (key, missing_ok, slug_field) = match invocation.combination_id() {
        "count-container" => (
            Some(invocation.text("key")?.to_string()),
            invocation.flag("missing_ok")?,
            optional_string(invocation, "slug_field")?,
        ),
        _ => (None, false, None),
    };
    Ok(ReadCommand::Count {
        file: read_file(invocation)?,
        key,
        missing_ok,
        options: DocumentOptions::from_invocation(invocation, slug_field, Vec::new())?,
    })
}

pub(crate) fn bind_enumerate(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    let mode = if invocation.action_id() == "paths" {
        EnumerateMode::Paths
    } else {
        EnumerateMode::Keys
    };
    // The three shapes differ in what they declare: the root takes no KEY, and
    // only the slug listing requires `--slug-field` with `--slugs`.
    let combination = invocation.combination_id();
    let (key, missing_ok, slug_field, list_slugs) = if combination.ends_with("-root") {
        (None, false, None, false)
    } else if combination.ends_with("-slugs") {
        (
            Some(invocation.text("key")?.to_string()),
            invocation.flag("missing_ok")?,
            Some(invocation.text("slug_field")?.to_string()),
            invocation.flag("slugs")?,
        )
    } else {
        (
            Some(invocation.text("key")?.to_string()),
            invocation.flag("missing_ok")?,
            optional_string(invocation, "slug_field")?,
            false,
        )
    };
    let options = DocumentOptions::from_invocation(invocation, slug_field, Vec::new())?;
    Ok(ReadCommand::Enumerate {
        file: read_file(invocation)?,
        key,
        missing_ok,
        null_separated: invocation.flag("null")?,
        listing: Listing { mode, list_slugs },
        options,
    })
}

/// `json`: the value at KEY (the whole document without KEY) as compact JSON.
/// Redaction matches `get`; `--reveal-secret` lifts it for the whole subtree.
/// `--default` is JSON text that replaces a missing (`is_addressing_miss`) or
/// `null` KEY; it is parsed and re-serialized like `array --json`, and is the
/// caller's own bytes, so it is not redacted. Ambiguity never falls back.
fn read_json(
    file: &Path,
    key: Option<&str>,
    reveal_secret: bool,
    fallback: Option<Value>,
    options: &DocumentOptions,
) -> Result<Vec<u8>, CommandError> {
    let (root, doc_format) = options.read(file)?;
    let (route, mut value) = match key {
        None => (Vec::new(), Value::try_from(root)?),
        Some(key) => {
            let (route, found) = locate_with_route(&root, key, options.addressing(doc_format))?;
            let value = match found {
                Ok(value) if value.is_null() && fallback.is_some() => {
                    fallback.unwrap_or(Value::Null)
                }
                Ok(value) => to_json_at_path(value, key)?,
                Err(err) => {
                    let err = CommandError::Document(err);
                    match fallback {
                        Some(fallback) if is_addressing_miss(&err) => fallback,
                        _ => return Err(err),
                    }
                }
            };
            (route, value)
        }
    };
    if !reveal_secret {
        options.redactor().redact_in_place_at(&route, &mut value);
    }
    compact_json_line(&value)
}

/// `count`: how many direct children the container at KEY (the document root
/// without KEY) has. Objects count keys, arrays count elements, nothing
/// recurses. A scalar is `document_not_container`, as in `keys`; a `null` is
/// `document_null_value`. A missing KEY, a path through a scalar, or a `null`
/// is an error unless `--missing-ok`, which answers `0` — what `keys
/// --missing-ok` would have listed.
fn count_children(
    file: &Path,
    key: Option<&str>,
    missing_ok: bool,
    options: &DocumentOptions,
) -> Result<Vec<u8>, CommandError> {
    let (root, doc_format) = options.read(file)?;
    let target = match key {
        None => &root,
        Some(key) => match get_path_ref(&root, key, options.addressing(doc_format)) {
            Ok(target) => target,
            Err(err) => {
                let err = CommandError::Document(err);
                return if missing_ok && is_addressing_miss(&err) {
                    Ok(b"0".to_vec())
                } else {
                    Err(err)
                };
            }
        },
    };
    let count = match target {
        DocumentValue::Object(map) => map.len(),
        DocumentValue::Array(items) => items.len(),
        DocumentValue::Null if missing_ok && key.is_some() => return Ok(b"0".to_vec()),
        DocumentValue::Null => return Err(null_container_error(key)),
        _ => {
            return Err(CommandError::runtime(
                "document_not_container",
                format!(
                    "path `{}` is a scalar; nothing to count; read it with `value`",
                    key.unwrap_or("<root>")
                ),
            ));
        }
    };
    Ok(count.to_string().into_bytes())
}

/// `has`: `true`/`false` for whether KEY addresses anything. `null` is
/// present; a missing segment or a path through a scalar is `false`. Only an
/// unreadable document or a malformed or ambiguous path is an error.
fn check_path(file: &Path, key: &str, options: &DocumentOptions) -> Result<Vec<u8>, CommandError> {
    let (root, doc_format) = options.read(file)?;
    let present = match get_path_ref(&root, key, options.addressing(doc_format)) {
        Ok(_) => true,
        Err(err) => {
            let err = CommandError::Document(err);
            if is_addressing_miss(&err) {
                false
            } else {
                return Err(err);
            }
        }
    };
    Ok(if present {
        b"true".to_vec()
    } else {
        b"false".to_vec()
    })
}

/// The error for a container position (the target of `count`/`keys`/`paths`, or
/// the container a `*` expands) that holds `null`. `null` is "no value", so
/// `--missing-ok` reads it as empty; without the flag it says so. At the
/// document root (`key` is `None` or empty) there is no path to name, and no
/// flag helps, so it is a plain not-a-container error about the empty document.
fn null_container_error(key: Option<&str>) -> CommandError {
    match key.filter(|key| !key.is_empty()) {
        Some(key) => CommandError::runtime(
            "document_null_value",
            format!("path `{key}` is null; pass --missing-ok to read it as empty"),
        ),
        None => CommandError::runtime(
            "document_not_container",
            "the document is empty (its root is null); there are no children",
        ),
    }
}

/// Whether `err` is [`null_container_error`] for a path, which `--missing-ok`
/// swallows like a missing container.
fn is_null_container(err: &CommandError) -> bool {
    matches!(
        err,
        CommandError::Runtime {
            code: "document_null_value",
            ..
        }
    )
}

/// Whether `err` means "nothing is at that address" — the family `value
/// --default` and `paths`/`keys --missing-ok` are allowed to swallow. The rule
/// is the library's [`DocumentError::is_address_miss`].
fn is_addressing_miss(err: &CommandError) -> bool {
    matches!(err, CommandError::Document(doc_err) if doc_err.is_address_miss())
}

/// Extract `key`'s scalar as raw bytes for `value`: a string's bytes are
/// copied verbatim; other scalars render their display form; a null,
/// non-finite float, array, or object is rejected.
///
/// §4 digit fidelity: [`DocumentValue::Number`] is emitted byte for byte
/// from its stored literal — never routed through `f64::to_string()`, which
/// is exactly the corruption path this variant exists to avoid. `value` is
/// otherwise type-lossy (every scalar becomes plain text) but this makes it
/// digit-faithful: the exact source digits, always.
fn document_scalar_bytes(value: &DocumentValue, key: &str) -> Result<Vec<u8>, CommandError> {
    let text = match value {
        DocumentValue::String(value) => return Ok(value.as_bytes().to_vec()),
        DocumentValue::Bool(value) => value.to_string(),
        DocumentValue::Integer(value) => value.to_string(),
        DocumentValue::Unsigned(value) => value.to_string(),
        DocumentValue::Float(value) => {
            if !value.is_finite() {
                return Err(DocumentError::NonFiniteNumber {
                    path: key.to_owned(),
                }
                .into());
            }
            value.to_string()
        }
        DocumentValue::Number(text) => return Ok(text.clone().into_bytes()),
        DocumentValue::Null => {
            return Err(CommandError::runtime(
                "document_null_value",
                format!("path `{key}` is null"),
            ));
        }
        DocumentValue::Array(_) | DocumentValue::Object(_) => {
            return Err(CommandError::runtime(
                "document_not_scalar",
                format!(
                    "path `{key}` is a collection, not a scalar; list its children with `keys` \
                 or read it whole with `get`"
                ),
            ));
        }
    };
    Ok(text.into_bytes())
}

fn secret_path_refused(key: &str) -> CommandError {
    CommandError::runtime(
        "document_secret_redacted",
        format!("path `{key}` names a secret; pass --reveal-secret"),
    )
}

/// Whether a string `get` would redact under a URL-named field actually
/// carries a credential: a userinfo password or a secret-named query or
/// fragment parameter, at any redirect depth.
///
/// `get` redacts a URL value it cannot read as one clean, whitespace-free URL
/// in full, because it cannot point at the secret span inside it. `value`
/// prints one string the caller asked for by name, so it refuses only when a
/// credential is really there, and returns a credential-free value that merely
/// does not read cleanly — `mailto:x@y.z`, a path with a space in it — as is.
/// Anything this cannot read with a real URL parser still counts as carrying
/// one: `user:pass@host/db` has no scheme to anchor on and is refused.
fn url_value_carries_credentials(target: &DocumentValue, redactor: &Redactor) -> bool {
    let Some(text) = target.as_str() else {
        return true;
    };
    // A clean URL is redacted span by span, so any change is a credential.
    if redactor.url(text) != text {
        return true;
    }
    url_text_carries_credentials(text, redactor, 0)
}

fn url_text_carries_credentials(text: &str, redactor: &Redactor, depth: usize) -> bool {
    if depth >= 16 {
        return true;
    }
    let Ok(url) = url::Url::parse(text) else {
        return true;
    };
    if url.password().is_some() {
        return true;
    }
    // Without `//` the parser sees no authority at all, so `user:pass@host`
    // reads as scheme `user` and the password as path. Only a scheme whose
    // `@` separates an address rather than userinfo is taken at its word.
    if url.cannot_be_a_base() && text.contains('@') && url.scheme() != "mailto" {
        return true;
    }
    let fragment_pairs = url
        .fragment()
        .map(|fragment| url::form_urlencoded::parse(fragment.as_bytes()))
        .into_iter()
        .flatten();
    url.query_pairs()
        .chain(fragment_pairs)
        .any(|(name, value)| {
            redactor.is_secret_name(&name)
                || (url::Url::parse(&value).is_ok()
                    && url_text_carries_credentials(&value, redactor, depth + 1))
        })
}

/// `get`: read a document whole, or the value at dot-path `key` (D2 — `show`
/// no longer exists; omitting `key` is the whole-document form).
fn get_payload(
    file: &Path,
    key: Option<&str>,
    options: &DocumentOptions,
) -> Result<DocumentValue, CommandError> {
    let (root, doc_format) = options.read(file)?;
    let mut payload = std::collections::BTreeMap::new();
    payload.insert(
        "code".to_owned(),
        DocumentValue::String("document".to_owned()),
    );
    payload.insert(
        "format".to_owned(),
        DocumentValue::String(doc_format.cli_name().to_owned()),
    );
    let value = if let Some(key) = key {
        let located = locate(&root, key, options.addressing(doc_format))?;
        payload.insert("key".to_owned(), DocumentValue::String(key.to_owned()));
        // A selected value loses its public field names under the envelope.
        // Apply the original route before moving the node.
        located
            .value
            .redacted_at(&located.steps, &options.redactor())?
    } else {
        root
    };
    payload.insert("value".to_owned(), value);
    Ok(DocumentValue::Object(payload))
}

fn join_relative_path(prefix: Option<&str>, path: &str) -> String {
    match prefix {
        Some(prefix) if path.is_empty() => prefix.to_owned(),
        Some(prefix) => format!("{prefix}.{path}"),
        None => path.to_owned(),
    }
}

fn to_json_at_path(value: &DocumentValue, key: &str) -> Result<Value, DocumentError> {
    Value::try_from(value).map_err(|error| match error {
        DocumentError::NonFiniteNumber { path } => DocumentError::NonFiniteNumber {
            path: join_relative_path(Some(key), &path),
        },
        error => error,
    })
}

/// `value`: like `get` with a required KEY, but writes only the scalar's raw
/// bytes to stdout — no AFDATA envelope, no forced trailing newline. Arrays,
/// objects, and non-finite floats are rejected. A value under a secret field,
/// or a URL credential, is rejected unless `--reveal-secret` is passed (never
/// bypassed by default, not even by `--default`); both are judged by the
/// value's route, as `get` renders it. `--default VAL` prints `VAL` instead of erroring
/// when KEY's path does not exist or its value is `null`; an empty string is
/// a real value and does not trigger it (§2).
fn read_value(
    file: &Path,
    key: &str,
    reveal_secret: bool,
    default: Option<&str>,
    options: &DocumentOptions,
) -> Result<Vec<u8>, CommandError> {
    let (root, doc_format) = options.read(file)?;
    scalar_bytes_at(
        &root,
        key,
        reveal_secret,
        default,
        options.addressing(doc_format),
        options,
    )
}

/// Every path in `keys`, one line each, from a single parse of the document.
///
/// `value` re-reads and re-parses the whole file per invocation, so answering
/// "which element has name X" from a shell costs one process and one full parse
/// per candidate — 110 packages in a Cargo.lock took 400ms, and the parse work
/// grows with the square of the document. Reading many paths at once is the
/// same work done once.
///
/// Line framing is the contract, so a value containing a newline is refused
/// rather than silently splitting across two lines: a caller pairing lines with
/// the paths it asked for would read every later value against the wrong path.
fn read_values(
    file: &Path,
    keys: &[String],
    reveal_secret: bool,
    default: Option<&str>,
    missing_ok: bool,
    null_separated: bool,
    options: &DocumentOptions,
) -> Result<Vec<u8>, CommandError> {
    let (root, doc_format) = options.read(file)?;
    let addressing = options.addressing(doc_format);
    let missing = if missing_ok {
        MissingContainer::Empty
    } else {
        MissingContainer::Error
    };
    let mut expanded = Vec::new();
    for key in keys {
        let paths =
            expand_path_pattern(&root, key, addressing, missing).map_err(|err| match err {
                DocumentError::NullContainer { path } => null_container_error(Some(&path)),
                other => CommandError::Document(other),
            })?;
        expanded.extend(paths);
    }
    let separator: u8 = if null_separated { 0 } else { b'\n' };
    let mut out = Vec::new();
    for key in &expanded {
        let bytes = scalar_bytes_at(&root, key, reveal_secret, default, addressing, options)?;
        if null_separated && bytes.contains(&0) {
            return Err(CommandError::runtime(
                "document_unframeable_value",
                format!(
                    "path `{key}` holds a value containing a NUL byte, which --null output cannot frame; read that path with `value`"
                ),
            ));
        }
        if !null_separated && bytes.contains(&b'\n') {
            return Err(CommandError::runtime(
                "document_multiline_value",
                format!(
                    "path `{key}` holds a value containing a newline, which one-per-line output cannot frame; read that path with `value` or pass --null"
                ),
            ));
        }
        out.extend_from_slice(&bytes);
        out.push(separator);
    }
    Ok(out)
}

fn scalar_bytes_at(
    root: &DocumentValue,
    key: &str,
    reveal_secret: bool,
    default: Option<&str>,
    addressing: Addressing<'_>,
    options: &DocumentOptions,
) -> Result<Vec<u8>, CommandError> {
    let redactor = options.redactor();
    let (route, found) = locate_with_route(root, key, addressing)?;
    if !reveal_secret && redactor.is_secret_path(&route) {
        return Err(secret_path_refused(key));
    }
    // A fallback printed under a protected name is checked like document
    // content, but its error must not blame the document for it.
    let mut from_default = false;
    let mut target = match found {
        Ok(value) => value.clone(),
        Err(err) => {
            let err = CommandError::Document(err);
            if default.is_some() && is_addressing_miss(&err) {
                from_default = true;
                DocumentValue::String(default.unwrap_or_default().to_string())
            } else {
                return Err(err);
            }
        }
    };
    if target.is_null()
        && let Some(default) = default
    {
        from_default = true;
        target = DocumentValue::String(default.to_string());
    }
    if target.is_null() {
        return Err(CommandError::runtime(
            "document_null_value",
            format!("path `{key}` is null; pass --default to choose replacement output"),
        ));
    }
    // No secret name is on the route, so anything redaction changes here is
    // a URL field's credential scrubbing.
    let scrubbed = |raw: Value| redactor.value_at(&route, &raw) != raw;
    if !reveal_secret
        && target.is_string()
        && scrubbed(Value::try_from(&target)?)
        && url_value_carries_credentials(&target, &redactor)
    {
        return Err(CommandError::runtime(
            "document_secret_redacted",
            if from_default {
                format!(
                    "--default for `{key}` contains protected URL components; pass --reveal-secret"
                )
            } else {
                format!("path `{key}` contains protected URL components; pass --reveal-secret")
            },
        ));
    }
    document_scalar_bytes(&target, key)
}

/// `paths`/`keys` share everything except how a child name becomes an output
/// line: `Paths` emits the full grammar-escaped dot-path from the root,
/// `Keys` emits the raw child key name / array index.
enum EnumerateMode {
    Paths,
    Keys,
}

pub(crate) struct Listing {
    mode: EnumerateMode,
    list_slugs: bool,
}

/// §1: enumerate the immediate children of the container at `key` (the
/// document's top level when `key` is omitted). Rejects a scalar target (the
/// dual of `value` rejecting a container target). `--missing-ok` swallows
/// only a structural or named addressing miss into empty output + exit 0;
/// ambiguity and every other error still fail, matching `value`'s
/// stdout-stays-empty contract (R1).
fn run_enumerate(
    file: &Path,
    key: Option<&str>,
    options: &DocumentOptions,
    missing_ok: bool,
    null_separated: bool,
    listing: Listing,
    emitter: &mut ProcessEmitter,
) -> u8 {
    let slug_field = options.slug_field.as_deref().filter(|_| listing.list_slugs);
    match enumerate_children(file, key, options, listing.mode, slug_field) {
        Ok(lines) => {
            if lines
                .iter()
                .any(|line| line.contains('\0') || (!null_separated && line.contains('\n')))
            {
                let error = CommandError::runtime(
                    "document_unframeable_name",
                    "a child name cannot be represented by the selected output separator; use --null for newline-containing names, or read the parent with get".to_string(),
                );
                return finish_raw(Err(error), options, emitter);
            }
            let separator: u8 = if null_separated { 0 } else { b'\n' };
            let mut bytes = Vec::new();
            for line in &lines {
                bytes.extend_from_slice(line.as_bytes());
                bytes.push(separator);
            }
            write_raw(emitter, &bytes)
        }
        Err(err) if missing_ok && (is_addressing_miss(&err) || is_null_container(&err)) => 0,
        Err(err) => finish_raw(Err(err), options, emitter),
    }
}

/// The slug of every element of an array, in order, for `keys`/`paths` under an
/// explicit `--slug-field`. All-or-nothing: an element lacking the field (or
/// holding a non-string) fails the command with its index, and a repeated slug
/// fails with every index that shares it. Slug text never appears in an error.
fn array_slugs(
    items: &[DocumentValue],
    field: &str,
    location: &str,
) -> Result<Vec<String>, CommandError> {
    let mut slugs = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            DocumentValue::Object(map) => match map.get(field) {
                Some(DocumentValue::String(slug)) => slugs.push(slug.clone()),
                _ => {
                    return Err(CommandError::runtime(
                        "document_type_mismatch",
                        format!(
                            "element {index} of `{location}` has no string field `{field}`; \
                             --slug-field needs a string on every element"
                        ),
                    ));
                }
            },
            _ => {
                return Err(CommandError::runtime(
                    "document_type_mismatch",
                    format!(
                        "element {index} of `{location}` is not an object with a string \
                         field `{field}`"
                    ),
                ));
            }
        }
    }
    let mut indices_by_slug: std::collections::HashMap<&str, Vec<usize>> =
        std::collections::HashMap::new();
    for (index, slug) in slugs.iter().enumerate() {
        indices_by_slug
            .entry(slug.as_str())
            .or_default()
            .push(index);
    }
    // Report the repeated slug that appears first, so the error is stable.
    if let Some(same) = indices_by_slug
        .into_values()
        .filter(|same| same.len() > 1)
        .min_by_key(|same| same[0])
    {
        let indices = same
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CommandError::runtime(
            "document_ambiguous_match",
            format!(
                "field `{field}` repeats a slug {} times in `{location}` at indices {indices}",
                same.len()
            ),
        ));
    }
    Ok(slugs)
}

fn enumerate_children(
    file: &Path,
    key: Option<&str>,
    options: &DocumentOptions,
    mode: EnumerateMode,
    slug_field: Option<&str>,
) -> Result<Vec<String>, CommandError> {
    let (root, doc_format) = options.read(file)?;
    let base_segments: Vec<String> = match key {
        Some(key) => parse_path(key)?,
        None => Vec::new(),
    };
    let target = match key {
        Some(key) => {
            let (route, found) = locate_with_route(&root, key, options.addressing(doc_format))?;
            if options.redactor().is_secret_path(&route) {
                return Err(CommandError::runtime(
                    "document_secret_redacted",
                    "secret subtrees cannot be enumerated".to_string(),
                ));
            }
            found?
        }
        None => &root,
    };
    let names: Vec<String> = match target {
        DocumentValue::Null => return Err(null_container_error(key)),
        DocumentValue::Object(map) => map.keys().cloned().collect(),
        DocumentValue::Array(items) => match slug_field {
            Some(field) => array_slugs(items, field, key.unwrap_or("<root>"))?,
            None => (0..items.len()).map(|index| index.to_string()).collect(),
        },
        _ => {
            return Err(CommandError::runtime(
                "document_not_container",
                format!(
                    "path `{}` is a scalar; nothing to enumerate; read it with `value`",
                    key.unwrap_or("<root>")
                ),
            ));
        }
    };
    let mut lines = Vec::with_capacity(names.len());
    for name in names {
        match mode {
            EnumerateMode::Keys => lines.push(name),
            EnumerateMode::Paths => {
                let mut segments = base_segments.clone();
                segments.push(name);
                let path = join_path(&segments);
                if slug_field.is_some()
                    && matches!(target, DocumentValue::Array(_))
                    && let Some(slug) = segments.last()
                {
                    agent_first_data::document::validate_array_slug(key.unwrap_or("<root>"), slug)
                        .map_err(CommandError::Document)?;
                }
                // Never hand back an address this tool cannot then read. A
                // `""` key at the document root joins to the empty string,
                // which names no path at all — emitting it would repeat the
                // defect the empty-segment grammar exists to remove, one
                // level up. Say so instead of printing a blank line the
                // caller will feed back and be refused.
                if path.is_empty() {
                    return Err(CommandError::runtime(
                        "document_unaddressable_key",
                        "the document root has an empty-string key, which has no path spelling; \
                         read its children by their own paths, or use `keys`"
                            .to_string(),
                    ));
                }
                lines.push(path);
            }
        }
    }
    Ok(lines)
}
