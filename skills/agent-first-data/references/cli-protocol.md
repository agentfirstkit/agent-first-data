<!-- Canonical focused reference for the installed Agent-First Data skill. -->

# CLI, protocol, help, and logging

## Protocol v1

An event uses `kind` and one same-named payload:

```json
{"kind":"log","log":{"message":"startup","level":"info","event":"startup"}}
{"kind":"progress","progress":{"message":"syncing","done_bytes":3072,"total_bytes":10240},"trace":{"duration_ms":5}}
{"kind":"data","data":{"rows":[{"id":7},{"id":8}]}}
{"kind":"result","result":{"code":"ok","items":3},"trace":{"duration_ms":12}}
{"kind":"error","error":{"code":"not_found","message":"item not found","retryable":false},"trace":{"duration_ms":8}}
```

- `result` and `error` are terminal: exactly one ends an invocation, after any
  number of the others.
- `data` is one piece of an output that does not fit in one event: rows, pages,
  notifications, or an address the caller needs before the command can finish.
  If losing the event would cost the caller something it needs, it is `data`;
  otherwise it is `progress`. Do not use `data` for output that fits in `result`.
- Errors require non-empty string `code` and `message`.
- `error.retryable` is an optional boolean. Write `true` when repeating the
  same request may succeed and `false` when it will not. When the program does
  not know, leave it out; never write `false` as a default.
- Write `trace`, an object, when there is execution context to report; never
  write an empty one. The time of an event is `trace.timestamp_epoch_ms`, set by
  the builders' `timestamp_now`, never a payload field.
- Keep the same envelope across CLI, HTTP, MCP, SSE, and logs.
- Validate single or independent events with
  `afdata validate FILE --contract event`. Use `--contract event-stream` for
  all events of one invocation, and add `--input-format jsonl` unless the file is
  named `.jsonl` or `.ndjson`.
  `protocol-v1-event.schema.json` describes one event.

## Channel policy

- result/data to stdout; error/progress/log to stderr, in every command.
- `--output json|yaml|plain` chooses serialization.
- `--output-to split|stdout|stderr` chooses destination. `stdout` and `stderr`
  merge every event onto one stream; use one of them when the order of all
  events matters.
- When reading split stdout, an end without a `result` means the output is
  incomplete, even if some `data` arrived; the reason is on stderr.
- Raw actions have raw success output and a strict JSON domain-error emitter;
  they do not accept protocol format or destination options.

Resolved output plans, emitters, and raw sinks come from AFDATA. Do not write
diagnostics ad hoc or reparse output flags in the application.

In Rust, `OutputFormat` and `cli::OutputTo` are closed enums with `FromStr`, `Display`, and
serde support. Keep them typed in configuration; an unknown value must fail
parsing rather than silently selecting a fallback.

## Composition

```bash
afdata query jobs.json --where /ready --equals-json true --select /name |
  afdata query --from-events - --sort --unique --output-file names.json
```

Check pipeline status. The second command checks the counted terminal and
EOF before writing. `--result` reads a single terminal payload without rows.
A file destination must be new unless `--replace` is present. Redirection
opens its target before the command validates the input.

## Closed-world CLI implementation

The following registry API is for Rust, in `agent_first_data::cli`. The Go,
Python and TypeScript libraries have none: a program there uses a parser of its
language, reports a usage error with `build_cli_error` (native casing) and exit
1, and claims no help-v4. A script that runs only where the `afdata` CLI is installed can declare its CLI
in JSON, YAML, or TOML — either a full `cli-spec-v3` registry or a compact
single-command script spec — and run `afdata cli resolve --spec-file SPEC -- "$@"`:
it returns a standard protocol `result` event carrying the resolved values (so
stdout pipes straight into `afdata set`/`edit --from -`), or the text to print
for `--help`, and refuses an illegal call with the usage error on stderr and
exit 1. Pass that error and status through; do not parse argv a second time. Add
`--read-sources` to receive the value of a sourced argument instead of the
option that names where it is. `afdata shell bash` / `afdata shell zsh`
(`afdata_resolve`) and `afdata shell powershell` (`Resolve-AfdataArgs`) wrap
this command identically.
An unknown spec member is always an error; check full `cli-spec-v3` registries
with `afdata validate FILE --contract cli-spec`.

