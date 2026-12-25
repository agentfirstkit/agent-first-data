//! Why a document could not be read, addressed or changed.

pub use super::parse_error::ParseError;
use crate::file::{FileError, INPUT_NOT_UTF8};
use crate::secret::SecretString;
use crate::{ErrorBuilder, json_error};
use std::fmt;

pub type DocumentResult<T> = Result<T, DocumentError>;

/// Why a document could not be read, addressed or changed.
///
/// Printing one never shows a value of the document: `Display`, `Debug` and the
/// error chain name formats, positions, addresses, keys and kinds of value.
/// Text that a parser or a typed decode wrote about the values is held as a
/// [`SecretString`], for a caller that has decided it may be seen.
#[derive(Debug)]
pub enum DocumentError {
    /// An edit was given the empty path. The document root holds the entries
    /// that are set and removed, and is none itself.
    EmptyPath,
    EmptyValues,
    /// A segment that is not an index addressed an array nothing declares an
    /// identity for and whose format states no rule of its own.
    ///
    /// The message names the two ways out rather than the internal type that
    /// happens to be missing — a caller can supply a rule or use an index, and
    /// neither is discoverable from the name of a Rust struct.
    UnregisteredArray {
        path: String,
    },
    /// No element of the array at `at` has this identifier.
    IdentityNotFound {
        at: String,
        identifier: String,
    },
    /// An element of a declared array holds no string in its identity field.
    IdentityInvalid {
        at: String,
        field: String,
        index: usize,
    },
    /// A non-numeric segment matched several elements of the array at `prefix`.
    ///
    /// A document can repeat an identifier, or a Markdown heading. Naming
    /// several things at once is not an address, and picking the first
    /// would silently answer a different question than the one asked, so it is
    /// refused with structural candidate indices.
    ///
    /// Candidate text is deliberately absent: an error must not become a route
    /// for document content to bypass normal output redaction.
    AmbiguousMatch {
        prefix: String,
        segment: String,
        indices: Vec<usize>,
    },
    NonFiniteNumber {
        path: String,
    },
    IdentityExists {
        at: String,
        identifier: String,
    },
    /// Elements of a declared array share one identifier, so it names none of
    /// them. Carries their indices, never the value they share.
    IdentityDuplicate {
        at: String,
        field: String,
        indices: Vec<usize>,
    },
    /// An assignment would rename or remove the identity its own path selected,
    /// leaving that path pointing at nothing.
    IdentityChanged {
        path: String,
    },
    NotTraversable {
        path: String,
        got: String,
    },
    /// An operation over a container's children found `null` at `path`.
    /// Distinct from [`Self::NotContainer`] because a
    /// `null` is commonly an unset collection, which a caller may well want to
    /// read as empty, while a scalar there is a real shape mismatch.
    NullContainer {
        path: String,
    },
    /// An operation over a container's children found a scalar at `path`.
    /// `got` is a [`Value::kind_name`](crate::document::Value::kind_name).
    NotContainer {
        path: String,
        got: String,
    },
    /// The value at `path` is another kind than the caller stated. Both are
    /// names of kinds, never the value.
    TypeMismatch {
        path: String,
        expected: String,
        got: String,
    },
    /// The value at `path` does not fit the Rust type it is decoded into.
    Decode {
        path: String,
        /// What does not fit, in words that quote no value; absent when only
        /// the type's own message says it.
        reason: Option<String>,
        /// The full message, which can quote the value.
        detail: SecretString,
    },
    /// A Rust value has no form a document can hold. `reason` and `detail` are
    /// as in [`Self::Decode`].
    Encode {
        reason: Option<String>,
        detail: SecretString,
    },
    /// Nothing is at `path`.
    PathNotFound {
        path: String,
    },
    /// Nothing is at `path`, whose last segment is an index past the end of an
    /// array of `len` elements.
    IndexOutOfBounds {
        path: String,
        len: usize,
    },
    /// A parser rejected the source.
    Parse(ParseError),
    /// A path is malformed: no leading `/`, a bad `~` escape, an
    /// index past the platform's range.
    ///
    /// Distinct from [`Self::Parse`] because nothing here came from the
    /// document — the caller's own address is what failed to parse, and
    /// `detail` is afdata's own words about it. Sharing a code with a rejected
    /// *file* sent readers to inspect the wrong thing.
    PathSyntax {
        /// The address, up to the segment at fault. Absent when the text is no
        /// JSON Pointer at all: then it may be anything, a secret included.
        path: Option<String>,
        detail: String,
    },
    /// afdata declines to read a source its parser would accept, because it
    /// cannot answer honestly about it.
    ///
    /// `detail` is authored here and names the way out; it holds no document
    /// text. Distinct from
    /// [`Self::Parse`] because the file is not malformed — reporting it as
    /// a parse failure sends the reader hunting for a syntax error that is not
    /// there.
    SourceRefused {
        format: String,
        detail: String,
    },
    /// A YAML edit targets a node whose bytes are shared: reached through an
    /// alias, inside a value other sites alias, or inherited through a `<<`
    /// merge key. Writing it would change a different set of keys than the one
    /// named, so afdata declines. `detail` is afdata's own words and names the
    /// way out; it holds no document text.
    SharedNode {
        operation: String,
        path: String,
        detail: String,
    },
    /// A caller argument contradicts itself or the document. `detail` is
    /// afdata's own words about the argument, never document content.
    InvalidArgument {
        detail: String,
    },
    /// A staged edit rendered source that this format's own parser rejects or
    /// that does not read back as the requested value, caught by the read-back
    /// in `save_atomic` before any bytes reached disk.
    WriteWouldCorrupt {
        format: String,
        detail: String,
    },
    /// No format could be inferred for `path`, so nothing was parsed at all.
    ///
    /// Distinct from [`Self::Parse`] because it is about the file's name,
    /// never its contents.
    FormatUnknown {
        path: String,
    },
    /// The file could not be read or written.
    File(FileError),
    /// The source held zero bytes and its format has no empty document (an
    /// empty JSON text is not JSON). `origin` names where the bytes came from
    /// (`stdin` or a path) so the reader looks at the producer, not at syntax.
    EmptyInput {
        origin: String,
    },
    /// The source is not UTF-8 from byte `valid_up_to` on. In a file this is
    /// [`FileError::NotUtf8`].
    NotUtf8 {
        origin: String,
        valid_up_to: usize,
    },
    #[cfg(feature = "schema-validate")]
    SchemaValidation(Vec<crate::Violation>),
    /// The format has no way to do this, or none that keeps the rest of the
    /// source as it is. `detail` quotes no value.
    UnsupportedOperation {
        /// A [`Format::cli_name`](crate::document::Format::cli_name).
        format: String,
        operation: String,
        /// The address an edit was given, as the caller spelled it; absent when
        /// the operation is about the whole document.
        path: Option<String>,
        detail: String,
    },
}

