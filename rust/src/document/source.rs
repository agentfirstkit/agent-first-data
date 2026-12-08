//! Parsed documents and source-preserving edits.

#[cfg(any(doc, all(test, feature = "ini")))]
use super::DocumentFile;
#[cfg(any(feature = "toml", feature = "yaml"))]
use super::format::frontmatter::{Delimiter, edit as edit_frontmatter};
use super::{Addressing, DocumentError, DocumentResult, Format, KeyedList, Value};

/// A format-neutral in-memory document: the original source text, its parsed
/// [`Value`], and the [`Format`] both came from. Has no file coupling —
/// construct it from a string or any [`std::io::Read`] the caller supplies,
/// edit it source-preservingly with [`set`](Document::set) /
/// [`unset`](Document::unset) / [`add`](Document::add) /
/// [`remove`](Document::remove), and read the result back with
/// [`source`](Document::source). [`DocumentFile`] is just this plus a path.
#[derive(Debug, Clone)]
pub struct Document {
    source: String,
    value: Value,
    format: Format,
}

impl Document {
    /// Parse `source` in the given `format`.
    ///
    /// Named `parse` (not `from_str`) deliberately: this takes an explicit
    /// `format` argument, so it is not the single-argument `std::str::FromStr`
    /// contract that `from_str` would imply.
    pub fn parse(source: &str, format: Format) -> DocumentResult<Document> {
        let value = format.load(source)?;
        Ok(Document {
            source: source.to_string(),
            value,
            format,
        })
    }

    /// Read `reader` fully to a `String`, then parse it in the given
    /// `format`.
    ///
    /// Reads only from the supplied `reader` — never touches the process's
    /// own stdin.
    pub fn from_reader<R: std::io::Read>(
        mut reader: R,
        format: Format,
    ) -> DocumentResult<Document> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        if let Some(document) = Document::parse_binary(&bytes, format)? {
            return Ok(document);
        }
        let source = String::from_utf8(bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        Document::parse_labelled(&source, format, "input")
    }

    /// Parse `source`; when it is zero bytes and the format rejects it, say so
    /// as `EmptyInput` naming `label` instead of a parser position.
    /// JSON that fails to parse but opens like an XML property list names
    /// `--input-format plist` instead of a parser position.
    fn parse_labelled(source: &str, format: Format, label: &str) -> DocumentResult<Document> {
        match Document::parse(source, format) {
            Err(DocumentError::ParseError { .. }) if source.is_empty() => {
                Err(DocumentError::EmptyInput {
                    source: label.to_string(),
                })
            }
            #[cfg(feature = "plist")]
            Err(DocumentError::ParseError { .. })
                if format == Format::Json
                    && crate::document::format::plist::looks_like_xml(source.as_bytes()) =>
            {
                Err(crate::document::format::plist::wrong_format_xml(
                    format.name(),
                ))
            }
            other => other,
        }
    }

    /// Parse raw bytes: a binary property list is decoded without UTF-8
    /// handling, everything else is decoded as UTF-8 text first.
    pub(super) fn from_bytes(
        bytes: Vec<u8>,
        format: Format,
        label: &str,
    ) -> DocumentResult<Document> {
        if let Some(document) = Document::parse_binary(&bytes, format)? {
            return Ok(document);
        }
        let source = String::from_utf8(bytes).map_err(|error| DocumentError::IoError {
            detail: format!(
                "read `{label}`: document is not UTF-8 (valid through byte {})",
                error.utf8_error().valid_up_to()
            ),
        })?;
        Document::parse_labelled(&source, format, label)
    }

    /// Recognise a binary property list from its magic. `Some` carries the
    /// parsed document, whose `source` is empty because plist is read-only and
    /// nothing reads the source of a read-only format; a binary plist read as
    /// any other format is a parse failure naming `--input-format plist`.
    #[cfg(feature = "plist")]
    fn parse_binary(bytes: &[u8], format: Format) -> DocumentResult<Option<Document>> {
        use crate::document::format::plist;
        if !plist::is_binary(bytes) {
            return Ok(None);
        }
        if format != Format::Plist {
            return Err(plist::wrong_format(format.name()));
        }
        Ok(Some(Document {
            source: String::new(),
            value: plist::load_binary(bytes)?,
            format,
        }))
    }

