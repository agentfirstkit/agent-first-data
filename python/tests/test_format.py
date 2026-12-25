"""Tests for AFDATA output formatting — driven by shared spec/fixtures."""

import json
import os
import pickle
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from types import MappingProxyType

import pytest

from agent_first_data import (
    DecodedData,
    DecodedError,
    DecodedLog,
    DecodedProgress,
    DecodedResult,
    EventDecodeError,
    LogLevel,
    OutputFormat,
    Redactor,
    ProtocolStreamInvalid,
    Violation,
    decode_protocol_event,
    is_secret_path,
    is_valid_bcp47,
    is_valid_rfc3339,
    is_valid_rfc3339_date,
    is_valid_rfc3339_time,
    json_data,
    json_error,
    json_log,
    json_progress,
    json_result,
    normalize_utc_offset,
    redact_argv,
    redact_url_secrets,
    redact_urls_in_text,
    redacted_value,
    redacted_value_at,
    render,
    validate_protocol_event,
    validate_protocol_stream,
)

FIXTURES_DIR = os.path.join(os.path.dirname(__file__), "..", "..", "spec", "fixtures")


def _load(name):
    with open(os.path.join(FIXTURES_DIR, name)) as f:
        return json.load(f)


def test_builder_contract_fixtures():
    for case in _load("builder_contract.json"):
        action = case["action"]
        builder = json_error("code", "message")
        if action == "empty_code":
            builder = json_error("", "message")
        elif action == "empty_message":
            builder = json_error("code", "")
        elif action == "empty_hint":
            builder.hint("")
        elif action == "bulk_non_object":
            builder.fields(1)
        elif action == "reserved_field":
            builder.field("code", "other")
        elif action == "non_object_trace":
            builder.trace(1)
        elif action == "unsupported_value":
            circular = {}
            circular["self"] = circular
            builder.field("bad", circular)
        else:
            raise AssertionError(f"unknown action {action}")

        try:
            event = builder.build()
            built = True
        except Violation as exc:
            event = None
            built = False
            assert [exc.rule_id, exc.pointer] == case["violation"], case["name"]
        assert built is case["should_build"], f"[builder_contract/{case['name']}]"
        if built and "hint_present" in case:
            assert ("hint" in event.to_dict()["error"]) is case["hint_present"]
        if "rendered_contains" in case:
            assert case["rendered_contains"] in render(event, OutputFormat.JSON)


def test_an_error_carries_every_value_a_result_does():
    values = {
        "at": datetime(2026, 1, 2, 3, 4, 5, tzinfo=timezone.utc),
        "raw": b"\x00\x01",
        "price": Decimal("1.50"),
        "ratio": float("nan"),
        "names": {"a"},
        "cause": ValueError("boom"),
    }
    result = render(json_result(values).build(), OutputFormat.JSON)
    error = render(
        json_error("code", "message").fields(values).trace(values).build(),
        OutputFormat.JSON,
    )
    rendered = json.loads(error)
    assert rendered["trace"] == json.loads(result)["result"]
    for name, value in rendered["trace"].items():
        assert rendered["error"][name] == value


def _redactor(case):
    opts = case.get("options", {})
    return Redactor(
        secret_names=opts.get("secret_names", ()),
        reveal_at=opts.get("reveal_at", ()),
        url_names=opts.get("url_names", ()),
        foreign_at=opts.get("foreign", ()),
    )


# --- Redact fixtures ---


def test_redact_fixtures():
    for case in _load("redact.json"):
        name = case["name"]
        redactor = _redactor(case)
        got = redacted_value(
            case["input"],
            redactor=redactor,
        )
        assert got == case["expected"], f"[redact/{name}] got {got!r}"


def test_redact_url_fixtures():
    for case in _load("redact_url.json"):
        name = case["name"]
        redactor = _redactor(case)
        got = redact_url_secrets(case["input"], redactor=redactor)
        assert got == case["expected"], f"[redact_url/{name}] got {got!r}"


def test_redact_urls_in_text_fixtures():
    for case in _load("redact_urls_in_text.json"):
        name = case["name"]
        redactor = _redactor(case)
        got = redact_urls_in_text(case["input"], redactor=redactor)
        assert got == case["expected"], f"[redact_urls_in_text/{name}] got {got!r}"


def test_redact_argv_fixtures():
    for case in _load("redact_argv.json"):
        name = case["name"]
        redactor = _redactor(case)
        got = redact_argv(case["input"], redactor=redactor)
        assert got == case["expected"], f"[redact_argv/{name}] got {got!r}"


