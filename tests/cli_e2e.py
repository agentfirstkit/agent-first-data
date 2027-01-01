#!/usr/bin/env python3
"""End-to-end checks for the closed-world afdata CLI."""

import csv
import functools
import io
import itertools
import json
import os
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from validate_protocol_docs import check_help_events


# The programs under test, each built once and copied here. Every build of
# afdata lands on the same path in target/, whatever its features, so running it
# from there would leave a reduced afdata behind for whoever looks next.
PROGRAMS = tempfile.TemporaryDirectory(prefix="afdata-e2e-")


@functools.lru_cache(maxsize=None)
def program(name: str, *build: str) -> str:
    """Build with the given cargo arguments and return the path of a copy."""
    built = subprocess.run(
        ["cargo", "build", "--message-format", "json-render-diagnostics", *build],
        cwd=ROOT,
        text=True,
        stdout=subprocess.PIPE,
        check=True,
    )
    executables = [
        message["executable"]
        for message in map(json.loads, built.stdout.splitlines())
        if message.get("executable") and message["target"]["name"] == name
    ]
    directory = tempfile.mkdtemp(dir=PROGRAMS.name)
    return shutil.copy(executables[-1], directory)


def run_program(
    executable: str,
    args: Sequence[str],
    *,
    stdin: str | None = None,
    cwd: Path = ROOT,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [executable, *args],
        cwd=cwd,
        env=env,
        text=True,
        input=stdin,
        capture_output=True,
        timeout=60,
        check=False,
    )


def run_afdata(args: Sequence[str], stdin: str) -> subprocess.CompletedProcess[str]:
    return run_program(program("afdata", "--bin", "afdata"), args, stdin=stdin)


def run_rust_example(args: Sequence[str]) -> subprocess.CompletedProcess[str]:
    return run_program(program("agent_cli", "--example", "agent_cli"), args)


