# Workflows and implementation

## Choose the control language

A single command can often validate and publish in one step. In Bash use the
kit for conditions and mandatory checks. For multi-input decisions Python 3
can decode `read --raw` once per public object. Use a list of arguments, with
one value per element. Keep the original JSON type through the decision.

```python
import json
import subprocess

settings = json.loads(subprocess.check_output(["afdata", "read", "--raw", config]))
enabled, approved = settings["enabled"], settings["approved"]
if type(enabled) is not bool or type(approved) is not bool:
    raise ValueError("expected two booleans")
if enabled and approved:
    subprocess.run(["afdata", "set", target, "/mode", "--expect", "/mode", "--equals-json",
                    json.dumps("draft"), "--text", "ready"], check=True)
```

Check both flags even when the first is false. Use a boolean result for optional branches and assert for mandatory conditions.

For a required set of files, send one JSON list. Pass it to stdin without
a shell. The batch validates names, checks all destinations and verifies
the resulting bytes. Use `type(count) is int` to exclude booleans when
checking a JSON integer. Check bounds before doing arithmetic.

```python
import json
import subprocess

subprocess.run(["afdata", "file", "stage", "--files", "-", "--root", src,
                "--leaf-only", "--destination", out, "--require-count", "2"],
               input=json.dumps(["a", "b"]).encode(), check=True)
```

## Coordinate files

Use `file stage` to copy a checked file selection into an existing directory
(`--directory`, `--files`, `--from-lines`, or repeatable `--file PATH`), and
pass `--min-count N` on `file stage` or `file list` to catch empty matches.
For `file rename --replace`, pass `--preserve-source-mode` when replacing a
target with a freshly chmodded source file (such as `0600`) so stale target
permissions are not inherited. For mixed edits, build a plan using
[the bundled schema](plan-v1.schema.json), installed as
`references/plan-v1.schema.json`. Run `plan check` and `plan apply` with
the same plan, `--root` and `--under`. Keep other writers out. On failure,
verify the files and recovery report before attempting another write.