    #[cfg(not(feature = "plist"))]
    #[allow(clippy::unnecessary_wraps)]
    fn parse_binary(_bytes: &[u8], _format: Format) -> DocumentResult<Option<Document>> {
        Ok(None)
    }

    /// Borrow the parsed value (reflects the last successful edit).
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Borrow the current source text — the original bytes with every
    /// source-preserving edit applied. This is what [`DocumentFile::save`]
    /// writes.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The format this document was parsed from.
    pub fn format(&self) -> Format {
        self.format
    }

    /// How a non-numeric path segment resolves against an array in this
    /// document: whatever its format declares (see [`Format::array_rule`]),
    /// with no caller-declared keyed lists.
    ///
    /// Use [`addressing_keyed`](Document::addressing_keyed) to add those.
    #[must_use]
    pub fn addressing(&self) -> Addressing<'static> {
        Addressing::INDEX_ONLY.with_array_rule(self.format.array_rule())
    }

    /// [`addressing`](Document::addressing) plus the caller's keyed lists,
    /// which take precedence over the format rule for the arrays they name.
    #[must_use]
    pub fn addressing_keyed<'a>(&self, keyed_lists: &'a [KeyedList<'a>]) -> Addressing<'a> {
        Addressing::keyed(keyed_lists).with_array_rule(self.format.array_rule())
    }

    /// Resolve a dotted `path` against the parsed document and return the value
    /// at that address.
    ///
    /// A non-empty ASCII-decimal segment against an array is an index;
    /// anything else goes through the format's own rule, so a Markdown document answers
    /// `h2.look` while a JSON one refuses `deps.foo`. See
    /// [`addressing`](Document::addressing).
    pub fn value_at(&self, path: &str) -> DocumentResult<Value> {
        crate::document::get_path(&self.value, path, self.addressing())
    }

    /// [`value_at`](Document::value_at) that also returns the structural route
    /// to the value, for showing it with
    /// [`Redactor::value_at`](crate::Redactor::value_at). With keyed lists, call
    /// [`locate`](crate::document::locate) with
    /// [`addressing_keyed`](Document::addressing_keyed).
    pub fn locate(&self, path: &str) -> DocumentResult<crate::document::Located<'_>> {
        crate::document::locate(&self.value, path, self.addressing())
    }

    /// [`value_at`](Document::value_at) that also asserts the value at `path`
    /// satisfies `expected`, returning a [`DocumentError::TypeMismatch`]
    /// otherwise.
    pub fn value_at_typed(
        &self,
        path: &str,
        expected: crate::document::ValueType,
    ) -> DocumentResult<Value> {
        let value = self.value_at(path)?;
        if crate::document::value_matches_type(&value, expected) {
            Ok(value)
        } else {
            Err(DocumentError::TypeMismatch {
                path: path.to_string(),
                expected: expected.name().to_string(),
                got: value.kind_name().to_string(),
                hint: None,
            })
        }
    }

    /// Deserialize the complete document into a typed serde model.
    ///
    /// This is the convenience form of
    /// [`crate::document::from_value(self.value(), "")`](crate::document::from_value).
    /// Type errors are returned as content-redactable [`DocumentError`] values.
    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> DocumentResult<T> {
        crate::document::from_value(self.value(), "")
    }

    /// Build a value from the CLI string `raw` per an explicit
    /// [`ValueType`](crate::document::ValueType) and [`set`](Document::set) it.
    pub fn set_typed(
        &mut self,
        key: &str,
        raw: Option<&str>,
        value_type: crate::document::ValueType,
    ) -> DocumentResult<()> {
        let value = crate::document::value_from_type(value_type, raw)?;
        self.set(key, value)
    }

    /// Refuse `operation` when this document's format has no writer at all.
    ///
    /// A read-only format (see [`Format::is_read_only`]) is refused here, at
    /// the top of every mutating verb, rather than at the backend dispatch
    /// below it. The verbs stage an edit against the parsed value first, so a
    /// later refusal would report whichever backend step happened to notice —
    /// naming the wrong reason for a document that was never writable.
    pub(super) fn ensure_writable(&self, operation: &str) -> DocumentResult<()> {
        if self.format.is_read_only() {
            return Err(self.format.read_only_error(operation));
        }
        Ok(())
    }

    /// Re-render the current value in its format via [`Format::save`].
    ///
    /// This is a fresh, non-source-preserving render: comments and original
    /// formatting are not retained. Use [`source`](Document::source) after
    /// source-preserving edits to keep the original formatting.
    pub fn encode(&self) -> DocumentResult<String> {
        self.format.save(&self.value)
    }
}

