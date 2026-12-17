//! Offline JSON Schema registration, document recognition, and validation.

use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use serde::Serialize;
use serde_json::Value;

use crate::document::{Document, Format, SymlinkPolicy, read_capped_file};

#[cfg(feature = "cli")]
mod cli;
#[cfg(feature = "cli")]
pub use cli::{emit_validation_result, run_validate_cli, validate_cli_command};

const DEFAULT_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// A validation finding with an RFC 6901 instance pointer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SchemaViolation {
    pub code: String,
    pub pointer: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl SchemaViolation {
    pub fn new(
        code: impl Into<String>,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            pointer: pointer.into(),
            message: message.into(),
            hint: None,
        }
    }
}

impl std::fmt::Display for SchemaViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.code, self.pointer, self.message)
    }
}

impl std::error::Error for SchemaViolation {}

/// Findings from one document, in validation order.
pub type Findings = Vec<SchemaViolation>;
type Check = fn(&Value) -> Findings;

/// One schema and its recognition and semantic validation rules.
pub struct Schema {
    id: String,
    definition: Value,
    suffixes: Vec<&'static Path>,
    path_match: Option<fn(&Path) -> bool>,
    fingerprint: Option<fn(&Value) -> bool>,
    check: Option<Check>,
    compiled: OnceLock<Result<jsonschema::Validator, SchemaViolation>>,
}

impl Schema {
    pub fn from_json(source: &str) -> Result<Self, SchemaViolation> {
        let definition = serde_json::from_str(source).map_err(|_| invalid_schema())?;
        Self::from_value(definition)
    }

    pub fn from_value(definition: Value) -> Result<Self, SchemaViolation> {
        let id = definition
            .get("$id")
            .and_then(Value::as_str)
            .filter(|id| url::Url::parse(id).is_ok())
            .ok_or_else(invalid_schema)?;
        Ok(Self::new(id.to_owned(), definition))
    }

    /// Compile an explicitly selected local schema, which may omit its ID.
    pub fn standalone(source: &str) -> Result<Self, SchemaViolation> {
        Self::standalone_value(serde_json::from_str(source).map_err(|_| invalid_schema())?)
    }

    pub fn standalone_value(definition: Value) -> Result<Self, SchemaViolation> {
        if !definition.is_object() && !definition.is_boolean() {
            return Err(invalid_schema());
        }
        let id = definition
            .get("$id")
            .and_then(Value::as_str)
            .filter(|id| url::Url::parse(id).is_ok())
            .unwrap_or_default()
            .to_owned();
        Ok(Self::new(id, definition))
    }

    fn new(id: String, definition: Value) -> Self {
        Self {
            id,
            definition,
            suffixes: Vec::new(),
            path_match: None,
            fingerprint: None,
            check: None,
            compiled: OnceLock::new(),
        }
    }

    #[cfg(feature = "schemars")]
    pub fn of<T: schemars::JsonSchema>(uri: &str) -> Result<Self, SchemaViolation> {
        let mut definition = schemars::schema_for!(T).to_value();
        definition
            .as_object_mut()
            .ok_or_else(invalid_schema)?
            .insert("$id".into(), Value::String(uri.into()));
        Self::from_value(definition)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn definition(&self) -> &Value {
        &self.definition
    }

    /// Add a component-aligned, scoped path suffix.
    pub fn path(mut self, suffix: &'static str) -> Result<Self, SchemaViolation> {
        let suffix = Path::new(suffix);
        if suffix.components().count() < 2
            || !suffix
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(SchemaViolation::new(
                "schema_path_invalid",
                "",
                "Use a scoped relative path suffix",
            ));
        }
        self.suffixes.push(suffix);
        Ok(self)
    }

    /// Match path families that cannot be expressed as fixed suffixes.
    pub fn matching_path(mut self, predicate: fn(&Path) -> bool) -> Self {
        self.path_match = Some(predicate);
        self
    }

    pub fn fingerprint(mut self, predicate: fn(&Value) -> bool) -> Self {
        self.fingerprint = Some(predicate);
        self
    }

    pub fn check(mut self, check: Check) -> Self {
        self.check = Some(check);
        self
    }

    fn matches_path(&self, path: &Path) -> bool {
        self.suffixes.iter().any(|suffix| path.ends_with(suffix))
            || self.path_match.is_some_and(|matches| matches(path))
    }

