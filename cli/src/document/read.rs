//! Reads: the event form (`get`), the faithful raw forms (`read`, `value`,
//! `values`), and questions about structure (`has`, `type`, `count`, `keys`,
//! `paths`).

use super::{
    CommandError, DocumentOptions, checked_path, encode, file_argument, finish_raw,
    holds_protected, output_format, requested, usage_stop,
};
use crate::arguments::{optional_string, repeated_strings};
use agent_first_data::document::{
    Addressing, DocumentError, Format as DocumentFormat, PathStep, Value as DocumentValue,
    ValueType, children, join_path, locate_with_route, parse_path, value_from_type,
};
use agent_first_data::{CliStop, ProcessEmitter, Redactor, ResolvedInvocation};
use std::path::PathBuf;

pub(crate) enum Read {
    Get,
    Document {
        to: DocumentFormat,
        fallback: Option<DocumentValue>,
    },
    Value {
        fallback: Option<String>,
    },
    Values {
        paths: Vec<String>,
        each: Option<String>,
        fallback: Option<String>,
        missing_ok: bool,
        null_separated: bool,
    },
    Has,
    Type,
    Count {
        missing_ok: bool,
    },
    Children {
        full_paths: bool,
        missing_ok: bool,
        null_separated: bool,
    },
}

pub(crate) struct ReadCommand {
    file: PathBuf,
    /// The root when the command takes no PATH.
    path: Option<String>,
    read: Read,
    options: DocumentOptions,
}

fn flag(invocation: &ResolvedInvocation, id: &str) -> Result<bool, CliStop> {
    Ok(invocation.declares(id) && invocation.flag(id)?)
}

fn fallback_text(invocation: &ResolvedInvocation) -> Result<Option<String>, CliStop> {
    if !invocation.declares("default_text") {
        return Ok(None);
    }
    optional_string(invocation, "default_text")
}

pub(crate) fn bind(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    let path = if invocation.action_id() != "values" && invocation.declares("path") {
        invocation
            .optional_text("path")?
            .map(checked_path)
            .transpose()?
    } else {
        None
    };
    let read = match invocation.action_id() {
        "get" => Read::Get,
        "read" => Read::Document {
            to: output_format(invocation)?,
            fallback: if invocation.declares("default") {
                invocation
                    .optional_json_text("default")?
                    .map(|text| {
                        value_from_type(ValueType::Json, Some(text)).map_err(|_| {
                            CliStop::invalid_argument(
                                "--default must contain valid JSON",
                                "run `afdata read --help`",
                            )
                        })
                    })
                    .transpose()?
            } else {
                None
            },
        },
        "value" => Read::Value {
            fallback: fallback_text(invocation)?,
        },
        "values" => {
            let checked = |paths: Vec<String>| -> Result<Vec<String>, CliStop> {
                paths.iter().map(|path| checked_path(path)).collect()
            };
            Read::Values {
                paths: checked(repeated_strings(invocation, "path")?)?,
                each: if invocation.declares("each") {
                    invocation
                        .optional_text("each")?
                        .map(checked_path)
                        .transpose()?
                } else {
                    None
                },
                fallback: fallback_text(invocation)?,
                missing_ok: flag(invocation, "missing_ok")?,
                null_separated: flag(invocation, "null")?,
            }
        }
        "has" => Read::Has,
        "type" => Read::Type,
        "count" => Read::Count {
            missing_ok: flag(invocation, "missing_ok")?,
        },
        action => Read::Children {
            full_paths: action == "paths",
            missing_ok: flag(invocation, "missing_ok")?,
            null_separated: flag(invocation, "null")?,
        },
    };
    let fallback_for_root = match &read {
        Read::Document { fallback, .. } => fallback.is_some() && at_root(path.as_deref()),
        Read::Value { fallback } => fallback.is_some() && at_root(path.as_deref()),
        Read::Count { missing_ok } | Read::Children { missing_ok, .. } => {
            *missing_ok && at_root(path.as_deref())
        }
        Read::Values {
            each, missing_ok, ..
        } => *missing_ok && at_root(each.as_deref()),
        Read::Get | Read::Has | Read::Type => false,
    };
    if fallback_for_root {
        return Err(usage_stop(
            "the document root is never missing, so it takes no fallback",
        ));
    }
    let options = DocumentOptions::from_invocation(invocation)?;
    let requests = match &read {
        Read::Values { paths, each, .. } => {
            let parent = match each {
                Some(each) => {
                    let mut parent = requested(each)?;
                    parent.push(None);
                    parent
                }
                None => Vec::new(),
            };
            paths
                .iter()
                .map(|path| {
                    let mut request = parent.clone();
                    request.extend(requested(path)?);
                    Ok(request)
                })
                .collect::<Result<Vec<_>, CliStop>>()?
        }
        _ => vec![requested(path.as_deref().unwrap_or(""))?],
    };
    options.require_in_scope(&requests)?;
    Ok(ReadCommand {
        file: file_argument(invocation)?,
        path,
        read,
        options,
    })
}

