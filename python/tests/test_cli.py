"""Tests for agent_first_data CLI helpers."""

import json
import sys
from io import BytesIO, StringIO

import pytest

from agent_first_data import (
    CliEmitter,
    LogLevel,
    OutputFormat,
    OutputOptions,
    OutputTo,
    PlainStyle,
    build_cli_error,
    build_cli_version,
    cli_parse_log_filters,
    cli_parse_output,
    cli_render_version,
    json_error,
    json_log,
    json_result,
    render,
)

# ── cli_parse_output ──────────────────────────────────────────────────────────


def test_parse_output_all_formats():
    assert cli_parse_output("json") is OutputFormat.JSON
    assert cli_parse_output("yaml") is OutputFormat.YAML
    assert cli_parse_output("plain") is OutputFormat.PLAIN


def test_parse_output_rejects_unknown():
    with pytest.raises(ValueError):
        cli_parse_output("xml")
    with pytest.raises(ValueError):
        cli_parse_output("JSON")
    with pytest.raises(ValueError):
        cli_parse_output("")


def test_parse_output_error_omits_value():
    canary = "canary-output-secret"
    with pytest.raises(ValueError) as raised:
        cli_parse_output(canary)
    assert canary not in str(raised.value)
    assert "json" in str(raised.value)
    assert raised.value.__suppress_context__ is True


# ── cli_parse_log_filters ─────────────────────────────────────────────────────


def test_parse_log_filters_trims_and_lowercases():
    assert list(cli_parse_log_filters(["  Query  ", "ERROR"])) == ["query", "error"]


def test_parse_log_filters_deduplicates():
    assert list(cli_parse_log_filters(["query", "error", "Query", "query"])) == [
        "query",
        "error",
    ]


def test_parse_log_filters_removes_empty():
    assert list(cli_parse_log_filters(["", "query", "  "])) == ["query"]


def test_parse_log_filters_empty_list():
    assert list(cli_parse_log_filters([])) == []


def test_parse_log_filters_preserves_order():
    assert list(cli_parse_log_filters(["startup", "request", "retry"])) == [
        "startup",
        "request",
        "retry",
    ]


# ── build_cli_error ───────────────────────────────────────────────────────────


def test_build_cli_error_required_fields():
    v = build_cli_error("missing --sql").to_dict()
    assert v["kind"] == "error"
    assert v["error"]["code"] == "cli_error"
    assert v["error"]["message"] == "missing --sql"
    assert v["error"]["retryable"] is False
    assert "error_code" not in v
    assert "retryable" not in v
    assert v["trace"] == {}


def test_build_cli_error_is_valid_json():
    import json

    v = build_cli_error("oops").to_dict()
    s = render(v, OutputFormat.JSON)
    parsed = json.loads(s)
    assert parsed["kind"] == "error"
    assert parsed["error"]["code"] == "cli_error"


def test_build_cli_error_with_hint():
    v = build_cli_error("bad flag", hint="try --help").to_dict()
    assert v["error"]["hint"] == "try --help"


def test_build_cli_error_without_hint_has_no_hint_key():
    v = build_cli_error("oops").to_dict()
    assert "hint" not in v["error"]


def test_build_cli_error_never_raises_on_empty_message():
    # L1: build_cli_error must never raise. An empty message is substituted
    # with a placeholder so the internal json_error(...).build() cannot fail.
    v = build_cli_error("").to_dict()
    assert v["kind"] == "error"
    assert v["error"]["code"] == "cli_error"
    assert v["error"]["message"] == "unspecified error"


# ── render ────────────────────────────────────────────────────────────────────


def test_render_dispatches_json():
    v = json_result({"size_bytes": 1024}).build().to_dict()
    out = render(v, OutputFormat.JSON)
    assert "size_bytes" in out  # json: raw keys, no suffix processing
    assert "\n" not in out


def test_render_dispatches_yaml():
    v = json_result({"size_bytes": 1024}).build().to_dict()
    out = render(v, OutputFormat.YAML)
    assert out.startswith("---")
    assert "size_bytes: 1024" in out  # yaml: structure-preserving, raw keys/values
    assert "size:" not in out


