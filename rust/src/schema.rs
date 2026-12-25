//! Offline JSON Schema registration, document recognition, and validation.

use std::path::Path;
use std::sync::OnceLock;

use serde_json::Value;

use crate::Violation;
use crate::document::{DocumentError, DocumentFile, DocumentResult, OpenOptions, Records};

#[cfg(feature = "cli")]
mod cli;
#[cfg(feature = "cli")]
pub use cli::{emit_validation_result, run_validate_cli, validate_cli_command};

/// A rule about a path or a value. It may own what it needs, so a schema can be
/// loaded and registered at run time.
type Rule<T, R> = Box<dyn Fn(&T) -> R + Send + Sync>;

/// One schema and its recognition and semantic validation rules.
pub struct Schema {
    id: Option<String>,
    definition: Value,
    path_match: Option<Rule<Path, bool>>,
    fingerprint: Option<Rule<Value, bool>>,
    check: Option<Rule<Value, Vec<Violation>>>,
    compiled: OnceLock<Result<jsonschema::Validator, Violation>>,
}

impl Schema {
    pub fn from_json(source: &str) -> Result<Self, Violation> {
        Self::from_value(
            serde_json::from_str(source).map_err(|_| invalid_schema("it is not JSON"))?,
        )
    }

    /// A schema needs an ID only to be found in a [`SchemaRegistry`]; one that
    /// the caller has chosen may leave it out.
    pub fn from_value(definition: Value) -> Result<Self, Violation> {
        if !definition.is_object() && !definition.is_boolean() {
            return Err(invalid_schema("it is neither an object nor a boolean"));
        }
        let id = definition
            .get("$id")
            .and_then(Value::as_str)
            .filter(|id| url::Url::parse(id).is_ok())
            .map(str::to_owned);
        Ok(Self {
            id,
            definition,
            path_match: None,
            fingerprint: None,
            check: None,
            compiled: OnceLock::new(),
        })
    }

    #[cfg(feature = "schemars")]
    pub fn of<T: schemars::JsonSchema>(uri: &str) -> Result<Self, Violation> {
        let mut definition = schemars::schema_for!(T).to_value();
        definition
            .as_object_mut()
            .ok_or_else(|| invalid_schema("it is not an object"))?
            .insert("$id".into(), Value::String(uri.into()));
        Self::from_value(definition)
    }

