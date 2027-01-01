#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::print_stderr
)]

#[cfg(feature = "cli")]
use super::cli::{CliEmitter, CliEmitterError, LogFilters, OutputTo, build_cli_version};
use super::lint::{LintOptions, lint_value};
use super::*;
use serde_json::{Value, json};

const FIXTURES_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/spec/fixtures");

fn load_fixture(name: &str) -> Value {
    let path = format!("{FIXTURES_DIR}/{name}");
    let data =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"));
    serde_json::from_str(&data).unwrap_or_else(|e| panic!("failed to parse {path}: {e}"))
}

struct SerializationFailure;

impl serde::Serialize for SerializationFailure {
    fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("synthetic serialization failure"))
    }
}

#[test]
fn fields_whose_type_refuses_to_serialize_are_a_build_error() {
    assert!(
        json_error("code", "message")
            .fields(SerializationFailure)
            .build()
            .is_err()
    );
}

/// A violation as the shared fixtures spell it.
fn rule_and_pointer(violation: &crate::Violation) -> Value {
    json!([violation.rule_id, violation.pointer])
}

#[test]
fn builder_contract_fixtures() {
    let cases = load_fixture("builder_contract.json");
    for case in cases.as_array().expect("fixture array") {
        let name = case["name"].as_str().expect("name");
        let action = case["action"].as_str().expect("action");
        let builder = match action {
            "empty_code" => json_error("", "message"),
            "empty_message" => json_error("code", ""),
            "empty_hint" => json_error("code", "message").hint(""),
            "bulk_non_object" => json_error("code", "message").fields(json!(1)),
            "reserved_field" => json_error("code", "message").field("code", json!("other")),
            // Here a trace is given as its members, so no other JSON fits.
            "non_object_trace" => continue,
            // A field is already JSON here, so every value it can hold has a form.
            "unsupported_value" => continue,
            other => panic!("unknown builder action {other}"),
        };
        let result = builder.build();
        assert_eq!(
            result.is_ok(),
            case["should_build"].as_bool().expect("should_build"),
            "[builder_contract/{name}]"
        );
        assert_eq!(
            result.as_ref().err().map(rule_and_pointer).as_ref(),
            case.get("violation"),
            "[builder_contract/{name}]"
        );
        if let Ok(event) = result
            && let Some(expected) = case.get("hint_present").and_then(Value::as_bool)
        {
            assert_eq!(
                event.as_value().pointer("/error/hint").is_some(),
                expected,
                "[builder_contract/{name}]"
            );
        }
    }
}

/// A route as fixtures spell it: an object key, or null for an array element.
fn fixture_route(route: &Value) -> Vec<crate::document::PathStep> {
    route
        .as_array()
        .unwrap()
        .iter()
        .map(|step| match step.as_str() {
            Some(field) => crate::document::PathStep::Field(field.to_owned()),
            None => crate::document::PathStep::Element,
        })
        .collect()
}