def test_redaction_options_fixtures():
    for case in _load("redaction_options.json"):
        name = case["name"]
        redactor = _redactor(case)
        expected = case["expected"]

        got = redacted_value(
            case["input"],
            redactor=redactor,
        )
        assert got == expected, f"[redaction_options/{name}] value mismatch: {got}"

        got_json = json.loads(
            render(case["input"], OutputFormat.JSON, redactor=redactor)
        )
        assert got_json == expected, (
            f"[redaction_options/{name}] json mismatch: {got_json}"
        )

        if "expected_yaml" in case:
            got_yaml = render(case["input"], OutputFormat.YAML, redactor=redactor)
            assert got_yaml == case["expected_yaml"], (
                f"[redaction_options/{name}] yaml mismatch: {got_yaml!r}"
            )
        if "expected_plain" in case:
            got_plain = render(
                case["input"], OutputFormat.PLAIN, redactor=redactor
            )
            assert got_plain == case["expected_plain"], (
                f"[redaction_options/{name}] plain mismatch: {got_plain!r}"
            )


def test_security_fixtures():
    fixture = _load("security.json")
    for case in fixture["redaction_cases"]:
        name = case["name"]
        redactor = _redactor(case)
        assert (
            redacted_value(
                case["input"],
                redactor=redactor,
            )
            == case["expected"]
        )
        outputs = (
            render(case["input"], OutputFormat.JSON, redactor=redactor),
            render(case["input"], OutputFormat.YAML, redactor=redactor),
            render(case["input"], OutputFormat.PLAIN, redactor=redactor),
        )
        for output in outputs:
            for needle in case["must_contain"]:
                assert needle in output, (
                    f"[security/{name}] output missing {needle!r}: {output}"
                )
            for needle in case["must_not_contain"]:
                assert needle not in output, (
                    f"[security/{name}] output leaked {needle!r}: {output}"
                )


# --- URL fragments carry secrets too ---


def test_url_fragment_params_redacted_like_query_params():
    assert (
        redact_url_secrets("https://h/p?token_secret=QUERYLEAK#token_secret=FRAGLEAK")
        == "https://h/p?token_secret=***#token_secret=***"
    )


def test_url_fragment_params_redacted_without_a_query():
    # The OAuth implicit-flow shape: the credential exists only after '#'.
    assert (
        redact_url_secrets("https://h/cb#access_token_secret=abc&state=xyz")
        == "https://h/cb#access_token_secret=***&state=xyz"
    )


def test_url_fragment_without_params_is_preserved():
    for url in ("https://h/p?a=1#section", "https://h/p#", "https://h/p#a/b?c"):
        assert redact_url_secrets(url) == url, f"fragment mangled: {url}"


def test_url_fragment_honors_secret_names():
    assert (
        redact_url_secrets(
            "https://h/cb#token=abc&page=2", redactor=Redactor(secret_names=["token"])
        )
        == "https://h/cb#token=***&page=2"
    )


# --- One redaction across value, argv, url ---


def _scoped_value():
    return {
        "result": {"api_key_secret": "sk-result"},
        "trace": {"api_key_secret": "sk-trace"},
    }


def _argv():
    return ["tool", "--api-key-secret=sk-live"]


def test_every_path_redacts():
    assert redacted_value(_scoped_value()) == {
        "result": {"api_key_secret": "***"},
        "trace": {"api_key_secret": "***"},
    }
    assert redact_argv(_argv()) == ["tool", "--api-key-secret=***"]
    assert (
        redact_url_secrets("https://u:pw@h/cb?token_secret=abc")
        == "https://u:***@h/cb?token_secret=***"
    )


def test_a_foreign_region_scopes_a_value_and_has_no_meaning_for_argv_or_url():
    assert redacted_value(
        _scoped_value(), redactor=Redactor(foreign_at=[["result"]])
    ) == {
        "result": {"api_key_secret": "sk-result"},
        "trace": {"api_key_secret": "***"},
    }
    with pytest.raises(TypeError):
        redact_argv(_argv(), foreign_at=[[]])  # type: ignore[call-arg]
    with pytest.raises(TypeError):
        redact_url_secrets("https://u:pw@h/", foreign_at=[[]])  # type: ignore[call-arg]
    with pytest.raises(TypeError):
        redact_urls_in_text("https://u:pw@h/", foreign_at=[[]])  # type: ignore[call-arg]


# --- Plain keeps keys and masks by name ---


def test_plain_masks_a_secret_under_its_own_key():
    value = {"api_key_secret": "sk-live-xxx", "db_secret": {"password": "hunter2"}}
    assert render(value, OutputFormat.PLAIN) == 'api_key_secret="***" db_secret="***"'
    foreign = Redactor(foreign_at=[[]])
    assert render(value, OutputFormat.PLAIN, redactor=foreign) == (
        'api_key_secret="sk-live-xxx" db_secret.password="hunter2"'
    )


def test_plain_root_that_is_not_a_nonempty_object_is_compact_json():
    for value, text in (
        ({}, "{}"),
        ([], "[]"),
        ([{"b": 1.0, "a_secret": "x"}], '[{"a_secret":"***","b":1}]'),
        ("a b\n", '"a b\\n"'),
        (None, "null"),
        (True, "true"),
    ):
        assert render(value, OutputFormat.PLAIN) == text