    fn matches_value(&self, value: &Value) -> bool {
        if let Some(fingerprint) = self.fingerprint {
            return fingerprint(value);
        }
        self.definition
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|keys| {
                !keys.is_empty()
                    && keys
                        .iter()
                        .all(|key| key.as_str().is_some_and(|key| value.get(key).is_some()))
            })
    }

    pub fn validate(&self, value: &Value) -> Result<(), Findings> {
        if let Some(declaration) = value.get("$schema")
            && !self.id.is_empty()
            && declaration.as_str() != Some(self.id())
        {
            return Err(vec![unknown_schema()]);
        }
        self.validate_instance(&self.instance(value))
    }

    /// Validate and deserialize through the same boundary.
    pub fn decode<T: serde::de::DeserializeOwned>(&self, value: &Value) -> Result<T, Findings> {
        self.validate(value)?;
        T::deserialize(self.instance(value).as_ref()).map_err(|_| {
            vec![SchemaViolation::new(
                "schema_decode_failed",
                "",
                "Document cannot be decoded",
            )]
        })
    }

    fn instance<'a>(&self, value: &'a Value) -> std::borrow::Cow<'a, Value> {
        if !self.id.is_empty()
            && value.get("$schema").is_some()
            && self.definition.pointer("/properties/$schema").is_none()
        {
            let mut draft = value.clone();
            if let Some(object) = draft.as_object_mut() {
                object.remove("$schema");
            }
            std::borrow::Cow::Owned(draft)
        } else {
            std::borrow::Cow::Borrowed(value)
        }
    }

    /// Validate an explicitly selected schema without document identification metadata.
    pub fn validate_instance(&self, instance: &Value) -> Result<(), Findings> {
        let validator = self
            .compiled
            .get_or_init(|| {
                jsonschema::options()
                    .with_retriever(Offline)
                    .build(&self.definition)
                    .map_err(|_| invalid_schema())
            })
            .as_ref()
            .map_err(|error| vec![error.clone()])?;

        let mut findings = jsonschema_findings(validator, instance);
        if findings.is_empty()
            && let Some(check) = self.check
        {
            findings = check(instance);
        }
        if findings.is_empty() {
            Ok(())
        } else {
            Err(findings)
        }
    }
}

/// Translate structural validation failures without formatting instance values.
pub fn jsonschema_findings(validator: &jsonschema::Validator, value: &Value) -> Findings {
    validator
        .iter_errors(value)
        .map(|error| {
            let keyword = error.kind().keyword();
            use jsonschema::error::ValidationErrorKind;
            let property = match error.kind() {
                ValidationErrorKind::Required { property } => property.as_str(),
                ValidationErrorKind::AdditionalProperties { unexpected } => {
                    unexpected.first().map(String::as_str)
                }
                _ => None,
            };
            let mut pointer = error.instance_path().to_string();
            if let Some(property) = property {
                pointer.push('/');
                pointer.push_str(&property.replace('~', "~0").replace('/', "~1"));
            }
            SchemaViolation::new(
                "schema_invalid",
                pointer,
                format!("Does not satisfy the {keyword} constraint"),
            )
        })
        .collect()
}

struct Offline;

impl jsonschema::Retrieve for Offline {
    fn retrieve(
        &self,
        _: &jsonschema::Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("External schema retrieval is disabled".into())
    }
}

fn invalid_schema() -> SchemaViolation {
    SchemaViolation::new(
        "schema_definition_invalid",
        "",
        "Invalid schema definition, ID, or offline reference",
    )
}

fn unknown_schema() -> SchemaViolation {
    SchemaViolation::new(
        "schema_unknown",
        "/$schema",
        "The declared schema is not registered",
    )
}

fn input_error() -> SchemaViolation {
    SchemaViolation::new("schema_input_invalid", "", "Could not parse the document")
}

/// An ordered set of schemas with deterministic identification.
#[derive(Default)]
pub struct SchemaRegistry {
    schemas: Vec<Schema>,
}