def run_afdata_skill(
    args: Sequence[str],
    *,
    cwd: Path = ROOT,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    return run_program(program("afdata", "--bin", "afdata"), args, cwd=cwd, env=env)


def run_afdata_minimal(args: Sequence[str]) -> subprocess.CompletedProcess[str]:
    """Run the afdata binary built with only the core CLI (default features off)."""
    minimal = ("--no-default-features", "--features", "cli,schema-validate")
    return run_program(program("afdata", *minimal, "--bin", "afdata"), args)


def parse_events(stdout: str) -> list[dict[str, object]]:
    return [json.loads(line) for line in stdout.splitlines() if line.strip()]


def terminal_events(proc: subprocess.CompletedProcess[str]) -> list[dict[str, object]]:
    """The terminal event(s) from the stream a finite CLI used under the default
    split: `result` on stdout (exit 0), `error` on stderr (non-zero exit).
    Diagnostics (`log`/`progress`) go to stderr regardless — parse `proc.stderr`
    directly for those."""
    return parse_events(proc.stdout if proc.returncode == 0 else proc.stderr)


def validate_help_model_event(event: dict[str, object]) -> dict[str, object]:
    checked, problems = check_help_events([event])
    assert checked == 1 and not problems, problems
    assert set(event) == {"kind", "result"}, event
    assert event["kind"] == "result", event
    result = event["result"]
    assert isinstance(result, dict) and set(result) == {"code", "help"}, event
    assert result["code"] == "help", event
    help_model = result["help"]
    assert isinstance(help_model, dict), event
    assert help_model.get("$schema") == (
        "https://agentfirstkit.com/spec/agent-first-data/cli-help-v4.schema.json#/$defs/help"
    ), event
    assert isinstance(help_model.get("command_path"), str), event
    about = help_model.get("about")
    assert about is None or (
        isinstance(about, str) and about and "\n" not in about and "\r" not in about
    ), event
    shapes = help_model.get("shapes", [])
    assert isinstance(shapes, list), event
    for shape in shapes:
        assert set(shape) <= {"id", "about", "usage", "defaults"}, event
        assert not set(shape.get("defaults", {})).intersection(help_model.get("defaults", {})), event
        assert isinstance(shape.get("id"), str) and shape["id"], event
        usage = shape.get("usage")
        assert isinstance(usage, str) and usage and "\n" not in usage, event
    options = help_model.get("options", [])
    assert isinstance(options, list), event
    assert all(option.startswith("[") and "\n" not in option for option in options), event
    assert all(option not in shape["usage"] for option in options for shape in shapes), event
    if len(shapes) > 1:
        assert all(shape.get("about") for shape in shapes), event
    elif shapes:
        assert "about" not in shapes[0], event
    return help_model


def assert_rust_example_uses_help_model() -> None:
    help_proc = run_rust_example(("echo", "--help"))
    assert help_proc.returncode == 0, help_proc.stderr
    help_model = validate_help_model_event(json.loads(help_proc.stdout))
    assert [shape["id"] for shape in help_model["shapes"]] == ["echo"]
    assert help_model["shapes"][0]["usage"].startswith("agent-cli echo <MESSAGE>")

    version_proc = run_rust_example(("--version",))
    assert version_proc.returncode == 0, version_proc.stderr
    version = json.loads(version_proc.stdout)
    assert version["result"]["code"] == "version", version

    # Past the command path the spelling is the application's: this asks the
    # release command for version 1.2.0, not agent-cli for its own version.
    release_proc = run_rust_example(("release", "--version", "1.2.0"))
    assert release_proc.returncode == 0, release_proc.stderr
    release = json.loads(release_proc.stdout)
    assert release["result"] == {"code": "release", "version": "1.2.0"}, release

    conflict = run_rust_example(("ping", "--host", "example.com", "--dry-run"))
    assert conflict.returncode == 1, conflict
    assert not conflict.stdout, conflict.stdout
    error = json.loads(conflict.stderr)
    assert error["error"]["code"] == "cli_unknown_argument", error

    # A mistyped long argument may be positional data, even when it looks
    # like a well-formed option name.
    for operand in ("--sample-canary", "-- sample canary"):
        rejected = run_rust_example(("echo", operand))
        assert rejected.returncode == 1, rejected
        assert not rejected.stdout, rejected.stdout
        assert "canary" not in rejected.stderr, rejected.stderr
        error = json.loads(rejected.stderr)["error"]
        assert error["code"] == "cli_unknown_argument", error
        assert "agent-cli echo --help" in error["hint"], error


LINES = ("--input-format", "jsonl")
VALIDATE_EVENT = ("validate", "-", "--contract", "event", *LINES)
VALIDATE_STREAM = ("validate", "-", "--contract", "event-stream", *LINES)


def assert_afdata_validate() -> None:
    proc = run_afdata(VALIDATE_STREAM, '{"kind":"result","result":{"ok":true}}\n')
    assert proc.returncode == 0, (
        f"afdata validate failed: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
    )
    events = terminal_events(proc)
    assert len(events) == 1, f"afdata validate emitted unexpected events: {events!r}"
    assert events[0]["kind"] == "result", (
        f"afdata validate did not emit result: {events[0]!r}"
    )
    assert events[0]["result"] == {"code": "validation_passed", "source": "stdin"}


def assert_afdata_validate_retryable() -> None:
    # An error may leave the question open, or answer it with a boolean.
    for error in (
        {"code": "failed", "message": "Failed"},
        {"code": "failed", "message": "Failed", "retryable": True},
    ):
        event = json.dumps({"kind": "error", "error": error})
        proc = run_afdata(VALIDATE_EVENT, event)
        assert proc.returncode == 0, (
            f"valid error refused: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
        )
        assert terminal_events(proc)[0]["kind"] == "result", proc.stdout

    invalid = '{"kind":"error","error":{"code":"failed","message":"Failed","retryable":null}}\n'
    proc = run_afdata(VALIDATE_EVENT, invalid)
    assert proc.returncode == 1, "validate accepted a null retryable"
    events = terminal_events(proc)
    assert events[0]["kind"] == "error", f"validation error missing: {events!r}"
    assert events[0]["error"]["code"] == "validation_failed", events
    (finding,) = events[0]["error"]["violations"]
    assert set(finding) == {"rule_id", "pointer", "message"}, finding
    assert finding["pointer"] == "/0/error/retryable", finding


def assert_afdata_validate_stream_error() -> None:
    proc = run_afdata(VALIDATE_STREAM, '{"kind":"log","log":{"event":"startup"}}\n')
    assert proc.returncode != 0, (
        "afdata validate accepted a stream without terminal event"
    )
    events = terminal_events(proc)
    assert events[0]["kind"] == "error", (
        f"afdata validate stream error missing: {events!r}"
    )
    assert events[0]["error"]["code"] == "validation_failed", (
        f"wrong validation code: {events[0]!r}"
    )


def assert_afdata_lint_report() -> None:
    for payload, violations in (
        ({"build": "8165"}, []),
        ({"rows": "1,200", "timeout": 5, "tokens": ["sk"]}, []),
        ({"size_bytes": -1}, ["/size_bytes"]),
        ({"rows": "1,200", "size_bytes": "8 MB"}, ["/size_bytes"]),
    ):
        proc = run_afdata(("lint", "-"), json.dumps(payload))
        assert proc.returncode == int(bool(violations)), (proc.stdout, proc.stderr)
        assert not (proc.stdout if violations else proc.stderr)
        event = json.loads(proc.stderr if violations else proc.stdout)
        if not violations:
            assert event == {"kind": "result", "result": {"code": "lint_passed", "source": "stdin"}}
            continue
        assert event["kind"] == "error" and "trace" not in event, event
        report = event["error"]
        assert set(report) == {
            "code",
            "message",
            "hint",
            "retryable",
            "source",
            "violations",
        }
        assert report["code"] == "lint_failed" and report["retryable"] is False
        assert [item["pointer"] for item in report["violations"]] == violations, report
        assert all(
            set(item) == {"rule_id", "pointer", "message"} for item in report["violations"]
        )

    for args in (("lint", "--help"), ("--docs",)):
        help_text = run_afdata(args, "")
        assert help_text.returncode == 0
        assert "--schema-document" in help_text.stdout


def assert_afdata_lint_schema_secret() -> None:
    schema = '{"type":"object","properties":{"api_key_secret":{"type":"string","default":"sk-live"}}}\n'
    proc = run_afdata(("lint", "--schema-document", "-"), schema)
    assert proc.returncode != 0, "afdata lint accepted exposed secret default"
    events = terminal_events(proc)
    assert events[0]["kind"] == "error", f"afdata lint error missing: {events!r}"
    findings = events[0]["error"]["violations"]
    assert findings[0]["rule_id"] == "secret_schema_value_exposed", (
        f"wrong lint finding: {findings!r}"
    )
    # A null default/example is a valid absent/redacted secret literal, not an
    # exposed one.
    ok_schema = (
        '{"type":"object","properties":{"api_key_secret":'
        '{"type":"string","default":null,"examples":[null,"***"]}}}\n'
    )
    ok = run_afdata(("lint", "--schema-document", "-"), ok_schema)
    assert ok.returncode == 0, (
        f"afdata lint rejected a null secret schema default/examples: {ok.stdout!r}"
    )


def assert_afdata_lint_schema_literals() -> None:
    properties = {
        "build": {"type": "string", "const": "8165"},
        "seen_epoch_ns": {"type": "string", "example": "1707868800000000000"},
        "timeout": {"type": ["integer", "null"]},
        "api_key": {"type": "string"},
        "request_timeout": {"type": "object"},
        "timeout_ms": {"type": "integer"},
        "api_key_secret": {"type": "string", "const": "***", "enum": [None, "***"]},
    }
    proc = run_afdata(("lint", "--schema-document", "-"), json.dumps({"properties": properties}))
    assert proc.returncode == 0, proc.stderr
    result = terminal_events(proc)[0]["result"]
    assert result == {"code": "lint_passed", "source": "stdin"}, result
    for keyword, value, suffix in (
        ("const", "sk-live-123", ""),
        ("enum", ["sk-live-123"], "/0"),
    ):
        properties["api_key_secret"] = {"type": "string", keyword: value}
        proc = run_afdata(
            ("lint", "--schema-document", "-"), json.dumps({"properties": properties})
        )
        assert proc.returncode == 1
        finding = terminal_events(proc)[0]["error"]["violations"][0]
        assert finding["rule_id"] == "secret_schema_value_exposed"
        assert finding["pointer"] == f"/properties/api_key_secret/{keyword}{suffix}"

    literals = {
        "retry_ms": {"default": "slow", "enum": [0, "never"]},
        "seen_rfc3339": {"example": "yesterday"},
        "choice_secret": {
            "anyOf": [{"const": "fictional-canary"}, {"enum": [None, "***"]}]
        },
    }
    proc = run_afdata(
        ("lint", "--schema-document", "-"),
        json.dumps({"properties": literals}),
    )
    assert proc.returncode == 1, proc
    assert "fictional-canary" not in proc.stdout + proc.stderr
    findings = terminal_events(proc)[0]["error"]["violations"]
    assert {(item["rule_id"], item["pointer"]) for item in findings} == {
        ("suffix_type_mismatch", "/properties/retry_ms/default"),
        ("suffix_type_mismatch", "/properties/retry_ms/enum/1"),
        ("suffix_type_mismatch", "/properties/seen_rfc3339/example"),
        ("secret_schema_value_exposed", "/properties/choice_secret/anyOf/0/const"),
    }, findings

    secret_object = {
        "properties": {
            "choice_secret": {"const": {"fictional-canary_url": "not a URL"}}
        }
    }
    proc = run_afdata(("lint", "--schema-document", "-"), json.dumps(secret_object))
    assert proc.returncode == 1, proc
    assert "fictional-canary" not in proc.stdout + proc.stderr
    findings = terminal_events(proc)[0]["error"]["violations"]
    assert [item["pointer"] for item in findings] == [
        "/properties/choice_secret/const"
    ], findings


def assert_afdata_lint_schema_suffix_types() -> None:
    schema = {
        "type": "object",
        "properties": {
            "duration_ms": {"type": ["integer", "null"], "minimum": 0},
            "callback_url": {"type": "string"},
            "created_rfc3339": {"type": "string"},
            "nested": {
                "type": "object",
                "properties": {
                    "payload_bytes": {"type": "integer", "minimum": 0},
                },
            },
        },
    }
    proc = run_afdata(("lint", "--schema-document", "-"), json.dumps(schema) + "\n")
    assert proc.returncode == 0, (
        "afdata lint treated JSON Schema descriptors as runtime values: "
        f"{proc.stdout!r} {proc.stderr!r}"
    )

    schema["properties"]["duration_ms"] = {"type": "string"}
    invalid = run_afdata(("lint", "--schema-document", "-"), json.dumps(schema) + "\n")
    assert invalid.returncode != 0, (
        "afdata lint accepted an incompatible schema suffix type"
    )
    findings = terminal_events(invalid)[0]["error"]["violations"]
    assert findings[0]["rule_id"] == "suffix_type_mismatch", findings

    # A `properties` object whose values are not schemas (an object or a
    # boolean) is runtime data using `properties` as a field name, so its
    # values keep the ordinary runtime suffix check.
    data = run_afdata(("lint", "-"), '{"properties":{"timeout_ms":"5000"}}\n')
    assert data.returncode != 0, (
        "afdata lint skipped runtime data under a `properties` field"
    )
    findings = terminal_events(data)[0]["error"]["violations"]
    assert findings[0]["rule_id"] == "suffix_type_mismatch", findings
    assert findings[0]["pointer"] == "/properties/timeout_ms", findings


def assert_afdata_lint_bcp47() -> None:
    proc = run_afdata(("lint", "-"), '{"language_bcp47":"zh_CN"}\n')
    assert proc.returncode != 0, "afdata lint accepted malformed BCP 47 tag"
    events = terminal_events(proc)
    assert events[0]["kind"] == "error", f"afdata lint error missing: {events!r}"
    findings = events[0]["error"]["violations"]
    assert findings[0]["rule_id"] == "suffix_type_mismatch", (
        f"wrong lint finding: {findings!r}"
    )
    ok = run_afdata(("lint", "-"), '{"language_bcp47":"zh-CN"}\n')
    assert ok.returncode == 0, f"afdata lint rejected valid BCP 47 tag: {ok.stdout!r}"


def assert_afdata_lint_strict_strings() -> None:
    for payload in (
        '{"timezone_utc_offset":"Asia/Shanghai"}\n',
        '{"market_open_rfc3339_time":"09:30:00Z"}\n',
        '{"invoice_due_rfc3339_date":"2026-13-01"}\n',
        # RFC 3339 date-time with no offset — the offset is mandatory.
        '{"expires_rfc3339":"2026-02-14T10:30:00"}\n',
        # Space separator instead of T.
        '{"expires_rfc3339":"2026-02-14 10:30:00Z"}\n',
    ):
        proc = run_afdata(("lint", "-"), payload)
        assert proc.returncode != 0, (
            f"afdata lint accepted malformed strict string: {payload!r}"
        )
        events = terminal_events(proc)
        findings = events[0]["error"]["violations"]
        assert findings[0]["rule_id"] == "suffix_type_mismatch", (
            f"wrong lint finding: {findings!r}"
        )
    ok = run_afdata(
        ("lint", "-"),
        '{"timezone_utc_offset":"+08:00","market_open_rfc3339_time":"09:30:00","invoice_due_rfc3339_date":"2026-06-13","expires_rfc3339":"2026-02-14T10:30:00.5+08:00"}\n',
    )
    assert ok.returncode == 0, (
        f"afdata lint rejected valid strict strings: {ok.stdout!r}"
    )


def assert_afdata_lint_numeric_and_url() -> None:
    for payload in (
        # Durations must be numeric, not unit-in-value strings.
        '{"timeout_s":"30"}\n',
        '{"retry_after_ms":"100ms"}\n',
        # Currency amounts must be integers, and a string one must be canonical.
        '{"price_usd_cents":12.5}\n',
        '{"fee_jpy":"1,500"}\n',
        # A _url must be a single URL: no internal whitespace, no bare credentials.
        '{"callback_url":"https://example.com/a b"}\n',
        '{"db_url":"user:pass@host:5432/db"}\n',
    ):
        proc = run_afdata(("lint", "-"), payload)
        assert proc.returncode != 0, (
            f"afdata lint accepted malformed numeric/url field: {payload!r}"
        )
        events = terminal_events(proc)
        findings = events[0]["error"]["violations"]
        assert findings[0]["rule_id"] == "suffix_type_mismatch", (
            f"wrong lint finding: {findings!r}"
        )
    ok = run_afdata(
        ("lint", "-"),
        '{"timeout_s":30,"retry_after_ms":100,"price_usd_cents":1250,"fee_jpy":100,"callback_url":"https://example.com/cb?page=2","final_url":"/relative/path"}\n',
    )
    assert ok.returncode == 0, (
        f"afdata lint rejected valid numeric/url fields: {ok.stdout!r}"
    )


def assert_afdata_lint_null_suffix_exempt() -> None:
    # `null` means the field is absent/unset, so every suffix-typed family
    # must accept it with zero findings — one field per family.
    payload = {
        "cached_epoch_s": None,
        "created_at_epoch_ms": None,
        "created_epoch_ns": None,
        "payload_bytes": None,
        "withdrawn_sats": None,
        "balance_msats": None,
        "cpu_percent": None,
        "dns_ttl_s": None,
        "latency_ms": None,
        "session_timeout_minutes": None,
        "price_usd_cents": None,
        "deposit_eur_cents": None,
        "cost_usd_micro": None,
        "fee_jpy": None,
        "expires_rfc3339": None,
        "invoice_due_rfc3339_date": None,
        "market_open_rfc3339_time": None,
        "timezone_utc_offset": None,
        "callback_url": None,
        "language_bcp47": None,
        "api_key_secret": None,
    }
    proc = run_afdata(("lint", "-"), json.dumps(payload) + "\n")
    assert proc.returncode == 0, (
        f"afdata lint rejected null suffix-typed fields: {proc.stdout!r} {proc.stderr!r}"
    )
    events = terminal_events(proc)
    assert events[0]["kind"] == "result", (
        f"afdata lint did not pass null suffix-typed fields: {events!r}"
    )
    assert events[0]["result"] == {"code": "lint_passed", "source": "stdin"}, (
        f"unexpected findings for null fields: {events[0]!r}"
    )


def assert_afdata_lint_null_suffix_exempt_nested() -> None:
    # The same exemption applies at any nesting depth: inside an object and
    # inside array elements.
    payload = {
        "meta": {"cached_epoch_s": None, "callback_url": None},
        "items": [
            {"withdrawn_sats": None, "language_bcp47": None},
            {"price_usd_cents": None, "api_key_secret": None},
        ],
    }
    proc = run_afdata(("lint", "-"), json.dumps(payload) + "\n")
    assert proc.returncode == 0, (
        f"afdata lint rejected nested null suffix-typed fields: {proc.stdout!r} {proc.stderr!r}"
    )
    events = terminal_events(proc)
    assert events[0]["kind"] == "result", (
        f"afdata lint did not pass nested null suffix-typed fields: {events!r}"
    )
    assert events[0]["result"] == {"code": "lint_passed", "source": "stdin"}, (
        f"unexpected findings for nested null fields: {events[0]!r}"
    )


def assert_afdata_lint_suffix_type_regressions() -> None:
    # Present-but-wrong-type values must still fail — the null exemption must
    # not have loosened the type checks for actual values.
    for payload in (
        '{"count_epoch_s":"abc"}\n',
        '{"size_bytes":-1}\n',
        # Not the canonical spelling of an integer.
        '{"x_epoch_ns":"007"}\n',
        # A measurement has no string spelling.
        '{"timeout_ms":"5000"}\n',
        '{"when_rfc3339":"not-a-date"}\n',
    ):
        proc = run_afdata(("lint", "-"), payload)
        assert proc.returncode != 0, (
            f"afdata lint accepted an invalid present value: {payload!r}"
        )
        events = terminal_events(proc)
        findings = events[0]["error"]["violations"]
        assert findings[0]["rule_id"] == "suffix_type_mismatch", (
            f"wrong lint finding: {findings!r}"
        )
    # Valid present values must still pass.
    ok = run_afdata(
        ("lint", "-"),
        '{"cached_epoch_s":1707868800,"id_epoch_ns":"1707868800000000000",'
        '"since_boot_epoch_ns":123,"size_bytes":"18446744073709551615"}\n',
    )
    assert ok.returncode == 0, (
        f"afdata lint rejected valid present suffix-typed values: {ok.stdout!r}"
    )

    # Naming suffixes are ASCII case-insensitive. Uppercase spellings must
    # enforce the same contracts as their lowercase equivalents.
    uppercase_bad = run_afdata(
        ("lint", "-"),
        '{"CACHED_EPOCH_S":"abc","SIZE_BYTES":-1,"CALLBACK_URL":7}\n',
    )
    assert uppercase_bad.returncode != 0, (
        f"afdata lint accepted invalid uppercase suffix-typed fields: "
        f"{uppercase_bad.stdout!r}"
    )
    uppercase_findings = terminal_events(uppercase_bad)[0]["error"]["violations"]
    assert len(uppercase_findings) == 3, uppercase_findings
    assert all(
        finding["rule_id"] == "suffix_type_mismatch" for finding in uppercase_findings
    ), uppercase_findings

    uppercase_ok = run_afdata(
        ("lint", "-"),
        '{"CACHED_EPOCH_S":1707868800,"CALLBACK_URL":"https://example.com"}\n',
    )
    assert uppercase_ok.returncode == 0, (
        f"afdata lint rejected valid uppercase suffix-typed fields: "
        f"{uppercase_ok.stdout!r}"
    )


def assert_afdata_lint_suffix_arrays() -> None:
    ok_proc = run_afdata(
        ("lint", "-"),
        '{"retry_delays_ms":[100,2500],"seen_epoch_ms":[1700000000000],"sizes_bytes":[1024],"accepted_bcp47":["zh-CN","en"],"seen_rfc3339":["2026-01-01T00:00:00Z"],"range_ms":[100,null],"empty_ms":[]}\n',
    )
    assert ok_proc.returncode == 0, (
        f"afdata lint rejected valid suffix arrays: {ok_proc.stdout!r}"
    )

    # A plain collection name carries no element contract, so nested arrays
    # under it are data, not a suffix violation.
    unsuffixed_proc = run_afdata(
        ("lint", "-"),
        '{"rows":[["a","b"]],"edits":[["first","/form/name","submitted"]]}\n',
    )
    assert unsuffixed_proc.returncode == 0, (
        f"afdata lint rejected nested arrays under unsuffixed keys: {unsuffixed_proc.stdout!r}"
    )

    bad_cases = [
        ('{"retry_delays_ms":[100,"2500"]}\n', "/retry_delays_ms/1"),
        ('{"seen_epoch_ms":[1.5]}\n', "/seen_epoch_ms/0"),
        ('{"accepted_bcp47":["zh_CN"]}\n', "/accepted_bcp47/0"),
        ('{"retry_delays_ms":[[100]]}\n', "/retry_delays_ms/0"),
        ('{"latency_ms":{"p50":1}}\n', "/latency_ms"),
    ]
    for payload, expected_pointer in bad_cases:
        proc = run_afdata(("lint", "-"), payload)
        assert proc.returncode != 0, (
            f"expected lint failure for {payload!r}: {proc.stdout!r}"
        )
        findings = terminal_events(proc)[0]["error"]["violations"]
        assert len(findings) == 1, findings
        assert findings[0]["rule_id"] == "suffix_type_mismatch", findings
        assert findings[0]["pointer"] == expected_pointer, findings

    schema_ok = run_afdata(
        ("lint", "--schema-document", "-"),
        '{"properties":{"retry_delays_ms":{"type":"array","items":{"type":"integer"}}}}\n',
    )
    assert schema_ok.returncode == 0, schema_ok.stdout

    schema_bad = run_afdata(
        ("lint", "--schema-document", "-"),
        '{"properties":{"retry_delays_ms":{"type":"array","items":{"type":"string"}}}}\n',
    )
    assert schema_bad.returncode != 0, schema_bad.stdout

    schema_no_items = run_afdata(
        ("lint", "--schema-document", "-"),
        '{"properties":{"retry_delays_ms":{"type":"array"}}}\n',
    )
    assert schema_no_items.returncode == 0, schema_no_items.stdout

    schema_url_array = run_afdata(
        ("lint", "--schema-document", "-"),
        '{"properties":{"relay_url":{"type":"array","items":{"type":"string"}}}}\n',
    )
    assert schema_url_array.returncode == 0, schema_url_array.stdout

    plain_render = run_afdata(
        ("render", "--output", "plain", "-"),
        '{"retry_delays_ms":[100,2500]}\n',
    )
    assert plain_render.returncode == 0, plain_render.stderr
    assert plain_render.stdout.strip() == "retry_delays_ms=[100,2500]", (
        plain_render.stdout
    )


def assert_afdata_lint_text_formats() -> None:
    dotenv_ok = run_afdata(
        ("lint", "--input-format", "dotenv", "-"),
        (
            "CACHE_TTL_S=3600\n"
            "TOKEN_VALIDITY_HOURS=24\n"
            "SIZE_BYTES=1024\n"
            "CPU_PERCENT=99.5\n"
            "SEEN_EPOCH_MS=1700000000000\n"
            "EMPTY_MS=\n"
        ),
    )
    assert dotenv_ok.returncode == 0, dotenv_ok.stdout

    dotenv_bad_text = run_afdata(
        ("lint", "--input-format", "dotenv", "-"),
        "TIMEOUT_MS=5s\n",
    )
    assert dotenv_bad_text.returncode != 0, dotenv_bad_text.stdout
    findings = terminal_events(dotenv_bad_text)[0]["error"]["violations"]
    assert len(findings) == 1, findings
    assert findings[0]["rule_id"] == "suffix_type_mismatch", findings
    assert findings[0]["pointer"] == "/TIMEOUT_MS", findings

    for payload in ("SIZE_BYTES=-1\n", "SEEN_EPOCH_MS=1.5\n"):
        proc = run_afdata(("lint", "--input-format", "dotenv", "-"), payload)
        assert proc.returncode != 0, (
            f"expected lint failure for {payload!r}: {proc.stdout!r}"
        )

    ini_ok = run_afdata(
        ("lint", "--input-format", "ini", "-"),
        "[s]\ntimeout_ms=5000\n",
    )
    assert ini_ok.returncode == 0, ini_ok.stdout

    ini_bad = run_afdata(
        ("lint", "--input-format", "ini", "-"),
        "[s]\ntimeout_ms=fast\n",
    )
    assert ini_bad.returncode != 0, ini_bad.stdout
    ini_findings = terminal_events(ini_bad)[0]["error"]["violations"]
    assert len(ini_findings) == 1, ini_findings
    assert ini_findings[0]["rule_id"] == "suffix_type_mismatch", ini_findings
    assert ini_findings[0]["pointer"] == "/s/timeout_ms", ini_findings

    json_bad = run_afdata(("lint", "-"), '{"timeout_ms":"5000"}\n')
    assert json_bad.returncode != 0, json_bad.stdout


def assert_afdata_cli_capabilities() -> None:
    ver = run_afdata(("--version", "--output", "json"), "")
    assert ver.returncode == 0, f"afdata --version --output json failed: {ver.stderr!r}"
    payload = json.loads(ver.stdout)
    assert payload["result"]["version"], f"no version in {ver.stdout!r}"

    default_help = run_afdata(("--help",), "")
    assert default_help.returncode == 0, (
        f"afdata --help failed: {default_help.stderr!r}"
    )
    help_event = json.loads(default_help.stdout)
    help_model = validate_help_model_event(help_event)
    assert help_model["command_path"] == "afdata", help_model
    assert "arguments" not in help_model, help_model
    assert len(default_help.stdout.encode()) < 2000, (
        f"root discovery help is too large: {len(default_help.stdout.encode())} bytes"
    )
    validated_help = run_afdata(
        VALIDATE_EVENT,
        default_help.stdout,
    )
    assert validated_help.returncode == 0, (
        f"default help is not a protocol event: {validated_help.stderr!r}"
    )
    plain = run_afdata(("--help", "--output", "plain"), "")
    assert plain.returncode == 0, (
        f"afdata --help --output plain failed: {plain.stderr!r}"
    )
    assert "more:" in plain.stdout, plain.stdout[:160]

    recursive_json = run_afdata(("--help", "--recursive"), "")
    assert recursive_json.returncode == 1, "--recursive must not survive help-v4"
    assert json.loads(recursive_json.stderr)["error"]["code"] == "cli_unknown_argument"

    md = run_afdata(("--help", "--output", "markdown"), "")
    assert md.returncode == 1, "help-v4 must not retain Markdown export"
    assert json.loads(md.stderr)["error"]["code"] == "cli_invalid_argument_value"

    scoped = run_afdata(("set", "--help"), "")
    assert scoped.returncode == 0, f"afdata set --help failed: {scoped.stderr!r}"
    scoped_help = validate_help_model_event(json.loads(scoped.stdout))
    assert scoped_help["command_path"] == "afdata set", scoped_help
    # One shape: every spelling of the one value is a choice inside it.
    (shape,) = scoped_help["shapes"]
    assert shape["id"] == "set", shape
    for flag in (
        "--text",
        "--json",
        "--text-file",
        "--json-file",
        "--text-fd",
        "--json-fd",
        "--text-env",
        "--json-env",
        "--text-prompt",
        "--replace",
        "--id-at",
        "--id-field",
        "--output <json|yaml|plain>",
    ):
        assert flag in shape["usage"], (flag, shape)
    assert "[--id-at <PATH> --id-field <FIELD>]..." in shape["usage"], shape
    for source in ("--from", "--from-document"):
        assert f"{source} <FILE> --at <PATH>" in shape["usage"], shape
    assert "[--at " not in shape["usage"], shape
    assert "--value-type" not in scoped.stdout, scoped_help
    assert "--secret-from" not in scoped.stdout, scoped_help

    docs = run_afdata(("--docs",), "")
    assert docs.returncode == 0, docs.stderr
    set_docs = docs.stdout.split("### `afdata set`\n", 1)[1].split("\n### ", 1)[0]
    assert "`--text-prompt`" in set_docs, set_docs
    # One complete answer stays small enough to read in one round trip.
    assert len(scoped.stdout.encode()) < 4096, (
        f"set help is too large: {len(scoped.stdout.encode())} bytes"
    )
    assert scoped_help["defaults"]["--max-input-bytes"] == 16777216
    catalog = run_afdata(("query","--help"), "")
    assert catalog.returncode == 0, catalog
    model = validate_help_model_event(json.loads(catalog.stdout))
    assert len(catalog.stdout.encode()) < 7168, len(catalog.stdout.encode())
    assert "[--output-file <FILE>]" in model["options"], model
    assert "--require-column" not in " ".join(model["options"])
    for shape in model["shapes"]:
        table = shape["id"].startswith("query-document")
        assert ("--require-column" in shape["usage"]) == table, shape
    text = run_afdata(("query","--help", "--output", "plain"), "")
    assert text.returncode == 0, text
    assert text.stdout.count("--max-input-bytes") == 1, text
    assert "[--max-input-bytes=16777216]" in text.stdout, text
    copy = run_afdata(("file", "copy", "--help"), "")
    copy_help = validate_help_model_event(json.loads(copy.stdout))
    limit = "--max-input-bytes"
    assert limit not in copy_help["defaults"]
    assert limit not in copy.stdout
    stage = run_afdata(("file","stage","--help"),"")
    assert limit in stage.stdout

    # Both generations can appear in a stream of help from installed tools.
    legacy = json.loads(default_help.stdout)
    legacy["result"]["help"]["$schema"] = model["$schema"].replace("help-v4", "help-v3")
    validate = ("validate", "-", "--contract", "cli-help", *LINES)
    mixed = run_afdata(validate, json.dumps(legacy) + "\n" + catalog.stdout)
    assert mixed.returncode == 0, mixed
    legacy["result"]["help"]["options"] = model["options"]
    assert run_afdata(validate, json.dumps(legacy) + "\n").returncode != 0

    combination_help = run_afdata(("set", "--help-combination", "set"), "")
    assert combination_help.returncode == 1, "the second help level must not survive"
    assert (
        json.loads(combination_help.stderr)["error"]["code"] == "cli_unknown_argument"
    ), combination_help.stderr

    missing = run_afdata((), "")
    assert missing.returncode == 1, (
        f"afdata without a command returned {missing.returncode}"
    )
    assert not missing.stdout, (
        f"split output leaked an error to stdout: {missing.stdout!r}"
    )
    missing_event = json.loads(missing.stderr)
    assert missing_event["error"]["code"] == "cli_unregistered_combination", (
        missing_event
    )
    assert "`afdata --help`" in missing_event["error"]["hint"], missing_event
    assert len(missing.stderr.encode()) < 512, (
        f"missing-command error embedded eager help: {len(missing.stderr.encode())} bytes"
    )

    # `-h`/`-V` are deliberately unsupported: AFDATA spells both out in full, and
    # Short aliases are deliberately unsupported by the registered grammar.
    for short_flag in ("-h", "-V"):
        short = run_afdata((short_flag,), "")
        assert short.returncode == 1, (
            f"afdata {short_flag} returned {short.returncode}, expected a structured error"
        )
        assert not short.stdout, (
            f"split output leaked an error to stdout: {short.stdout!r}"
        )
        short_event = json.loads(short.stderr)
        assert short_event["error"]["code"] == "cli_unknown_argument", short_event
        assert "--help" in short_event["error"]["hint"], short_event
    scoped_short = run_afdata(("get", "-h"), "")
    assert scoped_short.returncode == 1, (
        f"afdata get -h returned {scoped_short.returncode}, expected a structured error"
    )

    pseudo = run_afdata(("help",), "")
    assert pseudo.returncode == 1, (
        f"afdata help pseudo-command returned {pseudo.returncode}"
    )
    assert not pseudo.stdout, (
        f"split output leaked an error to stdout: {pseudo.stdout!r}"
    )
    pseudo_event = json.loads(pseudo.stderr)
    assert pseudo_event["error"]["code"] == "cli_unknown_command", pseudo_event

    conflict = run_afdata(
        ("set", "data.json", "/key", "visible", "--text-env", "VALUE_SECRET"),
        "",
    )
    assert conflict.returncode == 1
    assert not conflict.stdout
    assert "VALUE_SECRET" not in conflict.stderr
    assert (
        json.loads(conflict.stderr)["error"]["code"] == "cli_unregistered_combination"
    )

    raw_conflict = run_afdata(("read","--raw","--to","text", "data.json", "/key", "--output", "json"), "")
    assert raw_conflict.returncode == 1
    assert (
        json.loads(raw_conflict.stderr)["error"]["code"]
        == "cli_unregistered_combination"
    )

    # A value the registry accepted but the command cannot use is still an
    # invalid argument value. `cli-spec-v3` has no "non-empty string" type, so
    # this one is decided a layer later — but a caller branches on `error.code`,
    # and the layer that noticed is not something it should have to know. The
    # generic `cli_error` stays available to CLIs with no registry to name a
    # rule; a registry-compiled one must never fall back to it.
    for argv in (
        ("emit", "log", "info", ""),
        ("emit", "error", "", "boom"),
        ("emit", "error", "code", "boom", "--hint", ""),
    ):
        empty = run_afdata(argv, "")
        assert empty.returncode == 1, f"{argv} returned {empty.returncode}"
        assert not empty.stdout, (
            f"split output leaked an error to stdout: {empty.stdout!r}"
        )
        empty_event = json.loads(empty.stderr)
        assert empty_event["error"]["code"] == "cli_invalid_argument_value", empty_event
        assert "--help" in empty_event["error"]["hint"], empty_event


def assert_afdata_emit_result_carries_the_value() -> None:
    for args, expected in (
        (("emit", "result", ""), ""),
        (("emit", "result", "done"), "done"),
        (("emit", "result", "--json", "null"), None),
        (("emit", "result", "--json", "[1]"), [1]),
    ):
        proc = run_afdata(args, "")
        assert proc.returncode == 0, proc
        assert json.loads(proc.stdout)["result"] == expected, proc.stdout


def assert_afdata_values_reach_only_their_own_channels() -> None:
    """Item pairing, literal text, and identity selection through real argv."""
    # Command substitution would silently trim the final newline. Compare in the document.
    doc = json.dumps({"key": "value\n"})
    raw = run_afdata(("read","--raw","--to","text", "-", "/key", "--require-type", "string"), doc)
    assert raw.returncode == 0 and raw.stdout == "value\n", raw
    for value, code in (("value", 1), ("value\n", 0)):
        result = run_afdata(("bool","equals","--raw","-","/key","--equals-text",value), doc)
        assert result.returncode == 0 and result.stdout == ("false" if code else "true") and not result.stderr, result

    built = run_afdata(
        ("object","--raw", "--field", "a=b", "--text=--", "--field", "n", "--json", "-1"), ""
    )
    assert built.returncode == 0, built.stderr
    assert json.loads(built.stdout) == {"a=b": "--", "n": -1}

    unpaired = run_afdata(("object","--raw", "--field", "a", "--field", "b", "x"), "")
    assert unpaired.returncode == 1 and not unpaired.stdout, unpaired

    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "sample.json"
        path.write_text('{"rows":[{"id":"01","port":80}],"server":null}')
        before = path.read_bytes()
        for args, hint in (
            (("set", str(path), "/new", "x", "--create-key", "--require-existing"), "--create-key"),
            (("set", str(path), "/new", "--from-document", str(path)), "--at"),
            (("set", str(path), "/rows/01/port", "x", "--id-at", "/rows"), "--id-field"),
            (("edit", str(path), "--expect", "/server", "--equals-json", "null"), "--replace-at"),
            (("edit", str(path), "--replace-at", "/server", "--text", "x",
              "--require-source-type", "null"), "--require-source-type"),
        ):
            refused = run_afdata(args, "")
            assert refused.returncode == 1 and not refused.stdout, refused
            assert hint in json.loads(refused.stderr)["error"]["hint"] + json.loads(refused.stderr)["error"]["message"], refused
            assert path.read_bytes() == before, args
        identity = ("--id-at", "/rows", "--id-field", "id")
        found = run_afdata(("read","--raw","--to","text", str(path), "/rows/01/port", *identity), "")
        assert found.stdout == "80", found
        refused = run_afdata(
            ("read","--raw", str(path), "/server/port", "--default-json", "1"), ""
        )
        assert refused.returncode == 1 and not refused.stdout, refused
        names = run_afdata(
            ("query","--raw",str(path),"--within","/rows","--select","/port","--to","lines"), ""
        )
        assert names.stdout == "80\n", names
        replaced = run_afdata(("set", str(path), "/rows", "none"), "")
        assert replaced.returncode == 1 and not replaced.stdout, replaced
        unchanged = run_afdata(("unset", str(path), "/absent"), "")
        assert json.loads(unchanged.stdout)["result"]["changed"] is False


def assert_afdata_data_tasks() -> None:
    """Check the outcomes promised in the Unix task guide, including refused writes."""
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)

        def call(*args: str, status: int = 0, stdin: str = "") -> str:
            result = run_program(program("afdata", "--bin", "afdata"), args, stdin=stdin, cwd=root)
            assert result.returncode == status, (args, result)
            return result.stdout

        (root / "config.json").write_bytes(b'{"server":{"port":443},"tag":"red\\n"}')
        assert json.loads(call("read","--raw", "config.json", "/server/port")) == 443
        call("assert", "equals", "config.json", "/tag", "--equals-text=red", status=1)
        call("assert", "equals", "config.json", "/tag", "--equals-text=red\n")
        (root / "items.json").write_bytes(
            b'[{"id":"b","ok":true},{"id":"x","ok":false},{"id":"a","ok":true},{"id":"b","ok":true}]'
        )
        ids = call("query","--raw","--input-format","json", "items.json", "--where", "/ok", "--equals-json", "true",
                   "--select", "/id", "--unique", "--sort")
        assert json.loads(ids) == ["a", "b"]
        assert call("count","--raw", "-", stdin=ids) == "2"
        config = root / "config.yaml"
        source = b"# header\r\nserver:\r\n  port: 80  # public\r\n"
        config.write_bytes(source)
        call("set", "config.yaml", "/server/port", "--require-type", "integer", "--json", "443")
        changed = source.replace(b"80", b"443")
        assert config.read_bytes() == changed
        call("set", "config.yaml", "/server/port", "--expect","/server/port","--equals-json","80", "--json", "8080", status=1)
        assert config.read_bytes() == changed

        (root / "data.csv").write_bytes(b'name,code\r\n"two,\nlines",001\r\n"red",002')
        names = call("query","--raw","--input-format","csv", "data.csv", "--select", "/name")
        assert json.loads(names) == ["two,\nlines", "red"]
        (root / "data.tsv").write_bytes(b'type\tname\nbook\t"a\tb"\nfilm\tc\n')
        selected = call("query","--raw","--input-format","tsv", "data.tsv", "--where", "/type",
                        "--equals-text=book", "--select", "/name")
        assert json.loads(selected) == ["a\tb"]

        (root / "log.txt").write_bytes(b"unready\r\nReady\nready")
        call("assert","contains", "log.txt", "--text=ready")
        hits = json.loads(call("text", "find", "log.txt", "--text=ready"))["result"]
        assert (hits["match_count"], hits["start_lines"]) == (2, [1, 3])
        lines = call("text","lines","--raw","--to","json", "log.txt", "--contains=ready")
        assert json.loads(lines) == ["unready", "ready"]
        assert call("query","--raw","-","--to","lines", stdin=lines) == "unready\nready\n"
        empty = call("text","lines","--raw","--to","json", "log.txt", "--contains=missing")
        assert call("query","--raw","-","--to","lines", stdin=empty) == ""
        call("assert","contains", "log.txt", "--text=missing", status=1)
        note = root / "notes.txt"
        note.write_bytes(b"draft\r\ndraft")
        replace = ("text", "replace", "notes.txt", "--old=draft", "--new=final")
        call(*replace, status=1)
        assert note.read_bytes() == b"draft\r\ndraft"
        call(*replace, "--count", "2")
        assert note.read_bytes() == b"final\r\nfinal"

        (root / "src/lib").mkdir(parents=True)
        (root / "src/lib/a.rs").write_bytes(b"\0data\xff")
        (root / "src/.hidden.rs").write_bytes(b"")
        (root / "src/lib/b.txt").write_bytes(b"skip")
        paths = call("file","list","--raw", "src", "--recursive", "--suffix", ".rs", "--relative")
        assert json.loads(paths) == [".hidden.rs", "lib/a.rs"]
        (root / "stage/lib").mkdir(parents=True)
        call("file","stage","--directory", "src", "--recursive", "--suffix", ".rs",
             "--destination", "stage", "--preserve-tree")
        assert (root / "stage/.hidden.rs").read_bytes() == b""
        assert (root / "stage/lib/a.rs").read_bytes() == b"\0data\xff"
        assert not (root / "stage/lib/b.txt").exists()
        call("file", "copy", "src", "stage/tree")
        assert (root / "stage/tree/lib/b.txt").read_bytes() == b"skip"
        copy = ("file", "copy", "src/lib/a.rs", "stage/copy.rs", "--verify-content")
        call(*copy)
        (root / "src/lib/a.rs").write_bytes(b"other")
        call(*copy, status=1)
        assert (root / "stage/copy.rs").read_bytes() == b"\0data\xff"