# --- Protocol fixtures ---


def _build_protocol_case_event(typ, args):
    """Build an Event from a protocol.json builder case.

    args vocabulary: "result" (payload), "code"+"message" (error),
    "hint" (-> .hint()), "retryable" (bool -> .retryable()),
    "fields" (object -> .fields()), "trace" (object -> .trace()), and complete
    progress/log payloads.
    """
    kind = typ.split("_", 1)[0]

    if kind == "result":
        builder = json_result(args["result"])
    elif kind == "error":
        builder = json_error(args["code"], args["message"])
        if "hint" in args:
            builder = builder.hint(args["hint"])
        if "retryable" in args:
            builder = builder.retryable(args["retryable"])
    elif kind == "data":
        builder = json_data(args["data"])
    elif kind == "progress":
        builder = json_progress({"message": args["message"], **args.get("fields", {})})
    elif kind == "log":
        builder = json_log(
            {
                "level": args["level"],
                "message": args["message"],
                **args.get("fields", {}),
            }
        )
    else:
        raise ValueError(f"unknown fixture type: {typ}")

    if "fields" in args and kind not in ("progress", "log"):
        builder = builder.fields(args["fields"])
    if "trace" in args:
        builder = builder.trace(args["trace"])
    return builder.build()


def test_protocol_fixtures():
    for case in _load("protocol.json"):
        name = case["name"]
        if "invalid" in case:
            try:
                validate_protocol_event(case["invalid"])
            except ValueError:
                pass
            else:
                raise AssertionError(
                    f"[protocol/{name}] invalid event unexpectedly passed"
                )
            continue

        result = _build_protocol_case_event(case["type"], case["args"]).to_dict()
        validate_protocol_event(result)
        expected = case["expected"]
        assert result == expected, (
            f"[protocol/{name}] deep equality failed:\n"
            f"  got:      {result}\n"
            f"  expected: {expected}"
        )


def test_protocol_stream_fixtures():
    for case in _load("protocol_streams.json"):
        name = case["name"]
        valid = case["valid"]
        try:
            validate_protocol_stream(case["events"])
        except ValueError as exc:
            assert not valid, f"[protocol_streams/{name}] unexpected error: {exc}"
        else:
            assert valid, (
                f"[protocol_streams/{name}] invalid stream unexpectedly passed"
            )


# --- LogLevel string shape ---
#
# No renderer reads LogLevel through `__str__`, so a caller's own `str`-mix-in
# enum, which spells `str(member)` differently, renders the same way. The wire
# form is the value in all four
# language implementations (Go's `type LogLevel string`, TypeScript's
# `"debug" | "info" | ...`), and these pin that for Python.


def test_log_level_is_a_string_carrying_its_value():
    assert LogLevel.INFO.value == "info"
    assert LogLevel.INFO == "info"
    assert LogLevel("info") is LogLevel.INFO
    assert json.dumps(LogLevel.INFO) == '"info"'


def test_log_level_renders_as_its_value_in_every_format():
    payload = {"level": LogLevel.WARN}
    assert render(payload, OutputFormat.JSON) == '{"level":"warn"}'
    assert render(payload, OutputFormat.YAML) == '---\nlevel: "warn"'
    assert render(payload, OutputFormat.PLAIN) == 'level="warn"'


def test_log_level_renders_as_its_value_when_nested_or_used_as_a_key():
    payload = {"levels": [LogLevel.DEBUG, LogLevel.ERROR], LogLevel.INFO: "seen"}
    assert (
        render(payload, OutputFormat.JSON)
        == '{"levels":["debug","error"],"info":"seen"}'
    )
    assert (
        render(payload, OutputFormat.PLAIN)
        == 'info="seen" levels=["debug","error"]'
    )


def test_redacted_value_normalizes_str_enum_members_to_plain_strings():
    # The single normalization point every renderer depends on: a str-mixin
    # member must leave the sanitizer as an exact str, not as an enum that
    # happens to be a str.
    out = redacted_value({"level": LogLevel.INFO})
    assert out == {"level": "info"}
    assert type(out["level"]) is str


def test_error_builder_rejects_reserved_extension_fields():
    # 0.16 spec: reserved fields must not be writable, errors are collected at build()
    with pytest.raises(Violation, match="is reserved"):
        json_error("explicit", "message").fields(
            {"code": "wrong", "message": "wrong", "hint": "wrong", "detail": 1}
        ).build()


def test_error_builder_empty_code_deferred_to_build():
    # L1: ErrorBuilder is the only fallible builder. json_error("", ...) must not
    # fail eagerly at construction; the empty-code error is deferred to build().
    builder = json_error("", "message")
    with pytest.raises(Violation, match="error.code must be a non-empty"):
        builder.build()


