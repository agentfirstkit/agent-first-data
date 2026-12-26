#!/usr/bin/env bash
# End-to-end checks for the sourceable Bash authoring kit.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOTPATH="$(cd "$SCRIPT_DIR/.." && pwd)"
AFDATA_BIN="${AFDATA_BIN:?set AFDATA_BIN to the afdata executable under test}"
TEST_TMP="$(mktemp -d "${TMPDIR:-/tmp}/afdata-bash-e2e.XXXXXX")"
trap 'rm -rf "$TEST_TMP"' EXIT

# A Windows-native Bash makes `ln -s` copy the target instead of linking to it
# unless asked for real links. Left alone, every symlink case below would be
# testing a plain directory — passing or failing for reasons that have nothing
# to do with what the guard decides about links. Asking for native links makes
# the platform either provide them or fail outright, and the assertion after the
# first one turns a silent downgrade into a named failure. Harmless elsewhere:
# nothing but MSYS reads this.
export MSYS=winsymlinks:nativestrict

fail() {
  printf 'Bash e2e failed: %s\n' "$1" >&2
  exit 1
}

valid_stream() {
  "$AFDATA_BIN" validate "$1" --contract event-stream --input-format jsonl >/dev/null
}

"$AFDATA_BIN" shell bash > "$TEST_TMP/exported.sh"
cmp "$ROOTPATH/bash/afdata.sh" "$TEST_TMP/exported.sh" \
  || fail "afdata shell bash differs from bash/afdata.sh"
"${OLDEST_BASH:-/bin/bash}" -n "$ROOTPATH/bash/afdata.sh"

source_output="$({
  AFDATA_BIN="$AFDATA_BIN" bash -c '
    set -euo pipefail
    before="$(set +o)"
    source "$1"
    after="$(set +o)"
    [ "$before" = "$after" ]
  ' bash "$ROOTPATH/bash/afdata.sh"
} 2>&1)"
[ -z "$source_output" ] || fail "sourcing the library produced output"

legacy_bash="${OLDEST_BASH:-/bin/bash}"
[ -x "$legacy_bash" ] || legacy_bash="$(command -v bash)"
# The single-quoted program is intentionally expanded by the child Bash.
# shellcheck disable=SC2016
"$legacy_bash" -c '
  set -euo pipefail
  exported_library="$("$1" shell bash)"
  source /dev/stdin <<<"$exported_library"
  unset exported_library
  declare -F afdata_log >/dev/null
' bash "$AFDATA_BIN"

# The absolute path is resolved at runtime; the library is checked separately.
# shellcheck disable=SC1091
source "$ROOTPATH/bash/afdata.sh"
export AFDATA_BIN
export AFDATA_OUTPUT="json"
export AFDATA_OUTPUT_TO="split"

actual="$(afdata_cli slug generate -- 'Café Notes')"
[ "$actual" = "café-notes" ] || fail "afdata_cli slug generate gave another segment: $actual"
afdata_cli slug validate -- "$actual" >/dev/null || fail "afdata_cli slug validate refused $actual"
if afdata_cli slug validate -- "nul.txt" >/dev/null 2>"$TEST_TMP/slug-error.json"; then
  fail "afdata_cli slug validate accepted a reserved segment"
fi
actual="$(afdata_cli value "$TEST_TMP/slug-error.json" /error/code)"
[ "$actual" = "invalid_portable_slug" ] || fail "afdata_cli slug validate lost the structured error"

# errexit judges afdata_cli as it judges any command: a status the caller tests
# never ends the script, any other failure does, and the option stays as it was.
# GNU Bash 3.2 ends the script at a tested `command` that fails; the one macOS
# ships does not, so OLDEST_BASH has to name a GNU build to see the difference.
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
actual="$("${OLDEST_BASH:-/bin/bash}" "$TEST_TMP/errexit.sh" "$ROOTPATH/bash/afdata.sh" "$TEST_TMP/errexit.txt")" || errexit_status=$?
[ "$errexit_status:$actual" = "1:tested 1
still on
still off" ] || fail "errexit misjudged afdata_cli: $errexit_status: $actual"
[ "$AFDATA_BASH_API_VERSION" -eq 6 ] \
  || fail "unexpected Bash authoring API version"

cat > "$TEST_TMP/config.toml" <<'TOML'
[server]
host = "example.com"
TOML

! declare -F afdata_config_get >/dev/null || fail "afdata_config_get must not exist; callers use afdata_cli value"
actual="$(afdata_cli value "$TEST_TMP/config.toml" /server/host)"; [ "$actual" = example.com ] \
  || fail "afdata value did not read the configured value"
actual="$(afdata_cli value "$TEST_TMP/config.toml" /server/port --default-text 8080)"; [ "$actual" = 8080 ] \
  || fail "afdata value did not apply the default"

result_output="$(afdata_result "Build complete")"
actual="$(printf '%s' "$result_output" | afdata_cli value - /kind)"; [ "$actual" = result ] \
  || fail "afdata_result did not emit a result event"
actual="$(printf '%s' "$result_output" | afdata_cli value - /result)"; [ "$actual" = "Build complete" ] \
  || fail "afdata_result changed the message"

structured_result="$(afdata_result --json '{"duration_ms":12,"count":3,"token_secret":"hidden-canary"}')"
actual="$(printf '%s' "$structured_result" | afdata_cli value - /result/duration_ms)"; [ "$actual" = 12 ] \
  || fail "structured result lost its numeric value"
printf '%s\n' "$structured_result" > "$TEST_TMP/structured.jsonl"
afdata_cli lint "$TEST_TMP/structured.jsonl" > "$TEST_TMP/structured-lint.json"
actual="$(afdata_cli value "$TEST_TMP/structured-lint.json" /result/code)"; [ "$actual" = lint_passed ] \
  || fail "structured result failed lint"
case "$structured_result" in *hidden-canary*) fail "structured result leaked a secret" ;; esac
_AFDATA_BASH_CHILD=1 afdata_result --json '{"duration_ms":12,"token_secret":"hidden-canary"}' \
  > "$TEST_TMP/child-json.stdout" 2> "$TEST_TMP/child-json.stderr"
[ ! -s "$TEST_TMP/child-json.stdout" ] || fail "child emitted a terminal result"
actual="$(afdata_cli value --input-format json "$TEST_TMP/child-json.stderr" /kind)"; [ "$actual" = log ] || fail "child result was not diagnostic"
actual="$(afdata_cli value --input-format json "$TEST_TMP/child-json.stderr" /log/result/duration_ms)"; [ "$actual" = 12 ] \
  || fail "child result lost its structure"
case "$(cat "$TEST_TMP/child-json.stderr")" in *hidden-canary*) fail "child result leaked a secret" ;; esac

# Data is part of the output: on stdout beside the result, and still data when
# the script is another one's child.
{
  afdata_data --json '{"id":7,"token_secret":"hidden-canary"}'
  _AFDATA_BASH_CHILD=1 afdata_data "second row"
  afdata_progress "Reading" --field done_rows --json=2
  afdata_result --json '{"count":2}'
} > "$TEST_TMP/data.jsonl" 2> "$TEST_TMP/data.stderr"
valid_stream "$TEST_TMP/data.jsonl" || fail "data and result were not a valid stream"
actual="$(afdata_cli values "$TEST_TMP/data.jsonl" /kind --each '')"
[ "$actual" = $'data\ndata\nresult' ] || fail "stdout carried '$actual'"
actual="$(afdata_cli value "$TEST_TMP/data.jsonl" /0/data/id)"; [ "$actual" = 7 ] || fail "data lost its value"
actual="$(afdata_cli value "$TEST_TMP/data.jsonl" /1/data)"; [ "$actual" = "second row" ] || fail "a data message changed"
grep -q hidden-canary "$TEST_TMP/data.jsonl" && fail "data leaked a secret"
actual="$(afdata_cli values "$TEST_TMP/data.stderr" --input-format jsonl /kind --each '')"
[ "$actual" = progress ] || fail "stderr carried '$actual'"
for bad_data in "" "--json"; do
  data_status=0
  afdata_data "$bad_data" > "$TEST_TMP/bad-data.jsonl" 2> "$TEST_TMP/bad-data.stderr" || data_status=$?
  [ "$data_status" -eq 2 ] && [ ! -s "$TEST_TMP/bad-data.jsonl" ] || fail "afdata_data accepted '$bad_data'"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/bad-data.stderr" /error/code)"
  [ "$actual" = cli_error ] || fail "afdata_data '$bad_data' gave error.code $actual"
done

json_error_status=0
afdata_result --json '{"token_secret":"invalid-json-canary",' \
  > "$TEST_TMP/invalid-json.stdout" 2> "$TEST_TMP/invalid-json.stderr" || json_error_status=$?
[ "$json_error_status" -eq 2 ] || fail "malformed JSON did not return a usage error"
[ ! -s "$TEST_TMP/invalid-json.stdout" ] || fail "malformed JSON emitted a successful result"
case "$(cat "$TEST_TMP/invalid-json.stderr")" in *invalid-json-canary*) fail "JSON parse error echoed the payload" ;; esac

child_json_error_status=0
_AFDATA_BASH_CHILD=1 afdata_result --json '{"token_secret":"child-invalid-canary",' \
  > "$TEST_TMP/child-invalid.stdout" 2> "$TEST_TMP/child-invalid.stderr" || child_json_error_status=$?
[ "$child_json_error_status" -eq 2 ] || fail "child malformed JSON did not return a usage error"
[ ! -s "$TEST_TMP/child-invalid.stdout" ] || fail "child malformed JSON wrote to stdout"
actual="$(afdata_cli value --input-format json "$TEST_TMP/child-invalid.stderr" /error/code)"; [ "$actual" = cli_invalid_argument_value ] \
  || fail "child malformed JSON failed without saying why"
case "$(cat "$TEST_TMP/child-invalid.stderr")" in *child-invalid-canary*) fail "child JSON parse error echoed the payload" ;; esac

# A lone --json is a payload left out. Top level and child alike must answer
# with the helper's own usage error, not one about an `emit` command the
# caller never wrote.
for child_mode in "" 1; do
  missing_json_status=0
  _AFDATA_BASH_CHILD="$child_mode" afdata_result --json \
    > "$TEST_TMP/missing-json.stdout" 2> "$TEST_TMP/missing-json.stderr" || missing_json_status=$?
  [ "$missing_json_status" -eq 2 ] || fail "afdata_result --json (child=$child_mode) did not return a usage error"
  [ ! -s "$TEST_TMP/missing-json.stdout" ] || fail "afdata_result --json (child=$child_mode) wrote to stdout"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/missing-json.stderr" /error/message)"
  [ "$actual" \
    = "afdata_result requires a nonempty MESSAGE or one typed value such as --json JSON" ] \
    || fail "afdata_result --json (child=$child_mode) failed with someone else's error"
done

# A value event takes every typed spelling and option `emit` does. In a child
# the value moves under `result`, and a foreign region moves with it.
rows_json='{"api_secret":"hidden-canary","rows":[{"token_secret":"kept"}]}'
rows_masked='{"api_secret":"***","rows":[{"token_secret":"kept"}]}'
printf '%s' "$rows_json" > "$TEST_TMP/rows.json"
for value_args in "--foreign-at /rows --json-file" "--foreign-at=/rows --json-file"; do
  # shellcheck disable=SC2086
  afdata_result $value_args "$TEST_TMP/rows.json" --trace '{"duration_ms":3}' > "$TEST_TMP/value.jsonl" \
    || fail "afdata_result rejected $value_args"
  actual="$(cat "$TEST_TMP/value.jsonl")"
  [ "$actual" = '{"kind":"result","result":'"$rows_masked"',"trace":{"duration_ms":3}}' ] \
    || fail "afdata_result $value_args emitted $actual"
  # shellcheck disable=SC2086
  _AFDATA_BASH_CHILD=1 afdata_result $value_args "$TEST_TMP/rows.json" --trace '{"duration_ms":3}' \
    2> "$TEST_TMP/value.stderr" || fail "child afdata_result rejected $value_args"
  actual="$(cat "$TEST_TMP/value.stderr")"
  [ "$actual" = '{"kind":"log","log":{"level":"info","message":"child result","result":'"$rows_masked"'},"trace":{"duration_ms":3}}' ] \
    || fail "child afdata_result $value_args emitted $actual"
done
# What `emit` takes, the event helpers pass on. Both lists come from its help, so
# an option added there cannot be taken for a message here.
emit_options=()
for emit_kind in result data log progress error; do
  afdata_cli emit "$emit_kind" --help > "$TEST_TMP/emit-help.json"
  afdata_into emit_options keys "$TEST_TMP/emit-help.json" /result/help/notes
  for emit_option in ${emit_options[@]+"${emit_options[@]}"}; do
    case "$emit_option" in
      --output | --output-to | --stdout-file | --stderr-file) continue ;;
      --text* | --json*)
        _afdata_is_value_option "$emit_option" \
          || fail "the event helpers do not know the value option $emit_option"
        _afdata_is_value_option "$emit_option=x" \
          || fail "the event helpers do not know the value option $emit_option=VALUE"
        ;;
      --*)
        _afdata_is_event_option "$emit_option" \
          || fail "the event helpers do not know the option $emit_option"
        ;;
    esac
  done
done
export AFDATA_E2E_PAYLOAD='{"n":1}'
for env_spelling in "--json-env=AFDATA_E2E_PAYLOAD" "--json-env AFDATA_E2E_PAYLOAD"; do
  # shellcheck disable=SC2086 # one word or two is what is under test
  actual="$(afdata_result $env_spelling)"
  [ "$actual" = '{"kind":"result","result":{"n":1}}' ] \
    || fail "afdata_result $env_spelling emitted $actual"
done
unset AFDATA_E2E_PAYLOAD

# Git Bash rewrites an argument that looks like an absolute path, so a pointer
# has to reach the CLI in a spelling the kit excludes. Which spelling it uses is
# decided by $OSTYPE, so it is checked on every platform.
cat > "$TEST_TMP/argv-probe" <<'STUB'
#!/usr/bin/env bash
printf '%s|' "${MSYS2_ARG_CONV_EXCL:-}" "$@"
STUB
chmod +x "$TEST_TMP/argv-probe"
afdata_cli shell bash > "$TEST_TMP/kit.sh"
cat > "$TEST_TMP/msys-argv" <<'STUB'
#!/usr/bin/env bash
source "${0%/*}/kit.sh"
OSTYPE="$1"
shift
AFDATA_BIN="${0%/*}/argv-probe"
unset MSYS2_ARG_CONV_EXCL
[ -z "${PROBE_CONV_EXCL:-}" ] || export MSYS2_ARG_CONV_EXCL="$PROBE_CONV_EXCL"
"$@"
STUB
# Git Bash calls itself either name, depending on its version.
for git_bash in msys cygwin; do
  for msys_verb in emit lint render object array; do
    actual="$(bash "$TEST_TMP/msys-argv" "$git_bash" afdata_cli "$msys_verb" x --foreign-at /rows -- --foreign-at /kept)"
    [ "$actual" = "--foreign-at=|$msys_verb|x|--foreign-at=/rows|--|--foreign-at|/kept|" ] \
      || fail "afdata_cli $msys_verb left a pointer to $git_bash: $actual"
  done
  actual="$(bash "$TEST_TMP/msys-argv" "$git_bash" afdata_cli value file.json /name)"
  [ "$actual" = "*|value|file.json|/name|" ] || fail "afdata_cli value left a pointer to $git_bash: $actual"
  # The operands of `file` are paths, converted whatever the caller excludes.
  for msys_excluded in '' '*'; do
    actual="$(PROBE_CONV_EXCL="$msys_excluded" bash "$TEST_TMP/msys-argv" "$git_bash" afdata_cli file remove /c/x --under /c)"
    [ "$actual" = "|file|remove|/c/x|--under|/c|" ] \
      || fail "afdata_cli file kept $git_bash from converting its paths: $actual"
  done
  for msys_role in test assert; do
    actual="$(bash "$TEST_TMP/msys-argv" "$git_bash" "afdata_$msys_role" has file.json /name)"
    [ "$actual" = "*|$msys_role|has|file.json|/name|" ] \
      || fail "afdata_$msys_role left a pointer to $git_bash: $actual"
  done
  actual="$(bash "$TEST_TMP/msys-argv" "$git_bash" afdata_log info hi --foreign-at /rows)"
  case "$actual" in
    *"|--foreign-at=/rows|"*) ;;
    *) fail "afdata_log left a pointer to $git_bash: $actual" ;;
  esac
done