impl Document {
    /// Set `key` to the typed `value`, preserving the rest of the source
    /// document. The edit is staged in memory — call
    /// [`save`](DocumentFile::save) to persist it.
    ///
    /// Backend capability mirrors [`crate::document::set_path`] where the
    /// source editor allows it: the JSON backend replaces an existing value
    /// (scalar or collection) and creates missing intermediate parent objects;
    /// YAML replaces collection blocks while preserving bytes outside the
    /// replaced block; TOML updates arrays, inline tables, and ordinary tables
    /// in place. Arrays of tables are edited by element; replacing one whole is
    /// refused. Backends return
    /// [`DocumentError::UnsupportedOperation`] when an edit cannot be expressed
    /// source-preservingly.
    pub fn set(&mut self, key: &str, value: Value) -> DocumentResult<()> {
        let addressing = self.addressing();
        self.set_addressed(key, value, addressing)
    }

    /// [`set`](Document::set) with the caller's own addressing, so a path that
    /// names an array element by its content — `identities.me.email` — can be
    /// written and not merely read.
    ///
    /// The address is canonicalized to indices first (see
    /// [`crate::document::resolve_path`]); everything below this point, the
    /// source-preserving backends included, sees only `identities.0.email`.
    pub fn set_addressed(
        &mut self,
        key: &str,
        value: Value,
        addressing: Addressing<'_>,
    ) -> DocumentResult<()> {
        self.ensure_writable("set")?;
        let base = self.set_base();
        let key = &crate::document::resolve_path(&base, key, addressing)?;
        let mut new_doc = base;
        crate::document::set_path(&mut new_doc, key, &value, Addressing::INDEX_ONLY)?;
        let target = value;
        #[allow(unreachable_patterns)]
        let output = match self.format {
            #[cfg(feature = "toml")]
            Format::Toml => {
                crate::document::format::toml::set_preserving(&self.source, key, &target)?
            }
            #[cfg(feature = "yaml")]
            Format::Yaml => {
                crate::document::format::yaml::set_preserving(&self.source, key, &target)?
            }
            Format::Json => {
                crate::document::format::json::set_preserving(&self.source, key, &target)?
            }
            #[cfg(feature = "dotenv")]
            Format::Dotenv => {
                crate::document::format::dotenv::set_preserving(&self.source, key, &target)?
            }
            #[cfg(feature = "ini")]
            Format::Ini => {
                crate::document::format::ini::set_preserving(&self.source, key, &target)?
            }
            #[cfg(feature = "toml")]
            Format::TomlFrontmatter => edit_frontmatter(&self.source, Delimiter::Plus, |body| {
                crate::document::format::toml::set_preserving(body, key, &target)
            })?,
            #[cfg(feature = "yaml")]
            Format::YamlFrontmatter => edit_frontmatter(&self.source, Delimiter::Dash, |body| {
                crate::document::format::yaml::set_preserving(body, key, &target)
            })?,
            _ => self.format.save(&new_doc)?,
        };
        self.source = output;
        self.value = new_doc;
        Ok(())
    }

