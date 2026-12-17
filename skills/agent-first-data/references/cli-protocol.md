<!-- Canonical focused reference for the installed Agent-First Data skill. -->

# CLI, protocol, help, and logging

## Protocol v1

An event uses `kind` and one same-named payload. The examples below use the
strict profile:

```json
{"kind":"log","log":{"message":"startup","level":"info","event":"startup"},"trace":{}}
{"kind":"progress","progress":{"message":"syncing","current":3,"total":10},"trace":{"duration_ms":5}}
{"kind":"result","result":{"code":"ok","items":3},"trace":{"duration_ms":12}}
{"kind":"error","error":{"code":"not_found","message":"item not found","retryable":false},"trace":{"duration_ms":8}}
```

- `result` and `error` are terminal.
- In the base profile, errors require non-empty string `code` and `message`.
  Top-level `trace` and `error.retryable` are optional. When present,
  `trace` is an object and `retryable` is a boolean. Strict requires both
  fields wherever applicable.
- Keep the same envelope across CLI, HTTP, MCP, SSE, and logs.
- Validate single or independent events with `afdata validate FILE --per-event`.
  Use `afdata validate FILE` for a complete finite stream. Both default to the
  base profile and accept `--strict` to require the strict profile. For schema
  validation of individual events, use the root for base and
  `#/$defs/strictEvent` for strict.

## Channel policy

- Finite command: result to stdout; error/progress/log to stderr.
- Ordered stream: keep every event on one destination.
- `--output json|yaml|plain` chooses serialization.
- `--output-to split|stdout|stderr` chooses destination.
- Raw actions have raw success output and a strict JSON domain-error emitter;
  they do not accept protocol format or destination options.

Resolved output plans, emitters, and raw sinks come from AFDATA. Do not write
diagnostics ad hoc or reparse output flags in the application.

In Rust, `OutputFormat`, `OutputTo`, and
`afdata_tracing::LogFormat` are closed enums with `FromStr`, `Display`, and
serde support. Keep them typed in configuration; an unknown value must fail
parsing rather than silently selecting a fallback.

## Closed-world CLI implementation

The following registry API is for Rust closed-world CLIs.

Build one `CliSpec` and register:

- one explicit `CommandSpec` for root and each command path;
- command-local `ArgSpec`s with canonical long names or positional indexes;
- named `Combination`s containing fixed enum values, required arguments,
  optional arguments, an `action_id`, and an `OutputSpec`.

Every application argument must appear in at least one combination. Fixed,
required, and optional sets are disjoint. A combination's optional arguments
may appear in any subset; conditional optional relationships require separate
combinations. `CliSpec::build()` rejects overlap, invalid defaults, uncovered
arguments, invalid output contracts, and duplicate identities.

An argument whose value should not be typed on the command line is declared
with the channels that may supply it. Each channel is its own option:
`SourcedArg::new("--token-secret", [SourceChannel::Argv, SourceChannel::Env,
SourceChannel::File])` yields `--token-secret`, `--token-secret-env NAME` and
`--token-secret-file PATH` (`-` is stdin); `Fd` adds `--token-secret-fd N` and
`Prompt` adds `--token-secret-prompt`. Add it with `CommandSpec::sourced` and
put `arg.group()` in a `Combination`, which makes the options exclusive. A
value is never parsed for a prefix, so every string can be typed literally.
Leave out `Argv` when the value must never appear in process arguments.
Declaring the channels renders them in help and `--docs`, and nothing is read
until the handler asks.

## Version

Version is a root-only lifecycle combination generated from `CliSpec`:

```json
{"kind":"result","result":{"code":"version","name":"tool","display_name":"Example Tool","version":"1.2.3","build":"a1b2c3d4"},"trace":{}}
```

It uses `CliSpec.lifecycle_output`. The human-facing `display_name` and opaque
`build` appear when configured and nonempty. A subcommand can declare its own
`--version` option.

## Help v2

`tool [command] --help` answers in one round trip, with every legal shape of
that command, each complete:

