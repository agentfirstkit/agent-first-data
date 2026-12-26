# Agent-First Data

Self-describing data and structured CLI contracts for AI agents — field-name suffixes for units and secrets, the `afdata` CLI for rendering, validation, path guards, and reading or editing structured documents (JSON, TOML, YAML, dotenv, INI, Markdown), plus libraries for Rust, Go, Python, TypeScript, and Bash.

> **Ask your agent:** "Use afdata to standardize my project's fields, CLI output, configs, logs, and shell scripts."

Agent-First Data is a naming convention, the `afdata` CLI, and libraries for Rust, Go, Python, TypeScript, and Bash that make data and command output unambiguous to AI agents.

## The problem: data that leans on a person to explain it

Most data is written for someone who already knows the system. An engineer who knows the codebase reads `{"timeout": 5000}` as milliseconds. An agent has no such context — seconds or milliseconds? It guesses, and a 5-second timeout silently becomes 83 minutes. The same trap is everywhere: `{"price": 1200}` gets charged as $1,200 instead of $12.00; `{"expires": 1767225600}` is treated as an ID instead of a date.

A person would recognize `{"api_key": "sk-live-abc123"}` as a key and keep it out of the logs. To an agent it is just another string, so it writes the line straight into a log file.

A person at the prompt looks at a variable before deleting it. An agent writes `rm -rf "$work_dir/"` — quoted, careful-looking — and if `work_dir` is empty, that line is `rm -rf "/"`. `set -u` does not catch it, because an empty string is not unset.

None of this is carelessness. Agents take what they are given literally, and the meaning lived somewhere they cannot see — in someone's head, in documentation, in a schema, in a prompt. That copy goes stale, gets lost, or was never written.

## What it does: put the meaning where the agent reads it

Agent-First Data moves the meaning into the name, where an agent cannot miss it, and lets the tools check it. Call the field `timeout_ms` and there is nothing left to guess. Call it `api_key_secret` and every AFDATA output boundary hides it. Say that a path belongs under the temp area and it is checked before anything is deleted.

It is a convention and toolkit, not a framework — a small set of name endings, the `afdata` CLI for rendering, validation, guarded file operations, and structured document edits, plus libraries for Rust, Go, Python, TypeScript, and Bash.

- **Names carry meaning.** Endings like `_ms`, `_bytes`, `_secret`, `_usd_cents`, and `_percent` put units and intent directly into the field name.
- **File commands do exactly what they say.** `afdata file remove "$dir" --under-tmp` refuses an empty, traversing, or out-of-place path. `afdata file copy` and `rename` take the final path, and refuse one that is already there.
- **The same data in every layout.** The same fields render as JSON, as YAML, or as one `path=value` line. All three keep original keys and types, and secrets are removed in every form.
- **Structured secrets are redacted.** Anything ending in `_secret` is hidden when a structured value passes through an AFDATA redactor or renderer. A `_url` field keeps its address but scrubs the userinfo password and secret-named query parameters. Legacy secret and URL fields can be protected with exact `secret_names` and `url_names` lists.
- **Logging agents can read.** Structured logs that follow the same rules, with request-scoped fields.
- **One contract across CLI and languages.** The `afdata` CLI, the sourceable Bash library, and the Rust, Go, Python, and TypeScript libraries share wire behavior and fixtures while keeping idiomatic native shapes.

## A quick look

One record — a log event with a timeout, an API key, and a database URL — rendered as JSON, YAML, and plain. Nothing is configured; the field names carry everything.

```json
{"kind":"log","log":{"event":"startup","args":{"timeout_s":30,"api_key_secret":"sk-123"},"db_url":"postgres://user:p@ss@db/app?token_secret=abc"},"trace":{"duration_ms":1280}}
```

Every format keeps original keys and types and only redacts secrets. **YAML** spreads the record over lines:

```yaml
---
kind: "log"
log:
  args:
    api_key_secret: "***"
    timeout_s: 30
  db_url: "postgres://user:***@db/app?token_secret=***"
  event: "startup"
trace:
  duration_ms: 1280
```