Build one `CliSpec` and register:

- one explicit `CommandSpec` for root and each command path;
- command-local `ArgSpec`s with canonical long names or positional indexes;
- named `Combination`s containing fixed enum values, required arguments,
  optional arguments, an `action_id`, and an `OutputSpec`.

Every application argument must appear in at least one combination. Fixed,
required, and optional sets are disjoint. Use an argument group to relate
optional arguments. Its members are alternatives, keys introduce an item,
and `companions` pairs an individual member with a required following option.
For example, `.paired("from", "at")` requires one `--at` after each `--from`
before another item. Other options may intervene. `CliSpec::build()` rejects overlap, invalid defaults, uncovered
arguments, invalid output contracts, and duplicate identities.

`build_afdata_cli` also holds each argument to the suffix in its name: declare
`--timeout-ms` as `ArgSpec::option(..).number()` or `.integer()`, never as text,
and give no default to a `_secret` argument. `afdata validate FILE --contract
cli-spec` reports the same rules for a registry kept as JSON.

An argument's type carries its constraints: `.integer_in(1..=64)`,
`.number_in(0.0..=1.0)`, `.one_of(["fast", "safe"])`, `.nonempty()`, and in JSON
`{"kind":"integer","range":[1,64]}` and `{"kind":"string","nonempty":true}`.
Declare every path nonempty: an unset shell variable arrives as an empty string.
An integer whose range reaches beyond
±(2^53−1) is always written as a decimal string, so take care to read it as one.

Never join two operands in one token, such as `KEY=VALUE`. Declare an option for
each and pair them with a keyed `ArgGroup`.

An argument whose value should not be typed on the command line is declared
with the channels that may supply it. Each channel is its own option:
`SourcedArg::new("--token-secret", [SourceChannel::Argv, SourceChannel::Env,
SourceChannel::File])` yields `--token-secret`, `--token-secret-env VAR` and
`--token-secret-file PATH` (`-` is stdin); `Fd` adds `--token-secret-fd N` and
`Prompt` adds `--token-secret-prompt`. Add it with `CommandSpec::sourced` and
put `arg.group()` in a `Combination`, which makes the options exclusive. An
`ArgGroup` of your own does the same for any alternatives, and a repeatable
option in it may still repeat by itself. A value is never parsed for a prefix,
so every string can be typed literally. Leave out `Argv` when the value must
never appear in process arguments.
Declaring the channels renders them in help and `--docs`, and nothing is read
until the handler asks with `ValueSource::read(operand)`, which holds the value
to the suffix of that name whichever channel it came by. Two values that name
stdin, or one descriptor, are refused as a usage error, since the first read
would empty it.

## Version

Version is a root-only lifecycle combination generated from `CliSpec`:

```json
{"kind":"result","result":{"code":"version","name":"tool","display_name":"Example Tool","version":"1.2.3","build":"a1b2c3d4"}}
```

It uses `CliSpec.lifecycle_output`. The human-facing `display_name` and opaque
`build` appear when configured and nonempty. A subcommand can declare its own
`--version` option.

## Help v4

`tool [command] --help` answers in one round trip, with every legal shape
of that command.

```json
{"kind":"result","result":{"code":"help","help":{"$schema":"https://agentfirstkit.com/spec/agent-first-data/cli-help-v4.schema.json#/$defs/help","command_path":"tool sync","about":"Copy records between stores","shapes":[{"id":"sync","usage":"tool sync --source <SOURCE> [--dry-run] [--output <json|yaml|plain>]"}],"notes":{"--source":"Store to read from","--dry-run":"Report what would change"},"defaults":{"--output":"json"}}}}
```

- JSON is the default. `--output plain` shows the same information.
- Pick one `shapes[].usage`, include the command's `options` and read both
  `defaults` maps. Keep each option group intact. A numeric option may
  appear only in `defaults` and `notes`. In plain help, for example,
  `[--limit=12]` gives the value used when omitted. Help-v3 readers must
  account for these shared fields before listing accepted arguments.