def test_render_dispatches_plain():
    v = json_result({"ok": True}).build().to_dict()
    out = render(v, OutputFormat.PLAIN)
    assert "\n" not in out
    assert "kind=result" in out


def test_render_dispatches_raw_yaml_with_options():
    v = {"size_bytes": 1024}
    out = render(
        v,
        OutputFormat.YAML,
        options=OutputOptions(style=PlainStyle.Raw),
    )
    assert "size_bytes: 1024" in out
    assert "size:" not in out


def test_render_yaml_ignores_style_option():
    """PlainStyle no longer affects YAML: Readable and Raw dispatch to identical output."""
    v = {"size_bytes": 1024}
    readable = render(
        v, OutputFormat.YAML, options=OutputOptions(style=PlainStyle.Readable)
    )
    raw = render(v, OutputFormat.YAML, options=OutputOptions(style=PlainStyle.Raw))
    assert readable == raw
    assert "size_bytes: 1024" in readable


# ── CliEmitter ────────────────────────────────────────────────────────────────


def test_cli_emitter_writes_events_and_tracks_terminal():
    writer = StringIO()
    emitter = CliEmitter.stream(writer, OutputFormat.JSON)
    emitter.emit(json_log({"level": "info", "message": "startup"}).build())
    emitter.emit(json_result({"rows": 2}).build())
    lines = writer.getvalue().splitlines()
    assert len(lines) == 2
    assert '"kind":"log"' in lines[0]
    assert '"kind":"result"' in lines[1]


def test_cli_emitter_framing_all_formats():
    events = [
        json_log({"level": "info", "message": "startup"}).build(),
        json_result({"rows": 2}).build(),
    ]
    for fmt in (OutputFormat.JSON, OutputFormat.PLAIN, OutputFormat.YAML):
        writer = StringIO()
        emitter = CliEmitter.stream(writer, fmt)
        for event in events:
            emitter.emit(event)
        out = writer.getvalue()
        if fmt is OutputFormat.JSON:
            lines = out.rstrip("\n").split("\n")
            assert len(lines) == 2
            assert [json.loads(line)["kind"] for line in lines] == ["log", "result"]
        elif fmt is OutputFormat.PLAIN:
            lines = out.rstrip("\n").split("\n")
            assert len(lines) == 2
            assert lines[0].startswith("kind=log")
            assert lines[1].startswith("kind=result")
        else:
            assert out.count("---") == 2
            log_idx = out.index('kind: "log"')
            result_idx = out.index('kind: "result"')
            assert log_idx < result_idx, "records must stay in emission order"
            assert 'level: "info"' in out  # yaml: structure-preserving, raw keys
            assert "rows: 2" in out


def test_cli_emitter_rejects_duplicate_terminal():
    writer = StringIO()
    emitter = CliEmitter.stream(writer, OutputFormat.JSON)
    emitter.emit(json_result({"rows": 2}).build())
    with pytest.raises(RuntimeError, match="duplicate terminal"):
        emitter.emit(json_error("late_error", "too late").build())


def test_cli_emitter_rejects_non_terminal_after_terminal():
    writer = StringIO()
    emitter = CliEmitter.stream(writer, OutputFormat.JSON)
    emitter.emit(json_result({"rows": 2}).build())
    with pytest.raises(RuntimeError, match="after terminal"):
        emitter.emit_progress("100%")


class FailingWriter:
    def write(self, _value: str) -> None:
        raise BrokenPipeError("closed")


def test_cli_emitter_returns_writer_errors():
    emitter = CliEmitter.stream(FailingWriter(), OutputFormat.JSON)
    with pytest.raises(BrokenPipeError):
        emitter.emit(json_result({"rows": 2}).build())


class FailOnceWriter:
    def __init__(self) -> None:
        self.failed = False
        self.value = ""

    def write(self, value: str) -> None:
        if not self.failed:
            self.failed = True
            raise InterruptedError("retry")
        self.value += value

    def flush(self) -> None:
        pass