fn at_root(path: Option<&str>) -> bool {
    path.is_none_or(str::is_empty)
}

/// One parsed document with everything a read judges it by.
struct Reading<'a> {
    root: DocumentValue,
    format: DocumentFormat,
    addressing: Addressing<'a>,
    redactor: Redactor,
    reveal_secret: bool,
}

fn secret_refused(path: &str, what: &str) -> CommandError {
    let subject = if path.is_empty() {
        "the document".to_string()
    } else {
        format!("path `{path}`")
    };
    CommandError::runtime("document_secret_redacted", format!("{subject} {what}"))
}

impl Reading<'_> {
    /// The value at `path` with its route. A protected name on the route is
    /// refused here, before existence is answered, so a structural question
    /// cannot probe a secret subtree.
    /// Whether `path` goes strictly below a protected value that is there.
    fn lies_beneath_secret(&self, path: &str) -> Result<bool, CommandError> {
        let segments = parse_path(path)?;
        for depth in 1..segments.len() {
            let prefix = join_path(&segments[..depth]);
            let (route, found) = locate_with_route(&self.root, &prefix, self.addressing)?;
            match found {
                Ok(value) if !value.is_null() && self.redactor.is_secret_path(&route) => {
                    return Ok(true);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        Ok(false)
    }

    fn locate(
        &self,
        path: &str,
        reveal: bool,
    ) -> Result<(Vec<PathStep>, Result<&DocumentValue, DocumentError>), CommandError> {
        let (route, found) = locate_with_route(&self.root, path, self.addressing)?;
        if !reveal && self.redactor.is_secret_path(&route) {
            return Err(secret_refused(path, "names a secret"));
        }
        Ok((route, found))
    }

    /// [`locate`](Self::locate) for a read that `--reveal-secret` can lift.
    fn disclosing(
        &self,
        path: &str,
    ) -> Result<(Vec<PathStep>, Result<&DocumentValue, DocumentError>), CommandError> {
        self.locate(path, self.reveal_secret)
            .map_err(|error| match error {
                CommandError::Runtime {
                    code: code @ "document_secret_redacted",
                    message,
                } => CommandError::Runtime {
                    code,
                    message: format!("{message}; pass --reveal-secret"),
                },
                other => other,
            })
    }

    /// The child names of the container at `path`. An identified element's
    /// name is a value out of the element, so it is protected like one.
    fn child_names(
        &self,
        path: &str,
        value: &DocumentValue,
        reveal: bool,
    ) -> Result<Vec<String>, CommandError> {
        let names = children(&self.root, path, self.addressing)?;
        if !reveal
            && matches!(value, DocumentValue::Array(_))
            && let Some(field) = self.identity_field(path)?
        {
            let protected = names.iter().any(|name| {
                let mut route = vec![PathStep::Element, PathStep::Field(field.to_owned())];
                let name = DocumentValue::String(name.clone());
                holds_protected(&self.redactor, &mut route, &name)
            });
            if protected {
                return Err(secret_refused(
                    path,
                    "identifies its elements by protected data",
                ));
            }
        }
        Ok(names)
    }

    /// The declared identity field of the array at `path`.
    fn identity_field(&self, path: &str) -> Result<Option<&str>, CommandError> {
        let segments = parse_path(path)?;
        Ok(self
            .addressing
            .identities
            .iter()
            .find(|identity| parse_path(identity.at).is_ok_and(|at| at == segments))
            .map(|identity| identity.field))
    }

    fn deliver(
        &self,
        route: &mut Vec<PathStep>,
        value: &DocumentValue,
        path: &str,
    ) -> Result<(), CommandError> {
        if !self.reveal_secret && holds_protected(&self.redactor, route, value) {
            return Err(secret_refused(
                path,
                "holds protected data; pass --reveal-secret",
            ));
        }
        Ok(())
    }

    /// One scalar as raw bytes, the form `value` and `values` print.
    fn scalar(&self, path: &str, fallback: Option<&str>) -> Result<Vec<u8>, CommandError> {
        let (mut route, found) = self.disclosing(path)?;
        let value = match found {
            Ok(value) if value.is_null() => match fallback {
                Some(fallback) => return Ok(fallback.as_bytes().to_vec()),
                None => {
                    return Err(CommandError::runtime(
                        "document_null_value",
                        format!("path `{path}` is null; pass --default-text to replace it"),
                    ));
                }
            },
            Ok(value) => value,
            Err(error) => {
                return match fallback {
                    Some(fallback) if error.is_address_miss() => Ok(fallback.as_bytes().to_vec()),
                    _ => Err(error.into()),
                };
            }
        };
        if matches!(value, DocumentValue::Array(_) | DocumentValue::Object(_)) {
            return Err(CommandError::runtime(
                "document_not_scalar",
                format!(
                    "path `{path}` is a collection, not a scalar; list its children with `keys` \
                     or read it whole with `read`"
                ),
            ));
        }
        self.deliver(&mut route, value, path)?;
        scalar_bytes(value, path)
    }
}

/// A scalar's exact text. A number too large or precise for a machine type is
/// emitted from its stored literal, never through `f64`.
fn scalar_bytes(value: &DocumentValue, path: &str) -> Result<Vec<u8>, CommandError> {
    let text = match value {
        DocumentValue::String(value) => return Ok(value.as_bytes().to_vec()),
        DocumentValue::Number(text) => return Ok(text.clone().into_bytes()),
        DocumentValue::Bool(value) => value.to_string(),
        DocumentValue::Integer(value) => value.to_string(),
        DocumentValue::Unsigned(value) => value.to_string(),
        DocumentValue::Float(value) if value.is_finite() => value.to_string(),
        _ => {
            return Err(DocumentError::NonFiniteNumber {
                path: path.to_owned(),
            }
            .into());
        }
    };
    Ok(text.into_bytes())
}

fn kind(value: &DocumentValue) -> &'static str {
    match value {
        DocumentValue::Object(_) => "object",
        DocumentValue::Array(_) => "array",
        DocumentValue::String(_) => "string",
        DocumentValue::Integer(_)
        | DocumentValue::Unsigned(_)
        | DocumentValue::Float(_)
        | DocumentValue::Number(_) => "number",
        DocumentValue::Bool(_) => "boolean",
        DocumentValue::Null => "null",
    }
}

/// Records framed by newline or NUL. A record that would split is refused
/// before any byte is written.
fn frame(records: &[(String, Vec<u8>)], null_separated: bool) -> Result<Vec<u8>, CommandError> {
    let separator = if null_separated { 0 } else { b'\n' };
    let mut out = Vec::new();
    for (path, bytes) in records {
        if bytes.contains(&separator) {
            return Err(if null_separated {
                CommandError::runtime(
                    "document_unframeable_value",
                    format!("path `{path}` holds a NUL byte, which --null output cannot frame"),
                )
            } else {
                CommandError::runtime(
                    "document_multiline_value",
                    format!(
                        "path `{path}` holds a newline, which one-per-line output cannot frame; \
                         pass --null"
                    ),
                )
            });
        }
        out.extend_from_slice(bytes);
        out.push(separator);
    }
    Ok(out)
}

impl ReadCommand {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let ReadCommand {
            file,
            path,
            read,
            options,
        } = self;
        let (root, format) = match options.read(&file) {
            Ok(document) => document,
            Err(error) => return finish_raw(Err(error.into()), &options, emitter),
        };
        let identities = options.identities();
        let reading = Reading {
            root,
            format,
            addressing: options.addressing(format, &identities),
            redactor: options.redactor(),
            reveal_secret: options.reveal_secret,
        };
        if matches!(read, Read::Get) {
            emitter.set_options(options.output_options());
            return match get(&reading, path.as_deref()) {
                // The document form keeps YAML's non-finite numbers for the
                // output formats that can say them.
                Ok(payload) => match emitter.finish_document_result(payload) {
                    Ok(code) => code,
                    Err(error) => {
                        CommandError::from(at_document_path(error, path.as_deref())).finish(emitter)
                    }
                },
                Err(error) => error.finish(emitter),
            };
        }
        finish_raw(raw(&reading, path.as_deref(), read), &options, emitter)
    }
}