def assert_afdata_composed_tasks() -> None:
    """Test byte boundaries, typed equality, context and publication on success only."""
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        exe = program("afdata", "--bin", "afdata")

        def run(*args: str, stdin: bytes = b"", status: int = 0) -> bytes:
            p = subprocess.run([exe, *args], cwd=root, input=stdin, capture_output=True, timeout=15)
            assert p.returncode == status, (args, p)
            if status:
                assert not p.stdout and b"SECRET-CANARY" not in p.stderr, p
            return p.stdout

        table = root / "data.tsv"
        unchanged = b'\xef\xbb\xbfsku\tname\r\nx\tabc\r\n-a/~\t"old"\r\nx\tdef'
        table.write_bytes(unchanged)
        edit = ("edit", "data.tsv", "--where", "/sku", "--equals-text=-a/~")
        run(*edit, "--set", "/name", "--text", "new", "--expect", "/sku", "--equals-text", "wrong", status=1)
        assert table.read_bytes() == unchanged
        run(*edit, "--set", "/name", "--text", "new")
        updated = unchanged.replace(b'"old"', b'"new"')
        assert table.read_bytes() == updated
        for key in ("x", "absent"):
            run("edit", "data.tsv", "--where", "/sku", "--equals-text", key, "--set", "/name", "new", status=1)
            run("edit", "data.tsv", "--where", "/sku", "--equals-text", key, "--set", "/name", "--text", "no", status=1)
            assert table.read_bytes() == updated
        doc = root / "rows.json"
        doc.write_bytes(b'{"rows":[{"key":1,"a":false},{"key":2,"a":true}]}')
        run("edit", "rows.json", "--within", "/rows", "--where", "/key", "--equals-json", "1.0",
            "--set", "/key", "--json", "3", "--unset", "/a")
        assert json.loads(doc.read_bytes())["rows"] == [{"key": 3}, {"key": 2, "a": True}]
        secret = b'[{"api_secret":"SECRET-CANARY","ok":true}]'
        doc.write_bytes(secret)
        run("edit", "rows.json", "--where", "/api_secret", "--equals-text=x", "--unset", "/ok", status=1)
        assert doc.read_bytes() == secret

        summary = ("summarize","--raw","--input-format","csv", "-", "--group-by", "/team", "--number", "/n")
        result = run(*summary, stdin=b"team,n\nB,0.1\nA,-1\nB,0.2\n")
        assert json.loads(result) == [
            dict(group="B", count=2, min=0.1, max=0.2, sum=0.3, mean=0.15),
            dict(group="A", count=1, min=-1, max=-1, sum=-1, mean=-1)]
        totals = ("summarize","--raw","--input-format","json", "-", "--number", "")
        assert b'"sum":9007199254740993.0000000000000001' in run(
            *totals, stdin=b"[9007199254740993,1e-16]")
        assert json.loads(run(*totals, stdin=b"[]")) == [dict(count=0, sum=0, mean=None, min=None, max=None)]
        for data, mean in [(b"[2,3]", 2), (b"[-3,-4]", -4), (b"[1e3,-1]", 500)]:
            assert json.loads(run(*totals, "--scale", "0", stdin=data))[0]["mean"] == mean
        for data in (b"[true]", b"[1e999999]", b'["NaN"]', b"[1,null]"):
            run(*totals, stdin=data, status=1)
        run("summarize","--raw","--input-format","json", "-", "--group-by", "/api_secret", stdin=secret, status=1)
        grouped = run("summarize","--raw","--input-format","json", "-", "--group-by", "", stdin=b'[1,"1",1.0,true]')
        assert json.loads(grouped) == [dict(group=1, count=2), dict(group="1", count=1), dict(group=True, count=1)]
        out = root / "out"
        out.write_bytes(b"prior")
        run(*summary[0:1],*summary[2:], "--replace","--output-file", "out", stdin=b"team,n\nB,1\nB,no\n", status=1)
        assert out.read_bytes() == b"prior"
        publish = ("--output-file","out")
        for verb in ("query", "summarize"):
            run(verb,"-", *publish, stdin=b"[1]", status=1)
        run("file","list",".", "--suffix", ".tsv", *publish, status=1)
        run("read","-","--output-file","out", stdin=b"[]", status=1)
        run("shell","exec", *publish, "--", sys.executable, "-c", "print(42)", status=1)
        assert out.read_bytes() == b"prior"
        run("query","-","--output-file","new", stdin=b"[1]")
        assert json.loads((root / "new").read_bytes()) == [1]

        (root / "base.yaml").write_text("nested:\n  left: 1\n  right: 2\nlist: [a]\n", encoding="utf-8")
        merge = ("merge","--raw", "base.yaml", "-")
        extra = b'{"nested":{"right":0},"list":["b"]}'
        merged = run(*merge, "--arrays", "append", stdin=extra)
        assert json.loads(merged) == dict(nested=dict(left=1, right=0), list=["a", "b"])
        assert json.loads(run(*merge, stdin=extra))["list"] == ["b"]
        run(*merge, "--to", "csv", stdin=extra, status=1)
        (root / "other.json").write_bytes(b'{"server":{"a/b~":1}}')
        conflict = subprocess.run([exe, "merge","--raw", "other.json", "-", "--conflict", "error"],
                                  cwd=root, input=b'{"server":{"a/b~":2}}', capture_output=True, timeout=15)
        assert conflict.returncode == 1 and not conflict.stdout
        assert json.loads(conflict.stderr)["error"]["path"] == "/server/a~1b~0"
        run("merge",*merge[2:],"--replace", "--conflict", "error", "--output-file", "out", stdin=extra, status=1)
        run(*merge, stdin=b'{"a_secret":"SECRET-CANARY"}', status=1)
        run("merge",*merge[2:],"--replace", "--output-file", "base.yaml", stdin=extra, status=1)
        assert out.read_bytes() == b"prior"

        log = root / "log"
        log.write_bytes(b"skip\r\nbefore\r\nhit1\nmid\nhit2\nafter\nskip")
        pick = ("text","lines","--raw","--to","json", "log", "--matches", "^hit[0-9]$")
        assert json.loads(run(*pick, "--before", "1", "--after", "1")) == ["before", "hit1", "mid", "hit2", "after"]
        run("text","lines","--raw","--to","json", "log", "--before", "1", status=1)
        assert json.loads(run("text","lines","--to","json","--raw","-","--from-line","2",stdin=b"a\nb"))==["b"]
        run("assert","contains", "log", "--text", "hit[12]", "--regex", "--count", "2")
        run("assert", "contains", "log", "--text", "[0-9]{3}", "--regex", status=1)
        replace = ("text", "replace", "log", "--regex", "--old", r"hit(\d)")
        before = log.read_bytes()
        run(*replace, "--new", "$1", status=1)
        run(*replace, "--new", "$2", "--count", "2", status=1)
        run(*replace, "--new", "${missing}", "--count", "2", status=1)
        run(*replace, "--new", "$1$1$1$1$1", "--count", "2", "--max-output-bytes", str(len(before)), status=1)
        run("text", "replace", "log", "--old", "mid", "--new", "long", "--from-line", "4",
            "--through-line", "4", "--max-output-bytes", str(len(before)), status=1)
        run("text", "replace", "log", "--old", "^", "--new", "extra", "--regex", "--from-line", "8", status=1)
        assert json.loads(run("text", "find", "log", "--regex", "--text", "^",
                              "--from-line", "8"))["result"]["match_count"] == 0
        assert log.read_bytes() == before
        run(*replace, "--new", "$1!", "--from-line", "3", "--through-line", "4")
        assert log.read_bytes() == before.replace(b"hit1", b"1!")
        run("text", "find", "log", "--regex", "--text", "[SECRET-CANARY", status=1)
        assert json.loads(run("text", "find", "log", "--regex", "--text", "hit.", "--from-line", "3"))["result"]["start_lines"] == [5]
        run("text", "replace", "log", "--regex", "--old", "(?P<word>mid)",
            "--new", "$$-${word}!", "--max-input-bytes", str(log.stat().st_size))
        assert b"$-mid!" in log.read_bytes()
        for verb, operand in (("find", "--text"), ("replace", "--old")):
            line = ("text", verb, "log", "--regex", operand, "(?m)^", "--from-line", "2", "--through-line", "2")
            if verb == "find":
                assert json.loads(run(*line))["result"]["start_lines"] == [2]
            else:
                before = log.read_bytes()
                run(*line, "--new", "prefix ")
                assert log.read_bytes() == before.replace(b"before", b"prefix before")

        for removed in ("slice","join","raw","values","test","collect","save"):
            run(removed, "--help", status=1)
        assert out.read_bytes()==b"prior"


