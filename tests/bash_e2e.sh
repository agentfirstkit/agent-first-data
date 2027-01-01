#!/usr/bin/env bash
# End-to-end checks for the symmetric Bash and PowerShell shell helpers.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOTPATH="$(cd "$SCRIPT_DIR/.." && pwd)"
AFDATA_BIN="${AFDATA_BIN:?set AFDATA_BIN to the afdata executable under test}"
TEST_TMP="$(mktemp -d "${TMPDIR:-/tmp}/afdata-shell-e2e.XXXXXX")"
trap '"$AFDATA_BIN" file remove "$TEST_TMP" --under-tmp >/dev/null 2>&1' EXIT

fail() {
  printf 'Shell e2e failed: %s\n' "$1" >&2
  exit 1
}

valid_stream() {
  "$AFDATA_BIN" validate "$1" --contract event-stream --input-format jsonl >/dev/null
}

# 1. Embedded copies match their canonical source files byte for byte.
"$AFDATA_BIN" shell bash > "$TEST_TMP/exported.sh"
"$AFDATA_BIN" assert same-bytes "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/exported.sh" >/dev/null \
  || fail "afdata shell bash differs from shell/afdata.sh"

"$AFDATA_BIN" shell zsh > "$TEST_TMP/exported.zsh"
"$AFDATA_BIN" assert same-bytes "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/exported.zsh" >/dev/null \
  || fail "afdata shell zsh differs from shell/afdata.sh"

"$AFDATA_BIN" shell powershell > "$TEST_TMP/exported.ps1"
"$AFDATA_BIN" assert same-bytes "$ROOTPATH/shell/afdata.ps1" "$TEST_TMP/exported.ps1" >/dev/null \
  || fail "afdata shell powershell differs from shell/afdata.ps1"

"${OLDEST_BASH:-/bin/bash}" -n "$ROOTPATH/shell/afdata.sh"
"$AFDATA_BIN" shell check "$ROOTPATH/shell/afdata.sh" >/dev/null
"$AFDATA_BIN" shell check --shell zsh "$ROOTPATH/shell/afdata.sh" >/dev/null

# 2. Sourcing shell/afdata.sh is silent and preserves caller shell options.
source_output="$({
  AFDATA_BIN="$AFDATA_BIN" bash -c '
    set -euo pipefail
    before="$(set +o)"
    source "$1"
    after="$(set +o)"
    [ "$before" = "$after" ]
  ' bash "$ROOTPATH/shell/afdata.sh"
} 2>&1)"
[ -z "$source_output" ] || fail "sourcing the Bash helper produced output: $source_output"

# 3. Loading from stdin via here-string works on Bash 3.2+.
legacy_bash="${OLDEST_BASH:-/bin/bash}"
[ -x "$legacy_bash" ] || legacy_bash="$(command -v bash)"
# shellcheck disable=SC2016
"$legacy_bash" -c '
  set -euo pipefail
  exported="$("$1" shell bash)"
  source /dev/stdin <<<"$exported"
  unset exported
  [ "$AFDATA_SHELL_API_VERSION" -eq 1 ]
  declare -F afdata_cli afdata_resolve afdata_arg afdata_arg_lines afdata_step afdata_test afdata_log afdata_progress afdata_data afdata_result afdata_error >/dev/null
' bash "$AFDATA_BIN"

# 3b. afdata_resolve does not shadow caller variable `resolved`, and afdata_arg / afdata_arg_lines read values cleanly.
cat > "$TEST_TMP/arg_helpers.sh" <<'CASE'
set -euo pipefail
source "$1"
resolved=""
afdata_resolve resolved --spec-file - --spec-format yaml -- --flag a b <<'YAML'
name: arg_helpers.sh
args:
  - id: flag
    option: --flag
    type: flag
  - id: name
    option: --name
    type: string
  - id: items
    positional: true
    repeatable: true
YAML
afdata_arg action "$resolved" /result/action_id
afdata_arg flag "$resolved" flag false
afdata_arg name "$resolved" name fallback
afdata_arg_lines items "$resolved" items
printf '%s|%s|%s|%s\n' "$action" "$flag" "$name" "${items[*]}"
CASE
actual="$("$legacy_bash" "$TEST_TMP/arg_helpers.sh" "$ROOTPATH/shell/afdata.sh")"
[ "$actual" = "run|true|fallback|a b" ] || fail "afdata_arg helpers failed: $actual"