/// An array in a message. The empty path is the document itself, which an empty
/// pair of backticks would not say.
struct ArrayAt<'a>(&'a str);

impl fmt::Display for ArrayAt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            "" => f.write_str("the array at the document root"),
            path => write!(f, "the array at `{path}`"),
        }
    }
}

impl fmt::Display for DocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DocumentError::EmptyPath => {
                write!(f, "the document root cannot be set or removed")
            }
            DocumentError::EmptyValues => {
                write!(f, "at least one value required")
            }
            DocumentError::UnregisteredArray { path } => {
                write!(
                    f,
                    "{} takes an index (`0`, `1`, …) unless a field that identifies its \
                     elements is declared for it",
                    ArrayAt(path)
                )
            }
            DocumentError::IdentityNotFound { at, identifier } => {
                write!(f, "no element `{identifier}` in {}", ArrayAt(at))
            }
            DocumentError::IdentityInvalid { at, field, index } => {
                write!(
                    f,
                    "element {index} of {} has no string or integer field `{field}`",
                    ArrayAt(at)
                )
            }
            DocumentError::NonFiniteNumber { path } if path.is_empty() => {
                write!(f, "the document root is a non-finite number")
            }
            DocumentError::NonFiniteNumber { path } => {
                write!(f, "path `{path}` is a non-finite number")
            }
            DocumentError::IdentityDuplicate { at, field, indices } => {
                let indices = indices
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    f,
                    "elements {indices} of {} share one value of `{field}`",
                    ArrayAt(at)
                )
            }
            DocumentError::IdentityChanged { path } => write!(
                f,
                "writing `{path}` would change the identifier that path selects"
            ),
            DocumentError::IdentityExists { at, identifier } => {
                write!(
                    f,
                    "element `{identifier}` already exists in {}",
                    ArrayAt(at)
                )
            }
            DocumentError::AmbiguousMatch {
                prefix,
                segment,
                indices,
            } => {
                let candidates = indices
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(
                    f,
                    "segment `{segment}` matches {} elements of {} at indices {candidates}",
                    indices.len(),
                    ArrayAt(prefix)
                )
            }
            // An empty prefix is the document itself: name it, and say what an empty
            // document parses to, rather than print an empty pair of backticks.
            DocumentError::NotTraversable { path, got } if path.is_empty() => {
                if got == "null" {
                    write!(
                        f,
                        "the document is empty (its root is null), cannot traverse into it"
                    )
                } else {
                    write!(f, "the document root is {got}, cannot traverse into it")
                }
            }
            DocumentError::NotTraversable { path, got } => {
                write!(f, "path `{path}` is {got}, cannot traverse further")
            }
            DocumentError::NullContainer { path } if path.is_empty() => {
                write!(
                    f,
                    "the document is empty (its root is null); there are no children"
                )
            }
            DocumentError::NullContainer { path } => {
                write!(f, "path `{path}` is null, so it has no children")
            }
            DocumentError::NotContainer { path, got } if path.is_empty() => {
                write!(f, "the document root is {got}, which has no children")
            }
            DocumentError::NotContainer { path, got } => {
                write!(f, "path `{path}` is {got}, which has no children")
            }
            DocumentError::TypeMismatch {
                path,
                expected,
                got,
            } => match path.as_str() {
                "" => write!(f, "the document root is {got}, expected {expected}"),
                path => write!(f, "path `{path}` is {got}, expected {expected}"),
            },
            DocumentError::Decode { path, reason, .. } => {
                match path.as_str() {
                    "" => write!(f, "the document")?,
                    path => write!(f, "field `{path}`")?,
                }
                write!(f, " does not fit the type it is read as")?;
                match reason {
                    Some(reason) => write!(f, ": {reason}"),
                    None => Ok(()),
                }
            }
            DocumentError::Encode { reason, .. } => {
                write!(f, "a document cannot hold this value")?;
                match reason {
                    Some(reason) => write!(f, ": {reason}"),
                    None => Ok(()),
                }
            }
            DocumentError::PathNotFound { path } => {
                write!(f, "path `{path}` not found")
            }
            DocumentError::IndexOutOfBounds { path, len } => {
                write!(f, "path `{path}` not found: the array has length {len}")
            }
            DocumentError::Parse(error) => error.fmt(f),
            DocumentError::PathSyntax { path: None, detail } => {
                write!(f, "invalid path: {detail}")
            }
            DocumentError::PathSyntax {
                path: Some(path),
                detail,
            } => write!(f, "invalid path `{path}`: {detail}"),
            DocumentError::SourceRefused { format, detail } => {
                write!(f, "refusing to read this {format}: {detail}")
            }
            DocumentError::InvalidArgument { detail } => {
                write!(f, "invalid argument: {detail}")
            }
            DocumentError::SharedNode {
                operation,
                path,
                detail,
            } => write!(f, "cannot {operation} `{path}`: {detail}"),
            DocumentError::WriteWouldCorrupt { format, detail } => {
                write!(
                    f,
                    "refusing to write: the edited {format} did not read back as the requested document ({detail}); the file is unchanged"
                )
            }
            DocumentError::FormatUnknown { path } => {
                write!(f, "cannot detect the format of `{path}` from its extension")
            }
            DocumentError::File(error) => error.fmt(f),
            DocumentError::EmptyInput { origin } => {
                write!(
                    f,
                    "{origin} is empty (zero bytes); there is no document to read"
                )
            }
            DocumentError::NotUtf8 {
                origin,
                valid_up_to,
            } => write!(
                f,
                "{origin} is not UTF-8 (valid through byte {valid_up_to})"
            ),
            #[cfg(feature = "schema-validate")]
            DocumentError::SchemaValidation(findings) => write!(
                f,
                "document failed schema validation ({} findings)",
                findings.len()
            ),
            DocumentError::UnsupportedOperation {
                format,
                operation,
                path,
                detail,
            } => match path.as_deref() {
                None => write!(f, "cannot {operation} {format}: {detail}"),
                Some("") => write!(
                    f,
                    "cannot {operation} the document root in {format}: {detail}"
                ),
                Some(path) => write!(f, "cannot {operation} `{path}` in {format}: {detail}"),
            },
        }
    }
}