    /// The value a `set` edits. A YAML document with no node in it reads as
    /// null, and a `set` starts its mapping — as an empty TOML, dotenv, or INI
    /// file already does.
    fn set_base(&self) -> Value {
        #[cfg(feature = "yaml")]
        if self.value.is_null() && self.blank_yaml_document() {
            return Value::Object(Default::default());
        }
        self.value.clone()
    }

    /// Whether this is YAML (or YAML frontmatter) holding no node at all.
    #[cfg(feature = "yaml")]
    fn blank_yaml_document(&self) -> bool {
        match self.format {
            Format::Yaml => crate::document::format::yaml::is_blank_document(&self.source),
            Format::YamlFrontmatter => crate::document::format::frontmatter::split(
                &self.source,
                crate::document::format::frontmatter::Delimiter::Dash,
            )
            .is_ok_and(|parts| crate::document::format::yaml::is_blank_document(parts.frontmatter)),
            _ => false,
        }
    }

    /// Canonicalize the address of a keyed list for `add`/`remove` through the
    /// same walk `get` and `set` use ([`crate::document::resolve_path`]): an
    /// array on the path is entered by index or by its `slug_field`, and an
    /// index that names a different element's slug is ambiguous rather than
    /// silently an index. Everything below sees only the index-only address.
    fn resolve_keyed_parent(&self, key: &str, slug_field: &str) -> DocumentResult<String> {
        let rule = crate::document::ArrayRule {
            field: slug_field,
            match_kind: crate::document::MatchKind::Exact,
        };
        let addressing = Addressing::INDEX_ONLY.with_array_rule(Some(rule));
        crate::document::resolve_path(&self.value, key, addressing)
    }

    /// Add a new element to the keyed list at `key`, identified by
    /// `slug`/`slug_field`, with the given `fields`. Preserves the rest of
    /// the source document. An empty `key` targets the document root when the
    /// root is itself the keyed array.
    ///
    /// Only JSON, YAML, and TOML backends implement a source-preserving
    /// keyed-collection editor today; other formats return
    /// [`DocumentError::UnsupportedOperation`].
    pub fn add(
        &mut self,
        key: &str,
        slug: &str,
        slug_field: &str,
        fields: &[(String, Value)],
    ) -> DocumentResult<()> {
        self.ensure_writable("add")?;
        let key = &self.resolve_keyed_parent(key, slug_field)?;
        let mut value = self.value.clone();
        let keyed_lists = [KeyedList {
            prefix: key,
            slug_field,
        }];
        crate::document::add_keyed(&mut value, key, slug, &keyed_lists, None, fields)?;
        let array = if key.is_empty() {
            &value
        } else {
            crate::document::get_path_ref(&value, key, self.addressing_keyed(&keyed_lists))?
        };
        let item = array
            .as_array()
            .and_then(|items| items.last())
            .ok_or_else(|| DocumentError::UnsupportedOperation {
                format: self.format.name().to_string(),
                operation: "add".to_string(),
                detail: "keyed list did not produce an array item".to_string(),
            })?;
        // The catch-all covers the formats with no source-preserving keyed
        // editor. A build with only JSON has none left to catch, which makes it
        // unreachable there and reachable everywhere else — the arm stays.
        #[allow(unreachable_patterns)]
        let output: String = match self.format {
            Format::Json => crate::document::format::json::append_array_item_preserving(
                &self.source,
                key,
                item,
            )?,
            #[cfg(feature = "toml")]
            Format::Toml => crate::document::format::toml::append_array_item_preserving(
                &self.source,
                key,
                item,
            )?,
            #[cfg(feature = "toml")]
            Format::TomlFrontmatter => edit_frontmatter(&self.source, Delimiter::Plus, |body| {
                crate::document::format::toml::append_array_item_preserving(body, key, item)
            })?,
            #[cfg(feature = "yaml")]
            Format::Yaml => crate::document::format::yaml::append_array_item_preserving(
                &self.source,
                key,
                item,
            )?,
            // Same editor as `set` reaches through frontmatter: the delimited
            // block is an ordinary YAML document, and the body is spliced back
            // untouched. Without this arm a keyed list was editable in a `.yaml`
            // file and refused in the frontmatter of a `.md` one.
            #[cfg(feature = "yaml")]
            Format::YamlFrontmatter => edit_frontmatter(&self.source, Delimiter::Dash, |body| {
                crate::document::format::yaml::append_array_item_preserving(body, key, item)
            })?,
            _ => {
                return Err(DocumentError::UnsupportedOperation {
                    format: self.format.name().to_string(),
                    operation: "add".to_string(),
                    detail: "keyed collection source editor is not implemented for this backend"
                        .to_string(),
                });
            }
        };
        self.source = output;
        self.value = value;
        Ok(())
    }

