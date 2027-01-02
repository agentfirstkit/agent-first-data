# Agent-First Data

Unix coreutils were built for humans. afdata is the cross-platform data and file toolset built for AI agents — one static binary for Linux, macOS, and Windows that replaces brittle shell glue with typed, atomic, comment-preserving primitives, cutting agent LLM cost by 39% and generated code by 70% with zero silent corruption.

> **Ask your agent:** "Use afdata instead of brittle jq, yq, sed, awk, and cp shell glue — across Linux, macOS, and Windows."

<video src="https://github.com/user-attachments/assets/2b27da93-a19c-485f-b512-7c3c669f9ea0" autoplay="autoplay" loop muted playsinline controls></video>

| Metric (41 Tasks · 678 Sessions · 3 Real OS VMs · 3 Models) | Native Shell | With `afdata` | Change |
|---|---:|---:|---:|
| Strict pass rate (339 paired comparisons) | 96.2% (326/339) | **97.9% (332/339)** | **+1.7 pp** (+6 passes) |
| Inference cost (321 common passes, 11,255 verified receipts) | $5.284 | **$3.251** | **−38.5%** (−40.0% on 3-OS tasks) |
| Cost per passing solution (all 678 sessions incl. failures) | $0.01717 | **$0.01041** | **−39.4%** (up to **−60.4%**) |
| Output / thinking tokens (321 common passes) | 9.56M / 6.50M | **4.90M / 2.98M** | **−48.7% / −54.1%** |
| Generated script lines (mean, 321 common passes) | 303 lines | **91 lines** | **−70.1%** (up to **−86.4%**) |
| End-to-end wall-clock time (321 common passes) | 20.2 h | **12.2 h** | **−39.4%** |
| Silent file corruptions | 1 (24.0% under 6-model stress) | **0 / 339** | **Zero silent corruption** |

