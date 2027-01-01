"""AFDATA CLI helpers — output format parsing, log filter normalization, error building."""

from __future__ import annotations

import contextlib
import enum
import os
import sys
import threading
from collections.abc import Iterable, Iterator
from typing import Any

from agent_first_data.format import (
    ASCII_WHITESPACE,
    Event,
    LogLevel,
    Redactor,
    Violation,
    _format_json,
    _format_plain,
    _format_yaml,
    json_data,
    json_error,
    json_log,
    json_progress,
    json_result,
    validate_protocol_event,
)


class OutputFormat(enum.Enum):
    """Output format for CLI and pipe/MCP modes."""

    JSON = "json"
    YAML = "yaml"
    PLAIN = "plain"

    @classmethod
    def parse(cls, value: str) -> OutputFormat:
        """Parse an ``--output`` value: ``json``, ``yaml``, or ``plain``.

        Raises ValueError with a value-safe message suitable for build_cli_error
        on unknown values.

        >>> OutputFormat.parse("json")
        <OutputFormat.JSON: 'json'>
        >>> OutputFormat.parse("xml")
        Traceback (most recent call last):
            ...
        ValueError: invalid --output: expected json, yaml, or plain
        """
        try:
            return cls(value)
        except ValueError:
            raise ValueError(
                "invalid --output: expected json, yaml, or plain"
            ) from None


class OutputTo(enum.Enum):
    """Where a CliEmitter sends its events, selected by ``--output-to``.

    See the spec's CLI Event Framing:

    - ``OutputTo.SPLIT`` (the default) sends ``data`` and ``result`` to stdout,
      and ``error``/``progress``/``log`` to stderr. A shell capture or pipe then
      never mistakes a failure for output. Order holds within each stream, not
      between them.
    - ``OutputTo.STDOUT`` / ``OutputTo.STDERR`` merge every event, including
      ``error``, onto that one stream, for a reader that needs the order of
      everything and branches on ``kind``.
    """

    SPLIT = "split"
    STDOUT = "stdout"
    STDERR = "stderr"

    @classmethod
    def parse(cls, value: str) -> OutputTo:
        """Parse an ``--output-to`` value: ``split`` (default), ``stdout``, or ``stderr``.

        Raises ValueError with a value-safe message suitable for build_cli_error
        on unknown values.

        >>> OutputTo.parse("split")
        <OutputTo.SPLIT: 'split'>
        >>> OutputTo.parse("xml")
        Traceback (most recent call last):
            ...
        ValueError: invalid --output-to: expected split, stdout, or stderr
        """
        try:
            return cls(value)
        except ValueError:
            raise ValueError(
                "invalid --output-to: expected split, stdout, or stderr"
            ) from None


_ASCII_LOWER = {c: c + 32 for c in range(ord("A"), ord("Z") + 1)}


def _normalize_log_filter(entry: str) -> str:
    """Trim ASCII whitespace and lowercase ASCII letters.

    Event names are identifiers, so the rule is the ASCII one in every SDK:
    Unicode case mapping and whitespace sets differ between runtimes, and a
    filter must select the same events no matter which SDK parsed it.
    """
    return entry.strip(ASCII_WHITESPACE).translate(_ASCII_LOWER)


class LogFilters:
    """Log event filter matcher.

    The constructor normalizes: entries are trimmed (ASCII whitespace),
    lowercased (ASCII letters), de-duplicated in first-seen order, and empty
    entries are dropped. The set is immutable afterwards.

    >>> list(LogFilters(["Query", " error ", "query"]))
    ['query', 'error']
    """

    def __init__(self, filters: Iterable[str]) -> None:
        """Normalize ``filters`` into an immutable filter set."""
        out: list[str] = []
        for entry in filters:
            s = _normalize_log_filter(entry)
            if s and s not in out:
                out.append(s)
        self._filters = tuple(out)

    def enabled(self, event: str) -> bool:
        """Check if event should be logged.

        An empty filter list returns False (filtering is opt-in). The single
        wildcard word 'all' returns True ('*' is not special — one wildcard
        spelling, not two). Otherwise returns True iff event (ASCII-lowercased)
        starts with any filter (prefix match); a mistyped filter simply matches
        nothing and silently emits no output.
        """
        if not self._filters:
            return False
        if "all" in self._filters:
            return True
        event_lower = event.translate(_ASCII_LOWER)
        return any(event_lower.startswith(f) for f in self._filters)

    def values(self) -> list[str]:
        """The normalized filters, in first-seen order (a copy)."""
        return list(self._filters)

    def is_empty(self) -> bool:
        """True when no filter is set."""
        return not self._filters

    def __bool__(self) -> bool:
        """True if the filter list is non-empty."""
        return bool(self._filters)

    def __iter__(self) -> Iterator[str]:
        """Iterate over filter entries."""
        return iter(self._filters)

    def __len__(self) -> int:
        """Return the number of filters."""
        return len(self._filters)

    def __eq__(self, other: object) -> bool:
        return isinstance(other, LogFilters) and self._filters == other._filters

    def __hash__(self) -> int:
        return hash(self._filters)