# shellcheck disable=SC1091
source "$ROOTPATH/shell/afdata.sh"
export AFDATA_BIN
export AFDATA_OUTPUT="json"
export AFDATA_OUTPUT_TO="split"
[ "$AFDATA_SHELL_API_VERSION" -eq 1 ] || fail "unexpected AFDATA_SHELL_API_VERSION"

# 4. afdata_cli preserves errexit semantics on Bash 3.2+.
cat > "$TEST_TMP/errexit.sh" <<'CASE'
set -euo pipefail
source "$1"
printf 'no\n' > "$2"
if afdata_test has-line "$2" --text=yes; then echo wrong; fi
if afdata_test has-line - --text=yes <<<no; then echo wrong; fi
afdata_cli slug validate -- nul.txt 2>/dev/null || echo "tested $?"
case "$-" in *e*) echo "still on" ;; esac
set +e
afdata_cli slug validate -- nul.txt 2>/dev/null
case "$-" in *e*) echo wrong ;; *) echo "still off" ;; esac
set -e
afdata_cli slug validate -- nul.txt 2>/dev/null
echo wrong
CASE
errexit_status=0
actual="$("$legacy_bash" "$TEST_TMP/errexit.sh" "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/errexit.txt")" || errexit_status=$?
[ "$errexit_status:$actual" = $'1:tested 1\nstill on\nstill off' ] \
  || fail "errexit misjudged afdata_cli: $errexit_status: $actual"

# 5. Structured event helpers honor format/destination and redact secrets.
{
  afdata_log info "Starting" --field token_secret --text="hidden-canary"
  afdata_progress "Halfway" --field done_count --json=1
  afdata_data --json '{"id":1,"token_secret":"hidden-canary"}'
  afdata_result --json '{"duration_ms":12,"token_secret":"hidden-canary"}'
} > "$TEST_TMP/events.stdout" 2> "$TEST_TMP/events.stderr"
valid_stream "$TEST_TMP/events.stdout" || fail "stdout events were not a valid stream"
grep -q hidden-canary "$TEST_TMP/events.stdout" && fail "stdout leaked secret"
grep -q hidden-canary "$TEST_TMP/events.stderr" && fail "stderr leaked secret"
actual="$(afdata_cli query "$TEST_TMP/events.stdout" --input-format jsonl --select /kind --raw --to lines)"
[ "$actual" = $'data\nresult' ] || fail "unexpected stdout kinds: $actual"
actual="$(afdata_cli query "$TEST_TMP/events.stderr" --input-format jsonl --select /kind --raw --to lines)"
[ "$actual" = $'log\nprogress' ] || fail "unexpected stderr kinds: $actual"

err_status=0
(afdata_error sample_failed "Something broke" --hint "Retry later" --retryable true \
  --field token_secret --text="hidden-canary") >"$TEST_TMP/err.out" 2>"$TEST_TMP/err.err" || err_status=$?
[ "$err_status" -eq 1 ] || fail "afdata_error exited $err_status, expected 1"
[ ! -s "$TEST_TMP/err.out" ] || fail "afdata_error wrote to stdout"
grep -q hidden-canary "$TEST_TMP/err.err" && fail "afdata_error leaked secret"
actual="$(afdata_cli read "$TEST_TMP/err.err" /error/code --input-format json --raw --to text)"
[ "$actual" = "sample_failed" ] || fail "afdata_error code mismatch: $actual"

# 6. afdata_step hides internal success/data and forwards diagnostics/errors.
printf '{"count":1}\n' > "$TEST_TMP/step.json"
step_out="$(afdata_step set "$TEST_TMP/step.json" /count --json 2)"
[ -z "$step_out" ] || fail "afdata_step leaked stdout: $step_out"
actual="$(afdata_cli read "$TEST_TMP/step.json" /count --raw --to text)"
[ "$actual" = "2" ] || fail "afdata_step did not apply mutation"