actual="$(afdata_data --text=--json --trace '{"page":1}')"
[ "$actual" = '{"data":"--json","kind":"data","trace":{"page":1}}' ] || fail "afdata_data --text emitted $actual"
actual="$(afdata_result "done" --trace '{"duration_ms":3}')"
[ "$actual" = '{"kind":"result","result":"done","trace":{"duration_ms":3}}' ] || fail "a message with a trace emitted $actual"
actual="$(afdata_result "--no-x")"
[ "$actual" = '{"kind":"result","result":"--no-x"}' ] || fail "a message starting with -- emitted $actual"
for child_mode in "" 1; do
  for value_args in "a b" "--trace {}" "--json 1 --json 2" "--json 1 --text"; do
    value_status=0
    # shellcheck disable=SC2086
    _AFDATA_BASH_CHILD="$child_mode" afdata_result $value_args \
      > "$TEST_TMP/value.jsonl" 2> "$TEST_TMP/value.stderr" || value_status=$?
    actual="$(afdata_cli value --input-format json "$TEST_TMP/value.stderr" /error/code)"
    [ "$value_status" -eq 2 ] && [ ! -s "$TEST_TMP/value.jsonl" ] && [ "$actual" = cli_error ] \
      || fail "afdata_result $value_args (child=$child_mode) returned $value_status with $actual"
  done
done

# Messages are forwarded as values, so one that starts with `-` is not read
# as a flag.
dash_result="$(afdata_result "-5 files")" || fail "afdata_result rejected a message starting with -"
actual="$(printf '%s' "$dash_result" | afdata_cli value - /result)"; [ "$actual" = "-5 files" ] \
  || fail "afdata_result changed a message starting with -"
afdata_log warn "--dry-run set" 2> "$TEST_TMP/dash-log.stderr" \
  || fail "afdata_log rejected a message starting with -"
actual="$(afdata_cli value --input-format json "$TEST_TMP/dash-log.stderr" /log/message)"; [ "$actual" = "--dry-run set" ] \
  || fail "afdata_log changed a message starting with -"
dash_error_status=0
afdata_error build_failed "-x is unsupported" "--no-x instead" \
  2> "$TEST_TMP/dash-error.stderr" || dash_error_status=$?
[ "$dash_error_status" -eq 1 ] || fail "afdata_error with dash-led text did not return status 1"
actual="$(afdata_cli value --input-format json "$TEST_TMP/dash-error.stderr" /error/message)"; [ "$actual" = "-x is unsupported" ] \
  || fail "afdata_error changed a message starting with -"
actual="$(afdata_cli value --input-format json "$TEST_TMP/dash-error.stderr" /error/hint)"; [ "$actual" = "--no-x instead" ] \
  || fail "afdata_error changed a hint starting with -"

# Each event helper takes typed payload members after its own arguments.
afdata_log info "copied" --field target --text="-x" --field files --json=3 --field api_secret --text=field-canary \
  2> "$TEST_TMP/fields.stderr" || fail "afdata_log rejected --field"
actual="$(cat "$TEST_TMP/fields.stderr")"
[ "$actual" = '{"kind":"log","log":{"api_secret":"***","files":3,"level":"info","message":"copied","target":"-x"}}' ] \
  || fail "afdata_log emitted $actual"
afdata_progress "copying" --field done_files --json=1 --field target --text=a 2> "$TEST_TMP/fields.stderr" || fail "afdata_progress rejected --field"
actual="$(cat "$TEST_TMP/fields.stderr")"
[ "$actual" = '{"kind":"progress","progress":{"done_files":1,"message":"copying","target":"a"}}' ] \
  || fail "afdata_progress emitted $actual"
field_status=0
afdata_error copy_failed "copy failed" --field target --text=a 2> "$TEST_TMP/fields.stderr" || field_status=$?
actual="$(cat "$TEST_TMP/fields.stderr")"
[ "$field_status" -eq 1 ] \
  && [ "$actual" = '{"error":{"code":"copy_failed","message":"copy failed","target":"a"},"kind":"error"}' ] \
  || fail "afdata_error returned $field_status and emitted $actual"

# The other options of `emit` pass through as well.
afdata_log info "copied" --trace '{"duration_ms":3,"api_secret":"trace-canary"}' --field a --json=1 \
  2> "$TEST_TMP/fields.stderr" || fail "afdata_log rejected --trace"
actual="$(cat "$TEST_TMP/fields.stderr")"
[ "$actual" = '{"kind":"log","log":{"a":1,"level":"info","message":"copied"},"trace":{"api_secret":"***","duration_ms":3}}' ] \
  || fail "afdata_log --trace emitted $actual"
afdata_progress "copying" --timestamp-now 2> "$TEST_TMP/fields.stderr" || fail "afdata_progress rejected --timestamp-now"
actual="$(afdata_cli type --input-format json "$TEST_TMP/fields.stderr" /trace/timestamp_epoch_ms)"
[ "$actual" = number ] || fail "--timestamp-now wrote a $actual"
field_status=0
afdata_error copy_failed "copy failed" --retryable=true 2> "$TEST_TMP/fields.stderr" || field_status=$?
actual="$(cat "$TEST_TMP/fields.stderr")"
[ "$field_status" -eq 1 ] \
  && [ "$actual" = '{"error":{"code":"copy_failed","message":"copy failed","retryable":true},"kind":"error"}' ] \
  || fail "afdata_error --retryable returned $field_status and emitted $actual"

afdata_progress "-compiling" --field done_files --json=3 2> "$TEST_TMP/progress.stderr" || fail "afdata_progress failed"
actual="$(cat "$TEST_TMP/progress.stderr")"
[ "$actual" = '{"kind":"progress","progress":{"done_files":3,"message":"-compiling"}}' ] \
  || fail "afdata_progress emitted $actual"
for progress_args in "" "m x" "m 1 2"; do
  progress_status=0
  # shellcheck disable=SC2086
  afdata_progress $progress_args > "$TEST_TMP/progress.stdout" 2>&1 || progress_status=$?
  [ "$progress_status" -eq 2 ] || fail "afdata_progress '$progress_args' returned $progress_status, not 2"
done

afdata_log info "Building project" > "$TEST_TMP/log.stdout" 2> "$TEST_TMP/log.stderr"
[ ! -s "$TEST_TMP/log.stdout" ] || fail "afdata_log wrote to stdout under split routing"
actual="$(afdata_cli value --input-format json "$TEST_TMP/log.stderr" /kind)"; [ "$actual" = log ] \
  || fail "afdata_log did not emit a log event"
actual="$(afdata_cli value --input-format json "$TEST_TMP/log.stderr" /log/level)"; [ "$actual" = info ] \
  || fail "afdata_log changed the level"

if afdata_error build_failed "Build failed" "Inspect child output" \
  > "$TEST_TMP/error.stdout" 2> "$TEST_TMP/error.stderr"; then
  fail "afdata_error returned success"
else
  error_status=$?
fi
[ "$error_status" -eq 1 ] || fail "afdata_error did not return status 1"
[ ! -s "$TEST_TMP/error.stdout" ] || fail "afdata_error wrote to stdout under split routing"
actual="$(afdata_cli value --input-format json "$TEST_TMP/error.stderr" /error/code)"; [ "$actual" = build_failed ] \
  || fail "afdata_error changed the code"

config_path=""
dry_run=false
project=""
afdata_args_begin "demo.sh [OPTIONS] PROJECT"
afdata_args_option config_path --config PATH "Configuration file" config.toml
afdata_args_flag dry_run --dry-run "Do not perform writes"
afdata_args_positional project PROJECT "Project to build"
afdata_args_rest ARG "Arguments forwarded to the child command"
afdata_args_parse --config custom.toml --dry-run --output plain demo -- --locked feature-x
[ "$config_path" = custom.toml ] || fail "argument option was not assigned"
[ "$dry_run" = true ] || fail "argument flag was not assigned"
[ "$project" = demo ] || fail "positional argument was not assigned"
[ "$AFDATA_OUTPUT" = plain ] || fail "built-in --output was not assigned"
[ "${AFDATA_ARGS_REST[0]}" = --locked ] || fail "first rest argument was not preserved"
[ "${AFDATA_ARGS_REST[1]}" = feature-x ] || fail "second rest argument was not preserved"

# The choice is this script's own; only afdata_call hands it on.
# The child expands the single-quoted programs.
# shellcheck disable=SC2016
propagated_output="$(
  export AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split
  afdata_args_begin "propagate.sh"
  afdata_args_parse --output plain --output-to stdout
  bash -c 'printf "%s:%s," "${AFDATA_OUTPUT:-}" "${AFDATA_OUTPUT_TO:-}"'
  afdata_call bash -c 'printf "%s:%s" "${AFDATA_OUTPUT:-}" "${AFDATA_OUTPUT_TO:-}"'
)"
[ "$propagated_output" = :,plain:stdout ] \
  || fail "output routing reached the wrong commands: $propagated_output"

# Help is the help-v3 contract every closed-world CLI answers with, and it
# never lets the script run on.
AFDATA_BIN="$AFDATA_BIN" bash -c '
  set -euo pipefail
  source "$1"
  afdata_args_begin "demo.sh [OPTIONS]"
  afdata_args_flag verbose --verbose "Say \"more\"	and \\ more"
  afdata_args_parse --help --output json
  printf "reached"
' bash "$ROOTPATH/bash/afdata.sh" > "$TEST_TMP/help-output.stdout" 2> "$TEST_TMP/help-output.stderr" \
  || fail "--help --output json failed"
[ ! -s "$TEST_TMP/help-output.stderr" ] || fail "--help --output json wrote to stderr"
afdata_cli validate "$TEST_TMP/help-output.stdout" --input-format json --contract cli-help >/dev/null \
  || fail "--help --output json is not a help-v3 event"
actual="$(afdata_cli value --input-format json "$TEST_TMP/help-output.stdout" /result/help/notes/--verbose)"
[ "$actual" = 'Say "more"	and \ more' ] || fail "help changed a description: $actual"

# An AFDATA Bash child contributes logs to its parent's stream, but only the
# outermost script owns the unique terminal result.
AFDATA_OUTPUT=json
AFDATA_OUTPUT_TO=stdout
{
  # The single-quoted program is intentionally expanded by the child Bash.
  # shellcheck disable=SC2016
  afdata_call bash -c '
    set -euo pipefail
    source "$1"
    afdata_log info "Child started"
    afdata_result "Child complete"
  ' bash "$ROOTPATH/bash/afdata.sh"
  afdata_result "Parent complete"
} > "$TEST_TMP/call.stream"
AFDATA_OUTPUT_TO="split"
valid_stream "$TEST_TMP/call.stream" \
  || fail "afdata_call did not produce a valid parent-owned event stream"
[ "$(grep -c '"kind":"log"' "$TEST_TMP/call.stream")" -eq 2 ] \
  || fail "afdata_call did not keep child completion diagnostic"
[ "$(grep -c '"kind":"result"' "$TEST_TMP/call.stream")" -eq 1 ] \
  || fail "afdata_call allowed more than one terminal result"
grep -q '"message":"Child complete"' "$TEST_TMP/call.stream" \
  || fail "afdata_call discarded the child completion message"
[ "${_AFDATA_BASH_CHILD:-0}" = 0 ] \
  || fail "afdata_call leaked its child marker into the caller"

# Whose stream a script writes to is decided by how that script was started,
# never by how the scripts above it were.
nest="$TEST_TMP/nest"
mkdir "$nest"
cat > "$nest/leaf.sh" <<'LEAF'
#!/usr/bin/env bash
set -euo pipefail
source "$AFDATA_TEST_LIB"
afdata_args_begin "leaf.sh"
afdata_args_parse "$@"
afdata_result --json '{"leaf":1}'
LEAF
cat > "$nest/middle.sh" <<'MIDDLE'
#!/usr/bin/env bash
set -euo pipefail
source "$AFDATA_TEST_LIB"
afdata_args_begin "middle.sh"
[ -z "${MIDDLE_RAW:-}" ] || afdata_args_raw_output
afdata_args_parse "$@"
bash "$NEST/leaf.sh" > "$NEST/captured"
[ -n "${MIDDLE_RAW:-}" ] || afdata_result "middle done"
MIDDLE
# Hands over to another script before it has parsed anything, as a script that
# groups others does.
cat > "$nest/group.sh" <<'GROUP'
#!/usr/bin/env bash
set -euo pipefail
source "$AFDATA_TEST_LIB"
exec bash "$NEST/$1.sh" "${@:2}"
GROUP
export AFDATA_TEST_LIB="$ROOTPATH/bash/afdata.sh" NEST="$nest"
leaf_result='{"kind":"result","result":{"leaf":1}}'
captures_leaf() {
  local how="$1"
  shift
  : > "$nest/captured"
  "$@" > "$nest/stdout" 2> "$nest/stderr" || fail "$how: middle.sh failed: $(cat "$nest/stderr")"
  actual="$(cat "$nest/captured")"
  [ "$actual" = "$leaf_result" ] || fail "$how: leaf.sh gave '$actual'"
}
captures_leaf "run directly" bash "$nest/middle.sh"
captures_leaf "through afdata_call" afdata_call bash "$nest/middle.sh"
captures_leaf "with --output yaml" bash "$nest/middle.sh" --output yaml
captures_leaf "with --output-to stderr" bash "$nest/middle.sh" --output-to stderr
captures_leaf "from a raw script" env MIDDLE_RAW=1 bash "$nest/middle.sh"
captures_leaf "through a group" afdata_call bash "$nest/group.sh" middle
captures_leaf "under the user's setting" env AFDATA_OUTPUT=yaml AFDATA_OUTPUT_TO=stderr \
  bash "$nest/middle.sh"
[ ! -s "$nest/stdout" ] || fail "the user's setting did not reach the outermost script"
grep -q 'middle done' "$nest/stderr" || fail "the outermost script lost its own result"

# What afdata_call starts takes part: it writes in the caller's format, to the
# caller's destination, and its result is a log. So does what it becomes by exec.
for called in "leaf" "group leaf"; do
  read -ra called_words <<<"$called"
  AFDATA_OUTPUT=yaml
  AFDATA_OUTPUT_TO=stdout
  afdata_call bash "$nest/${called_words[0]}.sh" ${called_words[1]+"${called_words[1]}"} \
    > "$nest/stdout" 2> "$nest/stderr" || fail "afdata_call $called failed"
  AFDATA_OUTPUT="json"
  AFDATA_OUTPUT_TO="split"
  [ ! -s "$nest/stderr" ] || fail "afdata_call $called left the caller's destination"
  actual="$(afdata_cli value "$nest/stdout" --input-format yaml /kind)"
  [ "$actual" = log ] || fail "afdata_call $called wrote a $actual event"
  actual="$(afdata_cli value "$nest/stdout" --input-format yaml /log/result/leaf)"
  [ "$actual" = 1 ] || fail "afdata_call $called lost the result's value"
done
# The script's own mark is not the one that hands a place over, even where its
# process is number 1, as in a container.
# shellcheck disable=SC2016
actual="$(afdata_call bash -c 'source "$1"; printf "%s" "$_AFDATA_BASH_CHILD"' bash "$AFDATA_TEST_LIB")"
case "$actual" in
  "" | *[!0-9]*) ;;
  *) fail "a called script marks its own process with a bare number: $actual" ;;
esac
[ -n "$actual" ] || fail "a called script lost its place"
# afdata_run starts a program that writes for itself.
actual="$(afdata_run bash "$nest/leaf.sh" 2>/dev/null)"
[ "$actual" = "$leaf_result" ] || fail "afdata_run gave '$actual'"

# A cooperating child's error remains the unique terminal event and its status
# propagates unchanged; a parent must not recover and append a later result.
AFDATA_OUTPUT_TO=stdout
# The single-quoted program is intentionally expanded by the child Bash.
# shellcheck disable=SC2016
if afdata_call bash -c '
  set -euo pipefail
  source "$1"
  afdata_error child_failed "Child failed"
' bash "$ROOTPATH/bash/afdata.sh" > "$TEST_TMP/call-failure.stream"; then
  fail "afdata_call discarded a child error"
else
  call_failure_status=$?
fi
AFDATA_OUTPUT_TO="split"
[ "$call_failure_status" -eq 1 ] || fail "afdata_call changed the child error status"
valid_stream "$TEST_TMP/call-failure.stream" \
  || fail "afdata_call child failure was not a valid terminal stream"
[ "$(grep -c '"kind":"error"' "$TEST_TMP/call-failure.stream")" -eq 1 ] \
  || fail "afdata_call child failure did not contain exactly one terminal error"

# Bash uses dynamic scope, so application variable names must not collide with
# parser locals. These names collided before parser internals gained a reserved
# prefix; the optional positional also verifies declaration-time initialization.
index="sentinel"
arg="sentinel"
mode="sentinel"
afdata_args_begin "collision.sh [OPTIONS] [MODE]"
afdata_args_option index --index VALUE "Index value"
afdata_args_flag arg --arg "Argument flag"
afdata_args_positional mode MODE "Optional mode" optional
afdata_args_parse --index chosen --arg
[ "$index" = chosen ] || fail "option variable collided with parser internals"
[ "$arg" = true ] || fail "flag variable collided with parser internals"
[ -z "$mode" ] \
  || fail "optional positional variable collided with declaration internals"