impl SchemaRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, schema: Schema) -> Result<(), SchemaViolation> {
        self.extend(Self {
            schemas: vec![schema],
        })
    }

    pub fn with(mut self, schema: Schema) -> Result<Self, SchemaViolation> {
        self.register(schema)?;
        Ok(self)
    }

    /// Merge atomically, rejecting ID collisions before moving any entries.
    pub fn extend(&mut self, other: Self) -> Result<(), SchemaViolation> {
        for schema in &other.schemas {
            if schema.id().is_empty() || self.validator_for(schema.id()).is_some() {
                return Err(SchemaViolation::new(
                    "schema_id_conflict",
                    "",
                    "Registration requires a unique schema ID",
                ));
            }
        }
        self.schemas.extend(other.schemas);
        Ok(())
    }

    pub fn schemas(&self) -> impl Iterator<Item = &Schema> {
        self.schemas.iter()
    }

    pub fn validator_for(&self, uri: &str) -> Option<&Schema> {
        self.schemas.iter().find(|schema| schema.id() == uri)
    }

    pub fn identify(&self, path: Option<&Path>, value: &Value) -> Result<&Schema, SchemaViolation> {
        if let Some(id) = value.get("$schema") {
            return id
                .as_str()
                .and_then(|id| self.validator_for(id))
                .ok_or_else(unknown_schema);
        }
        if let Some(path) = path {
            let matches: Vec<_> = self
                .schemas
                .iter()
                .filter(|schema| schema.matches_path(path))
                .collect();
            match matches.as_slice() {
                [] => {}
                [schema] => return Ok(schema),
                _ => return Err(self.recognition_error(&matches)),
            }
        }
        let matches: Vec<_> = self
            .schemas
            .iter()
            .filter(|schema| schema.matches_value(value))
            .collect();
        match matches.as_slice() {
            [schema] => Ok(schema),
            _ => Err(self.recognition_error(&matches)),
        }
    }

    fn recognition_error(&self, matches: &[&Schema]) -> SchemaViolation {
        let (mut error, candidates) = if matches.is_empty() {
            (
                SchemaViolation::new("schema_unrecognized", "", "No schema matches the document"),
                self.schemas.iter().collect::<Vec<_>>(),
            )
        } else {
            (
                SchemaViolation::new("schema_ambiguous", "", "Several schemas match the document"),
                matches.to_vec(),
            )
        };
        error.hint = Some(format!(
            "Add a root $schema with one of: {}",
            candidates
                .iter()
                .map(|schema| schema.id())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        error
    }

    pub fn validate_value(&self, path: Option<&Path>, value: &Value) -> Result<(), Findings> {
        self.identify(path, value)
            .map_err(|error| vec![error])?
            .validate(value)
    }

    pub fn validate_file(&self, path: &Path) -> Result<(), Findings> {
        let value = read_input(Some(path), std::io::empty(), DEFAULT_MAX_BYTES)
            .map_err(|error| vec![error])?;
        self.validate_value(Some(path), &value)
    }

    pub fn validate_reader(&self, reader: impl Read) -> Result<(), Findings> {
        let value = read_input(None, reader, DEFAULT_MAX_BYTES).map_err(|error| vec![error])?;
        self.validate_value(None, &value)
    }
}

pub(crate) fn read_input(
    path: Option<&Path>,
    reader: impl Read,
    limit: u64,
) -> Result<Value, SchemaViolation> {
    let (text, format) = if let Some(path) = path {
        let format = Format::detect(path);
        if Format::unavailable(path).is_some() {
            return Err(input_error());
        }
        (
            read_capped_file(path, limit, SymlinkPolicy::Follow).map_err(|_| input_error())?,
            format,
        )
    } else {
        let mut text = String::new();
        let bytes = reader
            .take(limit.saturating_add(1))
            .read_to_string(&mut text)
            .map_err(|_| input_error())?;
        if bytes as u64 > limit {
            return Err(input_error());
        }
        (text, None)
    };
    parse_input(&text, format)
}

pub fn parse_input(text: &str, format: Option<Format>) -> Result<Value, SchemaViolation> {
    if let Some(format) = format {
        return parse_document(text, format);
    }
    if let Ok(value) = parse_document(text, Format::Json) {
        return Ok(value);
    }
    #[cfg(feature = "toml")]
    if let Ok(value) = parse_document(text, Format::Toml) {
        return Ok(value);
    }
    #[cfg(feature = "yaml")]
    return parse_document(text, Format::Yaml);
    #[cfg(not(feature = "yaml"))]
    Err(input_error())
}

fn parse_document(text: &str, format: Format) -> Result<Value, SchemaViolation> {
    let document = Document::parse(text, format).map_err(|error| {
        // The parser's own reason, which quotes no document content.
        SchemaViolation::new("schema_input_invalid", "", error.to_string())
    })?;
    serde_json::to_value(document.value()).map_err(|_| input_error())
}

#[cfg(test)]
mod tests;