def render(
    value: Any, format: OutputFormat, *, redactor: Redactor | None = None
) -> str:
    """Render a value as JSON, YAML, or plain text for OutputFormat.

    The single public render entry point: value x format x redactor -> str.
    Every format redacts and keeps original keys and values; Plain is the
    redacted JSON on one line as ``path=value`` pairs.

    >>> import json
    >>> v = {"code": "ok"}
    >>> render(v, OutputFormat.JSON).startswith('{"code"')
    True
    """
    if isinstance(value, Event):
        value = value.to_dict()
    if format is OutputFormat.YAML:
        return _format_yaml(value, redactor=redactor)
    if format is OutputFormat.PLAIN:
        return _format_plain(value, redactor=redactor)
    return _format_json(value, redactor=redactor)


class CliEmitter:
    """Stateful emitter for structured CLI executions.

    Build one with :meth:`split`, :meth:`merged` or :meth:`from_output_to`;
    the constructor itself is internal. The output format, redactor, and
    stream routing are fixed when the emitter is created. An event that breaks
    the protocol, or comes after the terminal one, raises :class:`Violation`; a
    failed write raises what the writer raised.

    Every command emits the same stream — any number of ``log``, ``progress``
    and ``data``, then one ``result`` or ``error`` — and an emitter says where it
    goes (:class:`OutputTo`):

    - :meth:`split` — ``data``, ``result`` and raw bytes → the output writer,
      ``error``/``progress``/``log`` → the diagnostic writer. Shell capture and
      pipelines never treat a failure as output.
    - :meth:`merged` — every event, including ``error``, goes to the single
      writer, in the order emitted.
    - :meth:`from_output_to` builds either from a parsed :class:`OutputTo`
      selector, wired to the process streams.

    :meth:`with_redactor` sets how it redacts.

    An ``error``, ``progress`` or ``log`` event whose reader has gone is
    dropped: nobody is there to be told, and that changes neither the output nor
    the outcome. Every other failed write is raised *and* remembered, so whoever
    owns the process exit settles it once with :meth:`exit_code`. A failed output
    write ends all writing; a failed diagnostic write ends only the diagnostics.
    """

    def __init__(
        self, writer: Any, diagnostic: Any | None, format: OutputFormat
    ) -> None:
        """Internal: use :meth:`split`, :meth:`merged` or :meth:`from_output_to`."""
        self._writer = writer
        self._diagnostic = diagnostic
        # Where a merged emitter reports a failed write, when it has somewhere.
        self._write_failure_diagnostic: Any | None = None
        self._format = format
        self._redactor = Redactor()
        self._terminal_emitted = False
        self._error_emitted = False
        self._output_failure: BaseException | None = None
        self._diagnostic_failure: BaseException | None = None
        self._failure_reported = False
        self._write_raised = False
        self._lock = threading.RLock()

    @classmethod
    def merged(cls, writer: Any, format: OutputFormat) -> CliEmitter:
        """Every event, including ``error``, goes to ``writer``, in the order
        emitted.
        """
        return cls(writer, None, format)

    @classmethod
    def split(
        cls,
        output_writer: Any,
        diagnostic_writer: Any,
        format: OutputFormat,
    ) -> CliEmitter:
        """``data``, ``result`` and raw bytes go to ``output_writer``;
        ``error``, ``progress`` and ``log`` go to ``diagnostic_writer``.
        """
        return cls(output_writer, diagnostic_writer, format)

    @classmethod
    def from_output_to(
        cls,
        selector: OutputTo,
        format: OutputFormat,
    ) -> CliEmitter:
        """The emitter a parsed :class:`OutputTo` selector asks for, wired to
        the process streams: ``SPLIT`` sends ``data`` and ``result`` to stdout
        and the rest to stderr; ``STDOUT`` and ``STDERR`` merge every event onto
        that stream.
        """
        if selector is OutputTo.SPLIT:
            return cls.split(sys.stdout, sys.stderr, format)
        if selector is OutputTo.STDOUT:
            emitter = cls.merged(sys.stdout, format)
            emitter._write_failure_diagnostic = sys.stderr
            return emitter
        if selector is OutputTo.STDERR:
            return cls.merged(sys.stderr, format)
        raise ValueError(f"unsupported OutputTo selector: {selector!r}")

    def with_redactor(self, redactor: Redactor) -> CliEmitter:
        """Redact every event with ``redactor``. It sees the whole event, so its
        routes start at the payload's name, such as ``"result"``.
        """
        with self._lock:
            self._redactor = redactor
        return self

    def _write(self, data: str | bytes, *, about_run: bool) -> None:
        """Write and flush ``data`` to the output writer, or to the diagnostic
        writer of a split emitter when it is about the run. A merged emitter
        keeps every event on its single writer.
        """
        self._write_raised = False
        to_diagnostic = about_run and self._diagnostic is not None
        failure = self._output_failure
        if failure is None and to_diagnostic:
            failure = self._diagnostic_failure
        if failure is not None:
            self._write_raised = True
            raise failure
        sink: Any = self._diagnostic if to_diagnostic else self._writer
        try:
            if isinstance(data, bytes):
                flush = getattr(sink, "flush", None)
                if flush is not None:
                    flush()
                sink = getattr(sink, "buffer", sink)
            offset = 0
            while offset < len(data):
                written = sink.write(data[offset:])
                if written is None or not 0 < written <= len(data) - offset:
                    raise OSError("output writer returned an invalid write count")
                offset += written
            flush = getattr(sink, "flush", None)
            if flush is not None:
                flush()
        except BrokenPipeError as error:
            # A failed flush leaves buffered bytes for interpreter shutdown to
            # retry. Redirect the closed descriptor before exit_code returns 0.
            try:
                fileno = getattr(sink, "fileno", None)
                if fileno is not None and (descriptor := fileno()) in (1, 2):
                    null_descriptor = os.open(os.devnull, os.O_WRONLY)
                    try:
                        os.dup2(null_descriptor, descriptor)
                    finally:
                        os.close(null_descriptor)
            except (OSError, ValueError):
                pass
            # Nobody is there to be told. The output may still have its reader,
            # and an error is no less one for going unread.
            if about_run:
                return
            self._record(error, to_diagnostic)
            raise
        except Exception as error:
            self._record(error, to_diagnostic)
            raise

    def _record(self, error: BaseException, to_diagnostic: bool) -> None:
        self._write_raised = True
        if to_diagnostic:
            self._diagnostic_failure = error
        else:
            self._output_failure = error

    def write_raw(self, data: str | bytes) -> None:
        """Write text or bytes that are not an event to the output writer,
        unchanged, and flush.

        A Markdown reference, a sourceable script or a raw-output command's own
        bytes are consumed by ``>`` or ``source``, so a protocol envelope would
        be wrong. They still go through the emitter, so routing and the exit
        policy for a failed write are the ones every event gets.
        """
        with self._lock:
            self._ensure_open(terminal=False)
            self._write(data, about_run=False)

    def finish_raw(self, data: str | bytes) -> int:
        """Write final raw output and settle its exit code."""
        with self._lock:
            if self._terminal_emitted:
                return self.exit_code(1)
            try:
                self.write_raw(data)
            except Exception:  # noqa: BLE001 - any failed write becomes an exit code
                return self.exit_code(1)
            finally:
                self._terminal_emitted = True
            return self.exit_code(0)

    def emit(self, event: Event) -> None:
        """Emit a typed Event. Dynamic JSON goes through
        :meth:`emit_validated_value`.
        """
        self.emit_validated_value(event.to_dict())

    def emit_validated_value(self, value: Any) -> None:
        """Emit a dynamic JSON value after validating it.

        Raises :class:`Violation` for a value that is no event, or that has no
        place in the stream any more.
        """
        validate_protocol_event(value)
        kind = value["kind"]
        terminal = kind in ("result", "error")
        with self._lock:
            self._ensure_open(terminal=terminal)
            # A terminal event that failed to write still ends the command: the
            # caller's outcome is now an output failure, not a second attempt.
            if terminal:
                self._error_emitted = kind == "error"
                self._terminal_emitted = True
            self._write(
                render(value, self._format, redactor=self._redactor) + "\n",
                about_run=kind not in ("data", "result"),
            )

    def _ensure_open(self, *, terminal: bool) -> None:
        """Refuse what the stream has no place for once its terminal event is
        out.
        """
        if not self._terminal_emitted:
            return
        if terminal:
            raise Violation("stream_duplicate_terminal", "", "duplicate terminal event")
        raise Violation(
            "stream_non_terminal_after_terminal",
            "",
            "non-terminal output after terminal event",
        )

    def emit_result(self, result: Any) -> None:
        """Emit a result event from a payload."""
        event = json_result(result).build()
        self.emit(event)

    def emit_error(self, code: str, message: str) -> None:
        """Emit an error event carrying ``code`` and ``message`` alone."""
        event = json_error(code, message).build()
        self.emit(event)

    def emit_data(self, payload: Any) -> None:
        """Emit a data event from a payload."""
        self.emit(json_data(payload).build())

    def emit_progress(self, message: str) -> None:
        """Emit a progress event."""
        if not isinstance(message, str):
            raise ValueError("message must be a string")  # noqa: TRY004 - callers handle ValueError
        event = json_progress({"message": message}).build()
        self.emit(event)

    def emit_log(self, level: LogLevel | str, message: str) -> None:
        """Emit a log event."""
        if isinstance(level, str):
            level = LogLevel(level)
        if not isinstance(message, str):
            raise ValueError("message must be a string")  # noqa: TRY004 - callers handle ValueError
        event = json_log({"level": level.value, "message": message}).build()
        self.emit(event)

    def finish(self, event: Event, success_code: int) -> int:
        """Emit ``event`` as the terminal event and resolve the process exit
        code: :meth:`exit_code` of ``success_code`` when the event was written
        or only its write failed, of ``1`` when the emitter refused the event
        (a protocol violation or a second terminal event).
        """
        with self._lock:
            try:
                self.emit(event)
            except Exception:  # noqa: BLE001 - any failed write becomes an exit code
                return self.exit_code(success_code if self._write_raised else 1)
            return self.exit_code(success_code)

    def exit_code(self, intended: int) -> int:
        """The binary process exit code (``0`` or ``1``) a command that meant
        to exit ``intended`` must use, given everything this emitter has
        written.

        No failed write: ``0`` when ``intended == 0`` and no ``error`` event
        was emitted, otherwise ``1``. A closed reader (``BrokenPipeError``,
        ``tool | head``): ``0``, silently. A closed reader of the diagnostics
        counts as no failed write: it says nothing about the output or the
        outcome. Any other failed write: ``1``, after reporting
        ``output_write_failed`` once as an ``error`` event, on the
        diagnostic writer of a split emitter, or on ``sys.stderr`` when
        :meth:`from_output_to` merged onto stdout. A merged emitter over a writer
        of the caller's own has nowhere to report and leaves only the code. That
        report is best effort. A library never calls :func:`sys.exit` itself — return this code
        from the program's entry point.
        """
        with self._lock:
            failure = self._output_failure
            if failure is None:
                failure = self._diagnostic_failure
            if failure is None:
                return int(intended != 0 or self._error_emitted)
            if isinstance(failure, BrokenPipeError):
                return 0
            if not self._failure_reported:
                self._failure_reported = True
                self._report_output_write_failed()
            return 1

    def _report_output_write_failed(self) -> None:
        event = json_error(
            "output_write_failed", "could not write command output"
        ).build()
        sink = self._diagnostic
        if sink is None:
            sink = self._write_failure_diagnostic
        if self._diagnostic_failure is not None or sink is None:
            return
        with contextlib.suppress(Exception):
            line = render(event.to_dict(), self._format) + "\n"
            sink.write(line)
            flush = getattr(sink, "flush", None)
            if flush is not None:
                flush()

    def finish_result(self, payload: Any) -> int:
        """Convenience over :meth:`finish`: emit a ``result`` payload and return
        ``0`` on success.

        Errors have no matching convenience: build the event through the error
        builder — ``json_error(code, message).hint(hint)...build()``, which
        also carries ``retryable`` and extra fields — and pass it to
        :meth:`finish` with the desired exit code."""
        return self.finish(json_result(payload).build(), 0)