# A declared option, flag, or output selector may be supplied once; the CLI
# refuses repeats with cli_duplicate_argument and the kit does the same.
for dup_case in "--tag a --tag b" "--tag=a --tag b" "--dry-run --dry-run" "--output json --output plain" "--output-to=stdout --output-to stderr"; do
  # shellcheck disable=SC2086
  if AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split bash -c '
    set -euo pipefail
    source "$1"
    shift
    afdata_args_begin "dup.sh [OPTIONS]"
    afdata_args_option tag --tag VALUE "Tag"
    afdata_args_flag dry_run --dry-run "Dry run"
    afdata_args_parse "$@"
  ' bash "$ROOTPATH/bash/afdata.sh" $dup_case > "$TEST_TMP/dup.stdout" 2> "$TEST_TMP/dup.stderr"; then
    fail "repeated argument '$dup_case' returned success"
  else
    dup_status=$?
  fi
  [ "$dup_status" -eq 2 ] || fail "repeated argument '$dup_case' did not return status 2"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/dup.stderr" /error/code)"
  [ "$actual" = cli_duplicate_argument ] \
    || fail "repeated argument '$dup_case' gave error.code $actual"
done

# An enum takes only its values; a list takes any number, each kept as typed.
# shellcheck disable=SC2016
typed_script='
  set -euo pipefail
  source "$1"
  shift
  tags=stale
  afdata_args_begin "typed.sh [OPTIONS]"
  afdata_args_enum channel --channel CHANNEL "Release channel" stable stable "pre view"
  afdata_args_enum level --level LEVEL "Level" "" low high
  afdata_args_list tags --tag TAG "Tag"
  afdata_args_parse "$@"
  printf "%s|%s|%s" "$channel" "$level" "${#tags[@]}"
  for tag in ${tags[@]+"${tags[@]}"}; do printf "|%s" "$tag"; done
'
typed() {
  AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split \
    bash -c "$typed_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
[ "$(typed)" = "stable||0" ] || fail "enum and list defaults are wrong: $(typed)"
# shellcheck disable=SC2016
actual="$(typed --tag 'a  b' --channel 'pre view' --tag='$(exit 9)"' --level high --tag '*')"
# shellcheck disable=SC2016
[ "$actual" = 'pre view|high|3|a  b|$(exit 9)"|*' ] || fail "enum or list values changed: $actual"
for bad in "--channel=nightly cli_invalid_argument_value" "--level=low --level=low cli_duplicate_argument"; do
  status=0
  # shellcheck disable=SC2086
  typed ${bad% *} > "$TEST_TMP/typed.stdout" 2> "$TEST_TMP/typed.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/typed.stdout" ] || fail "typed arguments accepted ${bad% *}"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/typed.stderr" /error/code)"
  [ "$actual" = "${bad##* }" ] || fail "${bad% *} gave error.code $actual"
done
help="$(typed --help)"
afdata_test contains - --text='pre view' <<<"$help" || fail "help does not list the enum values"
# shellcheck disable=SC2016
for declaration in \
  'afdata_args_enum mode --mode MODE "Mode" other a b' \
  'afdata_args_enum mode --mode MODE "Mode" a' \
  'afdata_args_enum mode --mode MODE "Mode" "" a ""' \
  'afdata_args_list mode --mode MODE "Mode" extra' \
  'afdata_args_list "x=1;y" --mode MODE "Mode"' \
  'afdata_args_flag docs --docs "Docs"' \
  'afdata_args_integer count --count N "Count" 1.5' \
  'afdata_args_integer count --count N "Count" 007' \
  'afdata_args_number ratio --ratio N "Ratio" .5' \
  'afdata_args_source token --token-secret TOKEN "Token"' \
  'afdata_args_source token --token-secret TOKEN "Token" env stdin' \
  'afdata_args_source token --token-secret TOKEN "Token" env env'; do
  if AFDATA_BIN="$AFDATA_BIN" bash -c 'source "$1"; afdata_args_begin "x.sh"; eval "$2"' \
    bash "$ROOTPATH/bash/afdata.sh" "$declaration" >/dev/null 2>&1; then
    fail "a bad declaration was accepted: $declaration"
  fi
done
# What the registry itself may not say is refused when the arguments are parsed.
for declaration in \
  'sensitive_default afdata_args_option key --api-key-secret KEY "Key" secret-canary' \
  'value_type_contradicts_name afdata_args_option wait --wait-ms MS "Wait"' \
  'value_contradicts_name afdata_args_option name --name-slug NAME "Name" a/b' \
  'prompt_source_without_secret afdata_args_source name --name NAME "Name" prompt'; do
  status=0
  # shellcheck disable=SC2016
  AFDATA_BIN="$AFDATA_BIN" bash -c 'source "$1"; afdata_args_begin "x.sh"; eval "$2"; afdata_args_parse' \
    bash "$ROOTPATH/bash/afdata.sh" "${declaration#* }" \
    > "$TEST_TMP/declared.stdout" 2> "$TEST_TMP/declared.stderr" || status=$?
  [ "$status" -eq 1 ] && [ ! -s "$TEST_TMP/declared.stdout" ] || fail "the registry accepted: $declaration"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/declared.stderr" /error/message)"
  case "$actual" in
    *canary*) fail "the refusal quoted a secret: $actual" ;;
    "${declaration%% *}:"*) ;;
    *) fail "'$declaration' was refused with: $actual" ;;
  esac
done

# Numbers are judged before the script sees them.
# shellcheck disable=SC2016
number_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "number.sh [OPTIONS]"
  afdata_args_integer count --count N "Count" 3
  afdata_args_number ratio --ratio-percent N "Ratio"
  afdata_args_list waits --wait-ms MS "Wait" number
  afdata_args_parse "$@"
  printf "%s|%s|%s" "$count" "$ratio" "${waits[*]-}"
'
number() {
  AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split \
    bash -c "$number_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
actual="$(number)"; [ "$actual" = "3||" ] || fail "number defaults are wrong: $actual"
actual="$(number --count -5 --ratio-percent 0.5 --wait-ms 10 --wait-ms 20)"
[ "$actual" = "-5|0.5|10 20" ] || fail "number values changed: $actual"
help="$(number --help)"
afdata_test contains - --text='--count=3' <<<"$help" || fail "help does not show the number default"
for bad in --count=abc --count=1.5 --ratio-percent=half --wait-ms=soon; do
  status=0
  number "$bad" > "$TEST_TMP/number.stdout" 2> "$TEST_TMP/number.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/number.stdout" ] || fail "a number option accepted $bad"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/number.stderr" /error/code)"
  [ "$actual" = cli_invalid_argument_value ] || fail "$bad gave error.code $actual"
done

# A name in place of the flag declares a positional of the same type.
# shellcheck disable=SC2016
typed_positional_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "positional.sh KEEP MODE [RATIO]"
  afdata_args_integer keep KEEP "Backups to keep"
  afdata_args_enum mode MODE "Mode" required fast "full copy"
  afdata_args_number ratio RATIO "Ratio" optional
  afdata_args_parse "$@"
  printf "%s|%s|%s" "$keep" "$mode" "$ratio"
'
typed_positional() {
  AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split \
    bash -c "$typed_positional_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
actual="$(typed_positional 3 fast)"; [ "$actual" = "3|fast|" ] || fail "typed positionals gave '$actual'"
actual="$(typed_positional 3 'full copy' 0.5)"
[ "$actual" = "3|full copy|0.5" ] || fail "typed positionals gave '$actual'"
help="$(typed_positional --help)"
afdata_test contains - --text='full copy' <<<"$help" || fail "help does not list the values of a positional"
for bad in "three fast" "1.5 fast" "'' fast" "3 slow" "3 fast half"; do
  status=0
  eval "typed_positional $bad" > "$TEST_TMP/typed.stdout" 2> "$TEST_TMP/typed.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/typed.stdout" ] || fail "typed positionals accepted $bad"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/typed.stderr" /error/code)"
  [ "$actual" = cli_invalid_argument_value ] || fail "typed positionals $bad gave error.code $actual"
done
# shellcheck disable=SC2016
for declaration in \
  'afdata_args_integer keep KEEP' \
  'afdata_args_integer keep KEEP "Keep" 5' \
  'afdata_args_integer keep -k "Keep"' \
  'afdata_args_enum mode MODE "Mode" fast full' \
  'afdata_args_enum mode MODE "Mode" required' \
  'afdata_args_enum mode MODE "Mode" required fast ""' \
  'afdata_args_integer keep KEEP "Keep"; afdata_args_nonempty keep' \
  'afdata_args_integer keep KEEP "Keep" optional; afdata_args_positional file FILE "File"'; do
  if AFDATA_BIN="$AFDATA_BIN" bash -c 'set -e; source "$1"; afdata_args_begin "x.sh"; eval "$2"' \
    bash "$ROOTPATH/bash/afdata.sh" "$declaration" >/dev/null 2>&1; then
    fail "a bad positional declaration was accepted: $declaration"
  fi
done

# An argument that may not be empty is refused when an unset variable leaves it
# so; every other text may be empty.
# shellcheck disable=SC2016
nonempty_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "nonempty.sh [OPTIONS] SOURCE"
  afdata_args_option note --note TEXT "Note"
  afdata_args_option target --target PATH "Target" build
  afdata_args_list extra --extra PATH "More"
  afdata_args_positional source SOURCE "Source"
  afdata_args_nonempty target extra source
  afdata_args_parse "$@"
  printf "%s|%s|%s|%s" "$note" "$target" "${extra[*]-}" "$source"
'
nonempty() {
  AFDATA_BIN="$AFDATA_BIN" bash -c "$nonempty_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
actual="$(nonempty --note '' --extra a --extra b src)"
[ "$actual" = "|build|a b|src" ] || fail "nonempty arguments gave '$actual'"
for bad in "--target= src" "--extra=a --extra= src" "''"; do
  status=0
  eval "nonempty $bad" > "$TEST_TMP/nonempty.stdout" 2> "$TEST_TMP/nonempty.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/nonempty.stdout" ] || fail "nonempty.sh $bad returned $status"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/nonempty.stderr" /error/code)"
  [ "$actual" = cli_invalid_argument_value ] || fail "nonempty.sh $bad gave error.code $actual"
done
# It is about text declared before it, and nothing else.
for declaration in "missing" "count" "mode" "token" ""; do
  status=0
  actual="$(
    afdata_args_begin "nonempty.sh"
    afdata_args_integer count --count N "Count"
    afdata_args_enum mode --mode MODE "Mode" "" fast slow
    afdata_args_source token --token-secret TOKEN "Token" env
    # shellcheck disable=SC2086
    afdata_args_nonempty $declaration 2>&1
  )" || status=$?
  [ "$status" -eq 2 ] || fail "afdata_args_nonempty '$declaration' returned $status: $actual"
  case "$actual" in
    *"is not a text option"* | *"requires a VARIABLE"*) ;;
    *) fail "afdata_args_nonempty '$declaration' was refused with: $actual" ;;
  esac
done

# Every helper that takes a slice of its arguments keeps the words apart under
# any IFS of the script. Bash 3.2 joins them when IFS has no space in it.
printf '{"a":"1","b":"2 3"}' > "$TEST_TMP/slices.json"
# shellcheck disable=SC2016
sliced="$(SLICE_FILE="$TEST_TMP/slices.json" AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=stdout bash -c '
  set -euo pipefail
  source "$1"
  shift
  IFS=,
  afdata_args_begin "slices.sh [OPTIONS]"
  afdata_args_enum color --color COLOR "Color" red red green blue
  afdata_args_list name --name NAME "Name"
  afdata_args_parse "$@"
  afdata_log info "log" --field a --text=1 --field b --text=2
  afdata_progress "progress" --field a --text=1 --field b --text=2
  afdata_into rows values "$SLICE_FILE" /a /b
  [ "${#rows[@]}" -eq 2 ]
  afdata_result --json "{\"color\":\"$color\",\"name_count\":${#name[@]}}" --trace "{}"
' bash "$ROOTPATH/bash/afdata.sh" --color blue --name "a b" --name c)" \
  || fail "a helper joined its arguments under IFS=,"
grep -q '"color":"blue","name_count":2' <<<"$sliced" || fail "sliced arguments gave: $sliced"
[ "$(grep -c '"a":"1","b":"2"' <<<"$sliced")" -eq 2 ] || fail "event fields were joined: $sliced"

# A source's variable holds the value, wherever the caller kept it. IFS is the
# script's own business and must not change how the declaration is read.
# shellcheck disable=SC2016
source_script='
  set -euo pipefail
  source "$1"
  shift
  IFS=,
  afdata_args_begin "source.sh [OPTIONS]"
  afdata_args_source token --token-secret TOKEN "Token" env file prompt
  afdata_args_source body --body TEXT "Body" argv file
  afdata_args_flag verbose --verbose "Verbose"
  afdata_args_parse "$@"
  printf "%s|%s|%s" "$token" "$body" "$verbose"
'
sourced() {
  AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split SOURCE_TOKEN=token-canary \
    bash -c "$source_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
printf 'line one\nline two\n' > "$TEST_TMP/body.txt"
body_file="$TEST_TMP/body.txt"
case "$OSTYPE" in msys*|cygwin*) body_file="$(cygpath -m "$body_file")" ;; esac
actual="$(sourced)"; [ "$actual" = "||false" ] || fail "absent sources are not empty: $actual"
actual="$(sourced --token-secret-env SOURCE_TOKEN --body 'a  b' --verbose)"
[ "$actual" = "token-canary|a  b|true" ] || fail "sources gave '$actual'"
actual="$(printf 'piped' | sourced --token-secret-file - --body-file "$body_file")"
[ "$actual" = $'piped|line one\nline two\n|false' ] || fail "file sources gave '$actual'"
help="$(sourced --help)"
afdata_test contains - --text='--token-secret-env' <<<"$help" || fail "help does not list a channel"
for bad in \
  "2 cli_unregistered_combination --token-secret-env SOURCE_TOKEN --token-secret-prompt" \
  "2 cli_unknown_argument --token-secret literal-canary" \
  "1 value_source_unreadable --token-secret-env SOURCE_ABSENT"; do
  read -r expected_status expected_code bad_arguments <<<"$bad"
  status=0
  # shellcheck disable=SC2086
  sourced $bad_arguments > "$TEST_TMP/sourced.stdout" 2> "$TEST_TMP/sourced.stderr" || status=$?
  [ "$status" -eq "$expected_status" ] && [ ! -s "$TEST_TMP/sourced.stdout" ] || fail "$bad_arguments returned $status"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/sourced.stderr" /error/code)"
  [ "$actual" = "$expected_code" ] || fail "$bad_arguments gave error.code $actual"
  grep -q canary "$TEST_TMP/sourced.stderr" && fail "$bad_arguments leaked its value"
done

# A source's name declares its value, as any option's does.
# shellcheck disable=SC2016
declared_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "declared.sh [OPTIONS]"
  afdata_args_source wait_ms --wait-ms MS "Wait" argv env file
  afdata_args_parse "$@"
  printf "%s" "$wait_ms"
'
declared() {
  AFDATA_BIN="$AFDATA_BIN" FITS=5000 UNFIT=5s-canary \
    bash -c "$declared_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
actual="$(declared --wait-ms-env FITS)"; [ "$actual" = 5000 ] || fail "a source gave '$actual'"
actual="$(printf 5000 | declared --wait-ms-file -)"; [ "$actual" = 5000 ] || fail "stdin gave '$actual'"
for bad in "--wait-ms 5s-canary" "--wait-ms-env UNFIT" "--wait-ms-file -"; do
  status=0
  # shellcheck disable=SC2086
  printf 5s-canary | declared $bad > "$TEST_TMP/declared.stdout" 2> "$TEST_TMP/declared.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/declared.stdout" ] || fail "declared.sh $bad returned $status"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/declared.stderr" /error/code)"
  [ "$actual" = cli_invalid_argument_value ] || fail "declared.sh $bad gave error.code $actual"
  grep -q canary "$TEST_TMP/declared.stderr" && fail "declared.sh $bad repeated the value"
done

# A required option is part of the interface, whichever kind it is.
# shellcheck disable=SC2016
required_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "required.sh [OPTIONS]"
  afdata_args_option target --target NAME ""
  afdata_args_list tags --tag TAG "Tag"
  afdata_args_source token --token-secret TOKEN "" env file
  afdata_args_required target tags token
  afdata_args_parse "$@"
  printf "%s|%s|%s" "$target" "${tags[*]}" "$token"
