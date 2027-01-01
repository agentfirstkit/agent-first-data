//! Redacted inspection and checked typed exports.
use super::{
    CommandError, DocumentOptions, PUBLIC_FIELDS_HINT, TypeRequirement, at_document_path,
    checked_path, encode_with_columns, file_argument, holds_protected, output_format, requested,
};
use crate::output::Publication;

use crate::input::{named_input, read_document};
use crate::item::Budget;
use agent_first_data::cli::{CliStop, ProcessEmitter, ResolvedInvocation, ValueSource};
use agent_first_data::document::{
    Addressing, Document, DocumentError, Format as DocumentFormat, PathStep,
    Value as DocumentValue, ValueType, children, join_path, locate_with_route, parse_path,
    value_from_type,
};
use agent_first_data::{Names, Redactor};
use std::path::PathBuf;

enum Read {
    Get,
    Document {
        to: Option<DocumentFormat>,
        fallback: Option<DocumentValue>,
        required: Option<TypeRequirement>,
    },
    Type {
        source: bool,
    },
    Count {
        missing_ok: bool,
    },
    Children {
        full_paths: bool,
        missing_ok: bool,
        format: String,
    },
}

pub(crate) struct ReadCommand {
    output: Publication,
    file: PathBuf,
    /// The root when the command takes no PATH.
    path: Option<String>,
    read: Read,
    options: DocumentOptions,
}

fn flag(invocation: &ResolvedInvocation, id: &str) -> Result<bool, CliStop> {
    Ok(invocation.declares(id) && invocation.flag(id)?)
}