**Plain** puts it on one line, as paths and JSON values:

```text
kind="log" log.args.api_key_secret="***" log.args.timeout_s=30 log.db_url="postgres://user:***@db/app?token_secret=***" log.event="startup" trace.duration_ms=1280
```

## Supported suffixes

| Category | Suffixes |
|:--|:--|
| Duration | `_ns`, `_us`, `_ms`, `_s`, `_minutes`, `_hours`, `_days` |
| Timestamps | `_epoch_ns`, `_epoch_us`, `_epoch_ms`, `_epoch_s`, `_rfc3339` |
| Size | `_bytes` (integer everywhere — config and output alike) |
| Currency | `_msats`, `_sats`, `_{code}_cents` (`_usd_cents`), `_{code}_micro` (`_usd_micro`), `_{code}` for a currency without cents (`_jpy`) |
| Strict strings | `_slug`, `_bcp47`, `_utc_offset`, `_rfc3339_date`, `_rfc3339_time` |
| Other | `_percent`, `_secret`, `_url` |

A suffix is the last words of a name, in whatever style the data already uses:
`api_key_secret`, `API_KEY_SECRET`, `api-key-secret`, and `apiKeySecret` are all
redacted. A unit after `per` is a denominator, so `requests_per_s` is not taken for a duration.

Currency suffixes use signed integers: negative values represent refunds,
credits, reversals, or deltas. `code` comes from a frozen list of ISO 4217
codes and stablecoins.

`afdata lint` checks that a value has the type its suffix declares.

`_slug` marks a value that becomes a directory name or URL path segment: letters and digits of any script plus `-`, `_`, `.`, and `@`, checked against one frozen Unicode table in every library, so the name on disk is exactly the value and hides nothing invisible. `afdata slug generate "Café Notes"` makes `café-notes` from a title; `afdata slug validate` checks a value that already exists. `_id` stays an opaque identifier with no prescribed contents.

## Redaction boundary

Redaction is decided by field name, never by guessing at values. `_secret`
hides the whole value or subtree; `_url` keeps the address but scrubs its
password and secret-named query parameters. Fields that cannot be renamed are
protected by listing them exactly in `secret_names` or `url_names`. Free-form
strings are not scanned for secrets.

The suffix protects a structured field once it passes through an AFDATA
redactor or renderer. It cannot remove a live secret from process argv, shell
history, `/proc`, or third-party logs, so keep secrets out of argv. The full
rules, including scoped policies and deliberate reveals, are in the
[specification](spec/agent-first-data.md).

The suffix governs output. In Rust, `secret::SecretString` governs the value
while the process holds it: it cannot be printed or serialized by accident,
compares in constant time, and is wiped on drop. The two work together:
`token_secret: SecretString`. Go, Python and TypeScript cannot reliably wipe a
string: the runtime may copy it and decides when its memory is reused. Those
libraries therefore offer no such type. A program that wants to keep a
credential from being printed there can wrap it in a type of its own.

`SecretString` reads only a string. In YAML an unquoted `pin_secret: 0123` is
an integer before the field sees it, so it is rejected rather than turned into
`123`; quote numeric-looking secrets: `pin_secret: "0123"`.

## Changing files: one meaning per command

An agent writes a lot of shell, and some of its commands mean different things
depending on what happens to be on disk. `cp -r src dst` nests when `dst`
exists, `mv` overwrites, `rm -rf "$dir/"` deletes from the root when `dir` is empty, and
`sed` succeeds when nothing matched. These commands have one meaning each, and say so
when they cannot keep it:

```bash
afdata file copy   "$src" "$dst"                      # exactly to DST, which must not exist
afdata file rename "$old" "$new" --replace            # replacing a file is asked for
afdata file remove "$out_dir/$name" --under "$out_dir"
afdata file trash  "$document" --under "$library"     # or refuse, never delete instead
afdata text replace src/main.rs --old 'foo(x)' --new 'bar(x)'   # exactly one, or no change
afdata test has config.json /server/port              # 0 yes, 1 no, 2 could not be judged
afdata assert contains build.log --not --text 'warning:'
```