def test_error_builder_empty_message_deferred_to_build():
    builder = json_error("code", "")
    with pytest.raises(Violation, match="error.message must be a non-empty"):
        builder.build()


_BUILDERS = {
    "result": lambda: json_result("ok"),
    "error": lambda: json_error("code", "message"),
    "data": lambda: json_data("row"),
    "progress": lambda: json_progress({"message": "working"}),
    "log": lambda: json_log({"level": "info", "message": "hi"}),
}


@pytest.mark.parametrize("trace", ["not-an-object", 1, None, [("a", 1)]])
@pytest.mark.parametrize("kind", ["result", "data", "progress", "log"])
def test_non_error_builders_refuse_a_non_mapping_trace_at_once(kind, trace):
    with pytest.raises(Violation, match="trace must be a JSON object"):
        _BUILDERS[kind]().trace(trace)


@pytest.mark.parametrize("trace", ["not-an-object", 1, None, [("a", 1)]])
def test_error_builder_reports_a_non_mapping_trace_at_build(trace):
    builder = json_error("code", "message").trace(trace)
    with pytest.raises(Violation, match="trace must be a JSON object"):
        builder.build()


@pytest.mark.parametrize("kind", list(_BUILDERS))
def test_every_builder_copies_a_mapping_trace_and_omits_an_empty_one(kind):
    source = MappingProxyType({"request_id": "abc"})
    event = _BUILDERS[kind]().trace(source).build().to_dict()
    assert event["trace"] == {"request_id": "abc"}
    assert type(event["trace"]) is dict
    validate_protocol_event(event)
    assert "trace" not in _BUILDERS[kind]().trace({}).build().to_dict()


def test_error_builder_refuses_a_value_of_the_wrong_type():
    # The text "false" is true, so converting it would say the opposite.
    for flag in ("false", 0, 1, []):
        with pytest.raises(Violation) as refused:
            json_error("code", "message").retryable(flag).build()
        assert refused.value.rule_id == "error_retryable_invalid"
    for hint in (0, 5, b"text", []):
        with pytest.raises(Violation) as refused:
            json_error("code", "message").hint(hint).build()
        assert refused.value.rule_id == "error_hint_invalid"


def test_error_builder_retryable_takes_the_answer():
    for flag in (True, False):
        event = json_error("code", "message").retryable(True).retryable(flag).build()
        assert event.to_dict()["error"]["retryable"] is flag
    unsaid = json_error("code", "message").retryable(None).build()
    assert "retryable" not in unsaid.to_dict()["error"]
    kept = json_error("code", "message").retryable(True).retryable(None).build()
    assert kept.to_dict()["error"]["retryable"] is True


def test_error_builder_hint_none_and_empty_leave_it_unset():
    for text in (None, ""):
        event = json_error("code", "message").hint(text).build()
        assert "hint" not in event.to_dict()["error"]
        kept = json_error("code", "message").hint("kept").hint(text).build()
        assert kept.to_dict()["error"]["hint"] == "kept"


def test_error_builder_fields_accepts_a_dataclass_instance():
    @dataclass
    class Detail:
        attempts: int

    event = json_error("code", "message").fields(Detail(3)).build()
    assert event.to_dict()["error"]["attempts"] == 3
    for value in (Detail, 1, "text", None, [("a", 1)]):
        with pytest.raises(Violation, match="mapping or dataclass"):
            json_error("code", "message").fields(value).build()


# --- Helper fixtures ---


def test_helper_fixtures():
    for case in _load("helpers.json"):
        name = case["name"]
        for tc in case["cases"]:
            inp, expected = tc
            if name == "normalize_utc_offset":
                got = normalize_utc_offset(inp)
                assert got == expected, f"[helpers/{name}({inp!r})] got {got!r}"
            elif name == "is_valid_rfc3339_date":
                got = is_valid_rfc3339_date(inp)
                assert got == expected, f"[helpers/{name}({inp!r})] got {got!r}"
            elif name == "is_valid_rfc3339_time":
                got = is_valid_rfc3339_time(inp)
                assert got == expected, f"[helpers/{name}({inp!r})] got {got!r}"
            elif name == "is_valid_bcp47":
                got = is_valid_bcp47(inp)
                assert got == expected, f"[helpers/{name}({inp!r})] got {got!r}"
            elif name == "is_valid_rfc3339":
                got = is_valid_rfc3339(inp)
                assert got == expected, f"[helpers/{name}({inp!r})] got {got!r}"


def test_native_negative_zero_keeps_its_sign_in_yaml_and_plain():
    # int(-0.0) == 0, so rendering through int dropped the sign; the shared
    # fixtures only reach decoded literals, which never went through int.
    value = {"neg_zero": -0.0, "wait_s": -0.0}
    assert render(value, OutputFormat.YAML) == "---\nneg_zero: -0\nwait_s: -0"
    assert render(value, OutputFormat.PLAIN) == "neg_zero=-0 wait_s=-0"