pub(crate) fn bind(invocation: &ResolvedInvocation) -> Result<ReadCommand, CliStop> {
    let path = if invocation.declares("path") {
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
            to: if invocation.text("to")? == "text" {
                None
            } else {
                Some(output_format(invocation)?)
            },
            required: TypeRequirement::bind(invocation)?,
            fallback: if invocation.declares("default_json") {
                if let Some(text) = invocation.optional_text("default_text")? {
                    Some(DocumentValue::String(text.into()))
                } else {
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
                }
            } else {
                None
            },
        },
        "type" => Read::Type {
            source: invocation.flag("source")?,
        },
        "count" => Read::Count {
            missing_ok: flag(invocation, "missing_ok")?,
        },
        action => Read::Children {
            full_paths: action == "paths",
            missing_ok: flag(invocation, "missing_ok")?,
            format: invocation.text("to")?.into(),
        },
    };
    let fallback_for_root = match &read {
        Read::Document { fallback, .. } => fallback.is_some() && at_root(path.as_deref()),
        Read::Count { missing_ok } | Read::Children { missing_ok, .. } => {
            *missing_ok && at_root(path.as_deref())
        }
        Read::Get | Read::Type { .. } => false,
    };
    if fallback_for_root {
        return Err(CliStop::invalid_argument(
            "the document root is never missing, so it takes no fallback",
            "name a PATH, or leave the fallback out",
        ));
    }
    let options = DocumentOptions::from_invocation(invocation)?;
    let requests = vec![requested(path.as_deref().unwrap_or(""))?];
    options.require_in_scope(&requests)?;
    Ok(ReadCommand {
        output: Publication::bind(invocation)?,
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
enum Root {
    Document(Document),
    Terminal(DocumentValue),
}

impl Root {
    fn value(&self) -> &DocumentValue {
        match self {
            Self::Document(document) => document.value(),
            Self::Terminal(value) => value,
        }
    }

    fn document(&self) -> Option<&Document> {
        match self {
            Self::Document(document) => Some(document),
            Self::Terminal(_) => None,
        }
    }
}

pub(crate) struct Reading<'a> {
    root: Root,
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

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Access {
    Presence,
    Value,
    Reveal,
}

/// Conditions on writes answer the same questions as reads. Even a missing
/// path below protected data must not reveal anything about its structure.
pub(crate) fn query<'a>(
    root: &'a DocumentValue,
    path: &str,
    addressing: Addressing<'_>,
    redactor: &Redactor,
    access: Access,
) -> Result<(Vec<PathStep>, Result<&'a DocumentValue, DocumentError>), CommandError> {
    if access != Access::Reveal {
        let segments = parse_path(path)?;
        for depth in 1..segments.len() {
            let prefix = join_path(&segments[..depth]);
            let (route, found) = locate_with_route(root, &prefix, addressing)?;
            match found {
                Ok(value) if !value.is_null() && redactor.is_secret_path(&route) => {
                    return Err(secret_refused(path, "lies beneath a secret"));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    let (route, found) = locate_with_route(root, path, addressing)?;
    if access == Access::Value
        && found.as_ref().is_ok_and(|value| !value.is_null())
        && redactor.is_secret_path(&route)
    {
        return Err(secret_refused(path, "names a secret"));
    }
    Ok((route, found))
}

impl<'a> Reading<'a> {
    pub(crate) fn open(
        input: &ValueSource,
        options: &'a DocumentOptions,
        budget: &mut Budget,
    ) -> Result<Self, CommandError> {
        let mut document = read_document(input, options.input_format, budget)?;
        document.declare_identities(options.identities.iter().cloned());
        let format = document.format();
        Ok(Self {
            root: Root::Document(document),
            addressing: options.addressing(format),
            redactor: options.redactor(),
            reveal_secret: options.reveal_secret,
        })
    }

    pub(crate) fn terminal(
        input: &ValueSource,
        options: &'a DocumentOptions,
        budget: &mut Budget,
    ) -> Result<Self, CommandError> {
        let text = input.read_capped("events", budget.remaining())?;
        budget.charge(text.len());
        let mut root = None;
        crate::events::consume(&text, crate::events::Selection::ResultPayload, |value| {
            root = Some(value.clone());
            Ok(())
        })?;
        let format = agent_first_data::document::Format::Json;
        Ok(Self {
            root: Root::Terminal(root.ok_or_else(|| {
                CommandError::runtime("stream_missing_terminal", "Missing result")
            })?),
            addressing: options.addressing(format),
            redactor: options.redactor(),
            reveal_secret: options.reveal_secret,
        })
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
        query(
            self.root.value(),
            path,
            self.addressing,
            &self.redactor,
            if reveal {
                Access::Reveal
            } else {
                Access::Value
            },
        )
    }

    /// [`locate`](Self::locate) for a question the public half answers: only a
    /// path beneath a secret is refused.
    pub(crate) fn place(
        &self,
        path: &str,
        reveal: bool,
    ) -> Result<(Vec<PathStep>, Result<&DocumentValue, DocumentError>), CommandError> {
        query(
            self.root.value(),
            path,
            self.addressing,
            &self.redactor,
            if reveal {
                Access::Reveal
            } else {
                Access::Presence
            },
        )
    }

    /// [`locate`](Self::locate) for a read that `--reveal-secret` can lift.
    pub(crate) fn disclosing(
        &self,
        path: &str,
    ) -> Result<(Vec<PathStep>, Result<&DocumentValue, DocumentError>), CommandError> {
        self.locate(path, self.reveal_secret)
            .map_err(|error| match error {
                CommandError::Runtime(ref stated) if stated.code == "document_secret_redacted" => {
                    error.hint(PUBLIC_FIELDS_HINT)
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
        let names = children(self.root.value(), path, self.addressing)?;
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
            return Err(secret_refused(path, "holds protected data").hint(PUBLIC_FIELDS_HINT));
        }
        Ok(())
    }
}

/// A scalar's exact text. A number too large or precise for a machine type is
/// emitted from its stored literal, never through `f64`.
pub(crate) fn scalar_text(value: &DocumentValue, path: &str) -> Result<String, CommandError> {
    let text = match value {
        DocumentValue::String(value) | DocumentValue::Number(value) => value.clone(),
        DocumentValue::Bool(value) => value.to_string(),
        DocumentValue::Integer(value) => value.to_string(),
        DocumentValue::Unsigned(value) => value.to_string(),
        DocumentValue::Float(value) if value.is_finite() => value.to_string(),
        DocumentValue::Null => {
            return Err(
                CommandError::runtime("document_null_value", "Expected a non-null scalar")
                    .field("path", path),
            );
        }
        DocumentValue::Object(_) | DocumentValue::Array(_) => {
            return Err(
                CommandError::runtime("document_not_scalar", "Expected a non-null scalar")
                    .field("actual_kind", value.kind_name())
                    .hint("list its children with `keys` or export it with `read --raw`")
                    .field("path", path),
            );
        }
        _ => {
            return Err(DocumentError::NonFiniteNumber {
                path: path.to_owned(),
            }
            .into());
        }
    };
    Ok(text)
}

/// Frame one scalar or child name in the private output buffer. A shell
/// reader loses NUL on a line, so reject it with either separator.
fn frame(
    out: &mut Vec<u8>,
    text: &str,
    path: &str,
    nul_separated: bool,
    subject: impl FnOnce(&str) -> String,
) -> Result<(), CommandError> {
    let separator = if nul_separated { 0 } else { b'\n' };
    let bytes = text.as_bytes();
    let (held, hint) = if bytes.contains(&0) {
        (
            "a NUL byte, which neither lines nor --to nul can frame",
            "read it as JSON with `get` or `read`",
        )
    } else if bytes.contains(&separator) {
        ("a newline, which lines cannot frame", "pass --to nul")
    } else {
        out.extend_from_slice(bytes);
        out.push(separator);
        return Ok(());
    };
    Err(CommandError::runtime(
        "document_unframeable",
        format!("{} holds {held}", subject(path)),
    )
    .field("path", path)
    .hint(hint))
}

impl ReadCommand {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let ReadCommand {
            output,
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
        let text = matches!(read, Read::Type { .. });
        match raw(&reading, path.as_deref(), read) {
            Ok(bytes) if text => output.publish_text(emitter, &bytes),
            Ok(bytes) => output.publish(emitter, &bytes),
            Err(e) => e.finish(Some(&input), emitter),
        }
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
    .hint("read it with `read --raw --to text`"))
}

/// The addressed value, redacted, with where it came from.
fn get(reading: &Reading<'_>, path: Option<&str>) -> Result<serde_json::Value, CommandError> {
    let value = match path {
        Some(path) => {
            // A selected value is judged by the names on its way too.
            let (route, found) = reading.place(path, false)?;
            found?.redacted_at(&route, &reading.redactor)?
        }
        None => reading.root.value().redacted_at(&[], &reading.redactor)?,
    };
    // Redacted first: a masked number is no longer one that JSON cannot hold.
    let value = serde_json::Value::try_from(value)
        .map_err(|error| at_document_path(error, path.unwrap_or("")))?;
    let mut payload = serde_json::json!({
        "code": "document",
        "format": reading.root.document().map_or(DocumentFormat::Json, Document::format).cli_name(),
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
        Read::Document {
            to,
            fallback,
            required,
        } => {
            let (mut route, found) = reading.disclosing(at)?;
            let value = match (found, &fallback) {
                (Ok(value), Some(fallback)) if value.is_null() => fallback,
                (Ok(value), _) => {
                    reading.deliver(&mut route, value, at)?;
                    if let Some(required) = &required {
                        required.check(reading.root.document(), at, value)?;
                    }
                    value
                }
                (Err(error), Some(fallback)) if error.is_address_miss() => fallback,
                (Err(error), _) => return Err(error.into()),
            };
            let columns = if at.is_empty() {
                reading.root.document().and_then(Document::table_columns)
            } else {
                None
            };
            match to {
                Some(to) => encode_with_columns(value, to, at, columns),
                None => scalar_text(value, at).map(String::into_bytes),
            }
        }
        Read::Type { source } => {
            let (_, found) = reading.locate(at, false)?;
            let value = found?;
            let kind = if source {
                super::source_type(reading.root.document(), at, value)?
            } else {
                value.kind_name()
            };
            Ok(kind.as_bytes().to_vec())
        }
        Read::Count { missing_ok } => {
            let (_, found) = reading.locate(at, false)?;
            match found {
                Err(error) if missing_ok && error.is_address_miss() => Ok(b"0".to_vec()),
                Ok(DocumentValue::Null) if missing_ok => Ok(b"0".to_vec()),
                Err(error) => Err(error.into()),
                Ok(value) => {
                    require_container(at, value)?;
                    let children = children(reading.root.value(), at, reading.addressing)?;
                    Ok(children.len().to_string().into_bytes())
                }
            }
        }
        Read::Children {
            full_paths,
            missing_ok,
            format,
        } => {
            let (route, found) = reading.locate(at, false)?;
            let value = match found {
                Err(error) if missing_ok && error.is_address_miss() => {
                    return Ok(if format == "json" {
                        b"[]".to_vec()
                    } else {
                        Vec::new()
                    });
                }
                Ok(DocumentValue::Null) if missing_ok => {
                    return Ok(if format == "json" {
                        b"[]".to_vec()
                    } else {
                        Vec::new()
                    });
                }
                found => found?,
            };
            require_container(at, value)?;
            let names = reading.child_names(at, &route, value, false)?;
            let mut out = Vec::new();
            let mut json = Vec::new();
            for name in names {
                let line = if full_paths {
                    format!("{at}{}", join_path(&[&name]))
                } else {
                    name
                };
                if format == "json" {
                    json.push(line);
                    continue;
                }
                frame(&mut out, &line, at, format == "nul", |path| match path {
                    "" => "a child name of the document root".to_owned(),
                    path => format!("a child name of `{path}`"),
                })?;
            }
            if format == "json" {
                super::write_json_line(&mut out, &json)?;
            }
            Ok(out)
        }
    }
}

pub(crate) fn selected<'a>(
    root: &'a DocumentValue,
    path: &str,
    redactor: &Redactor,
) -> Result<&'a DocumentValue, CommandError> {
    let (mut route, v) = query(
        root,
        path,
        Addressing::identified(&[]),
        redactor,
        Access::Value,
    )?;
    let v = v?;
    if super::holds_protected(redactor, &mut route, v) {
        return Err(secret_refused(path, "contains protected data"));
    }
    Ok(v)
}
