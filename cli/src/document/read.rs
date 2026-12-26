//! Reads: the event form (`get`), the faithful raw forms (`read`, `value`,
//! `values`), and questions about structure (`type`, `count`, `keys`, `paths`).

use super::{
    CommandError, DocumentOptions, REVEAL, at_document_path, checked_path, encode, file_argument,
    finish_raw, holds_protected, output_format, requested,
};
use crate::arguments::{optional_string, repeated_strings};
use crate::input::{named_input, read_document};
use crate::item::Budget;
use agent_first_data::cli::{CliStop, ProcessEmitter, ResolvedInvocation, ValueSource};
use agent_first_data::document::{
    Addressing, DocumentError, Format as DocumentFormat, PathStep, Value as DocumentValue,
    ValueType, children, join_path, locate_with_route, parse_path, value_from_type,
};
use agent_first_data::{Names, Redactor};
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
        nul_separated: bool,
    },
    Type,
    Count {
        missing_ok: bool,
    },
    Children {
        full_paths: bool,
        missing_ok: bool,
        nul_separated: bool,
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
            .map(|path| checked_path("PATH", path))
            .transpose()?
    } else {
        None
    };
    let read = match invocation.action_id() {
        "get" => Read::Get,
        "read" => Read::Document {
            to: output_format(invocation)?,
            fallback: if invocation.declares("default_json") {
                invocation
                    .optional_json_text("default_json")?
                    .map(|text| {
                        value_from_type(ValueType::Json, Some(text)).map_err(|_| {
                            CliStop::invalid_argument(
                                "--default-json must contain valid JSON",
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
                paths
                    .iter()
                    .map(|path| checked_path("PATH", path))
                    .collect()
            };
            Read::Values {
                paths: checked(repeated_strings(invocation, "path")?)?,
                each: if invocation.declares("each") {
                    invocation
                        .optional_text("each")?
                        .map(|path| checked_path("--each", path))
                        .transpose()?
                } else {
                    None
                },
                fallback: fallback_text(invocation)?,
                missing_ok: flag(invocation, "missing_ok")?,
                nul_separated: flag(invocation, "nul")?,
            }
        }
        "type" => Read::Type,
        "count" => Read::Count {
            missing_ok: flag(invocation, "missing_ok")?,
        },
        action => Read::Children {
            full_paths: action == "paths",
            missing_ok: flag(invocation, "missing_ok")?,
            nul_separated: flag(invocation, "nul")?,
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
        Read::Get | Read::Type => false,
    };
    if fallback_for_root {
        return Err(CliStop::invalid_argument(
            "the document root is never missing, so it takes no fallback",
            "name a PATH, or leave the fallback out",
        ));
    }
    let options = DocumentOptions::from_invocation(invocation)?;
    let requests = match &read {
        Read::Values { paths, each, .. } => requests(paths, each.as_deref())?,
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

/// What a command asks for: every path, under any child of `each` if given.
pub(crate) fn requests(
    paths: &[String],
    each: Option<&str>,
) -> Result<Vec<Vec<Option<String>>>, CliStop> {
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
        .collect()
}

fn at_root(path: Option<&str>) -> bool {
    path.is_none_or(str::is_empty)
}

/// One parsed document with everything a read judges it by.
pub(crate) struct Reading<'a> {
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
        .field("path", path)
}

impl<'a> Reading<'a> {
    pub(crate) fn open(
        input: &ValueSource,
        options: &'a DocumentOptions,
        budget: &mut Budget,
    ) -> Result<Self, CommandError> {
        let document = read_document(input, options.input_format, budget)?;
        let format = document.format();
        Ok(Self {
            root: document.value().clone(),
            format,
            addressing: options.addressing(format),
            redactor: options.redactor(),
            reveal_secret: options.reveal_secret,
        })
    }

    pub(crate) fn redactor(&self) -> &Redactor {
        &self.redactor
    }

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

    /// The value at `path` with its route.
    ///
    /// A secret's name and whether it is set are public, as `get` and `keys`
    /// show them. What it holds is not: its content, its type, and anything
    /// beneath it, present or absent. A null secret is an absent one and
    /// protects nothing.
    fn locate(
        &self,
        path: &str,
        reveal: bool,
    ) -> Result<(Vec<PathStep>, Result<&DocumentValue, DocumentError>), CommandError> {
        let (route, found) = self.place(path, reveal)?;
        if !reveal
            && found.as_ref().is_ok_and(|value| !value.is_null())
            && self.redactor.is_secret_path(&route)
        {
            return Err(secret_refused(path, "names a secret"));
        }
        Ok((route, found))
    }

    /// [`locate`](Self::locate) for a question the public half answers: only a
    /// path beneath a secret is refused.
    pub(crate) fn place(
        &self,
        path: &str,
        reveal: bool,
    ) -> Result<(Vec<PathStep>, Result<&DocumentValue, DocumentError>), CommandError> {
        if !reveal && self.lies_beneath_secret(path)? {
            return Err(secret_refused(path, "lies beneath a secret"));
        }
        Ok(locate_with_route(&self.root, path, self.addressing)?)
    }

    /// [`locate`](Self::locate) for a read that `--reveal-secret` can lift.
    pub(crate) fn disclosing(
        &self,
        path: &str,
    ) -> Result<(Vec<PathStep>, Result<&DocumentValue, DocumentError>), CommandError> {
        self.locate(path, self.reveal_secret)
            .map_err(|error| match error {
                CommandError::Runtime(ref stated) if stated.code == "document_secret_redacted" => {
                    error.hint(REVEAL)
                }
                other => other,
            })
    }

    /// The child names of the container at `path`. An identified element's
    /// name is a value out of the element, so it is protected like one.
    fn child_names(
        &self,
        path: &str,
        route: &[PathStep],
        value: &DocumentValue,
        reveal: bool,
    ) -> Result<Vec<String>, CommandError> {
        let names = children(&self.root, path, self.addressing)?;
        if !reveal
            && matches!(value, DocumentValue::Array(_))
            && let Some(identity) = self.addressing.identity_at(&parse_path(path)?, route)
        {
            let protected = names.iter().any(|name| {
                let mut route = route.to_vec();
                route.extend([PathStep::Element, PathStep::Field(identity.field.clone())]);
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

    /// The path of each child of the container at `parent`, in order.
    pub(crate) fn children_of(&self, parent: &str) -> Result<Vec<String>, CommandError> {
        let (route, found) = self.disclosing(parent)?;
        let value = found?;
        require_container(parent, value)?;
        let names = self.child_names(parent, &route, value, self.reveal_secret)?;
        Ok(names
            .iter()
            .map(|name| format!("{parent}{}", join_path(&[name])))
            .collect())
    }

    /// Refuse to hand out, or answer about, protected data that
    /// `--reveal-secret` was not given for.
    pub(crate) fn deliver(
        &self,
        route: &mut Vec<PathStep>,
        value: &DocumentValue,
        path: &str,
    ) -> Result<(), CommandError> {
        if !self.reveal_secret && holds_protected(&self.redactor, route, value) {
            return Err(secret_refused(path, "holds protected data").hint(REVEAL));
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
                        format!("path `{path}` is null"),
                    )
                    .field("path", path)
                    .hint("pass --default-text TEXT to replace it"));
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
                format!("path `{path}` is a collection, not a scalar"),
            )
            .field("path", path)
            .field("actual_kind", value.kind_name())
            .hint("list its children with `keys` or read it whole with `read`"));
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

/// Records framed by newline or NUL, each with the path it was read at, which
/// `subject` puts in words. One that would split is refused before any byte is
/// written, and so is a NUL on a line, which a shell reader loses.
fn frame(
    records: &[(String, Vec<u8>)],
    nul_separated: bool,
    subject: impl Fn(&str) -> String,
) -> Result<Vec<u8>, CommandError> {
    let separator = if nul_separated { 0 } else { b'\n' };
    let mut out = Vec::new();
    for (path, bytes) in records {
        let (held, hint) = if bytes.contains(&0) {
            (
                "a NUL byte, which neither lines nor --nul can frame",
                "read it as JSON with `get` or `read`",
            )
        } else if bytes.contains(&separator) {
            ("a newline, which lines cannot frame", "pass --nul")
        } else {
            out.extend_from_slice(bytes);
            out.push(separator);
            continue;
        };
        return Err(CommandError::runtime(
            "document_unframeable",
            format!("{} holds {held}", subject(path)),
        )
        .field("path", path)
        .hint(hint));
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
        let input = named_input(&file);
        let reading = match Reading::open(&input, &options, &mut options.budget()) {
            Ok(reading) => reading,
            Err(error) => return error.finish(Some(&input), emitter),
        };
        if matches!(read, Read::Get) {
            // The value arrives redacted by its own names. The rest of the
            // envelope is afdata's, which the caller's declarations are not
            // about.
            emitter.set_redactor(
                Redactor::new()
                    .names(Names::new().foreign_at(
                        ["result", "value"].map(|key| PathStep::Field(key.to_owned())),
                    )),
            );
            return match get(&reading, path.as_deref()) {
                Ok(payload) => emitter.finish_result(payload),
                Err(error) => error.finish(Some(&input), emitter),
            };
        }
        finish_raw(raw(&reading, path.as_deref(), read), Some(&input), emitter)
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
            "{subject} is a scalar ({}), which has no children",
            value.kind_name()
        ),
    )
    .field("path", path)
    .field("actual_kind", value.kind_name())
    .hint("read it with `value`"))
}

/// The addressed value, redacted, with where it came from.
fn get(reading: &Reading<'_>, path: Option<&str>) -> Result<serde_json::Value, CommandError> {
    let value = match path {
        Some(path) => {
            // A selected value is judged by the names on its way too.
            let (route, found) = reading.place(path, false)?;
            found?.redacted_at(&route, &reading.redactor)?
        }
        None => reading.root.redacted_at(&[], &reading.redactor)?,
    };
    // Redacted first: a masked number is no longer one that JSON cannot hold.
    let value = serde_json::Value::try_from(value)
        .map_err(|error| at_document_path(error, path.unwrap_or("")))?;
    let mut payload = serde_json::json!({
        "code": "document",
        "format": reading.format.cli_name(),
        "value": value,
    });
    if let Some(path) = path {
        payload["path"] = path.into();
    }
    Ok(payload)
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
            encode(value, to, at)
        }
        Read::Value { fallback } => reading.scalar(at, fallback.as_deref()),
        Read::Values {
            paths,
            each,
            fallback,
            missing_ok,
            nul_separated,
        } => {
            let targets = match each {
                None => paths,
                Some(each) => {
                    let (_, found) = reading.disclosing(&each)?;
                    match found {
                        Err(error) if missing_ok && error.is_address_miss() => Vec::new(),
                        Ok(DocumentValue::Null) if missing_ok => Vec::new(),
                        _ => reading
                            .children_of(&each)?
                            .iter()
                            .flat_map(|child| {
                                paths.iter().map(move |path| format!("{child}{path}"))
                            })
                            .collect(),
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
            frame(&records, nul_separated, |path| format!("path `{path}`"))
        }
        Read::Type => {
            let (_, found) = reading.locate(at, false)?;
            Ok(found?.kind_name().as_bytes().to_vec())
        }
        Read::Count { missing_ok } => {
            let (_, found) = reading.locate(at, false)?;
            match found {
                Err(error) if missing_ok && error.is_address_miss() => Ok(b"0".to_vec()),
                Ok(DocumentValue::Null) if missing_ok => Ok(b"0".to_vec()),
                Err(error) => Err(error.into()),
                Ok(value) => {
                    require_container(at, value)?;
                    let children = children(&reading.root, at, reading.addressing)?;
                    Ok(children.len().to_string().into_bytes())
                }
            }
        }
        Read::Children {
            full_paths,
            missing_ok,
            nul_separated,
        } => {
            let (route, found) = reading.locate(at, false)?;
            let value = match found {
                Err(error) if missing_ok && error.is_address_miss() => return Ok(Vec::new()),
                Ok(DocumentValue::Null) if missing_ok => return Ok(Vec::new()),
                found => found?,
            };
            require_container(at, value)?;
            let names = reading.child_names(at, &route, value, false)?;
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
            frame(&records, nul_separated, |path| match path {
                "" => "a child name of the document root".to_owned(),
                path => format!("a child name of `{path}`"),
            })
        }
    }
}