def test_terminal_event_that_failed_to_write_still_ends_the_command():
    writer = FailOnceWriter()
    emitter = CliEmitter.stream(writer, OutputFormat.JSON)
    event = json_result({"rows": 2}).build()
    with pytest.raises(InterruptedError):
        emitter.emit(event)
    with pytest.raises(RuntimeError, match="duplicate terminal"):
        emitter.emit(event)


def test_cli_emitter_convenience_methods():
    writer = StringIO()
    emitter = CliEmitter.stream(writer, OutputFormat.JSON)
    emitter.emit_log(LogLevel.INFO, "starting")
    emitter.emit_result({"ok": True})
    lines = writer.getvalue().splitlines()
    assert len(lines) == 2
    assert '"kind":"log"' in lines[0]
    assert '"kind":"result"' in lines[1]


# ── OutputTo parsing ──────────────────────────────────────────────────────────


def test_output_to_parse_all_variants():
    assert OutputTo.parse("split") is OutputTo.SPLIT
    assert OutputTo.parse("stdout") is OutputTo.STDOUT
    assert OutputTo.parse("stderr") is OutputTo.STDERR


def test_output_to_parse_rejects_unknown():
    canary = "canary-output-to-secret"
    with pytest.raises(ValueError) as raised:
        OutputTo.parse(canary)
    message = str(raised.value)
    assert "unsupported --output-to" in message
    assert canary not in message
    assert "split, stdout, or stderr" in message
    assert raised.value.__suppress_context__ is True


def test_output_to_parse_is_case_sensitive():
    with pytest.raises(ValueError):
        OutputTo.parse("SPLIT")
    with pytest.raises(ValueError):
        OutputTo.parse("")


# ── CliEmitter two-mode routing ───────────────────────────────────────────────


def test_finite_split_routes_result_and_diagnostics_separately():
    out = StringIO()
    err = StringIO()
    emitter = CliEmitter.finite(out, err, OutputFormat.JSON)
    emitter.emit_log(LogLevel.INFO, "startup")
    emitter.emit_progress("halfway")
    emitter.emit_result({"rows": 2})

    # result → primary (stdout) sink only
    result_lines = out.getvalue().splitlines()
    assert len(result_lines) == 1
    assert json.loads(result_lines[0])["kind"] == "result"

    # log + progress → diagnostic (stderr) sink only
    diag_kinds = [json.loads(line)["kind"] for line in err.getvalue().splitlines()]
    assert diag_kinds == ["log", "progress"]


def test_finite_split_routes_error_to_diagnostic():
    out = StringIO()
    err = StringIO()
    emitter = CliEmitter.finite(out, err, OutputFormat.JSON)
    emitter.emit_error("boom", "it broke")
    # error is a diagnostic: it must land on stderr, never on the result stream,
    # so a shell capture of stdout never mistakes a failure for data.
    assert out.getvalue() == ""
    err_lines = err.getvalue().splitlines()
    assert len(err_lines) == 1
    assert json.loads(err_lines[0])["kind"] == "error"


def test_stream_mode_collapses_every_event_onto_one_writer():
    buf = StringIO()
    emitter = CliEmitter.stream(buf, OutputFormat.JSON)
    emitter.emit_log(LogLevel.INFO, "startup")
    emitter.emit_progress("halfway")
    emitter.emit_error("boom", "it broke")
    kinds = [json.loads(line)["kind"] for line in buf.getvalue().splitlines()]
    # every event, including error, preserves interleaved order on one stream
    assert kinds == ["log", "progress", "error"]


def test_from_output_to_split_is_finite(monkeypatch):
    out = StringIO()
    err = StringIO()
    monkeypatch.setattr("sys.stdout", out)
    monkeypatch.setattr("sys.stderr", err)
    emitter = CliEmitter.from_output_to(OutputTo.SPLIT, OutputFormat.JSON)
    emitter.emit_error("boom", "it broke")
    assert out.getvalue() == ""
    assert json.loads(err.getvalue().splitlines()[0])["kind"] == "error"