def assert_afdata_table_interop() -> None:
    """Use an independent reader and writer, and bypass newline translation."""
    exe = program("afdata", "--bin", "afdata")
    help_event = run_afdata(("query","--help"),"")
    assert "--no-header" in json.dumps(validate_help_model_event(json.loads(help_event.stdout)))
    for options, hint in (
        (("--select", "/x", "--items", "/rows"), "before"),
        (("--field", "x", "--at", "/x", "--field", "x", "--at", "/y"), "distinct"),
        (("--field", "x", "--at", "/x", "--select", "/x"), "--select"),
    ):
        rejected = run_afdata(("query","--raw","--input-format","json", "-", *options), "[]")
        assert rejected.returncode == 1 and not rejected.stdout, rejected
        assert hint in json.loads(rejected.stderr)["error"]["hint"], rejected
    fragments = ("", "001", " true ", 'a"b', ",", "\t", "\n", "\r", "\r\n", "\\n", "茶")
    columns = ["z", "label", "a"]
    rows = [[left, left + right, right] for left, right in itertools.product(fragments, repeat=2)]
    objects = [dict(zip(columns, row)) for row in rows]
    lines = subprocess.run(
        [exe, "query","--raw","-","--to","jsonl"],
        input=json.dumps(objects).encode(), capture_output=True, check=True, timeout=60,
    )
    assert lines.stdout.count(b"\n") == len(rows)
    assert [json.loads(line) for line in lines.stdout.splitlines()] == objects
    for kind, delim in (("csv", ","), ("tsv", "\t")):
        source = io.StringIO(newline="")
        csv.writer(source, delimiter=delim).writerows([columns, *rows])
        read = subprocess.run(
            [exe, "query","--raw","--input-format",kind, "-"],
            input=source.getvalue().encode(), capture_output=True, check=True, timeout=60,
        )
        assert json.loads(read.stdout) == objects, kind
        export = subprocess.run(
            [exe, "query","--raw","-","--field","z","--at","/z","--field","label","--at","/label","--field","a","--at","/a","--no-header", "--to", kind],
            input=json.dumps(objects).encode(), capture_output=True, check=True, timeout=60,
        )
        parsed = csv.reader(io.StringIO(export.stdout.decode(), newline=""), delimiter=delim, strict=True)
        assert list(parsed) == rows, kind
        positional = subprocess.run(
            [exe, "query","--raw","--input-format",kind, "-", "--no-input-header"],
            input=export.stdout, capture_output=True, check=True, timeout=60,
        )
        assert json.loads(positional.stdout) == rows, kind
        other, separator = ("tsv", "\t") if kind == "csv" else ("csv", ",")
        converted = subprocess.run(
            [exe, "read","--raw", "-", "--input-format", kind, "--to", other],
            input=source.getvalue().encode(), capture_output=True, check=True, timeout=60,
        )
        table = io.StringIO(converted.stdout.decode(), newline="")
        assert list(csv.reader(table, delimiter=separator, strict=True)) == [columns, *rows], kind
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / f"table.{kind}"
            path.write_bytes(source.getvalue().encode("utf-8-sig"))
            replacement = f'next{delim}"文"\r\nrow'
            index = len(rows) - 1
            subprocess.run(
                [exe, "set", str(path), f"/{index}/label", "--text", replacement],
                capture_output=True, check=True, timeout=60,
            )
            expected = io.StringIO(newline="")
            csv.writer(expected, delimiter=delim).writerows(
                [columns, *rows[:-1], [rows[index][0], replacement, rows[index][2]]]
            )
            assert path.read_bytes() == expected.getvalue().encode("utf-8-sig"), kind
        secrets = f'id{delim}token_secret\n001{delim}"first\nline"\n002{delim}second\n'
        rendered = run_afdata(("render", "-", "--input-format", kind, "--output", "json"), secrets)
        assert rendered.returncode == 0, rendered.stderr
        assert [json.loads(line) for line in rendered.stdout.splitlines()] == [
            {"id": "001", "token_secret": "***"}, {"id": "002", "token_secret": "***"},
        ]