    /// Remove the element identified by `slug`/`slug_field` from the keyed
    /// list at `key`. Preserves the rest of the source document. An empty
    /// `key` targets the document root when the root is itself the keyed array.
    ///
    /// Only JSON, YAML, and TOML backends implement a source-preserving
    /// keyed-collection editor today; other formats return
    /// [`DocumentError::UnsupportedOperation`].
    pub fn remove(&mut self, key: &str, slug: &str, slug_field: &str) -> DocumentResult<()> {
        self.ensure_writable("remove")?;
        let key = &self.resolve_keyed_parent(key, slug_field)?;
        let mut value = self.value.clone();
        let keyed_lists = [KeyedList {
            prefix: key,
            slug_field,
        }];
        let removed_index = crate::document::remove_keyed(&mut value, key, slug, &keyed_lists)?;
        // The catch-all covers the formats with no source-preserving keyed
        // editor. A build with only JSON has none left to catch, which makes it
        // unreachable there and reachable everywhere else — the arm stays.
        #[allow(unreachable_patterns)]
        let output: String = match self.format {
            Format::Json => crate::document::format::json::remove_array_item_preserving(
                &self.source,
                key,
                removed_index,
            )?,
            #[cfg(feature = "toml")]
            Format::Toml => crate::document::format::toml::remove_array_item_preserving(
                &self.source,
                key,
                removed_index,
            )?,
            #[cfg(feature = "toml")]
            Format::TomlFrontmatter => edit_frontmatter(&self.source, Delimiter::Plus, |body| {
                crate::document::format::toml::remove_array_item_preserving(
                    body,
                    key,
                    removed_index,
                )
            })?,
            #[cfg(feature = "yaml")]
            Format::Yaml => crate::document::format::yaml::remove_array_item_preserving(
                &self.source,
                key,
                removed_index,
            )?,
            #[cfg(feature = "yaml")]
            Format::YamlFrontmatter => edit_frontmatter(&self.source, Delimiter::Dash, |body| {
                crate::document::format::yaml::remove_array_item_preserving(
                    body,
                    key,
                    removed_index,
                )
            })?,
            _ => {
                return Err(DocumentError::UnsupportedOperation {
                    format: self.format.name().to_string(),
                    operation: "remove".to_string(),
                    detail: "keyed collection source editor is not implemented for this backend"
                        .to_string(),
                });
            }
        };
        self.source = output;
        self.value = value;
        Ok(())
    }