def test_output_format_fixtures():
    for case in _load("output_formats.json"):
        name = case["name"]
        inp = json.loads(json.dumps(case["input"]))

        json_text = render(inp, OutputFormat.JSON)
        got_json = json.loads(json_text)
        assert got_json == case["expected_json"], (
            f"[output/{name}] json mismatch: {got_json}"
        )
        if "expected_json_text" in case:
            assert json_text == case["expected_json_text"], (
                f"[output/{name}] json text mismatch: {json_text!r}"
            )

        got_yaml = render(inp, OutputFormat.YAML)
        assert got_yaml == case["expected_yaml"], (
            f"[output/{name}] yaml mismatch: {got_yaml!r}"
        )

        if "expected_plain" in case:
            got_plain = render(inp, OutputFormat.PLAIN)
            assert got_plain == case["expected_plain"], (
                f"[output/{name}] plain mismatch: {got_plain!r}"
            )


def test_render_yaml_keeps_keys_and_structure():
    redactor = Redactor(foreign_at=[["rows"]])
    out = render(
        {
            "code": "result",
            "rows": [{"api_key_secret": "sk-live-1", "duration_ms": 42}],
            "trace": {"request_secret": "top-secret"},
        },
        OutputFormat.YAML,
        redactor=redactor,
    )

    assert "rows:\n  -" in out
    assert 'api_key_secret: "sk-live-1"' in out
    assert "duration_ms: 42" in out
    assert 'request_secret: "***"' in out
    assert 'duration: "42ms"' not in out


def test_render_json_exception_field_is_readable():
    out = render({"error": Exception("timeout")}, OutputFormat.JSON)
    parsed = json.loads(out)
    assert parsed["error"] == "timeout"


def test_render_json_unsupported_value_does_not_leak_secret():
    class SecretRepr:
        def __repr__(self) -> str:
            return "Secret(sk-live-123)"

    out = render(
        {"meta": SecretRepr(), "api_key_secret": "sk-live-123"}, OutputFormat.JSON
    )
    assert "sk-live-123" not in out
    parsed = json.loads(out)
    assert parsed["api_key_secret"] == "***"
    assert parsed["meta"].startswith("<unsupported:")


def test_render_json_circular_reference():
    v = {}
    v["self"] = v
    out = render(v, OutputFormat.JSON)
    parsed = json.loads(out)
    assert parsed["self"] == "<unsupported:circular>"


def test_render_json_with_a_foreign_result_redacts_the_rest():
    out = render(
        {
            "code": "ok",
            "result": {"api_key_secret": "sk-live-123"},
            "trace": {"request_secret": "top-secret"},
        },
        OutputFormat.JSON,
        redactor=Redactor(foreign_at=[["result"]]),
    )
    parsed = json.loads(out)
    assert parsed["trace"]["request_secret"] == "***"
    assert parsed["result"]["api_key_secret"] == "sk-live-123"


def test_redacted_value_returns_safe_copy():
    inp = {"api_key_secret": "sk-live-123", "nested": {"token_secret": "tok"}}
    got = redacted_value(inp)
    assert got["api_key_secret"] == "***"
    assert got["nested"]["token_secret"] == "***"
    assert inp["api_key_secret"] == "sk-live-123"


def test_redacted_value_redacts_secret_subtree_by_default():
    inp = {"db_secret": {"password_secret": "real", "host": "localhost"}}
    default = redacted_value(inp)
    assert default["db_secret"] == "***"


def test_max_depth_marker_is_not_secret_redaction_marker():
    inp = "leaf"
    for _ in range(300):
        inp = {"next": inp}
    out = render(inp, OutputFormat.JSON)
    assert "<afdata:max-depth>" in out
    assert "***" not in out


# --- decode_protocol_event ---


def test_decode_protocol_event_result():
    event = json_result({"rows": 2}).build()
    decoded = decode_protocol_event(render(event.to_dict(), OutputFormat.JSON))
    assert isinstance(decoded, DecodedResult)
    assert decoded.result == {"rows": 2}
    assert decoded.trace is None


def test_decode_protocol_event_error():
    event = (
        json_error("not_found", "missing")
        .hint("check the id")
        .field("id", "abc")
        .retryable(True)
        .build()
    )
    decoded = decode_protocol_event(render(event.to_dict(), OutputFormat.JSON))
    assert isinstance(decoded, DecodedError)
    assert decoded.code == "not_found"
    assert decoded.message == "missing"
    assert decoded.retryable is True
    assert decoded.hint == "check the id"
    assert decoded.fields == {"id": "abc"}
    assert decoded.trace is None


