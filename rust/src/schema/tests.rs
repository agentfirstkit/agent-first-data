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

fn has_key(value: &Value) -> bool {
    value.get("key").is_some()
}

#[test]
fn identifies_in_order_and_only_accepts_registered_declarations() {
    // The rule owns its data, as one read from a manifest at run time does.
    let suffix = String::from("scope/file.json");
    let registry = SchemaRegistry::new()
        .with(schema(FIRST, "first").matching_path(move |path| path.ends_with(&suffix)))
        .unwrap()
        .with(schema(SECOND, "second").fingerprint(|value| value.get("second").is_some()))
        .unwrap();
    let path = Some(Path::new("root/scope/file.json"));
    let second = json!({"second": "good"});
    assert_eq!(registry.identify(path, &second).unwrap().id(), Some(FIRST));
    assert_eq!(registry.identify(None, &second).unwrap().id(), Some(SECOND));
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
            .rule_id,
        "schema_unknown"
    );
    let error = registry.identify(None, &json!({})).err().unwrap();
    assert_eq!(error.rule_id, "schema_unrecognized");
    assert!(error.hint.unwrap().contains(SECOND));
}

#[test]
fn ambiguity_is_an_error_at_either_tier() {
    let registry = SchemaRegistry::new()
        .with(
            schema(FIRST, "key")
                .fingerprint(has_key)
                .matching_path(|path| path.ends_with("root/scope/file.json")),
        )
        .unwrap()
        .with(
            schema(SECOND, "key")
                .fingerprint(has_key)
                .matching_path(|path| path.ends_with("scope/file.json")),
        )
        .unwrap();
    for path in [None, Some(Path::new("root/scope/file.json"))] {
        let error = registry
            .identify(path, &json!({"key": "good"}))
            .err()
            .unwrap();
        assert_eq!(error.rule_id, "schema_ambiguous");
        let hint = error.hint.unwrap();
        assert!(hint.contains(FIRST) && hint.contains(SECOND));
    }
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
fn a_chosen_schema_does_not_ask_what_the_document_declares() {
    let document = json!({"$schema": "./config.schema.json", "key": "ok"});
    let definition = json!({
        "type": "object", "additionalProperties": false,
        "properties": { "key": { "type": "string" }}
    });
    let unnamed = Schema::from_value(definition).unwrap();
    for schema in [schema(FIRST, "key"), unnamed] {
        assert!(schema.validate(&document).is_ok());
        let error = schema
            .validate(&json!({"$schema": "./config.schema.json", "key": 5}))
            .unwrap_err();
        assert_eq!(error[0].pointer, "/key");
    }
    // A registry chooses by the declaration, so there it has to be known.
    let registry = SchemaRegistry::new()
        .with(schema(FIRST, "key").fingerprint(has_key))
        .unwrap();
    assert_eq!(
        registry.validate_value(None, &document).unwrap_err()[0].rule_id,
        "schema_unknown"
    );
}

#[test]
fn refuses_external_references() {
    let schema = Schema::from_value(json!({"$id": FIRST, "$ref": SECOND})).unwrap();
    let error = schema.validate(&json!(true)).unwrap_err();
    assert_eq!(error[0].rule_id, "schema_definition_invalid");
}

#[test]
fn checks_run_after_structure_and_merge_is_atomic() {
    let mut registry = SchemaRegistry::new()
        .with(schema(FIRST, "key").fingerprint(has_key).check(|_| {
            vec![Violation::new(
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
    assert!(registry.get(SECOND).is_none());
    assert_eq!(
        registry
            .validate_value(None, &json!({"key": 5}))
            .unwrap_err()[0]
            .rule_id,
        "schema_invalid"
    );
    assert_eq!(
        registry
            .validate_value(None, &json!({"key": "ok"}))
            .unwrap_err()[0]
            .rule_id,
        "semantic_failure"
    );
}

#[test]
fn reads_supported_document_formats_and_rolls_back_invalid_edits() {
    let registry = SchemaRegistry::new()
        .with(schema(FIRST, "key").fingerprint(has_key))
        .unwrap();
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
        assert!(registry.validate_file(&file, OpenOptions::new()).is_ok());
        let error = registry
            .validate_file(&file, OpenOptions::new().max_bytes(4))
            .unwrap_err();
        assert_eq!(error.code(), "input_too_large");
    }
    let path = folder.path().join("doc.json");
    let mut file = crate::document::DocumentFile::open(&path, Default::default()).unwrap();
    let schema = registry.get(FIRST).unwrap();
    let result = file.edit(
        Default::default(),
        |draft| draft.set("/key", crate::document::Value::Bool(false)),
        |draft| draft.decode_against::<Value>(schema),
    );
    assert!(matches!(
        result,
        Err(crate::document::DocumentError::SchemaValidation(_))
    ));
    assert_eq!(std::fs::read_to_string(path).unwrap(), r#"{"key":"ok"}"#);
}

#[test]
fn contents_identify_only_a_schema_that_says_how() {
    let silent = SchemaRegistry::new().with(schema(FIRST, "key")).unwrap();
    let error = silent.identify(None, &json!({"key": "ok"})).err().unwrap();
    assert_eq!(error.rule_id, "schema_unrecognized");

    // Recognised by one member, so the missing one is what gets reported.
    let definition = json!({"$id": FIRST, "type": "object", "required": ["key", "name"]});
    let registry = SchemaRegistry::new()
        .with(Schema::from_value(definition).unwrap().fingerprint(has_key))
        .unwrap();
    let violations = registry
        .validate_value(None, &json!({"key": "ok"}))
        .unwrap_err();
    assert_eq!(violations[0].pointer, "/name");
}

#[test]
fn a_file_that_cannot_be_read_is_no_violation() {
    let registry = SchemaRegistry::new()
        .with(schema(FIRST, "key").fingerprint(has_key))
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    let code = |name: &str, contents: Option<&str>| {
        let path = folder.path().join(name);
        if let Some(contents) = contents {
            std::fs::write(&path, contents).unwrap();
        }
        registry
            .validate_file(&path, OpenOptions::new())
            .unwrap_err()
            .code()
    };
    assert_eq!(code("missing.json", None), "file_io_failed");
    assert_eq!(code("missing", None), "file_io_failed");
    assert_eq!(code("broken.json", Some("{")), "document_parse_failed");
    assert_eq!(code("unnamed", Some("{}")), "document_format_unknown");
    assert_eq!(
        code("wrong.json", Some(r#"{"key":5}"#)),
        "document_schema_invalid"
    );
}

#[test]
fn every_member_that_does_not_belong_is_reported_at_itself() {
    for keyword in ["additionalProperties", "unevaluatedProperties"] {
        let closed = Schema::from_value(json!({
            "type": "object", "properties": {"a": {}}, keyword: false,
        }))
        .unwrap();
        let violations = closed
            .validate(&json!({"a": 1, "b": 2, "c/d": 3}))
            .unwrap_err();
        let pointers: Vec<_> = violations
            .iter()
            .map(|found| found.pointer.as_str())
            .collect();
        assert_eq!(pointers, ["/b", "/c~1d"], "{keyword}");
    }
}

#[test]
fn a_document_that_does_not_decode_says_why_and_quotes_nothing() {
    #[derive(Debug, serde::Deserialize)]
    struct Settings {
        #[serde(rename = "port")]
        _port: u16,
    }
    let any = Schema::from_value(json!(true)).unwrap();
    let violations = any
        .decode::<Settings>(&json!({"port": "CANARY"}))
        .unwrap_err();
    assert_eq!(violations[0].rule_id, "schema_decode_failed");
    assert!(
        violations[0].message.contains("expected u16, got string"),
        "{violations:?}"
    );
    assert!(!violations[0].message.contains("CANARY"), "{violations:?}");
}

/// A violation of a document points into the document, so a definition that
/// cannot be used says in words where it is wrong.
#[test]
fn an_unusable_definition_is_located_without_being_quoted() {
    let schema = Schema::from_value(json!({"properties": {"a": {"minimum": "CANARY"}}})).unwrap();
    let error = schema.check_definition().unwrap_err();
    assert_eq!(error.pointer, "/properties/a/minimum");
    assert!(!error.message.contains("CANARY"), "{error}");
    let judged = schema.validate(&json!(1)).unwrap_err();
    assert_eq!(judged[0].pointer, "");
    assert!(
        judged[0].message.ends_with("at /properties/a/minimum"),
        "{}",
        judged[0]
    );
}

/// A violation is at the member it is about and says what is wrong with it.
#[test]
fn members_are_named_by_their_pointer_and_explained() {
    let schema = Schema::from_value(json!({
        "required": ["host"],
        "properties": {"known": {}, "gone": false},
        "additionalProperties": false,
    }))
    .unwrap();
    let names = Schema::from_value(json!({"propertyNames": {"maxLength": 3}})).unwrap();
    let mut found: Vec<_> = [
        schema.validate(&json!({"gone": 1, "extra": 2})),
        names.validate(&json!({"long/name": 1})),
    ]
    .into_iter()
    .flat_map(Result::unwrap_err)
    .map(|violation| (violation.pointer, violation.message))
    .collect();
    found.sort();
    let expected = [
        ("/extra", "Is not a member the schema allows"),
        ("/gone", "Is where the schema allows no value"),
        ("/host", "Is required and missing"),
        (
            "/long~1name",
            "Has a name that does not satisfy the maxLength constraint",
        ),
    ];
    assert_eq!(found, expected.map(|(at, said)| (at.into(), said.into())));

    for (source, reason) in [
        ("{", "it is not JSON"),
        ("5", "it is neither an object nor a boolean"),
    ] {
        let violation = Schema::from_json(source).err().unwrap();
        assert_eq!(violation.rule_id, "schema_definition_invalid");
        assert!(violation.message.ends_with(reason), "{}", violation.message);
    }
}