step_status=0
(afdata_step set "$TEST_TMP/missing.json" /count --json 2) >"$TEST_TMP/step-fail.out" 2>"$TEST_TMP/step-fail.err" || step_status=$?
[ "$step_status" -eq 1 ] || fail "afdata_step did not fail on missing file"
[ ! -s "$TEST_TMP/step-fail.out" ] || fail "afdata_step wrote stdout on failure"
actual="$(afdata_cli read "$TEST_TMP/step-fail.err" /error/code --input-format json --raw --to text)"
[ "$actual" = "file_io_failed" ] || fail "afdata_step lost error code: $actual"

# 7. afdata_test distinguishes true (0), false (1), and aborts on errors.
printf '{"port":8080,"path":"/usr/bin"}\n' > "$TEST_TMP/pred.json"
cat > "$TEST_TMP/pred.sh" <<'CASE'
set -euo pipefail
source "$1"
doc="$2"
if afdata_test has "$doc" /port; then echo yes; else echo no; fi
if afdata_test has "$doc" /gone; then echo yes; else echo no; fi
if afdata_test has "$doc" /gone --not; then echo yes; else echo no; fi
if afdata_test equals "$doc" /path --equals-text=/usr/bin; then echo yes; else echo no; fi
if afdata_test has-line - --text=b <<<$'a\nb'; then echo yes; else echo no; fi
CASE
actual="$("$legacy_bash" "$TEST_TMP/pred.sh" "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/pred.json")"
[ "$actual" = $'yes\nno\nyes\nyes\nyes' ] || fail "afdata_test unexpected answers: $actual"

# shellcheck disable=SC2016
for broken in \
  'if afdata_test has "$doc.absent" /port; then echo a; else echo b; fi' \
  'if ! afdata_test has "$doc.absent" /port; then echo a; else echo b; fi' \
  'AFDATA_BIN=afdata-does-not-exist; if afdata_test has "$doc" /port; then echo a; else echo b; fi'; do
  broken_status=0
  # shellcheck disable=SC2016
  broken_out="$("$legacy_bash" -c 'set -euo pipefail; source "$1"; doc="$2"; '"$broken" \
    bash "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/pred.json" 2>/dev/null)" || broken_status=$?
  [ "$broken_status" -eq 1 ] && [ -z "$broken_out" ] \
    || fail "afdata_test failed to abort cleanly on error: status=$broken_status out=$broken_out"
done

# 8. afdata_resolve with compact YAML/TOML/JSON specs, --read-sources, --help,
#    output-plan adoption, and direct piping into `afdata set --from -`.
cat > "$TEST_TMP/deploy.cli.yaml" <<'YAML'
name: deploy.sh
about: Deploy a service
version: "1.0.0"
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
YAML

cat > "$TEST_TMP/release.yaml" <<'YAML'
# Comments stay intact
workers: 2
YAML

cat > "$TEST_TMP/deploy.sh" <<'SCRIPT'
set -euo pipefail
source "$1"
spec="$2"
cfg="$3"
shift 3
afdata_resolve args --spec-file "$spec" --read-sources -- "$@"
printf '%s\n' "$args" | afdata_cli set "$cfg" /workers --from - --at /result/values/workers >/dev/null
project="$(afdata_cli read - /result/values/project --raw --to text <<<"$args")"
dry_run="$(afdata_cli read - /result/values/dry_run --raw --to text <<<"$args")"
token="$(afdata_cli read - /result/values/token_secret --raw --to text --reveal-secret <<<"$args")"
afdata_result --json "{\"project\":\"$project\",\"dry_run\":$dry_run,\"token_len\":${#token}}"
SCRIPT

out="$(DEPLOY_TOK="top-secret" "$legacy_bash" "$TEST_TMP/deploy.sh" \
  "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/release.yaml" \
  web --workers 12 --dry-run --token-secret-env DEPLOY_TOK --output plain)"
case "$out" in
  *"project=web"* | *"dry_run=true"*) ;;
  *) fail "afdata_resolve did not propagate --output plain: $out" ;;
esac
case "$out" in
  *"token_len=10"*) ;;
  *) fail "afdata_resolve --read-sources lost secret: $out" ;;
