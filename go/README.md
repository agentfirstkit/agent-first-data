# Agent-First Data for Go

Requires Go 1.22 or later.

```bash
go get github.com/agentfirstkit/agent-first-data/go
```

```go
package main

import (
    "fmt"

    afdata "github.com/agentfirstkit/agent-first-data/go"
)

func main() {
    event := afdata.NewJSONResult(map[string]any{
        "api_key_secret": "sk-123",
        "latency_ms": 1280,
        "db_url": "postgres://user:p@ss@db/app?token_secret=abc",
    }).Build()
    value := event.Value()

    redactor := afdata.Redactor{}
    fmt.Println(afdata.Render(value, afdata.OutputFormatJSON, redactor))
    fmt.Println(afdata.Render(value, afdata.OutputFormatPlain, redactor))
}
```

A command writes its events through the emitter, which sends each one to the right
stream and hands back the exit code:

```go
package main

import (
    "bytes"
    "os"

    afdata "github.com/agentfirstkit/agent-first-data/go"
)

func run(args []string) int {
    emitter := afdata.NewCliEmitterFromOutputTo(afdata.OutputToSplit, afdata.OutputFormatJSON)
    if len(args) != 1 {
        return emitter.Finish(afdata.BuildCliError("expected one FILE", "pass the file to count"), 2)
    }
    text, err := os.ReadFile(args[0])
    if err != nil {
        failure, err := afdata.NewJSONError("file_unreadable", "cannot read the file").
            Field("file", args[0]).Build()
        if err != nil {
            panic(err)
        }
        return emitter.Finish(failure, 1)
    }
    return emitter.FinishResult(map[string]any{
        "file":       args[0],
        "line_count": bytes.Count(text, []byte("\n")),
    })
}

func main() {
    os.Exit(run(os.Args[1:]))
}
```

Useful names use Go casing: `Render` (the single `value × format × redactor → string` entry point), `OutputFormat`, `OutputTo`, `Redactor`, `RedactedValue`, `RedactURLSecrets`, `RedactURLsInText`, `RedactArgv`, `NormalizeUTCOffset`, `IsValidRFC3339Date`, `IsValidRFC3339Time`, `IsValidRFC3339`, `IsValidBCP47`, `IsValidSlug`, `ParseOutputFormat`, `NewLogFilters`, `ParseOutputTo`, `CliEmitter`, `BuildCliError`, `BuildCliVersion`, `ValidateProtocolEvent`, and `DecodeProtocolEvent`.

Extra names and foreign regions use the `Redactor` struct:

```go
r := afdata.Redactor{
    SecretNames: []string{"authorization"},
    URLNames: []string{"url", "relays"},
}
headers := map[string]any{"authorization": "abc"}
fmt.Println(afdata.Render(headers, afdata.OutputFormatJSON, r))
fmt.Println(r.URL("https://api.example.com/?authorization=abc"))
fmt.Println(r.URLsInText("see https://api.example.com/?authorization=abc"))
```

## Behavior Notes

- `Redactor.ForeignAt` marks values whose names were chosen elsewhere (query rows, a schema's definitions, another program's document). Each route uses the `ValueAt` step type: a non-nil entry is an object key, nil an array element, and an empty route is the whole value. Redaction has no off switch. Names inside a region are not read: nothing is masked or URL-scrubbed by them. Names on the route to the region, its own key included, keep their meaning. `URL`, `Argv` and `URLsInText` take no regions.
- A command emits any number of `log`, `progress` and `data` events, then one `result` or `error`. `NewJSONData` (or `CliEmitter.EmitData`) carries one part of the output the caller asked for; output that fits in one event stays a single `result`. `NewCliEmitterSplit` writes `data` and `result` to the output writer and `error`, `progress` and `log` to the diagnostic writer; `NewCliEmitterMerged` writes every event to one writer in the order emitted.
- `ValidateProtocolEvent` fails with a `*Violation` (`RuleID`, JSON `Pointer`, `Message`). `ValidateProtocolStream` fails with `Violations`, every violation in order; `errors.As` reaches either type.
- `Redactor.RevealAt` reveals the one secret field at that route, for a value a caller asked to be handed. A route is spelled as for `ForeignAt` and starts at the root of the value being redacted: for an event an emitter writes, `"result"` and then `"token_secret"`. The same name anywhere else stays masked, what the field holds is redacted by its own names, and URL parameters and argv receive no exemption.
- `DecodeProtocolEvent` ignores top-level fields it does not know, so an event from a later version of the protocol still reads. Validation rejects them, because it checks a producer.
- `DecodedError.Retryable` is nil when the event does not say whether to retry, which is not the same as `false`.
- Default redaction replaces every `_secret` or configured secret-name subtree with `***`, including objects and arrays.
- `_url` fields scrub userinfo passwords and secret-named query parameters. Surrounding whitespace is written back as it was. Internal whitespace, or an `@` or `://` in a value that is not a clean `scheme://` URL, redacts the whole field. A `mailto:` address (no `:` or `//` before the first `?` or `#`) keeps its `@`, and only its parameters are redacted. Whitespace is the explicit Unicode `White_Space` set the spec enumerates, not the language's native predicate.
- `NewJSONResult`, `NewJSONData`, `NewJSONProgress` and `NewJSONLog` return the same `*EventBuilder`, whose `Build` cannot fail.
- `Redactor.URLNames` applies URL treatment to exact legacy field names and
  recurses through collections. `RedactURLsInText` is explicit and scans only
  complete scheme URLs, never arbitrary prose secrets.
- YAML keeps original keys and values (structure-preserving, like JSON), sorting keys by UTF-16 code unit order and quoting/escaping unsafe keys and string scalars.
- Plain is the redacted JSON on one line. Nonempty objects flatten into dotted `path=value` pairs, sorted by path in UTF-16 code unit order and joined by one space; a key other than ASCII letters, digits, `_` and `-` is a JSON string in the path. Every other value, arrays and empty objects included, is its compact JSON, so strings are always quoted and null is `null`. Keys and values are never renamed or reformatted. A root that is not a nonempty object is written alone as compact JSON.
- Logging records use `kind:"log"` with a nested `log` payload and a separate `level` field, so error-level logs are not terminal protocol errors.
- `BuildCliError(message, hint)` returns a CLI usage error with `error.retryable:false`; an empty `hint` omits it.
- Builders take `trace` as a `map[string]any` and write it only when it has content. `TimestampNow()` and `TimestampEpochMs(ms)` record the time of the event as `trace.timestamp_epoch_ms`.
- The error builder is `Retryable(bool)` (written only when called), `Hint(string)` (empty leaves it unset), `Field`, `Fields` (a map or struct), `Trace`, and `Build`, which returns the first problem as a `*Violation`.
- Parse the command line with any parser the language offers. Report a usage error with `BuildCliError` and exit 2, and answer `--version` with `BuildCliVersion`. This library parses no arguments and starts no other program, so it needs no `afdata` command.

## Reference

- Formal cross-language contract: [spec/agent-first-data.md](https://github.com/agentfirstkit/agent-first-data/blob/main/spec/agent-first-data.md)
- Conformance fixtures: [spec/fixtures](https://github.com/agentfirstkit/agent-first-data/tree/main/spec/fixtures)
- Agent skill: [skills/agent-first-data/SKILL.md](https://github.com/agentfirstkit/agent-first-data/blob/main/skills/agent-first-data/SKILL.md)