/// A scalar has no children; say what reads it instead. A `null` is left to the
/// library, which names it as its own case.
fn require_container(path: &str, value: &DocumentValue) -> Result<(), CommandError> {
    if matches!(
        value,
        DocumentValue::Array(_) | DocumentValue::Object(_) | DocumentValue::Null
    ) {
        return Ok(());
    }
    let subject = if path.is_empty() {
        "the document root".to_string()
    } else {
        format!("path `{path}`")
    };
    Err(CommandError::runtime(
        "document_not_container",
        format!(
            "{subject} is a scalar ({}), which has no children; read it with `value`",
            value.kind_name()
        ),
    ))
}

/// `get` reports a place in its envelope; name the place in the document.
fn at_document_path(error: DocumentError, path: Option<&str>) -> DocumentError {
    match error {
        DocumentError::NonFiniteNumber { path: inner } => DocumentError::NonFiniteNumber {
            path: format!(
                "{}{}",
                path.unwrap_or(""),
                inner.strip_prefix("/value").unwrap_or(&inner)
            ),
        },
        error => error,
    }
}

/// The addressed value, redacted, with where it came from.
fn get(reading: &Reading<'_>, path: Option<&str>) -> Result<DocumentValue, CommandError> {
    let mut payload = std::collections::BTreeMap::new();
    let text = |text: &str| DocumentValue::String(text.to_owned());
    payload.insert("code".to_owned(), text("document"));
    payload.insert("format".to_owned(), text(reading.format.cli_name()));
    let value = match path {
        Some(path) => {
            payload.insert("path".to_owned(), text(path));
            if reading.lies_beneath_secret(path)? {
                // Present or not, typed or not: everything beneath a secret is
                // answered alike.
                text("***")
            } else {
                let (route, found) = locate_with_route(&reading.root, path, reading.addressing)?;
                // A selected value loses its public field names under the
                // envelope. Apply the original route before moving the node.
                found?.redacted_at(&route, &reading.redactor)?
            }
        }
        None => reading.root.clone(),
    };
    payload.insert("value".to_owned(), value);
    Ok(DocumentValue::Object(payload))
}