def assert_afdata_render_redacts() -> None:
    proc = run_afdata(
        ("render", "-", "--output", "json"), '{"api_key_secret":"sk-live","ok":true}\n'
    )
    assert proc.returncode == 0, (
        f"afdata render failed: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
    )
    value = json.loads(proc.stdout)
    assert value["api_key_secret"] == "***", f"afdata render did not redact: {value!r}"
    assert value["ok"] is True, f"afdata render changed non-secret value: {value!r}"


def assert_afdata_render_routes_values_to_stderr() -> None:
    for input_format, text, expected in (
        (
            "json",
            '{"answer":42,"api_key_secret":"sk-live"}\n',
            [{"answer": 42, "api_key_secret": "***"}],
        ),
        (
            "jsonl",
            '{"answer":42}\n{"answer":43}\n',
            [{"answer": 42}, {"answer": 43}],
        ),
    ):
        proc = run_afdata(
            ("render", "-", "--input-format", input_format, "--output-to", "stderr"),
            text,
        )
        assert proc.returncode == 0, (
            f"afdata render failed: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
        )
        assert not proc.stdout, (
            f"render --output-to stderr leaked values to stdout: {proc.stdout!r}"
        )
        values = [json.loads(line) for line in proc.stderr.splitlines()]
        assert values == expected, f"render changed routed values: {values!r}"
        assert proc.stderr.endswith("\n") == (input_format == "jsonl"), proc.stderr