fn redactor_from_case(case: &Value) -> Redactor {
    let options = case.get("options").and_then(Value::as_object);
    let secret_names = options
        .and_then(|obj| obj.get("secret_names"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |names| {
            names
                .iter()
                .map(|name| {
                    name.as_str()
                        .unwrap_or_else(|| panic!("secret_names entries must be strings"))
                        .to_string()
                })
                .collect::<Vec<_>>()
        });
    let url_names = options
        .and_then(|obj| obj.get("url_names"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |names| {
            names
                .iter()
                .map(|name| {
                    name.as_str()
                        .unwrap_or_else(|| panic!("url_names entries must be strings"))
                        .to_string()
                })
                .collect::<Vec<_>>()
        });
    let mut names = Names::new().secret_names(secret_names).url_names(url_names);
    if let Some(regions) = options.and_then(|obj| obj.get("foreign")) {
        for route in regions.as_array().unwrap() {
            names = names.foreign_at(fixture_route(route));
        }
    }
    let mut redactor = Redactor::new().names(names);
    if let Some(routes) = options.and_then(|obj| obj.get("reveal_at")) {
        for route in routes.as_array().unwrap() {
            redactor = redactor.reveal_at(fixture_route(route));
        }
    }
    redactor
}

// ═══════════════════════════════════════════
// Fixture-driven tests (cross-language spec)
// ═══════════════════════════════════════════

#[test]
fn test_redact_url_fixtures() {
    let cases = load_fixture("redact_url.json");
    for case in cases.as_array().expect("redact_url.json must be an array") {
        let name = case["name"].as_str().expect("missing name");
        let input = case["input"].as_str().expect("input must be a string");
        let expected = case["expected"]
            .as_str()
            .expect("expected must be a string");
        let redactor = redactor_from_case(case);
        let got = redactor.url(input);
        assert_eq!(got, expected, "[redact_url/{name}]");
    }
}

#[test]
fn test_redact_urls_in_text_fixtures() {
    let cases = load_fixture("redact_urls_in_text.json");
    for case in cases
        .as_array()
        .expect("redact_urls_in_text.json must be an array")
    {
        let name = case["name"].as_str().expect("missing name");
        let input = case["input"].as_str().expect("input must be a string");
        let expected = case["expected"]
            .as_str()
            .expect("expected must be a string");
        let redactor = redactor_from_case(case);
        assert_eq!(
            redactor.urls_in_text(input),
            expected,
            "[redact_urls_in_text/{name}]"
        );
    }
}

#[test]
fn test_redact_argv_fixtures() {
    let cases = load_fixture("redact_argv.json");
    for case in cases.as_array().expect("redact_argv.json must be an array") {
        let name = case["name"].as_str().expect("missing name");
        let input: Vec<String> = case["input"]
            .as_array()
            .expect("input must be an array")
            .iter()
            .map(|arg| {
                arg.as_str()
                    .expect("argv entry must be a string")
                    .to_string()
            })
            .collect();
        let expected: Vec<String> = case["expected"]
            .as_array()
            .expect("expected must be an array")
            .iter()
            .map(|arg| {
                arg.as_str()
                    .expect("argv entry must be a string")
                    .to_string()
            })
            .collect();
        let redactor = redactor_from_case(case);
        let got = redactor.argv(&input);
        assert_eq!(got, expected, "[redact_argv/{name}]");
    }
}

#[test]
fn test_redact_argv_default_helper_matches_default_redactor() {
    let args = vec!["tool".to_string(), "--api-key-secret=sk-live".to_string()];
    assert_eq!(redact_argv(&args), Redactor::new().argv(&args));
}

#[test]
fn test_redact_fixtures() {
    let cases = load_fixture("redact.json");
    for case in cases.as_array().expect("redact.json must be an array") {
        let name = case["name"].as_str().expect("missing name");
        let input = case["input"].clone();
        let expected = &case["expected"];
        let got = redactor_from_case(case).value(&input);
        assert_eq!(&got, expected, "[redact/{name}]");
    }
}

#[test]
fn test_redaction_options_fixtures() {
    let cases = load_fixture("redaction_options.json");
    for case in cases
        .as_array()
        .expect("redaction_options.json must be an array")
    {
        let name = case["name"].as_str().expect("missing name");
        let redactor = redactor_from_case(case);
        let expected = &case["expected"];

        let got = redactor.value(&case["input"]);
        assert_eq!(&got, expected, "[redaction_options/{name}] value");

        let mut input = case["input"].clone();
        redactor.redact_in_place(&mut input);
        assert_eq!(&input, expected, "[redaction_options/{name}] in-place");

        let json_out = render(&case["input"], OutputFormat::Json, &redactor);
        let parsed_json: Value = serde_json::from_str(&json_out)
            .unwrap_or_else(|e| panic!("[redaction_options/{name}] invalid json output: {e}"));
        assert_eq!(parsed_json, *expected, "[redaction_options/{name}] json");

        if let Some(expected_yaml) = case.get("expected_yaml").and_then(Value::as_str) {
            assert_eq!(
                render(&case["input"], OutputFormat::Yaml, &redactor),
                expected_yaml,
                "[redaction_options/{name}] yaml"
            );
        }
        if let Some(expected_plain) = case.get("expected_plain").and_then(Value::as_str) {
            assert_eq!(
                render(&case["input"], OutputFormat::Plain, &redactor),
                expected_plain,
                "[redaction_options/{name}] plain"
            );
        }
    }
}

#[test]
fn test_security_fixtures() {
    let fixture = load_fixture("security.json");
    for case in fixture["redaction_cases"]
        .as_array()
        .expect("security redaction_cases must be an array")
    {
        let name = case["name"].as_str().expect("missing name");
        let redactor = redactor_from_case(case);
        let expected = &case["expected"];
        assert_eq!(
            redactor.value(&case["input"]),
            *expected,
            "[security/{name}] redacted value"
        );

        let mut outputs = vec![
            render(&case["input"], OutputFormat::Json, &redactor),
            render(&case["input"], OutputFormat::Plain, &redactor),
        ];
        outputs.push(render(&case["input"], OutputFormat::Yaml, &redactor));
        for output in outputs {
            for needle in case["must_contain"]
                .as_array()
                .expect("must_contain must be an array")
            {
                let needle = needle
                    .as_str()
                    .expect("must_contain entries must be strings");
                assert!(
                    output.contains(needle),
                    "[security/{name}] output missing {needle:?}: {output}"
                );
            }
            for needle in case["must_not_contain"]
                .as_array()
                .expect("must_not_contain must be an array")
            {
                let needle = needle
                    .as_str()
                    .expect("must_not_contain entries must be strings");
                assert!(
                    !output.contains(needle),
                    "[security/{name}] output leaked {needle:?}: {output}"
                );
            }
        }
    }
}

// ═══════════════════════════════════════════
// Generated property-style correctness tests
// ═══════════════════════════════════════════

#[derive(Clone, Copy)]
struct TestRng(u64);

impl TestRng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn next_usize(&mut self, modulo: usize) -> usize {
        (self.next_u64() as usize) % modulo
    }
}

fn generated_property_value(seed: u64) -> Value {
    let mut rng = TestRng::new(seed ^ 0xA17D_A7A5_EED5_EED5);
    let rows = (0..(4 + rng.next_usize(12)))
        .map(|idx| {
            json!({
                "row_id": idx,
                "duration_ms": rng.next_usize(25_000),
                "payload_size_bytes": rng.next_usize(8_000_000),
                "created_at_epoch_ms": 1_738_886_400_000i64 + rng.next_usize(250_000) as i64,
                "price_usd_cents": rng.next_usize(50_000),
                "ratio_percent": (rng.next_usize(20_000) as f64) / 100.0,
                "visible_note": format!("visible-note-{seed}-{idx}"),
                "item_secret": format!("prop-secret-item-{seed}-{idx}"),
                "endpoint_url": format!(
                    "https://user:prop-secret-password-{seed}-{idx}@example.test/callback?trace={idx}&token_secret=prop-secret-query-{seed}-{idx}"
                ),
                "nested": {
                    "legacy_token": format!("prop-secret-legacy-{seed}-{idx}"),
                    "safe_url": format!("https://example.test/public/{seed}/{idx}"),
                    "array": [
                        idx,
                        format!("visible-array-{seed}-{idx}"),
                        {"deep_secret": format!("prop-secret-deep-{seed}-{idx}")}
                    ]
                }
            })
        })
        .collect::<Vec<_>>();

    json!({
        "batch_id": seed,
        "root_secret": format!("prop-secret-root-{seed}"),
        "legacy_token": format!("prop-secret-root-legacy-{seed}"),
        "rows": rows
    })
}

fn assert_no_property_secret(output: &str, context: &str) {
    assert!(
        !output.contains("prop-secret-"),
        "{context} leaked generated secret: {output}"
    );
}

#[test]
fn generated_outputs_are_deterministic_and_do_not_reintroduce_secrets() {
    let options = Redactor::new().names(Names::new().secret_names(["legacy_token"]));

    for seed in 0..64 {
        let input = generated_property_value(seed);
        let json_a = render(&input, OutputFormat::Json, &options);
        let json_b = render(&input, OutputFormat::Json, &options);
        assert_eq!(json_a, json_b, "[seed {seed}] json output changed");
        assert_no_property_secret(&json_a, &format!("[seed {seed}] json"));

        let yaml_a = render(&input, OutputFormat::Yaml, &options);
        let yaml_b = render(&input, OutputFormat::Yaml, &options);
        assert_eq!(yaml_a, yaml_b, "[seed {seed}] yaml output changed");
        assert_no_property_secret(&yaml_a, &format!("[seed {seed}] yaml"));

        let plain_a = render(&input, OutputFormat::Plain, &options);
        let plain_b = render(&input, OutputFormat::Plain, &options);
        assert_eq!(plain_a, plain_b, "[seed {seed}] plain output changed");
        assert_no_property_secret(&plain_a, &format!("[seed {seed}] plain"));
    }
}

#[test]
fn generated_redaction_is_idempotent_for_copy_and_in_place_paths() {
    let redactor = Redactor::new().names(Names::new().secret_names(["legacy_token"]));

    for seed in 0..64 {
        let input = generated_property_value(seed);
        let first = redactor.value(&input);
        let second = redactor.value(&first);
        assert_eq!(
            first, second,
            "[seed {seed}] copy redaction is not idempotent"
        );

        let mut in_place = input.clone();
        redactor.redact_in_place(&mut in_place);
        let once = in_place.clone();
        redactor.redact_in_place(&mut in_place);
        assert_eq!(
            in_place, once,
            "[seed {seed}] in-place redaction is not idempotent"
        );
        assert_eq!(
            in_place, first,
            "[seed {seed}] copy and in-place redaction diverged"
        );

        let serialized =
            serde_json::to_string(&in_place).expect("redacted generated value must serialize");
        assert_no_property_secret(&serialized, &format!("[seed {seed}] redacted value"));
    }
}

#[test]
fn test_protocol_fixtures() {
    let cases = load_fixture("protocol.json");
    for case in cases.as_array().expect("protocol.json must be an array") {
        let name = case["name"].as_str().expect("missing name");
        if let Some(invalid) = case.get("invalid") {
            assert!(
                validate_protocol_event(invalid).is_err(),
                "[protocol/{name}] invalid event unexpectedly passed"
            );
            continue;
        }
        let typ = case["type"].as_str().expect("missing type");
        let args = &case["args"];
        let result = match typ {
            "data" => crate::protocol::json_data(args["data"].clone())
                .build()
                .into_value(),
            "data_trace" => crate::protocol::json_data(args["data"].clone())
                .trace(args["trace"].as_object().expect("trace").clone())
                .build()
                .into_value(),
            "result" => crate::protocol::json_result(args["result"].clone())
                .build()
                .into_value(),
            "result_trace" => crate::protocol::json_result(args["result"].clone())
                .trace(args["trace"].as_object().expect("trace").clone())
                .build()
                .into_value(),
            "error" => crate::protocol::json_error(
                args["code"].as_str().expect("missing code"),
                args["message"].as_str().expect("missing message"),
            )
            .build()
            .expect("builder failed")
            .into_value(),
            "error_trace" => crate::protocol::json_error(
                args["code"].as_str().expect("missing code"),
                args["message"].as_str().expect("missing message"),
            )
            .trace(args["trace"].as_object().expect("trace").clone())
            .build()
            .expect("builder failed")
            .into_value(),
            "error_hint" => crate::protocol::json_error(
                args["code"].as_str().expect("missing code"),
                args["message"].as_str().expect("missing message"),
            )
            .hint(args["hint"].as_str())
            .build()
            .expect("builder failed")
            .into_value(),
            "error_retryable" => crate::protocol::json_error(
                args["code"].as_str().expect("missing code"),
                args["message"].as_str().expect("missing message"),
            )
            .retryable(args["retryable"].as_bool().expect("retryable must be bool"))
            .build()
            .expect("builder failed")
            .into_value(),
            "error_extension_fields" => crate::protocol::json_error(
                args["code"].as_str().expect("missing code"),
                args["message"].as_str().expect("missing message"),
            )
            .fields(args["fields"].clone())
            .build()
            .expect("builder failed")
            .into_value(),
            "progress" => {
                let mut payload = serde_json::Map::new();
                payload.insert("message".to_string(), args["message"].clone());
                if let Some(fields) = args.get("fields").and_then(Value::as_object) {
                    for (k, v) in fields {
                        payload.insert(k.clone(), v.clone());
                    }
                }
                crate::protocol::json_progress(Value::Object(payload))
                    .build()
                    .into_value()
            }
            "log" => {
                let mut payload = serde_json::Map::new();
                payload.insert("level".to_string(), args["level"].clone());
                payload.insert("message".to_string(), args["message"].clone());
                if let Some(fields) = args.get("fields").and_then(Value::as_object) {
                    for (k, v) in fields {
                        payload.insert(k.clone(), v.clone());
                    }
                }
                crate::protocol::json_log(Value::Object(payload))
                    .build()
                    .into_value()
            }
            other => panic!("unknown protocol type: {other}"),
        };
        validate_protocol_event(&result)
            .unwrap_or_else(|err| panic!("[protocol/{name}] invalid event: {err}"));
        let expected = case.get("expected").expect("missing expected");
        assert_eq!(&result, expected, "[protocol/{name}]");
    }
}

#[test]
fn test_protocol_stream_fixtures() {
    let cases = load_fixture("protocol_streams.json");
    for case in cases
        .as_array()
        .expect("protocol_streams.json must be an array")
    {
        let name = case["name"].as_str().expect("missing name");
        let valid = case["valid"].as_bool().expect("missing valid");
        let events = case["events"]
            .as_array()
            .expect("events must be array")
            .to_vec();
        let result = validate_protocol_stream(&events);
        assert_eq!(
            result.is_ok(),
            valid,
            "[protocol_streams/{name}] got {result:?}"
        );
    }
}

/// Every violation of a stream, in order, by the rule and pointer all SDKs
/// report. An event judged alone reports the same rule at the event's own root.
#[test]
fn protocol_violations_match_shared_fixtures() {
    for case in load_fixture("protocol_violations.json").as_array().unwrap() {
        let name = &case["name"];
        let events = case["events"].as_array().unwrap();
        let found = validate_protocol_stream(events).err().unwrap_or_default();
        let found: Vec<_> = found
            .iter()
            .map(|violation| json!([violation.rule_id, violation.pointer, violation.message]))
            .collect();
        assert_eq!(json!(found), case["violations"], "{name}");
        for (index, event) in events.iter().enumerate() {
            let prefix = format!("/{index}");
            let expected = case["violations"].as_array().unwrap().iter().find(|pair| {
                let rule = pair[0].as_str().unwrap();
                !rule.starts_with("stream_") && pair[1].as_str().unwrap().starts_with(&prefix)
            });
            let alone = validate_protocol_event(event).err().map(|violation| {
                json!([
                    violation.rule_id,
                    format!("{prefix}{}", violation.pointer),
                    violation.message
                ])
            });
            assert_eq!(alone.as_ref(), expected, "{name}");
        }
    }
}

#[test]
fn test_error_builder_rejects_reserved_extension_fields() {
    // 0.16 API: reserved fields cause build error, not silent filtering
    let builder = crate::protocol::json_error("explicit", "message")
        .fields(json!({"code":"wrong","message":"wrong","hint":"wrong","detail":1}));
    // The fields call records the error internally
    let result = builder.build();
    let violation = result.expect_err("a reserved field is refused");
    assert_eq!(violation.rule_id, "error_field_reserved");
    assert_eq!(violation.pointer, "/error/code");
}

#[test]
fn test_helper_fixtures() {
    let cases = load_fixture("helpers.json");
    for case in cases.as_array().expect("helpers.json must be an array") {
        let name = case["name"].as_str().expect("missing name");
        let test_cases = case["cases"].as_array().expect("missing cases");
        match name {
            "normalize_utc_offset" => {
                for tc in test_cases {
                    let arr = tc.as_array().expect("case must be [input, expected]");
                    let input = arr[0].as_str().expect("input must be string");
                    let expected = if arr[1].is_null() {
                        None
                    } else {
                        arr[1].as_str().map(str::to_string)
                    };
                    assert_eq!(
                        normalize_utc_offset(input),
                        expected,
                        "[helpers/normalize_utc_offset({input:?})]"
                    );
                }
            }
            "is_valid_rfc3339_date" => {
                for tc in test_cases {
                    let arr = tc.as_array().expect("case must be [input, expected]");
                    let input = arr[0].as_str().expect("input must be string");
                    let expected = arr[1].as_bool().expect("expected must be bool");
                    assert_eq!(
                        is_valid_rfc3339_date(input),
                        expected,
                        "[helpers/is_valid_rfc3339_date({input:?})]"
                    );
                }
            }
            "is_valid_rfc3339_time" => {
                for tc in test_cases {
                    let arr = tc.as_array().expect("case must be [input, expected]");
                    let input = arr[0].as_str().expect("input must be string");
                    let expected = arr[1].as_bool().expect("expected must be bool");
                    assert_eq!(
                        is_valid_rfc3339_time(input),
                        expected,
                        "[helpers/is_valid_rfc3339_time({input:?})]"
                    );
                }
            }
            "is_valid_bcp47" => {
                for tc in test_cases {
                    let arr = tc.as_array().expect("case must be [input, expected]");
                    let input = arr[0].as_str().expect("input must be string");
                    let expected = arr[1].as_bool().expect("expected must be bool");
                    assert_eq!(
                        is_valid_bcp47(input),
                        expected,
                        "[helpers/is_valid_bcp47({input:?})]"
                    );
                }
            }
            "is_valid_rfc3339" => {
                for tc in test_cases {
                    let arr = tc.as_array().expect("case must be [input, expected]");
                    let input = arr[0].as_str().expect("input must be string");
                    let expected = arr[1].as_bool().expect("expected must be bool");
                    assert_eq!(
                        is_valid_rfc3339(input),
                        expected,
                        "[helpers/is_valid_rfc3339({input:?})]"
                    );
                }
            }
            other => panic!("unknown helper: {other}"),
        }
    }
}

#[test]
fn test_output_format_fixtures() {
    let cases = load_fixture("output_formats.json");
    for case in cases
        .as_array()
        .expect("output_formats.json must be an array")
    {
        let name = case["name"].as_str().expect("missing name");
        let input = case["input"].clone();
        let expected_json = case["expected_json"].clone();

        let json_out = render(&input, OutputFormat::Json, &Redactor::new());
        let parsed_json: Value = serde_json::from_str(&json_out)
            .unwrap_or_else(|e| panic!("[output/{name}] invalid json output: {e}"));
        assert_eq!(parsed_json, expected_json, "[output/{name}] json mismatch");
        if let Some(expected_text) = case.get("expected_json_text").and_then(Value::as_str) {
            assert_eq!(
                json_out, expected_text,
                "[output/{name}] json text mismatch"
            );
        }

        let expected_yaml = case["expected_yaml"]
            .as_str()
            .expect("expected_yaml must be string");
        let yaml_out = render(&input, OutputFormat::Yaml, &Redactor::new());
        assert_eq!(yaml_out, expected_yaml, "[output/{name}] yaml mismatch");

        if let Some(expected_plain) = case.get("expected_plain").and_then(Value::as_str) {
            let plain_out = render(&input, OutputFormat::Plain, &Redactor::new());
            assert_eq!(plain_out, expected_plain, "[output/{name}] plain mismatch");
        }
    }
}

// ═══════════════════════════════════════════
// render: OutputFormat::Json
// ═══════════════════════════════════════════

#[test]
fn json_single_line() {
    let out = render(
        &json!({"a": 1, "b": {"c": 2}}),
        OutputFormat::Json,
        &Redactor::new(),
    );
    assert!(!out.contains('\n'));
}

#[test]
fn json_secrets_redacted() {
    let out = render(
        &json!({"api_key_secret": "sk-123", "name": "test"}),
        OutputFormat::Json,
        &Redactor::new(),
    );
    assert!(out.contains("\"***\""));
    assert!(!out.contains("sk-123"));
    assert!(out.contains("\"name\""));
}

#[test]
fn json_nested_secrets_redacted() {
    let out = render(
        &json!({"config": {"password_secret": "real"}}),
        OutputFormat::Json,
        &Redactor::new(),
    );
    assert!(!out.contains("real"));
    assert!(out.contains("***"));
}

#[test]
fn json_original_keys_preserved() {
    let out = render(
        &json!({"duration_ms": 1280}),
        OutputFormat::Json,
        &Redactor::new(),
    );
    assert!(out.contains("\"duration_ms\""));
    assert!(out.contains("1280"));
    assert!(!out.contains("\"duration\":"));
}

#[test]
fn json_raw_values_not_formatted() {
    let out = render(
        &json!({"size_bytes": 5242880}),
        OutputFormat::Json,
        &Redactor::new(),
    );
    assert!(out.contains("5242880"));
    assert!(!out.contains("MiB"));
}

#[test]
fn json_non_string_secret_redacted() {
    let out = render(
        &json!({"count_secret": 42}),
        OutputFormat::Json,
        &Redactor::new(),
    );
    assert!(out.contains("\"***\""));
    assert!(!out.contains("42"));
}

#[test]
fn json_leaves_a_foreign_region_as_it_is() {
    let out = render(
        &json!({
            "code": "ok",
            "result": {"api_key_secret": "sk-live-123"},
            "trace": {"request_secret": "top-secret"}
        }),
        OutputFormat::Json,
        &Redactor::new().names(Names::new().foreign_at(fixture_route(&json!(["result"])))),
    );
    assert!(out.contains("\"request_secret\":\"***\""));
    assert!(out.contains("\"api_key_secret\":\"sk-live-123\""));
}

#[test]
fn redacted_value_returns_safe_copy() {
    let input = json!({"api_key_secret": "sk-live-123", "nested": {"token_secret": "tok"}});
    let got = redacted_value(&input);
    assert_eq!(got["api_key_secret"], "***");
    assert_eq!(got["nested"]["token_secret"], "***");
    assert_eq!(input["api_key_secret"], "sk-live-123");
}

#[test]
fn redacted_value_redacts_secret_subtree_by_default() {
    let input = json!({"db_secret": {"password_secret": "real", "host": "localhost"}});
    let default = redacted_value(&input);
    assert_eq!(default["db_secret"], "***");
}

#[test]
fn max_depth_marker_is_not_secret_redaction_marker() {
    let mut input = json!("leaf");
    for _ in 0..300 {
        input = json!({"next": input});
    }
    let out = render(&input, OutputFormat::Json, &Redactor::new());
    assert!(out.contains("<afdata:max-depth>"), "{out}");
    assert!(!out.contains("***"), "{out}");
}

#[test]
fn json_default_output_redacts_secrets() {
    let out = render(
        &json!({"api_key_secret": "sk-live-123"}),
        OutputFormat::Json,
        &Redactor::new(),
    );
    assert!(out.contains("\"api_key_secret\":\"***\""));
}

// ═══════════════════════════════════════════
// render: OutputFormat::Yaml — structure-preserving (same semantics as JSON)
// ═══════════════════════════════════════════
mod yaml_output_tests {
    use super::*;

    #[test]
    fn yaml_starts_with_separator() {
        let out = render(&json!({"a": 1}), OutputFormat::Yaml, &Redactor::new());
        assert!(out.starts_with("---\n"));
    }

    #[test]
    fn yaml_keeps_suffix_keys_unstripped() {
        let out = render(
            &json!({
                "duration_ms": 42,
                "timeout_s": 30,
                "gc_pause_ns": 450000,
                "query_us": 830,
                "file_size_bytes": 5242880,
                "cpu_percent": 85,
                "balance_msats": 50000,
                "withdrawn_sats": 1234,
                "reserve_btc": 0.5,
                "price_usd_cents": 999,
                "price_eur_cents": 850,
                "price_jpy": 1500,
                "fare_thb_cents": 15050,
                "timeout_minutes": 30,
                "validity_hours": 24,
                "cert_days": 365,
                "created_at_epoch_ms": 1738886400000i64,
                "cached_epoch_s": 1738886400,
                "created_epoch_ns": "1707868800000000000",
                "expires_rfc3339": "2026-02-14T10:30:00Z",
                "api_key_secret": "sk-123",
                "user_id": 123,
                "config_path": "a.yml"
            }),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        for key in [
            "duration_ms",
            "timeout_s",
            "gc_pause_ns",
            "query_us",
            "file_size_bytes",
            "cpu_percent",
            "balance_msats",
            "withdrawn_sats",
            "reserve_btc",
            "price_usd_cents",
            "price_eur_cents",
            "price_jpy",
            "fare_thb_cents",
            "timeout_minutes",
            "validity_hours",
            "cert_days",
            "created_at_epoch_ms",
            "cached_epoch_s",
            "created_epoch_ns",
            "expires_rfc3339",
            "api_key_secret",
            "user_id",
            "config_path",
        ] {
            assert!(out.contains(&format!("{key}:")), "missing key {key}: {out}");
        }
        // The secret value is still redacted; only its key is left alone.
        assert!(out.contains("api_key_secret: \"***\""));
        assert!(!out.contains("sk-123"));
    }

    #[test]
    fn yaml_strip_uppercase_secret_key_unstripped() {
        let out = render(
            &json!({"DATABASE_URL_SECRET": "postgres://..."}),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        assert!(out.contains("DATABASE_URL_SECRET: \"***\""));
        assert!(!out.contains("postgres://..."));
    }

    #[test]
    fn yaml_uppercase_suffix_key_unstripped() {
        let out = render(
            &json!({"CACHE_TTL_S": 3600}),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        assert!(out.contains("CACHE_TTL_S: 3600"));
    }

    #[test]
    fn yaml_no_suffix_keys_pass_through() {
        let out = render(
            &json!({"user_id": 123, "config_path": "a.yml"}),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        assert!(out.contains("user_id: 123"));
        assert!(out.contains("config_path: \"a.yml\""));
    }

    #[test]
    fn yaml_keeps_suffix_keys_and_structure() {
        let options =
            Redactor::new().names(Names::new().foreign_at(fixture_route(&json!(["rows"]))));
        let out = render(
            &json!({
                "code": "result",
                "rows": [{"api_key_secret": "sk-live-1", "duration_ms": 42}],
                "trace": {"request_secret": "top-secret"}
            }),
            OutputFormat::Yaml,
            &options,
        );

        assert!(out.contains("rows:\n  -"));
        assert!(out.contains("api_key_secret: \"sk-live-1\""));
        assert!(out.contains("duration_ms: 42"));
        assert!(out.contains("request_secret: \"***\""));
        assert!(!out.contains("rows: \"["));
    }

    #[test]
    fn yaml_fmt_secret() {
        let out = render(
            &json!({"api_key_secret": "sk-1234567890abcdef"}),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        assert!(out.contains("\"***\""));
        assert!(!out.contains("sk-1234567890abcdef"));
    }

    #[test]
    fn yaml_strings_always_quoted() {
        let out = render(
            &json!({"name": "alice"}),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        assert!(out.contains("\"alice\""));
    }

    #[test]
    fn yaml_numbers_unquoted() {
        let out = render(&json!({"count": 42}), OutputFormat::Yaml, &Redactor::new());
        assert!(out.contains("count: 42"));
        assert!(!out.contains("\"42\""));
    }

    #[test]
    fn yaml_nested_keys_not_stripped() {
        let out = render(
            &json!({
                "config": {
                    "api_key_secret": "sk-123",
                    "timeout_s": 30
                }
            }),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        assert!(out.contains("config:"));
        assert!(out.contains("  api_key_secret: \"***\""));
        assert!(out.contains("  timeout_s: 30"));
    }

    #[test]
    fn yaml_stream_of_records_has_stable_separator_framing() {
        // Simulates how a CLI streams multiple AFDATA records: each record is
        // rendered independently and concatenated. `---` framing must stay
        // stable and each record's raw keys must stay intact and in order.
        let first = render(
            &json!({"kind": "log", "duration_ms": 1}),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        let second = render(
            &json!({"kind": "result", "duration_ms": 2}),
            OutputFormat::Yaml,
            &Redactor::new(),
        );
        let stream = format!("{first}\n{second}\n");

        assert_eq!(stream.matches("---").count(), 2);
        let first_idx = stream.find("duration_ms: 1").expect("first record present");
        let second_idx = stream
            .find("duration_ms: 2")
            .expect("second record present");
        assert!(first_idx < second_idx, "records out of order: {stream}");
    }
}

// ═══════════════════════════════════════════
// render: OutputFormat::Plain (values are pinned by output_formats.json)
// ═══════════════════════════════════════════

/// Every pair of Plain splits at its first `=` outside a quoted segment, and
/// the value after it is the JSON the document holds, so nothing is lost.
#[test]
fn plain_values_parse_back_as_the_json_they_were() {
    let value = json!({
        "duration_ms": 1280,
        "price_usd_cents": 999,
        "note": null,
        "text": "a = \"b\"\nc",
        "tags": ["a,b", {"k": [1.5, null]}],
        "empty": {},
        "ok": true,
    });
    for (key, expected) in value.as_object().unwrap() {
        let out = render(
            &json!({ key: expected }),
            OutputFormat::Plain,
            &Redactor::new(),
        );
        let text = out.strip_prefix(&format!("{key}=")).unwrap();
        assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), expected);
        assert!(!out.contains('\n'), "{out}");
    }
}

#[test]
fn plain_masks_secrets_under_their_own_name_in_every_case() {
    for key in ["api_key_secret", "DATABASE_URL_SECRET", "api_key_Secret"] {
        let out = render(
            &json!({"config": {key: "real"}}),
            OutputFormat::Plain,
            &Redactor::new(),
        );
        assert_eq!(out, format!("config.{key}=\"***\""));
    }
}

// ═══════════════════════════════════════════
// redacted_value
// ═══════════════════════════════════════════

#[test]
fn redact_flat() {
    let v = json!({"api_key_secret": "sk-123", "name": "test"});
    let redacted = redacted_value(&v);
    assert_eq!(redacted["api_key_secret"], "***");
    assert_eq!(redacted["name"], "test");
}

#[test]
fn redact_nested() {
    let v = json!({"config": {"password_secret": "real"}});
    let redacted = redacted_value(&v);
    assert_eq!(redacted["config"]["password_secret"], "***");
}

#[test]
fn redact_array_traversal() {
    let v = json!([{"api_key_secret": "a"}, {"token_secret": "b"}]);
    let redacted = redacted_value(&v);
    assert_eq!(redacted[0]["api_key_secret"], "***");
    assert_eq!(redacted[1]["token_secret"], "***");
}

#[test]
fn redact_non_string_redacted() {
    let v = json!({"count_secret": 42});
    let redacted = redacted_value(&v);
    assert_eq!(redacted["count_secret"], "***");
}

// ═══════════════════════════════════════════
// CLI helpers
// ═══════════════════════════════════════════

#[cfg(feature = "cli")]
mod cli_parse_tests {
    use super::*;

    #[test]
    fn output_format_parse_all_formats() {
        assert!(matches!(
            OutputFormat::parse("json"),
            Ok(OutputFormat::Json)
        ));
        assert!(matches!(
            OutputFormat::parse("yaml"),
            Ok(OutputFormat::Yaml)
        ));
        assert!(matches!(
            OutputFormat::parse("plain"),
            Ok(OutputFormat::Plain)
        ));
    }

    #[test]
    fn output_format_parse_rejects_unknown() {
        assert!(OutputFormat::parse("xml").is_err());
        assert!(OutputFormat::parse("JSON").is_err());
        assert!(OutputFormat::parse("").is_err());
    }

    #[test]
    fn output_format_parse_error_message_omits_value() {
        let canary = "canary-output-secret";
        let e = OutputFormat::parse(canary).unwrap_err();
        assert!(!e.contains(canary));
        assert!(e.contains("json"));
    }

    #[test]
    fn log_filters_trims_and_lowercases() {
        let f = LogFilters::new(["  Query  ", "ERROR"]);
        assert_eq!(f.as_slice(), &["query", "error"]);
    }

    #[test]
    fn log_filters_deduplicates() {
        let f = LogFilters::new(["query", "error", "Query", "query"]);
        assert_eq!(f.as_slice(), &["query", "error"]);
    }

    #[test]
    fn log_filters_removes_empty() {
        let f = LogFilters::new(["", "query", "  "]);
        assert_eq!(f.as_slice(), &["query"]);
    }

    #[test]
    fn log_filters_empty_slice() {
        let f = LogFilters::new(Vec::<String>::new());
        assert!(f.is_empty());
    }

    #[test]
    fn log_filters_preserves_order() {
        let f = LogFilters::new(["startup", "request", "retry"]);
        assert_eq!(f.as_slice(), &["startup", "request", "retry"]);
    }

    fn strings(value: &Value) -> Vec<String> {
        value
            .as_array()
            .expect("array")
            .iter()
            .map(|entry| entry.as_str().expect("string").to_string())
            .collect()
    }

    fn optional_str(value: &Value) -> Option<&str> {
        value.as_str()
    }

    #[test]
    fn cli_primitives_fixture_log_filters() {
        for case in load_fixture("cli_primitives.json")["log_filters"]
            .as_array()
            .expect("log_filters")
        {
            let name = case["name"].as_str().expect("name");
            let filters = LogFilters::new(strings(&case["entries"]));
            assert_eq!(
                filters.as_slice(),
                strings(&case["normalized"]).as_slice(),
                "[cli_primitives/log_filters/{name}]"
            );
            for (event, expected) in case["enabled"].as_object().expect("enabled") {
                assert_eq!(
                    filters.enabled(event),
                    expected.as_bool().expect("bool"),
                    "[cli_primitives/log_filters/{name}] enabled({event:?})"
                );
            }
        }
    }

    #[test]
    fn cli_primitives_fixture_parse_output() {
        for case in load_fixture("cli_primitives.json")["parse_output"]
            .as_array()
            .expect("parse_output")
        {
            let name = case["name"].as_str().expect("name");
            let got = OutputFormat::parse(case["input"].as_str().expect("input"));
            match case.get("error") {
                Some(error) => assert_eq!(
                    got.unwrap_err(),
                    error.as_str().expect("error"),
                    "[cli_primitives/parse_output/{name}]"
                ),
                None => assert_eq!(
                    got.expect(name).to_string(),
                    case["format"].as_str().expect("format"),
                    "[cli_primitives/parse_output/{name}]"
                ),
            }
        }
    }

    #[test]
    fn cli_primitives_fixture_parse_output_to() {
        for case in load_fixture("cli_primitives.json")["parse_output_to"]
            .as_array()
            .expect("parse_output_to")
        {
            let name = case["name"].as_str().expect("name");
            let got = case["input"].as_str().expect("input").parse::<OutputTo>();
            match case.get("error") {
                Some(error) => assert_eq!(
                    got.unwrap_err(),
                    error.as_str().expect("error"),
                    "[cli_primitives/parse_output_to/{name}]"
                ),
                None => assert_eq!(
                    got.expect(name).to_string(),
                    case["output_to"].as_str().expect("output_to"),
                    "[cli_primitives/parse_output_to/{name}]"
                ),
            }
        }
    }

    #[test]
    fn cli_primitives_fixture_builders() {
        let fixture = load_fixture("cli_primitives.json");
        for case in fixture["build_cli_error"]
            .as_array()
            .expect("build_cli_error")
        {
            let name = case["name"].as_str().expect("name");
            let event = build_cli_error(
                case["message"].as_str().expect("message"),
                optional_str(&case["hint"]),
            );
            assert_eq!(
                event.as_value(),
                &case["expected"],
                "[cli_primitives/build_cli_error/{name}]"
            );
        }
        for case in fixture["build_cli_version"]
            .as_array()
            .expect("build_cli_version")
        {
            let name = case["name"].as_str().expect("name");
            let event = build_cli_version(
                case["cli_name"].as_str().expect("cli_name"),
                optional_str(&case["display_name"]),
                case["version"].as_str().expect("version"),
                optional_str(&case["build"]),
            );
            assert_eq!(
                event.as_value(),
                &case["expected"],
                "[cli_primitives/build_cli_version/{name}]"
            );
        }
    }
}

#[test]
fn build_cli_error_required_fields() {
    let v = build_cli_error("missing --sql", None).into_value();
    assert_eq!(v["kind"], "error");
    assert_eq!(v["error"]["code"], "cli_error");
    assert_eq!(v["error"]["message"], "missing --sql");
    assert_eq!(v["error"]["retryable"], false);
    assert!(v.get("error_code").is_none());
    assert!(v.get("retryable").is_none());
    assert!(v.get("trace").is_none());
    validate_protocol_event(&v).expect("valid CLI error");
}

#[test]
fn build_cli_error_is_valid_json() {
    let v = build_cli_error("oops", None);
    assert!(serde_json::to_string(&v).is_ok());
}

#[test]
fn build_cli_error_with_hint() {
    let v = build_cli_error("bad flag", Some("try --help")).into_value();
    assert_eq!(v["kind"], "error");
    assert_eq!(v["error"]["hint"], "try --help");
}

#[test]
fn build_cli_error_without_hint_has_no_hint_key() {
    let v = build_cli_error("oops", None);
    assert!(v.as_value()["error"].get("hint").is_none());
}

#[test]
fn render_dispatches_json() {
    let v = crate::protocol::json_result(json!({"size_bytes": 1024})).build();
    let out = render(v.as_value(), OutputFormat::Json, &Redactor::new());
    assert!(out.contains("size_bytes")); // json: raw keys, no suffix processing
    assert!(!out.contains('\n'));
}

#[test]
fn render_dispatches_yaml() {
    let v = crate::protocol::json_result(json!({"size_bytes": 1024})).build();
    let out = render(v.as_value(), OutputFormat::Yaml, &Redactor::new());
    assert!(out.starts_with("---"));
    assert!(out.contains("size_bytes: 1024")); // yaml: structure-preserving, like json
}

#[test]
fn render_dispatches_plain() {
    let v = crate::protocol::json_result(json!({"size_bytes": 1024})).build();
    let out = render(v.as_value(), OutputFormat::Plain, &Redactor::new());
    assert_eq!(out, "kind=\"result\" result.size_bytes=1024");
}

#[cfg(feature = "cli")]
mod cli_emitter_tests {
    use super::*;

    #[test]
    fn cli_emitter_writes_events_and_tracks_terminal() {
        let mut emitter = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        emitter
            .emit_log(LogLevel::Info, "startup")
            .expect("log emit");
        emitter
            .emit_result(json!({"rows": 2}))
            .expect("result emit");
        let out = String::from_utf8(emitter.into_inner()).expect("utf8");
        let lines = out.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(lines[0]).expect("log json")["kind"],
            "log"
        );
        assert_eq!(
            serde_json::from_str::<Value>(lines[1]).expect("result json")["kind"],
            "result"
        );
    }

    #[test]
    fn cli_emitter_frames_all_formats() {
        let formats = [OutputFormat::Json, OutputFormat::Plain, OutputFormat::Yaml];

        for format in formats {
            let mut emitter = CliEmitter::merged(Vec::new(), format);
            emitter
                .emit_log(LogLevel::Info, "startup")
                .expect("log emit");
            emitter
                .emit_result(json!({"rows": 2}))
                .expect("result emit");
            let out = String::from_utf8(emitter.into_inner()).expect("utf8");
            match format {
                OutputFormat::Json => {
                    let lines = out.lines().collect::<Vec<_>>();
                    assert_eq!(lines.len(), 2);
                    let kinds = lines
                        .iter()
                        .map(|line| {
                            serde_json::from_str::<Value>(line).expect("json")["kind"].clone()
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(kinds, vec![json!("log"), json!("result")]);
                }
                OutputFormat::Plain => {
                    let lines = out.lines().collect::<Vec<_>>();
                    assert_eq!(lines.len(), 2);
                    assert!(lines[0].starts_with("kind=\"log\""), "{out}");
                    assert!(lines[1].starts_with("kind=\"result\""), "{out}");
                }
                OutputFormat::Yaml => {
                    assert_eq!(out.matches("---").count(), 2, "{out}");
                }
            }
        }
    }

    /// The protocol rule a refused event breaks.
    fn refused_rule(error: &CliEmitterError) -> Option<&str> {
        match error {
            CliEmitterError::Validation(violation) => Some(&violation.rule_id),
            CliEmitterError::Write(_) => None,
        }
    }

    #[test]
    fn cli_emitter_rejects_duplicate_terminal() {
        let mut emitter = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        emitter
            .emit_result(json!({"rows": 2}))
            .expect("result emit");
        let err = emitter
            .emit_error("late_error", "too late")
            .expect_err("duplicate terminal must fail");
        assert_eq!(refused_rule(&err), Some("stream_duplicate_terminal"));
    }

    #[test]
    fn cli_emitter_rejects_non_terminal_after_terminal() {
        let mut emitter = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        emitter
            .emit_result(json!({"rows": 2}))
            .expect("result emit");
        let err = emitter
            .emit_progress("progress after terminal")
            .expect_err("progress after terminal must fail");
        assert_eq!(
            refused_rule(&err),
            Some("stream_non_terminal_after_terminal")
        );
        let err = emitter
            .write_raw(b"x")
            .expect_err("raw output after terminal must fail");
        assert_eq!(
            refused_rule(&err),
            Some("stream_non_terminal_after_terminal")
        );
    }

    /// Every separate write it received.
    struct WriteLog(Vec<Vec<u8>>);

    impl std::io::Write for WriteLog {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.push(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_event_and_its_newline_are_one_write() {
        // Between two writes, another thread's line could land inside this one.
        let mut log = WriteLog(Vec::new());
        let mut emitter = CliEmitter::merged(&mut log, OutputFormat::Json);
        emitter.emit_progress("one").expect("progress");
        emitter.emit_result(json!({"rows": 2})).expect("result");
        drop(emitter);
        assert_eq!(log.0.len(), 2);
        assert!(log.0.iter().all(|line| line.ends_with(b"}\n")));
    }

    struct FailingWriter;

    impl std::io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "closed",
            ))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cli_emitter_returns_writer_errors() {
        let mut emitter = CliEmitter::merged(FailingWriter, OutputFormat::Json);
        let err = emitter
            .emit_result(json!({"rows": 2}))
            .expect_err("writer failure must be returned");
        assert!(err.to_string().contains("failed to write"));
        assert_eq!(err.io_error_kind(), Some(std::io::ErrorKind::BrokenPipe));
        assert!(std::error::Error::source(&err).is_some());
    }

    struct OtherFailWriter;

    impl std::io::Write for OtherFailWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("boom"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cli_emitter_finish_maps_outcomes_to_exit_codes() {
        // Success writes the terminal event and returns the caller's code.
        let mut ok = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        assert_eq!(ok.finish_result(json!({"ok": true})), 0);
        assert!(
            String::from_utf8(ok.into_inner())
                .expect("utf8")
                .contains("\"kind\":\"result\"")
        );

        // A rich error is built with the json_error builder (the error "type") and
        // handed to finish — no separate error-emitting convenience method.
        let mut err = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        let event = crate::protocol::json_error("bad_thing", "nope")
            .hint("try again")
            .build()
            .expect("valid error");
        assert_eq!(err.finish(event, 2), 1);
        let out = String::from_utf8(err.into_inner()).expect("utf8");
        assert!(out.contains("\"code\":\"bad_thing\""), "{out}");
        assert!(out.contains("\"hint\":\"try again\""), "{out}");

        // A reader that stopped reading the output maps to 0, not a failure code.
        let mut broken = CliEmitter::merged(FailingWriter, OutputFormat::Json);
        assert_eq!(broken.finish_result(json!({})), 0);

        // An error nobody reads is still an error.
        let mut broken = CliEmitter::merged(FailingWriter, OutputFormat::Json);
        let event = crate::protocol::json_error("x", "y")
            .build()
            .expect("valid error");
        assert_eq!(broken.finish(event, 2), 1);

        // Any other write failure maps to 1.
        let mut other = CliEmitter::merged(OtherFailWriter, OutputFormat::Json);
        assert_eq!(other.finish_result(json!({})), 1);

        // An event the emitter refuses is the command's failure, not output's.
        let mut twice = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        assert_eq!(twice.finish_result(json!({})), 0);
        assert_eq!(twice.finish_result(json!({})), 1);
    }

    #[derive(Clone, Default)]
    struct SharedSink(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl std::io::Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn cli_emitter_finish_reports_an_unwritable_result_on_the_diagnostic_sink() {
        let diagnostic = SharedSink::default();
        let mut emitter =
            CliEmitter::split(OtherFailWriter, diagnostic.clone(), OutputFormat::Json);
        assert_eq!(emitter.finish_result(json!({"rows": 2})), 1);
        let reported: Value =
            serde_json::from_slice(&diagnostic.0.borrow()).expect("diagnostic is one JSON event");
        assert_eq!(reported["kind"], "error");
        assert_eq!(reported["error"]["code"], "output_write_failed");

        // A closed reader stays silent success.
        let diagnostic = SharedSink::default();
        let mut emitter = CliEmitter::split(FailingWriter, diagnostic.clone(), OutputFormat::Json);
        assert_eq!(emitter.finish_result(json!({})), 0);
        assert!(diagnostic.0.borrow().is_empty());
    }

    struct FailOnceWriter {
        failed: bool,
        bytes: Vec<u8>,
    }

    impl std::io::Write for FailOnceWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if !self.failed {
                self.failed = true;
                return Err(std::io::Error::other("retry"));
            }
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A writer that fails every write with one chosen kind.
    struct KindWriter(std::io::ErrorKind);

    impl std::io::Write for KindWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(self.0, "failing"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn lines_of(sink: &SharedSink) -> Vec<Value> {
        String::from_utf8(sink.0.borrow().clone())
            .expect("utf8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON event per line"))
            .collect()
    }

    #[test]
    fn split_puts_the_output_on_one_writer_and_diagnostics_on_the_other() {
        let result = SharedSink::default();
        let diagnostic = SharedSink::default();
        let mut emitter = CliEmitter::split(result.clone(), diagnostic.clone(), OutputFormat::Json);
        emitter.emit_progress("working").expect("progress");
        emitter.emit_data(json!({"id": 1})).expect("data");
        emitter.emit_log(LogLevel::Info, "note").expect("log");
        emitter.emit_data(json!({"id": 2})).expect("data");
        emitter.emit_result(json!({"rows": 2})).expect("result");
        let on_result = lines_of(&result);
        assert_eq!(on_result.len(), 3);
        assert_eq!(on_result[0]["data"], json!({"id": 1}));
        assert_eq!(on_result[1]["data"], json!({"id": 2}));
        assert_eq!(on_result[2]["kind"], "result");
        let kinds: Vec<_> = lines_of(&diagnostic)
            .iter()
            .map(|event| event["kind"].clone())
            .collect();
        assert_eq!(kinds, vec![json!("progress"), json!("log")]);

        let result = SharedSink::default();
        let diagnostic = SharedSink::default();
        let mut emitter = CliEmitter::split(result.clone(), diagnostic.clone(), OutputFormat::Json);
        emitter.emit_error("bad_thing", "nope").expect("error");
        assert!(lines_of(&result).is_empty());
        let on_diagnostic = lines_of(&diagnostic);
        assert_eq!(on_diagnostic.len(), 1);
        assert_eq!(on_diagnostic[0]["error"]["code"], "bad_thing");
    }

    #[test]
    fn merged_keeps_every_event_on_the_one_writer_in_order() {
        let sink = SharedSink::default();
        let mut emitter = CliEmitter::merged(sink.clone(), OutputFormat::Json);
        emitter.emit_progress("working").expect("progress");
        emitter.emit_data(json!([1])).expect("data");
        emitter.emit_error("bad_thing", "nope").expect("error");
        let kinds: Vec<_> = lines_of(&sink)
            .iter()
            .map(|event| event["kind"].clone())
            .collect();
        assert_eq!(
            kinds,
            vec![json!("progress"), json!("data"), json!("error")]
        );
    }

    #[test]
    fn data_after_the_terminal_event_is_refused() {
        let mut emitter = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        emitter.emit_result(json!({})).expect("result");
        let err = emitter
            .emit_data(json!(1))
            .expect_err("data is not terminal");
        assert!(err.to_string().contains("after terminal"), "{err}");
    }

    #[test]
    fn a_closed_reader_is_success_with_nothing_on_the_diagnostic_sink() {
        let diagnostic = SharedSink::default();
        let mut emitter = CliEmitter::split(
            KindWriter(std::io::ErrorKind::BrokenPipe),
            diagnostic.clone(),
            OutputFormat::Json,
        );
        let err = emitter
            .emit_result(json!({"rows": 2}))
            .expect_err("the write fails");
        assert_eq!(err.io_error_kind(), Some(std::io::ErrorKind::BrokenPipe));
        assert_eq!(
            emitter.write_failure(),
            Some(std::io::ErrorKind::BrokenPipe)
        );
        assert_eq!(emitter.exit_code(0), 0);
        assert_eq!(emitter.exit_code(2), 0);
        assert!(diagnostic.0.borrow().is_empty());
    }

    #[test]
    fn a_closed_diagnostic_reader_costs_neither_the_output_nor_the_outcome() {
        let split = |output: &SharedSink, kind| {
            CliEmitter::split(output.clone(), KindWriter(kind), OutputFormat::Json)
        };
        let output = SharedSink::default();
        let mut emitter = split(&output, std::io::ErrorKind::BrokenPipe);
        emitter.emit_progress("one").expect("dropped");
        emitter.emit_log(LogLevel::Info, "two").expect("dropped");
        assert_eq!(emitter.write_failure(), None);
        assert_eq!(emitter.finish_result(json!({"rows": 2})), 0);
        assert_eq!(lines_of(&output).len(), 1);

        let output = SharedSink::default();
        let mut emitter = split(&output, std::io::ErrorKind::BrokenPipe);
        emitter.emit_data(json!(1)).expect("data");
        let event = crate::protocol::json_error("x", "y")
            .build()
            .expect("valid error");
        assert_eq!(emitter.finish(event, 1), 1);
        assert_eq!(
            emitter.finish_result(json!({})),
            1,
            "the error was terminal"
        );
        assert_eq!(lines_of(&output).len(), 1);

        // Any other failure is reported by the exit code, after the output.
        let output = SharedSink::default();
        let mut emitter = split(&output, std::io::ErrorKind::PermissionDenied);
        emitter.emit_progress("one").expect_err("the write fails");
        emitter
            .emit_progress("two")
            .expect_err("the stream has failed");
        assert_eq!(emitter.finish_result(json!({"rows": 2})), 1);
        assert_eq!(lines_of(&output).len(), 1);
    }

    #[test]
    fn any_other_write_failure_is_exit_one_with_one_report_however_often_asked() {
        let diagnostic = SharedSink::default();
        let mut emitter = CliEmitter::split(
            KindWriter(std::io::ErrorKind::PermissionDenied),
            diagnostic.clone(),
            OutputFormat::Json,
        );
        emitter
            .emit_result(json!({"rows": 2}))
            .expect_err("the write fails");
        assert_eq!(emitter.exit_code(0), 1);
        assert_eq!(emitter.exit_code(0), 1);
        let reported = lines_of(&diagnostic);
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert_eq!(reported[0]["kind"], "error");
        assert_eq!(reported[0]["error"]["code"], "output_write_failed");
    }

    #[test]
    fn exit_code_without_a_failed_write_is_the_intended_code() {
        let mut emitter = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        emitter.emit_progress("fine").expect("progress");
        assert_eq!(emitter.write_failure(), None);
        assert_eq!(emitter.exit_code(3), 1);
    }

    #[test]
    fn write_raw_writes_bytes_unchanged_to_the_result_writer() {
        let result = SharedSink::default();
        let diagnostic = SharedSink::default();
        let mut emitter = CliEmitter::split(result.clone(), diagnostic.clone(), OutputFormat::Json);
        let bytes: &[u8] = b"# docs\n\xff\x00 no newline added";
        emitter.write_raw(bytes).expect("raw write");
        assert_eq!(result.0.borrow().as_slice(), bytes);
        assert!(diagnostic.0.borrow().is_empty());
    }

    #[test]
    fn a_failed_raw_write_is_settled_like_a_failed_event() {
        let mut emitter = CliEmitter::split(
            KindWriter(std::io::ErrorKind::BrokenPipe),
            SharedSink::default(),
            OutputFormat::Json,
        );
        let err = emitter.write_raw(b"x").expect_err("raw write fails");
        assert_eq!(err.io_error_kind(), Some(std::io::ErrorKind::BrokenPipe));
        assert_eq!(emitter.exit_code(0), 0);

        let diagnostic = SharedSink::default();
        let mut emitter = CliEmitter::split(
            KindWriter(std::io::ErrorKind::PermissionDenied),
            diagnostic.clone(),
            OutputFormat::Json,
        );
        emitter.write_raw(b"x").expect_err("raw write fails");
        assert_eq!(emitter.exit_code(0), 1);
        assert_eq!(lines_of(&diagnostic).len(), 1);
    }

    #[test]
    fn finishing_with_a_protocol_invalid_event_is_exit_one() {
        let sink = SharedSink::default();
        let mut emitter = CliEmitter::merged(sink.clone(), OutputFormat::Json);
        // An event without its kind is not protocol-valid.
        let invalid = crate::protocol::json_result(json!({"ok": true})).build();
        let mut value = invalid.as_value().clone();
        value.as_object_mut().expect("object").remove("kind");
        let refused = emitter.emit_validated_value(value);
        assert!(matches!(refused, Err(CliEmitterError::Validation(_))));
        assert!(sink.0.borrow().is_empty());
        // A second terminal event is the command's own failure as well.
        assert_eq!(emitter.finish_result(json!({})), 0);
        assert_eq!(emitter.finish_result(json!({})), 1);
    }

    #[test]
    fn cli_emitter_finishes_raw_bytes_and_refuses_later_output() {
        let mut emitter = CliEmitter::merged(Vec::new(), OutputFormat::Json);
        assert_eq!(emitter.finish_raw(&[0xff, 0]), 0);
        assert!(emitter.write_raw(b"extra").is_err());
        assert!(emitter.emit_progress("extra").is_err());
        assert_eq!(emitter.into_inner(), [0xff, 0]);
    }

    #[test]
    fn cli_emitter_commits_terminal_state_even_when_write_fails() {
        let writer = FailOnceWriter {
            failed: false,
            bytes: Vec::new(),
        };
        let mut emitter = CliEmitter::merged(writer, OutputFormat::Json);
        emitter
            .emit_result(json!({"rows": 2}))
            .expect_err("first write must fail");
        // A terminal event that failed to write still ends the command: the
        // outcome is now an output failure, not a second attempt.
        let err = emitter
            .emit_result(json!({"rows": 2}))
            .expect_err("the terminal state is committed even when the write fails");
        assert!(err.to_string().contains("duplicate terminal"), "{err}");
        assert_eq!(emitter.write_failure(), Some(std::io::ErrorKind::Other));
        let output = String::from_utf8(emitter.into_inner().bytes).expect("utf8");
        assert!(output.is_empty());
    }

    #[test]
    fn build_cli_version_has_standard_shape() {
        let v = build_cli_version(
            "agent-cli",
            Some("Agent CLI Example"),
            "1.2.3",
            Some("abc1234"),
        );
        assert_eq!(v.as_value()["kind"], "result");
        assert_eq!(v.as_value()["result"]["code"], "version");
        assert_eq!(v.as_value()["result"]["name"], "agent-cli");
        assert_eq!(v.as_value()["result"]["display_name"], "Agent CLI Example");
        assert_eq!(v.as_value()["result"]["version"], "1.2.3");
        assert_eq!(v.as_value()["result"]["build"], "abc1234");
        assert!(v.as_value().get("trace").is_none());
    }

    #[test]
    fn build_cli_version_omits_absent_display_name_and_build() {
        let v = build_cli_version("agent-cli", None, "1.2.3", None);
        let result = &v.as_value()["result"];
        assert_eq!(result["name"], "agent-cli");
        assert_eq!(result["version"], "1.2.3");
        assert!(result.get("display_name").is_none());
        assert!(result.get("build").is_none());
    }
}

// ═══════════════════════════════════════════
// Complete integration: README examples
// ═══════════════════════════════════════════

#[test]
fn readme_complete_suffix_yaml() {
    let data = json!({
        "created_at_epoch_ms": 1738886400000i64,
        "request_timeout_ms": 5000,
        "cache_ttl_s": 3600,
        "file_size_bytes": 5242880,
        "payment_msats": 50000000,
        "price_usd_cents": 9999,
        "success_rate_percent": 95.5,
        "api_key_secret": "sk-1234567890abcdef",
        "user_name": "alice",
        "count": 42
    });
    let out = render(&data, OutputFormat::Yaml, &Redactor::new());
    assert!(out.starts_with("---\n"));
    // Structure-preserving: original keys and raw values/types survive after
    // redaction; only the secret value is masked, just like `OutputFormat::Json`.
    assert!(out.contains("api_key_secret: \"***\""));
    assert!(out.contains("cache_ttl_s: 3600"));
    assert!(out.contains("count: 42"));
    assert!(out.contains("created_at_epoch_ms: 1738886400000"));
    assert!(out.contains("file_size_bytes: 5242880"));
    assert!(out.contains("payment_msats: 50000000"));
    assert!(out.contains("price_usd_cents: 9999"));
    assert!(out.contains("request_timeout_ms: 5000"));
    assert!(out.contains("success_rate_percent: 95.5"));
    assert!(out.contains("user_name: \"alice\""));
}

#[test]
fn readme_complete_suffix_plain() {
    let data = json!({
        "created_at_epoch_ms": 1738886400000i64,
        "request_timeout_ms": 5000,
        "cache_ttl_s": 3600,
        "file_size_bytes": 5242880,
        "payment_msats": 50000000,
        "price_usd_cents": 9999,
        "success_rate_percent": 95.5,
        "api_key_secret": "sk-1234567890abcdef",
        "user_name": "alice",
        "count": 42
    });
    let out = render(&data, OutputFormat::Plain, &Redactor::new());
    assert_eq!(
        out,
        "api_key_secret=\"***\" cache_ttl_s=3600 count=42 created_at_epoch_ms=1738886400000 \
         file_size_bytes=5242880 payment_msats=50000000 price_usd_cents=9999 \
         request_timeout_ms=5000 success_rate_percent=95.5 user_name=\"alice\""
    );
}

#[test]
fn readme_json_output() {
    let data = json!({
        "user_id": 123,
        "api_key_secret": "sk-1234567890abcdef",
        "created_at_epoch_ms": 1738886400000i64,
        "file_size_bytes": 5242880
    });
    let out = render(&data, OutputFormat::Json, &Redactor::new());
    assert!(out.contains("\"api_key_secret\":\"***\""));
    assert!(out.contains("\"created_at_epoch_ms\":1738886400000"));
    assert!(out.contains("\"file_size_bytes\":5242880"));
    assert!(out.contains("\"user_id\":123"));
    assert!(!out.contains("sk-1234567890abcdef"));
    assert!(!out.contains('\n'));
}

#[test]
fn readme_cli_startup_yaml() {
    let startup_val = crate::protocol::json_log(json!({
        "level": "info",
        "message": "startup",
        "config": {"api_key_secret": "sk-sensitive-key", "timeout_s": 30},
        "args": {"input_path": "data.json"},
        "env": {"RUST_LOG": "info"}
    }))
    .build();
    let out = render(startup_val.as_value(), OutputFormat::Yaml, &Redactor::new());
    assert!(out.contains("kind: \"log\""));
    assert!(out.contains("api_key_secret: \"***\""));
    assert!(out.contains("timeout_s: 30"));
    assert!(out.contains("input_path: \"data.json\""));
    assert!(out.contains("RUST_LOG: \"info\""));
    assert!(!out.contains("sk-sensitive-key"));
}

#[test]
fn readme_cli_progress_plain() {
    let progress = crate::protocol::json_progress(json!({
        "message": "processing",
        "current": 3,
        "total": 10,
    }))
    .trace([("duration_ms", 1500)])
    .build();
    let out = render(progress.as_value(), OutputFormat::Plain, &Redactor::new());
    assert_eq!(
        out,
        "kind=\"progress\" progress.current=3 progress.message=\"processing\" \
         progress.total=10 trace.duration_ms=1500"
    );
}

#[test]
fn readme_jsonl_output() {
    let result = crate::protocol::json_result(json!({"status": "success"}))
        .trace([
            ("duration_ms", json!(250)),
            ("api_key_secret", json!("sk-123")),
        ])
        .build();
    let out = render(result.as_value(), OutputFormat::Json, &Redactor::new());
    assert!(out.contains("\"kind\":\"result\""));
    assert!(out.contains("\"status\":\"success\""));
    assert!(out.contains("\"api_key_secret\":\"***\""));
    assert!(!out.contains("sk-123"));
    assert!(!out.contains('\n'));
}

// ═══════════════════════════════════════════
// decode_protocol_event
// ═══════════════════════════════════════════

#[test]
fn decode_result_event() {
    let event = crate::protocol::json_result(json!({"rows": 2}))
        .trace([("duration_ms", 10)])
        .build();
    let text = serde_json::to_string(&event).expect("serialize");
    match decode_protocol_event(&text).expect("decode result") {
        DecodedEvent::Result(decoded) => {
            assert_eq!(decoded.result, json!({"rows": 2}));
            assert_eq!(decoded.trace, Some(json!({"duration_ms": 10})));
        }
        other => panic!("expected DecodedEvent::Result, got {other:?}"),
    }
}

#[test]
fn decode_error_event_with_extension_fields() {
    let event = crate::protocol::json_error("not_found", "missing")
        .hint("try again")
        .retryable(true)
        .field("attempt", json!(3))
        .build()
        .expect("builder failed");
    let text = serde_json::to_string(&event).expect("serialize");
    match decode_protocol_event(&text).expect("decode error") {
        DecodedEvent::Error(decoded) => {
            assert_eq!(decoded.code, "not_found");
            assert_eq!(decoded.message, "missing");
            assert_eq!(decoded.retryable, Some(true));
            assert_eq!(decoded.hint.as_deref(), Some("try again"));
            assert_eq!(decoded.fields.get("attempt"), Some(&json!(3)));
            assert_eq!(decoded.trace, None);
        }
        other => panic!("expected DecodedEvent::Error, got {other:?}"),
    }
}

#[test]
fn decode_progress_event_with_extension_fields() {
    let event = crate::protocol::json_progress(json!({
        "message": "uploading",
        "current": 3,
        "total": 10,
    }))
    .build();
    let text = serde_json::to_string(&event).expect("serialize");
    match decode_protocol_event(&text).expect("decode progress") {
        DecodedEvent::Progress(decoded) => {
            assert_eq!(decoded.progress["message"], "uploading");
            assert_eq!(decoded.progress["current"], 3);
            assert_eq!(decoded.progress["total"], 10);
        }
        other => panic!("expected DecodedEvent::Progress, got {other:?}"),
    }
}

#[test]
fn decode_log_event_with_extension_fields() {
    let event = crate::protocol::json_log(json!({
        "level": "warn",
        "message": "disk low",
        "free_bytes": 1024,
    }))
    .build();
    let text = serde_json::to_string(&event).expect("serialize");
    match decode_protocol_event(&text).expect("decode log") {
        DecodedEvent::Log(decoded) => {
            assert_eq!(decoded.log["level"], "warn");
            assert_eq!(decoded.log["message"], "disk low");
            assert_eq!(decoded.log["free_bytes"], 1024);
        }
        other => panic!("expected DecodedEvent::Log, got {other:?}"),
    }
}

#[test]
fn decode_protocol_event_rejects_invalid_json() {
    let err = decode_protocol_event("not json").expect_err("invalid JSON must fail");
    assert!(matches!(err, EventDecodeError::InvalidJson(_)));
    assert!(err.to_string().contains("invalid JSON"));
}

#[test]
fn decode_protocol_event_accepts_base_event() {
    let event =
        decode_protocol_event(r#"{"kind":"error","error":{"code":"failed","message":"Failed"}}"#)
            .unwrap();
    let DecodedEvent::Error(error) = event else {
        panic!("expected error")
    };
    assert_eq!(error.retryable, None);
}

#[test]
fn decode_protocol_event_rejects_unsupported_kind() {
    let err = decode_protocol_event(r#"{"kind":"ping","ping":{},"trace":{}}"#)
        .expect_err("unsupported kind must fail");
    assert!(matches!(err, EventDecodeError::InvalidEvent(_)));
}

#[test]
fn protocol_decode_fixtures() {
    let cases = load_fixture("protocol_decode.json");
    for case in cases.as_array().expect("fixture array") {
        let name = case["name"].as_str().expect("name");
        let input = case["input_line"].as_str().expect("input_line");
        let valid = case["valid"].as_bool().expect("valid");
        let decoded = decode_protocol_event(input);
        assert_eq!(decoded.is_ok(), valid, "[protocol_decode/{name}]");
        let violation = match &decoded {
            Err(EventDecodeError::InvalidEvent(violation)) => Some(rule_and_pointer(violation)),
            _ => None,
        };
        assert_eq!(
            violation.as_ref(),
            case.get("violation"),
            "[protocol_decode/{name}]"
        );
        if let Some(expected) = case.get("expected_result_json").and_then(Value::as_str) {
            let Ok(DecodedEvent::Result(result)) = decoded else {
                panic!("[protocol_decode/{name}] expected a result event");
            };
            assert_eq!(
                render(&result.result, OutputFormat::Json, &Redactor::new()),
                expected,
                "[protocol_decode/{name}] result mismatch"
            );
        }
    }
}

// ═══════════════════════════════════════════
// Number literal fidelity (shared spec/fixtures/number_fidelity.json)
// ═══════════════════════════════════════════
//
// Phase 1 (rust/src/document, cli/src/main.rs) already made the Rust CLI and
// document layer digit-faithful via Value::Number(String) and crate-wide
// serde_json arbitrary_precision. This suite verifies the *library* layer —
// decode_protocol_event + formatting::render — inherits that fidelity for
// free on the JSON path: arbitrary_precision makes serde_json::Value::Number
// retain the exact source literal regardless of call site (parsed via
// decode_protocol_event or hand-built via json!()), and serialize_json_output
// serializes that stored text directly, so no library code change was needed
// for JSON.
//
// YAML/plain apply the spec's canonical number form (format_number): a float
// literal whose value is an integer below 1e21 renders as that integer. It is
// decided on the literal's text, which serde_json::Number holds for decoded
// and hand-built values alike, so Rust needs no decoded-vs-hand-built
// distinction to agree with Go/TS/Python, and no digit is lost to f64.

#[test]
fn number_fidelity_fixtures() {
    let cases = load_fixture("number_fidelity.json");
    for case in cases
        .as_array()
        .expect("number_fidelity.json must be an array")
    {
        let name = case["name"].as_str().expect("missing name");
        let input_line = case["input_line"]
            .as_str()
            .expect("input_line must be a string");
        // serde_json re-spells an exponent while scanning it (`6.022e23` is
        // stored as `6.022e+23`), so a case may record Rust's JSON separately.
        let expected_json = case["expected_json_rust"]
            .as_str()
            .or_else(|| case["expected_json"].as_str())
            .expect("expected_json must be a string");

        let decoded = decode_protocol_event(input_line)
            .unwrap_or_else(|e| panic!("[number_fidelity/{name}] decode failed: {e}"));
        let result = match decoded {
            DecodedEvent::Result(r) => r.result,
            other => {
                panic!("[number_fidelity/{name}] expected DecodedEvent::Result, got {other:?}")
            }
        };

        let got_json = render(&result, OutputFormat::Json, &Redactor::new());
        assert_eq!(
            got_json, expected_json,
            "[number_fidelity/{name}] json mismatch"
        );

        if let Some(expected_yaml) = case["expected_yaml"].as_str() {
            let got_yaml = render(&result, OutputFormat::Yaml, &Redactor::new());
            assert_eq!(
                got_yaml, expected_yaml,
                "[number_fidelity/{name}] yaml mismatch"
            );
        }
        if let Some(expected_plain) = case["expected_plain"].as_str() {
            let got_plain = render(&result, OutputFormat::Plain, &Redactor::new());
            assert_eq!(
                got_plain, expected_plain,
                "[number_fidelity/{name}] plain mismatch"
            );
        }
    }
}

// Known, narrow infeasibility (see number_fidelity.json's "exponent_notation"
// case, which deliberately writes "6.022e+23" with an explicit sign rather
// than bare "6.022e23"): serde_json's arbitrary_precision scanner
// (`scan_exponent`) inserts a synthetic '+' into its retained text whenever
// the source exponent has no explicit sign, in every code path (not just a
// fast-path shortcut like the bare-integer case above) -- so this one is
// unconditional for any sign-less exponent, not just an edge case. Same
// reasoning as above for not working around it with hand-rolled scanning.
#[test]
fn signless_exponent_is_a_known_serde_json_limitation() {
    let v: serde_json::Value = serde_json::from_str("6.022e23").expect("parses");
    assert_eq!(
        serde_json::to_string(&v).expect("serializes"),
        "6.022e+23",
        "if this starts passing, serde_json fixed the upstream limitation \
         documented above -- promote \"6.022e23\" (sign-less exponent) back \
         into number_fidelity.json's exponent_notation case"
    );
}

#[test]
fn every_builder_stamps_the_trace_and_leaves_the_payload() {
    use crate::protocol::{json_data, json_error, json_log, json_progress, json_result};
    // A payload that is no object has a time too: the trace is where it goes.
    let payload = || json!(["custom", 1]);
    let before = jiff::Timestamp::now().as_millisecond();
    let events = [
        json_result(payload()).timestamp_now().build(),
        json_data(payload()).timestamp_now().build(),
        json_progress(payload()).timestamp_now().build(),
        json_log(payload()).timestamp_now().build(),
        json_error("code", "message")
            .timestamp_now()
            .build()
            .unwrap(),
    ];
    let after = jiff::Timestamp::now().as_millisecond();
    for event in events {
        let event = event.as_value();
        let stamped = event["trace"]["timestamp_epoch_ms"].as_i64().unwrap();
        assert!((before..=after).contains(&stamped), "{event}");
        let kind = event["kind"].as_str().unwrap();
        if kind != "error" {
            assert_eq!(event[kind], payload());
        }
    }
}

#[test]
fn a_timestamp_and_a_trace_are_set_in_either_order() {
    use crate::protocol::json_log;
    let members = [("duration_ms", 12), ("timestamp_epoch_ms", 1)];
    let expected = json!({"duration_ms": 12, "timestamp_epoch_ms": 5});
    let stamped_last = json_log(json!({})).trace(members).timestamp_epoch_ms(5);
    let stamped_first = json_log(json!({})).timestamp_epoch_ms(5).trace(members);
    for event in [stamped_last.build(), stamped_first.build()] {
        assert_eq!(event.as_value()["trace"], expected);
    }
}

#[test]
fn structural_route_redaction_matches_shared_fixtures() {
    let cases = load_fixture("redacted_value_at.json");
    for case in cases.as_array().unwrap() {
        let redactor = redactor_from_case(case);
        let path = fixture_route(&case["path"]);
        assert_eq!(redactor.value_at(&path, &case["input"]), case["expected"]);
        assert_eq!(
            redactor.is_secret_path(&path),
            case["secret"].as_bool().unwrap()
        );
    }
}

// ── the suffix grammar ──────────────────────────────

#[test]
fn suffix_match_fixtures() {
    let cases = load_fixture("suffix_match.json");
    for case in cases.as_array().expect("fixture array") {
        let name = case["name"].as_str().expect("name");
        let found = crate::suffix::classify(name);
        let got = found.map(crate::suffix::Suffix::spelling);
        let expected = case["suffix"].as_str();
        assert_eq!(got, expected, "[suffix_match/{name}]");
        // A name with neither a suffix nor a measured numerator declares nothing.
        let rate = case["rate"].as_bool().unwrap_or(false);
        let declared = crate::suffix::declared_value(name).map(crate::suffix::ValueType::name);
        assert_eq!(
            declared,
            found
                .map(|suffix| suffix.value_type().name())
                .or(rate.then_some("number")),
            "[suffix_match/{name}]"
        );
        // Redaction follows the same answer.
        let redactor = Redactor::new();
        assert_eq!(redactor.is_secret_name(name), expected == Some("_secret"));
        assert_eq!(redactor.is_url_name(name), expected == Some("_url"));
    }
}

fn suffix_registry() -> Value {
    serde_json::from_str(include_str!(
        "../../skills/agent-first-data/references/suffix-registry-v2.json"
    ))
    .expect("suffix registry")
}

#[test]
fn suffix_table_matches_the_registry() {
    use crate::suffix::{STABLECOINS, Suffix, WITH_MINOR_UNIT, WITHOUT_MINOR_UNIT};

    let registry = suffix_registry();
    let entries = registry["suffixes"].as_array().expect("suffixes");
    let sorted = |mut rows: Vec<(String, String, String)>| {
        rows.sort();
        rows
    };
    assert_eq!(
        sorted(
            Suffix::ALL
                .iter()
                .map(|suffix| (
                    suffix.spelling().into(),
                    suffix.category().into(),
                    suffix.value_type().name().into()
                ))
                .collect()
        ),
        sorted(
            entries
                .iter()
                .map(|entry| (
                    text(&entry["suffix"]),
                    text(&entry["category"]),
                    text(&entry["value"])
                ))
                .collect()
        )
    );
    let numerators = registry["matching"]["rate_numerators"]
        .as_array()
        .expect("rate_numerators");
    assert_eq!(registry["matching"]["rate_value"], json!("number"));
    for suffix in Suffix::ALL {
        assert_eq!(
            suffix.is_quantity(),
            numerators.contains(&json!(suffix.category())),
            "{suffix:?}"
        );
    }
    for (list, codes) in [
        ("with_minor_unit", WITH_MINOR_UNIT),
        ("without_minor_unit", WITHOUT_MINOR_UNIT),
        ("stablecoins", STABLECOINS),
    ] {
        assert_eq!(registry["currencies"][list], json!(codes), "{list}");
    }
}

fn text(value: &Value) -> String {
    value.as_str().expect("string").to_owned()
}

/// The registry's `value` and `code_sets` are read by people and agents, so
/// the linter must behave as they say. `suffix_values.json` gives each value
/// type the values it accepts and refuses, and every suffix is held to its own.
#[test]
fn suffix_behavior_matches_the_registry() {
    let registry = suffix_registry();
    let values = load_fixture("suffix_values.json");
    let described: Vec<_> = registry["values"]
        .as_object()
        .expect("values")
        .keys()
        .collect();
    let exercised: Vec<_> = values.as_object().expect("values").keys().collect();
    assert_eq!(described, exercised);
    for entry in registry["suffixes"].as_array().expect("suffixes") {
        let suffix = text(&entry["suffix"]);
        let value_type = text(&entry["value"]);
        let sets: Vec<String> = entry["code_sets"]
            .as_array()
            .map(|sets| sets.iter().map(text).collect())
            .unwrap_or_default();
        let code = match sets.first().map(String::as_str) {
            Some("without_minor_unit") => "krw",
            _ => "gbp",
        };
        let key = format!("x{}", suffix.replace("{code}", code));

        for (list, accepted) in [("accepts", true), ("refuses", false)] {
            for value in values[&value_type][list].as_array().expect(list) {
                let findings = lint_value(&json!({ &key: value }), &LintOptions::new());
                assert_eq!(
                    findings.is_empty(),
                    accepted,
                    "{key}: {value}: {findings:?}"
                );
            }
        }

        for (set, code) in [
            ("with_minor_unit", "gbp"),
            ("without_minor_unit", "krw"),
            ("stablecoins", "usdt"),
        ] {
            if suffix.contains("{code}") {
                let name = format!("x{}", suffix.replace("{code}", code));
                assert_eq!(
                    crate::suffix::classify(&name).is_some(),
                    sets.iter().any(|listed| listed == set),
                    "{name}"
                );
            }
        }
    }
}