**Full benchmark report, methodology, all 41 tasks, per-model/OS CSVs, and reproduction harness:** [Detailed breakdown below](#benchmarks-41-tasks-across-linux-macos-and-windows) · [**`agentfirstkit/agent-first-data-benchmarks`**](https://github.com/agentfirstkit/agent-first-data-benchmarks)

## Install and wire into your agent

```bash
# 1. Install the zero-dependency static binary
brew install agentfirstkit/tap/afdata                                                     # macOS / Linux
scoop bucket add agentfirstkit https://github.com/agentfirstkit/scoop-bucket && scoop install afdata  # Windows
cargo install agent-first-data                                                            # anywhere with Rust

# 2. Install the offline Agent Skill (~90 lines)
afdata skill install
```

Prebuilt archives are at [GitHub Releases](https://github.com/agentfirstkit/agent-first-data/releases). Because models default to decades of raw shell habits unless instructed, installing the skill and mentioning `afdata` in your `AGENTS.md` or `CLAUDE.md` ensures the agent reaches for it first (leaving `cat`, `head`, regex rearrangements, and arithmetic to native shell).

## The Unix Tax in action: 1,021 lines of Zsh/AWK vs. 41 lines of `afdata`

Why does one binary cut LLM costs by ~40%–60%? Because when you ask an agent to
handle structured data safely without corrupting files across GNU Linux, BSD
macOS, and Windows PowerShell, **the model burns tens of thousands of thinking
tokens reinventing parsers in shell.**

In task `packages` on macOS Zsh (DeepSeek V4.1 Flash) — scan `src/**/pyproject.toml`,
validate UTF-8 TOML, extract non-empty string `/project/name`, sort, and publish
`names.json` atomically without following symlinks:

- **Plain Zsh**: the model piped `od -An -v -tu1` into a **1,021-line (27.8 KB) TOML 1.0 byte parser written in AWK**, burning **79,422 thinking tokens** and **13.9 minutes** ($0.03463).
- **Zsh + `afdata`**: the same model solved the exact same task in **41 lines (908 bytes)** using one `afdata query` call, burning **8,051 thinking tokens (9.9× fewer)** in **2.4 minutes** ($0.00443 — **7.8× cheaper**, **−87.2%**).

```bash
afdata query \
  --directory "$ROOT/src" --name pyproject.toml --recursive \
  --select /project/name --nonempty --require-type string --sort \
  --output-file "$ROOT/names.json" --replace
```

Across all 9 model × OS pairs on `packages`, `afdata` cut cost by **80.0%** (9/9 cheaper) and shrank scripts from **617 lines to 71 lines**.

## Benchmarks: 41 tasks across Linux, macOS, and Windows

Every trial ran a real coding agent (`Pi 1.12.0`) inside isolated OS VMs —
**Linux Bash 5.2** (Apple container), **macOS Zsh 5.9** (Tart VM), and
**Windows PowerShell 5.1** (UTM VM) — with offline hidden-suite grading and
11,255 reconciled provider billing receipts ($2.29 OpenRouter actual charges for
DeepSeek; $6.77 BYOK upstream estimates for Claude Haiku and GPT-6 Luna).

> **Version tested:** a pre-release build of `afdata` v1.0.0 (results committed
> 2027-01-01, before the release). Three sessions were re-run on a later build
> with fixes. v1.0.0 and later releases have not been re-measured.

### Cross-platform × model results (all 41 tasks, 678 sessions = 339 pairs)

| Model | Platform (Real VM) | Strict Pass (Native → `afdata`) | Corruptions | Paired Cost Change | Output / Thinking Tokens | Script Lines (Mean) | Wall-Clock Time |
|---|---|---:|---:|---:|---:|---:|---:|
| DeepSeek V4.1 Flash | Linux Bash | 41/41 → 41/41 | 0 → 0 | **−48.9%** | −57.8% / −63.5% | 398 → 62 (−84.5%) | −48.6% |
| DeepSeek V4.1 Flash | macOS Zsh | 36/37 → 37/37 | 0 → 0 | **−60.4%** | −66.6% / −71.0% | 494 → 67 (−86.4%) | −62.1% |
| DeepSeek V4.1 Flash | Windows PowerShell 5.1 | 35/35 → 35/35 | 0 → 0 | **−30.5%** | −36.6% / −43.3% | 477 → 105 (−77.9%) | −28.8% |
| **DeepSeek V4.1 Flash** | **All 3 OS (113 pairs)** | **112/113 → 113/113 (100%)** | **0 → 0** | **−47.6%** | **−54.5% / −60.2%** | **453 → 77 (−83.0%)** | **−47.6%** |
| Claude Haiku 5.5 | Linux Bash | 39/41 → 38/41 | 0 → 0 | **−30.6%** | −43.4% / −53.4% | 185 → 82 (−55.9%) | −32.6% |
| Claude Haiku 5.5 | macOS Zsh | 36/37 → 35/37 | 0 → 0 | **−48.0%** | −54.3% / −62.5% | 230 → 79 (−65.7%) | −53.1% |
| Claude Haiku 5.5 | Windows PowerShell 5.1 | 34/35 → 34/35 | 0 → 0 | **−18.7%** | −34.6% / −47.6% | 207 → 99 (−52.1%) | −6.5% |
| **Claude Haiku 5.5** | **All 3 OS (113 pairs)** | **109/113 → 107/113 (94.7%)** | **0 → 0** | **−35.5%** | **−45.6% / −55.7%** | **207 → 86 (−58.4%)** | **−35.0%** |
| GPT-6 Luna | Linux Bash | 39/41 → 41/41 | 0 → 0 | **−43.5%** | −55.0% / −32.9% | 215 → 84 (−60.8%) | −32.1% |
| GPT-6 Luna | macOS Zsh | 34/37 → 37/37 | 1 → 0 | **−54.8%** | −52.5% / −54.0% | 281 → 93 (−67.0%) | −44.6% |
| GPT-6 Luna | Windows PowerShell 5.1 | 32/35 → 34/35 | 0 → 0 | **+14.7%** | +2.2% / +10.1% | 223 → 158 (−29.2%) | +20.8% |
| **GPT-6 Luna** | **All 3 OS (113 pairs)** | **105/113 → 112/113 (99.1%)** | **1 → 0** | **−34.3%** | **−38.9% / −30.9%** | **239 → 109 (−54.2%)** | **−21.7%** |
| **Combined Total** | **All 3 OS (339 pairs)** | **326/339 → 332/339 (97.9%)** | **1 → 0** | **−38.5%** | **−48.7% / −54.1%** | **303 → 91 (−70.1%)** | **−39.4%** |

*Scope & accounting:* 35 full 3-OS tasks (630 sessions: **−40.0%** paired cost, **73.6%** cheaper), 2 Unix-only filesystem tasks (`catalog`, `archive` on Linux + macOS: **−40.8%** cost, 12/12 pass), and 4 Linux external benchmark tasks (24 sessions, included in Linux totals). Three `required` sessions that exposed CLI/skill bugs during the initial sweep (`dispatch` Linux Haiku, `rollout` Windows Haiku and Luna) were fixed and re-run cleanly, eliminating all `afdata`-arm damages. Paired percentages compare identical model × OS × task pairs where both arms strictly passed (321/339 pairs; 231/321 cheaper). Across all 678 sessions including failures, total spend dropped **−38.3%** ($5.599 → $3.457) and cost per passing solution dropped **−39.4%** ($0.01717 → $0.01041).

### Where `afdata` wins huge — and where to keep native shell

| Task Pattern (Representative Tasks) | Paired Cost Change | Script Lines (Native → `afdata`) | Cheaper Pairs | Verdict |
|---|---:|---:|---:|---|
| Recursive structured collection (`packages`, `reports`, `pages`) | **−80.0% / −52.5% / −42.4%** | 617→71 · 355→77 · 491→70 | 9/9 · 7/9 · 8/9 | **Huge win** — one `query` replaces custom TOML/JSON parsers |
| Guarded config toggle & threshold edits (`start_alerts`, `ensure_alerts`, `stop_capture`, `ensure_limit`) | **−75.3% / −68.6% / −63.2% / −49.5%** | 598→72 · 633→97 · 363→75 · 354→96 | 8/8 · 8/8 · 8/9 · 8/9 | **Huge win** — typed guards + byte-preserving writes |
| Multi-field & multi-file migrations (`migrate`, `quorum`, `rollout`, `promote`) | **−66.4% / −52.7% / −51.9% / −45.1%** | 368→72 · 349→102 · 481→96 · 414→66 | 8/9 · 7/9 · 6/6 · 9/9 | **Huge win** — atomic `edit` / `plan apply` replace manual rollback |
| CSV/TSV & record routing (`routing`, `csv_report`, `settings`, `archive`) | **−44.5% / −44.5% / −42.7% / −46.8%** | 415→70 · 246→74 · 327→63 · 369→71 | 8/8 · 8/9 · 7/9 · 6/6 | **Strong win** — zero quoting or escaping bugs |
| Raw byte concatenation & slicing (`join_parts`, `preview_bytes`) | **+38.1% / +55.3%** | 65→89 · 69→86 | 2/9 · 1/9 | **Don't use `afdata`** — keep `cat` and `head` |
| Custom algorithmic multi-step pipelines (4 Linux external tasks) | **+33.7% total (+88.5% paired)** | 139 → 151 | 0/10 | **Don't wrap everything** — use a specialist language/tool for custom algorithms |

### Earlier stress & discovery benchmarks

- **Silent corruption under stress** (25-task, 6-model cross-OS suite, 150 slots/arm): strict passes more than doubled (**26/150 → 55/150** optional / **58/150** `afdata` + built-ins), and **wrong writes / file corruptions dropped from 24.0% (12/50) to 3.1% (2/64)**.
- **41-task portable Bash suite** (GPT-6 Luna, Linux + macOS): strict pass rate rose **32/41 → 37/41** (**31/41 → 37/41** with JSON Unicode key escapes), and cost per robust pass (including failures) dropped **52.2%** ($0.01833 → $0.00876).
- **Compact discovery overhead** (`cli-help-v4`): full `SKILL.md` is 90 lines (715 words), and factoring shared options/defaults in `cli-help-v4` cut plain `--help` tokens by **32.1%** and JSON `--help` tokens by **23.7%** in our 79-command audit before the unified CLI consolidated further to 72 entries / 110 shapes.

See [**`agentfirstkit/agent-first-data-benchmarks`**](https://github.com/agentfirstkit/agent-first-data-benchmarks) for all 41 per-task scores, sanitized 678-session CSVs, side-by-side delivered script exhibits, and the VM reproduction harness.

## Replacing brittle Unix & PowerShell commands

| Traditional command | With `afdata` | What you gain (and where to stop) |
|---|---|---|
| `jq` (JSON read / filter) | `afdata read cfg.json /port --raw` · `afdata query ...` | Works across JSON, JSONL, YAML, TOML, INI, dotenv, CSV, TSV with strict type checks; leave general-purpose expressions to a full language |
| `yq` (YAML / TOML / INI edit) | `afdata set cfg.yaml /port --json 443 --require-type integer` | Byte-preserving, comment-preserving, atomic write; fails closed if type or `--expect` check fails (use `get` for redacted display) |
| `awk` / `cut` (table & record pipelines) | `afdata query jobs.csv --where /state --equals-text ready --field id --at /id --to tsv --raw` · `afdata summarize ...` | Real RFC CSV/TSV parsing (quoted commas/newlines, leading zeros preserved) and decimal summaries; no fragile delimiter splitting |
| `grep -q` / `[ ... ]` (check & branch) | `afdata bool equals cfg.json /enabled --equals-json true --raw` · `afdata assert ...` | Clean binary exit contract (`0` valid answer, `1` error or failed `assert`); broken input never masquerades as `false` |
| `sed -i` (literal text replacement) | `afdata text replace notes.txt --old="$old" --new="$new"` | Identical on Linux, macOS, and Windows; requires exactly 1 match by default (`--count`) or leaves file untouched; keep regex captures in `sed`/Perl |
| `find` (regular file listing) | `afdata file list src --recursive --suffix .rs --relative --raw` | Includes hidden entries, skips symlinks, UTF-8 sorted across all 3 OSes; keep age/permission/size filters in `find` |
| `cp` / `mv` / `rm -rf` (file mutations) | `afdata file copy SRC DST` · `file stage` · `file rename` · `file remove PATH --under ROOT` · `file trash` | Exact target path (refuses silent overwrite/nesting), refuses empty/`..`/`/`/`$HOME`/`$PWD`, `--under-tmp` ignores `$TMPDIR` |
| Hand-rolled parser + rollback script | `afdata edit FILE ...` · `afdata plan check` / `plan apply` | Multi-step single-file atomic commit with `--when` / `--expect` / `--schema`, or preflighted multi-file plans with reverse compensation |

Use the shell for branching and external programs. Use `cat` for raw byte concatenation
and `head` for raw byte slicing. Large unbounded streams and concurrent transactions
belong in a dedicated runtime.

```bash
afdata get Cargo.toml /package/name
```

Paths are JSON Pointers. An empty path selects the root. Escape a slash as
`~1` and a tilde as `~0`. A star names a literal key.

## End-to-end: chain typed JSON events into an atomic guarded edit

Instead of gluing together brittle `--raw` shell variables, `afdata` commands speak one structured JSONL protocol (`data` + counted `result` + `error`). Downstream commands verify the upstream receipt and EOF before acting, and every write is guarded, comment-preserving, and atomic.

<!-- file: jobs.jsonl -->
```jsonl
{"id":"a","team":"core","active":true,"latency_ms":120}
{"id":"b","team":"core","active":false,"latency_ms":999}
{"id":"c","team":"core","active":true,"latency_ms":80}
{"id":"d","team":"edge","active":true,"latency_ms":60}
```

<!-- file: release.yaml -->
```yaml
# Rollout config — comments and key order survive
enabled: true
api_key_secret: "sk-live-9f2a"
state: "staging"
max_latency_ms: 0
history:
  - "created"
```

1. **Stream and aggregate over standard AFDATA JSON events** — `query` checks types and filters active rows, then pipes a counted event stream straight into `summarize --from-events -` (which refuses partial or truncated input):

```console
$ afdata query jobs.jsonl --require /active --type boolean --where /active --equals-json true | afdata summarize --from-events - --group-by /team --number /latency_ms
{"data":{"count":2,"group":"core","max":120,"mean":100,"min":80,"sum":200},"kind":"data"}
{"data":{"count":1,"group":"edge","max":60,"mean":60,"min":60,"sum":60},"kind":"data"}
{"kind":"result","result":{"code":"collection","item_count":2}}
```

2. **Pipe a structured result directly into one atomic, guarded `edit`** — check preconditions (`--expect`), pull `/result/value` from stdin (`--from -`), update three fields in one atomic write, and keep YAML comments and secrets intact:

<!-- runs -->
```bash
afdata query jobs.jsonl --require /active --type boolean --where /active --equals-json true \
  | afdata summarize --from-events - --number /latency_ms --output-file summary.json --replace
afdata get summary.json /0/max \
  | afdata edit release.yaml \
      --expect /enabled --equals-json true \
      --expect /state --equals-text staging \
      --set /max_latency_ms --from - --at /result/value \
      --set /state --text live \
      --add /history --text live
```

3. **Inspect the result and verify fail-closed replay** — `get` returns standard AFDATA JSON with `api_key_secret` automatically redacted to `***` (zero configuration), while a second run of the guarded edit exits `1` with a structured error and leaves `release.yaml` untouched:

```console
$ afdata get release.yaml ""
{"kind":"result","result":{"code":"document","format":"yaml","path":"","value":{"api_key_secret":"***","enabled":true,"history":["created","live"],"max_latency_ms":120,"state":"live"}}}
$ afdata edit release.yaml --expect /state --equals-text staging --set /state --text live
{"error":{"code":"expectation_failed","file":"release.yaml","message":"The staged value did not satisfy the condition","path":"/state","retryable":false},"kind":"error"}
```

## Guarded edits, queries, and file coordination

- **Guarded document edits** (`JSON`, `YAML`, `TOML`, `INI`, `dotenv`, `CSV`, `TSV`, `Markdown` frontmatter):
  Use `--when PATH --equals-json true` to skip cleanly (`skipped: true`), `--where` + `--count N` or `--all` to select rows, `--expect` to verify state before each step, `--create-key` to require a new key, and `--schema FILE` to validate the staged document before atomic replacement. Untouched comments, key order, and line endings stay byte-for-byte intact.
- **Typed queries & summaries**:
  ```bash
  afdata query jobs.json --require /active --type boolean \
    --where /active --equals-json true --require /name --type string \
    --select /name --unique --sort --output-file names.json
  afdata query jobs.csv --field job --at /id --field state --at /state \
    --no-header --to tsv --raw
  afdata summarize jobs.json --group-by /team --group-by /state --number /cost --raw
  ```
  Protocol events are the default; pass `--raw` for validated raw bytes or `--output-file FILE` (`--replace`, `--under ROOT`, `--under-tmp`) for atomic publication. Pipe complete invocations through `query --from-events -` so missing terminal counts abort publication.
- **Path-guarded file operations & multi-file plans**:
  `file copy SRC DST` and `file rename SRC DST` require the exact destination path and refuse existing targets unless `--replace` is passed. Every mutating path rejects empty values, `..`, `/`, `$HOME`, `$PWD`, and their ancestors; `--under-tmp` resolves the real OS temp root and ignores `$TMPDIR`. Use `file stage --files paths.json --root src --destination out --preserve-tree` for batches, and `plan check` / `plan apply` (`spec/plan-v1.schema.json`) for preflighted multi-file changes with reverse compensation.
- **Schema validation & symmetric Bash/Zsh/PowerShell scripting**:
  Validate any JSON/YAML/TOML/JSONL/CSV/TSV document offline with `afdata validate config.toml --schema config.schema.json` (or `--contract event|event-stream|cli-spec|cli-help`). Resolve script `argv` across Linux, macOS, and Windows from one YAML/TOML/JSON spec with `afdata cli resolve` (and pipe the resulting protocol `result` event straight into `afdata set`/`edit --from -`), load symmetric helpers via `afdata shell bash` / `afdata shell zsh` / `afdata shell powershell`, lint scripts with `afdata shell check --shell bash|zsh|powershell`, or enforce strict command allowlists with `afdata shell run job.sh --mode strict`.

## Under the hood: building your own agent-first tools

`afdata` saves tokens not only through its commands, but through the **data and CLI contract** underneath them. If you build CLIs, services, or structured logs for AI agents, you can adopt the same contract directly via our libraries for **Rust, Go, Python, TypeScript, and Bash**:

- **Self-describing field suffixes** (`afdata lint`): encode units, strict string formats, and sensitivity directly in field names so agents never guess — durations (`_ns`, `_us`, `_ms`, `_s`, `_minutes`, `_hours`, `_days`), timestamps (`_epoch_*`, `_rfc3339`), integer sizes (`_bytes`), signed integer currencies (`_msats`, `_sats`, `_{code}_cents`, `_{code}_micro`, `_{code}`), strict strings (`_slug`, `_bcp47`, `_utc_offset`, `_rfc3339_date`, `_rfc3339_time`), plus `_percent`, `_secret`, and `_url`.
- **Automatic boundary redaction**: anything ending in `_secret` redacts to `***` across JSON, YAML, and plain (`path=value`) output; `_url` preserves the address while scrubbing userinfo passwords and secret query parameters. Legacy fields use exact `secret_names` / `url_names`. In Rust, `secret::SecretString` prevents accidental printing/serialization, compares in constant time, and wipes memory on drop.
- **Closed-world CLI registries & one-call help**: declare every legal invocation shape once in Rust (`cli-spec-v3`) to generate argv parsing, pre-I/O rejection, compact JSON/plain `--help` (`cli-help-v4`), and Markdown reference docs from one source of truth.
- **One shared protocol across 5 languages**: `json_result` / `json_error` / `json_data` / `json_progress` / `json_log`, `decode_protocol_event`, `render(value, format, redactor)`, `redacted_value`, and `CliEmitter` share identical wire behavior and fixtures across Rust, Go, Python, TypeScript, and Bash (`spec/api-surface.json`).

```bash
cargo add agent-first-data --no-default-features       # Rust library
pip install agent-first-data                           # Python
npm install agent-first-data                           # TypeScript
go get github.com/agentfirstkit/agent-first-data/go    # Go
```

### Manage or validate an Agent Skill

```bash
afdata skill install                      # installs to ~/.agents/skills, ~/.claude/skills, ~/.gemini/config/skills
afdata skill status                       # --scope workspace for project-local skills; --skills-dir DIR for custom agents
afdata skill validate skills/agent-first-data
afdata skill uninstall
```

## Docs

- [Specification](spec/agent-first-data.md) — full convention, suffixes ([registry](spec/suffix-registry-v2.json)), redaction, and protocol
- [CLI reference](docs/cli.md) — generated command & shape reference ([`cli-spec-v3`](spec/cli-spec-v3.schema.json) · [`cli-help-v4`](spec/cli-help-v4.schema.json))
- [Agent Skill](skills/agent-first-data/SKILL.md) — compact agent guide & [documents/queries reference](skills/agent-first-data/references/documents.md)
- [Document CLI](docs/document-cli.md) · [Shell helpers (Bash, Zsh & PowerShell)](docs/bash.md) · [Transport mappings](docs/transport-mappings.md) · [Design decisions](docs/design.md)
- [Benchmarks & datasets](https://github.com/agentfirstkit/agent-first-data-benchmarks) — full 41-task / 678-session results, CSVs, script exhibits, and VM reproduction harness
- Per-language API reference: [Rust](rust) · [Go](go) · [Python](python) · [TypeScript](typescript)

## License

MIT