def assert_afdata_parse_error() -> None:
    proc = run_afdata(
        ("render", "-", "--input-format", "jsonl"), '{"ok":true}\nnot-json\n'
    )
    assert proc.returncode != 0, "afdata render accepted invalid JSONL"
    events = terminal_events(proc)
    assert events[0]["kind"] == "error", f"afdata parse error missing: {events!r}"
    assert events[0]["error"]["code"] == "document_parse_failed", (
        f"wrong parse code: {events[0]!r}"
    )


def assert_afdata_skill_validate_relative_paths() -> None:
    with tempfile.TemporaryDirectory() as temp:
        directory = Path(temp) / "example-skill"
        directory.mkdir()
        skill = directory / "SKILL.md"
        skill.write_text(
            "---\nname: example-skill\ndescription: A sample skill.\n---\n# Example\n"
        )
        for path in (".", "SKILL.md", "./SKILL.md", str(skill)):
            proc = run_afdata_skill(("skill", "validate", path), cwd=directory)
            assert proc.returncode == 0, proc
        skill.write_text("---\nname: wrong-name\ndescription: A sample skill.\n---\n")
        proc = run_afdata_skill(("skill", "validate", "."), cwd=directory)
        assert proc.returncode != 0, proc

        if os.name == "posix":
            link = directory / "linked.md"
            link.symlink_to(skill)
            proc = run_afdata_skill(("skill", "validate", str(link)), cwd=directory)
            assert (
                terminal_events(proc)[0]["error"]["code"]
                == "file_unsupported_operation"
            ), proc