def build_cli_version(
    name: str,
    display_name: str | None,
    version: str,
    build: str | None,
) -> Event:
    """Build a standard CLI version result event.

    The result payload always carries ``code: "version"`` alongside ``name`` and
    ``version``, so structured consumers can dispatch on ``code`` the same way
    they would for any other result shape. ``name`` is the short/bin identity
    (e.g. ``"afdata"``); ``display_name`` is an optional human-facing product
    name (e.g. ``"Agent-First Data"``); ``build`` is an opaque caller-supplied
    identifier (a git commit SHA, for example) — its meaning is entirely up to
    the caller. Both ``display_name`` and ``build`` are ``None`` or empty when
    unavailable, and simply absent from the payload.
    """
    payload: dict[str, Any] = {"code": "version", "name": name, "version": version}
    if display_name:
        payload["display_name"] = display_name
    if build:
        payload["build"] = build
    return json_result(payload).build()


def build_cli_error(message: str, hint: str | None = None) -> Event:
    """Build a standard CLI parse error event.

    Use when argument parsing fails or a flag value is invalid.
    Print with render(..., OutputFormat.JSON) and exit with code 1.

    Always returns a valid ``kind: "error"`` event with code ``"cli_error"``
    and ``retryable: false``. Never raises: an empty ``message`` is replaced
    with a generic placeholder so the returned event stays valid.
    """
    if not message:
        message = "unspecified error"
    return json_error("cli_error", message).hint(hint).retryable(False).build()