def test_decode_protocol_event_data():
    event = json_data(["a", None]).trace({"page": 2}).build()
    decoded = decode_protocol_event(render(event.to_dict(), OutputFormat.JSON))
    assert isinstance(decoded, DecodedData)
    assert decoded.data == ["a", None]
    assert decoded.trace == {"page": 2}


def test_decode_protocol_event_progress():
    event = json_progress({"message": "halfway", "percent": 50}).build()
    decoded = decode_protocol_event(render(event.to_dict(), OutputFormat.JSON))
    assert isinstance(decoded, DecodedProgress)
    assert decoded.progress == {"message": "halfway", "percent": 50}
    assert decoded.trace is None


def test_decode_protocol_event_log():
    event = json_log(
        {"level": "warn", "message": "slow query", "duration_ms": 900}
    ).build()
    decoded = decode_protocol_event(render(event.to_dict(), OutputFormat.JSON))
    assert isinstance(decoded, DecodedLog)
    assert decoded.log == {"level": "warn", "message": "slow query", "duration_ms": 900}
    assert decoded.trace is None


def test_decode_protocol_event_invalid_json_raises():
    import pytest

    with pytest.raises(EventDecodeError):
        decode_protocol_event("not json")


def test_decode_protocol_event_invalid_envelope_raises():
    import pytest

    with pytest.raises(EventDecodeError):
        decode_protocol_event(json.dumps({"kind": "result"}))


def test_decode_protocol_event_accepts_base_profile():
    decoded = decode_protocol_event(
        '{"kind":"error","error":{"code":"failed","message":"Failed"}}'
    )
    assert decoded.retryable is None
    assert decoded.trace is None


# --- Number literal fidelity (shared spec/fixtures/number_fidelity.json) ---
#
# Regression guard for decode_protocol_event's parse_int/parse_float hooks
# (_RawNumber, only needed for floats and the "-0" integer edge case --
# every other integer is already arbitrary-precision via plain Python int)
# and for _encode_json_lossless/_yaml_scalar's _RawNumber handling in
# format.py.


def test_number_fidelity_fixtures():
    for case in _load("number_fidelity.json"):
        name = case["name"]
        decoded = decode_protocol_event(case["input_line"])
        assert isinstance(decoded, DecodedResult), (
            f"[number_fidelity/{name}] expected DecodedResult"
        )

        got_json = render(decoded.result, OutputFormat.JSON)
        assert got_json == case["expected_json"], (
            f"[number_fidelity/{name}] json mismatch: {got_json!r}"
        )

        if "expected_yaml" in case:
            got_yaml = render(decoded.result, OutputFormat.YAML)
            assert got_yaml == case["expected_yaml"], (
                f"[number_fidelity/{name}] yaml mismatch: {got_yaml!r}"
            )
        if "expected_plain" in case:
            got_plain = render(decoded.result, OutputFormat.PLAIN)
            assert got_plain == case["expected_plain"], (
                f"[number_fidelity/{name}] plain mismatch: {got_plain!r}"
            )


def test_decoded_numbers_beyond_python_conversion_limits_still_render():
    # Python 3.11+ limits int(string) conversions by default; that limit must
    # not turn a valid protocol number into a decode or rendering exception.
    integer = "9" * 5000
    exponent = "1e+" + "9" * 5000
    for literal in (integer, exponent):
        decoded = decode_protocol_event(
            '{"kind":"result","result":' + literal + ',"trace":{}}'
        )
        assert render(decoded.result, OutputFormat.JSON) == literal
        assert render(decoded.result, OutputFormat.YAML) == "---\n" + literal
        assert render(decoded.result, OutputFormat.PLAIN) == literal
    decoded = decode_protocol_event(
        '{"kind":"result","result":{"cost_jpy":' + integer + '},"trace":{}}'
    )
    assert render(decoded.result, OutputFormat.PLAIN) == "cost_jpy=" + integer


def test_protocol_decode_fixtures():
    for case in _load("protocol_decode.json"):
        decoded = None
        try:
            decoded = decode_protocol_event(case["input_line"])
            valid = True
        except EventDecodeError as exc:
            valid = False
            broken = exc.violation and [exc.violation.rule_id, exc.violation.pointer]
            assert broken == case.get("violation"), case["name"]
        assert valid is case["valid"], f"[protocol_decode/{case['name']}]"
        if "expected_result_json" in case:
            assert isinstance(decoded, DecodedResult), (
                f"[protocol_decode/{case['name']}]"
            )
            got = render(decoded.result, OutputFormat.JSON)
            assert got == case["expected_result_json"], (
                f"[protocol_decode/{case['name']}] got {got!r}"
            )


def test_number_fidelity_does_not_regress_ordinary_decoded_numbers_in_plain_output():
    # decode_protocol_event wraps every decoded float (not ints -- those are
    # already arbitrary-precision Python int) in _RawNumber, including small
    # ordinary ones; Plain must still write them as bare numbers.
    line = json.dumps(
        {
            "kind": "result",
            "result": {"duration_ms": 42, "size_bytes": 5242880, "cpu_percent": 85.5},
            "trace": {},
        }
    )
    decoded = decode_protocol_event(line)
    plain = render(decoded.result, OutputFormat.PLAIN)
    assert plain == "cpu_percent=85.5 duration_ms=42 size_bytes=5242880"


