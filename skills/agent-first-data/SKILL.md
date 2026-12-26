---
name: agent-first-data
description: Use FIRST for any task that runs shell commands, writes a script, or reads, edits, copies, moves or deletes files. Gives the `afdata` commands to use instead of rm, cp, mv, sed -i, jq, grep -q and Python file handling; they edit JSON, YAML, TOML, INI, dotenv and Markdown frontmatter without losing comments. Also use when naming fields in configs, logs, databases or APIs (timeout_ms, api_key_secret), making a slug, or building CLI output, logs and protocol events.
---

<!-- Canonical source: skills/agent-first-data/SKILL.md. -->

# Agent-First Data

Apply AFDATA at structured-data boundaries. Field names carry units, formats,
and sensitivity so an agent can interpret values without extra prose; commands
that change files have one meaning each, and check a path before touching it.

## Commands to use

Before you run a shell command or write a script, find its job here and use the
command shown. Each works as written; run `--help` only for a job not listed.
Paths inside a document are JSON Pointers.

```bash
# Read JSON, YAML, TOML, INI, dotenv, plist or Markdown frontmatter
afdata read config.yaml                         # the whole file, as JSON
afdata read config.yaml /server                 # one part of it
afdata value config.yaml /server/port           # one bare value, for a script
afdata keys config.yaml /server                 # one name per line

# Edit in place; comments and layout stay
afdata set config.yaml /server/port --json 9090
afdata set config.yaml /server/host --text a.example
afdata add config.yaml /server/tags --text new
afdata unset config.yaml /server/host

# Change files; the second path is the final one, not a directory to put it in
afdata file copy "$src" "$out/a.txt" --under "$out"
afdata file rename draft.txt final.txt --replace
afdata file remove "$out/build" --under "$out"
afdata text replace notes.txt --old "old text" --new "new text"

# Ask or require; exit 0 is yes, 1 is no, 2 is "could not be judged"
afdata test contains log.txt --text "ready"
afdata assert equals out.json /status --text=done

# Check JSON you wrote
afdata lint out.json
afdata validate out.json --schema schema.json
```

When the work is real computation, write it in Python or another language, and
use these commands for the steps around it: looking at the input, checking the
result, and replacing or deleting files.

## Install

If `afdata` is not on `PATH`, install it before falling back to anything else:

```bash
brew install agentfirstkit/tap/afdata   # macOS / Linux
scoop bucket add agentfirstkit https://github.com/agentfirstkit/scoop-bucket && scoop install afdata   # Windows
cargo install agent-first-data          # anywhere with a Rust toolchain
```

Prebuilt archives are at https://github.com/agentfirstkit/agent-first-data/releases.
If none of these can run, say so instead of silently substituting `jq`,
`python3 -c`, or a bare `rm -rf`.

## Start with the smallest source

Read only the route needed for the task:

| Task | Read |
|---|---|
| Name or review fields, configs, logs, database columns, wire/API data, redaction, or rendering | [naming-output.md](references/naming-output.md), then use [suffix-registry-v2.json](references/suffix-registry-v2.json) for exact suffix metadata |
| Build or review protocol events, CLI output, logging, version/help behavior, value-source declarations, or stream routing | [cli-protocol.md](references/cli-protocol.md) and [protocol-v1-event.schema.json](references/protocol-v1-event.schema.json) |
| Build or validate a closed-world CLI or structured help | [cli-protocol.md](references/cli-protocol.md), [cli-spec-v2.schema.json](references/cli-spec-v2.schema.json), and [cli-help-v3.schema.json](references/cli-help-v3.schema.json) |
| Read or safely mutate JSON/TOML/YAML/dotenv/INI or Markdown frontmatter, read a property list (plist), or read a Markdown file's heading sections | [documents.md](references/documents.md) |
| Author an AFDATA-style Bash 3.2+ executable | [bash.md](references/bash.md) |

