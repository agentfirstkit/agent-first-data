#!/usr/bin/env python3
"""End-to-end checks for the closed-world afdata CLI."""

import json
import os
import subprocess
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from validate_protocol_docs import check_help_events


def run_afdata(args: Sequence[str], stdin: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["cargo", "run", "--quiet", "--bin", "afdata", "--", *args],
        cwd=ROOT,
        text=True,
        input=stdin,
        capture_output=True,
        timeout=60,
        check=False,
    )


def run_rust_example(args: Sequence[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["cargo", "run", "--quiet", "--example", "agent_cli", "--", *args],
        cwd=ROOT,
        text=True,
        capture_output=True,
        timeout=60,
        check=False,
    )


def run_afdata_skill(
    args: Sequence[str],
    *,
    cwd: Path = ROOT,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    manifest = str(ROOT / "Cargo.toml")
    return subprocess.run(
        [
            "cargo",
            "run",
            "--quiet",
            "--manifest-path",
            manifest,
            "--features",
            "skill-admin",
            "--bin",
            "afdata",
            "--",
            *args,
        ],
        cwd=cwd,
        env=env,
        text=True,
        capture_output=True,
        timeout=60,
        check=False,
    )


def run_afdata_minimal(args: Sequence[str]) -> subprocess.CompletedProcess[str]:
    """Run the afdata binary built with only the core CLI (default features off)."""
    return subprocess.run(
        [
            "cargo",
            "run",
            "--quiet",
            "--no-default-features",
            "--features",
            "cli",
            "--bin",
            "afdata",
            "--",
            *args,
        ],
        cwd=ROOT,
        text=True,
        capture_output=True,
        timeout=120,
        check=False,
    )


def parse_events(stdout: str) -> list[dict[str, object]]:
    # `go run` appends its own "exit status N" line to stderr when the program
    # exits non-zero. That is a go-run wrapper artifact, not part of the
    # program's AFDATA output, so drop it before parsing. (Rust/afdata use
    # `cargo run --quiet`, which suppresses the equivalent trailer.)
    lines = [
        line
        for line in stdout.splitlines()
        if line.strip() and not line.strip().startswith("exit status ")
    ]
    return [json.loads(line) for line in lines]


def terminal_events(proc: subprocess.CompletedProcess[str]) -> list[dict[str, object]]:
    """The terminal event(s) from the stream a finite CLI used under the default
    split: `result` on stdout (exit 0), `error` on stderr (non-zero exit).
    Diagnostics (`log`/`progress`) go to stderr regardless — parse `proc.stderr`
    directly for those."""
    return parse_events(proc.stdout if proc.returncode == 0 else proc.stderr)


def validate_help_v2_event(event: dict[str, object]) -> dict[str, object]:
    checked, problems = check_help_events([event])
    assert checked == 1 and not problems, problems
    assert set(event) == {"kind", "result", "trace"}, event
    assert event["kind"] == "result", event
    assert event["trace"] == {}, event
    result = event["result"]
    assert isinstance(result, dict) and set(result) == {"code", "help"}, event
    assert result["code"] == "help", event
    help_model = result["help"]
    assert isinstance(help_model, dict), event
    assert help_model.get("schema") == "cli-help-v2", event
    assert isinstance(help_model.get("command_path"), str), event
    about = help_model.get("about")
    assert about is None or (
        isinstance(about, str) and about and "\n" not in about and "\r" not in about
    ), event
    shapes = help_model.get("shapes", [])
    assert isinstance(shapes, list), event
    for shape in shapes:
        assert set(shape) <= {"id", "about", "usage"}, event
        assert isinstance(shape.get("id"), str) and shape["id"], event
        usage = shape.get("usage")
        assert isinstance(usage, str) and usage and "\n" not in usage, event
    # Help answers in one round trip, so every shape is complete: there is no
    # second level that could have carried the optional arguments.
    if len(shapes) > 1:
        assert all(shape.get("about") for shape in shapes), event
    elif shapes:
        assert "about" not in shapes[0], event
    return help_model


def assert_rust_example_uses_help_v2() -> None:
    help_proc = run_rust_example(("echo", "--help"))
    assert help_proc.returncode == 0, help_proc.stderr
    help_model = validate_help_v2_event(json.loads(help_proc.stdout))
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
    assert conflict.returncode == 2, conflict
    assert not conflict.stdout, conflict.stdout
    error = json.loads(conflict.stderr)
    assert error["error"]["code"] == "cli_unknown_argument", error

    # A mistyped long argument may be positional data, even when it looks
    # like a well-formed option name.
    for operand in ("--sample-canary", "-- sample canary"):
        rejected = run_rust_example(("echo", operand))
        assert rejected.returncode == 2, rejected
        assert not rejected.stdout, rejected.stdout
        assert "canary" not in rejected.stderr, rejected.stderr
        error = json.loads(rejected.stderr)["error"]
        assert error["code"] == "cli_unknown_argument", error
        assert "agent-cli echo --help" in error["hint"], error


def assert_afdata_validate() -> None:
    proc = run_afdata(("validate", "-"), '{"kind":"result","result":{"ok":true}}\n')
    assert proc.returncode == 0, (
        f"afdata validate failed: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
    )
    events = terminal_events(proc)
    assert len(events) == 1, f"afdata validate emitted unexpected events: {events!r}"
    assert events[0]["kind"] == "result", (
        f"afdata validate did not emit result: {events[0]!r}"
    )
    assert events[0]["trace"] == {}, (
        f"afdata validate result is not strict: {events[0]!r}"
    )
    assert events[0]["result"] == {"ok": True, "findings": []}


def assert_afdata_validate_strict_event() -> None:
    valid = '{"kind":"log","log":{"event":"startup"},"trace":{}}\n'
    proc = run_afdata(("validate", "-", "--strict", "--per-event"), valid)
    assert proc.returncode == 0, (
        f"strict event failed: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
    )
    events = terminal_events(proc)
    assert events[0]["kind"] == "result", f"strict event result missing: {events!r}"

    invalid = '{"kind":"log","log":{"event":"startup"}}\n'
    proc = run_afdata(("validate", "-", "--strict", "--per-event"), invalid)
    assert proc.returncode != 0, "strict event accepted an event without trace"
    events = terminal_events(proc)
    assert events[0]["kind"] == "error", f"strict event error missing: {events!r}"
    assert events[0]["trace"] == {}, f"strict event error is not strict: {events[0]!r}"
    (finding,) = events[0]["error"]["findings"]
    assert finding["severity"] == "error" and finding["pointer"] == "/trace", finding


def assert_afdata_validate_stream_error() -> None:
    proc = run_afdata(("validate", "-"), '{"kind":"log","log":{"event":"startup"}}\n')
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
    for payload, violations, advisories in (
        ({"build": "8165"}, [], []),
        ({"rows": "1,200"}, [], ["/rows"]),
        ({"size_bytes": -1}, ["/size_bytes"], []),
        ({"size_bytes": "8 MB"}, ["/size_bytes"], ["/size_bytes"]),
    ):
        for flags in ((), ("--violations-only",)):
            proc = run_afdata(("lint", *flags, "-"), json.dumps(payload))
            assert proc.returncode == int(bool(violations)), (proc.stdout, proc.stderr)
            assert not (proc.stdout if violations else proc.stderr)
            event = json.loads(proc.stderr if violations else proc.stdout)
            kind = "error" if violations else "result"
            assert event["kind"] == kind and event["trace"] == {}, event
            report = event[kind]
            if violations:
                assert report["code"] == "lint_failed" and report["retryable"] is False
            else:
                assert report["ok"] is True
            assert "findings" not in report
            for group, expected in (
                ("violations", violations),
                ("advisories", [] if flags else advisories),
            ):
                assert [item["pointer"] for item in report[group]] == expected, report
                assert all(
                    set(item) == {"rule_id", "pointer", "message"}
                    for item in report[group]
                )

    for args in (("lint", "--help"), ("--docs",)):
        help_text = run_afdata(args, "")
        assert help_text.returncode == 0
        for flag in ("--violations-only", "--schema-document"):
            assert flag in help_text.stdout
        assert "--min-severity" not in help_text.stdout

    old = run_afdata(("lint", "--min-severity", "error", "missing.json"), "")
    assert old.returncode == 2 and not old.stdout
    assert json.loads(old.stderr)["error"]["code"] == "cli_unknown_argument"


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


def assert_afdata_lint_schema_literals_and_advisories() -> None:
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
    assert result["violations"] == [], result
    assert {(item["rule_id"], item["pointer"]) for item in result["advisories"]} == {
        ("missing_suffix", "/properties/timeout"),
        ("missing_suffix", "/properties/api_key"),
    }, result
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
        ("lint", "--schema-document", "--violations-only", "-"),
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
        # Minor-unit currency amounts must be integers.
        '{"price_usd_cents":12.5}\n',
        '{"fee_jpy":"100"}\n',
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
    assert events[0]["result"] == {"ok": True, "violations": [], "advisories": []}, (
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
    assert events[0]["result"] == {"ok": True, "violations": [], "advisories": []}, (
        f"unexpected findings for nested null fields: {events[0]!r}"
    )


def assert_afdata_lint_suffix_type_regressions() -> None:
    # Present-but-wrong-type values must still fail — the null exemption must
    # not have loosened the type checks for actual values.
    for payload in (
        '{"count_epoch_s":"abc"}\n',
        '{"size_bytes":-1}\n',
        # A bare number, not the required decimal integer string.
        '{"x_epoch_ns":123}\n',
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
        '{"cached_epoch_s":1707868800,"id_epoch_ns":"1707868800000000000"}\n',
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
        ("lint", "--violations-only", "-"),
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
        proc = run_afdata(("lint", "--violations-only", "-"), payload)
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
    assert plain_render.stdout.strip() == "retry_delays_ms=100,2500", (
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

    dotenv_missing = run_afdata(
        ("lint", "--input-format", "dotenv", "-"),
        "TIMEOUT=5000\n",
    )
    assert dotenv_missing.returncode == 0, dotenv_missing.stdout
    missing_findings = terminal_events(dotenv_missing)[0]["result"]["advisories"]
    assert any(
        f["rule_id"] == "missing_suffix" and f["pointer"] == "/TIMEOUT"
        for f in missing_findings
    ), missing_findings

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


def assert_afdata_lint_plural_missing_suffix() -> None:
    advisory_cases = [
        ('{"tokens":["sk-live"]}\n', "/tokens"),
        ('{"passwords":["p"]}\n', "/passwords"),
        ('{"api_keys":["k"]}\n', "/api_keys"),
        ('{"timeouts":[5]}\n', "/timeouts"),
        ('{"retry_delays":[100,200]}\n', "/retry_delays"),
        ('{"created_at":[1700000000]}\n', "/created_at"),
        ('{"timeouts":5}\n', "/timeouts"),
    ]
    for payload, expected_pointer in advisory_cases:
        proc = run_afdata(("lint", "-"), payload)
        assert proc.returncode == 0, (
            f"expected advisory exit 0 for {payload!r}: {proc.stdout!r}"
        )
        findings = terminal_events(proc)[0]["result"]["advisories"]
        assert len(findings) == 1, findings
        assert findings[0]["rule_id"] == "missing_suffix", findings
        assert terminal_events(proc)[0]["result"]["ok"] is True
        assert findings[0]["pointer"] == expected_pointer, findings

        err_only = run_afdata(("lint", "--violations-only", "-"), payload)
        assert err_only.returncode == 0, err_only.stdout
        assert terminal_events(err_only)[0]["result"] == {
            "ok": True,
            "violations": [],
            "advisories": [],
        }, err_only.stdout

    ok_cases = [
        '{"tokens":1500}\n',
        '{"max_tokens":4096}\n',
        '{"tokens":[]}\n',
        '{"tokens":[{"id":1}]}\n',
        '{"tokens_secret":["sk-live"]}\n',
        '{"retry_delays_ms":[100]}\n',
    ]
    for payload in ok_cases:
        proc = run_afdata(("lint", "-"), payload)
        assert proc.returncode == 0, proc.stdout
        assert terminal_events(proc)[0]["result"] == {
            "ok": True,
            "violations": [],
            "advisories": [],
        }, f"unexpected findings for {payload!r}: {proc.stdout!r}"


def assert_afdata_lint_formatted_quantities() -> None:
    samples = [
        "1,200",
        "1.200",
        "1 200",
        "1\u00a0200",
        "1\u202f200",
        "8 MB",
        "3.8 kB",
        "512 bytes",
        "23 °C",
        "38%",
        "12 ms",
        "1.5 s",
        "12 EUR",
        "3m",
        "1h 2m",
        "2d 4h",
        "00:03:12",
        "—",
        "-",
        "n/a",
        "N/A",
        "none",
        "7",
        "-3",
    ]
    payload = json.dumps(
        {
            "tables": [{"rows": sample} for sample in samples],
            "total_size": "8 MB",
            "age": "3m",
            "live_rows": "1,200",
            "row_count": "1,200",
            "build_count": "1,200",
            "summary": "3 tables · 1 view",
            **{
                f"item_{key}": "7"
                for key in (
                    "version",
                    "build",
                    "id",
                    "code",
                    "zip",
                    "postcode",
                    "phone",
                    "sku",
                    "label",
                    "name",
                    "title",
                    "sqlstate",
                )
            },
            "itemId": "7",
            "build": "12345",
            "itemBuild": "7",
            "elapsed_clock_rfc3339_time": "00:03:12",
            "seen_epoch_ns": "7",
            "amount_sats": "7",
            "price_msats": "7",
        }
    )
    proc = run_afdata(("lint", "-"), payload)
    assert proc.returncode == 0, proc.stdout
    findings = terminal_events(proc)[0]["result"]["advisories"]
    assert {f["pointer"] for f in findings} == {
        *(f"/tables/{index}/rows" for index in range(len(samples))),
        "/total_size",
        "/age",
        "/live_rows",
        "/row_count",
        "/build_count",
    }, findings
    assert all(f["rule_id"] == "formatted_quantity_string" for f in findings), findings
    errors_only = run_afdata(("lint", "--violations-only", "-"), payload)
    assert errors_only.returncode == 0, errors_only.stdout
    assert terminal_events(errors_only)[0]["result"] == {
        "ok": True,
        "violations": [],
        "advisories": [],
    }, errors_only.stdout

    invalid = run_afdata(
        ("lint", "-"),
        json.dumps(
            {
                "total_bytes": "8 MB",
                "age_s": "3m",
                "last_vacuum_epoch_ms": "2026-11-01",
                "ratio_percent": "38%",
            }
        ),
    )
    assert invalid.returncode != 0, invalid.stdout
    event = terminal_events(invalid)[0]["error"]
    bytes_advice = next(
        item for item in event["advisories"] if item["pointer"] == "/total_bytes"
    )
    assert bytes_advice["message"] == "If this is a quantity, send integer bytes.", (
        bytes_advice
    )
    findings = terminal_events(invalid)[0]["error"]["violations"]
    assert {
        f["pointer"] for f in findings if f["rule_id"] == "suffix_type_mismatch"
    } == {
        "/total_bytes",
        "/age_s",
        "/last_vacuum_epoch_ms",
        "/ratio_percent",
    }, findings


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
    help_model = validate_help_v2_event(help_event)
    assert help_model["command_path"] == "afdata", help_model
    assert "arguments" not in help_model, help_model
    assert len(default_help.stdout.encode()) < 2000, (
        f"root discovery help is too large: {len(default_help.stdout.encode())} bytes"
    )
    validated_help = run_afdata(
        ("validate", "-", "--strict", "--per-event"),
        default_help.stdout,
    )
    assert validated_help.returncode == 0, (
        f"default help is not a strict protocol event: {validated_help.stderr!r}"
    )
    plain = run_afdata(("--help", "--output", "plain"), "")
    assert plain.returncode == 0, (
        f"afdata --help --output plain failed: {plain.stderr!r}"
    )
    assert "more:" in plain.stdout, plain.stdout[:160]

    recursive_json = run_afdata(("--help", "--recursive"), "")
    assert recursive_json.returncode == 2, "--recursive must not survive help-v2"
    assert json.loads(recursive_json.stderr)["error"]["code"] == "cli_unknown_argument"

    md = run_afdata(("--help", "--output", "markdown"), "")
    assert md.returncode == 2, "help-v2 must not retain Markdown export"
    assert json.loads(md.stderr)["error"]["code"] == "cli_invalid_argument_value"

    scoped = run_afdata(("set", "--help"), "")
    assert scoped.returncode == 0, f"afdata set --help failed: {scoped.stderr!r}"
    scoped_help = validate_help_v2_event(json.loads(scoped.stdout))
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
        "--text-prompt",
        "--replace",
        "--id-at",
        "--id-field",
        "--output <json|yaml|plain>",
    ):
        assert flag in shape["usage"], (flag, shape)
    assert "--value-type" not in scoped.stdout, scoped_help
    assert "--secret-from" not in scoped.stdout, scoped_help

    docs = run_afdata(("--docs",), "")
    assert docs.returncode == 0, docs.stderr
    set_docs = docs.stdout.split("### `afdata set`\n", 1)[1].split("\n### ", 1)[0]
    assert "`--text-prompt`" in set_docs, set_docs
    # One complete answer stays small enough to read in one round trip.
    assert len(scoped.stdout.encode()) < 2200, (
        f"set help is too large: {len(scoped.stdout.encode())} bytes"
    )

    combination_help = run_afdata(("set", "--help-combination", "set"), "")
    assert combination_help.returncode == 2, "the second help level must not survive"
    assert (
        json.loads(combination_help.stderr)["error"]["code"] == "cli_unknown_argument"
    ), combination_help.stderr

    missing = run_afdata((), "")
    assert missing.returncode == 2, (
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
        assert short.returncode == 2, (
            f"afdata {short_flag} returned {short.returncode}, expected a structured error"
        )
        assert not short.stdout, (
            f"split output leaked an error to stdout: {short.stdout!r}"
        )
        short_event = json.loads(short.stderr)
        assert short_event["error"]["code"] == "cli_unknown_argument", short_event
        assert "--help" in short_event["error"]["hint"], short_event
    scoped_short = run_afdata(("get", "-h"), "")
    assert scoped_short.returncode == 2, (
        f"afdata get -h returned {scoped_short.returncode}, expected a structured error"
    )

    pseudo = run_afdata(("help",), "")
    assert pseudo.returncode == 2, (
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
    assert conflict.returncode == 2
    assert not conflict.stdout
    assert "VALUE_SECRET" not in conflict.stderr
    assert (
        json.loads(conflict.stderr)["error"]["code"] == "cli_unregistered_combination"
    )

    raw_conflict = run_afdata(("value", "data.json", "/key", "--output", "json"), "")
    assert raw_conflict.returncode == 2
    assert (
        json.loads(raw_conflict.stderr)["error"]["code"]
        == "cli_unregistered_combination"
    )

    # A value the registry accepted but the command cannot use is still an
    # invalid argument value. `cli-spec-v1` has no "non-empty string" type, so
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
        assert empty.returncode == 2, f"{argv} returned {empty.returncode}"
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
    built = run_afdata(
        ("object", "--field", "a=b", "--text=--", "--field", "n", "--json", "-1"), ""
    )
    assert built.returncode == 0, built.stderr
    assert json.loads(built.stdout) == {"a=b": "--", "n": -1}

    unpaired = run_afdata(("object", "--field", "a", "--field", "b", "x"), "")
    assert unpaired.returncode == 2 and not unpaired.stdout, unpaired

    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "sample.json"
        path.write_text('{"rows":[{"id":"01","port":80}],"server":null}')
        identity = ("--id-at", "/rows", "--id-field", "id")
        found = run_afdata(("value", str(path), "/rows/01/port", *identity), "")
        assert found.stdout == "80", found
        refused = run_afdata(
            ("read", str(path), "/server/port", "--default", "1"), ""
        )
        assert refused.returncode == 1 and not refused.stdout, refused
        names = run_afdata(
            ("values", str(path), "/port", "--each", "/rows", *identity), ""
        )
        assert names.stdout == "80\n", names
        replaced = run_afdata(("set", str(path), "/rows", "none"), "")
        assert replaced.returncode == 2 and not replaced.stdout, replaced
        unchanged = run_afdata(("unset", str(path), "/absent"), "")
        assert json.loads(unchanged.stdout)["result"]["changed"] is False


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
    for text, expected in (
        (
            '{"answer":42,"api_key_secret":"sk-live"}\n',
            [{"answer": 42, "api_key_secret": "***"}],
        ),
        ('{"answer":42}\n{"answer":43}\n', [{"answer": 42}, {"answer": 43}]),
    ):
        proc = run_afdata(("render", "-", "--output-to", "stderr"), text)
        assert proc.returncode == 0, (
            f"afdata render failed: stderr={proc.stderr!r}, stdout={proc.stdout!r}"
        )
        assert not proc.stdout, (
            f"render --output-to stderr leaked values to stdout: {proc.stdout!r}"
        )
        values = [json.loads(line) for line in proc.stderr.splitlines()]
        assert values == expected, f"render changed routed values: {values!r}"
        assert proc.stderr.endswith("\n") == (len(expected) > 1), proc.stderr


def assert_afdata_parse_error() -> None:
    proc = run_afdata(("render", "-"), '{"ok":true}\nnot-json\n')
    assert proc.returncode != 0, "afdata render accepted invalid JSONL"
    events = terminal_events(proc)
    assert events[0]["kind"] == "error", f"afdata parse error missing: {events!r}"
    assert events[0]["error"]["code"] == "jsonl_parse_failed", (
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
            assert terminal_events(proc)[0]["error"]["code"] == "document_io_failed", (
                proc
            )


def assert_afdata_lint_url_field_whitespace() -> None:
    data = {
        "relative_url": " /cb?page=2 ",
        "absolute_url": "https://example.test/path\u00a0",
    }
    good = run_afdata(("lint", "--violations-only", "-"), json.dumps(data))
    assert good.returncode == 0, good
    data["invalid_url"] = "https://example.test/a\u3000b"
    bad = run_afdata(("lint", "--violations-only", "-"), json.dumps(data))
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
                    terminal_events(proc)[0]["error"]["code"] == "document_io_failed"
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
        assert mixed.returncode == 2, mixed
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
    # usage error (exit 2).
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


def assert_afdata_skill_empty_home_is_a_usage_error() -> None:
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
    assert proc.returncode == 2, (
        f"empty HOME exit: {proc.returncode}, stderr={proc.stderr!r}"
    )
    events = terminal_events(proc)
    assert events[0]["error"]["code"] == "skill_usage_error", (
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
    assert_rust_example_uses_help_v2()
    print("[e2e] Rust CliSpec example: ok")
    for check in (
        assert_afdata_validate,
        assert_afdata_validate_strict_event,
        assert_afdata_validate_stream_error,
        assert_afdata_lint_report,
        assert_afdata_lint_schema_secret,
        assert_afdata_lint_schema_literals_and_advisories,
        assert_afdata_lint_schema_suffix_types,
        assert_afdata_lint_bcp47,
        assert_afdata_lint_strict_strings,
        assert_afdata_lint_numeric_and_url,
        assert_afdata_lint_null_suffix_exempt,
        assert_afdata_lint_null_suffix_exempt_nested,
        assert_afdata_lint_suffix_type_regressions,
        assert_afdata_lint_suffix_arrays,
        assert_afdata_lint_text_formats,
        assert_afdata_lint_plural_missing_suffix,
        assert_afdata_lint_formatted_quantities,
        assert_afdata_cli_capabilities,
        assert_afdata_emit_result_carries_the_value,
        assert_afdata_values_reach_only_their_own_channels,
        assert_afdata_render_redacts,
        assert_afdata_render_routes_values_to_stderr,
        assert_afdata_parse_error,
        assert_afdata_lint_url_field_whitespace,
        assert_afdata_reads_regular_files_under_the_byte_limit,
        assert_afdata_skill_validate_relative_paths,
        assert_afdata_skill_status_feature,
        assert_afdata_skill_custom_directory_lifecycle,
        assert_afdata_skill_error_includes_partial_report,
        assert_afdata_skill_empty_home_is_a_usage_error,
        assert_afdata_skill_help_is_feature_gated,
    ):
        check()
    print("[e2e] afdata: ok")


if __name__ == "__main__":
    main()