    /// Remove the entry at `key` entirely, preserving the rest of the source
    /// document. The edit is staged in memory — call
    /// [`DocumentFile::save`] to persist it.
    ///
    /// Idempotent, like [`HashSet::remove`](std::collections::HashSet::remove):
    /// returns `Ok(false)` when there was nothing at `key` to remove (nothing
    /// is staged), and `Ok(true)` when it was removed.
    ///
    /// "Nothing there" does not depend on how deep the path is. A missing leaf
    /// and a missing ancestor are the same fact — `a.b.c` is absent whether
    /// `a.b` exists or not — so both answer `Ok(false)`. Only a path that is
    /// *malformed* stays an error: bad syntax, an index into a non-array, or a
    /// segment that tries to traverse through a scalar. Those describe a caller
    /// asking something incoherent, not a document that already lacks the key.
    ///
    /// A read-only format is the one case that errors *before* the idempotent
    /// answer: "nothing to remove" would report success for a document this
    /// verb can never edit.
    ///
    /// A content-addressed segment that matches no element is also an error
    /// ([`DocumentError::SlugNotFound`]), not `Ok(false)`. It is not the same
    /// fact as an absent key: the caller named an element and the document has
    /// none by that name, which is how a mistyped slug looks, and answering
    /// "removed nothing, all good" would swallow it.
    pub fn unset(&mut self, key: &str) -> DocumentResult<bool> {
        let addressing = self.addressing();
        self.unset_addressed(key, addressing)
    }

    /// [`unset`](Document::unset) with the caller's own addressing, so an
    /// element named by its content can be removed and not merely read. See
    /// [`set_addressed`](Document::set_addressed) for why the address is
    /// canonicalized before anything below sees it.
    pub fn unset_addressed(
        &mut self,
        key: &str,
        addressing: Addressing<'_>,
    ) -> DocumentResult<bool> {
        self.ensure_writable("unset")?;
        let key = &crate::document::resolve_path(&self.value, key, addressing)?;
        let segments = crate::document::parse_path(key)?;
        let (leaf, parents) = segments.split_last().ok_or(DocumentError::EmptyPath)?;
        let parent = if parents.is_empty() {
            &self.value
        } else {
            let parent_path = crate::document::join_path(parents);
            match crate::document::get_path_ref(&self.value, &parent_path, Addressing::INDEX_ONLY) {
                Ok(parent) => parent,
                // The ancestor is absent, so the leaf below it is too.
                Err(DocumentError::UnknownSegment { .. }) => return Ok(false),
                Err(error) => return Err(error),
            }
        };
        match parent {
            Value::Object(object) => {
                if !object.contains_key(leaf) {
                    return Ok(false);
                }
            }
            Value::Array(_) if leaf == "-" => {
                return Err(crate::document::append_position_refused(parents, true));
            }
            Value::Array(array) => {
                let index =
                    leaf.parse::<usize>()
                        .map_err(|_| DocumentError::UnregisteredArray {
                            path: crate::document::join_path(parents),
                        })?;
                if index >= array.len() {
                    return Err(DocumentError::IndexOutOfBounds {
                        path: crate::document::join_path(parents),
                        index,
                        len: array.len(),
                    });
                }
            }
            value => {
                return Err(DocumentError::NotTraversable {
                    path: crate::document::join_path(parents),
                    got: value.kind_name().to_string(),
                });
            }
        }
        let mut value = self.value.clone();
        crate::document::unset_path(&mut value, key)?;
        #[allow(unreachable_patterns)]
        let output = match self.format {
            Format::Json => crate::document::format::json::unset_preserving(&self.source, key)?,
            #[cfg(feature = "toml")]
            Format::Toml => crate::document::format::toml::unset_preserving(&self.source, key)?,
            #[cfg(feature = "yaml")]
            Format::Yaml => crate::document::format::yaml::unset_preserving(&self.source, key)?,
            #[cfg(feature = "dotenv")]
            Format::Dotenv => crate::document::format::dotenv::unset_preserving(&self.source, key)?,
            #[cfg(feature = "ini")]
            Format::Ini => crate::document::format::ini::unset_preserving(&self.source, key)?,
            #[cfg(feature = "toml")]
            Format::TomlFrontmatter => edit_frontmatter(&self.source, Delimiter::Plus, |body| {
                crate::document::format::toml::unset_preserving(body, key)
            })?,
            #[cfg(feature = "yaml")]
            Format::YamlFrontmatter => edit_frontmatter(&self.source, Delimiter::Dash, |body| {
                crate::document::format::yaml::unset_preserving(body, key)
            })?,
            _ => self.format.save(&value)?,
        };
        self.source = output;
        self.value = value;
        Ok(true)
    }
}