```json
{"kind":"result","result":{"code":"help","help":{"schema":"cli-help-v2","command_path":"tool sync","about":"Copy records between stores","shapes":[{"id":"sync","usage":"tool sync --source <SOURCE> [--dry-run] [--output <json|yaml|plain>]"}],"notes":{"--source":"Store to read from","--dry-run":"Report what would change"},"defaults":{"--output":"json"}}},"trace":{}}
```

- JSON is the default; `--output plain` is the human catalog.
- Each `shapes[]` entry is generated from the registry and carries a complete
  `usage`: fixed, required, optional, and output arguments, with placeholders
  rather than secret values. A shape whose fixed argument is already satisfied
  by that argument's default is shown bracketed, because it may be omitted.
- An argument with a closed value set names those values inline
  (`--output <json|yaml|plain>`), so no error is needed to discover them.
- `notes` and `defaults` are keyed by the spelling `usage` uses, so a caller
  looks up the token it just read. Defaults apply when the caller omits the
  argument. Shape descriptions qualify defaults that vary by shape or apply
  only to some shapes. If the values differ, the command-level map omits the
  entry. Help omits secret and URL defaults.
- There is no second help level: what it could omit — the optional arguments —
  would be registered but undiscoverable to a caller that stopped at the first.
- There is no recursive argument catalog in v2. `--docs` renders the whole
  registry as Markdown.
- `cli-spec-v1` is the authoring contract, not a runtime export: it describes
  the registry a tool is compiled from. No CLI emits one. Read `--docs` for the
  whole registry, `--help` for one command.
- Help describes invocation shapes and arguments. Domain idempotency, runtime
  errors, side effects, and recovery behavior belong in the owning tool's
  focused documentation and tests, not in `CliSpec` or help-v2.

Validate with `cli-help-v2.schema.json`.

A `CliEmitter` owns one logical finite invocation or ordered event stream. A
multiplex transport owns one emitter/lifecycle state per request; AFDATA does
not provide a global keyed-emitter registry.

## Public domain errors

Declare caller-safe Rust errors with `ErrorSpec` and collect them in an
`ErrorCatalog` when lookup by code is useful. The declaration contains only
stable `code`, `message`, optional `hint`, and `retryable`. Parser, database,
network, or other third-party diagnostics must be logged separately; no catalog
API accepts or automatically formats a diagnostic into the public event.

## Logging

One-shot programs emit `kind:"log"` through the same emitter. Long-running
Rust services compose `afdata_tracing::AfdataLayer::new(format, redactor)` into
their subscriber and may inject a test or application sink with `with_writer`.
Keep its `StructuredLogHandle` when a nested `serde_json::Value` must retain
objects and arrays; ordinary tracing and direct nested events then share the
same writer, redactor, format, lock, and order. `try_init` remains the convenient
global-subscriber shortcut, not the only integration path. Other runtimes emit
events explicitly or integrate their structured logger.

Redaction depends on field names. Log `api_key_secret` as a structured field;
do not hide it inside Debug output or interpolated prose.

For in-process Rust tests, use `lint_value` to check declared contracts on real serialized data and
combine `assert_no_lint_findings`, `assert_strict_event`, and
`assert_redaction_canary_absent` as appropriate. This tests the boundary
without temporary files or an `afdata` subprocess. Use `afdata lint` for naming
and representation suggestions. Only entries in `violations` fail a completed check.

A failed output write is not a usage error. A reader that closed early
(`| head`) means success; any other write failure exits 4. AFDATA reserves exit
codes 0, 1, 2 and 4, so a CLI declares only the codes it adds beyond them.
When reading another tool's events, accept the base profile and treat an absent
`retryable` as unknown rather than false.

## Review checklist

For closed-world CLI compatibility:

1. Every application argument belongs to at least one combination.
2. The build rejects overlap, including fixed values satisfied by defaults.
3. Usage failures happen before config, secret-source, network, or domain I/O.
4. Every parse or match error names its failure in `code`, exits 2, leaves
   stdout empty, writes strict JSON to stderr, and carries no secret values.
5. Output contracts are selected after the business combination.
6. Help examples and detail usage are generated from the registry and validate
   against help-v2.
7. Version values appear only in version output.
8. Public errors contain catalogued fields only; runtime diagnostics stay in logs.

For protocol-compatible transport bodies, redact before serialization and
validate against the claimed profile.