def assert_afdata_lint_url_field_whitespace() -> None:
    data = {
        "relative_url": " /cb?page=2 ",
        "absolute_url": "https://example.test/path\u00a0",
    }
    good = run_afdata(("lint", "-"), json.dumps(data))
    assert good.returncode == 0, good
    data["invalid_url"] = "https://example.test/a\u3000b"
    bad = run_afdata(("lint", "-"), json.dumps(data))
    violations = terminal_events(bad)[0]["error"]["violations"]
    assert [(v["rule_id"], v["pointer"]) for v in violations] == [
        ("suffix_type_mismatch", "/invalid_url")
    ], violations


def assert_afdata_reads_regular_files_under_the_byte_limit() -> None:
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "sample.json"
        path.write_text("{}")
        for source in ("-", str(path)):
            for limit in ("1", "2"):
                proc = run_afdata(("lint", "--max-input-bytes", limit, source), "{}")
                assert (proc.returncode == 0) == (limit == "2"), proc
        if os.name == "posix":
            fifo = Path(temp) / "sample-fifo"
            os.mkfifo(fifo)
            for special in (os.devnull, str(fifo)):
                proc = run_afdata(("lint", "--input-format", "json", special), "")
                assert (
                    terminal_events(proc)[0]["error"]["code"]
                    == "file_unsupported_operation"
                ), proc


