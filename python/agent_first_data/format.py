"""AFDATA output formatting and protocol templates.

Protocol builders, validation and decoding; redaction of values, URLs, prose
and command lines; and the checks behind the string-format suffixes. Redaction
never changes the value it is given: each function returns a copy. The single
public render entry point (``render``) lives in :mod:`agent_first_data.cli`;
this module holds the private per-format renderers it dispatches to.
"""

from __future__ import annotations

import base64
import json
import math
import re
import time
from collections.abc import Mapping, Sequence
from dataclasses import asdict, dataclass, field, is_dataclass
from datetime import datetime, timezone
from decimal import Decimal
from enum import Enum
from typing import Any, TypeVar
from urllib.parse import unquote_plus

from agent_first_data.suffix import is_secret_name, is_url_name

# ═══════════════════════════════════════════
# Public API: Protocol v1 Event Type
# ═══════════════════════════════════════════


class _StrEnum(str, Enum):
    """``enum.StrEnum`` for Python 3.9: ``str(member)`` is the value."""

    __str__ = str.__str__


class LogLevel(_StrEnum):
    """Log level enum for structured logging.

    The wire form is never taken from ``str()``: it is ``.value``, which every
    renderer reaches through the exact-``str`` normalization in
    :func:`_sanitize_for_json`, so a caller's own ``str``-mix-in enum renders
    the same way as this one.
    """

    DEBUG = "debug"
    INFO = "info"
    WARN = "warn"
    ERROR = "error"


class Event:
    """SDK event envelope; validate externally supplied trace values explicitly."""

    def __init__(self, envelope: dict) -> None:
        """Private: only builders and validators construct Events."""
        self._envelope = envelope

    def to_dict(self) -> dict:
        """Return the event as a JSON-serializable dict."""
        return self._envelope


def _new_event(kind: str, payload: Any, trace: dict) -> Event:
    """Assemble one envelope.

    An unset or empty trace is left out: it says nothing, and its presence would
    suggest that execution context was recorded.
    """
    envelope = {"kind": kind, kind: payload}
    if trace:
        envelope["trace"] = trace
    return Event(envelope)


def _trace_object(obj: Mapping[str, Any]) -> dict:
    """Copy a trace, refusing what would make the event protocol-invalid."""
    if not isinstance(obj, Mapping):
        raise Violation("trace_not_object", "/trace", "trace must be a JSON object")
    return dict(obj)


# ═══════════════════════════════════════════
# Public API: Fluent Builders
# ═══════════════════════════════════════════


_Traced = TypeVar("_Traced", bound="_TracedBuilder")


