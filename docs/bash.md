# Shell helpers (Bash, Zsh, and PowerShell)

`afdata shell bash`, `afdata shell zsh`, and `afdata shell powershell` print
symmetric, minimal shell helpers for Bash 3.2+ (Linux and macOS), Zsh (macOS
and Linux), and PowerShell 5.1+ (Windows, macOS, and Linux). All three delegate
CLI argument parsing to `afdata cli resolve`, which treats `argv` as a
first-class structured input document and emits a standard AFDATA protocol
`result` event that pipes straight into `afdata set`, `edit`, `query`, or
`read`.

## One symmetric surface across Bash, Zsh, and PowerShell

| Capability | Bash (`afdata shell bash`) / Zsh (`afdata shell zsh`) | PowerShell (`afdata shell powershell`) |
|---|---|---|
| Session init | Silent source, preserves `set -o` | UTF-8 no-BOM console and pipe encoding on Windows |
| Direct CLI call | `afdata_cli ...` | `Invoke-Afdata ...` |
| Resolve CLI arguments | `afdata_resolve VAR --spec-file FILE -- "$@"` | `$r = Resolve-AfdataArgs -SpecFile FILE -Argv $args` |
| Silent internal step | `afdata_step ...` | `Invoke-AfdataStep ...` |
| Fail-closed boolean test | `afdata_test ...` | `Test-Afdata ...` |
| Emit structured events | `afdata_log`, `afdata_progress`, `afdata_data`, `afdata_result`, `afdata_error` | `Write-AfdataLog`, `Write-AfdataProgress`, `Write-AfdataData`, `Write-AfdataResult`, `Write-AfdataError` |

Both helpers expose `AFDATA_SHELL_API_VERSION=1` and honor `AFDATA_BIN`,
`AFDATA_OUTPUT` (default `json`), and `AFDATA_OUTPUT_TO` (default `split`).

## Loading

### Bash 3.2+

```bash
#!/usr/bin/env bash
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE
```

### Zsh

```zsh
#!/usr/bin/env zsh
set -euo pipefail

_AFDATA_ZSH_SOURCE="$("${AFDATA_BIN:-afdata}" shell zsh)"
source /dev/stdin <<<"$_AFDATA_ZSH_SOURCE"
unset _AFDATA_ZSH_SOURCE
```

`afdata shell bash` and `afdata shell zsh` emit the same portable script (one
canonical source, zero duplication). The assignment runs as its own statement
so a missing `afdata` binary stops the script under `set -e` instead of
sourcing an empty stream. Sourcing is silent and does not alter `errexit`,
`nounset`, `pipefail`, or any other option.

### PowerShell 5.1+ / pwsh

```powershell
$ErrorActionPreference = 'Stop'
. ([scriptblock]::Create((& ($env:AFDATA_BIN ?? 'afdata') shell powershell | Out-String)))
```

On Windows PowerShell 5.1, use `if ($env:AFDATA_BIN) { $env:AFDATA_BIN } else { 'afdata' }`.
Dot-sourcing configures UTF-8 without BOM for console I/O and native command pipes
before any `afdata` call runs.

## Arguments as structured input (`afdata cli resolve`)

Declare a script's CLI contract once in JSON, YAML, or TOML — either a compact
single-command script spec or a full multi-command `cli-spec-v3` registry:

```yaml
# deploy.cli.yaml
name: deploy
about: Update worker count and deploy a service
args:
  - id: project
    positional: true
    required: true
    nonempty: true
    about: Project name
  - id: workers
    option: --workers
    type: integer
    default: 4
    range: [1, 64]
    about: Parallel workers
  - id: dry_run
    option: --dry-run
    type: flag
    about: Prepare without applying
  - id: token_secret
    option: --token-secret
    sources: [env, file]
    about: Deployment credential
```

`afdata cli resolve` validates `argv` against the spec, reads any declared
`sources` when `--read-sources` is passed, handles `--help`/`--version`/`--docs`
(`outcome: "text"`), and emits a standard AFDATA protocol `result` event
(`kind: "result"`, `result.code: "cli_resolved"`).

Because the resolved output is a protocol `result` event, you can pipe it
directly into downstream `afdata` document mutations without parsing shell
variables by hand.

### Bash example

