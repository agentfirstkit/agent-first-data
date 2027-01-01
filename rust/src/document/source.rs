//! Parsed documents and source-preserving edits.

#[cfg(any(doc, all(test, feature = "ini")))]
use super::DocumentFile;
use super::format::edit_text;
#[cfg(any(feature = "toml", feature = "yaml"))]
use super::format::frontmatter::{Delimiter, edit as edit_frontmatter};
use super::{Addressing, ArrayIdentity, DocumentError, DocumentResult, Format, Value};

/// Keep only the branches containing native kinds lost during conversion.
/// Children are keyed by decoded field name or decimal array index.
#[derive(Clone, Debug, Default)]
pub(super) struct SourceTypes {
    pub(super) kind: Option<&'static str>,
    children: std::collections::BTreeMap<String, Self>,
}

impl SourceTypes {
    fn is_empty(&self) -> bool {
        self.kind.is_none() && self.children.is_empty()
    }

    #[cfg(any(feature = "toml", feature = "plist"))]
    pub(super) fn child<T>(
        &mut self,
        key: impl ToString,
        decode: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let mut child = Self::default();
        let result = decode(&mut child);
        if !child.is_empty() {
            self.children.insert(key.to_string(), child);
        } else if !self.children.is_empty() {
            // XML plists keep the last value of a repeated field.
            self.children.remove(&key.to_string());
        }
        result
    }
}

/// A format-neutral in-memory document: the original source text, its parsed
/// [`Value`], and the [`Format`] both came from. Has no file coupling —
/// construct it from a string or from bytes the caller has read,
/// edit it source-preservingly with [`set`](Document::set) /
/// [`unset`](Document::unset) / [`add`](Document::add), and read the result
/// back with
/// [`source`](Document::source). [`DocumentFile`] is just this plus a path.
#[derive(Debug, Clone)]
pub struct Document {
    source: String,
    value: Value,
    format: Format,
    columns: Option<Vec<String>>,
    source_types: SourceTypes,
    identities: Vec<ArrayIdentity>,
}

impl Document {
    /// Parse `source` in the given `format`.
    ///
    /// Named `parse` (not `from_str`) deliberately: this takes an explicit
    /// `format` argument, so it is not the single-argument `std::str::FromStr`
    /// contract that `from_str` would imply.
    pub fn parse(source: &str, format: Format) -> DocumentResult<Document> {
        let mut source_types = SourceTypes::default();
        let (value, columns) = format.load_with_columns(source, &mut source_types)?;
        Ok(Document {
            source: source.to_string(),
            value,
            format,
            columns,
            source_types,
            identities: Vec::new(),
        })
    }

    /// Parse the whole contents of a file, a stream or a message body that the
    /// caller has read. `origin` names where the bytes came from (`stdin`), for
    /// the errors about the input as a whole.
    ///
    /// Every format but a binary property list is UTF-8 text. An input of zero
    /// bytes is [`DocumentError::EmptyInput`] where the format has no empty
    /// document, and JSON that opens like a property list names that format:
    /// neither is a syntax error to go looking for.
    pub fn from_bytes(bytes: Vec<u8>, format: Format, origin: &str) -> DocumentResult<Document> {
        if let Some(document) = Document::parse_binary(&bytes, format)? {
            return Ok(document);
        }
        let source = String::from_utf8(bytes).map_err(|error| DocumentError::NotUtf8 {
            origin: origin.to_string(),
            valid_up_to: error.utf8_error().valid_up_to(),
        })?;
        match Document::parse(&source, format) {
            Err(DocumentError::Parse(_)) if source.is_empty() => Err(DocumentError::EmptyInput {
                origin: origin.to_string(),
            }),
            #[cfg(feature = "plist")]
            Err(DocumentError::Parse(_))
                if format == Format::Json
                    && crate::document::format::plist::looks_like_xml(source.as_bytes()) =>
            {
                Err(crate::document::format::plist::wrong_format(format.name()))
            }
            other => other,
        }
    }