'
required() {
  AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split REQUIRED_TOKEN=token-canary \
    bash -c "$required_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
actual="$(required --target a --tag x --tag y --token-secret-env REQUIRED_TOKEN)"
[ "$actual" = "a|x y|token-canary" ] || fail "required options gave '$actual'"
for bad in \
  "--tag x --token-secret-env REQUIRED_TOKEN" \
  "--target a --token-secret-env REQUIRED_TOKEN" \
  "--target a --tag x"; do
  status=0
  # shellcheck disable=SC2086
  required $bad > "$TEST_TMP/required.stdout" 2> "$TEST_TMP/required.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/required.stdout" ] || fail "a required option was optional: $bad"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/required.stderr" /error/code)"
  [ "$actual" = cli_unregistered_combination ] || fail "'$bad' gave error.code $actual"
done
# shellcheck disable=SC2016
for declaration in \
  'afdata_args_required' \
  'afdata_args_required absent' \
  'afdata_args_flag go --go "Go"; afdata_args_required go' \
  'afdata_args_option name --name NAME "Name" x; afdata_args_required name' \
  'afdata_args_positional name NAME "Name"; afdata_args_required name' \
  'afdata_args_required AFDATA_ARGS_REST' \
  'afdata_args_nonempty AFDATA_ARGS_REST'; do
  if AFDATA_BIN="$AFDATA_BIN" bash -c 'source "$1"; afdata_args_begin "x.sh"; eval "$2"' \
    bash "$ROOTPATH/bash/afdata.sh" "$declaration" >/dev/null 2>&1; then
    fail "a bad requirement was accepted: $declaration"
  fi
done

# Trailing arguments take both constraints under the name they arrive in, and a
# second declaration in the same shell starts without them.
# shellcheck disable=SC2016
trailing_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "trailing.sh FILE..."
  afdata_args_rest FILE "File to read"
  afdata_args_required AFDATA_ARGS_REST
  afdata_args_nonempty AFDATA_ARGS_REST
  (afdata_args_parse "$@"; printf "%s|" "${AFDATA_ARGS_REST[@]}") || exit
  afdata_args_begin "trailing.sh [FILE...]"
  afdata_args_rest FILE "File to read"
  afdata_args_parse
  printf "%s" "${#AFDATA_ARGS_REST[@]}"
'
trailing() {
  AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split \
    bash -c "$trailing_script" bash "$ROOTPATH/bash/afdata.sh" "$@"
}
actual="$(trailing a "b c")"
[ "$actual" = "a|b c|0" ] || fail "required trailing arguments gave '$actual'"
status=0
trailing >/dev/null 2>"$TEST_TMP/trailing.stderr" || status=$?
[ "$status" -eq 2 ] || fail "required trailing arguments were optional ($status)"
actual="$(afdata_cli value --input-format json "$TEST_TMP/trailing.stderr" /error/code)"
[ "$actual" = cli_unregistered_combination ] || fail "missing trailing arguments gave error.code $actual"
status=0
trailing a "" >/dev/null 2>"$TEST_TMP/trailing.stderr" || status=$?
[ "$status" -eq 2 ] || fail "an empty trailing argument was accepted ($status)"
actual="$(afdata_cli value --input-format json "$TEST_TMP/trailing.stderr" /error/code)"
[ "$actual" = cli_invalid_argument_value ] || fail "an empty trailing argument gave error.code $actual"
actual="$(afdata_cli value --input-format json "$TEST_TMP/trailing.stderr" /error/message)"
[ "$actual" = "invalid value for \`FILE\`: expected text that is not empty" ] \
  || fail "a positional is not named as help names it: $actual"

# A registry file gives a script subcommands, exclusive shapes and groups, and
# the parser gives it the action with every argument of that command set.
cat > "$TEST_TMP/registry.json" <<'JSON'
{"$schema":"https://agentfirstkit.com/spec/agent-first-data/cli-spec-v2.schema.json","name":"runner",
"lifecycle_output":{"kind":"protocol","formats":["json","plain"],"destinations":["split"],"default_format":"plain","default_destination":"split"},
"commands":[
 {"command_path":[],"arguments":[],"combinations":[]},
 {"command_path":["test"],"about":"Run tests","arguments":[
  {"argument_id":"suite","syntax":{"kind":"positional","index":0},"value_type":{"kind":"string"},"value_name":"SUITE","repeatable":true},
  {"argument_id":"all","syntax":{"kind":"long","name":"--all"},"value_type":{"kind":"flag"}},
  {"argument_id":"dry_run","syntax":{"kind":"long","name":"--dry-run"},"value_type":{"kind":"flag"}},
  {"argument_id":"jobs","syntax":{"kind":"long","name":"--jobs"},"value_type":{"kind":"integer"},"value_name":"N","default":4},
  {"argument_id":"label","syntax":{"kind":"long","name":"--label"},"value_type":{"kind":"string"},"value_name":"TEXT"},
  {"argument_id":"token_secret_env","syntax":{"kind":"long","name":"--token-secret-env"},"value_type":{"kind":"string"},"value_name":"VAR","source":{"operand":"token_secret","channel":"env"}},
  {"argument_id":"token_secret_file","syntax":{"kind":"long","name":"--token-secret-file"},"value_type":{"kind":"string"},"value_name":"PATH","source":{"operand":"token_secret","channel":"file"}}],
 "combinations":[
  {"combination_id":"test-named","action_id":"test_named","about":"Run named suites","required":["suite"],
   "optional":["dry_run","jobs","label","token_secret_env","token_secret_file"],
   "groups":[{"members":["token_secret_env","token_secret_file"]}],
   "output":{"kind":"protocol","formats":["json","yaml","plain"],"destinations":["split","stdout","stderr"],"default_format":"plain","default_destination":"split"}},
  {"combination_id":"test-all","action_id":"test_all","about":"Run every suite","required":["all"],"optional":["jobs"],
   "output":{"kind":"protocol","formats":["json"],"destinations":["split"],"default_format":"json","default_destination":"split"}}]},
 {"command_path":["where"],"about":"Print a path","arguments":[],"combinations":[
  {"combination_id":"where","action_id":"where","output":{"kind":"raw"}}]}]}
JSON
# shellcheck disable=SC2016
registry_script='
  set -euo pipefail
  source "$1"
  registry="$2"
  shift 2
  suite=stale
  afdata_args_registry "$registry"
  afdata_args_parse "$@"
  printf "%s:%s:%s" "$AFDATA_ARGS_ACTION" "$AFDATA_OUTPUT" "$AFDATA_OUTPUT_TO"
  if [ "$AFDATA_ARGS_ACTION" = where ]; then afdata_log info hidden; exit; fi
  printf "|%s|%s|%s|%s|%s|%s" "${#suite[@]}" "$all" "$dry_run" "$jobs" "$label" "$token_secret"
  for item in ${suite[@]+"${suite[@]}"} ${AFDATA_ARGS_ORDER[@]+"${AFDATA_ARGS_ORDER[@]}"}; do
    printf "|%s" "$item"
  done
'
registry() {
  env -u AFDATA_OUTPUT -u AFDATA_OUTPUT_TO AFDATA_BIN="$AFDATA_BIN" REGISTRY_TOKEN=token-canary \
    ${registry_env[@]+"${registry_env[@]}"} \
    bash -c "$registry_script" bash "$ROOTPATH/bash/afdata.sh" "$TEST_TMP/registry.json" "$@"
}
registry_env=()
# shellcheck disable=SC2016
actual="$(registry test 'a  b' --label='$(exit 9)' '*' --token-secret-env REGISTRY_TOKEN)"
# shellcheck disable=SC2016
[ "$actual" = 'test_named:plain:split|2|false|false|4|$(exit 9)|token-canary|a  b|*|suite|label|suite|token_secret' ] \
  || fail "a registry call gave '$actual'"
actual="$(registry test --all --jobs 2)"
[ "$actual" = "test_all:json:split|0|true|false|2|||all|jobs" ] || fail "the other shape gave '$actual'"
actual="$(printf 'piped' | registry test a --token-secret-file -)"
[ "$actual" = "test_named:plain:split|1|false|false|4||piped|a|suite|token_secret" ] \
  || fail "a registry source from stdin gave '$actual'"
actual="$(registry where 2>"$TEST_TMP/registry.stderr")"
[ "$actual" = "where:json:stderr" ] || fail "a raw shape gave '$actual'"
grep -q hidden "$TEST_TMP/registry.stderr" || fail "a raw shape lost its events"
# The caller's own choice is the default where the shape offers it, and what is
# typed outranks both.
registry_env=(AFDATA_OUTPUT=yaml AFDATA_OUTPUT_TO=stderr)
case "$(registry test a)" in test_named:yaml:stderr\|*) ;; *) fail "an inherited output was ignored" ;; esac
case "$(registry test a --output json)" in test_named:json:stderr\|*) ;; *) fail "a typed output was ignored" ;; esac
case "$(registry test --all)" in test_all:json:split\|*) ;; *) fail "a shape took an output it does not offer" ;; esac
registry_env=()
help="$(registry test --help)"
afdata_test contains - --text='runner test --all' <<<"$help" || fail "registry help does not list a shape"
for bad in "test --all --dry-run" "test --all a" "test" "absent"; do
  status=0
  # shellcheck disable=SC2086
  registry $bad > "$TEST_TMP/registry.stdout" 2> "$TEST_TMP/registry.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/registry.stdout" ] || fail "the registry allowed: $bad"
done
# shellcheck disable=SC2016
for declaration in \
  'afdata_args_registry' \
  'afdata_args_registry -' \
  'afdata_args_registry "$3"; afdata_args_option x --x X "X"' \
  'afdata_args_registry "$3"; afdata_args_flag x --x "X"' \
  'afdata_args_registry "$3"; afdata_args_positional x X "X"' \
  'afdata_args_registry "$3"; afdata_args_rest X "X"' \
  'afdata_args_registry "$3"; afdata_args_required x' \
  'afdata_args_registry "$3"; afdata_args_raw_output'; do
  status=0
  AFDATA_BIN="$AFDATA_BIN" bash -c 'source "$1"; eval "$2"' \
    bash "$ROOTPATH/bash/afdata.sh" "$declaration" "$TEST_TMP/registry.json" >/dev/null 2>&1 || status=$?
  [ "$status" -eq 2 ] || fail "a registry took a declaration: $declaration"
done
[ -s "$TEST_TMP/registry.json" ] || fail "parsing removed the registry file"

# Optional positionals may be omitted; defaults appear in help; the rest list
# collects extra positionals with or without a preceding `--`.
# shellcheck disable=SC2016
rest_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "rest.sh [OPTIONS] NAME [LABEL] [X ...]"
  afdata_args_option config_path --config PATH "Configuration file" config.toml
  afdata_args_positional name NAME "Name"
  afdata_args_positional label LABEL "Label" optional
  afdata_args_rest X "Forwarded"
  afdata_args_parse "$@"
  printf "%s|%s|%s\n" "$name" "$label" "${#AFDATA_ARGS_REST[@]}"
'
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$rest_script" bash "$ROOTPATH/bash/afdata.sh" n)"
[ "$actual" = "n||0" ] || fail "omitted optional positional gave '$actual'"
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$rest_script" bash "$ROOTPATH/bash/afdata.sh" n l -- a b)"
[ "$actual" = "n|l|2" ] || fail "rest after -- gave '$actual'"
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$rest_script" bash "$ROOTPATH/bash/afdata.sh" n l a b)"
[ "$actual" = "n|l|2" ] || fail "rest without -- gave '$actual'"
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$rest_script" bash "$ROOTPATH/bash/afdata.sh" n l -- --flag-like)"
[ "$actual" = "n|l|1" ] || fail "flag-shaped rest after -- gave '$actual'"
help_text="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$rest_script" bash "$ROOTPATH/bash/afdata.sh" --help)"
case "$help_text" in
  *"[<X>...]"*"defaults: --config=config.toml --output=json --output-to=split"*) ;;
  *) fail "help did not show the rest argument and defaults: $help_text" ;;
esac
# shellcheck disable=SC2016
help_script='
  set -euo pipefail
  source "$1"
  shift
  afdata_args_begin "help.sh [OPTIONS]"
  if [ "${TEST_RAW_HELP:-0}" = 1 ]; then afdata_args_raw_output; fi
  afdata_args_option title --title TEXT "Title" "hello world"
  afdata_args_option api_key --api-key-secret TEXT "API key"
  afdata_args_option service --service-url URL "Service URL" "https://user:url-canary@example.test/"
  afdata_args_flag verbose --verbose "Verbose mode"
  afdata_args_parse "$@"
  printf "%s\n" "$title"
'
for option in --verbose --title=x; do
  status=0
  AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split AFDATA_BIN="$AFDATA_BIN" bash -c "$help_script" bash "$ROOTPATH/bash/afdata.sh" \
    --help "$option" > "$TEST_TMP/help.stdout" 2> "$TEST_TMP/help.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/help.stdout" ] || fail "mixed help accepted $option"
  valid_stream "$TEST_TMP/help.stderr" || fail "mixed help did not emit one valid error"
  [[ "$(cat "$TEST_TMP/help.stderr")" == *"--help cannot be combined with other arguments"* ]] \
    || fail "wrong mixed help diagnostic"
done
# A token that looks like an option is one; `=` says it is a value. A forgotten
# value must not swallow the option after it.
for value in --help --output --verbose -x; do
  status=0
  AFDATA_BIN="$AFDATA_BIN" bash -c "$help_script" bash "$ROOTPATH/bash/afdata.sh" --title "$value" \
    > "$TEST_TMP/dash-value.stdout" 2> "$TEST_TMP/dash-value.stderr" || status=$?
  [ "$status" -eq 2 ] && [ ! -s "$TEST_TMP/dash-value.stdout" ] || fail "--title swallowed '$value'"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/dash-value.stderr" /error/code)"
  [ "$actual" = cli_missing_argument_value ] || fail "'--title $value' gave error.code $actual"
  actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$help_script" bash "$ROOTPATH/bash/afdata.sh" --title="$value")"
  [ "$actual" = "$value" ] || fail "'--title=$value' was not taken as a value"
done
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$help_script" bash "$ROOTPATH/bash/afdata.sh" --title -5)"
[ "$actual" = -5 ] || fail "a negative number was not taken as a value"
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$help_script" bash "$ROOTPATH/bash/afdata.sh" --title $'a\nb\n'; printf x)"
[ "$actual" = $'a\nb\n\nx' ] || fail "a value with newlines was changed"
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c "$help_script" bash "$ROOTPATH/bash/afdata.sh" --title '')"
[ -z "$actual" ] || fail "an empty value fell back to the default"
for raw_help_mode in 0 1; do
  help_text="$(TEST_RAW_HELP="$raw_help_mode" AFDATA_BIN="$AFDATA_BIN" bash -c "$help_script" bash "$ROOTPATH/bash/afdata.sh" --help)"
  [[ "$help_text" == *' --title="hello world"'* ]] || fail "help did not quote a default containing whitespace"
  [[ "$help_text" != *canary* ]] || fail "help exposed a sensitive default"
done
if AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split bash -c '
  set -euo pipefail
  source "$1"
  afdata_args_begin "demo.sh [OPTIONS]"
  afdata_args_parse --unknown
' bash "$ROOTPATH/bash/afdata.sh" > "$TEST_TMP/args.stdout" 2> "$TEST_TMP/args.stderr"; then
  fail "unknown argument returned success"
else
  args_status=$?
fi
[ "$args_status" -eq 2 ] || fail "unknown argument did not return status 2"
[ ! -s "$TEST_TMP/args.stdout" ] || fail "argument error wrote to stdout under split routing"
actual="$(afdata_cli value --input-format json "$TEST_TMP/args.stderr" /error/code)"; [ "$actual" = cli_unknown_argument ] \
  || fail "unknown argument gave error.code $actual"

# A missing required argument is named, and a script that has no version may
# declare the spelling for itself.
args_status=0
AFDATA_BIN="$AFDATA_BIN" bash -c "$rest_script" bash "$ROOTPATH/bash/afdata.sh" \
  > "$TEST_TMP/args.stdout" 2> "$TEST_TMP/args.stderr" || args_status=$?
[ "$args_status" -eq 2 ] || fail "missing required argument returned $args_status, not 2"
actual="$(afdata_cli value --input-format json "$TEST_TMP/args.stderr" /error/message)"
[ "$actual" = "missing required NAME" ] || fail "missing argument was reported as '$actual'"
# shellcheck disable=SC2016
actual="$(AFDATA_BIN="$AFDATA_BIN" bash -c '
  set -euo pipefail
  source "$1"
  afdata_args_begin "release.sh [OPTIONS]"
  afdata_args_option version --version VERSION "Version to release"
  afdata_args_parse --version 1.2.0
  printf "%s" "$version"
' bash "$ROOTPATH/bash/afdata.sh")"
[ "$actual" = 1.2.0 ] || fail "a script could not declare --version"

