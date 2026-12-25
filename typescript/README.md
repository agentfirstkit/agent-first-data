# Agent-First Data for TypeScript

```bash
npm install agent-first-data
```

```typescript
import { jsonResult, render } from "agent-first-data";

const event = jsonResult({
  api_key_secret: "sk-123",
  latency_ms: 1280,
  db_url: "postgres://user:p@ss@db/app?token_secret=abc",
}).build();

console.log(render(event.toJSON(), "json"));
console.log(render(event.toJSON(), "plain"));
```

A command writes its events through the emitter, which sends each one to the right
stream and hands back the exit code:

```typescript
import { readFileSync } from "node:fs";
import { CliEmitter, buildCliError, jsonError } from "agent-first-data";

function main(args: string[]): number {
  const emitter = CliEmitter.fromOutputTo("split", "json");
  const [file, ...rest] = args;
  if (file === undefined || rest.length > 0) {
    return emitter.finish(buildCliError("expected one FILE", "pass the file to count"), 2);
  }
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch {
    return emitter.finish(jsonError("file_unreadable", "cannot read the file").field("file", file).build(), 1);
  }
  return emitter.finishResult({ file, line_count: text.split("\n").length - 1 });
}

process.exitCode = main(process.argv.slice(2));
```

Useful names use TypeScript casing: `render`, `redactedValue`, `redactUrlSecrets`, `redactUrlsInText`, `redactArgv`, `normalizeUtcOffset`, `isValidRfc3339Date`, `isValidRfc3339Time`, `isValidRfc3339`, `isValidBcp47`, `isValidSlug`, `decodeProtocolEvent`, `parseOutputFormat`, `LogFilters`, `buildCliError`, `buildCliVersion`, and `CliEmitter`.

## Behavior Notes

- Redaction has no off switch. Data whose names are not this program's own is a foreign region (below). A program that wants argv or a standalone URL as it is does not redact it.
- `Redactor.revealAt` reveals the one secret field at that route, for a value a caller asked to be handed. A route is spelled as for `foreignAt` and starts at the root of the value being redacted: for an event an emitter writes, `["result", "token_secret"]`. The same name anywhere else stays masked, what the field holds is redacted by its own names, and URL parameters and argv receive no exemption.
- `Redactor.foreignAt` marks foreign regions: data whose names were chosen elsewhere (query rows, a schema's definitions, another program's document). Each route is an array of steps, a string for an object key and `null` for an array element: `[["result", "rows", null]]`. Names inside a region are not read, so nothing there is masked or URL-scrubbed and every output keeps it as written; names on the route to it, its own key included, keep their meaning. An empty route marks the whole value. `redactedValue`, `redactedValueAt`, `isSecretPath` and `render` take the redactor; argv and bare-URL helpers have no structure for it.
- `decodeProtocolEvent` ignores top-level fields it does not know, so an event from a later version of the protocol still reads. Validation rejects them, because it checks a producer.
- `DecodedError.retryable` is `null` when the event does not say whether to retry, which is not the same as `false`.
- A command emits any number of `log`, `progress` and `data` events, then one `result` or `error`. `jsonData` (or `CliEmitter.emitData`) carries one part of the output the caller asked for; output that fits in one event stays a single `result`. `CliEmitter.split` writes `data` and `result` to the output writer and `error`, `progress` and `log` to the diagnostic writer; `CliEmitter.merged` writes every event to one writer in the order emitted.
- `validateProtocolEvent` throws a `Violation` (`ruleId`, `pointer` as a JSON Pointer, `message`). `validateProtocolStream` throws `ProtocolStreamInvalid`, whose `violations` lists every one in order.
- Default redaction replaces every `_secret` or configured secret-name subtree with `***`, including objects and arrays.
- `_url` fields scrub userinfo passwords and secret-named query parameters. Surrounding whitespace is set aside and written back unchanged. Internal whitespace, or an `@` or `://` in a value that is not a clean `scheme://` URL, redacts the whole field. Whitespace is the explicit Unicode `White_Space` set the spec enumerates, not the language's native predicate.
- A `mailto` URL in a `_url` field names an address, so its `@` is kept and its secret-named parameters are redacted, unless a `:` or `//` comes before the first `?` or `#`.
- `Redactor.urlNames` applies URL treatment to exact legacy field names
  and recurses through collections. `redactUrlsInText` is explicit and scans
  only complete scheme URLs, never arbitrary prose secrets.
- YAML keeps original keys and values (structure-preserving, like JSON), sorting keys by UTF-16 code unit order and quoting/escaping unsafe keys and string scalars.
- Plain is the redacted JSON on one line. Nonempty objects are flattened into `path=value` pairs, sorted by the UTF-16 order of the path and joined by one space; every other value is compact JSON, so strings are always quoted and numbers take the canonical form. A key that is not ASCII letters, digits, `_` and `-` is a JSON string in the path. A root that is not a nonempty object prints its compact JSON alone. Keys and values are never renamed or reformatted.
- Logging records use `kind:"log"` with a nested `log` payload and a separate `level` field, so error-level logs are not terminal protocol errors.
- `buildCliError(message, hint?)` returns a CLI usage error with `error.retryable:false`.
- The error builder has `retryable(flag)` (`null` and `undefined` leave it unset), `hint(text)` (`null`, `undefined` and `""` leave it unset), `field(name, value)`, `fields(object)`, `trace(object)` and `build()`. A value with no JSON form does not stop `build()`; it is rendered by the same rules as in a result.
- `trace` accepts only an object. `jsonResult`, `jsonData`, `jsonProgress` and `jsonLog` return an `EventBuilder`, whose `build()` cannot fail and whose `trace()` throws a `Violation`; the error builder throws its first one from `build()`. Builders write `trace` only when it has content. `timestampNow()` and `timestampEpochMs(ms)` record the time of the event as `trace.timestamp_epoch_ms`.
- Parse the command line with any parser the language offers. Report a usage error with `buildCliError` and exit 2, and answer `--version` with `buildCliVersion`. This library parses no arguments and starts no other program, so it needs no `afdata` command.

## Reference

- Formal cross-language contract: [spec/agent-first-data.md](https://github.com/agentfirstkit/agent-first-data/blob/main/spec/agent-first-data.md)
- Conformance fixtures: [spec/fixtures](https://github.com/agentfirstkit/agent-first-data/tree/main/spec/fixtures)
- Agent skill: [skills/agent-first-data/SKILL.md](https://github.com/agentfirstkit/agent-first-data/blob/main/skills/agent-first-data/SKILL.md)
