# Agent-First Data for Python

```bash
pip install agent-first-data
```

```python
from agent_first_data import json_result, render, OutputFormat

value = json_result(
    {
        "api_key_secret": "sk-123",
        "latency_ms": 1280,
        "db_url": "postgres://user:p@ss@db/app?token_secret=abc",
    }
).build()

print(render(value, OutputFormat.JSON))
print(render(value, OutputFormat.PLAIN))
```

A command writes its events through the emitter, which sends each one to the right
stream and hands back the exit code:

```python
import sys

from agent_first_data import (
    CliEmitter,
    OutputFormat,
    OutputTo,
    build_cli_error,
    json_error,
)


def main(argv):
    emitter = CliEmitter.from_output_to(OutputTo.SPLIT, OutputFormat.JSON)
    if len(argv) != 1:
        usage = build_cli_error("expected one FILE", "pass the file to count")
        return emitter.finish(usage, 2)
    try:
        with open(argv[0], "rb") as file:
            line_count = sum(1 for _ in file)
    except OSError:
        failure = json_error("file_unreadable", "cannot read the file")
        return emitter.finish(failure.field("file", argv[0]).build(), 1)
    return emitter.finish_result({"file": argv[0], "line_count": line_count})


sys.exit(main(sys.argv[1:]))
```

Useful names use Python casing: `render` (the single value x format x redactor -> str entry point; takes an `OutputFormat` and an optional keyword-only `redactor=`), `Redactor`, `redacted_value`, `redact_url_secrets`, `redact_urls_in_text`, `redact_argv`, `normalize_utc_offset`, `is_valid_rfc3339_date`, `is_valid_rfc3339_time`, `is_valid_rfc3339`, `is_valid_bcp47`, `is_valid_slug`, `OutputFormat.parse`, `LogFilters`, `build_cli_error`, `build_cli_version`, `CliEmitter`, `decode_protocol_event`.

## Behavior Notes

- `Redactor(reveal_at=...)` reveals the one secret field at that route, for a value a caller asked to be handed. A route is spelled as for `foreign_at` and starts at the root of the value being redacted: for an event an emitter writes, `["result", "token_secret"]`. The same name anywhere else stays masked, what the field holds is redacted by its own names, and URL parameters and argv receive no exemption.
- `Redactor(foreign_at=...)` marks data whose names follow somebody else's convention, such as query rows or another program's document. It is a sequence of routes, each a sequence of steps (a str for an object key, `None` for an array element); an empty route marks the whole value. Names inside a region are not read: nothing is masked or scrubbed. Names on the route to it, its own key included, keep their meaning. `render`, `redacted_value`, `redacted_value_at` and `is_secret_path` take the redactor; the argv and bare-URL helpers do not. Redaction has no off switch: a value whose names are not this program's own is a foreign region, and `foreign_at=[[]]` marks the whole of it.
- `decode_protocol_event` ignores top-level fields it does not know, so an event from a later version of the protocol still reads. Validation rejects them, because it checks a producer.
- `DecodedError.retryable` is `None` when the event does not say whether to retry, which is not the same as `False`.
- A command emits any number of `log`, `progress` and `data` events, then one `result` or `error`. `json_data` (or `CliEmitter.emit_data`) carries one part of the output the caller asked for; output that fits in one event stays a single `result`. `CliEmitter.split` writes `data` and `result` to the output writer and `error`, `progress` and `log` to the diagnostic writer; `CliEmitter.merged` writes every event to one writer in the order emitted.
- `validate_protocol_event` raises `Violation` (a `ValueError` with `rule_id`, a JSON `pointer` and `message`). `validate_protocol_stream` raises `ProtocolStreamInvalid` (also a `ValueError`), whose `violations` tuple lists every violation in stream order.
- Default redaction replaces every `_secret` or configured secret-name subtree with `***`, including objects and arrays.
- `_url` fields scrub userinfo passwords and secret-named query parameters; surrounding whitespace is set aside and written back as it was. A value that cannot be read becomes `***` as a whole: one with internal whitespace, or with an `@` or `://` that is not part of a clean scheme-prefixed URL. A `mailto:` address keeps its `@`, and its parameters are redacted like any other; with a `:` or `//` before the first `?` or `#` it is not an address. Whitespace is the explicit Unicode `White_Space` set the spec enumerates, not the language's native predicate.
- `Redactor.url_names` applies URL treatment to exact legacy field names
  and recurses through collections. `redact_urls_in_text` is explicit and scans
  only complete scheme URLs, never arbitrary prose secrets.
- YAML keeps original keys and values (structure-preserving, like JSON), sorting keys by UTF-16 code unit order and quoting/escaping unsafe keys and string scalars. Plain is the redacted JSON on one line: nonempty objects flatten into dotted paths and every other value is compact JSON, so strings are always quoted and `"5"`, `5`, `null` and `""` stay apart. A path segment is bare when it is only ASCII letters, digits, `_` and `-`, and a JSON string otherwise; pairs are sorted by path in UTF-16 code unit order. A value that is not a nonempty object prints as its compact JSON alone.
- Logging records use `kind:"log"` with a nested `log` payload and a separate `level` field, so error-level logs are not terminal protocol errors.
- `build_cli_error(message, hint?)` returns a CLI usage error with `error.retryable:false`.
- The error builder takes `retryable(flag)` (`None` leaves it unset, and anything but a bool is refused), `hint(text_or_none)` (`None` and `""` leave it unset), `field(name, value)`, `fields(mapping_or_dataclass)` and `trace(mapping)`; the first problem is raised by `build()` as a `Violation`. A value with no JSON form is not a problem: it is rendered by the same rules as in a result.
- `trace` accepts only a mapping. `json_result`, `json_data`, `json_progress` and `json_log` return an `EventBuilder`, whose `build()` cannot fail and whose `.trace()` raises the `Violation` itself. Builders write `trace` only when it has content. `timestamp_now()` and `timestamp_epoch_ms(ms)` record the time of the event as `trace.timestamp_epoch_ms`.
- Parse the command line with any parser the language offers. Report a usage error with `build_cli_error` and exit 2, and answer `--version` with `build_cli_version`. This library parses no arguments and starts no other program, so it needs no `afdata` command.

## Reference

- Formal cross-language contract: [spec/agent-first-data.md](https://github.com/agentfirstkit/agent-first-data/blob/main/spec/agent-first-data.md)
- Conformance fixtures: [spec/fixtures](https://github.com/agentfirstkit/agent-first-data/tree/main/spec/fixtures)
- Agent skill: [skills/agent-first-data/SKILL.md](https://github.com/agentfirstkit/agent-first-data/blob/main/skills/agent-first-data/SKILL.md)