def assert_afdata_skill_status_feature() -> None:
    with tempfile.TemporaryDirectory(prefix="afdata-skill-e2e-") as tmp:
        proc = run_afdata_skill(("skill", "status", "--skills-dir", tmp))
    assert proc.returncode == 0, (
        f"afdata skill status failed: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
    )
    events = terminal_events(proc)
    assert len(events) == 1, (
        f"afdata skill status emitted unexpected events: {events!r}"
    )
    assert events[0]["kind"] == "result", (
        f"skill status not a result event: {events[0]!r}"
    )
    result = events[0]["result"]
    assert result["code"] == "skill_status", f"wrong skill status code: {result!r}"
    assert result["skill"] == "agent-first-data", f"wrong skill name: {result!r}"


def assert_afdata_skill_custom_directory_lifecycle() -> None:
    with tempfile.TemporaryDirectory(prefix="afdata-skill-custom-") as tmp:
        directory_args = ("--skills-dir", tmp)
        skill_dir = Path(tmp) / "agent-first-data"
        install = run_afdata_skill(("skill", "install", *directory_args))
        assert install.returncode == 0, install
        targets = terminal_events(install)[0]["result"]["targets"]
        assert len(targets) == 1, targets
        assert "agent" not in targets[0] and targets[0]["scope"] is None, targets
        assert (skill_dir / "SKILL.md").is_file(), targets

        status = run_afdata_skill(("skill", "status", *directory_args))
        assert status.returncode == 0, status
        targets = terminal_events(status)[0]["result"]["targets"]
        assert len(targets) == 1, targets
        target = targets[0]
        assert target["scope"] is None, target
        assert target["skills_dir"] == tmp, target
        assert all(
            target[key] for key in ("installed", "managed", "valid", "current")
        ), target

        validate = run_afdata_skill(("skill", "validate", str(skill_dir)))
        assert validate.returncode == 0, validate
        uninstall = run_afdata_skill(("skill", "uninstall", *directory_args))
        assert uninstall.returncode == 0, uninstall
        targets = terminal_events(uninstall)[0]["result"]["targets"]
        assert len(targets) == 1, targets
        assert targets[0]["scope"] is None, targets
        assert targets[0]["removed"], targets
        assert not skill_dir.exists(), skill_dir

    # A scope chooses among the standard folders; it has no meaning beside an
    # explicit directory, so the mix is a usage error.
    with tempfile.TemporaryDirectory(prefix="afdata-skill-custom-") as tmp:
        mixed = run_afdata_skill(
            ("skill", "install", "--scope", "personal", "--skills-dir", tmp)
        )
        assert mixed.returncode == 1, mixed
        assert list(Path(tmp).iterdir()) == [], "a rejected invocation wrote files"


def assert_afdata_skill_error_includes_partial_report() -> None:
    with tempfile.TemporaryDirectory(prefix="afdata-skill-error-e2e-") as tmp:
        skill_dir = Path(tmp) / "agent-first-data"
        skill_dir.mkdir(parents=True)
        (skill_dir / "SKILL.md").write_text(
            "---\nname: custom\ndescription: custom\n---\n", encoding="utf-8"
        )
        proc = run_afdata_skill(("skill", "install", "--skills-dir", tmp))
    # Refused after resolving targets, so a domain failure (exit 1), not a
    # usage error (exit 1).
    assert proc.returncode == 1, (
        f"unmanaged skill refusal exit: {proc.returncode}, stderr={proc.stderr!r}"
    )
    events = terminal_events(proc)
    assert len(events) == 1, (
        f"afdata skill install emitted unexpected events: {events!r}"
    )
    error = events[0]["error"]
    assert error["code"] == "skill_refused", f"wrong skill error code: {events[0]!r}"
    report = error["partial_report"]
    assert report["code"] == "skill_install", f"wrong partial report code: {report!r}"
    assert report["installed"] is False, (
        f"partial install report should be failed: {report!r}"
    )
    assert report["targets"][0]["installed"] is True, (
        f"partial report lost target status: {report!r}"
    )
    assert report["targets"][0]["managed"] is False, (
        f"unmanaged target should be reported: {report!r}"
    )


def assert_afdata_skill_empty_home_is_refused() -> None:
    # An empty HOME used to resolve to the current directory, so a personal
    # install landed under it. Cargo and rustup keep their own
    # resolved homes so the build itself still finds them.
    env = dict(os.environ)
    env["CARGO_HOME"] = env.get("CARGO_HOME") or str(Path.home() / ".cargo")
    env["RUSTUP_HOME"] = env.get("RUSTUP_HOME") or str(Path.home() / ".rustup")
    env.update({"HOME": "", "USERPROFILE": ""})
    with tempfile.TemporaryDirectory(prefix="afdata-skill-home-e2e-") as tmp:
        proc = run_afdata_skill(("skill", "install"), cwd=Path(tmp), env=env)
        leaked = sorted(p.name for p in Path(tmp).iterdir())
    assert leaked == [], f"empty HOME installed into the current directory: {leaked!r}"
    assert proc.returncode == 1, (
        f"empty HOME exit: {proc.returncode}, stderr={proc.stderr!r}"
    )
    events = terminal_events(proc)
    assert events[0]["error"]["code"] == "skill_home_not_found", (
        f"wrong empty-HOME code: {events!r}"
    )


def assert_afdata_skill_help_is_feature_gated() -> None:
    # Default build is full-featured: skill management is present.
    full_help = run_afdata(("--help",), "")
    assert full_help.returncode == 0, (
        f"default afdata help failed: {full_help.stderr!r}"
    )
    assert "skill" in full_help.stdout, "default afdata help must show skill subcommand"
    # Opting out (default-features = false) drops back to the core CLI.
    minimal_help = run_afdata_minimal(("--help",))
    assert minimal_help.returncode == 0, (
        f"minimal afdata help failed: {minimal_help.stderr!r}"
    )
    assert "skill" not in minimal_help.stdout, (
        "minimal afdata help must not show skill subcommand"
    )


def main() -> None:
    assert_rust_example_uses_help_model()
    print("[e2e] Rust CliSpec example: ok")
    for check in (
        assert_afdata_validate,
        assert_afdata_validate_retryable,
        assert_afdata_validate_stream_error,
        assert_afdata_lint_report,
        assert_afdata_lint_schema_secret,
        assert_afdata_lint_schema_literals,
        assert_afdata_lint_schema_suffix_types,
        assert_afdata_lint_bcp47,
        assert_afdata_lint_strict_strings,
        assert_afdata_lint_numeric_and_url,
        assert_afdata_lint_null_suffix_exempt,
        assert_afdata_lint_null_suffix_exempt_nested,
        assert_afdata_lint_suffix_type_regressions,
        assert_afdata_lint_suffix_arrays,
        assert_afdata_lint_text_formats,
        assert_afdata_cli_capabilities,
        assert_afdata_emit_result_carries_the_value,
        assert_afdata_values_reach_only_their_own_channels,
        assert_afdata_data_tasks,
        assert_afdata_composed_tasks,
        assert_afdata_table_interop,
        assert_afdata_render_redacts,
        assert_afdata_render_routes_values_to_stderr,
        assert_afdata_parse_error,
        assert_afdata_lint_url_field_whitespace,
        assert_afdata_reads_regular_files_under_the_byte_limit,
        assert_afdata_skill_validate_relative_paths,
        assert_afdata_skill_status_feature,
        assert_afdata_skill_custom_directory_lifecycle,
        assert_afdata_skill_error_includes_partial_report,
        assert_afdata_skill_empty_home_is_refused,
        assert_afdata_skill_help_is_feature_gated,
    ):
        check()
    print("[e2e] afdata: ok")


if __name__ == "__main__":
    main()