```bash
#!/usr/bin/env bash
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

args=""
afdata_resolve args --spec-file "$(dirname "$0")/deploy.cli.yaml" --read-sources -- "$@"

# Pipe resolved arguments directly into a comment-preserving atomic edit.
printf '%s\n' "$args" | afdata_step set release.yaml /workers --from - --at /result/values/workers

project="$(afdata_cli read - /result/values/project --raw --to text <<<"$args")"
if afdata_test equals - /result/values/dry_run --equals-json false <<<"$args"; then
  afdata_log info "Deploying service" --field project --text="$project"
fi

afdata_result --json "{\"project\":\"$project\"}"
```

Small scripts can embed the spec inline via stdin without a sidecar file:

```bash
args=""
afdata_resolve args --spec-file - --spec-format yaml -- "$@" <<'YAML'
name: check.sh
args:
  - id: mode
    positional: true
    type: enum
    values: [fast, full]
    default: fast
YAML
mode="$(afdata_cli read - /result/values/mode --raw --to text <<<"$args")"
```

### PowerShell example

```powershell
$ErrorActionPreference = 'Stop'
$bin = if ($env:AFDATA_BIN) { $env:AFDATA_BIN } else { 'afdata' }
. ([scriptblock]::Create((& $bin shell powershell | Out-String)))

$r = Resolve-AfdataArgs -SpecFile "$PSScriptRoot/deploy.cli.yaml" -ReadSources -Argv $args

# Pipe the protocol result event directly into an atomic edit.
$r.Json | Invoke-AfdataStep set release.yaml /workers --from - --at /result/values/workers

# Or read typed values directly from $r.Values.
if (-not $r.Values.dry_run) {
    Write-AfdataLog info "Deploying service" --field project --text="$($r.Values.project)"
}

Write-AfdataResult --json ("{`"project`":`"" + $r.Values.project + "`"}")
```

### Compact script spec fields

A compact spec is a JSON, YAML, or TOML object with `name` (and no `$schema` or
`commands`). Unknown fields are always rejected (`cli_spec_invalid`).

- Top-level: `name` (required), `about`, `version`, `display_name`, `build`,
  `output` (`protocol` default, or `raw`), and `args` (list).
- Each entry in `args`:
  - `id` (required) — key under `/result/values/<id>`.
  - `option: --long-name` or `positional: true` (mutually exclusive; positionals
    are indexed `0, 1, ...` in declaration order).
  - `type` — `string` (default), `flag`, `integer`, `number`, `enum`, or `json`.
  - `value_name`, `required`, `nonempty` (`string` only), `repeatable`,
    `default`, `range: [min, max]` (`integer`/`number`), `values: [...]` (`enum`),
    `sources: [argv|env|file|fd|prompt]` (long options only), and `about`.

For multi-command CLIs or disjoint option combinations, pass a full
`cli-spec-v3` registry (in JSON, YAML, or TOML) to the exact same
`afdata_resolve` / `Resolve-AfdataArgs` call and dispatch on
`/result/action_id` (`$r.ActionId`).

## Steps, boolean checks, and events

- **Internal steps (`afdata_step` / `Invoke-AfdataStep`)**: run an internal
  `afdata` operation through `afdata shell step` so its own success/data output
  stays hidden while logs, progress, and any failure route to the calling
  script's active `--output` and `--output-to`.
- **Fail-closed boolean checks (`afdata_test` / `Test-Afdata`)**: run
  `afdata bool ... --raw`. A `true` answer succeeds (`0` / `$true`), `false`
  returns non-true (`1` / `$false`), and any I/O, parse, or usage error exits
  the script immediately with status `1` instead of silently taking the `else`
  branch.
- **Structured events (`afdata_log`, `afdata_progress`, `afdata_data`,
  `afdata_result`, `afdata_error` and `Write-Afdata*`)**: forward straight to
  `afdata emit <kind>` with the script's active `AFDATA_OUTPUT` and
  `AFDATA_OUTPUT_TO`, preserving `_secret` and `_url` redaction automatically.

## Static checks and guarded execution

Check Bash 3.2 portability (unguarded empty array expansions under `set -u`),
Zsh read-only `status` assignments, PowerShell `$LASTEXITCODE` handling, and
every `afdata` invocation statically before running:

```bash
afdata shell check deploy.sh
afdata shell check --shell zsh deploy.zsh
afdata shell check --shell powershell deploy.ps1
```

For untrusted or agent-generated scripts that should only run `afdata` (or a
fixed allowlist of absolute executable paths), validate and execute through the
closed Bash subset without invoking a shell evaluator:

```bash
afdata shell run job.sh --mode strict --arg input.json
```