    /// Recognise a binary property list from its magic. `Some` carries the
    /// parsed document, whose `source` is empty because plist is read-only and
    /// nothing reads the source of a read-only format; a binary plist read as
    /// any other format is a parse failure that says what it is.
    #[cfg(feature = "plist")]
    fn parse_binary(bytes: &[u8], format: Format) -> DocumentResult<Option<Document>> {
        use crate::document::format::plist;
        if !plist::is_binary(bytes) {
            return Ok(None);
        }
        if format != Format::Plist {
            return Err(plist::wrong_format(format.name()));
        }
        let mut source_types = SourceTypes::default();
        Ok(Some(Document {
            source: String::new(),
            value: plist::load_binary(bytes, &mut source_types)?,
            format,
            columns: None,
            source_types,
            identities: Vec::new(),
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

    /// Original column order, including for a table with no data rows.
    #[must_use]
    pub fn table_columns(&self) -> Option<&[String]> {
        self.columns.as_deref()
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

    /// Say which arrays identify their elements by a field, replacing any
    /// earlier declaration.
    ///
    /// A document does not record this about itself. Once declared, every path
    /// this document takes — [`value_at`](Document::value_at),
    /// [`locate`](Document::locate), [`set`](Document::set),
    /// [`add`](Document::add), [`unset`](Document::unset) — names the elements
    /// of those arrays by identifier, and an edit that would break an identity
    /// is refused.
    pub fn declare_identities(&mut self, identities: impl IntoIterator<Item = ArrayIdentity>) {
        self.identities = identities.into_iter().collect();
    }

    /// How a path segment resolves against an array in this document: by the
    /// [declared identity](Document::declare_identities) of that array, else by
    /// index plus whatever rule its format has (see [`Format::heading_field`]).
    #[must_use]
    pub fn addressing(&self) -> Addressing<'_> {
        Addressing::identified(&self.identities).with_heading_field(self.format.heading_field())
    }

    /// Resolve a JSON Pointer `path` against the parsed document and return the value
    /// at that address.
    ///
    /// A non-empty ASCII-decimal segment against an array is an index;
    /// anything else goes through the format's own rule, so a Markdown document answers
    /// `/h2/look` while a JSON one refuses `/deps/foo`. See
    /// [`addressing`](Document::addressing).
    pub fn value_at(&self, path: &str) -> DocumentResult<Value> {
        crate::document::get_path(&self.value, path, self.addressing())
    }

    /// Kind before conversion to the JSON model. Integers report `integer`.
    /// TOML dates and times report `datetime`, plist dates, data and UIDs
    /// report `date`, `data` and `uid`. Other values use [`Value::kind_name`].
    pub fn source_type_at(&self, path: &str) -> DocumentResult<&'static str> {
        let value = self.locate(path)?.value;
        if !self.source_types.is_empty() {
            let path = super::resolve_path(&self.value, path, self.addressing())?;
            let node = super::parse_path(&path)?
                .iter()
                .try_fold(&self.source_types, |node, segment| {
                    node.children.get(segment)
                });
            if let Some(kind) = node.and_then(|node| node.kind) {
                return Ok(kind);
            }
        }
        Ok(if value.is_integer() {
            "integer"
        } else {
            value.kind_name()
        })
    }

    /// [`value_at`](Document::value_at) that also returns the structural route
    /// to the value, for showing it with
    /// [`Redactor::value_at`](crate::Redactor::value_at).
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
            })
        }
    }

    /// Deserialize the complete document into a typed serde model.
    ///
    /// This is the convenience form of
    /// [`crate::document::from_value(self.value(), "")`](crate::document::from_value).
    /// A type error never prints the value; see [`DocumentError::Decode`].
    pub fn decode<T: serde::de::DeserializeOwned>(&self) -> DocumentResult<T> {
        crate::document::from_value(self.value(), "")
    }

    /// [`decode`](Document::decode), once `schema` accepts the document.
    #[cfg(feature = "schema-validate")]
    pub fn decode_against<T: serde::de::DeserializeOwned>(
        &self,
        schema: &crate::schema::Schema,
    ) -> DocumentResult<T> {
        let value = serde_json::Value::try_from(self.value())?;
        schema
            .decode(&value)
            .map_err(DocumentError::SchemaValidation)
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
        match self.format {
            Format::Table(format) => format.save(&self.value, self.table_columns()),
            _ => self.format.save(&self.value),
        }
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
    /// in place, and the tables of an array of tables one by one. Backends return
    /// [`DocumentError::UnsupportedOperation`] when an edit cannot be expressed
    /// source-preservingly.
    ///
    /// The address is canonicalized to indices first (see
    /// [`crate::document::resolve_path`]), so a path that names an array
    /// element by a [declared identity](Document::declare_identities) —
    /// `/identities/me/email` — reaches the source-preserving backends as
    /// `/identities/0/email`.
    pub fn set(&mut self, key: &str, value: Value) -> DocumentResult<()> {
        self.stage_set(key, value)
            .map_err(|error| error.in_edit(self.format, "set", key))
    }

    fn stage_set(&mut self, key: &str, value: Value) -> DocumentResult<()> {
        self.ensure_writable("set")?;
        let addressing = self.addressing();
        let base = self.set_base();
        let requested = key;
        let key = &crate::document::resolve_path(&base, requested, addressing)?;
        let mut new_doc = base;
        crate::document::set_path(&mut new_doc, key, &value, Addressing::INDEX_ONLY)?;
        crate::document::check_identities(&new_doc, addressing)?;
        if crate::document::resolve_path(&new_doc, requested, addressing)
            .ok()
            .as_ref()
            != Some(key)
        {
            return Err(DocumentError::IdentityChanged {
                path: requested.to_string(),
            });
        }
        let target = value;
        #[allow(unreachable_patterns)]
        let output = edit_text(self.format, &self.source, |source| {
            Ok(match self.format {
                Format::Table(format) => format.set_preserving(source, key, &target)?,
                #[cfg(feature = "toml")]
                Format::Toml => {
                    crate::document::format::toml::set_preserving(source, key, &target)?
                }
                #[cfg(feature = "yaml")]
                Format::Yaml => {
                    crate::document::format::yaml::set_preserving(source, key, &target)?
                }
                Format::Json => {
                    crate::document::format::json::set_preserving(source, key, &target)?
                }
                #[cfg(feature = "dotenv")]
                Format::Dotenv => {
                    crate::document::format::dotenv::set_preserving(source, key, &target)?
                }
                #[cfg(feature = "ini")]
                Format::Ini => crate::document::format::ini::set_preserving(source, key, &target)?,
                #[cfg(feature = "toml")]
                Format::TomlFrontmatter => edit_frontmatter(source, Delimiter::Plus, |body| {
                    crate::document::format::toml::set_preserving(body, key, &target)
                })?,
                #[cfg(feature = "yaml")]
                Format::YamlFrontmatter => edit_frontmatter(source, Delimiter::Dash, |body| {
                    crate::document::format::yaml::set_preserving(body, key, &target)
                })?,
                _ => self.format.save(&new_doc)?,
            })
        })?;
        self.accept_edit(output, new_doc)
    }

    fn accept_edit(&mut self, output: String, value: Value) -> DocumentResult<()> {
        // Indices may shift and dates can turn into strings. A JSON operand
        // cannot introduce a native date where none existed.
        if !self.source_types.is_empty() {
            let mut types = SourceTypes::default();
            self.format.load_with_columns(&output, &mut types)?;
            self.source_types = types;
        }
        self.source = output;
        self.value = value;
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
            Format::Yaml => crate::document::format::yaml::is_blank_document(
                crate::document::format::without_bom(&self.source),
            ),
            Format::YamlFrontmatter => crate::document::format::frontmatter::split(
                crate::document::format::without_bom(&self.source),
                crate::document::format::frontmatter::Delimiter::Dash,
            )
            .is_ok_and(|parts| crate::document::format::yaml::is_blank_document(parts.frontmatter)),
            _ => false,
        }
    }

    /// Append one complete value to the array that already exists at `path`.
    /// The rest of the source document is preserved.
    ///
    /// Only JSON, YAML, and TOML have a source-preserving collection editor;
    /// other formats return [`DocumentError::UnsupportedOperation`]. When an
    /// identity is declared for the array, the new element must carry one no
    /// other element has.
    pub fn add(&mut self, path: &str, item: Value) -> DocumentResult<()> {
        self.stage_add(path, item)
            .map_err(|error| error.in_edit(self.format, "add", path))
    }

    fn stage_add(&mut self, path: &str, item: Value) -> DocumentResult<()> {
        self.ensure_writable("add")?;
        let addressing = self.addressing();
        let segments = crate::document::parse_path(path)?;
        let located = crate::document::locate(&self.value, path, addressing)?;
        let target = located.value;
        let Value::Array(items) = target else {
            return Err(DocumentError::TypeMismatch {
                path: path.to_string(),
                expected: "array".to_string(),
                got: target.kind_name().to_string(),
            });
        };
        if let Some(identity) = addressing.identity_at(&segments, &located.steps) {
            let identifiers = crate::document::identifiers(items, &identity.field, path)?;
            let Some(new) = crate::document::identity::identifier(&item, &identity.field) else {
                return Err(DocumentError::IdentityInvalid {
                    at: path.to_string(),
                    field: identity.field.clone(),
                    index: items.len(),
                });
            };
            if identifiers.contains(&new) {
                return Err(DocumentError::IdentityExists {
                    at: path.to_string(),
                    identifier: new.into_owned(),
                });
            }
        }
        let key = &crate::document::resolve_path(&self.value, path, addressing)?;
        let mut value = self.value.clone();
        value
            .get_path_mut(key)?
            .as_array_mut()
            .ok_or(DocumentError::EmptyPath)?
            .push(item.clone());
        crate::document::check_identities(&value, addressing)?;
        // The catch-all covers the formats with no source-preserving collection
        // editor. A build with only JSON has none left to catch, which makes it
        // unreachable there and reachable everywhere else — the arm stays.
        #[allow(unreachable_patterns)]
        let output = edit_text(self.format, &self.source, |source| {
            Ok(match self.format {
                Format::Table(format) => {
                    format.append_preserving(source, &item, items.len() + 1)?
                }
                Format::Json => {
                    crate::document::format::json::append_array_item_preserving(source, key, &item)?
                }
                #[cfg(feature = "toml")]
                Format::Toml => {
                    crate::document::format::toml::append_array_item_preserving(source, key, &item)?
                }
                #[cfg(feature = "toml")]
                Format::TomlFrontmatter => edit_frontmatter(source, Delimiter::Plus, |body| {
                    crate::document::format::toml::append_array_item_preserving(body, key, &item)
                })?,
                #[cfg(feature = "yaml")]
                Format::Yaml => {
                    crate::document::format::yaml::append_array_item_preserving(source, key, &item)?
                }
                #[cfg(feature = "yaml")]
                Format::YamlFrontmatter => edit_frontmatter(source, Delimiter::Dash, |body| {
                    crate::document::format::yaml::append_array_item_preserving(body, key, &item)
                })?,
                _ => {
                    return Err(DocumentError::unsupported(
                        self.format.cli_name(),
                        "add",
                        "this format has no source-preserving collection editor",
                    ));
                }
            })
        })?;
        self.accept_edit(output, value)
    }

    /// Remove the entry at `path` — a key, an index, or an identified element —
    /// preserving the rest of the source document. The edit is staged in memory;
    /// call [`DocumentFile::save`] to persist it.
    ///
    /// Idempotent, like [`HashSet::remove`](std::collections::HashSet::remove):
    /// returns `Ok(false)` when the address names nothing
    /// ([`DocumentError::is_address_miss`]) and `Ok(true)` when it was removed.
    /// Structural failures — a path through a scalar, a broken identity — stay
    /// errors, and a read-only format is refused before either answer.
    pub fn unset(&mut self, path: &str) -> DocumentResult<bool> {
        self.stage_unset(path)
            .map_err(|error| error.in_edit(self.format, "unset", path))
    }

    fn stage_unset(&mut self, path: &str) -> DocumentResult<bool> {
        self.ensure_writable("unset")?;
        let addressing = self.addressing();
        let mut value = self.value.clone();
        match crate::document::unset_path(&mut value, path, addressing) {
            Ok(()) => {}
            Err(error) if error.is_address_miss() => return Ok(false),
            Err(error) => return Err(error),
        }
        crate::document::check_identities(&value, addressing)?;
        let key = &crate::document::resolve_path(&self.value, path, addressing)?;
        #[allow(unreachable_patterns)]
        let output = edit_text(self.format, &self.source, |source| {
            Ok(match self.format {
                Format::Table(format) => format.unset_preserving(source, key)?,
                Format::Json => crate::document::format::json::unset_preserving(source, key)?,
                #[cfg(feature = "toml")]
                Format::Toml => crate::document::format::toml::unset_preserving(source, key)?,
                #[cfg(feature = "yaml")]
                Format::Yaml => crate::document::format::yaml::unset_preserving(source, key)?,
                #[cfg(feature = "dotenv")]
                Format::Dotenv => crate::document::format::dotenv::unset_preserving(source, key)?,
                #[cfg(feature = "ini")]
                Format::Ini => crate::document::format::ini::unset_preserving(source, key)?,
                #[cfg(feature = "toml")]
                Format::TomlFrontmatter => edit_frontmatter(source, Delimiter::Plus, |body| {
                    crate::document::format::toml::unset_preserving(body, key)
                })?,
                #[cfg(feature = "yaml")]
                Format::YamlFrontmatter => edit_frontmatter(source, Delimiter::Dash, |body| {
                    crate::document::format::yaml::unset_preserving(body, key)
                })?,
                _ => self.format.save(&value)?,
            })
        })?;
        self.accept_edit(output, value)?;
        Ok(true)
    }
}