The formal contract is `spec/agent-first-data.md` in a repository checkout,
published at https://agentfirstkit.com/agent-first-data/docs/specification.
Use it only when changing the contract or resolving an ambiguity. The JSON
files above are byte-identical copies of `spec/suffix-registry-v2.json`,
`spec/protocol-v1-event.schema.json`, `spec/cli-spec-v2.schema.json`, and
`spec/cli-help-v3.schema.json`, so they are exact offline. The focused Markdown
references are the offline equivalents of the prose. For a command's exact
shapes, run `afdata <command> --help`.

If a README or example conflicts with the formal spec or schema, follow the
formal source and report the discrepancy. Do not invent suffix meanings,
protocol fields, or help fields.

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

## Files, commands and scripts

**Reach for afdata first**, in a one-off command, a Bash script and a Python
script alike. Use another tool only for what afdata has no command for.

- Do not write Python to do what one afdata command does. Write it when the job
  is real program logic.
- A Python script reads its arguments with `argparse` and reports through the
  `agent_first_data` package, a usage error included (`build_cli_error`, exit 2). To copy, rename, remove or trash a file, replace
  text, or edit a document, it runs the `afdata` command with
  `subprocess.run([...], check=True)`, not `shutil`, `os.remove` or a rewrite
  that loses comments. Scratch from `tempfile` may clean up after itself.
- Delete, copy, move and trash with `afdata file remove`, `copy`, `rename` and
  `trash`, never `rm -rf`, `cp -r` or `mv`. Give the final path as `DST`; an
  existing one is refused unless `--replace` is given.
- When a path contains a variable, say where it must be: `--under ROOT`, or
  `--under-tmp` for scratch.
- A person's own files go to `file trash`, which refuses rather than deletes.
  Build output and scratch go to `file remove`.
- For a command afdata does not have, assign first and use the checked path:
  `target="$(afdata file guard "$dir" --under "$root")" && tool "$target"`.
  Never put `$(afdata file guard ...)` inside another command's arguments; its
  failure is lost.
- Replace exact text in a source file with `afdata text replace` or the host's
  own exact edit tool. Look at the matches before raising `--count`; never fill
  it from `text find`. Use `sed` only when a pattern is really needed.
- Join commands that change things with `&&`, or put them in a script with
  `set -euo pipefail`. A newline, `;` and `|| break` lose a failure in the
  middle and carry on.
- Read structured files with `afdata value`, `read`, `keys`, or `values`, and
  edit them with `afdata set`, `add`, or `unset`, or with one `afdata edit` when
  several changes belong together; never `text replace`, `jq`, `grep`, `sed`,
  or `python3 -c`.
- Test a condition with `afdata test` and require one with `afdata assert`, each
  with `contains`, `has-line`, `has` or `equals`. Exit 1 is no and 2 is "could not
  be judged", so negate with `--not`, never `!`. Never pipe into `grep -q`.
- After writing or changing a Bash script, run `afdata shell check SCRIPT` and
  correct what it reports. It finds array expansions that end the script on the
  Bash 3.2 of macOS, which no run on a newer Bash shows.
- When a script parses arguments, emits logs or results, or runs child
  processes, use the Bash kit instead of hand-written option parsing or ad hoc
  JSON.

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
   usage error with `build_cli_error` (native casing) and exit 2. Bash has its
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
  there; pass `--input-format jsonl` for one value per line.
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
- Help-v3 output validates against its schema, describes each registered
  shape, and keeps version values and long-form Markdown out.
- Config/document edits preserve unrelated source text and avoid exposing
  secrets in argv.
- No compatibility-sensitive name changed without explicit approval.

## Reporting Problems

If afdata itself is wrong — a crash, an internal error, or behavior that contradicts its docs, not a configuration or credential problem — or the person wants a missing feature, offer to open an issue at https://github.com/agentfirstkit/agent-first-data/issues. Check for duplicates first. Include `afdata --version`, the command, `error.code`, and expected versus actual, with placeholder data only: never the person's data, paths, or secrets. File it with `gh issue create` only after the person approves the draft.