fn raw(reading: &Reading<'_>, path: Option<&str>, read: Read) -> Result<Vec<u8>, CommandError> {
    let at = path.unwrap_or("");
    match read {
        Read::Get => Ok(Vec::new()),
        Read::Document { to, fallback } => {
            let (mut route, found) = reading.disclosing(at)?;
            let value = match (found, &fallback) {
                (Ok(value), Some(fallback)) if value.is_null() => fallback,
                (Ok(value), _) => {
                    reading.deliver(&mut route, value, at)?;
                    value
                }
                (Err(error), Some(fallback)) if error.is_address_miss() => fallback,
                (Err(error), _) => return Err(error.into()),
            };
            encode(value, to)
        }
        Read::Value { fallback } => reading.scalar(at, fallback.as_deref()),
        Read::Values {
            paths,
            each,
            fallback,
            missing_ok,
            null_separated,
        } => {
            let targets = match each {
                None => paths,
                Some(each) => {
                    let (_, found) = reading.disclosing(&each)?;
                    match found {
                        Err(error) if missing_ok && error.is_address_miss() => Vec::new(),
                        Ok(DocumentValue::Null) if missing_ok => Vec::new(),
                        Err(error) => return Err(error.into()),
                        Ok(value) => {
                            require_container(&each, value)?;
                            let names = reading.child_names(&each, value, reading.reveal_secret)?;
                            let mut targets = Vec::with_capacity(paths.len() * names.len());
                            for path in &paths {
                                for name in &names {
                                    targets.push(format!("{each}{}{path}", join_path(&[name])));
                                }
                            }
                            targets
                        }
                    }
                }
            };
            let records = targets
                .into_iter()
                .map(|path| {
                    let bytes = reading.scalar(&path, fallback.as_deref())?;
                    Ok((path, bytes))
                })
                .collect::<Result<Vec<_>, CommandError>>()?;
            frame(&records, null_separated)
        }
        Read::Has => {
            let (_, found) = reading.locate(at, false)?;
            match found {
                Ok(_) => Ok(b"true".to_vec()),
                Err(error) if error.is_address_miss() => Ok(b"false".to_vec()),
                Err(error) => Err(error.into()),
            }
        }
        Read::Type => {
            let (_, found) = reading.locate(at, false)?;
            Ok(kind(found?).as_bytes().to_vec())
        }
        Read::Count { missing_ok } => {
            let (_, found) = reading.locate(at, false)?;
            match found {
                Err(error) if missing_ok && error.is_address_miss() => Ok(b"0".to_vec()),
                Ok(DocumentValue::Null) if missing_ok => Ok(b"0".to_vec()),
                Err(error) => Err(error.into()),
                Ok(value) if require_container(at, value).is_ok() => {
                    Ok(children(&reading.root, at, reading.addressing)?
                        .len()
                        .to_string()
                        .into_bytes())
                }
                Ok(value) => require_container(at, value).map(|()| Vec::new()),
            }
        }
        Read::Children {
            full_paths,
            missing_ok,
            null_separated,
        } => {
            let (_, found) = reading.locate(at, false)?;
            match found {
                Err(error) if missing_ok && error.is_address_miss() => return Ok(Vec::new()),
                Ok(DocumentValue::Null) if missing_ok => return Ok(Vec::new()),
                Err(error) => return Err(error.into()),
                Ok(value) => require_container(at, value)?,
            }
            // Validates the address before it is joined with a child name.
            parse_path(at)?;
            let (_, found) = reading.locate(at, false)?;
            let names = reading.child_names(at, found?, false)?;
            let unframeable = || {
                CommandError::runtime(
                    "document_unframeable_name",
                    "a child name cannot be framed by the selected separator; use --null",
                )
            };
            // A NUL truncates a line in a shell reader, so neither framing takes one.
            if names.iter().any(|name| name.contains('\0')) {
                return Err(unframeable());
            }
            let records: Vec<(String, Vec<u8>)> = names
                .into_iter()
                .map(|name| {
                    let line = if full_paths {
                        format!("{at}{}", join_path(&[&name]))
                    } else {
                        name
                    };
                    (at.to_string(), line.into_bytes())
                })
                .collect();
            frame(&records, null_separated).map_err(|_| unframeable())
        }
    }
}