def test_from_output_to_stdout_streams_everything_to_stdout(monkeypatch):
    out = StringIO()
    err = StringIO()
    monkeypatch.setattr("sys.stdout", out)
    monkeypatch.setattr("sys.stderr", err)
    emitter = CliEmitter.from_output_to(OutputTo.STDOUT, OutputFormat.JSON)
    emitter.emit_progress("halfway")
    emitter.emit_error("boom", "it broke")
    assert err.getvalue() == ""
    kinds = [json.loads(line)["kind"] for line in out.getvalue().splitlines()]
    assert kinds == ["progress", "error"]


def test_from_output_to_stderr_streams_everything_to_stderr(monkeypatch):
    out = StringIO()
    err = StringIO()
    monkeypatch.setattr("sys.stdout", out)
    monkeypatch.setattr("sys.stderr", err)
    emitter = CliEmitter.from_output_to(OutputTo.STDERR, OutputFormat.JSON)
    emitter.emit_result({"rows": 1})
    assert out.getvalue() == ""
    assert json.loads(err.getvalue().splitlines()[0])["kind"] == "result"


def test_finite_split_still_enforces_terminal_lifecycle():
    out = StringIO()
    err = StringIO()
    emitter = CliEmitter.finite(out, err, OutputFormat.JSON)
    emitter.emit_result({"rows": 2})
    with pytest.raises(RuntimeError, match="duplicate terminal"):
        emitter.emit_error("late", "too late")


# ── CliEmitter.finish / finish_result ─────────────────────────────────────────


def test_finish_returns_success_code_on_success():
    buf = StringIO()
    emitter = CliEmitter.stream(buf, OutputFormat.JSON)
    code = emitter.finish(json_result({"rows": 1}).build(), 0)
    assert code == 0
    assert json.loads(buf.getvalue().splitlines()[0])["kind"] == "result"


def test_finish_honors_a_nonzero_success_code():
    buf = StringIO()
    emitter = CliEmitter.stream(buf, OutputFormat.JSON)
    # finish returns the caller's success_code verbatim on a good write.
    code = emitter.finish(json_error("cancelled", "cancelled").build(), 1)
    assert code == 1
    assert json.loads(buf.getvalue().splitlines()[0])["error"]["code"] == "cancelled"


def test_finish_result_writes_result_and_returns_zero():
    out = StringIO()
    err = StringIO()
    emitter = CliEmitter.finite(out, err, OutputFormat.JSON)
    code = emitter.finish_result({"ok": True})
    assert code == 0
    assert err.getvalue() == ""
    parsed = json.loads(out.getvalue().splitlines()[0])
    assert parsed["kind"] == "result"
    assert parsed["result"] == {"ok": True}


def test_finish_routes_a_built_error_to_the_diagnostic_sink():
    # The error "type" is the builder: build via json_error(...).hint_if_some(...)
    # and hand the event to finish with the desired exit code. In finite mode the
    # error is a diagnostic → stderr, and finish returns the caller's exit code.
    out = StringIO()
    err = StringIO()
    emitter = CliEmitter.finite(out, err, OutputFormat.JSON)
    event = json_error("bad_flag", "bad flag").hint_if_some("try --help").build()
    code = emitter.finish(event, 2)
    assert code == 2
    assert out.getvalue() == ""
    parsed = json.loads(err.getvalue().splitlines()[0])
    assert parsed["error"]["code"] == "bad_flag"
    assert parsed["error"]["hint"] == "try --help"


class _BrokenPipeWriter:
    def write(self, _value: str) -> None:
        raise BrokenPipeError("reader hung up")


class _FailingWriter:
    def write(self, _value: str) -> None:
        raise OSError("disk full")


def test_finish_returns_0_on_broken_pipe():
    emitter = CliEmitter.stream(_BrokenPipeWriter(), OutputFormat.JSON)
    assert emitter.finish(json_result({"rows": 1}).build(), 0) == 0


def _assert_output_write_failed(text: str) -> None:
    reported = json.loads(text)
    assert reported["kind"] == "error"
    assert reported["error"]["code"] == "output_write_failed"