impl Document {
    /// Verify that parsing the staged source reproduces the edited document.
    pub fn validate_round_trip(&self) -> DocumentResult<()> {
        let format = self.format();
        let reparsed = Document::parse(self.source(), format).map_err(|error| {
            DocumentError::WriteWouldCorrupt {
                format: format.name().into(),
                detail: error.to_string(),
            }
        })?;
        if !reparsed.value().equivalent(self.value()) {
            return Err(DocumentError::WriteWouldCorrupt {
            format: format.name().into(),
            detail: "a value in the edited source reads back differently, for example a number the format cannot hold exactly".into(),
        });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[cfg(feature = "toml")]
    #[test]
    fn native_kinds_follow_source_edits_and_array_indices() {
        let mut doc = Document::parse(
            "a = [ '2024-01-01', 2024-01-01, '2024-01-01' ]\n",
            Format::Toml,
        )
        .unwrap();
        assert_eq!(doc.source_type_at("/a/1").unwrap(), "datetime");
        assert!(doc.unset("/a/0").unwrap());
        assert_eq!(doc.source_type_at("/a/0").unwrap(), "datetime");
        assert_eq!(doc.source_type_at("/a/1").unwrap(), "string");
        doc.set("/a/0", Value::String("next".into())).unwrap();
        assert_eq!(doc.source_type_at("/a/0").unwrap(), "string");
        assert!(doc.source_type_at("/a/2").is_err());
    }

    #[test]
    fn source_value_comparison_preserves_numeric_precision() {
        let number = |text: &str| Value::Number(text.into());
        assert!(Value::equivalent(&number("1"), &Value::Integer(1)));
        assert!(Value::equivalent(&number("1.00e2"), &Value::Unsigned(100)));
        assert!(Value::equivalent(&number("0.1"), &Value::Float(0.1)));
        assert!(Value::equivalent(
            &Value::Float(f64::NAN),
            &Value::Float(f64::NAN)
        ));
        for text in ["1e23", "1e300", "1.7976931348623157e308"] {
            let float = text.parse::<f64>().unwrap();
            assert!(Value::equivalent(&number(text), &Value::Float(float)));
        }
        assert!(!Value::equivalent(
            &Value::Float(9007199254740992.0),
            &Value::Unsigned(9007199254740993)
        ));
        assert!(!Value::equivalent(
            &number("0.10000000000000000001"),
            &Value::Float(0.1)
        ));
        assert!(!Value::equivalent(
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
        let mut doc = DocumentFile::open(&path, crate::document::OpenOptions::new()).unwrap();
        doc.source = "[db]\nhost=localhost\n\n[db]\nport=5432\n".into();

        let error = doc.save().unwrap_err();
        assert_eq!(error.code(), "document_write_would_corrupt");
        // The whole point is that the guard runs before any bytes land.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
}