# Parsing leaves the script's own stdin alone.
# shellcheck disable=SC2016
actual="$(printf 'from-stdin' | AFDATA_BIN="$AFDATA_BIN" bash -c '
  set -euo pipefail
  source "$1"
  afdata_args_begin "stdin.sh"
  afdata_args_parse
  cat
' bash "$ROOTPATH/bash/afdata.sh")"
[ "$actual" = from-stdin ] || fail "argument parsing consumed the script's stdin"

# Parser failures identify argument names and categories without copying raw
# values into the structured error message.
for leak_case in output short long long_inline positional; do
  case "$leak_case" in
    output) leak_value="output-canary-secret" ;;
    short) leak_value="-short-canary-secret" ;;
    long) leak_value="--long-canary-secret" ;;
    long_inline) leak_value="--long-canary-secret=value" ;;
    positional) leak_value="positional-canary-secret" ;;
  esac
  if AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split bash -c '
    set -euo pipefail
    source "$1"
    afdata_args_begin "demo.sh [OPTIONS]"
    case "$2" in
      output) afdata_args_parse --output "$3" ;;
      short|long|long_inline|positional) afdata_args_parse "$3" ;;
    esac
  ' bash "$ROOTPATH/bash/afdata.sh" "$leak_case" "$leak_value" \
    > "$TEST_TMP/leak-$leak_case.stdout" 2> "$TEST_TMP/leak-$leak_case.stderr"; then
    fail "$leak_case raw-value case returned success"
  else
    leak_status=$?
  fi
  [ "$leak_status" -eq 2 ] || fail "$leak_case raw-value case did not exit 2"
  if afdata_test contains "$TEST_TMP/leak-$leak_case.stderr" --text='canary-secret'; then
    fail "$leak_case raw value entered the structured error"
  fi
done

# A later parser failure must not trust output selectors from the same invalid
# argv: the diagnostic stays strict JSON on stderr.
if AFDATA_BIN="$AFDATA_BIN" AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split bash -c '
  set -euo pipefail
  source "$1"
  afdata_args_begin "demo.sh [OPTIONS]"
  afdata_args_parse --output yaml --output-to stdout positional-canary-secret
' bash "$ROOTPATH/bash/afdata.sh" \
  > "$TEST_TMP/unresolved-output.stdout" 2> "$TEST_TMP/unresolved-output.stderr"; then
  fail "unresolved output selector case returned success"
else
  unresolved_output_status=$?
fi
[ "$unresolved_output_status" -eq 2 ] || fail "unresolved output selector case did not exit 2"
[ ! -s "$TEST_TMP/unresolved-output.stdout" ] \
  || fail "unresolved output selector redirected its own parser error"
actual="$(afdata_cli value --input-format json "$TEST_TMP/unresolved-output.stderr" /error/code)"; [ "$actual" = cli_unexpected_positional ] \
  || fail "unresolved output selector reformatted its own parser error"
if afdata_test contains "$TEST_TMP/unresolved-output.stderr" --text='positional-canary-secret'; then
  fail "unresolved output selector error copied the raw positional value"
fi

AFDATA_OUTPUT=json
if afdata_run bash -c '
  printf "child stdout\n"
  printf "child stderr\n" >&2
  exit 7
' > "$TEST_TMP/run.stdout" 2> "$TEST_TMP/run.stderr"; then
  fail "afdata_run discarded the child failure"
else
  run_status=$?
fi
[ "$run_status" -eq 7 ] || fail "afdata_run changed the child exit status"
actual="$(cat "$TEST_TMP/run.stdout")"; [ "$actual" = "child stdout" ] \
  || fail "afdata_run changed child stdout"
grep -qx 'child stderr' "$TEST_TMP/run.stderr" \
  || fail "afdata_run changed child stderr"
[ "$(grep -c '"kind":"log"' "$TEST_TMP/run.stderr")" -eq 1 ] \
  || fail "afdata_run did not emit its start log"
[ "$(grep -c '"kind":"error"' "$TEST_TMP/run.stderr")" -eq 1 ] \
  || fail "afdata_run did not emit one terminal failure"
actual="$(grep '"kind":"error"' "$TEST_TMP/run.stderr" | afdata_cli value - /error/code)"; [ "$actual" = child_process_failed ] \
  || fail "afdata_run used the wrong child failure code"
actual="$(grep '"kind":"error"' "$TEST_TMP/run.stderr" | afdata_cli values - /error/command_name /error/exit_code)"
[ "$actual" = $'bash\n7' ] || fail "afdata_run did not name the child and its status: $actual"

afdata_run --quiet bash -c '
  printf "quiet child stdout\n"
  printf "quiet child stderr\n" >&2
' > "$TEST_TMP/quiet.stdout" 2> "$TEST_TMP/quiet.stderr"
[ ! -s "$TEST_TMP/quiet.stdout" ] || fail "quiet afdata_run leaked successful stdout"
if afdata_test contains "$TEST_TMP/quiet.stderr" --text='quiet child'; then
  fail "quiet afdata_run leaked successful child output"
fi
[ "$(grep -c '"kind":"log"' "$TEST_TMP/quiet.stderr")" -eq 2 ] \
  || fail "quiet afdata_run did not emit lifecycle logs"

if afdata_run --quiet bash -c '
  printf "failed child stdout\n"
  printf "failed child stderr\n" >&2
  exit 9
' > "$TEST_TMP/quiet-failure.stdout" 2> "$TEST_TMP/quiet-failure.stderr"; then
  fail "quiet afdata_run discarded the child failure"
else
  quiet_failure_status=$?
fi
[ "$quiet_failure_status" -eq 9 ] || fail "quiet afdata_run changed the child exit status"
[ ! -s "$TEST_TMP/quiet-failure.stdout" ] || fail "quiet afdata_run replayed failure on stdout"
grep -qx 'failed child stdout' "$TEST_TMP/quiet-failure.stderr" \
  || fail "quiet afdata_run did not replay failed stdout"
grep -qx 'failed child stderr' "$TEST_TMP/quiet-failure.stderr" \
  || fail "quiet afdata_run did not replay failed stderr"
[ "$(grep -c '"kind":"log"' "$TEST_TMP/quiet-failure.stderr")" -eq 1 ] \
  || fail "quiet afdata_run did not emit its start log"
[ "$(grep -c '"kind":"error"' "$TEST_TMP/quiet-failure.stderr")" -eq 1 ] \
  || fail "quiet afdata_run did not emit one terminal failure"

# Quiet mode keeps a unified machine stream protocol-only even when the raw
# child fails; replayed diagnostics stay on stderr and the exact status survives.
AFDATA_OUTPUT_TO=stdout
if afdata_run --quiet bash -c '
  printf "unified failure diagnostic\n"
  exit 6
' > "$TEST_TMP/unified-failure.stream" 2> "$TEST_TMP/unified-failure.stderr"; then
  fail "unified quiet afdata_run discarded the child failure"
else
  unified_failure_status=$?
fi
AFDATA_OUTPUT_TO="split"
[ "$unified_failure_status" -eq 6 ] \
  || fail "unified quiet afdata_run changed the child exit status"
grep -qx 'unified failure diagnostic' "$TEST_TMP/unified-failure.stderr" \
  || fail "unified quiet afdata_run did not replay native diagnostics"
valid_stream "$TEST_TMP/unified-failure.stream" \
  || fail "unified quiet afdata_run did not emit a valid terminal stream"
[ "$(grep -c '"kind":"error"' "$TEST_TMP/unified-failure.stream")" -eq 1 ] \
  || fail "unified quiet afdata_run did not emit exactly one terminal error"

# A shell function handed to a runner stops at its first failure, as it would on
# a line of its own, and the failure is reported. Its assignments stay in it, and
# the caller keeps errexit and its ERR trap.
cat > "$TEST_TMP/function-failure.sh" <<'PROBE'
set -Eeuo pipefail
_AFDATA_BASH_SOURCE="$("$AFDATA_BIN" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE
trap 'printf "line\n" >> "$ERR_LOG"' ERR
command_name=before
build() { command_name=after; false; printf 'went on\n'; }
fine() { command_name=after; }
afdata_run fine 2>/dev/null
[ "$command_name" = before ]
case "$1" in
  run) afdata_run build ;;
  quiet) afdata_run --quiet build ;;
  timeout) afdata_timeout 5 build ;;
  try)
    afdata_try out err status build
    printf 'status=%s out=%s\n' "$status" "$out"
    afdata_try out '&1' status build
    printf 'status=%s out=%s\n' "$status" "$out"
    false
    ;;
esac
printf 'end\n'
PROBE
for runner in run quiet timeout try; do
  expected=
  [ "$runner" != try ] || expected=$'status=1 out=\nstatus=1 out='
  function_status=0
  : > "$TEST_TMP/err.log"
  function_out="$(ERR_LOG="$TEST_TMP/err.log" "$BASH" "$TEST_TMP/function-failure.sh" "$runner" \
    2> "$TEST_TMP/function.stderr")" || function_status=$?
  [ "$function_status" -eq 1 ] || fail "$runner: a failing function ended with $function_status"
  [ -s "$TEST_TMP/err.log" ] || fail "$runner: the caller lost its ERR trap"
  [ "$function_out" = "$expected" ] || fail "$runner: a function carried on past its failure: $function_out"
  case "$runner" in
    run | quiet)
      grep -q '"child_process_failed"' "$TEST_TMP/function.stderr" \
        || fail "$runner: a failing function was not reported"
      ;;
  esac
done

# ═══════════════════════════════════════════
# afdata file: guarded changes
# ═══════════════════════════════════════════

# The spelling `afdata file guard` prints for a resolved path on this platform: a
# POSIX absolute path everywhere, and the native drive form under a
# Windows-native Bash, where the guard answers in the form the platform's own
# verbs and APIs accept. Expectations are built through this rather than being
# written as POSIX strings, which is what let the whole guard section below go
# unrun on Windows.
guard_form() {
  case "${OSTYPE:-}" in
    msys | cygwin | win32) cygpath -w "$1" ;;
    *) printf '%s\n' "$1" ;;
  esac
}

# Inline form (the baseline every other form is judged against): a real,
# existing directory outside every reject-set entry passes straight through
# as its normalized absolute path.
guard_plain="$TEST_TMP/guard-plain"
mkdir -p "$guard_plain"
guard_plain_canonical="$(guard_form "$(cd "$guard_plain" && pwd -P)")"
actual="$(afdata_cli file guard "$guard_plain")"; [ "$actual" = "$guard_plain_canonical" ] \
  || fail "afdata file guard did not print the normalized target"

# Two-step form: the guard's own exit status and stderr are not swallowed
# inside a command substitution used as an argument (design's recommended
# form, over the inline baseline, for exactly this reason).
if guard_empty_out="$(afdata_cli file guard "" 2>"$TEST_TMP/guard-empty.stderr")"; then
  fail "afdata file guard accepted an empty path"
else
  guard_empty_status=$?
fi
[ "$guard_empty_status" -eq 2 ] || fail "afdata file guard empty path did not exit 2"
[ -z "$guard_empty_out" ] || fail "afdata file guard empty path wrote to stdout"
actual="$(afdata_cli value --input-format json "$TEST_TMP/guard-empty.stderr" /error/code)"; [ "$actual" = cli_invalid_argument_value ] \
  || fail "afdata file guard empty path used the wrong error code"

# Nested composition: a value read out of a document, guarded before it ever
# reaches a destructive verb — the pattern the design recommends instead of
# adding a `--guard` flag to `value` itself.
guard_nested_root="$TEST_TMP/guard-nested"
mkdir -p "$guard_nested_root/output"
cat > "$guard_nested_root/build.json" <<'JSON'
{"output_dir": "output"}
JSON
guard_nested_dir="$(afdata_cli value "$guard_nested_root/build.json" /output_dir)"
guard_nested_result="$(
  cd "$guard_nested_root" \
    && afdata_cli file guard "$guard_nested_dir" --under .
)"
guard_nested_expected="$(guard_form "$(cd "$guard_nested_root/output" && pwd -P)")"
[ "$guard_nested_result" = "$guard_nested_expected" ] \
  || fail "nested afdata value | afdata file guard --under . did not resolve the documented value"

# Unquoted inline call: the guard rejecting collapses to zero shell words, so
# a downstream `rm -f` given no operand exits successfully on the supported
# GNU and BSD implementations and cannot act on any guessed or leftover value.
# This asserts the cross-platform safety property: nothing named by the
# sentinel is ever touched.
unquoted_guard_dir="$TEST_TMP/guard-unquoted"
mkdir -p "$unquoted_guard_dir"
touch "$unquoted_guard_dir/keep-me"
# The unquoted command substitution below is the exact case under test, so the
# call-position lint must leave it alone rather than the test being rewritten to
# satisfy it — this line exists to prove the shape stays harmless.
# shellcheck disable=SC2046,SC2086
rm -rf -- $(afdata_cli file guard "" 2>/dev/null) || true # afdata-lint-allow
[ -e "$unquoted_guard_dir/keep-me" ] \
  || fail "an unquoted rejected guard call still let something be removed"

# Regression probe (design's own recovery test): pointing a destructive
# verb's operand at the filesystem root, $HOME, the current directory, or a
# real directory outside a containment root must never touch that target.
guard_regression_case() {
  local probe_dir="$1"
  shift
  local probe_sentinel="$probe_dir/regression-sentinel"
  local probe_out
  mkdir -p "$probe_dir"
  touch "$probe_sentinel"
  probe_out="$(afdata_cli file guard "$@" 2>/dev/null)" || true
  [ -z "$probe_out" ] \
    || fail "afdata file guard $* should have rejected but printed output"
  rm -rf -- "$probe_out"
  [ -e "$probe_sentinel" ] \
    || fail "afdata file guard $* let a downstream rm -rf reach $probe_dir"
}

guard_blank_out="$(afdata_cli file guard "   " 2>/dev/null)" || true
[ -z "$guard_blank_out" ] || fail "afdata file guard accepted an all-whitespace path"

# `--under`: an anchor the caller names. This is the
# shape scripts/test.sh uses for its own build artifacts, where the anchor is
# the checkout root rather than the temp area or the current directory.
guard_anchor="$TEST_TMP/guard-anchor"
mkdir -p "$guard_anchor/build"
guard_anchor_child="$(guard_form "$(cd "$guard_anchor/build" && pwd -P)")"
actual="$(afdata_cli file guard "$guard_anchor/build" --under "$guard_anchor")"; [ "$actual" = "$guard_anchor_child" ] \
  || fail "afdata file guard --under did not accept a child of the anchor"

guard_outside_anchor="$TEST_TMP/guard-outside-anchor"
mkdir -p "$guard_outside_anchor"
guard_under_out="$(afdata_cli file guard "$guard_outside_anchor" --under "$guard_anchor" 2>/dev/null)" || true
[ -z "$guard_under_out" ] || fail "afdata file guard --under accepted a target outside the anchor"

# An unset shell variable reaching --under must not silently degrade to "under
# the current directory".
guard_blank_root_out="$(afdata_cli file guard "$guard_anchor/build" --under "" \
  2>"$TEST_TMP/guard-blank-root.stderr")" || true
[ -z "$guard_blank_root_out" ] || fail "afdata file guard accepted a blank --under root"
actual="$(afdata_cli value --input-format json "$TEST_TMP/guard-blank-root.stderr" /error/code)"; [ "$actual" = cli_invalid_argument_value ] \
  || fail "a blank --under root used the wrong error code"

# A symlink sitting inside the containment root but pointing out of it: `rm`
# would only unlink it, but `>`, `chmod` and `cp` follow it, so containment is
# decided on where it points, not on where its name lives.
ln -s "$guard_outside_anchor" "$guard_anchor/escape_link"
[ -L "$guard_anchor/escape_link" ] \
  || fail "this platform did not create a real symlink, so the link cases below would test a copy"
guard_escape_out="$(afdata_cli file guard "$guard_anchor/escape_link" --under "$guard_anchor" \
  2>"$TEST_TMP/guard-escape.stderr")" || true
[ -z "$guard_escape_out" ] || fail "afdata file guard accepted a symlink escaping the containment root"
actual="$(afdata_cli value --input-format json "$TEST_TMP/guard-escape.stderr" /error/code)"; [ "$actual" = guard_symlink_escapes_containment ] \
  || fail "a containment-escaping symlink used the wrong error code"

# A symlink that stays inside the root still passes, and still passes as the
# link itself rather than as its target.
ln -s "$guard_anchor/build" "$guard_anchor/inside_link"
actual="$(afdata_cli file guard "$guard_anchor/inside_link" --under "$guard_anchor")"
expected="$(guard_form "$(cd "$guard_anchor" && pwd -P)/inside_link")"
[ "$actual" = "$expected" ] \
  || fail "afdata file guard did not pass a contained symlink through as itself"

