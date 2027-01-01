<!-- Canonical focused reference for the installed Agent-First Data skill. -->

# AFDATA Shell Helpers (Bash, Zsh, and PowerShell)

Use `afdata shell bash` (Bash 3.2+ on Linux/macOS), `afdata shell zsh` (Zsh on
macOS/Linux), and `afdata shell powershell` (PowerShell 5.1+ on Windows/macOS/Linux)
with `afdata cli resolve` instead of hand-written option parsers or ad hoc JSON
output. `afdata shell bash` and `afdata shell zsh` emit the same portable script.

## Load

Bash:

```bash
_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE
```

Zsh:

```zsh
_AFDATA_ZSH_SOURCE="$("${AFDATA_BIN:-afdata}" shell zsh)"
source /dev/stdin <<<"$_AFDATA_ZSH_SOURCE"
unset _AFDATA_ZSH_SOURCE
```

PowerShell:

```powershell
$bin = if ($env:AFDATA_BIN) { $env:AFDATA_BIN } else { 'afdata' }
. ([scriptblock]::Create((& $bin shell powershell | Out-String)))
```

## Symmetric helpers (`AFDATA_SHELL_API_VERSION=1`)

| Capability | Bash / Zsh | PowerShell |
|---|---|---|
| Direct CLI call | `afdata_cli ...` | `Invoke-Afdata ...` |
| Resolve argv | `afdata_resolve VAR --spec-file FILE -- "$@"` | `$r = Resolve-AfdataArgs -SpecFile FILE -Argv $args` |
| Read resolved arg | `afdata_arg VAR "$args" KEY [DEFAULT]`, `afdata_arg_lines ARR "$args" KEY` | `$r.Values.<key>`, `$r.ActionId` |
| Silent internal step | `afdata_step ...` | `Invoke-AfdataStep ...` |
| Quiet external command | `afdata_cli shell exec --quiet --raw -- PROG ...` | `Invoke-Afdata shell exec --quiet --raw -- PROG ...` |
| Fail-closed boolean test | `afdata_test ...` | `Test-Afdata ...` |
| Emit events | `afdata_log`, `afdata_progress`, `afdata_data`, `afdata_result`, `afdata_error` | `Write-AfdataLog`, `Write-AfdataProgress`, `Write-AfdataData`, `Write-AfdataResult`, `Write-AfdataError` |

## Resolve argv as structured input

`afdata cli resolve` accepts JSON, YAML, or TOML — either a full `cli-spec-v3`
registry or a compact single-command spec (`name`, optional `about`/`version`/`output`,
and `args`). It prints a standard protocol `result` event (`code: "cli_resolved"`,
values under `/result/values/<id>`) that pipes directly into `afdata set`/`edit --from -`.

Bash (inline YAML spec):

```bash
args=""
afdata_resolve args --spec-file - --spec-format yaml --read-sources -- "$@" <<'YAML'
name: deploy.sh
args:
  - id: project
    positional: true
    required: true
    nonempty: true
  - id: workers
    option: --workers
    type: integer
    default: 4
    range: [1, 64]
  - id: dry_run
    option: --dry-run
    type: flag
  - id: token_secret
    option: --token-secret
    sources: [env, file]
YAML

printf '%s\n' "$args" | afdata_step set release.yaml /workers --from - --at /result/values/workers
afdata_arg project "$args" project
afdata_arg dry_run "$args" dry_run false
if [ "$dry_run" = false ]; then
  afdata_log info "Deploying" --field project --text="$project"
fi
afdata_result "Done"
```

PowerShell (same spec):

```powershell
$r = Resolve-AfdataArgs -SpecFile "$PSScriptRoot/deploy.cli.yaml" -ReadSources -Argv $args
$r.Json | Invoke-AfdataStep set release.yaml /workers --from - --at /result/values/workers
if (-not $r.Values.dry_run) {
    Write-AfdataLog info "Deploying" --field project --text="$($r.Values.project)"
}
Write-AfdataResult "Done"
```

- `--help`, `--version`, and `--docs` print rendered text and exit `0`.
- Invalid arguments exit `1` with a strict JSON error on stderr before domain I/O.
- Resolved `--output` and `--output-to` automatically update `AFDATA_OUTPUT` and
  `AFDATA_OUTPUT_TO` for subsequent `afdata_step` and `afdata_*` / `Write-Afdata*` calls.
- Never put credentials on `argv`; declare `sources: [env, file]` (or `fd`, `prompt`)
  and pass `--read-sources` (`-ReadSources`). Read resolved secrets explicitly
  with `--reveal-secret` in Bash or `$r.Values.<id>` in PowerShell.

## Portability and checks

- Run `afdata shell check SCRIPT` on Bash scripts (guards Bash 3.2 empty arrays
  as `${arr[@]+"${arr[@]}"}`, validates every `afdata` call, and rejects unknown
  `afdata_*` helper calls not in the kit or defined in the script).
- Run `afdata shell check --shell zsh SCRIPT` on Zsh scripts (flags assignments
  to Zsh's read-only `status` variable and checks every `afdata` call).
- Run `afdata shell check --shell powershell SCRIPT` on PowerShell scripts
  (checks `$LASTEXITCODE` handling and `afdata` calls).
- Assign command substitutions before testing them (`val="$(afdata ...)"`).
- Never pipe into `grep -q`; use `afdata_test` / `Test-Afdata` or `afdata assert`.
- Log per-item no-op checks at `debug`; reserve `info` for actual changes and
  final summaries.