Where something is about to change, an empty value, a `..` segment, the
filesystem root, your home directory, and the current directory — or any
ancestor of those — are always refused. `--under ROOT` keeps every changed
location inside `ROOT`; `--under-tmp` keeps it inside the real system temp area,
so pointing `$TMPDIR` elsewhere does not get around it.

A failure exits non-zero with the target untouched or its state named. Join
several commands with `&&`, or run them under `set -euo pipefail`, so that the
first failure stops the rest. See [changing files](docs/bash.md#changing-files)
in the Bash kit guide.

## Reading and editing config documents

Beyond emitting AFDATA, the library and `afdata` CLI read and safely edit structured documents — JSON, TOML, YAML, dotenv, and INI — by JSON Pointer:

<!-- file: config.toml
features = ["a", "b"]

[server]
host = "example.com"
port = 80
-->
```bash
afdata get config.toml /server/port                   # one value as an AFDATA record (secrets masked)
host=$(afdata value config.toml /server/host)         # raw scalar, for shell substitution
afdata read config.toml /server --to yaml             # a subtree as a new document
afdata set config.toml /server/port --json 8080
afdata add config.toml /features c                    # append one element to an existing array
```

Use `read` when the next step must preserve JSON types and structure; `value`
deliberately turns one scalar into raw shell bytes, and `get` reports to a
reader, masking what is secret. `set` creates missing object
parents along the requested path, but refuses to traverse an existing
scalar or incompatible container.

Edits are **source-preserving and atomic**: comments, key order, and the syntax
of every untouched value survive, and a write that its own parser would reject
fails instead of landing. Values are **never guessed** — a bare value is always
a string, and an exact type is asked for, not inferred. A `_secret` value is masked
by `get` and refused by the raw reads unless you ask to reveal it. Errors carry stable codes and never quote the
document, because an error event is the thing an agent logs.

Markdown is read in an explicitly named mode, never a guessed one: its frontmatter can be edited with the body frozen, and its body is read-only structure with source line ranges that `sed`, `awk`, and `git diff` understand. An array element can be addressed by content instead of position, so an address survives an edit above it. The per-format rules, address grammar, and error recovery are in the [skill reference](skills/agent-first-data/references/documents.md).

<!-- runs -->
```bash
afdata value README.md /h1/0/paragraph/0/text --input-format markdown  # the synopsis
```

See [Document CLI](docs/document-cli.md) for output choices, missing values,
format limits and typed construction. Flags and exit codes are in [`docs/cli.md`](docs/cli.md) and `afdata <command>
--help`; the error codes and recovery rules are in the
[skill reference](skills/agent-first-data/references/documents.md). The Rust
library is `agent_first_data::document` (`Document` / `DocumentFile`); its
API is described in [`rust/README.md`](rust/README.md).

## Validate documents against JSON Schema

`afdata validate config.toml --schema config.schema.json` checks a document
against a local schema. `--contract` names a built-in one instead: `event` and
`event-stream` for protocol-v1, `cli-spec` and `cli-help` for a CLI registry and
its help. Use `-` for stdin. The reader accepts JSON, TOML, YAML and JSON Lines
within the `--max-input-bytes` limit. Schema references resolve offline.

Rust callers can compose a `SchemaRegistry` from JSON Schema definitions and
attach semantic checks. The registry identifies a document by its root
`$schema`, scoped path, or top-level structure, in that order. A declared ID
must be registered. A checked edit passes the schema selected by
`registry.get(uri)` to `Document::decode_against`.

The `schema-validate` feature provides the registry and is on by default. A
build with only `cli` leaves it and its dependencies out. Enable `schemars` to
register a derived Rust type with `Schema::of::<T>`. Enable `yaml` and `toml`
when a minimal build needs those formats. A failed validation reports
`validation_failed`; each finding carries a `rule_id`, an RFC 6901 pointer, and
a message that omits the offending value.

## Help an agent can read in one call

`afdata --help` is a structured result like any other, and it lists every legal
shape of a command in full — `afdata validate --help` shows the separate
contract and schema shapes rather than a flag catalog the agent must solve. One
registry generates argv parsing, validation, help, and the
[CLI reference](docs/cli.md); the contracts are
[`cli-spec-v2`](spec/cli-spec-v2.schema.json) and
[`cli-help-v3`](spec/cli-help-v3.schema.json).

## Writing AFDATA-style Bash scripts

The CLI embeds a sourceable Bash 3.2+ authoring kit:

```bash
#!/usr/bin/env bash
set -euo pipefail
_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

afdata_args_begin "build.sh [OPTIONS] PACKAGE [-- CARGO_ARG ...]"
afdata_args_flag release --release "Build release artifacts"
afdata_args_positional package PACKAGE "Package to build"
afdata_args_rest CARGO_ARG "Arguments forwarded to cargo"
afdata_args_parse "$@"

afdata_log info "Building ${package}"
if [ "$release" = true ]; then
  afdata_run cargo build --release ${AFDATA_ARGS_REST[@]+"${AFDATA_ARGS_REST[@]}"}
else
  afdata_run cargo build ${AFDATA_ARGS_REST[@]+"${AFDATA_ARGS_REST[@]}"}
fi
afdata_result "Build complete"
```

The helpers handle long-form argument parsing, `--help`, AFDATA output flags,
raw config reads, and structured `log`/`progress`/`data`/`result`/`error` events. `afdata_run`
keeps child stdin/stdout/stderr and TTY interaction untouched; only the Bash
script's own lifecycle is structured, with a terminal error on child failure.
Use `afdata_call` when an AFDATA Bash parent invokes an AFDATA Bash child and
must remain the sole owner of the final result. See the complete
[Bash authoring kit guide](docs/bash.md).

## Where to use it: CLI flags, config files, logs, and API responses

- **Building a CLI tool an agent will call** — your output is understood correctly the first time, with no extra schema to ship. Output lands on `stdout` and errors on `stderr` by default, whether it is one result or a long sequence of rows, so a shell capture or pipe never mistakes a failure for data; a single `--output-to stdout` merges everything onto one stream when a consumer would rather branch on `kind`.
- **Writing a config file** — keys like `timeout_s` or `db_password_secret` make settings self-explanatory to whoever edits them, and secrets stay hidden when the config is printed back.
- **Adding logs to a service** — the same lines stay readable for a person and parseable for an agent.
- **Designing an API response or event payload** — units and sensitivity travel *with* the data, across every boundary it crosses.
- **Auditing for leaked secrets** — one naming rule (`_secret`) makes redaction automatic instead of case-by-case.

## One shared contract across languages

The shared core surface ships in Rust, Go, Python, and TypeScript (each in its own casing):

- **Protocol builders** `json_result` / `json_error` / `json_data` / `json_progress` / `json_log` → `.build()` → an event; **reader** `decode_protocol_event(text)` → a typed decoded event.
- **Output** `render(value, format, redactor)` — the single value × format × redactor → string entry point.
- **Redaction** `redacted_value` / `redact_url_secrets` / `redact_urls_in_text` for paths that bypass `render`; a `Redactor` accepts exact legacy `secret_names` and `url_names`.
- **CLI primitives** `OutputFormat`, `OutputTo`, `LogFilters`, `build_cli_error`, `build_cli_version`, and the `CliEmitter`.

Rust is the reference implementation and adds the CLI registry, typed value
sources, error catalogs, contract linting, slug generation, and a tracing layer; see the
[Rust API reference](rust/README.md). A program in Go, Python, or
TypeScript parses its command line with a parser of its own choice; no library
needs the `afdata` command to run. The shared
surface is enumerated in [`spec/api-surface.json`](spec/api-surface.json).

`afdata lint` checks each value against what its field name declares:
`{"total_bytes":"8 MB"}` fails its byte-count contract. A name that declares
nothing, such as `rows`, is never judged or guessed at.
Use `--schema-document` for schema declarations, `--foreign-at PATH` for a part
whose names were chosen elsewhere, such as the rows of a query, and
`--secret-name` or `--url-name` for a field that is one without its name saying
so.

## Adopt it: hand the convention to your coding agent

Agent-First Data is a convention, not a dependency you wire in by hand — and adopting a convention is exactly the kind of work you now hand to an agent. There's even an [Agent Skill](skills/agent-first-data/SKILL.md) for exactly that — the convention in a form an agent reads and applies directly. Paste this to your coding agent:

> Learn the Agent-First Data convention: read https://agentfirstkit.com/agent-first-data/docs/specification and https://agentfirstkit.com/agent-first-data/docs/agent-skill. Then look at the codebase we're working in and tell me whether adopting the convention would help it — and if so, how: which fields and config keys to rename, and where the output and logging helpers fit.

## Install the Libraries

```bash
cargo add agent-first-data --no-default-features   # Rust library
pip install agent-first-data     # Python
npm install agent-first-data     # TypeScript
go get github.com/agentfirstkit/agent-first-data/go   # Go
```

## Install the CLI

The `afdata` CLI delivers formatting, redaction, linting, protocol validation,
path guards, structured document reading and editing, Agent Skill management, and
the sourceable Bash library from one standalone binary, with no toolchain required:

```bash
# prebuilt binary
brew install agentfirstkit/tap/afdata   # macOS / Linux
scoop bucket add agentfirstkit https://github.com/agentfirstkit/scoop-bucket && scoop install afdata   # Windows

# or from crates.io
cargo install agent-first-data
```

Prebuilt archives are also available from
[GitHub Releases](https://github.com/agentfirstkit/agent-first-data/releases).

## Install the Agent Skill

Install the skill and its offline references where agents look for skills:

```bash
afdata skill install
afdata skill status
```

That writes the standard folders: the shared `~/.agents/skills`, which most
agents read, plus `~/.claude/skills` and `~/.gemini/config/skills`. Use
`--scope workspace` for `.agents/skills` and `.claude/skills` under the current
directory.
`afdata skill uninstall` removes managed installations.

For an agent that reads only a folder of its own, pass that folder, the one
that contains the individual skill folders. Qwen Code, for example, reads
`~/.qwen/skills`:

```bash
skills_dir="$HOME/.qwen/skills"
afdata skill install --skills-dir "$skills_dir"
afdata skill status --skills-dir "$skills_dir"
afdata skill validate "$skills_dir/agent-first-data"
afdata skill uninstall --skills-dir "$skills_dir"
```

## Validate an Agent Skill

`afdata skill validate` checks a `SKILL.md` against the official metadata
constraints with a strict YAML parser. Passing a directory also verifies that
its name matches the front-matter `name`.

```bash
afdata skill validate skills/agent-first-data
```

## Docs

- [Specification](spec/agent-first-data.md) — the full convention: every suffix, output formats, protocol, and command lines; the [suffix registry](spec/suffix-registry-v2.json) is its machine-readable form
- [Design decisions](docs/design.md) — why the rules have the shape they do
- [CLI reference](docs/cli.md) — discovery and registered-combination examples
- [CLI spec v2](spec/cli-spec-v2.schema.json) and [help v3](spec/cli-help-v3.schema.json) — the closed invocation registry and token-efficient help contracts
- [Transport mappings](docs/transport-mappings.md) — the event envelope across HTTP, MCP, and SSE
- [Bash authoring kit](docs/bash.md) — arguments, config reads, events, and transparent child processes
- [Agent Skill](skills/agent-first-data/SKILL.md) — for AI-assisted development, with the [document reference](skills/agent-first-data/references/documents.md) covering addressing, error codes, and recovery
- Per-language API reference: [Rust](rust) · [Go](go) · [Python](python) · [TypeScript](typescript)

## License

MIT