# `set -e` contrast, both recommended forms. These run in real child shells:
# errexit is suppressed inside a subshell used as an `if`/`||` condition, so
# the same check written inline here would pass without testing anything.
guard_sete_dir="$TEST_TMP/guard-set-e"
mkdir -p "$guard_sete_dir"
touch "$guard_sete_dir/keep-me"

# Two-step: the rejection stops the script right at the assignment, before the
# verb line is ever reached.
guard_sete_status=0
# The single-quoted program is intentionally expanded by the child Bash.
# shellcheck disable=SC2016
bash -c '
  set -euo pipefail
  target="$("$1" file guard "" 2>/dev/null)"
  rm -rf -- "$2/keep-me"
  printf "%s" "$target"
' bash "$AFDATA_BIN" "$guard_sete_dir" >/dev/null 2>&1 || guard_sete_status=$?
[ "$guard_sete_status" -ne 0 ] || fail "the two-step form did not stop the script at a rejected guard"
[ -e "$guard_sete_dir/keep-me" ] || fail "a rejected two-step guard still let the next command run"

# Inline, without `set -e`: the script keeps going (and on BSD `rm -f` even
# exits 0 on an empty operand), so the property that holds on every platform
# is not "the verb errors" but "the verb was never given a target".
# shellcheck disable=SC2016
bash -c '
  set +e
  rm -rf -- "$("$1" file guard "" 2>/dev/null)"
  exit 0
' bash "$AFDATA_BIN"
[ -e "$guard_sete_dir/keep-me" ] || fail "an inline rejected guard removed something without set -e"

guard_regression_root="$TEST_TMP/guard-regression"
# "The filesystem root" is not the same string everywhere. Under a
# Windows-native Bash `/` is the MSYS installation directory — an ordinary
# folder the guard is right to accept — and the real root is the drive the
# tests are running on. Passing `/` there would assert nothing about the reject
# set.
case "${OSTYPE:-}" in
  msys | cygwin | win32)
    guard_root_value="$(cygpath -w "$TEST_TMP")"
    guard_root_value="${guard_root_value:0:3}"
    ;;
  *) guard_root_value=/ ;;
esac
guard_regression_case "$guard_regression_root/root-case" "$guard_root_value"
if [ -n "${HOME:-}" ]; then
  guard_regression_case "$guard_regression_root/home-case" "$HOME"
fi
guard_regression_case "$guard_regression_root/outside-tmp-case" "$ROOTPATH" --under-tmp

mkdir -p "$guard_regression_root/cwd-case"
touch "$guard_regression_root/cwd-case/regression-sentinel"
guard_cwd_out="$(cd "$guard_regression_root/cwd-case" && afdata_cli file guard . 2>/dev/null)" || true
[ -z "$guard_cwd_out" ] || fail "afdata file guard . on the current directory should have rejected"
[ -e "$guard_regression_root/cwd-case/regression-sentinel" ] \
  || fail "a rejection of the current directory still let something reach the current directory"

# Git Bash on Windows auto-translates a POSIX-looking absolute argument
# (`/c/...`, `/tmp/...`) into native Windows form before a non-MSYS .exe ever
# sees argv — MSYSTEM is set only there, so this assertion is both specific
# and confined to the one platform where it means anything; elsewhere there
# is nothing MSYS-shaped to check, and this is not a silent pass on a
# negative assertion; it is simply out of scope.
if [ -n "${MSYSTEM:-}" ]; then
  msys_probe_dir="$TEST_TMP/guard-msys-probe"
  mkdir -p "$msys_probe_dir"
  msys_guard_out="$(afdata_cli file guard "$msys_probe_dir")"
  case "$msys_guard_out" in
    [A-Za-z]:\\*) : ;;
    *) fail "afdata file guard on Git Bash did not print a native Windows path: $msys_guard_out" ;;
  esac
fi

# afdata file remove, as a script uses it: the result goes nowhere, a refusal
# stays on stderr and stops the script.
#
# Every rejection below aims at a directory this test created inside TEST_TMP
# and holds it to a containment root it does not sit under. The refusal is
# therefore structural, and a hypothetical guard defect could only reach a
# directory the EXIT trap removes anyway.
remove_ok_dir="$TEST_TMP/remove-ok"
mkdir -p "$remove_ok_dir/nested"
printf 'x\n' > "$remove_ok_dir/nested/file"
afdata_cli file remove "$remove_ok_dir" --under-tmp >/dev/null
[ ! -e "$remove_ok_dir" ] || fail "afdata file remove did not remove an approved directory"
# Repeating a cleanup cannot kill a `set -e` script.
actual="$(afdata_cli file remove "$remove_ok_dir" --under-tmp)" \
  || fail "afdata file remove rejected a path that no longer exists"
actual="$(afdata_cli value - /result/changed <<<"$actual")"; [ "$actual" = false ] \
  || fail "afdata file remove claimed to remove an absent path"

remove_sentinel="$TEST_TMP/remove-sentinel"
remove_other_root="$TEST_TMP/remove-other-root"
mkdir -p "$remove_sentinel" "$remove_other_root"
printf 'intact\n' > "$remove_sentinel/marker"

# Errexit is suppressed inside the subshell an `if` condition creates, so it is
# asserted from a real child. The inline spelling is the contrast that shows why
# the removal is a command: in an argument position the guard's status is lost.
cat > "$TEST_TMP/remove-errexit.sh" <<'PROBE'
set -euo pipefail
# shellcheck disable=SC1090
source "$1"
case "$4" in
  command) afdata_cli file remove "$2" --under "$3" >/dev/null ;;
  inline) rm -rf -- "$(afdata_cli file guard "$2" --under "$3")" ;; # afdata-lint-allow
esac
printf 'REACHED-PAST-CLEANUP\n'
PROBE

for remove_form in command inline; do
  remove_probe_out="" remove_probe_err="" remove_status=0
  afdata_try remove_probe_out remove_probe_err remove_status \
    env AFDATA_BIN="$AFDATA_BIN" "$legacy_bash" \
    "$TEST_TMP/remove-errexit.sh" "$ROOTPATH/bash/afdata.sh" \
    "$remove_sentinel" "$remove_other_root" "$remove_form"
  actual="$(afdata_cli value - /error/code <<<"$remove_probe_err")"
  [ "$actual" = guard_outside_containment ] \
    || fail "the $remove_form probe lost the reason on stderr: $remove_probe_err"
  if [ "$remove_form" = command ]; then
    [ "$remove_status" -ne 0 ] || fail "a rejected file remove did not stop a set -e script"
    [ -z "$remove_probe_out" ] || fail "a set -e script ran past a rejected file remove"
  else
    [ "$remove_probe_out" = REACHED-PAST-CLEANUP ] \
      || fail "the inline spelling no longer runs on past a rejection; the documentation needs rechecking"
  fi
  actual="$(cat "$remove_sentinel/marker")"; [ "$actual" = intact ] \
    || fail "the $remove_form probe reached its target despite a rejection"
done

# afdata file copy and rename through the kit, and `&&` stopping at the first
# failure.
file_dir="$TEST_TMP/file-verbs"
mkdir -p "$file_dir/source/nested"
printf 'one\n' > "$file_dir/source/nested/a"
afdata_cli file copy "$file_dir/source" "$file_dir/copy" --under "$file_dir" >/dev/null
[ "$(cat "$file_dir/copy/nested/a")" = one ] || fail "afdata file copy did not copy a directory"
file_status=0
{
  afdata_cli file rename "$file_dir/source" "$file_dir/moved" \
    && afdata_cli file copy "$file_dir/copy" "$file_dir/moved" \
    && afdata_cli file remove "$file_dir/copy"
} >/dev/null 2>"$TEST_TMP/file-chain.stderr" || file_status=$?
[ "$file_status" -eq 1 ] || fail "a failure inside an && chain was lost"
actual="$(afdata_cli value --input-format json "$TEST_TMP/file-chain.stderr" /error/code)"
[ "$actual" = file_target_exists ] || fail "an && chain failed for the wrong reason: $actual"
[ -e "$file_dir/copy" ] || fail "an && chain ran on past a failure"
[ ! -e "$file_dir/moved/copy" ] || fail "afdata file copy nested into an existing directory"

# Multi-line text through two descriptors arrives exactly, quotes included. Bash
# on Windows cannot hand a descriptor to a native program.
text_file="$TEST_TMP/text-verbs.rs"
printf 'a\n    let x = "it'\''s";\nb /usr/bin\n' > "$text_file"
case "${OSTYPE:-}" in
  msys | cygwin | win32) ;;
  *)
    afdata_cli text replace "$text_file" --old-fd 3 --new-fd 4 >/dev/null 3<<'OLD' 4<<'NEW'
    let x = "it's";
OLD
    let x = "$fine\1&";
NEW
    # The text is literal, dollar sign included.
    # shellcheck disable=SC2016
    grep -qxF '    let x = "$fine\1&";' "$text_file" \
      || fail "afdata text replace changed the text it was given"
    ;;
esac
# Text that looks like a path is not a path: Git Bash must leave it alone.
afdata_cli text replace "$text_file" --old /usr/bin --new /opt/bin >/dev/null
grep -qxF 'b /opt/bin' "$text_file" || fail "text beginning with / did not arrive as written"
afdata_assert contains "$text_file" --not --text /usr/bin

# Raw-output scripts: stdout carries only the script's own bare value.
raw_script="$TEST_TMP/raw-script.sh"
cat > "$raw_script" <<'RAW'
#!/usr/bin/env bash
set -euo pipefail
source "$AFDATA_TEST_LIB"
afdata_args_begin "raw-script.sh [OPTIONS]"
afdata_args_raw_output
afdata_args_parse "$@"
afdata_log info "resolving"
printf '%s' "bare-value"
RAW
raw_run() {
  AFDATA_TEST_LIB="$ROOTPATH/bash/afdata.sh" bash "$raw_script" "$@"
}

for raw_flag in "--output-to stdout" "--output=plain" "--output yaml" "--output-to=split"; do
  raw_status=0
  # shellcheck disable=SC2086
  raw_run $raw_flag > "$TEST_TMP/raw.stdout" 2> "$TEST_TMP/raw.stderr" || raw_status=$?
  [ "$raw_status" -eq 2 ] || fail "raw script accepted '$raw_flag' (status $raw_status)"
  [ ! -s "$TEST_TMP/raw.stdout" ] || fail "raw script rejection wrote to stdout"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/raw.stderr" /error/code)"
  [ "$actual" = cli_unregistered_combination ] || fail "raw script rejection gave error.code $actual"
done

AFDATA_OUTPUT_TO=stdout raw_run > "$TEST_TMP/raw.stdout" 2> "$TEST_TMP/raw.stderr" \
  || fail "raw script failed under inherited AFDATA_OUTPUT_TO=stdout"
actual="$(cat "$TEST_TMP/raw.stdout")"; [ "$actual" = bare-value ] \
  || fail "raw script stdout was not only the bare value: $(cat "$TEST_TMP/raw.stdout")"
grep -q resolving "$TEST_TMP/raw.stderr" || fail "raw script log did not reach stderr"

raw_help="$(raw_run --help)"
case "$raw_help" in
  *--output*) fail "raw script help advertises --output" ;;
esac

raw_status=0
bash -c '
  source "$1"
  afdata_args_begin "raw.sh"
  afdata_args_raw_output
  afdata_args_parse
  afdata_result "done"
' bash "$ROOTPATH/bash/afdata.sh" > "$TEST_TMP/raw.stdout" 2> "$TEST_TMP/raw.stderr" \
  || raw_status=$?
[ "$raw_status" -eq 2 ] || fail "afdata_result in a raw script returned $raw_status, not 2"
[ ! -s "$TEST_TMP/raw.stdout" ] || fail "afdata_result in a raw script wrote to stdout"

# The declaration is only meaningful between begin and parse; any other
# position is a usage error rather than a silently dropped declaration.
for raw_order in before after; do
  raw_status=0
  bash -c '
    set -e
    source "$1"
    if [ "$2" = before ]; then
      afdata_args_raw_output
      afdata_args_begin "raw.sh"
      afdata_args_parse
    else
      afdata_args_begin "raw.sh"
      afdata_args_parse
      afdata_args_raw_output
    fi
    printf "reached"
  ' bash "$ROOTPATH/bash/afdata.sh" "$raw_order" > "$TEST_TMP/raw.stdout" 2> "$TEST_TMP/raw.stderr" \
    || raw_status=$?
  [ "$raw_status" -eq 2 ] || fail "afdata_args_raw_output $raw_order returned $raw_status, not 2"
  grep -q 'cli_error' "$TEST_TMP/raw.stderr" \
    || fail "afdata_args_raw_output $raw_order was not a cli_error"
done

# The record loop documented in references/documents.md and docs/bash.md: each
# child is one record, a missing trailing field keeps its record whole, and an
# empty array never runs the body.
record_loop() {
  local tmp="$TEST_TMP/records"
  afdata_cli values "$1" /name /email --each /items --default-text '' > "$tmp"
  while IFS= read -r name && IFS= read -r email; do
    printf '%s %s\n' "$name" "$email"
  done < "$tmp"
}
printf '{"items":[{"name":"a","email":"a@x"},{"name":"b"},{"name":"c"}]}' > "$TEST_TMP/items3.json"
printf '{"items":[]}' > "$TEST_TMP/items0.json"
actual="$(record_loop "$TEST_TMP/items3.json"; printf end)"
[ "$actual" = "$(printf 'a a@x\nb \nc \nend')" ] \
  || fail "documented record loop misread its records: $actual"
actual="$(record_loop "$TEST_TMP/items0.json"; printf end)"
[ "$actual" = end ] || fail "documented record loop ran for an empty array: $actual"

# The old environment declaration no longer exists: an exported variable must
# not turn an ordinary child script into a raw-output one.
plain_script="$TEST_TMP/plain-script.sh"
cat > "$plain_script" <<'PLAIN'
#!/usr/bin/env bash
set -euo pipefail
source "$AFDATA_TEST_LIB"
afdata_args_begin "plain-script.sh"
afdata_args_parse "$@"
afdata_result "plain-done"
PLAIN
AFDATA_RAW_OUTPUT=true AFDATA_TEST_LIB="$ROOTPATH/bash/afdata.sh" bash "$plain_script" \
  > "$TEST_TMP/plain.stdout" 2> "$TEST_TMP/plain.stderr" \
  || fail "AFDATA_RAW_OUTPUT in the environment broke an ordinary script"
actual="$(afdata_cli value --input-format json "$TEST_TMP/plain.stdout" /result)"
[ "$actual" = plain-done ] || fail "ordinary script result was not emitted on stdout: $actual"

# Background process lifecycle.
afdata_spawn "$TEST_TMP/spawn.out" "&1" bash -c 'echo first; echo second; sleep 30'
spawn_pid="$AFDATA_SPAWN_PID"
actual="$(afdata_wait_line "$TEST_TMP/spawn.out" "$spawn_pid" 10)"; [ "$actual" = first ] \
  || fail "afdata_wait_line did not return the first line"
afdata_stop TERM "-$spawn_pid" 5 || fail "afdata_stop did not report the group gone"
kill -0 "$spawn_pid" 2>/dev/null && fail "afdata_stop left the process running"

afdata_spawn "$TEST_TMP/quiet.out" "$TEST_TMP/quiet.err" sleep 30
quiet_pid="$AFDATA_SPAWN_PID"
wait_status=0
afdata_wait_line "$TEST_TMP/quiet.out" "$quiet_pid" 1 >/dev/null || wait_status=$?
[ "$wait_status" -eq 1 ] || fail "afdata_wait_line did not time out with status 1 ($wait_status)"
afdata_stop TERM "$quiet_pid" 5 || fail "afdata_stop failed on a plain pid"

afdata_spawn "$TEST_TMP/gone.out" "&1" bash -c 'printf partial'
gone_pid="$AFDATA_SPAWN_PID"
wait_status=0
actual="$(afdata_wait_line "$TEST_TMP/gone.out" "$gone_pid" 10)" || wait_status=$?
[ "$wait_status" -eq 3 ] || fail "afdata_wait_line on a half line returned $wait_status, not 3"
[ -z "$actual" ] || fail "afdata_wait_line printed a half line: $actual"
afdata_stop TERM "$gone_pid" 5 || fail "afdata_stop failed on an exited process"

afdata_spawn "$TEST_TMP/dead.out" "&1" bash -c 'exit 7'
dead_pid="$AFDATA_SPAWN_PID"
wait_status=0
actual="$(afdata_wait_line "$TEST_TMP/dead.out" "$dead_pid" 10)" || wait_status=$?
[ "$wait_status" -eq 3 ] || fail "afdata_wait_line on a dead silent process returned $wait_status, not 3"
[ -z "$actual" ] || fail "afdata_wait_line printed output for a silent process: $actual"
afdata_stop TERM "$dead_pid" 5 || fail "afdata_stop failed on an exited process"