esac
case "$out" in *top-secret*) fail "secret leaked into output" ;; esac
actual="$(cat "$TEST_TMP/release.yaml")"
[ "$actual" = $'# Comments stay intact\nworkers: 12' ] \
  || fail "piping afdata_resolve into afdata set failed: $actual"

# --help prints help and exits 0 without running script body.
help_out="$("$legacy_bash" "$TEST_TMP/deploy.sh" \
  "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/release.yaml" \
  --help --output plain)"
case "$help_out" in
  *"Deploy a service"* | *"--workers"*) ;;
  *) fail "--help output unexpected: $help_out" ;;
esac

# --version prints version event and exits 0.
ver_out="$("$legacy_bash" "$TEST_TMP/deploy.sh" \
  "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/release.yaml" \
  --version)"
actual="$(printf '%s\n' "$ver_out" | afdata_cli read - /result/version --raw --to text)"
[ "$actual" = "1.0.0" ] || fail "--version unexpected: $ver_out"

# Bad argument exits 1 with structured error and leaves release.yaml untouched.
bad_status=0
"$legacy_bash" "$TEST_TMP/deploy.sh" \
  "$ROOTPATH/shell/afdata.sh" "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/release.yaml" \
  web --workers 999 >"$TEST_TMP/bad.out" 2>"$TEST_TMP/bad.err" || bad_status=$?
[ "$bad_status" -eq 1 ] || fail "invalid range exited $bad_status"
[ ! -s "$TEST_TMP/bad.out" ] || fail "invalid range wrote stdout"
actual="$(afdata_cli read "$TEST_TMP/bad.err" /error/code --input-format json --raw --to text)"
[ "$actual" = "cli_invalid_argument_value" ] || fail "wrong error code: $actual"

# Inline YAML heredoc spec works cleanly on Bash 3.2+.
cat > "$TEST_TMP/inline.sh" <<'SCRIPT'
set -euo pipefail
source "$1"
shift
afdata_resolve args --spec-file - --spec-format yaml -- "$@" <<'YAML'
name: inline.sh
args:
  - id: mode
    positional: true
    type: enum
    values: [fast, full]
    default: fast
YAML
afdata_cli read - /result/values/mode --raw --to text <<<"$args"
SCRIPT
actual="$("$legacy_bash" "$TEST_TMP/inline.sh" "$ROOTPATH/shell/afdata.sh")"
[ "$actual" = "fast" ] || fail "inline YAML heredoc default failed: $actual"
actual="$("$legacy_bash" "$TEST_TMP/inline.sh" "$ROOTPATH/shell/afdata.sh" full)"
[ "$actual" = "full" ] || fail "inline YAML heredoc arg failed: $actual"

# 9. Zsh e2e checks when zsh is available (same embedded helper script).
if command -v zsh >/dev/null 2>&1; then
  printf '# Zsh comment\nworkers: 2\n' > "$TEST_TMP/zsh-release.yaml"
  cat > "$TEST_TMP/deploy.zsh" <<'ZSH'
set -euo pipefail
_src="$("$AFDATA_BIN" shell zsh)"
source /dev/stdin <<<"$_src"
unset _src
[ "$AFDATA_SHELL_API_VERSION" -eq 1 ]
spec="$1"
cfg="$2"
shift 2
args=""
afdata_resolve args --spec-file "$spec" --read-sources -- "$@"
printf '%s\n' "$args" | afdata_step set "$cfg" /workers --from - --at /result/values/workers
if ! afdata_test equals - /result/values/workers --equals-json 20 <<<"$args"; then
  exit 1