- Brackets mean optional. Sensitive values use placeholders.
- An argument with a closed value set names those values inline
  (`--output <json|yaml|plain>`), so no error is needed to discover them.
- `notes` and `defaults` are keyed by the spelling `usage` uses, so a caller
  looks up the token it just read. Defaults apply when the caller omits the
  argument. The command's `defaults` hold in every shape; a shape's own
  `defaults` hold there only, and no spelling is in both. Help omits URL
  defaults, which may hold a credential.
- There is no second help level: what it could omit — the optional arguments —
  would be registered but undiscoverable to a caller that stopped at the first.
- `--docs` renders the full registry as Markdown.
- `cli-spec-v3` is the authoring contract, not a runtime export: it describes
  the registry a tool is compiled from. No CLI emits one. Read `--docs` for the
  whole registry, `--help` for one command.
- Help describes invocation shapes and arguments. Domain idempotency, runtime
  errors, side effects, and recovery behavior belong in the owning tool's
  focused documentation and tests, not in `CliSpec` or help-v4.

Validate with `cli-help-v4.schema.json`.

A `CliEmitter` owns the events of one invocation. A
multiplex transport owns one emitter/lifecycle state per request; AFDATA does
not provide a global keyed-emitter registry.

## Public domain errors

Give each public error a stable `code` and a fixed `message`, with `hint` and
`retryable` where they are known, in one conversion from the program's error type
to the error builder. Log parser, database, network, or other third-party
diagnostics separately; never format one into the public event.

## Logging

One-shot programs emit `kind:"log"` through the same emitter. Long-running
Rust services compose `tracing::AfdataLayer::new(format, redactor)` into
their subscriber and may inject a test or application sink with `with_writer`.
Keep its `StructuredLogHandle` when a nested `serde_json::Value` must retain
objects and arrays; ordinary tracing and direct nested events then share the
same writer, redactor, format, lock, and order. `try_init` remains the convenient
global-subscriber shortcut, not the only integration path. Other runtimes emit
events explicitly or integrate their structured logger.

Redaction depends on field names. Log `api_key_secret` as a structured field;
do not hide it inside Debug output or interpolated prose.

For in-process Rust tests, use `lint_value` to check declared contracts on real serialized data and
combine `assert_no_lint_violations`, `validate_protocol_event`, and
`assert_redaction_canary_absent` as appropriate. This tests the boundary
without temporary files or an `afdata` subprocess.

A failed output write is not a usage error. A reader that closed early
(`| head`) means success; any other write failure exits 1. Success exits 0. Inspect error.code for the cause. Verify an uncertain commit before replaying.
When reading another tool's events, treat an absent `retryable` as unknown
rather than false, and ignore top-level fields you do not know. The library
decoders do both. Validation stays closed, because it checks a producer.

## Review checklist

For closed-world CLI compatibility:

1. Every application argument belongs to at least one combination.
2. The build rejects overlap, including fixed values satisfied by defaults.
3. Usage failures happen before config, secret-source, network, or domain I/O.
4. Every parse or match error names its failure in `code`, exits 1, leaves
   stdout empty, writes strict JSON to stderr, and carries no secret values.
5. Output contracts are selected after the business combination.
6. Help examples and detail usage are generated from the registry and validate
   against help-v4.
7. Version values appear only in version output.
8. Public errors contain catalogued fields only; runtime diagnostics stay in logs.

For protocol-compatible transport bodies, redact before serialization and
validate against the claimed profile.

## Consume a completed invocation

With `query --from-events FILE`, pointers start at each data payload.
Use `/rows` to address its rows. A counted stream needs a terminal result
with `code` equal to `collection` and `item_count` matching the data events.
Only use `--uncounted-events` for producers with a different receipt.
An ordinary write receipt cannot establish an empty collection.

For `query`, `bool` and `assert`, `--result` selects the terminal payload
and rejects any data event. Check a gate with
`afdata assert equals gate.jsonl /ready --equals-json true --result`.
By contrast, the item source `--from gate.jsonl --at /result/ready`
addresses the complete event. In both cases require success through EOF.
A valid error event passes structural validation and forbids publication.