impl Document {
    pub(super) fn validate_round_trip(&self) -> DocumentResult<()> {
        let format = self.format();
        let reparsed = Document::parse(self.source(), format).map_err(|error| {
            DocumentError::WriteWouldCorrupt {
                format: format.name().into(),
                detail: error.redacted_message(),
            }
        })?;
        if !values_semantically_equal(reparsed.value(), self.value()) {
            return Err(DocumentError::WriteWouldCorrupt {
            format: format.name().into(),
            detail: "a value in the edited source reads back differently, for example a number the format cannot hold exactly".into(),
        });
        }
        Ok(())
    }
}

fn values_semantically_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(a, b)| values_semantically_equal(a, b))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right
                        .get(key)
                        .is_some_and(|other| values_semantically_equal(value, other))
                })
        }
        (Value::Float(a), Value::Float(b)) => a == b || (a.is_nan() && b.is_nan()),
        (Value::Number(a), Value::Number(b)) if a == b => true,
        // Compare round-trip decimal representations exactly, including exponents.
        (a, b) if (a.is_integer() || a.is_float()) && (b.is_integer() || b.is_float()) => {
            let decimal = |value: &Value| match value {
                // Shortest round-trip form: the decimal a reader gets back for
                // this f64, not its exact binary expansion.
                Value::Float(n) => decimal_value(&format!("{n:e}")),
                _ => decimal_value(&value.to_string()),
            };
            let left = decimal(a);
            left.is_some() && left == decimal(b)
        }
        _ => left == right,
    }
}

fn decimal_value(text: &str) -> Option<(bool, String, i128)> {
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i128>().ok()?),
        None => (text, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some((false, String::new(), 0));
    }
    let significant = digits.trim_end_matches('0');
    let scale = exponent
        .checked_add((digits.len() - significant.len()) as i128)?
        .checked_sub(fraction.len() as i128)?;
    Some((negative, significant.into(), scale))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn source_value_comparison_preserves_numeric_precision() {
        let number = |text: &str| Value::Number(text.into());
        assert!(values_semantically_equal(&number("1"), &Value::Integer(1)));
        assert!(values_semantically_equal(
            &number("1.00e2"),
            &Value::Unsigned(100)
        ));
        assert!(values_semantically_equal(
            &number("0.1"),
            &Value::Float(0.1)
        ));
        assert!(values_semantically_equal(
            &Value::Float(f64::NAN),
            &Value::Float(f64::NAN)
        ));
        for text in ["1e23", "1e300", "1.7976931348623157e308"] {
            let float = text.parse::<f64>().unwrap();
            assert!(values_semantically_equal(
                &number(text),
                &Value::Float(float)
            ));
        }
        assert!(!values_semantically_equal(
            &Value::Float(9007199254740992.0),
            &Value::Unsigned(9007199254740993)
        ));
        assert!(!values_semantically_equal(
            &number("0.10000000000000000001"),
            &Value::Float(0.1)
        ));
        assert!(!values_semantically_equal(
            &number("1000000000000000000000000000000000000001"),
            &number("1000000000000000000000000000000000000002")
        ));
    }

    #[cfg(feature = "ini")]
    #[test]
    fn save_refuses_source_its_own_parser_rejects() {
        // The read-back guard, exercised directly: no backend should be able to
        // splice text into this shape any more, so the corrupt source is
        // supplied by hand rather than provoked through a verb.
        let dir = tempfile::tempdir().unwrap();
        let original = "[db]\nhost=localhost\n";
        let path = dir.path().join("config.ini");
        std::fs::write(&path, original).unwrap();
        let mut doc = DocumentFile::open(&path, None).unwrap();
        doc.source = "[db]\nhost=localhost\n\n[db]\nport=5432\n".into();

        let error = doc.save().unwrap_err();
        assert_eq!(error.code(), "document_write_would_corrupt");
        // The whole point is that the guard runs before any bytes land.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
}