def test_a_redactor_accepts_positional_arguments():
    redactor = Redactor((), ("legacy",), ())
    rendered = json.loads(
        render(
            {"legacy": "https://example.test/?token_secret=hidden"},
            OutputFormat.JSON,
            redactor=redactor,
        )
    )
    assert rendered == {"legacy": "https://example.test/?token_secret=***"}


def test_every_builder_stamps_the_trace_and_leaves_the_payload():
    import time

    payload = ["custom", 1]
    for kind, builder, expected in (
        ("result", json_result(payload), payload),
        ("data", json_data(payload), payload),
        ("progress", json_progress(payload), payload),
        ("log", json_log(payload), payload),
        ("error", json_error("failed", "m"), {"code": "failed", "message": "m"}),
    ):
        before = time.time_ns() // 1_000_000
        event = builder.timestamp_now().build().to_dict()
        after = time.time_ns() // 1_000_000
        stamped = event["trace"]["timestamp_epoch_ms"]
        assert isinstance(stamped, int), kind
        assert before <= stamped <= after, kind
        assert event[kind] == expected


def test_a_timestamp_and_a_trace_are_set_in_either_order():
    trace = {"duration_ms": 3, "timestamp_epoch_ms": 1}
    expected = {"duration_ms": 3, "timestamp_epoch_ms": 5}
    first = json_log("m").timestamp_epoch_ms(5).trace(trace).build().to_dict()
    last = json_log("m").trace(trace).timestamp_epoch_ms(5).build().to_dict()
    assert first["trace"] == expected
    assert last["trace"] == expected
    assert trace["timestamp_epoch_ms"] == 1


def test_structural_route_redaction():
    for case in _load("redacted_value_at.json"):
        path = case["path"]
        redactor = _redactor(case)
        assert (
            redacted_value_at(
                path,
                case["input"],
                redactor=redactor,
            )
            == case["expected"]
        ), case
        assert (
            is_secret_path(
                path,
                redactor=redactor,
            )
            is case["secret"]
        ), case


def test_native_values_normalize_before_rendering():
    value = {
        "key\ud800": "a\udfffb",
        "error": RuntimeError("failed"),
        "time": datetime(2026, 1, 1, 8, 0, 0, 120000, timezone(timedelta(hours=8))),
        "bytes": b"\x01\x02\xff",
        "number": float("inf"),
        "set": {2, 1},
    }
    assert redacted_value(value) == {
        "key\ufffd": "a\ufffdb",
        "error": "failed",
        "time": "2026-01-01T00:00:00.12Z",
        "bytes": "AQL/",
        "number": "<unsupported:number>",
        "set": [1, 2],
    }
    for fmt in OutputFormat:
        emitted = render(value, fmt).encode("utf-8")
        assert "key\ufffd".encode("utf-8") in emitted
        assert "a\ufffdb".encode("utf-8") in emitted


def test_mapping_keys_admit_strings_and_integers_only():
    assert json.loads(render({1: "a", "b": 2, -3: 4}, OutputFormat.JSON)) == {
        "1": "a",
        "b": 2,
        "-3": 4,
    }
    for key in (None, (1, 2), 1.5, b"k"):
        assert json.loads(render({"m": {key: 1}}, OutputFormat.JSON)) == {
            "m": "<unsupported:dict>"
        }


def test_datetime_beyond_utc_range_is_unsupported():
    late = datetime(9999, 12, 31, 23, 0, tzinfo=timezone(timedelta(hours=-5)))
    assert json.loads(render({"at": late}, OutputFormat.JSON)) == {
        "at": "<unsupported:datetime>"
    }


def test_decimal_is_a_number_when_finite():
    from decimal import Decimal

    assert render({"n": Decimal("1.50")}, OutputFormat.JSON) == '{"n":1.50}'
    assert render({"n": Decimal("1E+3")}, OutputFormat.PLAIN) == "n=1000"
    for text in ("NaN", "Infinity", "-Infinity"):
        assert json.loads(render({"n": Decimal(text)}, OutputFormat.JSON)) == {
            "n": "<unsupported:number>"
        }


def test_shared_slug_fixtures():
    from agent_first_data import is_valid_slug

    for value, valid in _load("slug.json"):
        assert is_valid_slug(value) == valid, repr(value)


# --- Protocol violations ---