impl std::error::Error for DocumentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File(error) => error.source(),
            _ => None,
        }
    }
}

impl From<FileError> for DocumentError {
    fn from(error: FileError) -> Self {
        Self::File(error)
    }
}

impl From<ParseError> for DocumentError {
    fn from(error: ParseError) -> Self {
        Self::Parse(error)
    }
}

/// The error event of a document failure; a file failure is that of the file.
///
/// What the message says of the case is in fields as well. `path` is the JSON
/// Pointer the failure is about: the address that leads nowhere, or the array
/// whose elements `index`, `indices`, `identifier` and `id_field` speak of.
impl From<&DocumentError> for ErrorBuilder {
    fn from(error: &DocumentError) -> Self {
        let mut builder = json_error(error.code(), &error.to_string()).retryable(false);
        if let Some(path) = error.path() {
            builder = builder.field("path", path.into());
        }
        match error {
            DocumentError::File(error) => return error.into(),
            DocumentError::IndexOutOfBounds { len, .. } => {
                builder = builder.field("length", (*len).into());
            }
            DocumentError::IdentityNotFound { identifier, .. }
            | DocumentError::IdentityExists { identifier, .. } => {
                builder = builder.field("identifier", identifier.as_str().into());
            }
            DocumentError::IdentityInvalid { field, index, .. } => {
                builder = builder
                    .field("id_field", field.as_str().into())
                    .field("index", (*index).into());
            }
            DocumentError::IdentityDuplicate { field, indices, .. } => {
                builder = builder
                    .field("id_field", field.as_str().into())
                    .field("indices", indices.as_slice().into());
            }
            DocumentError::AmbiguousMatch {
                segment, indices, ..
            } => {
                builder = builder
                    .field("segment", segment.as_str().into())
                    .field("indices", indices.as_slice().into());
            }
            DocumentError::NotTraversable { got, .. } | DocumentError::NotContainer { got, .. } => {
                builder = builder.field("actual_kind", got.as_str().into());
            }
            DocumentError::TypeMismatch { expected, got, .. } => {
                builder = builder
                    .field("expected_kind", expected.as_str().into())
                    .field("actual_kind", got.as_str().into());
            }
            DocumentError::UnsupportedOperation {
                format, operation, ..
            } => {
                builder = builder
                    .field("format", format.as_str().into())
                    .field("operation", operation.as_str().into());
            }
            DocumentError::NotUtf8 { valid_up_to, .. } => {
                builder = builder.field("valid_bytes", (*valid_up_to).into());
            }
            #[cfg(feature = "schema-validate")]
            DocumentError::SchemaValidation(violations) => {
                builder = builder.field("violations", serde_json::json!(violations));
            }
            DocumentError::Parse(error) => {
                for (name, number) in [("line", error.line), ("column", error.column)] {
                    if let Some(number) = number {
                        builder = builder.field(name, number.into());
                    }
                }
                if let Some(format) = error.detected_format {
                    builder = builder.field("detected_format", format.cli_name().into());
                }
            }
            _ => {}
        }
        builder
    }
}