Before feeding one command into the next, decide whether the producer emits
a collection or one result. Follow the [completion rules](cli-protocol.md#consume-a-completed-invocation)
and check the producer's exit status as well.

## Install

If installation is requested, choose the appropriate package manager.

```bash
brew install agentfirstkit/tap/afdata   # macOS / Linux
scoop bucket add agentfirstkit https://github.com/agentfirstkit/scoop-bucket && scoop install afdata   # Windows
cargo install agent-first-data          # anywhere with a Rust toolchain
```

Prebuilt archives are at https://github.com/agentfirstkit/agent-first-data/releases.
If none of these can run, say so instead of silently substituting `jq`,
`python3 -c`, or a bare `rm -rf`.

## Core decisions

- Add a registered suffix when a number's unit, a string's format, or a value's
  sensitivity is otherwise ambiguous.
- Name secret values or subtrees `_secret`; render them as `***`.
- Treat `_secret` as a structured-output guarantee only. Keep live secrets out
  of argv; use `redact_argv` before recording an invocation.
- Name whole URL values `_url`; scrub userinfo passwords and explicitly
  secret-named query parameters.
- Configure exact `url_names` for legacy URL fields; collection values recurse
  without guessing unrelated field names.
- Do not scan arbitrary prose for secrets. Rename the field or configure an
  exact secret name at the serialization boundary; use the explicit
  `redact_urls_in_text` helper only for complete scheme URLs embedded in prose.
- Keep original keys and values in every output format; never strip a suffix or
  reformat a value for display.
- For closed-world CLIs, register every legal invocation shape.
- When using Rust sourced arguments, declare the accepted sources, classify
  them before domain I/O, and read credentials through `read_secret()`.
- In Rust, hold a credential in `secret::SecretString`, never `String`; reach
  its text only through `expose_secret()` or `serialize_exposed`, and compare
  it with `ct_eq`.
- Use one protocol envelope shape across CLI, HTTP, MCP, SSE, and logs when
  claiming AFDATA protocol compatibility.
- Before renaming a public API, wire, database, or persistent field, explain
  the compatibility impact and obtain approval.
- When a value becomes a directory name, file name, or URL path segment, name
  the field `_slug` and generate or validate the value with `afdata slug`;
  never filter characters by hand. One call makes one segment, never a whole
  path or URL.
- A slug is a readable name, not an identity: different titles can produce the
  same one. Create directories exclusively and let the filesystem resolve
  collisions, or allocate an `_id` and keep the slug beside it.
- Put a slug into a URL through a URL library's path-segment encoder; the
  value is raw UTF-8, never percent-encoded.
- Changing how slugs are generated changes stored and public names. Report the
  impact and compare old and new output over the stored values first.

For row identity, selection and removal see [document edits](documents.md#address-array-elements-by-identity).

## Implementation workflow

1. Identify the serialization boundary and whether the output fits in one
   `result` or arrives in pieces, each a `data` event before the `result`.
2. Inspect existing public and persistent names before changing them.
3. Use the runtime library instead of reimplementing rendering, redaction,
   event envelopes, or CLI errors.
4. Redact before serialization. For HTTP/MCP/SSE paths that bypass `render`,
   call `redacted_value`; use `redact_url_secrets` for one URL or
   `redact_urls_in_text` for scheme URLs already embedded in prose.
5. For a Rust closed-world CLI, build one `CliSpec`, bind handlers by
   `action_id`, and read arguments through typed `ResolvedInvocation` accessors.
   In Go, Python, and TypeScript, use a parser of the language and report a
   usage error with `build_cli_error` (native casing) and exit 1. Bash has its
   own argument kit, which has the `afdata` CLI judge argv against a registry.
   Use the protocol schema when implementing compatible event output.
6. Validate examples and emitted data with the checks below.

Runtime API names follow native casing. For imports and signatures, consult only
the relevant language guide: `rust/README.md`, `go/README.md`,
`python/README.md`, or `typescript/README.md` in a checkout, published under
https://agentfirstkit.com/agent-first-data/docs/ as `rust`, `go`, `python`, and
`typescript`.

## CLI checks

Validate with `afdata`:

```bash
afdata lint payload.json
afdata lint --schema-document schema.json
afdata validate event.json --contract event
afdata validate events.jsonl --contract event-stream
afdata render payload.json --output yaml
afdata skill validate skills/example-skill
```

- Run `lint` on serialized data and `lint --schema-document` on JSON Schema or API
  declarations. It checks only what a name declares, and says nothing about a
  name that declares nothing. When adding or reviewing fields, go through each
  numeric and credential field yourself and check that its unit or sensitivity
  is in the name.
- `validate` always names what it checks against: `--contract event` for
  independent events, `event-stream` for all events of one invocation, `cli-spec` for a CLI
  registry, which is also built, `cli-help` for machine help, or `--schema config.schema.json` for a
  custom JSON Schema. Validation runs offline and reports `violations` with rule
  IDs and JSON Pointers.
- `lint`, `render` and `validate` read `-` as stdin and take one JSON document
  there; pass `--input-format jsonl` for one value per line. `lint` and `query`
  stream JSONL (and `query --from-events`) line-by-line, so `--max-input-bytes`
  caps each individual line rather than the total stream size.
- Use `render` to redact a document and write it as JSON, YAML, or plain.
- `skill validate` checks metadata and directory naming, not the Markdown body's
  instructions, links, or bundled references. Review those and verify an actual
  install when changing a skill's resources.
- If a required check cannot run, state that explicitly.

## Review exit criteria

- Ambiguous units and strict string formats use registered suffixes and valid
  JSON types.
- Secrets redact on every output path, including defaults shown in help.
- Every output format retains original keys and scalar types.
- Protocol events use `kind` and a same-named payload. Every error has
  non-empty `code` and `message`, and a boolean `retryable` only where the
  program knows the answer. `trace`, when present, is an object.
- Everything the caller needs is `data` or `result`; nothing it must read is
  sent as `progress` or `log`.
- In a closed-world CLI, every application argument belongs to a combination,
  combinations are disjoint, and unregistered mixtures fail before domain I/O.
- Declared value-source sets are non-empty and unambiguous, malformed or unaccepted
  sources fail before I/O, and credential reads return a redacting type.
- Help-v4 output validates against its schema, describes each registered
  shape, and keeps version values and long-form Markdown out.
- Config/document edits preserve unrelated source text and avoid exposing
  secrets in argv.
- No compatibility-sensitive name changed without explicit approval.
