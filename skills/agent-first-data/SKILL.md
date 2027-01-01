---
name: agent-first-data
description: Use afdata for JSON, JSONL, YAML, TOML, INI, dotenv, Markdown frontmatter, CSV/TSV, text and files. Run shell check for Bash, Zsh, and PowerShell. Covers common jq, yq, cut, awk, grep, sed, find, cp, rm and mv tasks, naming, slugs and CLI events.
---

<!-- Canonical source: skills/agent-first-data/SKILL.md. -->

# Agent-First Data

Choose the smallest command that checks the data and publishes the required outcome.
Use `afdata COMMAND --help` to verify available options.

1. Check input and types before using a result. Success exits 0. Failure exits 1.
2. Validate before exporting bytes. An invalid late row prevents any raw prefix.
3. Stage document changes before replacing the file. Reconcile an uncertain write before retrying.

## Choose the operation

| Task | Command | What to check |
|---|---|---|
| Inspect a setting | `get FILE PATH` | Redacted event for display |
| Pass a typed value | `read FILE PATH --raw` | JSON preserves strings, null and numbers |
| Capture a scalar | `read FILE PATH --raw --to text` | No added newline. Shell `$(...)` and PowerShell capture drop trailing newlines; use `bool equals` or JSON `--raw` for exact checks |
| Branch or stop | `bool equals`, `bool compare`, `bool has`, `bool same-bytes`, `bool file-hash` (or under `assert`) | Branch on the boolean output. A failed assertion exits 1 |
| Update a document | `set`, `add`, `unset`, `edit` | One staged document and a final schema check |
| Extract or aggregate records | `query`, `summarize` | Check source, types, row count and destination |
| Inspect UTF-8 | `text lines`, `text find`, `text replace` | One-based lines. Replacement defaults to exactly one match |
| Copy or move bytes | `file copy SRC DST`, `file stage`, `file rename` | Exact target for one file; `file stage --file ... --destination DIR` for multi-file copy; `--replace --preserve-source-mode` on `file rename` to keep source permissions |
| Coordinate changes | `plan check`, `plan apply` | Single writer, preflight and reverse compensation |

Use the shell for branching and external programs. Use `cat` for byte concatenation.
Large unbounded streams, concurrent transactions and general-purpose expressions
belong in a language or tool that supports them.

```bash
afdata get Cargo.toml /package/name
```

Paths are JSON Pointers. An empty path selects the root. Escape a slash as
`~1` and a tilde as `~0`. A star names a literal key.

## Guard a change

Use `--when PATH --equals-json true` to skip the whole operation when false
(`skipped: true`). Use `--where PATH --equals-text ready` to locate rows,
then require `--count N` or explicitly choose `--all`. Within each target,
`--expect PATH --equals-json 4` checks the state at that step. Subsequent
steps see earlier changes. `--schema FILE` checks the final staged document.
A failed check prevents publication. Use `--create-key` to require a new key.

Equality distinguishes types. Ordered comparisons take numbers or RFC 3339
timestamps. Repeat conditions for conjunction. `--any`, `--all` and `--none`
quantify a collection in a predicate. `--not` negates a judgment only.

## Shell decisions

For a conditional write use `--when` to skip or `--expect` to reject.
Use `assert` before a separate action. For two branches capture `bool --raw`,
check success, then compare the answer with the literal string `true`.
In Bash or Zsh, capture the value before branching.

```bash
ok=$(afdata bool equals cfg.json /enabled --equals-json true --raw) || exit 1
if [ "$ok" = true ]; then echo enabled; else echo disabled; fi
```

PowerShell must check `$LASTEXITCODE` immediately. Use `ConvertFrom-Json`
for a JSON event. The string `false` is truthy in PowerShell.
Use `--old="$old" --new="$new"` for literal replacements starting with dashes.
For many documents use `query --directory reports --suffix .json --select /id`.
For a list of paths use `file list reports --relative --raw`.

## Names and disclosure

Declare units in field names. Use `_id` for opaque identifiers and `_slug` for
path segments. Mark credentials `_secret` and URL fields `_url`. Inspect with
`get`. Export public fields explicitly. Keep credentials out of argv and logs.
`lint` checks declared names only. Review unnamed units and secrets yourself.

Protocol events have a `kind` and a payload of the same name. Only `data`
and `result` carry answers. Check the terminal and EOF. For an error inspect
`code` and optional `retryable`. A child exit code lives in `exit_code`.

## References

- [Documents and queries](references/documents.md)
- [Workflows](references/workflows.md)
- [Bash](references/bash.md) and [guarded scripts](references/guarded.md)
- [Naming and output](references/naming-output.md)
- [CLI protocol](references/cli-protocol.md)

## Reporting Problems

If you hit any `afdata` bug, confusing error, or awkward workaround, mention it briefly to the user and offer to file an issue (issues only, no PRs) at https://github.com/agentfirstkit/agent-first-data/issues — ask first, check duplicates, and omit user data or secrets.