def test_finish_returns_4_on_other_write_failure(monkeypatch):
    # Event-stream mode reports the failure on the process's stderr.
    err = StringIO()
    monkeypatch.setattr("sys.stderr", err)
    emitter = CliEmitter.stream(_FailingWriter(), OutputFormat.JSON)
    assert emitter.finish(json_result({"rows": 1}).build(), 0) == 4
    _assert_output_write_failed(err.getvalue())


def test_finish_reports_an_unwritable_result_on_the_diagnostic_sink():
    diagnostic = StringIO()
    emitter = CliEmitter.finite(_FailingWriter(), diagnostic, OutputFormat.JSON)
    assert emitter.finish_result({"rows": 2}) == 4
    _assert_output_write_failed(diagnostic.getvalue())

    # A closed reader stays silent success.
    diagnostic = StringIO()
    emitter = CliEmitter.finite(_BrokenPipeWriter(), diagnostic, OutputFormat.JSON)
    assert emitter.finish_result({}) == 0
    assert diagnostic.getvalue() == ""


def test_finish_returns_1_on_a_protocol_violation():
    buf = StringIO()
    emitter = CliEmitter.stream(buf, OutputFormat.JSON).with_strict_protocol()
    assert (
        emitter.finish(
            {"kind": "error", "error": {"code": "failed", "message": "Failed"}}, 2
        )
        == 1
    )
    assert buf.getvalue() == ""


def test_finish_result_returns_0_on_broken_pipe():
    emitter = CliEmitter.stream(_BrokenPipeWriter(), OutputFormat.JSON)
    assert emitter.finish_result({"ok": True}) == 0


def test_finish_returns_1_on_lifecycle_violation():
    # An event the emitter refuses (here a second terminal event) is the
    # command's failure, not output's.
    buf = StringIO()
    emitter = CliEmitter.stream(buf, OutputFormat.JSON)
    assert emitter.finish(json_result({"rows": 1}).build(), 0) == 0
    assert emitter.finish(json_error("late", "too late").build(), 2) == 1


# ── version helpers ───────────────────────────────────────────────────────────

# The value-taking global flags a caller passes through so their space-separated
# value is not mistaken for the subcommand boundary (the Python stand-in for the
# Rust tests' `version_test_command()` with its `--stdout-file`/`--stderr-file`).


def test_build_cli_version_standard_shape():
    v = build_cli_version(
        "agent-cli", "Agent CLI Example", "1.2.3", "abc1234"
    ).to_dict()
    assert v["kind"] == "result"
    assert v["result"]["code"] == "version"
    assert v["result"]["name"] == "agent-cli"
    assert v["result"]["display_name"] == "Agent CLI Example"
    assert v["result"]["version"] == "1.2.3"
    assert v["result"]["build"] == "abc1234"
    # 0.16 spec: all events have trace by default
    assert v["trace"] == {}


def test_build_cli_version_omits_absent_display_name_and_build():
    v = build_cli_version("agent-cli", None, "1.2.3", None).to_dict()
    result = v["result"]
    assert result["name"] == "agent-cli"
    assert result["version"] == "1.2.3"
    assert "display_name" not in result
    assert "build" not in result


def test_cli_render_version_renders_json():
    out = cli_render_version("agent-cli", None, "1.2.3", None, OutputFormat.JSON)
    assert out.endswith("\n")
    assert '"kind":"result"' in out
    assert '"code":"version"' in out
    assert '"name":"agent-cli"' in out
    assert '"version":"1.2.3"' in out


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="closed-pipe writes surface as OSError(EINVAL) on Windows, not "
    "BrokenPipeError; the reader-closed contract is asserted on POSIX only",
)
def test_real_stdout_closed_pipe_has_clean_process_exit():
    import os
    import subprocess
    import sys

    reader, writer = os.pipe()
    os.close(reader)
    try:
        child = subprocess.run(
            [
                sys.executable,
                "-c",
                (
                    "from agent_first_data import CliEmitter, OutputFormat, OutputTo; "
                    "raise SystemExit(CliEmitter.from_output_to(OutputTo.SPLIT, OutputFormat.JSON).finish_result({'ok': True}))"
                ),
            ],
            check=False,
            stdout=writer,
            stderr=subprocess.PIPE,
            timeout=10,
        )
    finally:
        os.close(writer)
    assert child.returncode == 0, child.stderr
    assert child.stderr == b""