class _TracedBuilder:
    """The trace every builder carries, and its timestamp."""

    def __init__(self) -> None:
        self._trace: dict = {}
        self._timestamp_epoch_ms: int | None = None

    def timestamp_now(self: _Traced) -> _Traced:
        """Record the current time as ``trace.timestamp_epoch_ms``."""
        return self.timestamp_epoch_ms(time.time_ns() // 1_000_000)

    def timestamp_epoch_ms(self: _Traced, timestamp_epoch_ms: int) -> _Traced:
        """Record when the event happened as ``trace.timestamp_epoch_ms``.

        Milliseconds since the Unix epoch. It replaces a member of that name
        given to ``trace()``, whichever is called first.
        """
        self._timestamp_epoch_ms = timestamp_epoch_ms
        return self

    def _trace_members(self) -> dict:
        if self._timestamp_epoch_ms is None:
            return self._trace
        return {**self._trace, "timestamp_epoch_ms": self._timestamp_epoch_ms}


class EventBuilder(_TracedBuilder):
    """Fluent builder for result, data, progress and log events, whose payload
    is any JSON value."""

    def __init__(self, kind: str, payload: Any) -> None:
        """Private: use json_result, json_data, json_progress or json_log."""
        super().__init__()
        self._kind = kind
        self._payload = payload

    def trace(self, obj: Mapping[str, Any]) -> EventBuilder:
        """Set trace context. Raises Violation unless ``obj`` is a mapping."""
        self._trace = _trace_object(obj)
        return self

    def build(self) -> Event:
        """Build and return the Event. This builder cannot fail."""
        return _new_event(self._kind, self._payload, self._trace_members())


class ErrorBuilder(_TracedBuilder):
    """Fluent builder for error events."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__()
        self._code = code
        self._message = message
        self._retryable: bool | None = None
        self._hint: str | None = None
        self._fields: dict[str, Any] = {}
        self._violation: Violation | None = None

    def _refuse(self, rule_id: str, pointer: str, message: str) -> None:
        """Keep the first call that could not be honoured, for :meth:`build`."""
        if self._violation is None:
            self._violation = Violation(rule_id, pointer, message)

    def retryable(self, flag: bool | None) -> ErrorBuilder:
        """Say whether repeating the same call can succeed. None leaves it as it
        was; left unsaid, the event does not carry the field. :meth:`build`
        refuses anything but a bool, since the text ``"false"`` would count as
        true.
        """
        if flag is not None:
            self._retryable = flag
        return self

    def hint(self, text: str | None) -> ErrorBuilder:
        """Set the hint. None and an empty string leave it as it was."""
        if text is not None and text != "":
            self._hint = text
        return self

    def field(self, name: str, value: Any) -> ErrorBuilder:
        """Add a single extension field."""
        if name in ("code", "message", "hint", "retryable"):
            self._refuse(
                "error_field_reserved",
                f"/error/{name}",
                f"extension field {_quoted(name)} is reserved",
            )
        else:
            self._fields[name] = value
        return self

    def fields(self, value: Any) -> ErrorBuilder:
        """Add every member of a mapping or dataclass instance as an extension
        field."""
        if is_dataclass(value) and not isinstance(value, type):
            try:
                value = asdict(value)
            except (TypeError, ValueError, RecursionError) as exc:
                self._refuse(
                    "error_not_object",
                    "/error",
                    f"error fields could not be read from the dataclass: {exc}",
                )
                return self
        if not isinstance(value, Mapping):
            self._refuse(
                "error_not_object",
                "/error",
                "error fields must be a mapping or dataclass instance",
            )
            return self
        for name, member in value.items():
            self.field(name, member)
        return self

    def trace(self, obj: Mapping[str, Any]) -> ErrorBuilder:
        """Set trace context. A non-mapping is reported by :meth:`build`."""
        try:
            self._trace = _trace_object(obj)
        except Violation as exc:
            self._refuse(exc.rule_id, exc.pointer, exc.message)
        return self

    def build(self) -> Event:
        """Build and return the Event, or raise the Violation it breaks: the
        first call that could not be honoured, else what
        :func:`validate_protocol_event` finds.
        """
        if self._violation is not None:
            raise self._violation
        error: dict[str, Any] = {"code": self._code, "message": self._message}
        if self._retryable is not None:
            error["retryable"] = self._retryable
        if self._hint is not None:
            error["hint"] = self._hint
        error.update(self._fields)
        event = _new_event("error", error, self._trace_members())
        validate_protocol_event(event.to_dict())
        return event


def json_result(result: Any) -> EventBuilder:
    """Create a fluent result builder."""
    return EventBuilder("result", result)


def json_error(code: str, message: str) -> ErrorBuilder:
    """Create a fluent error builder.

    An empty ``code`` or ``message`` does not raise here but in
    :meth:`ErrorBuilder.build`.
    """
    return ErrorBuilder(code, message)


def json_data(payload: Any) -> EventBuilder:
    """Create a fluent data builder: one part of the output the caller asked
    for, delivered before the terminal event.

    An event whose loss would cost the caller something it needs is ``data``;
    one that only says how the work is going is :func:`json_progress`. Output
    that fits in one event stays a single :func:`json_result`.
    """
    return EventBuilder("data", payload)


def json_progress(payload: Any) -> EventBuilder:
    """Create a fluent progress builder."""
    return EventBuilder("progress", payload)


def json_log(payload: Any) -> EventBuilder:
    """Create a fluent log builder."""
    return EventBuilder("log", payload)


class Violation(ValueError):
    """One broken protocol rule.

    ``rule_id`` is a stable machine-readable name, ``pointer`` an RFC 6901 JSON
    Pointer to the offending location (``""`` is the whole event, or the whole
    stream), and ``message`` the human-readable text, which is also ``str()``.

    The rule ids are: ``event_not_object``, ``kind_invalid``,
    ``kind_unsupported``, ``payload_missing``, ``unexpected_field``,
    ``trace_not_object``, ``error_not_object``, ``error_code_invalid``,
    ``error_message_invalid``, ``error_hint_invalid``,
    ``error_retryable_invalid``, ``stream_non_terminal_after_terminal``,
    ``stream_duplicate_terminal``, ``stream_missing_terminal``, and
    ``error_field_reserved`` from the error builder. The builders, the decoder
    and the emitter refuse an event with these same rules.
    """

    def __init__(self, rule_id: str, pointer: str, message: str) -> None:
        super().__init__(message)
        self.rule_id = rule_id
        self.pointer = pointer
        self.message = message

    def __reduce__(self) -> tuple:
        return (type(self), (self.rule_id, self.pointer, self.message))


class ProtocolStreamInvalid(ValueError):
    """An event stream that breaks the protocol.

    ``violations`` holds every :class:`Violation` in stream order; the
    pointer of one found in an event starts with that event's index.
    """

    def __init__(self, violations: Sequence[Violation]) -> None:
        self.violations = tuple(violations)
        super().__init__(
            "; ".join(
                f"{v.pointer}: {v.message}" if v.pointer else v.message
                for v in self.violations
            )
        )

    def __reduce__(self) -> tuple:
        return (type(self), (self.violations,))


def validate_protocol_event(event: Any) -> None:
    """Validate one protocol v1 event envelope.

    Raises :class:`Violation` for the first rule broken.
    """
    if not isinstance(event, dict):
        raise Violation("event_not_object", "", "event must be a JSON object")
    kind = event.get("kind")
    if not isinstance(kind, str):
        raise Violation(
            "kind_invalid",
            "/kind",
            "event.kind must be one of result, error, data, progress, log",
        )
    if kind not in ("result", "error", "data", "progress", "log"):
        raise Violation(
            "kind_unsupported", "/kind", f"unsupported event kind {_quoted(kind)}"
        )
    if kind not in event:
        raise Violation(
            "payload_missing",
            f"/{kind}",
            f"event payload field {_quoted(kind)} is required",
        )
    unexpected = [key for key in event if key not in ("kind", kind, "trace")]
    if unexpected:
        key = min(unexpected, key=str)
        token = str(key).replace("~", "~0").replace("/", "~1")
        raise Violation(
            "unexpected_field", f"/{token}", f"unexpected top-level field {_quoted(key)}"
        )
    if "trace" in event and not isinstance(event["trace"], dict):
        raise Violation(
            "trace_not_object",
            "/trace",
            "event.trace must be a JSON object when present",
        )
    if kind == "error":
        _validate_error_payload(event["error"])


def _validate_error_payload(error: Any) -> None:
    if not isinstance(error, dict):
        raise Violation(
            "error_not_object", "/error", "event.error must be a JSON object"
        )
    for name in ("code", "message"):
        value = error.get(name)
        if not isinstance(value, str) or value == "":
            raise Violation(
                f"error_{name}_invalid",
                f"/error/{name}",
                f"event.error.{name} must be a non-empty string",
            )
    if "hint" in error and not isinstance(error["hint"], str):
        raise Violation(
            "error_hint_invalid",
            "/error/hint",
            "event.error.hint must be a string when present",
        )
    # Absent is "unknown"; a value of the wrong type is not.
    if "retryable" in error and not isinstance(error["retryable"], bool):
        raise Violation(
            "error_retryable_invalid",
            "/error/retryable",
            "event.error.retryable must be a boolean when present",
        )


def validate_protocol_stream(events: Sequence[Any]) -> None:
    """Validate one structured CLI execution's event stream:
    ``(log | progress | data)* -> exactly one (result | error) -> end``.


    Raises :class:`ProtocolStreamInvalid` carrying every violation across the
    whole stream, not only the first.
    """
    violations: list[Violation] = []
    terminal_seen = False
    for idx, event in enumerate(events):
        try:
            validate_protocol_event(event)
        except Violation as exc:
            violations.append(
                Violation(exc.rule_id, f"/{idx}{exc.pointer}", exc.message)
            )
        kind = event.get("kind") if isinstance(event, dict) else None
        if kind in ("log", "progress", "data"):
            if terminal_seen:
                violations.append(
                    Violation(
                        "stream_non_terminal_after_terminal",
                        f"/{idx}",
                        "non-terminal event after terminal",
                    )
                )
        elif kind in ("result", "error"):
            if terminal_seen:
                violations.append(
                    Violation(
                        "stream_duplicate_terminal",
                        f"/{idx}",
                        "duplicate terminal event",
                    )
                )
            terminal_seen = True
    if not terminal_seen:
        violations.append(
            Violation(
                "stream_missing_terminal",
                "",
                "event stream must contain exactly one terminal result or error",
            )
        )
    if violations:
        raise ProtocolStreamInvalid(violations)


# ═══════════════════════════════════════════
# Public API: Reader
# ═══════════════════════════════════════════


class EventDecodeError(Exception):
    """A line that is not a protocol v1 event.

    ``violation`` is the rule it breaks, or ``None`` when it is not JSON at all.
    """

    def __init__(self, message: str, violation: Violation | None = None) -> None:
        super().__init__(message)
        self.violation = violation


class _RawNumber:
    """Internal: a decoded JSON number whose exact source literal must
    survive re-emission (see decode_protocol_event's number-fidelity note).

    Deliberately not an int/float subclass. Serializers treat it as an opaque
    scalar: renderers work on its text.
    """

    __slots__ = ("literal",)

    def __init__(self, literal: str) -> None:
        self.literal = literal

    def __repr__(self) -> str:  # pragma: no cover - debugging aid only
        return f"_RawNumber({self.literal!r})"


def _parse_int_lossless(text: str) -> Any:
    """json.loads parse_int hook: int() is exact for every JSON integer
    literal except "-0" (int("-0") == 0, dropping the sign), so only that
    case and literals beyond Python's conversion limit need wrapping. Other
    integers stay plain arbitrary-precision Python ints."""
    if text == "-0":
        return _RawNumber(text)
    try:
        return int(text)
    except ValueError:
        # Python's configurable conversion limit is not a JSON grammar limit.
        return _RawNumber(text)


def _parse_float_lossless(text: str) -> Any:
    """json.loads parse_float hook: always wraps, since float64 can silently
    drop significant digits for any literal (there is no simple "is this one
    safe" test analogous to the integer case above)."""
    return _RawNumber(text)


@dataclass(frozen=True)
class DecodedResult:
    """Decoded protocol v1 result event."""

    result: Any
    trace: dict | None = None


@dataclass(frozen=True)
class DecodedError:
    """Decoded protocol v1 error event. ``fields`` holds extension fields
    beyond code/message/retryable/hint."""

    code: str
    message: str
    retryable: bool | None
    hint: str | None = None
    fields: dict[str, Any] = field(default_factory=dict)
    trace: dict | None = None


@dataclass(frozen=True)
class DecodedData:
    """Decoded protocol v1 data event."""

    data: Any
    trace: dict | None = None


@dataclass(frozen=True)
class DecodedProgress:
    """Decoded protocol v1 progress event."""

    progress: Any
    trace: dict | None = None


@dataclass(frozen=True)
class DecodedLog:
    """Decoded protocol v1 log event."""

    log: Any
    trace: dict | None = None


def _reject_non_json_constant(name: str) -> Any:
    # ``json.loads`` accepts ``NaN`` and ``Infinity`` by default; they are not
    # JSON, and every other SDK's decoder refuses them.
    raise ValueError(f"{name} is not a JSON number")


# How many arrays and objects a protocol line may nest, counting the envelope
# object. Every SDK enforces the same bound.
_MAX_PROTOCOL_NESTING = 127
_JSON_STRING_OR_BRACKET = re.compile(r'"(?:[^"\\]+|\\.)*"|[\[\]{}]')
_SURROGATE = re.compile("[\ud800-\udfff]")


def _nesting_exceeds_limit(text: str) -> bool:
    """Whether brackets outside strings nest past the bound. Checked before
    ``json.loads``, which would otherwise recurse until RecursionError."""
    if text.count("[") + text.count("{") <= _MAX_PROTOCOL_NESTING:
        return False
    depth = 0
    for match in _JSON_STRING_OR_BRACKET.finditer(text):
        token = match.group()
        if token in "[{":
            depth += 1
            if depth > _MAX_PROTOCOL_NESTING:
                return True
        elif token in "]}":
            depth -= 1
    return False


def _has_lone_surrogate(value: Any) -> bool:
    """``json.loads`` joins an escaped surrogate pair into one character and
    keeps a lone surrogate (escaped or raw) as-is, so any surrogate code point
    left in a decoded key or string is a lone one."""
    if isinstance(value, str):
        return _SURROGATE.search(value) is not None
    if isinstance(value, dict):
        return any(
            _has_lone_surrogate(k) or _has_lone_surrogate(v) for k, v in value.items()
        )
    if isinstance(value, list):
        return any(_has_lone_surrogate(item) for item in value)
    return False


def _decode_protocol_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    """Keep the last value, checking discarded values before they disappear."""
    obj: dict[str, Any] = {}
    for key, value in pairs:
        if key in obj and _has_lone_surrogate(obj[key]):
            raise ValueError("lone surrogate in a string")
        obj[key] = value
    return obj


def decode_protocol_event(
    text: str,
) -> DecodedResult | DecodedError | DecodedData | DecodedProgress | DecodedLog:
    """Parse and base-validate a single protocol v1 JSON line into a typed event.

    Raises EventDecodeError if ``text`` is not valid JSON or fails base
    validation.

    A top-level field this version does not know is ignored, so an envelope can
    gain one without breaking its readers. ``validate_protocol_event``, the
    producer's contract, still refuses it. An unknown ``kind`` is an error here
    too.

    Number literal fidelity: ``json.loads``'s default integer parsing is
    already arbitrary-precision (exact for every integer except the single
    "-0" edge case, where ``int("-0") == 0`` silently drops the sign), but its
    default float parsing collapses any literal through float64 (30 significant
    digits become 15-17, "0.1000...055511..." becomes "0.1"). ``parse_int``/
    ``parse_float`` hooks below route both exceptions through ``_RawNumber``,
    which stores the exact source literal; JSON re-emits that literal
    verbatim, and YAML/plain render it in the spec's canonical number form
    without losing a digit. This is internal — ``_RawNumber`` is never part of the public API.
    """
    if _nesting_exceeds_limit(text):
        raise EventDecodeError(
            f"invalid JSON: nesting deeper than {_MAX_PROTOCOL_NESTING}"
        )
    try:
        event = json.loads(
            text,
            parse_int=_parse_int_lossless,
            parse_float=_parse_float_lossless,
            parse_constant=_reject_non_json_constant,
            object_pairs_hook=_decode_protocol_object,
        )
    except (ValueError, TypeError) as exc:
        raise EventDecodeError(f"invalid JSON: {exc}") from exc
    if _has_lone_surrogate(event):
        raise EventDecodeError("invalid JSON: lone surrogate in a string")

    if isinstance(event, dict) and isinstance(event.get("kind"), str):
        known = ("kind", event["kind"], "trace")
        event = {key: value for key, value in event.items() if key in known}
    try:
        validate_protocol_event(event)
    except Violation as exc:
        raise EventDecodeError(f"invalid protocol event: {exc}", exc) from exc

    trace = event.get("trace")
    kind = event["kind"]

    if kind == "result":
        return DecodedResult(result=event["result"], trace=trace)

    if kind == "error":
        error = event["error"]
        extension_keys = ("code", "message", "retryable", "hint")
        fields = {k: v for k, v in error.items() if k not in extension_keys}
        return DecodedError(
            code=error["code"],
            message=error["message"],
            retryable=error.get("retryable"),
            hint=error.get("hint"),
            fields=fields,
            trace=trace,
        )

    if kind == "data":
        return DecodedData(data=event["data"], trace=trace)

    if kind == "progress":
        return DecodedProgress(progress=event["progress"], trace=trace)

    # kind == "log"
    return DecodedLog(log=event["log"], trace=trace)


# ═══════════════════════════════════════════
# Public API: Redactor
# ═══════════════════════════════════════════


@dataclass(frozen=True)
class Redactor:
    """How a structured value is redacted.

    The default reads suffixes alone. Redaction has no off switch: data whose
    names are not this program's own is a foreign region (``foreign_at``).
    """

    # Exact field-name matches at any nesting level. The same list also matches
    # URL query-parameter names inside _url fields (see redact_url_secrets).
    secret_names: Sequence[str] = ()
    # Exact legacy field names whose string leaves receive URL-aware redaction.
    url_names: Sequence[str] = ()
    # Routes to the secret fields to reveal: the ones a caller asked to be
    # handed. Steps are spelled as for foreign_at, from the root of the value
    # being redacted, which for an event is the event itself. The exception
    # belongs to that place, not to the name: the same name anywhere else stays
    # masked. What the field holds is redacted by its own names, and a secret
    # field above it still masks it unless that one is revealed too. A route that
    # leads nowhere reveals nothing. URL parameters and argv have no route.
    reveal_at: Sequence[Sequence[str | None]] = ()
    # Routes to foreign regions: data carried here whose names were chosen
    # elsewhere and declare nothing under this convention. Each route is a
    # sequence of steps, str for an object key and None for an array element;
    # an empty route marks the whole value. Names inside a region are not read
    # (nothing is masked or scrubbed); names on the route to it, its own key
    # included, keep their meaning.
    foreign_at: Sequence[Sequence[str | None]] = ()


def _format_json(value: Any, *, redactor: Redactor | None = None) -> str:
    """Internal: JSON rendering used by agent_first_data.cli.render.

    Single-line JSON. Secrets redacted, original keys, raw values.
    """
    redacted = redacted_value(value, redactor=redactor)
    return _encode_json_lossless(redacted)


def _encode_json_lossless(value: Any) -> str:
    """Compact JSON encoder, byte-identical to
    ``json.dumps(value, ensure_ascii=False, separators=(",", ":"))`` for every
    value that contains no ``_RawNumber``, and additionally correct for values
    that do: ``json.dumps`` has no hook to emit a raw, unquoted number literal
    (a ``_RawNumber`` is not int/float, so stdlib ``json`` would reject it, and
    subclassing float doesn't work either — ``json``'s float encoder calls the
    unbound ``float.__repr__`` directly, bypassing any subclass override).
    Recurses only through dict/list to find nested ``_RawNumber`` leaves;
    every other value (including plain int/float/str/bool/None) delegates to
    ``json.dumps`` so string escaping and number formatting stay exactly as
    they were before this function existed.
    """
    if isinstance(value, _RawNumber):
        return value.literal
    if isinstance(value, dict):
        return (
            "{"
            + ",".join(
                f"{json.dumps(k, ensure_ascii=False)}:{_encode_json_lossless(v)}"
                for k, v in value.items()
            )
            + "}"
        )
    if isinstance(value, list):
        return "[" + ",".join(_encode_json_lossless(v) for v in value) + "]"
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def _format_yaml(value: Any, *, redactor: Redactor | None = None) -> str:
    """Internal: YAML rendering used by agent_first_data.cli.render.

    Multi-line YAML. Structure-preserving like JSON: original keys, raw scalar
    types, secrets redacted.
    """
    value = redacted_value(value, redactor=redactor)
    lines = ["---"]
    _render_yaml_raw(value, 0, lines)
    return "\n".join(lines)


def _format_plain(value: Any, *, redactor: Redactor | None = None) -> str:
    """Internal: plain rendering used by agent_first_data.cli.render.

    The redacted JSON on one line: ``path=value`` pairs sorted by path, each
    value in compact JSON. A value that is not a nonempty object has no path
    and is written alone.
    """
    value = redacted_value(value, redactor=redactor)
    pairs: list[tuple[str, str]] = []
    _collect_plain_pairs(value, "", pairs)
    pairs.sort(key=lambda p: _utf16_sort_key(p[0]))
    return " ".join(f"{path}={text}" if path else text for path, text in pairs)


# ═══════════════════════════════════════════
# Public API: Redaction & Utility
# ═══════════════════════════════════════════


def redacted_value(
    value: Any,
    *,
    redactor: Redactor | None = None,
) -> Any:
    """Return a JSON-safe copy redacted by ``redactor``, or by suffixes alone.

    Redacts fields ending in _secret in any name style and scrubs those ending
    in _url; a :class:`Redactor` adds names and routes.
    """
    return redacted_value_at((), value, redactor=redactor)


def redacted_value_at(
    path: Sequence[str | None],
    value: Any,
    *,
    redactor: Redactor | None = None,
) -> Any:
    """Redact a selected value as the node found at ``path`` inside a larger
    value: the result is exactly what that node looks like in
    :func:`redacted_value` of the whole.

    ``path`` is the structural route: a str for each object key and None for
    each array element. A secret key on it masks the node, a URL key scrubs
    the strings it holds, and the redactor's own routes are read from the root
    of the whole value.
    """
    shown = _sanitize_for_json(value, depth=len(path))
    walk = _Walk.root(redactor or Redactor())
    for index, step in enumerate(path):
        if walk.is_too_deep():
            break
        if walk.masks(step):
            # The null exemption belongs to the secret field itself. A node
            # below one was inside a value the whole render hides.
            if index + 1 < len(path) or shown is not None:
                return REDACTED_MARKER
            return shown
        walk = walk.enter(step)
    return walk.redact(shown)


def is_secret_path(
    path: Sequence[str | None],
    *,
    redactor: Redactor | None = None,
) -> bool:
    """Whether the node at ``path`` is secret by name: some object key on the
    route, outside any foreign region, is secret and not revealed."""
    walk = _Walk.root(redactor or Redactor())
    for step in path:
        if walk.masks(step):
            return True
        walk = walk.enter(step)
    return False


def redact_url_secrets(
    url: str,
    *,
    redactor: Redactor | None = None,
) -> str:
    """Redact secret components of a single URL string.

    Returns ``url`` with its userinfo password and any ``_secret``-suffixed
    query-parameter values replaced by ``***``. A query parameter is redacted
    iff its (form-decoded) name ends in ``_secret`` in any name style, or matches
    an
    exact entry in the redactor's ``secret_names``. A fragment written in the same ``k=v&k=v``
    shape — how an OAuth implicit-flow response carries its token — is redacted
    by that same rule; any other fragment passes through byte-for-byte. The
    userinfo password (``scheme://user:pass@host``) is always redacted as a
    structural rule. Only the secret spans are replaced with ``***``; every
    other byte is preserved. A string that is not a single, whitespace-free,
    scheme-prefixed URL (including a URL embedded in surrounding prose) is
    returned unchanged.

    A bare URL has no route, so ``reveal_at`` and ``foreign_at`` do not apply.
    """
    context = _RedactionContext.of(redactor or Redactor())
    redacted = _redact_url_in_str(url, context)
    return redacted if redacted is not None else url


def redact_urls_in_text(
    text: str,
    *,
    redactor: Redactor | None = None,
) -> str:
    """Redact complete scheme-prefixed URL spans embedded in prose.

    This helper is explicit and URL-only: surrounding text is never scanned
    for secret-looking names or values. Only the redactor's ``secret_names``
    apply.
    """
    context = _RedactionContext.of(redactor or Redactor())
    return _redact_urls_in_text_with_context(text, context)


def redact_argv(
    args: Sequence[str],
    *,
    redactor: Redactor | None = None,
) -> list[str]:
    """Redact a command line by the names of its long flags, as the fields of
    the same names are redacted.

    The value of a secret flag (``--api-key-secret``, or an exact
    ``secret_names`` entry) is replaced by ``***``. The value of a URL flag
    (``--proxy-url``, or an exact ``url_names`` entry) is scrubbed as a URL
    field is. Both hold for ``--flag=value`` and ``--flag value``. Everything
    else is preserved byte-for-byte.

    Free text is deliberately never scanned: a bare ``api_key_secret=sk-live``
    positional, or a secret-looking token after a non-secret flag, is left
    alone. AFDATA decides sensitivity from the *field name*, and argv is no
    exception — rename the flag rather than pattern-matching values.

    The token after a secret flag is masked whatever it looks like: a command
    line does not say whether the flag took a value, and a secret may begin with
    a dash. After a URL flag, a token that starts with ``--`` is read as the next
    flag, because no URL starts that way.

    Only long (``--``) flags are recognized, matching the convention's
    long-flags-only rule.

    Intended for CLIs that record their own invocation — startup diagnostics,
    audit trails, crash reports — where writing argv verbatim would put a
    credential in the log.

    A command line has no route, so ``reveal_at`` and ``foreign_at`` do not
    apply.
    """
    context = _RedactionContext.of(redactor or Redactor())
    out: list[str] = []
    # What the flag before this token says of its value.
    value_of: str | None = None
    for arg in args:
        previous, value_of = value_of, None
        is_flag = arg.startswith("--")
        if previous == "secret":
            # The token may itself be a protected flag, when the one before it
            # took no value; the token after it is then a value too.
            if is_flag:
                value_of = _protected_flag(arg[2:], context)
            arg = REDACTED_MARKER
        elif is_flag:
            name, inline, value = arg[2:].partition("=")
            protection = _protected_flag(name, context)
            if not inline:
                value_of = protection
            elif protection == "secret":
                arg = f"--{name}={REDACTED_MARKER}"
            elif protection == "url":
                arg = f"--{name}={_redact_url_field_value(value, context)}"
        elif previous == "url":
            arg = _redact_url_field_value(arg, context)
        out.append(arg)
    return out


def _protected_flag(name: str, context: _RedactionContext) -> str | None:
    """What a long flag's name says of its value: ``"secret"``, ``"url"`` or nothing.

    The name counts in its kebab-case spelling and in the snake_case field
    spelling the convention is defined in.
    """
    field = name.replace("-", "_")
    if context.is_secret_key(field) or context.is_secret_key(name):
        return "secret"
    if context.is_url_key(field) or context.is_url_key(name):
        return "url"
    return None


def normalize_utc_offset(value: str) -> str | None:
    """Normalize a fixed UTC offset string to "UTC" or ±HH:MM.

    ASCII whitespace around the offset is ignored. This helper handles fixed
    offsets only; IANA timezone names and DST rules are intentionally out of
    scope.
    """
    s = value.strip(ASCII_WHITESPACE)
    if s.lower() in ("utc", "z"):
        return "UTC"
    if not s or s[0] not in "+-":
        return None
    parsed = _parse_utc_offset_body(s[1:])
    if parsed is None:
        return None
    hours, minutes = parsed
    if hours > 23 or minutes > 59:
        return None
    if hours == 0 and minutes == 0:
        return "UTC"
    return f"{s[0]}{hours:02d}:{minutes:02d}"


def is_valid_rfc3339_date(value: str) -> bool:
    """Return true when value is an RFC 3339 full-date (YYYY-MM-DD)."""
    if not isinstance(value, str):
        return False
    if len(value) != 10 or value[4] != "-" or value[7] != "-":
        return False
    year = _parse_ascii_int(value[0:4])
    month = _parse_ascii_int(value[5:7])
    day = _parse_ascii_int(value[8:10])
    if year is None or month is None or day is None:
        return False
    return 1 <= month <= 12 and 1 <= day <= _days_in_month(year, month)


def is_valid_rfc3339_time(value: str) -> bool:
    """Return true when value is an RFC 3339 partial-time (HH:MM:SS[.fraction])."""
    if not isinstance(value, str):
        return False
    if len(value) < 8 or value[2] != ":" or value[5] != ":":
        return False
    hour = _parse_ascii_int(value[0:2])
    minute = _parse_ascii_int(value[3:5])
    second = _parse_ascii_int(value[6:8])
    if hour is None or minute is None or second is None:
        return False
    if hour > 23 or minute > 59 or second > 59:
        return False
    if len(value) == 8:
        return True
    fraction = value[9:]
    return (
        value[8] == "." and bool(fraction) and fraction.isascii() and fraction.isdigit()
    )


def is_valid_rfc3339(value: str) -> bool:
    """Return true when value is a complete RFC 3339 date-time.

    Composed from is_valid_rfc3339_date and is_valid_rfc3339_time: a full-date, a
    T/t separator, a partial-time (with optional fractional seconds), and a
    mandatory time-offset (Z/z or ±HH:MM with HH in 00..23 and MM in 00..59).
    The offset is required, so a bare 2026-02-14T10:30:00 is rejected; a space
    separator is rejected; and a leap second (:60) is rejected, matching
    is_valid_rfc3339_time. Non-ASCII input is rejected.
    """
    if not isinstance(value, str) or len(value) < 20 or not value.isascii():
        return False
    if not is_valid_rfc3339_date(value[0:10]):
        return False
    if value[10] not in ("T", "t"):
        return False
    rest = value[11:]
    if rest[-1] in ("Z", "z"):
        partial = rest[:-1]
    else:
        if len(rest) < 6 or not _is_rfc3339_numoffset(rest[-6:]):
            return False
        partial = rest[:-6]
    return is_valid_rfc3339_time(partial)


def _is_rfc3339_numoffset(offset: str) -> bool:
    if len(offset) != 6 or offset[0] not in ("+", "-") or offset[3] != ":":
        return False
    hours = _parse_ascii_int(offset[1:3])
    minutes = _parse_ascii_int(offset[4:6])
    if hours is None or minutes is None:
        return False
    return hours <= 23 and minutes <= 59


def is_valid_bcp47(value: str) -> bool:
    """Return true when value is a structurally well-formed BCP 47 language tag.

    A grammar-level check, not a registry lookup: hyphen-separated ASCII-alphanumeric
    subtags (each 1-8 chars) whose primary subtag is a 2-3 letter language code or the
    x/i privateuse/grandfathered lead. Rejects the POSIX underscore form (zh_CN), empty
    or misplaced hyphens, non-ASCII, and out-of-range primaries such as chinese. Does
    not verify that subtags are registered with IANA.
    """
    if not isinstance(value, str) or not value:
        return False
    subtags = value.lower().split("-")
    if ("x" in subtags and subtags.index("x") == len(subtags) - 1) or subtags == ["i"]:
        return False
    for index, subtag in enumerate(value.split("-")):
        if not (1 <= len(subtag) <= 8) or not subtag.isascii() or not subtag.isalnum():
            return False
        if index == 0:
            is_language = 2 <= len(subtag) <= 3 and subtag.isalpha()
            is_special = subtag.lower() in ("x", "i")
            if not is_language and not is_special:
                return False
    return True


def _parse_utc_offset_body(body: str) -> tuple[int, int] | None:
    if not body:
        return None
    if ":" in body:
        parts = body.split(":")
        if len(parts) != 2:
            return None
        hours, minutes = parts
        if not hours or len(hours) > 2 or len(minutes) != 2:
            return None
        if not (
            hours.isascii()
            and minutes.isascii()
            and hours.isdigit()
            and minutes.isdigit()
        ):
            return None
        return int(hours), int(minutes)
    if not (body.isascii() and body.isdigit()):
        return None
    if len(body) in (1, 2):
        return int(body), 0
    if len(body) == 4:
        return int(body[:2]), int(body[2:])
    return None


def _parse_ascii_int(value: str) -> int | None:
    if not value or not (value.isascii() and value.isdigit()):
        return None
    return int(value)


def _days_in_month(year: int, month: int) -> int:
    if month in (1, 3, 5, 7, 8, 10, 12):
        return 31
    if month in (4, 6, 9, 11):
        return 30
    if month == 2:
        return 29 if _is_leap_year(year) else 28
    return 0


def _is_leap_year(year: int) -> bool:
    return year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)


# ═══════════════════════════════════════════
# Secret Redaction
# ═══════════════════════════════════════════


# What trimming an identifier removes. ``str.strip()`` alone follows Unicode,
# and each language's idea of that differs.
ASCII_WHITESPACE = " \t\n\r\f"
MAX_DEPTH = 256
MAX_DEPTH_MARKER = "<afdata:max-depth>"
# The scalar every redacted span, value, and subtree is replaced with.
REDACTED_MARKER = "***"


def _exact_scalar(value: Any) -> Any:
    """Normalize a str/int instance to the exact builtin type.

    An enum with a ``str``/``int`` mix-in (``class Level(str, Enum)``) *is* a
    ``str``/``int``, so it flows through this module untouched — but its
    ``__str__``/``__format__`` render the member (``LogLevel.INFO``), not the
    value (``info``). JSON serialization reads the underlying value, so the same
    member would come out as ``"info"`` in JSON and ``LogLevel.INFO`` wherever
    a renderer f-string-interpolates it. Reading the raw payload through the
    *unbound* ``str.__str__``/``int`` (never the member's own override) settles
    that here, once, for every renderer downstream — and keeps the answer stable
    across Python versions, which have moved mix-in enum ``str()`` more than
    once.
    """
    if type(value) is str or type(value) is int:
        return value
    if isinstance(value, str):
        return str.__str__(value)
    return int(value)


def _unicode_scalar_text(value: str) -> str:
    return re.sub(r"[\ud800-\udfff]", "\ufffd", value)


def _sanitize_for_json(
    value: Any, stack: set[int] | None = None, depth: int = 0
) -> Any:
    if depth >= MAX_DEPTH:
        return MAX_DEPTH_MARKER
    if stack is None:
        stack = set()

    # bool first: it is an int subclass, and must stay a bool rather than be
    # normalized to 1/0 by _exact_scalar.
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, str):
        return _unicode_scalar_text(_exact_scalar(value))
    if isinstance(value, int):
        return _exact_scalar(value)
    if isinstance(value, float):
        if math.isfinite(value):
            return value
        return "<unsupported:number>"
    if isinstance(value, _RawNumber):
        return value
    if isinstance(value, Decimal):
        if value.is_finite():
            return _RawNumber(str(value))
        return "<unsupported:number>"
    if isinstance(value, BaseException):
        return _unicode_scalar_text(str(value))
    if isinstance(value, datetime):
        if value.utcoffset() is None:
            return "<unsupported:datetime>"
        try:
            utc = value.astimezone(timezone.utc).replace(tzinfo=None)
        except OverflowError:
            return "<unsupported:datetime>"
        text = utc.isoformat()
        return (text.rstrip("0").rstrip(".") if utc.microsecond else text) + "Z"
    if isinstance(value, (bytes, bytearray, memoryview)):
        return base64.b64encode(bytes(value)).decode("ascii")

    if isinstance(value, dict):
        obj_id = id(value)
        if obj_id in stack:
            return "<unsupported:circular>"
        stack.add(obj_id)
        out: dict[str, Any] = {}
        for k, v in value.items():
            if isinstance(k, str):
                key = _unicode_scalar_text(_exact_scalar(k))
            elif isinstance(k, int) and not isinstance(k, bool):
                key = str(_exact_scalar(k))
            else:
                stack.remove(obj_id)
                return "<unsupported:dict>"
            out[key] = _sanitize_for_json(v, stack, depth + 1)
        stack.remove(obj_id)
        return out

    if isinstance(value, (list, tuple, set, frozenset)):
        obj_id = id(value)
        if obj_id in stack:
            return "<unsupported:circular>"
        stack.add(obj_id)
        out = [_sanitize_for_json(item, stack, depth + 1) for item in value]
        stack.remove(obj_id)
        if isinstance(value, (set, frozenset)):
            out.sort(key=lambda item: _compact_json(item).encode("utf-16-be"))
        return out

    return f"<unsupported:{type(value).__name__}>"


@dataclass(frozen=True)
class _RedactionContext:
    """Internal redaction context: exact secret-name and URL-name sets."""

    secret_names: frozenset[str] = frozenset()
    url_names: frozenset[str] = frozenset()

    @classmethod
    def of(cls, redactor: Redactor) -> _RedactionContext:
        return cls(
            secret_names=frozenset(redactor.secret_names),
            url_names=frozenset(redactor.url_names),
        )

    def is_secret_key(self, key: str) -> bool:
        return is_secret_name(key) or key in self.secret_names

    def is_url_key(self, key: str) -> bool:
        return is_url_name(key) or key in self.url_names


# What is left, at one node, of each marked route that agrees with the steps
# taken to get there.
_Routes = tuple  # tuple[tuple[str | None, ...], ...]


def _routes(marked: Sequence[Sequence[str | None]]) -> _Routes:
    """The marked routes, seen from the root of a value."""
    return tuple(tuple(route) for route in marked)


def _enter_routes(ahead: _Routes, step: str | None) -> _Routes:
    """The routes ahead of an object member, or of an array element (None)."""
    return tuple(route[1:] for route in ahead if route and route[0] == step)


@dataclass(frozen=True)
class _Walk:
    """The structured walk standing at one node, with everything the names above
    it decided. Redacting a whole value and judging a node by its route are the
    same walk, so the two cannot disagree."""

    context: _RedactionContext
    # The foreign regions and the revealed fields still ahead.
    regions: _Routes
    reveal: _Routes
    depth: int
    # Below a URL field: strings are scrubbed.
    in_url: bool
    # In a foreign region: names are not read.
    foreign: bool

    @classmethod
    def root(cls, redactor: Redactor) -> _Walk:
        context = _RedactionContext.of(redactor)
        regions = _routes(redactor.foreign_at)
        reveal = _routes(redactor.reveal_at)
        return cls(context, regions, reveal, 0, False, () in regions)

    def masks(self, step: str | None) -> bool:
        """Whether entering ``step`` hides what is there."""
        return (
            step is not None
            and not self.foreign
            and self.context.is_secret_key(step)
            and (step,) not in self.reveal
        )

    def enter(self, step: str | None) -> _Walk:
        regions = _enter_routes(self.regions, step)
        return _Walk(
            self.context,
            regions,
            _enter_routes(self.reveal, step),
            self.depth + 1,
            self.in_url
            or (
                not self.foreign
                and step is not None
                and self.context.is_url_key(step)
            ),
            self.foreign or () in regions,
        )

    def is_settled(self) -> bool:
        """Whether nothing at or below this node can change."""
        return self.foreign and not self.in_url

    def is_too_deep(self) -> bool:
        return self.depth >= MAX_DEPTH and not self.is_settled()

    def redact(self, value: Any) -> Any:
        """Redact ``value``, changing containers in place, and return it or
        what replaces it."""
        if self.is_settled():
            return value
        if self.is_too_deep():
            return MAX_DEPTH_MARKER
        if isinstance(value, dict):
            for key, child in value.items():
                if not self.masks(key):
                    value[key] = self.enter(key).redact(child)
                elif child is not None:
                    # A null secret is an absent secret. Masking it would
                    # manufacture the appearance of a configured credential —
                    # readers cannot tell "***"-because-set from
                    # "***"-because-null. Redaction hides a value that exists;
                    # it does not invent one.
                    value[key] = REDACTED_MARKER
        elif isinstance(value, list):
            element = self.enter(None)
            for index, item in enumerate(value):
                value[index] = element.redact(item)
        elif isinstance(value, str) and self.in_url:
            return _redact_url_field_value(value, self.context)
        return value


# ═══════════════════════════════════════════
# URL-aware Secret Redaction
# ═══════════════════════════════════════════


def _redact_url_in_str(
    s: str, context: _RedactionContext, depth: int = 0
) -> str | None:
    """Redact secret components of a single URL string.

    Returns the redacted string when ``s`` is a processable URL, or None when it
    is not (so callers keep the original). Only secret spans change; every other
    byte is preserved.
    """
    # Fast path + precondition: a single, whitespace-free, scheme-prefixed URL.
    if "://" not in s or not _is_single_url(s):
        return None
    # Bound recursive redirect inspection, failing closed before stack growth.
    if depth >= 16:
        return REDACTED_MARKER
    scheme_sep = s.find("://")
    scheme = s[:scheme_sep]
    rest = s[scheme_sep + 3 :]

    # Authority runs from after "://" to the first '/', '?', or '#'.
    auth_end = len(rest)
    for i, c in enumerate(rest):
        if c in "/?#":
            auth_end = i
            break
    # An unencoded '?' or '#' inside a password ends that authority early and
    # leaves the rest of the password in the query or fragment. When a ':'
    # precedes that early end and an '@' follows it before the first '/', the
    # userinfo runs to that '@' — how libpq reads such a connection string.
    first_slash = rest.find("/")
    if first_slash == -1:
        first_slash = len(rest)
    at = rest.rfind("@", 0, first_slash)
    if ":" in rest[:auth_end] and at > auth_end:
        auth_end = len(rest)
        for i in range(at, len(rest)):
            if rest[i] in "/?#":
                auth_end = i
                break
    authority = rest[:auth_end]
    remainder = rest[auth_end:]

    # An unencoded '/' inside a password ends the authority at a "port" that
    # is not a number, with the '@' somewhere after it. Where the password
    # ends cannot be known, so the whole value is replaced.
    if "@" not in authority and _has_non_numeric_port(authority) and "@" in remainder:
        return REDACTED_MARKER

    new_authority = _redact_userinfo_password(authority)

    return (
        f"{scheme}://{new_authority}{_redact_reference_tail(remainder, context, depth)}"
    )


def _redact_reference_tail(
    remainder: str, context: _RedactionContext, depth: int
) -> str:
    """Redact secret-named parameters of a ``path[?query][#fragment]`` tail.

    The tail of an absolute URL and a whole relative reference
    (``/cb?code_secret=x``, ``?code_secret=x``) share this one rule: a relative
    ``_url`` value must not carry a secret that the same value spelled with a
    scheme and host would have lost.
    """
    # `remainder` is `path[?query][#fragment]`; '#' ends the query, so split the
    # fragment off first and the query out of what is left.
    before_fragment, hash_sep, fragment = remainder.partition("#")
    path, question_sep, query = before_fragment.partition("?")
    if question_sep:
        new_before_fragment = f"{path}?{_redact_query(query, context, depth)}"
    else:
        new_before_fragment = before_fragment
    # A fragment gets the same treatment as the query: `k=v&k=v` after the '#'
    # is exactly how an OAuth implicit-flow response hands back a token, so a
    # secret-named fragment parameter must not survive where the identically
    # named query parameter would not. A fragment that is not in that shape has
    # no '=' in its segments and passes through byte-for-byte.
    # A hash route (`#/cb?k=v`) carries its parameters after its first '?',
    # while a form reader keeps that '?' inside a value; redact both readings:
    # the fragment as parameters first, so a secret value absorbs its '?',
    # then whatever follows the first '?' that survives.
    if not hash_sep:
        new_fragment = ""
    else:
        params = _redact_query(fragment, context, depth)
        route, route_sep, route_query = params.partition("?")
        if route_sep:
            new_fragment = f"#{route}?{_redact_query(route_query, context, depth)}"
        else:
            new_fragment = f"#{params}"

    return f"{new_before_fragment}{new_fragment}"


def _redact_urls_in_text_with_context(text: str, context: _RedactionContext) -> str:
    output: list[str] = []
    copied_through = 0
    search_from = 0
    while True:
        span = _next_scheme_url_span(text, search_from)
        if span is None:
            break
        start, end = span
        output.append(text[copied_through:start])
        url = text[start:end]
        output.append(_redact_url_in_str(url, context) or url)
        copied_through = end
        search_from = end
    if not output:
        return text
    output.append(text[copied_through:])
    return "".join(output)


def _next_scheme_url_span(text: str, start_at: int) -> tuple[int, int] | None:
    start = start_at
    while start < len(text):
        # Only consider the head of a maximal scheme-character run: a scheme
        # cannot begin mid-run, so a position whose predecessor is a scheme
        # character was already covered by the run that contains it.
        if start == 0 or not _is_scheme_character(text[start - 1]):
            scheme_end = start
            while scheme_end < len(text) and _is_scheme_character(text[scheme_end]):
                scheme_end += 1
            # A scheme must start with a letter, but the run need not: prose like
            # "2https://h/?token_secret=x" glues a digit onto the URL. Retry from
            # the first letter *inside* the run instead of abandoning the span --
            # giving up there fails open and leaks the whole query.
            scheme_start = next(
                (
                    i
                    for i in range(start, scheme_end)
                    if text[i].isascii() and text[i].isalpha()
                ),
                None,
            )
            if scheme_start is not None and text.startswith("://", scheme_end):
                end = scheme_end + 3
                while (
                    end < len(text)
                    and not _is_span_terminator_whitespace(text[end])
                    and not _is_text_url_delimiter(text[end])
                ):
                    end += 1
                while end > scheme_end + 3 and _is_trailing_text_url_punctuation(
                    text[end - 1]
                ):
                    end -= 1
                if end > scheme_end + 3:
                    return scheme_start, end
        start += 1
    return None


def _is_scheme_character(character: str) -> bool:
    return character.isascii() and (character.isalnum() or character in "+-.")


# Characters that end a URL span in prose: the Unicode White_Space property,
# written out here instead of delegated to ``str.isspace()``.
#
# The four AFDATA implementations must cut the span at the same byte, and each
# language's native predicate covers a different set -- ``str.isspace()`` counts
# U+001C-U+001F, JS ``\s`` counts U+FEFF but not U+0085, Rust and Go count
# neither. Divergence is a defect in both directions: ending a span early leaves
# the rest of the query readable, and ending it late pulls the following prose
# into the URL, where redacting the parameter it lands in deletes it. So the set
# is enumerated, and it is generous -- a redaction helper exists to keep a log
# line readable, so anything a human reads as a space must end the URL.
#
# Two exclusions are deliberate, not oversights:
#   * U+FEFF (zero-width no-break space) is not White_Space. Treating it as one
#     would cut a URL carrying it short and leave the secret after it in the
#     clear -- the exact leak JS ``\s`` used to cause here.
#   * U+001C-U+001F (the file/group/record/unit separators) are not White_Space
#     either; only ``str.isspace()`` counted them.
#
# This is a different question from :func:`_is_single_url`, which asks whether a
# whole string is one URL and stays ASCII-only. A span this scanner produces
# contains no whitespace at all, so it satisfies that stricter gate either way.
_SPAN_TERMINATOR_WHITESPACE = frozenset(
    "\u0009\u000a\u000b\u000c\u000d\u0020"  # TAB, LF, VT, FF, CR, SPACE
    "\u0085\u00a0\u1680"  # NEL, NBSP, OGHAM SPACE MARK
    "\u2000\u2001\u2002\u2003\u2004\u2005"  # EN QUAD .. FOUR-PER-EM SPACE
    "\u2006\u2007\u2008\u2009\u200a"  # SIX-PER-EM SPACE .. HAIR SPACE
    "\u2028\u2029"  # LINE SEPARATOR, PARAGRAPH SEPARATOR
    "\u202f\u205f\u3000"  # NARROW NBSP, MEDIUM MATH SPACE, IDEOGRAPHIC SPACE
)


def _is_span_terminator_whitespace(character: str) -> bool:
    return character in _SPAN_TERMINATOR_WHITESPACE


def _is_text_url_delimiter(character: str) -> bool:
    return character in "\"'<>`，。；！？）》】」』"


def _is_trailing_text_url_punctuation(character: str) -> bool:
    return character in ".,;!)]}，。；！）》】"


def _redact_url_field_value(s: str, context: _RedactionContext) -> str:
    """Redact one string held by a URL field.

    Surrounding whitespace is no part of the URL and is written back as it was;
    a value that cannot be read is replaced whole, whitespace included.
    """
    whitespace = "".join(_SPAN_TERMINATOR_WHITESPACE)
    start = len(s) - len(s.lstrip(whitespace))
    url = s[start:].rstrip(whitespace)
    if any(_is_span_terminator_whitespace(c) for c in url):
        return REDACTED_MARKER
    redacted = _redact_url_in_str(url, context)
    if redacted == REDACTED_MARKER:
        return redacted
    if redacted is None:
        if ("@" in url or "://" in url) and not _is_mailto_address(url):
            return REDACTED_MARKER
        redacted = _redact_reference_tail(url, context, 0)
    return s[:start] + redacted + s[start + len(url) :]


def _is_mailto_address(url: str) -> bool:
    """Whether ``url`` is a ``mailto`` URL naming an address, whose ``@`` is no
    credential sigil."""
    if url[:7].lower() != "mailto:":
        return False
    address = re.split("[?#]", url[7:], maxsplit=1)[0]
    return ":" not in address and "//" not in address


def _redact_userinfo_password(authority: str) -> str:
    """Replace the userinfo password (``user:pass@``) with ``***``.

    Preserves the username. Authority without ``@``, or userinfo without ``:``,
    is unchanged.
    """
    at = authority.rfind("@")
    if at == -1:
        return authority
    userinfo = authority[:at]
    colon = userinfo.find(":")
    if colon == -1:
        return authority
    return f"{authority[:colon]}:{REDACTED_MARKER}{authority[at:]}"


def _redact_query(query: str, context: _RedactionContext, depth: int) -> str:
    """Redact the values of secret-named query parameters.

    Preserves the raw bytes of every other segment (keys, benign values,
    encoding, ordering, separators). Also drives fragment bodies, which carry
    the same ``k=v&k=v`` shape.
    """
    segments = []
    for segment in query.split("&"):
        eq = segment.find("=")
        if eq == -1:
            segments.append(segment)
            continue
        raw_key = segment[:eq]
        # Form-decode the name ('+' -> space, percent-decode) for the check.
        name = unquote_plus(raw_key)
        if context.is_secret_key(name):
            segments.append(f"{raw_key}={REDACTED_MARKER}")
            continue
        # A redirect target carries its own parameters: redact a nested URL in
        # place, or the whole value when it arrived encoded.
        raw_value = segment[eq + 1 :]
        value = unquote_plus(raw_value)
        redacted = _redact_url_in_str(value, context, depth + 1)
        if (
            redacted is None
            and ("?" in value or "#" in value)
            and "@" not in value
            and "://" not in value
            and not any(_is_span_terminator_whitespace(c) for c in value)
        ):
            redacted = (
                REDACTED_MARKER
                if depth + 1 >= 16
                else _redact_reference_tail(value, context, depth + 1)
            )
        if redacted is not None and redacted != value:
            if value == raw_value:
                segments.append(f"{raw_key}={redacted}")
            else:
                segments.append(f"{raw_key}={REDACTED_MARKER}")
        else:
            segments.append(segment)
    return "&".join(segments)


def _has_non_numeric_port(authority: str) -> bool:
    """True when the authority's text after its last ':' is not a port number.

    A bracketed IPv6 literal without a port ends in ']' and has none.
    """
    colon = authority.rfind(":")
    if colon == -1 or authority.endswith("]"):
        return False
    return not all("0" <= c <= "9" for c in authority[colon + 1 :])


def _is_single_url(s: str) -> bool:
    """True when ``s`` is a single bare URL, not a URL embedded in prose.

    It must begin with a URL scheme (ALPHA *(ALPHA / DIGIT / "+" / "-" / ".")
    "://") and contain no ASCII whitespace.
    """
    if any(c in " \t\n\r\f\v" for c in s):
        return False
    if not s or not (s[0].isascii() and s[0].isalpha()):
        return False
    i = 1
    n = len(s)
    while i < n:
        c = s[i]
        if c.isascii() and (c.isalnum() or c in "+-."):
            i += 1
        else:
            break
    return s[i:].startswith("://")


# ═══════════════════════════════════════════
# Canonical Number Form
# ═══════════════════════════════════════════


def _number_str(value: float) -> str:
    """Render a number canonically for YAML/plain output."""
    if isinstance(value, float):
        return _number_literal_str(repr(value))
    return str(value)


def _number_literal_str(literal: str) -> str:
    """Render a number's literal canonically for YAML/plain output: a float
    literal whose value is an integer below 1e21 in magnitude renders as that
    integer (``3.0`` -> ``3``, ``-0.0`` -> ``-0``); anything else keeps its
    digits, placed by ``_place_decimal_point``. Native floats (via ``repr``)
    and decoded literals share this, and it works on the text so a digit is
    never lost to a float64 round trip."""
    integral = _integral_float_text(literal)
    if integral is not None:
        return integral
    placed = _place_decimal_point(literal)
    return placed if placed is not None else _normalize_exponent(literal)


_I64_MIN = -(2**63)
_I64_MAX = 2**63 - 1


def _place_decimal_point(literal: str) -> str | None:
    """Spell a non-integral float literal with the notation ECMAScript's
    ``Number#toString`` picks: positional when the value lies in [1e-6, 1e21),
    exponent form otherwise. ``repr`` switches below 1e-4 and the other SDKs'
    native formatters elsewhere, so the choice is made here, on the digits as
    written. ``None`` for integer literals and exponents beyond i64, which keep
    their spelling."""
    if not any(c in literal for c in ".eE"):
        return None
    sign = "-" if literal.startswith("-") else ""
    unsigned = literal[1:] if sign else literal
    mantissa, *exponent = re.split("[eE]", unsigned, maxsplit=1)
    whole, _, fraction = mantissa.partition(".")
    digits = whole + fraction
    significant = digits.lstrip("0")
    if not significant:
        return None
    exponent_text = exponent[0] if exponent else "0"
    shape = re.fullmatch(r"([+-]?)0*([0-9]*)", exponent_text)
    if shape is None or not exponent_text.lstrip("+-") or len(shape.group(2)) > 19:
        return None
    exp = int(shape.group(1) + (shape.group(2) or "0"))
    # point: how many significant digits precede the decimal point.
    point = len(whole) - (len(digits) - len(significant)) + exp
    if not (
        _I64_MIN <= exp <= _I64_MAX and _I64_MIN <= point - 1 and point <= _I64_MAX
    ):
        return None
    if 1 <= point <= 21:
        integer, rest = significant[:point], significant[point:]
        if not rest:
            return None
        text = f"{integer}.{rest}"
    elif -5 <= point <= 0:
        text = "0." + "0" * -point + significant
    else:
        scale = point - 1
        rest = f".{significant[1:]}" if len(significant) > 1 else ""
        text = f"{significant[0]}{rest}e{'-' if scale < 0 else '+'}{abs(scale)}"
    return sign + text


def _integral_float_text(literal: str) -> str | None:
    if not any(c in literal for c in ".eE"):
        return None
    negative = literal.startswith("-")
    unsigned = literal[1:] if negative else literal
    mantissa, *exponent = re.split("[eE]", unsigned, maxsplit=1)
    whole, _, fraction = mantissa.partition(".")
    digits = whole + fraction
    if not digits.strip("0"):
        return "-0" if negative else "0"
    try:
        exp = int(exponent[0]) if exponent else 0
    except ValueError:
        return None
    point = len(whole) + exp
    split = min(max(point, 0), len(digits))
    if any(d != "0" for d in digits[split:]):
        return None
    padding = min(max(point - len(digits), 0), 22)
    integer = (digits[:split] + "0" * padding).lstrip("0")
    if len(integer) > 21:
        return None
    return ("-" if negative else "") + (integer or "0")


def _normalize_exponent(s: str) -> str:
    if "e" not in s and "E" not in s:
        return s
    mantissa, exp = re.split("[eE]", s, maxsplit=1)
    # An unsigned exponent is positive; spell it like repr() does (e+23).
    sign = "+"
    if exp.startswith(("+", "-")):
        sign, exp = exp[0], exp[1:]
    exp = exp.lstrip("0") or "0"
    return f"{mantissa}e{sign}{exp}"


# ═══════════════════════════════════════════
# YAML Rendering
# ═══════════════════════════════════════════


def _render_yaml_raw(value: Any, indent: int, lines: list[str]) -> None:
    prefix = "  " * indent
    if isinstance(value, dict):
        if not value:
            lines.append(f"{prefix}{{}}")
        for key in _sorted_object_keys(value):
            _render_yaml_field_raw(prefix, key, value[key], indent, lines)
    elif isinstance(value, list):
        if not value:
            lines.append(f"{prefix}[]")
        _render_yaml_array_raw(value, indent, lines)
    else:
        lines.append(f"{prefix}{_yaml_scalar(value)}")


def _render_yaml_field_raw(
    prefix: str, key: str, value: Any, indent: int, lines: list[str]
) -> None:
    if isinstance(value, dict):
        if value:
            lines.append(f"{prefix}{_yaml_key(key)}:")
            _render_yaml_raw(value, indent + 1, lines)
        else:
            lines.append(f"{prefix}{_yaml_key(key)}: {{}}")
    elif isinstance(value, list):
        if value:
            lines.append(f"{prefix}{_yaml_key(key)}:")
            _render_yaml_array_raw(value, indent + 1, lines)
        else:
            lines.append(f"{prefix}{_yaml_key(key)}: []")
    else:
        lines.append(f"{prefix}{_yaml_key(key)}: {_yaml_scalar(value)}")


def _render_yaml_array_raw(arr: list[Any], indent: int, lines: list[str]) -> None:
    prefix = "  " * indent
    for item in arr:
        if isinstance(item, dict):
            if item:
                lines.append(f"{prefix}-")
                _render_yaml_raw(item, indent + 1, lines)
            else:
                lines.append(f"{prefix}- {{}}")
        elif isinstance(item, list):
            if item:
                lines.append(f"{prefix}-")
                _render_yaml_array_raw(item, indent + 1, lines)
            else:
                lines.append(f"{prefix}- []")
        else:
            lines.append(f"{prefix}- {_yaml_scalar(item)}")


def _escape_yaml_str(s: str) -> str:
    escaped = []
    short = {
        "\\": "\\\\",
        '"': '\\"',
        "\n": "\\n",
        "\r": "\\r",
        "\t": "\\t",
        "\b": "\\b",
        "\f": "\\f",
        "\v": "\\v",
        "\0": "\\0",
    }
    for character in s:
        if character in short:
            escaped.append(short[character])
        elif (
            ord(character) <= 0x1F
            or 0x7F <= ord(character) <= 0x9F
            or character in "\u2028\u2029\ufffe\uffff"
        ):
            escaped.append(f"\\u{ord(character):04x}")
        else:
            escaped.append(character)
    return "".join(escaped)


def _yaml_key(key: str) -> str:
    if re.fullmatch(r"[A-Za-z0-9_.-]+", key) and not _is_ambiguous_yaml_key(key):
        return key
    return f'"{_escape_yaml_str(key)}"'


def _is_ambiguous_yaml_key(key: str) -> bool:
    if key.lower() in {"true", "false", "null", "~", ".nan", ".inf", "+.inf", "-.inf"}:
        return True
    unsigned = key[1:] if key.startswith(("+", "-")) else key
    return (
        unsigned.lower() in {"inf", "infinity", "nan"}
        or re.fullmatch(r"[-+]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][-+]?[0-9]+)?", key)
        is not None
        or re.fullmatch(r"0x[0-9a-fA-F]+|0o[0-7]+", key) is not None
    )


def _yaml_scalar(value: Any) -> str:
    if isinstance(value, str):
        return f'"{_escape_yaml_str(value)}"'
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return _number_str(value)
    if isinstance(value, _RawNumber):
        # Decoded number: its exact digits, in the same canonical form a
        # native number gets.
        return _number_literal_str(value.literal)
    if isinstance(value, (dict, list)):
        return f'"{_escape_yaml_str(_compact_json(value))}"'
    return f'"{_escape_yaml_str(str(value))}"'


# ═══════════════════════════════════════════
# Plain Rendering
# ═══════════════════════════════════════════


def _collect_plain_pairs(value: Any, path: str, pairs: list[tuple[str, str]]) -> None:
    """Flatten nonempty objects into dotted paths; everything else is one leaf."""
    if isinstance(value, dict) and value:
        for key, child in value.items():
            segment = _plain_segment(key)
            _collect_plain_pairs(child, f"{path}.{segment}" if path else segment, pairs)
    else:
        pairs.append((path, _compact_json(value)))


def _plain_segment(key: str) -> str:
    """A key as one path segment: bare when it is ASCII letters, digits, ``_``
    and ``-``, and a JSON string otherwise, so ``{"a.b": 1}`` and
    ``{"a": {"b": 1}}`` differ."""
    if re.fullmatch(r"[A-Za-z0-9_-]+", key):
        return key
    return _compact_json(key)


def _sorted_object_keys(d: dict) -> list[str]:
    return sorted(d.keys(), key=_utf16_sort_key)


def _utf16_sort_key(s: str) -> bytes:
    return s.encode("utf-16-be", "surrogatepass")


def _quoted(name: Any) -> str:
    """``name`` as a JSON string, which is how a message quotes a name: the same
    in every SDK, and as the name stands in the document."""
    return json.dumps(str(name), ensure_ascii=False)


def _compact_json(value: Any) -> str:
    """Compact JSON with sorted keys and every number in the canonical number
    form, so a ``1.0`` reads ``1`` and a decoded ``1e5`` reads ``100000`` in
    every SDK rather than in each runtime's own JSON spelling. ``value`` is
    already JSON-safe."""
    if isinstance(value, dict):
        return (
            "{"
            + ",".join(
                f"{_compact_json(k)}:{_compact_json(value[k])}"
                for k in _sorted_object_keys(value)
            )
            + "}"
        )
    if isinstance(value, list):
        return "[" + ",".join(_compact_json(item) for item in value) + "]"
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    # The other scalars are spelled as in YAML.
    return _yaml_scalar(value)