fi
project="$(afdata_cli read - /result/values/project --raw --to text <<<"$args")"
afdata_result --json "{\"project\":\"$project\",\"workers\":20}"
ZSH
  "$AFDATA_BIN" shell check --shell zsh "$TEST_TMP/deploy.zsh" >/dev/null
  zsh_out="$(AFDATA_BIN="$AFDATA_BIN" DEPLOY_TOK="zsh-secret" zsh "$TEST_TMP/deploy.zsh" \
    "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/zsh-release.yaml" \
    "hello world" --workers 20 --token-secret-env DEPLOY_TOK)"
  actual="$(printf '%s\n' "$zsh_out" | afdata_cli read - /result/project --raw --to text)"
  [ "$actual" = "hello world" ] || fail "Zsh e2e result mismatch: $zsh_out"
  actual="$(cat "$TEST_TMP/zsh-release.yaml")"
  [ "$actual" = $'# Zsh comment\nworkers: 20' ] \
    || fail "Zsh pipe to afdata set failed: $actual"

  zsh_help="$(AFDATA_BIN="$AFDATA_BIN" zsh "$TEST_TMP/deploy.zsh" \
    "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/zsh-release.yaml" --help --output plain)"
  case "$zsh_help" in
    *"Deploy a service"*) ;;
    *) fail "Zsh --help failed: $zsh_help" ;;
  esac

  # Ensure AFDATA_OUTPUT_TO=stdout routes afdata_test errors to stdout in zsh.
  zsh_err_rc=0
  # shellcheck disable=SC2016
  zsh_err="$(AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT_TO=stdout zsh -c '
    set -euo pipefail
    _src="$("$AFDATA_BIN" shell zsh)"
    source /dev/stdin <<<"$_src"
    if afdata_test equals /nonexistent.json /a --equals-json true; then echo wrong; fi
  ')" || zsh_err_rc=$?
  [ "$zsh_err_rc" -eq 1 ] || fail "Zsh afdata_test error did not exit 1"
  actual="$(printf '%s\n' "$zsh_err" | afdata_cli read - /error/code --raw --to text)"
  [ "$actual" = "file_io_failed" ] || fail "Zsh afdata_test stdout routing lost error: $zsh_err"
fi

# 10. Symmetric PowerShell e2e checks when pwsh is available.
if command -v pwsh >/dev/null 2>&1; then
  "$AFDATA_BIN" shell check --shell powershell "$ROOTPATH/shell/afdata.ps1" >/dev/null
  printf '# PowerShell comment\nworkers: 2\n' > "$TEST_TMP/ps-release.yaml"
  cat > "$TEST_TMP/deploy.ps1" <<'PS1'
$ErrorActionPreference = 'Stop'
. ([scriptblock]::Create((& $env:AFDATA_BIN shell powershell | Out-String)))
if ($AFDATA_SHELL_API_VERSION -ne 1) { throw "unexpected API version" }
$specFile = $args[0]
$cfgFile = $args[1]
$rest = if ($args.Length -gt 2) { $args[2..($args.Length - 1)] } else { @() }
$r = Resolve-AfdataArgs -SpecFile $specFile -ReadSources -Argv $rest
$r.Json | Invoke-Afdata set $cfgFile /workers --from - --at /result/values/workers | Out-Null
$ok = $r.Json | Test-Afdata equals - /result/values/workers --equals-json 16
if (-not $ok) { throw "Test-Afdata mismatch" }
Invoke-AfdataStep read $cfgFile /workers
Write-AfdataResult --json ("{`"project`":`"" + $r.Values.project + "`",`"workers`":" + $r.Values.workers + "}")
PS1
  ps_out="$(AFDATA_BIN="$AFDATA_BIN" DEPLOY_TOK="ps-secret" pwsh -NoProfile -File "$TEST_TMP/deploy.ps1" \
    "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/ps-release.yaml" \
    web --workers 16 --token-secret-env DEPLOY_TOK)"
  actual="$(printf '%s\n' "$ps_out" | afdata_cli read - /result/workers --raw --to text)"
  [ "$actual" = "16" ] || fail "PowerShell e2e result mismatch: $ps_out"
  actual="$(cat "$TEST_TMP/ps-release.yaml")"
  [ "$actual" = $'# PowerShell comment\nworkers: 16' ] \
    || fail "PowerShell pipe to afdata set failed: $actual"

  ps_help="$(AFDATA_BIN="$AFDATA_BIN" pwsh -NoProfile -File "$TEST_TMP/deploy.ps1" \
    "$TEST_TMP/deploy.cli.yaml" "$TEST_TMP/ps-release.yaml" --help --output plain)"
  case "$ps_help" in
    *"Deploy a service"*) ;;
    *) fail "PowerShell --help failed: $ps_help" ;;
  esac
fi

printf 'Shell e2e passed\n'