afdata_spawn "$TEST_TMP/short.out" "&1" bash -c 'echo whole; exit 0'
short_pid="$AFDATA_SPAWN_PID"
actual="$(afdata_wait_line "$TEST_TMP/short.out" "$short_pid" 10)"; [ "$actual" = whole ] \
  || fail "afdata_wait_line did not print the line of an exited process"
afdata_stop TERM "$short_pid" 5 || fail "afdata_stop failed on an exited process"

for seconds_case in "afdata_wait_line $TEST_TMP/x 1 0.5" "afdata_wait_line $TEST_TMP/x 1 abc" \
  "afdata_stop TERM 1 0.5" "afdata_stop TERM 1 abc" \
  "afdata_timeout 0.5 true" "afdata_timeout abc true"; do
  seconds_status=0
  # shellcheck disable=SC2086
  $seconds_case > "$TEST_TMP/seconds.stdout" 2> "$TEST_TMP/seconds.stderr" || seconds_status=$?
  [ "$seconds_status" -eq 2 ] || fail "'$seconds_case' returned $seconds_status, not 2"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/seconds.stderr" /error/code)"
  [ "$actual" = cli_error ] || fail "'$seconds_case' error.code was $actual"
done

# What is no signal, no process or no command is refused before anything is
# signalled or run: the bystander survives, and an unset pid is no stopped one.
afdata_spawn "$TEST_TMP/bystander.out" "&1" sleep 30
bystander_pid="$AFDATA_SPAWN_PID"
refused() {
  local status=0
  "$@" > "$TEST_TMP/refused.stdout" 2> "$TEST_TMP/refused.stderr" || status=$?
  [ "$status" -eq 2 ] || fail "'$*' returned $status, not 2"
  actual="$(afdata_cli value --input-format json "$TEST_TMP/refused.stderr" /error/code)"
  [ "$actual" = cli_error ] || fail "'$*' error.code was $actual"
}
for bad_signal in NOSUCH "" 0 9 EXIT -9; do
  refused afdata_stop "$bad_signal" "$bystander_pid" 1
done
for bad_target in "" - 0 -0 -1 abc "-$bystander_pid x" "--$bystander_pid"; do
  refused afdata_stop TERM "$bad_target" 1
done
for bad_pid in "" 0 "-$bystander_pid" abc; do
  refused afdata_wait_line "$TEST_TMP/bystander.out" "$bad_pid" 1
done
refused afdata_run ""
refused afdata_run --quiet -- ""
refused afdata_call ""
refused afdata_timeout 1 ""
refused afdata_spawn "$TEST_TMP/none.out" "&1" ""
refused afdata_try try_out try_err try_status ""
kill -0 "$bystander_pid" 2>/dev/null || fail "a refused afdata_stop signalled a process"
afdata_stop sigterm "$bystander_pid" 5 || fail "afdata_stop refused a signal name in lower case"

afdata_spawn "$TEST_TMP/stubborn.out" "&1" bash -c 'trap "" TERM; echo ready; while :; do sleep 0.1; done'
stubborn_pid="$AFDATA_SPAWN_PID"
actual="$(afdata_wait_line "$TEST_TMP/stubborn.out" "$stubborn_pid" 10)"; [ "$actual" = ready ] \
  || fail "stubborn child did not start"
afdata_stop TERM "-$stubborn_pid" 1 2>"$TEST_TMP/stubborn.err" \
  || fail "afdata_stop did not escalate to KILL"
kill -0 "$stubborn_pid" 2>/dev/null && fail "TERM-ignoring child survived afdata_stop"
grep -q 'sent KILL' "$TEST_TMP/stubborn.err" || fail "afdata_stop escalation was not logged"
actual="$(afdata_cli values --input-format json "$TEST_TMP/stubborn.err" /log/pid /log/signal)"
[ "$actual" = "$stubborn_pid"$'\nTERM' ] || fail "afdata_stop did not name what it stopped: $actual"
wait "$stubborn_pid" 2>/dev/null && fail "afdata_stop left a child to reap" || :

# A group is stopped when all of it is: here its first process obeys TERM and a
# descendant does not. The second time, that first process is gone beforehand.
for leader in "wait" "exit 0"; do
  orphan_out="$TEST_TMP/orphan-${leader%% *}.out"
  afdata_spawn "$orphan_out" "&1" \
    bash -c '(trap "" TERM; echo ready; exec sleep 33) & '"$leader"
  orphan_group="$AFDATA_SPAWN_PID"
  for _ in {1..50}; do
    [ ! -s "$orphan_out" ] || break
    sleep 0.1
  done
  afdata_stop TERM "-$orphan_group" 1 2>"$TEST_TMP/orphan.err" \
    || fail "afdata_stop did not report the whole group gone ($leader)"
  grep -q 'sent KILL' "$TEST_TMP/orphan.err" || fail "a descendant did not get KILL ($leader)"
  if pgrep -f 'sleep 33' >/dev/null 2>&1; then fail "afdata_stop left a descendant running ($leader)"; fi
done

unlimited="$(afdata_timeout 0 bash -c 'sleep 0.1; printf finished')" \
  || fail "afdata_timeout 0 failed"
[ "$unlimited" = finished ] || fail "afdata_timeout 0 did not wait for the command"
timeout_status=0
afdata_timeout 00 bash -c 'exit 7' || timeout_status=$?
[ "$timeout_status" -eq 7 ] || fail "afdata_timeout 00 did not preserve exit status"

for bad_env in AFDATA_OUTPUT AFDATA_OUTPUT_TO; do
  invalid_status=0
  # shellcheck disable=SC2016
  env "$bad_env=xml" bash -c 'source "$1"; afdata_args_begin "sample.sh [OPTIONS]"' bash "$ROOTPATH/bash/afdata.sh" \
    >"$TEST_TMP/bad-env.out" 2>"$TEST_TMP/bad-env.err" || invalid_status=$?
  [ "$invalid_status" -eq 2 ] || fail "afdata_args_begin accepted invalid $bad_env"
  [ ! -s "$TEST_TMP/bad-env.out" ] || fail "invalid $bad_env wrote to stdout"
  grep -q '"code":"cli_error"' "$TEST_TMP/bad-env.err" || fail "missing Bash diagnostic"
  grep -q "$bad_env" "$TEST_TMP/bad-env.err" || fail "diagnostic omitted $bad_env"
  grep -q 'sample.sh' "$TEST_TMP/bad-env.err" || fail "diagnostic omitted the script usage"
done
for invocation in log-level log-message result-message error-code error-message error-hint; do
  invalid_status=0
  (
    case "$invocation" in
      log-level) afdata_log notice "hello" ;;
      log-message) afdata_log info "" ;;
      result-message) afdata_result "" ;;
      error-code) afdata_error "" "hello" ;;
      error-message) afdata_error failed "" ;;
      error-hint) afdata_error failed "hello" "" ;;
    esac
  ) 2>"$TEST_TMP/kit-event.err" || invalid_status=$?
  [ "$invalid_status" -eq 2 ] || fail "kit accepted invalid $invocation"
  grep -q '"code":"cli_error"' "$TEST_TMP/kit-event.err" || fail "expected a kit error for $invocation"
  grep -q 'usage: afdata_' "$TEST_TMP/kit-event.err" || fail "missing kit usage for $invocation"
done

timeout_status=0
afdata_timeout 1 sleep 5 || timeout_status=$?
[ "$timeout_status" -eq 124 ] || fail "afdata_timeout returned $timeout_status, not 124"
timeout_status=0
afdata_timeout 1 bash -c 'trap "" TERM; while :; do sleep 0.1; done' 2>"$TEST_TMP/timeout.err" || timeout_status=$?
[ "$timeout_status" -eq 124 ] || fail "afdata_timeout on a TERM-ignoring command returned $timeout_status, not 124"
timeout_status=0
afdata_timeout 5 bash -c 'exit 7' || timeout_status=$?
[ "$timeout_status" -eq 7 ] || fail "afdata_timeout did not pass the command status ($timeout_status)"
actual="$(printf 'piped' | afdata_timeout 5 cat)"; [ "$actual" = piped ] \
  || fail "afdata_timeout did not pass stdin through"

# afdata_timeout stops the command's whole process group, so a child it started
# neither outlives the deadline nor holds the `$(...)` pipe open.
timeout_child="$TEST_TMP/timeout-child.sh"
cat > "$timeout_child" <<'CHILD'
#!/usr/bin/env bash
sleep 31 &
sleep 31
CHILD
chmod +x "$timeout_child"
timeout_status=0
timeout_started="$(date +%s)"
timeout_out="$(afdata_timeout 1 "$timeout_child" 2>"$TEST_TMP/group.err")" || timeout_status=$?
timeout_elapsed=$(($(date +%s) - timeout_started))
[ "$timeout_status" -eq 124 ] || fail "afdata_timeout on a forking script returned $timeout_status, not 124"
[ "$timeout_elapsed" -lt 8 ] || fail "afdata_timeout waited ${timeout_elapsed}s on a child the command started"
[ -z "$timeout_out" ] || fail "afdata_timeout let a forking script print after the deadline"
grep -q 'timed out after 1s' "$TEST_TMP/group.err" || fail "afdata_timeout did not log the timeout"
actual="$(afdata_cli values --input-format json "$TEST_TMP/group.err" /log/command_name /log/timeout_s)"
[ "$actual" = $'timeout-child.sh\n1' ] || fail "afdata_timeout did not name what it stopped: $actual"
sleep 0.3
if pgrep -f 'sleep 31' >/dev/null 2>&1; then fail "afdata_timeout left a child process running"; fi

timeout_fn_sleep() { sleep 32; }
timeout_status=0
timeout_started="$(date +%s)"
timeout_fn_out="$(afdata_timeout 1 timeout_fn_sleep 2>/dev/null)" || timeout_status=$?
timeout_elapsed=$(($(date +%s) - timeout_started))
[ "$timeout_status" -eq 124 ] || fail "afdata_timeout on a shell function returned $timeout_status, not 124"
[ -z "$timeout_fn_out" ] || fail "afdata_timeout let a function print after the deadline"
[ "$timeout_elapsed" -lt 8 ] || fail "afdata_timeout waited ${timeout_elapsed}s on a function's external command"
sleep 0.3
if pgrep -f 'sleep 32' >/dev/null 2>&1; then fail "afdata_timeout left a function's child running"; fi

# A caller-defined `sleep` function must not turn the deadline into a spin.
(
  # Shadows sleep on purpose, to prove the deadline does not depend on it.
  # shellcheck disable=SC2329
  sleep() { :; }
  timeout_status=0
  timeout_started="$(date +%s)"
  afdata_timeout 1 "$legacy_bash" -c 'while :; do command sleep 0.1; done' 2>/dev/null || timeout_status=$?
  timeout_elapsed=$(($(date +%s) - timeout_started))
  [ "$timeout_status" -eq 124 ] || exit 11
  [ "$timeout_elapsed" -ge 1 ] || exit 12
) || fail "afdata_timeout deadline is not wall-clock when sleep is a function ($?)"

# afdata_mktemp and afdata_try.
mktemp_script="$TEST_TMP/mktemp-case.sh"
cat > "$mktemp_script" <<'CASE'
set -euo pipefail
source "$1"
trap 'printf "caller-trap\n"' EXIT
afdata_mktemp scratch_file
afdata_mktemp -d scratch_dir
[ -f "$scratch_file" ] || exit 21
[ -d "$scratch_dir" ] || exit 22
printf '%s\n%s\n' "$scratch_file" "$scratch_dir" > "$2"
bad_rc=0; afdata_mktemp 1bad 2>/dev/null || bad_rc=$?
[ "$bad_rc" -eq 2 ] || exit 23
CASE
mktemp_out="$("$legacy_bash" "$mktemp_script" "$ROOTPATH/bash/afdata.sh" "$TEST_TMP/mktemp.paths")"
[ "$mktemp_out" = caller-trap ] || fail "afdata_mktemp displaced the caller's EXIT trap: $mktemp_out"
while IFS= read -r mktemp_path; do
  [ ! -e "$mktemp_path" ] || fail "afdata_mktemp did not remove $mktemp_path at exit"
done < "$TEST_TMP/mktemp.paths"

# No caller trap: cleanup still registers. TMPDIR may be outside the system temp
# area, or relative: the paths stay valid after `cd`, and the cleanup removes
# them and nothing beside them.
outside_dir="$(mktemp -d "$ROOTPATH/.afdata-outside.XXXXXX")"
printf 'keep' > "$outside_dir/keep"
for mktemp_root in "$outside_dir" "${outside_dir##*/}"; do
  mktemp_status=0
  # The single-quoted program is expanded by the child Bash.
  # shellcheck disable=SC2016
  mktemp_err="$(cd "$ROOTPATH" && "$legacy_bash" -c '
    set -euo pipefail
    source "$1"
    TMPDIR="$2" afdata_mktemp file
    TMPDIR="$2" afdata_mktemp -d stage
    cd /
    [ -f "$file" ] && [ -d "$stage" ] || exit 31
    # Git Bash spells one directory /c/... and C:/..., so ask whether it is one file.
    [ "$file" -ef "$3/${file##*/}" ] || exit 32
  ' bash "$ROOTPATH/bash/afdata.sh" "$mktemp_root" "$outside_dir" 2>&1)" || mktemp_status=$?
  [ "$mktemp_status" -eq 0 ] || fail "afdata_mktemp with TMPDIR=$mktemp_root exited $mktemp_status: $mktemp_err"
  leftovers="$(ls -A "$outside_dir")"
  [ "$leftovers" = keep ] || fail "after afdata_mktemp with TMPDIR=$mktemp_root the directory holds: $leftovers"
done
rm -f "$outside_dir/keep"
rmdir "$outside_dir"

# A subshell removes its own temporary files when it ends, runs its own EXIT
# trap, and touches neither the files nor the trap of its caller.
cat > "$TEST_TMP/mktemp-subshell.sh" <<'CASE'
set -euo pipefail
source "$1"
ended() { printf '%s\n' "$1" >> "$2"; }
trap 'ended caller "$2"' EXIT
use() { afdata_mktemp inner; printf '%s\n' "$inner" >> "$1"; }
if [ "$3" = created ]; then afdata_mktemp -d outer; else outer="$4"; fi
(use "$4/paths")
( (use "$4/paths"); use "$4/paths")
use "$4/paths" & wait "$!"
: | use "$4/paths"
ignored="$(use "$4/paths")"
afdata_try out err status use "$4/paths"
(trap 'ended own "$2"' EXIT; use "$4/paths")
[ -d "$outer" ] || { echo "a subshell removed its caller's directory"; exit 1; }
[ "$(cat "$2")" = own ] || { echo "traps run by subshells: $(cat "$2")"; exit 1; }
count=0
while IFS= read -r path; do
  count=$((count + 1))
  # Bash 3.2 runs no EXIT trap in some subshells and cannot tell whose trap it
  # prints in others. The first three are plain ones, which it does clean up.
  if [ "${BASH_VERSINFO[0]}" -lt 4 ] && [ "$count" -gt 3 ]; then
    [ ! -e "$path" ] || rm -f -- "$path"
  fi
  [ ! -e "$path" ] || { echo "a subshell left $path"; exit 1; }
done < "$4/paths"
[ "$count" -eq 8 ] || { echo "$count paths, not 8"; exit 1; }
CASE
for case_bash in "$legacy_bash" "$BASH"; do
  for outer_case in created none; do
    mkdir "$TEST_TMP/mktemp-subshell"
    : > "$TEST_TMP/mktemp-subshell.marks"
    "$case_bash" "$TEST_TMP/mktemp-subshell.sh" "$ROOTPATH/bash/afdata.sh" \
      "$TEST_TMP/mktemp-subshell.marks" "$outer_case" "$TEST_TMP/mktemp-subshell" \
      > "$TEST_TMP/mktemp-subshell.out" 2>&1 \
      || fail "afdata_mktemp in subshells ($case_bash, $outer_case): $(cat "$TEST_TMP/mktemp-subshell.out")"
    rm -rf -- "$TEST_TMP/mktemp-subshell"
  done
done

# A check that could not run is not a verdict on TMPDIR.
unchecked_dir="$TEST_TMP/unchecked"
mkdir "$unchecked_dir"
mktemp_status=0
# shellcheck disable=SC2016
mktemp_err="$(TMPDIR="$unchecked_dir" AFDATA_BIN="$TEST_TMP/no-such-afdata" "$legacy_bash" -c '
  set -euo pipefail
  source "$1"
  afdata_mktemp x
