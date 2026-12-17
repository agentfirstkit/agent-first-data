use super::*;
use serde_json::json;

const FIRST: &str = "https://example.com/first";
const SECOND: &str = "https://example.com/second";

fn schema(id: &str, key: &str) -> Schema {
    Schema::from_value(json!({
        "$id": id, "type": "object", "required": [key], "additionalProperties": false,
        "properties": { (key): { "type": "string" }}
    }))
    .unwrap()
}

#[test]
fn identifies_in_order_and_only_accepts_registered_declarations() {
    let registry = SchemaRegistry::new()
        .with(schema(FIRST, "first").path("scope/file.json").unwrap())
        .unwrap()
        .with(schema(SECOND, "second"))
        .unwrap();
    let path = Some(Path::new("root/scope/file.json"));
    let second = json!({"second": "good"});
    assert_eq!(registry.identify(path, &second).unwrap().id(), FIRST);
    assert_eq!(registry.identify(None, &second).unwrap().id(), SECOND);
    assert!(
        registry
            .validate_value(path, &json!({"$schema": SECOND, "second": "good"}))
            .is_ok()
    );
    assert_eq!(
        registry
            .identify(path, &json!({"$schema": "other", "first": "good"}))
            .err()
            .unwrap()
            .code,
        "schema_unknown"
    );
    let error = registry.identify(None, &json!({})).err().unwrap();
    assert_eq!(error.code, "schema_unrecognized");
    assert!(error.hint.unwrap().contains(SECOND));
}

#[test]
fn ambiguity_is_an_error_at_either_tier() {
    let registry = SchemaRegistry::new()
        .with(schema(FIRST, "key").path("root/scope/file.json").unwrap())
        .unwrap()
        .with(schema(SECOND, "key").path("scope/file.json").unwrap())
        .unwrap();
    for path in [None, Some(Path::new("root/scope/file.json"))] {
        let error = registry
            .identify(path, &json!({"key": "good"}))
            .err()
            .unwrap();
        assert_eq!(error.code, "schema_ambiguous");
        let hint = error.hint.unwrap();
        assert!(hint.contains(FIRST) && hint.contains(SECOND));
    }
    assert!(schema(FIRST, "key").path("file.json").is_err());
}

#[test]
fn uses_escaped_instance_pointers_without_echoing_values() {
    let error = schema(FIRST, "key/a~b")
        .validate(&json!({
            "$schema": FIRST, "key/a~b": ["secret canary"]
        }))
        .unwrap_err()
        .remove(0);
    assert_eq!(error.pointer, "/key~1a~0b");
    assert!(!error.message.contains("canary"));
}

#[test]
fn explicitly_declared_metadata_is_validated_as_a_property() {
    let schema = Schema::from_value(json!({
        "$id": FIRST, "properties": { "$schema": { "const": SECOND } }
    }))
    .unwrap();
    assert_eq!(
        schema.validate(&json!({"$schema": FIRST})).unwrap_err()[0].pointer,
        "/$schema"
    );
}

#[test]
fn refuses_external_references() {
    let schema = Schema::from_value(json!({"$id": FIRST, "$ref": SECOND})).unwrap();
    let error = schema.validate(&json!(true)).unwrap_err();
    assert_eq!(error[0].code, "schema_definition_invalid");
}

#[test]
fn checks_run_after_structure_and_merge_is_atomic() {
    let mut registry = SchemaRegistry::new()
        .with(schema(FIRST, "key").check(|_| {
            vec![SchemaViolation::new(
                "semantic_failure",
                "/key",
                "Semantic failure",
            )]
        }))
        .unwrap();
    let other = SchemaRegistry::new()
        .with(schema(SECOND, "key"))
        .unwrap()
        .with(schema(FIRST, "key"))
        .unwrap();
    assert!(registry.extend(other).is_err());
    assert!(registry.validator_for(SECOND).is_none());
    assert_eq!(
        registry
            .validate_value(None, &json!({"key": 5}))
            .unwrap_err()[0]
            .code,
        "schema_invalid"
    );
    assert_eq!(
        registry
            .validate_value(None, &json!({"key": "ok"}))
            .unwrap_err()[0]
            .code,
        "semantic_failure"
    );
}

#[test]
fn reads_supported_document_formats_and_rolls_back_invalid_edits() {
    let registry = SchemaRegistry::new().with(schema(FIRST, "key")).unwrap();
    assert!(
        registry
            .validate_reader(br#"{"key":"ok"}"#.as_slice())
            .is_ok()
    );
    let folder = tempfile::tempdir().unwrap();
    let mut fixtures = vec![("doc.json", r#"{"key":"ok"}"#)];
    if cfg!(feature = "toml") {
        fixtures.push(("doc.toml", "key = 'ok'"));
    }
    if cfg!(feature = "yaml") {
        fixtures.extend([("doc.yaml", "key: ok"), ("doc.yml", "key: ok")]);
    }
    for (name, source) in fixtures {
        let file = folder.path().join(name);
        std::fs::write(&file, source).unwrap();
        assert!(registry.validate_file(&file).is_ok());
    }
    let path = folder.path().join("doc.json");
    let mut file = crate::document::DocumentFile::open(&path, None).unwrap();
    let result = file
        .edit_and_validate_schema::<Value>(registry.validator_for(FIRST).unwrap(), |draft| {
            draft.set("/key", crate::document::Value::Bool(false))
        });
    assert!(matches!(
        result,
        Err(crate::document::DocumentError::SchemaValidation(_))
    ));
    assert_eq!(std::fs::read_to_string(path).unwrap(), r#"{"key":"ok"}"#);
}