    /// The absolute URI in `$id`. A relative one names nothing outside its own
    /// file, so it reads as none.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    pub fn definition(&self) -> &Value {
        &self.definition
    }

    /// Recognise a document of this schema by where it is.
    #[must_use]
    pub fn matching_path(
        mut self,
        predicate: impl Fn(&Path) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.path_match = Some(Box::new(predicate));
        self
    }

    /// Recognise a document of this schema by what it holds, when neither its
    /// `$schema` nor its path says which it is.
    ///
    /// A schema without a fingerprint is never recognised by its contents. Test
    /// for what tells it apart, not for what it requires: a document missing a
    /// required member must still be recognised to be told so.
    #[must_use]
    pub fn fingerprint(
        mut self,
        predicate: impl Fn(&Value) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.fingerprint = Some(Box::new(predicate));
        self
    }

    /// Judge what the definition cannot say, once a document satisfies it.
    #[must_use]
    pub fn check(
        mut self,
        check: impl Fn(&Value) -> Vec<Violation> + Send + Sync + 'static,
    ) -> Self {
        self.check = Some(Box::new(check));
        self
    }

    fn matches_path(&self, path: &Path) -> bool {
        self.path_match
            .as_ref()
            .is_some_and(|matches| matches(path))
    }

    fn matches_value(&self, value: &Value) -> bool {
        self.fingerprint
            .as_ref()
            .is_some_and(|matches| matches(value))
    }

    /// Hold a document to this schema.
    ///
    /// Whoever calls this has chosen the schema already, so what a root
    /// `$schema` names is not compared: an editor's relative path is as good as
    /// the ID. It is a member like any other when the schema declares it, and
    /// no part of the document when it does not.
    pub fn validate(&self, value: &Value) -> Result<(), Vec<Violation>> {
        self.validate_instance(&self.instance(value))
    }

    /// Validate and deserialize through the same boundary.
    pub fn decode<T: serde::de::DeserializeOwned>(
        &self,
        value: &Value,
    ) -> Result<T, Vec<Violation>> {
        self.validate(value)?;
        let instance = crate::document::Value::from(self.instance(value).into_owned());
        crate::document::from_value(&instance, "").map_err(|error| {
            vec![Violation::new(
                "schema_decode_failed",
                "",
                error.to_string(),
            )]
        })
    }

    fn instance<'a>(&self, value: &'a Value) -> std::borrow::Cow<'a, Value> {
        if value.get("$schema").is_some()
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

    /// Judge the definition itself, which otherwise waits for the first
    /// document: a schema that cannot be used says nothing about a document.
    /// The violation points into the definition.
    pub fn check_definition(&self) -> Result<(), Violation> {
        self.validator().map(|_| ())
    }

    fn validator(&self) -> Result<&jsonschema::Validator, Violation> {
        self.compiled
            .get_or_init(|| {
                jsonschema::options()
                    .with_retriever(Offline)
                    .build(&self.definition)
                    .map_err(|error| unusable_definition(&error))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Hold a value that is no document to this schema: a `$schema` in it is data.
    pub fn validate_instance(&self, instance: &Value) -> Result<(), Vec<Violation>> {
        // A pointer here is into the instance, where nothing is wrong.
        let validator = self.validator().map_err(|mut error| {
            if !error.pointer.is_empty() {
                error.message = format!("{} at {}", error.message, error.pointer);
                error.pointer.clear();
            }
            vec![error]
        })?;
        let mut violations = jsonschema_violations(validator, instance);
        if violations.is_empty()
            && let Some(check) = &self.check
        {
            violations = check(instance);
        }
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }
}

/// Translate structural validation failures without formatting instance values.
/// Every member that is missing, not allowed or misnamed is a violation of its
/// own, at that member.
fn jsonschema_violations(validator: &jsonschema::Validator, value: &Value) -> Vec<Violation> {
    validator
        .iter_errors(value)
        .flat_map(|error| {
            use jsonschema::error::ValidationErrorKind;
            let (members, message): (Vec<&str>, _) = match error.kind() {
                ValidationErrorKind::Required { property } => (
                    property.as_str().into_iter().collect(),
                    "Is required and missing".to_owned(),
                ),
                ValidationErrorKind::AdditionalProperties { unexpected }
                | ValidationErrorKind::UnevaluatedProperties { unexpected } => (
                    unexpected.iter().map(String::as_str).collect(),
                    "Is not a member the schema allows".to_owned(),
                ),
                ValidationErrorKind::PropertyNames { error } => (
                    error.instance().as_str().into_iter().collect(),
                    format!(
                        "Has a name that does not satisfy the {} constraint",
                        error.kind().keyword()
                    ),
                ),
                ValidationErrorKind::FalseSchema => {
                    (Vec::new(), "Is where the schema allows no value".to_owned())
                }
                kind => (
                    Vec::new(),
                    format!("Does not satisfy the {} constraint", kind.keyword()),
                ),
            };
            let at = error.instance_path().to_string();
            let violation = |pointer| Violation::new("schema_invalid", pointer, message.as_str());
            if members.is_empty() {
                vec![violation(at)]
            } else {
                members
                    .into_iter()
                    .map(|member| {
                        violation(format!("{at}{}", crate::document::join_path(&[member])))
                    })
                    .collect()
            }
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

/// Why a definition cannot be used, and where in it, without quoting it.
fn unusable_definition(error: &jsonschema::ValidationError<'_>) -> Violation {
    use jsonschema::error::ValidationErrorKind;
    let message = match error.kind() {
        ValidationErrorKind::Referencing(_) => {
            "Invalid schema definition: a reference leads to nothing available offline".to_owned()
        }
        kind => format!(
            "Invalid schema definition: does not satisfy the {} constraint",
            kind.keyword()
        ),
    };
    Violation::new(
        "schema_definition_invalid",
        error.instance_path().to_string(),
        message,
    )
}

fn invalid_schema(reason: &str) -> Violation {
    Violation::new(
        "schema_definition_invalid",
        "",
        format!("Invalid schema definition: {reason}"),
    )
}

fn unknown_schema() -> Violation {
    Violation::new(
        "schema_unknown",
        "/$schema",
        "The declared schema is not registered",
    )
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

    pub fn register(&mut self, schema: Schema) -> Result<(), Violation> {
        self.extend(Self {
            schemas: vec![schema],
        })
    }

    pub fn with(mut self, schema: Schema) -> Result<Self, Violation> {
        self.register(schema)?;
        Ok(self)
    }

    /// Merge atomically, rejecting ID collisions before moving any entries.
    pub fn extend(&mut self, other: Self) -> Result<(), Violation> {
        for schema in &other.schemas {
            if schema.id().is_none_or(|id| self.get(id).is_some()) {
                return Err(Violation::new(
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

    /// The schema registered under this ID.
    pub fn get(&self, uri: &str) -> Option<&Schema> {
        self.schemas.iter().find(|schema| schema.id() == Some(uri))
    }

    pub fn identify(&self, path: Option<&Path>, value: &Value) -> Result<&Schema, Violation> {
        if let Some(id) = value.get("$schema") {
            return id
                .as_str()
                .and_then(|id| self.get(id))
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

    fn recognition_error(&self, matches: &[&Schema]) -> Violation {
        let (mut error, candidates) = if matches.is_empty() {
            (
                Violation::new("schema_unrecognized", "", "No schema matches the document"),
                self.schemas.iter().collect::<Vec<_>>(),
            )
        } else {
            (
                Violation::new("schema_ambiguous", "", "Several schemas match the document"),
                matches.to_vec(),
            )
        };
        error.hint = Some(format!(
            "Add a root $schema with one of: {}",
            candidates
                .iter()
                .filter_map(|schema| schema.id())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        error
    }

    pub fn validate_value(&self, path: Option<&Path>, value: &Value) -> Result<(), Vec<Violation>> {
        self.identify(path, value)
            .map_err(|error| vec![error])?
            .validate(value)
    }

    /// Read a file as `options` say and validate it, or every record of JSON
    /// Lines.
    ///
    /// Violations are [`DocumentError::SchemaValidation`]. Every other error
    /// says why there was no document to judge.
    pub fn validate_file(&self, path: &Path, options: OpenOptions) -> DocumentResult<()> {
        let document = DocumentFile::open(path, options)?;
        Records::of(&document)?
            .check(|record| self.validate_value(Some(path), record))
            .map_err(DocumentError::SchemaValidation)
    }
}

#[cfg(test)]
mod tests;