def test_protocol_violations_match_shared_fixtures():
    for case in _load("protocol_violations.json"):
        name = case["name"]
        events = case["events"]
        try:
            validate_protocol_stream(events)
        except ProtocolStreamInvalid as exc:
            found = [[v.rule_id, v.pointer, v.message] for v in exc.violations]
        else:
            found = []
        assert found == case["violations"], name

        for index, event in enumerate(events):
            prefix = f"/{index}"
            expected = next(
                (
                    pair
                    for pair in case["violations"]
                    if not pair[0].startswith("stream_")
                    and pair[1].startswith(prefix)
                ),
                None,
            )
            try:
                validate_protocol_event(event)
            except Violation as exc:
                alone = [exc.rule_id, prefix + exc.pointer, exc.message]
            else:
                alone = None
            assert alone == expected, name


def test_protocol_violation_errors_are_value_errors_that_survive_pickling():
    with pytest.raises(Violation) as raised:
        validate_protocol_event({"kind": "result", "result": 1, "z": 1, "a": 2})
    violation = raised.value
    assert isinstance(violation, ValueError)
    assert violation.pointer == "/a"
    assert str(violation) == violation.message
    copied = pickle.loads(pickle.dumps(violation))
    assert (copied.rule_id, copied.pointer, copied.message) == (
        violation.rule_id,
        violation.pointer,
        violation.message,
    )

    with pytest.raises(ProtocolStreamInvalid) as stream:
        validate_protocol_stream([])
    assert isinstance(stream.value, ValueError)
    copied = pickle.loads(pickle.dumps(stream.value))
    assert str(copied) == str(stream.value)
    assert [v.rule_id for v in copied.violations] == ["stream_missing_terminal"]


# --- Foreign regions and routed nodes ---


def _routed_document():
    return {
        "name": "console",
        "endpoint_url": "https://reviewer:pw@h/?token_secret=t&page=2",
        "mirror_url": [
            "https://u:pw@a/",
            {"nested": "https://u:pw@b/", "key_secret": "k", "plain": "mailto:x@y.z"},
        ],
        "vault_secret": {"inner": {"leaf": "x"}, "list": [1, 2], "gone": None},
        "absent_secret": None,
        "api_token": "configured-name",
        "servers": [
            {
                "name": "api_secret",
                "port": 1,
                "password_secret": "p",
                "hook_url": "https://u:pw@d/",
            }
        ],
        "trace": {"session_secret": "s", "callback_url": "https://u:pw@c/", "step": 3},
        "shown_secret": "visible",
    }


def _assert_nodes_agree(raw, shown, route, redactor):
    assert redacted_value_at(route, raw, redactor=redactor) == shown, route
    if isinstance(raw, dict):
        items = list(raw.items())
    elif isinstance(raw, list):
        items = list(enumerate(raw))
    else:
        return
    for key, child in items:
        step = None if isinstance(raw, list) else key
        # Below a masked node, every descendant reads as the same mask.
        inside = shown[key] if isinstance(shown, (dict, list)) else shown
        _assert_nodes_agree(child, inside, [*route, step], redactor)


@pytest.mark.parametrize(
    "region",
    [
        ["nowhere", None],
        ["trace"],
        ["servers", None],
        ["vault_secret", "inner"],
        ["mirror_url"],
        ["mirror_url", None],
        [],
    ],
)
def test_a_routed_node_equals_the_same_node_in_the_redacted_whole(region):
    redactor = Redactor(
        secret_names=["api_token"],
        reveal_at=[["shown_secret"], ["servers", None, "password_secret"]],
        foreign_at=[region],
    )
    document = _routed_document()
    whole = redacted_value(document, redactor=redactor)
    _assert_nodes_agree(document, whole, [], redactor)


def test_a_route_past_the_depth_bound_is_cut_like_the_whole():
    document = "leaf"
    for _ in range(260):
        document = {"k": document}
    _assert_nodes_agree(document, redacted_value(document), [], Redactor())


def test_several_foreign_regions_apply_in_every_format():
    value = {"a": {"x_secret": "1"}, "b": [{"y_secret": "2"}], "z_secret": "3"}
    redactor = Redactor(foreign_at=[["a"], ["b", None]])
    assert redacted_value(value, redactor=redactor) == {
        "a": {"x_secret": "1"},
        "b": [{"y_secret": "2"}],
        "z_secret": "***",
    }
    assert (
        render(value, OutputFormat.PLAIN, redactor=redactor)
        == 'a.x_secret="1" b=[{"y_secret":"2"}] z_secret="***"'
    )


def test_plain_leaves_names_in_a_foreign_region_as_written():
    value = {
        "wait_ms": 5,
        "row": {"api_key_secret": "sk-live-xxx", "age_ms": 7, "in": {"x_bytes": 1}},
    }
    redactor = Redactor(foreign_at=[["row"]])
    assert (
        render(value, OutputFormat.PLAIN, redactor=redactor)
        == 'row.age_ms=7 row.api_key_secret="sk-live-xxx" row.in.x_bytes=1 wait_ms=5'
    )