def test_write_raw_is_unchanged_and_records_failure():
    out, err = StringIO(), StringIO()
    emitter = CliEmitter.finite(out, err, OutputFormat.JSON)
    emitter.write_raw("# docs\n")
    assert out.getvalue() == "# docs\n" and err.getvalue() == ""
    assert emitter.exit_code(0) == 0

    diagnostic = StringIO()
    broken = CliEmitter.finite(_BrokenPipeWriter(), diagnostic, OutputFormat.JSON)
    with pytest.raises(BrokenPipeError):
        broken.write_raw("x")
    assert broken.exit_code(3) == 0
    assert diagnostic.getvalue() == ""

    failed = CliEmitter.finite(_FailingWriter(), diagnostic, OutputFormat.JSON)
    with pytest.raises(OSError):
        failed.write_raw("x")
    assert failed.exit_code(0) == 4
    assert failed.exit_code(0) == 4
    reports = [json.loads(line) for line in diagnostic.getvalue().splitlines()]
    assert [r["error"]["code"] for r in reports] == ["output_write_failed"]


def test_exit_code_reports_stream_mode_failure_once_on_stderr(capsys):
    emitter = CliEmitter.stream(_FailingWriter(), OutputFormat.JSON)
    with pytest.raises(OSError):
        emitter.emit_result({"ok": True})
    assert emitter.exit_code(0) == 4
    assert emitter.exit_code(0) == 4
    lines = capsys.readouterr().err.splitlines()
    assert (
        len(lines) == 1
        and json.loads(lines[0])["error"]["code"] == "output_write_failed"
    )


def test_custom_broken_pipe_descriptor_is_not_redirected(monkeypatch):
    class CustomWriter(_BrokenPipeWriter):
        def fileno(self):
            return 42

    def unexpected_dup(*_):
        pytest.fail("a caller-owned descriptor was redirected")

    with monkeypatch.context() as patch:
        patch.setattr("os.dup2", unexpected_dup)
        emitter = CliEmitter.stream(CustomWriter(), OutputFormat.JSON)
        with pytest.raises(BrokenPipeError):
            emitter.emit_progress("working")
        assert emitter.exit_code(1) == 0


@pytest.mark.parametrize(
    "method,args", [("emit_progress", ("",)), ("emit_log", ("info", ""))]
)
@pytest.mark.parametrize("strict", [False, True])
def test_empty_messages_follow_the_protocol_profile(method, args, strict):
    sink = StringIO()
    emitter = CliEmitter.stream(sink, OutputFormat.JSON)
    if strict:
        emitter = emitter.with_strict_protocol()
    getattr(emitter, method)(*args)
    assert json.loads(sink.getvalue())[method.removeprefix("emit_")]["message"] == ""


def test_raw_output_completes_short_writes():
    class ShortBytes(BytesIO):
        def write(self, value):
            return super().write(value[:1])

    class ShortText(StringIO):
        def write(self, value):
            return super().write(value[:1])

    for sink, payload in [(ShortBytes(), b"abc"), (ShortText(), "a世界")]:
        assert CliEmitter.stream(sink, OutputFormat.JSON).finish_raw(payload) == 0
        assert sink.getvalue() == payload


def test_raw_output_rejects_zero_progress():
    class StalledWriter:
        def write(self, value):
            return 0

    assert CliEmitter.stream(StalledWriter(), OutputFormat.JSON).finish_raw(b"abc") == 4


def test_cli_emitter_writes_native_surrogates_as_replacement_characters():
    sink = BytesIO()
    from io import TextIOWrapper

    writer = TextIOWrapper(sink, encoding="utf-8", write_through=True)
    emitter = CliEmitter.stream(writer, OutputFormat.JSON)
    assert emitter.finish_result({"native\ud800": "a\udfffb"}) == 0
    assert json.loads(sink.getvalue())["result"] == {"native\ufffd": "a\ufffdb"}