impl DocumentError {
    pub(crate) fn unsupported(
        format: impl Into<String>,
        operation: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::UnsupportedOperation {
            format: format.into(),
            operation: operation.into(),
            path: None,
            detail: detail.into(),
        }
    }

    /// A refusal by a source editor, in terms of the edit the caller asked for:
    /// an editor sees one part of the source, a canonical address, and at times
    /// another verb that it shares its work with.
    pub(crate) fn in_edit(self, format: super::Format, operation: &str, path: &str) -> Self {
        match self {
            Self::UnsupportedOperation { detail, .. } => Self::UnsupportedOperation {
                format: format.cli_name().to_string(),
                operation: operation.to_string(),
                path: Some(path.to_string()),
                detail,
            },
            error => error,
        }
    }

    /// The JSON Pointer the failure is about, where it is about one place in
    /// the document. `""` is the whole document.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::UnregisteredArray { path }
            | Self::IdentityNotFound { at: path, .. }
            | Self::IdentityInvalid { at: path, .. }
            | Self::IdentityExists { at: path, .. }
            | Self::IdentityDuplicate { at: path, .. }
            | Self::IdentityChanged { path }
            | Self::AmbiguousMatch { prefix: path, .. }
            | Self::NonFiniteNumber { path }
            | Self::NotTraversable { path, .. }
            | Self::NullContainer { path }
            | Self::NotContainer { path, .. }
            | Self::TypeMismatch { path, .. }
            | Self::Decode { path, .. }
            | Self::PathNotFound { path }
            | Self::IndexOutOfBounds { path, .. }
            | Self::SharedNode { path, .. } => Some(path),
            Self::UnsupportedOperation { path, .. } | Self::PathSyntax { path, .. } => {
                path.as_deref()
            }
            Self::EmptyPath => Some(""),
            _ => None,
        }
    }

    /// Whether a complete new file may already have been installed.
    #[must_use]
    pub const fn commit_uncertain(&self) -> bool {
        matches!(self, Self::File(error) if error.commit_uncertain())
    }

    /// Stable, program-decidable error code for this failure category.
    ///
    /// Multiple variants share a code only when callers should handle them in
    /// the same way. An ordinary missing path is `document_path_not_found`;
    /// named array lookup distinguishes a missing slug from an ambiguous one.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Parse(_) => "document_parse_failed",
            Self::PathSyntax { .. } => "document_invalid_path",
            Self::SourceRefused { .. } => "document_source_refused",
            Self::SharedNode { .. } => "document_shared_node",
            Self::FormatUnknown { .. } => "document_format_unknown",
            Self::File(error) => error.code(),
            Self::NotUtf8 { .. } => INPUT_NOT_UTF8,
            Self::WriteWouldCorrupt { .. } => "document_write_would_corrupt",
            Self::PathNotFound { .. } | Self::IndexOutOfBounds { .. } => "document_path_not_found",
            Self::UnregisteredArray { .. } => "document_invalid_path",
            Self::NotTraversable { .. } | Self::TypeMismatch { .. } | Self::Decode { .. } => {
                "document_type_mismatch"
            }
            Self::Encode { .. } => "document_unrepresentable",
            Self::NullContainer { .. } => "document_null_value",
            Self::NotContainer { .. } => "document_not_container",
            Self::IdentityNotFound { .. } => "document_identity_not_found",
            Self::IdentityInvalid { .. } => "document_identity_invalid",
            Self::AmbiguousMatch { .. } | Self::IdentityDuplicate { .. } => {
                "document_ambiguous_match"
            }
            Self::IdentityChanged { .. } => "document_identity_changed",
            Self::NonFiniteNumber { .. } => "document_non_finite_number",
            Self::IdentityExists { .. } => "document_identity_exists",
            Self::EmptyInput { .. } => "document_empty",
            #[cfg(feature = "schema-validate")]
            Self::SchemaValidation(_) => "document_schema_invalid",
            Self::UnsupportedOperation { .. } => "document_unsupported_operation",
            Self::EmptyPath | Self::EmptyValues | Self::InvalidArgument { .. } => {
                "document_invalid_argument"
            }
        }
    }

    /// Whether this error means "nothing is at that address": the family a
    /// caller with a fallback for an absent value is entitled to swallow.
    ///
    /// No such key, an index past the end, and no element by that identifier
    /// qualify. Everything else is a fault the caller should see: a path running
    /// *through* a scalar or `null` ([`Self::NotTraversable`]) means the
    /// document does not have the shape the caller assumed, and a malformed,
    /// ambiguous or broken address names nothing in particular.
    #[must_use]
    pub fn is_address_miss(&self) -> bool {
        matches!(
            self,
            Self::PathNotFound { .. }
                | Self::IndexOutOfBounds { .. }
                | Self::IdentityNotFound { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{DocumentError, ParseError};
    use crate::file::FileError;

    #[test]
    fn document_error_codes_are_stable() {
        let cases = [
            (DocumentError::EmptyPath, "document_invalid_argument"),
            (DocumentError::EmptyValues, "document_invalid_argument"),
            (
                DocumentError::UnregisteredArray {
                    path: "items".to_string(),
                },
                "document_invalid_path",
            ),
            (
                DocumentError::IdentityNotFound {
                    at: "/items".to_string(),
                    identifier: "missing".to_string(),
                },
                "document_identity_not_found",
            ),
            (
                DocumentError::IdentityInvalid {
                    at: "/items".to_string(),
                    field: "id".to_string(),
                    index: 0,
                },
                "document_identity_invalid",
            ),
            (
                DocumentError::IdentityExists {
                    at: "/items".to_string(),
                    identifier: "existing".to_string(),
                },
                "document_identity_exists",
            ),
            (
                DocumentError::AmbiguousMatch {
                    prefix: "items".to_string(),
                    segment: "look".to_string(),
                    indices: vec![0, 2],
                },
                "document_ambiguous_match",
            ),
            (
                DocumentError::NotTraversable {
                    path: "root".to_string(),
                    got: "string".to_string(),
                },
                "document_type_mismatch",
            ),
            (
                DocumentError::TypeMismatch {
                    path: "root.key".to_string(),
                    expected: "integer".to_string(),
                    got: "string".to_string(),
                },
                "document_type_mismatch",
            ),
            (
                DocumentError::PathNotFound {
                    path: "root.key".to_string(),
                },
                "document_path_not_found",
            ),
            (
                DocumentError::EmptyInput {
                    origin: "stdin".to_string(),
                },
                "document_empty",
            ),
            (
                DocumentError::IndexOutOfBounds {
                    path: "/items/2".to_string(),
                    len: 1,
                },
                "document_path_not_found",
            ),
            (
                ParseError::stated("JSON", "invalid input").into(),
                "document_parse_failed",
            ),
            (
                DocumentError::NotUtf8 {
                    origin: "stdin".to_string(),
                    valid_up_to: 0,
                },
                "input_not_utf8",
            ),
            (
                FileError::too_large(std::path::Path::new("config.toml"), 1024).into(),
                "input_too_large",
            ),
            (
                DocumentError::unsupported("ini", "set", "unsupported"),
                "document_unsupported_operation",
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(error.code(), expected);
        }
    }

    #[test]
    fn ambiguous_match_reports_indices_without_document_content() {
        let err = DocumentError::AmbiguousMatch {
            prefix: "h1.0.h2".to_string(),
            segment: "look".to_string(),
            indices: vec![0, 2],
        };
        assert_eq!(
            err.to_string(),
            "segment `look` matches 2 elements of the array at `h1.0.h2` at indices 0, 2"
        );
    }

    #[test]
    fn not_traversable_names_the_type_not_the_value() {
        // `got` is a kind name, so nothing can echo the leaf.
        let err = DocumentError::NotTraversable {
            path: "token_secret.inner".to_string(),
            got: crate::document::Value::String("sk-live-TOPSECRET".to_string())
                .kind_name()
                .to_string(),
        };
        assert_eq!(
            err.to_string(),
            "path `token_secret.inner` is string, cannot traverse further"
        );
    }

    /// An empty path is said in words, never as an empty pair of backticks.
    #[test]
    fn an_array_at_the_root_is_named() {
        for error in [
            DocumentError::UnregisteredArray { path: "".into() },
            DocumentError::IdentityNotFound {
                at: "".into(),
                identifier: "a".into(),
            },
            DocumentError::IdentityExists {
                at: "".into(),
                identifier: "a".into(),
            },
            DocumentError::IdentityInvalid {
                at: "".into(),
                field: "id".into(),
                index: 0,
            },
            DocumentError::NonFiniteNumber { path: "".into() },
        ] {
            let message = error.to_string();
            assert!(message.contains("the document root"), "{message}");
            assert!(!message.contains("``"), "{message}");
        }
    }

    #[test]
    fn not_traversable_at_the_root_names_the_document() {
        let empty = DocumentError::NotTraversable {
            path: String::new(),
            got: "null".to_string(),
        };
        assert_eq!(
            empty.to_string(),
            "the document is empty (its root is null), cannot traverse into it"
        );
        let scalar = DocumentError::NotTraversable {
            path: String::new(),
            got: "string".to_string(),
        };
        assert_eq!(
            scalar.to_string(),
            "the document root is string, cannot traverse into it"
        );
    }
}