' bash "$ROOTPATH/bash/afdata.sh" 2>&1)" || mktemp_status=$?
[ "$mktemp_status" -eq 127 ] || fail "afdata_mktemp without afdata exited $mktemp_status: $mktemp_err"
case "$mktemp_err" in *tmpdir_outside*) fail "afdata_mktemp blamed TMPDIR: $mktemp_err" ;; *no-such-afdata*) ;; *) fail "afdata_mktemp hid why: $mktemp_err" ;; esac
[ -z "$(ls -A "$unchecked_dir")" ] || fail "afdata_mktemp left a file behind without afdata"

# afdata_try keeps the status, stdout and stderr, and never trips set -e. A
# literal &1 as ERR_VAR merges stderr into OUT_VAR. It also works with an empty
# array expanded under set -u on the oldest Bash.
# shellcheck disable=SC2016
"$legacy_bash" -c '
  set -euo pipefail
  source "$1"
  empty=()
  afdata_try out err status bash -c "echo to-out; echo to-err >&2; exit 3" ${empty[@]+"${empty[@]}"}
  [ "$status" -eq 3 ] || exit 31
  [ "$out" = to-out ] || exit 32
  [ "$err" = to-err ] || exit 37
  afdata_try out "&1" status bash -c "echo to-out; echo to-err >&2; exit 3"
  [ "$out" = "to-out
to-err" ] || exit 38
  afdata_try out err status true
  [ "$status" -eq 0 ] || exit 33
  afdata_try out err status "$(command -v false)"
  [ "$status" -eq 1 ] || exit 34
  afdata_try out err status afdata_no_such_command_here
  [ "$status" -eq 127 ] || exit 35
  bad_rc=0; afdata_try only two 2>/dev/null || bad_rc=$?
  [ "$bad_rc" -eq 2 ] || exit 36
  for bad in "out out status" "out err out" "out err err" "out &1 out" "out bad-name status" "out _afdata_internal_err status"; do
    bad_rc=0
    read -r bad_out bad_err bad_status <<< "$bad"
    afdata_try "$bad_out" "$bad_err" "$bad_status" true 2>/dev/null || bad_rc=$?
    [ "$bad_rc" -eq 2 ] || exit 39
  done
  echo survived
' bash "$ROOTPATH/bash/afdata.sh" > "$TEST_TMP/try.out" 2>&1 || fail "afdata_try case failed ($(cat "$TEST_TMP/try.out"))"
grep -q survived "$TEST_TMP/try.out" || fail "afdata_try aborted a set -e script"

# afdata_spawn restores the caller's monitor-mode state either way.
set -m
afdata_spawn "$TEST_TMP/m.out" "&1" sleep 30
case "$-" in *m*) ;; *) fail "afdata_spawn cleared the caller's set -m" ;; esac
afdata_stop TERM "-$AFDATA_SPAWN_PID" 5
set +m
afdata_spawn "$TEST_TMP/m.out" "&1" sleep 30
case "$-" in *m*) fail "afdata_spawn left set -m on" ;; esac
afdata_stop TERM "-$AFDATA_SPAWN_PID" 5

# A spawned or timed-out child never carries the caller's EXIT trap: stopped
# before it execs, it would otherwise run the caller's cleanup in the child.
trap_script="$TEST_TMP/spawn-trap.sh"
cat > "$trap_script" <<'CASE'
set -euo pipefail
source "$1"
trap 'printf "x\n" >> "$2"' EXIT
for _ in 1 2 3 4 5 6 7 8 9 10; do
  afdata_spawn "$3" "&1" sleep 30
  afdata_stop TERM "-$AFDATA_SPAWN_PID" 5
  afdata_timeout 0 sleep 0.01
done
CASE
: > "$TEST_TMP/spawn-trap.marks"
"$legacy_bash" "$trap_script" "$ROOTPATH/bash/afdata.sh" "$TEST_TMP/spawn-trap.marks" "$TEST_TMP/spawn-trap.out" 2>/dev/null \
  || fail "spawn/stop loop with an EXIT trap failed"
[ "$(wc -l < "$TEST_TMP/spawn-trap.marks" | tr -d ' ')" = 1 ] \
  || fail "a spawned child ran the caller's EXIT trap ($(wc -l < "$TEST_TMP/spawn-trap.marks" | tr -d ' ') runs)"

# afdata_test answers yes with 0 and no with 1, in silence, and ends the shell
# on anything else, in every place where Bash would have taken it for a no.
predicate_doc="$TEST_TMP/predicate.json"
printf '{"port":80,"path":"/usr/bin"}\n' > "$predicate_doc"
cat > "$TEST_TMP/predicate.sh" <<'PREDICATE'
set -euo pipefail
source "$1"
doc="$2"
if afdata_test has "$doc" /port; then echo yes; else echo no; fi
if afdata_test has "$doc" /gone; then echo yes; else echo no; fi
if afdata_test has "$doc" /gone --not; then echo yes; else echo no; fi
if afdata_test equals "$doc" /path --text=/usr/bin; then echo yes; else echo no; fi
if afdata_test has-line - --text=b <<<$'a\nb'; then echo yes; else echo no; fi
if ! afdata_test has "$doc" /gone; then echo yes; else echo no; fi
if afdata_ask grep -q port "$doc"; then echo yes; else echo no; fi
if afdata_ask grep -q gone "$doc"; then echo yes; else echo no; fi
if ! afdata_ask cmp -s "$doc" "$1"; then echo yes; else echo no; fi
afdata_assert equals "$doc" /port --json=80
PREDICATE
"$legacy_bash" "$TEST_TMP/predicate.sh" "$ROOTPATH/bash/afdata.sh" "$predicate_doc" \
  > "$TEST_TMP/predicate.out" 2>&1 \
  || fail "afdata_test case failed ($(cat "$TEST_TMP/predicate.out"))"
[ "$(cat "$TEST_TMP/predicate.out")" = $'yes\nno\nyes\nyes\nyes\nyes\nyes\nno\nyes' ] \
  || fail "afdata_test answered wrongly or aloud: $(cat "$TEST_TMP/predicate.out")"

# STATUS CODE SCRIPT: SCRIPT must end with STATUS, one error of CODE on stderr
# and nothing else said. An empty CODE is a failure only Bash can report.
stops_with() {
  local expected="$1" code="$2" status=0 actual
  # shellcheck disable=SC2016
  "$legacy_bash" -c 'set -euo pipefail; source "$1"; doc="$2"; eval "$3"; echo went-on' \
    bash "$ROOTPATH/bash/afdata.sh" "$predicate_doc" "$3" \
    > "$TEST_TMP/stops.out" 2> "$TEST_TMP/stops.err" || status=$?
  [ "$status" -eq "$expected" ] || fail "'$3' ended with $status, not $expected"
  [ ! -s "$TEST_TMP/stops.out" ] || fail "'$3' went on: $(cat "$TEST_TMP/stops.out")"
  [ -n "$code" ] || return 0
  actual="$(afdata_cli value --input-format json "$TEST_TMP/stops.err" /error/code)"
  [ "$actual" = "$code" ] || fail "'$3' reported $actual, not $code"
}
# shellcheck disable=SC2016
{
  stops_with 2 file_io_failed 'if afdata_test has "$doc.absent" /port; then echo a; else echo b; fi'
  stops_with 2 file_io_failed 'if ! afdata_test has "$doc.absent" /port; then echo a; else echo b; fi'
  stops_with 2 file_io_failed 'while afdata_test contains "$doc.absent" --not --text=x; do echo a; done'
  stops_with 2 document_type_mismatch 'afdata_test has "$doc" /port/x || echo a'
  stops_with 2 cli_error 'if afdata_test has; then echo a; else echo b; fi'
  stops_with 2 cli_error 'afdata_assert has || echo a'
  stops_with 2 cli_error 'if afdata_ask; then echo a; else echo b; fi'
  stops_with 2 child_process_failed 'if ! afdata_ask grep -qs x "$doc.absent"; then echo a; else echo b; fi'
  stops_with 2 child_process_failed 'check() { afdata_ask grep -qs x "$doc.absent"; echo in; }; check || echo a'
  stops_with 127 "" 'AFDATA_BIN=afdata-that-is-not-there; if afdata_test has "$doc" /port; then echo a; else echo b; fi'
  # Bash ignores a failing command in a function that `if` calls; an assertion
  # ends the script all the same.
  stops_with 1 assertion_failed 'check() { afdata_assert has "$doc" /gone; echo in; }; if check; then echo a; else echo b; fi'
  stops_with 2 file_io_failed 'check() { afdata_assert has "$doc.absent" /port; echo in; }; check || echo a'
}

# afdata_lines keeps the status that `< <(...)` loses and makes no element of
# no output, which `<<<""` does.
lines_tmp="$TEST_TMP/lines-tmp"
mkdir -p "$lines_tmp"
cat > "$TEST_TMP/lines.sh" <<'LINES'
set -euo pipefail
source "$1"
fail() { echo "$1" >&2; exit 1; }
afdata_lines got printf 'a b\n\n*\\n\n  last '
[ "${#got[@]}" -eq 4 ] || fail "read ${#got[@]} lines, not 4"
[ "${got[0]}" = "a b" ] && [ -z "${got[1]}" ] && [ "${got[2]}" = '*\n' ] \
  && [ "${got[3]}" = "  last " ] || fail "a line changed: ${got[*]}"
afdata_lines got printf 'a\r\n'
[ "${got[0]}" = $'a\r' ] || fail "a carriage return was dropped"
afdata_lines got true
[ "${#got[@]}" -eq 0 ] || fail "no output gave ${#got[@]} elements"
for item in ${got[@]+"${got[@]}"}; do fail "looped over nothing: $item"; done
afdata_lines -0 got printf 'a\nb\0\0c d'
[ "${#got[@]}" -eq 3 ] && [ "${got[0]}" = $'a\nb' ] && [ -z "${got[1]}" ] \
  && [ "${got[2]}" = "c d" ] || fail "NUL records changed"
broken() { echo partial; false; echo more; }
# Not tested with `||`, under which Bash ignores set -e in the function too.
set +e
(set -e; afdata_lines got broken; echo went-on)
status=$?
set -e
[ "$status" -eq 1 ] || fail "a failing function gave $status"
status=0; afdata_lines got bash -c 'echo x; exit 7' || status=$?
[ "$status" -eq 7 ] && [ "${#got[@]}" -eq 0 ] || fail "a failing command gave $status"
case "$-" in *e*) ;; *) fail "set -e did not survive" ;; esac
for name in "a b" _afdata_internal_tmp 'x[0]'; do
  status=0; afdata_lines "$name" true 2>/dev/null || status=$?
  [ "$status" -eq 2 ] || fail "accepted array name $name"
done
status=0; afdata_lines -0 got 2>/dev/null || status=$?
[ "$status" -eq 2 ] || fail "accepted no command"
[ -z "$(ls -A "$TMPDIR")" ] || fail "left a temporary file behind"
echo checked
afdata_lines got bash -c 'exit 5'
fail "set -e let a failure pass"
LINES
lines_status=0
TMPDIR="$lines_tmp" "$legacy_bash" "$TEST_TMP/lines.sh" "$ROOTPATH/bash/afdata.sh" \
  > "$TEST_TMP/lines.out" 2>&1 || lines_status=$?
[ "$lines_status" -eq 5 ] && [ "$(cat "$TEST_TMP/lines.out")" = checked ] \
  || fail "afdata_lines case ended with $lines_status: $(cat "$TEST_TMP/lines.out")"

# afdata_into reads an enumeration into a Bash array through NUL framing.
into_doc="$TEST_TMP/into.json"
printf '%s' '{"names":["a","b\nc",""],"obj":{"x":1,"y":2},"empty":[]}' > "$into_doc"
# The test driver normally disables MSYS conversion. Exercise the kit with
# normal Git Bash defaults and a POSIX filename in the same invocation.
case "$OSTYPE" in
  msys*|cygwin*)
    (
      unset MSYS2_ARG_CONV_EXCL
      posix_input="$(cygpath -u "$into_doc")"
      actual="$(afdata_cli value "$posix_input" /names/0)"
      [ "$actual" = a ] || fail "Git Bash changed the JSON Pointer"
      fields=()
      afdata_into fields keys "$posix_input" /obj
      [ "${fields[*]-}" = "x y" ] || fail "Git Bash changed array input"
      actual="$(afdata_cli value - /path <<<'{"path":"/keep/me"}')"
      [ "$actual" = /keep/me ] || fail "Git Bash changed stdin lookup"
      [ -z "${MSYS2_ARG_CONV_EXCL+x}" ] || fail "kit changed caller's conversion policy"
    )
    ;;
esac
into_tmp="$TEST_TMP/into-tmp"
mkdir "$into_tmp"
(
  export TMPDIR="$into_tmp"
  afdata_into items values "$into_doc" '' --each /names
  [ "${#items[@]}" -eq 3 ] || fail "afdata_into values gave ${#items[@]} elements, not 3"
  [ "${items[0]}" = a ] || fail "afdata_into values lost the first element"
  [ "${items[1]}" = $'b\nc' ] || fail "afdata_into split a value holding a newline"
  [ -z "${items[2]}" ] || fail "afdata_into did not keep an empty record"
  afdata_into items keys "$into_doc" /obj
  [ "${#items[@]}" -eq 2 ] && [ "${items[0]}" = x ] && [ "${items[1]}" = y ] \
    || fail "afdata_into keys read the wrong keys"
  afdata_into items paths "$into_doc" /obj
  [ "${#items[@]}" -eq 2 ] && [ "${items[0]}" = /obj/x ] && [ "${items[1]}" = /obj/y ] \
    || fail "afdata_into paths read the wrong paths"
  items=(stale)
  afdata_into items values "$into_doc" '' --each /empty
  [ "${#items[@]}" -eq 0 ] || fail "afdata_into did not empty the array for an empty container"
  items=(stale)
  afdata_into items values "$into_doc" '' --each /nope --missing-ok
  [ "${#items[@]}" -eq 0 ] || fail "afdata_into did not honor --missing-ok"
  items=(stale)
  afdata_into items values "$into_doc" '' --each /names --default-text 'd'
  [ "${#items[@]}" -eq 3 ] || fail "afdata_into with --default-text changed the element count"
  printf '%s' '{"rows":[{"n":"a"},{}]}' > "$TEST_TMP/into-rows.json"
  afdata_into items values "$TEST_TMP/into-rows.json" /n --each /rows --default-text ''
  [ "${#items[@]}" -eq 2 ] && [ "${items[0]}" = a ] && [ -z "${items[1]}" ] \
    || fail "afdata_into dropped the empty element a --default-text '' produced"

  into_status=0
  items=(stale)
  afdata_into items values "$TEST_TMP/no-such-into.json" /k 2>"$TEST_TMP/into.err" || into_status=$?
  [ "$into_status" -eq 1 ] || fail "afdata_into returned $into_status for an unreadable file, not 1"
  [ "${#items[@]}" -eq 0 ] || fail "afdata_into left elements after an afdata failure"
  grep -q '"code":"file_io_failed"' "$TEST_TMP/into.err" \
    || fail "afdata_into hid afdata's error event: $(cat "$TEST_TMP/into.err")"
  [ -z "$(ls -A "$into_tmp")" ] || fail "afdata_into left its temporary file behind"
)

# Bad calls are function errors (status 2) that never run the verb.
into_marker="$TEST_TMP/into-ran"
for bad_name in "a b" 1a a-b "a;touch $into_marker" "" _afdata_internal_item AFDATA_OUTPUT; do
  into_status=0
  afdata_into "$bad_name" values "$into_doc" '' --each /names \
    2>"$TEST_TMP/into.err" || into_status=$?
  [ "$into_status" -eq 2 ] || fail "afdata_into accepted array name '$bad_name' (status $into_status)"
  grep -q '"code":"cli_error"' "$TEST_TMP/into.err" \
    || fail "afdata_into array name '$bad_name' gave no cli_error"
done
for bad_name in _afdata_internal_path AFDATA_OUTPUT; do
  mktemp_status=0
  afdata_mktemp "$bad_name" 2>"$TEST_TMP/mktemp.err" || mktemp_status=$?
  [ "$mktemp_status" -eq 2 ] || fail "afdata_mktemp accepted reserved variable $bad_name"
done
[ ! -e "$into_marker" ] || fail "afdata_into evaluated a bad array name"
into_status=0
afdata_into items set "$into_doc" /k 2>"$TEST_TMP/into.err" || into_status=$?
[ "$into_status" -eq 2 ] || fail "afdata_into accepted VERB set (status $into_status)"
into_status=0
afdata_into items values 2>"$TEST_TMP/into.err" || into_status=$?
[ "$into_status" -eq 2 ] || fail "afdata_into accepted a call with no verb arguments"

# Positional arguments from variables go after `--`: flag-shaped text stays text.
set -- --json -x 3
array_out="$(afdata_cli array -- "$@")"
[ "$array_out" = '["--json","-x","3"]' ] \
  || fail "afdata array -- \"\$@\" altered flag-shaped arguments: $array_out"

printf 'Bash authoring kit checks passed.\n'
