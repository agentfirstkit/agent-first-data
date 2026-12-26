#!/usr/bin/env bash
# Sourceable Bash helpers for writing AFDATA-style command-line scripts.
# Sourcing this file changes no shell options. It settles one thing: whose
# event stream this script writes to.

if [ "${_AFDATA_SH_LOADED:-0}" = "1" ]; then
  # `return` handles repeated sourcing; `exit` only covers deliberate execution
  # with the guard variable pre-set.
  # shellcheck disable=SC2317
  return 0 2>/dev/null || exit 0
fi
_AFDATA_SH_LOADED=1
# Public API marker read by callers that pin a supported helper surface.
# shellcheck disable=SC2034
AFDATA_BASH_API_VERSION=6

# A place in the caller's event stream is for the one script that afdata_call
# starts. The environment would hand it to every descendant, and a script whose
# output is captured with $(...) would write its result somewhere else. So the
# marker is 1 only on the way from afdata_call; the script that takes it puts its
# own process there. That still holds for a script this one hands over to with
# `exec`, and for no other process. A bare process number would not do: the first
# process of a container is number 1.
case "${_AFDATA_BASH_CHILD:-}" in
  "") ;;
  1 | "pid-$$") export _AFDATA_BASH_CHILD="pid-$$" ;;
  *) unset _AFDATA_BASH_CHILD AFDATA_OUTPUT AFDATA_OUTPUT_TO ;;
esac

_AFDATA_ARGS_OPTION_VARS=()
_AFDATA_ARGS_OPTION_FLAGS=()
_AFDATA_ARGS_OPTION_VALUE_NAMES=()
_AFDATA_ARGS_OPTION_DESCRIPTIONS=()
_AFDATA_ARGS_OPTION_DEFAULTS=()
_AFDATA_ARGS_OPTION_TYPES=()
_AFDATA_ARGS_OPTION_CHOICES=()
_AFDATA_ARGS_OPTION_ARITIES=()
_AFDATA_ARGS_OPTION_REQUIRED=()
_AFDATA_ARGS_FLAG_VARS=()
_AFDATA_ARGS_FLAG_FLAGS=()
_AFDATA_ARGS_FLAG_DESCRIPTIONS=()
_AFDATA_ARGS_POSITIONAL_VARS=()
_AFDATA_ARGS_POSITIONAL_NAMES=()
_AFDATA_ARGS_POSITIONAL_DESCRIPTIONS=()
_AFDATA_ARGS_POSITIONAL_MODES=()
_AFDATA_ARGS_POSITIONAL_TYPES=()
_AFDATA_ARGS_REST_NAME=""
_AFDATA_ARGS_REST_DESCRIPTION=""
_AFDATA_ARGS_REST_REQUIRED=false
_AFDATA_ARGS_NONEMPTY=" "
_AFDATA_ARGS_REGISTRY=""
_AFDATA_ARGS_REGISTRY_DEFAULTS=()
AFDATA_ARGS_REST=()
AFDATA_ARGS_ACTION=""
AFDATA_ARGS_ORDER=()

# Run the afdata CLI and return its status.
#
# `command` keeps a function named afdata out of the way. In Bash 3.2 it also
# forgets that its caller tests the status: under errexit, a command that fails
# behind it ends the script even inside `if` and before `||`. So errexit is off
# while it runs, and the returned status is what the caller's errexit judges.
afdata_cli() {
  local _afdata_internal_status=0 _afdata_internal_errexit=false
  case "$-" in *e*) _afdata_internal_errexit=true ;; esac
  set +e
  _afdata_cli_run "$@" || _afdata_internal_status=$?
  if [ "$_afdata_internal_errexit" = true ]; then set -e; fi
  return "$_afdata_internal_status"
}

_afdata_cli_run() {
  local afdata_bin="${AFDATA_BIN:-afdata}"
  # MSYS cannot distinguish a JSON Pointer from an absolute file name.
  # With FILE first, only that operand needs translation. `text`, `test` and
  # `assert` have it after their own verb, and what they look for may begin
  # with `/` as well. Every operand of `file` is a path, so MSYS converts them
  # all, even for a caller that switched the conversion off. Other commands keep
  # what the caller chose.
  # Git Bash calls itself either name, depending on its version.
  case "$OSTYPE" in
    msys*|cygwin*)
      case "${1:-}" in
        add|count|edit|get|keys|paths|read|set|type|unset|value|values)
          local verb="$1" file="${2:-}"
          case "$file" in
            /*) file="$(cygpath -m -- "$file")" || return ;;
          esac
          if [ "$#" -ge 2 ]; then
            shift 2
            MSYS2_ARG_CONV_EXCL='*' command "$afdata_bin" "$verb" "$file" "$@"
            return
          fi
          ;;
        text|test|assert)
          if [ "$#" -ge 3 ]; then
            local group="$1" group_verb="$2" group_file="$3"
            case "$group_file" in
              /*) group_file="$(cygpath -m -- "$group_file")" || return ;;
            esac
            shift 3
            MSYS2_ARG_CONV_EXCL='*' command "$afdata_bin" "$group" "$group_verb" "$group_file" "$@"
            return
          fi
          ;;
        # Not cygpath: it would resolve the `..` that `file` refuses.
        file) MSYS2_ARG_CONV_EXCL='' command "$afdata_bin" "$@"; return ;;
        # The arguments `cli` judges belong to the script, unconverted.
        cli|path) MSYS2_ARG_CONV_EXCL='*' command "$afdata_bin" "$@"; return ;;
        # These may name files as well; `=` tells their pointers from them.
        emit|lint|render|object|array)
          local joined=() kept="${MSYS2_ARG_CONV_EXCL:-}"
          while [ "$#" -gt 0 ] && [ "$1" != -- ]; do
            if [ "$1" = --foreign-at ] && [ "$#" -ge 2 ]; then
              joined+=("--foreign-at=$2")
              shift 2
            else
              joined+=("$1")
              shift
            fi
          done
          # A lone `*` already excludes everything, and means so only alone.
          [ "$kept" = '*' ] || kept="${kept:+$kept;}--foreign-at="
          MSYS2_ARG_CONV_EXCL="$kept" command "$afdata_bin" ${joined[@]+"${joined[@]}"} "$@"
          return
          ;;
      esac
      ;;
  esac
  command "$afdata_bin" "$@"
}

# Usage: _afdata_emit KIND [OPTION...] -- [POSITIONAL...]
# Callers put `--` before the positionals they forward, so a message such as
# "-5 files" reaches `emit` as a value rather than being parsed as a flag.
#
# A script that called afdata_args_raw_output writes a bare value on stdout
# itself, so every event goes to stderr and the inherited AFDATA_OUTPUT_TO is
# ignored. The state is not exported: a child script is an ordinary kit script.
_AFDATA_RAW_OUTPUT=false

_afdata_raw_output() {
  [ "$_AFDATA_RAW_OUTPUT" = true ]
}

# A non-negative whole number of seconds.
_afdata_seconds_valid() {
  [[ "$1" =~ ^[0-9]+$ ]]
}

# A process number. The target of a signal is one, or `-` and one for a whole
# group. An unset variable leaves neither, and 0 and -1 would reach this script's
# own group and every process of the user.
_afdata_pid_valid() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]]
}

_afdata_target_valid() {
  [ "$1" != -1 ] && _afdata_pid_valid "${1#-}"
}

# The name of a signal, with or without SIG. EXIT is a trap, not a signal.
_afdata_signal_valid() {
  local _afdata_internal_number
  [[ "$1" =~ ^[A-Za-z] ]] || return 1
  _afdata_internal_number="$(kill -l "$1" 2>/dev/null)" || return 1
  [ "$_afdata_internal_number" != 0 ]
}

_afdata_emit() {
  local kind="$1"
  local output_to="${AFDATA_OUTPUT_TO:-split}"
  shift
  if _afdata_raw_output; then
    output_to=stderr
  fi
  afdata_cli \
    emit "$kind" \
    --output "${AFDATA_OUTPUT:-json}" \
    --output-to "$output_to" \
    "$@"
}

# Every event helper passes the options of `afdata emit` on after its own
# arguments. More payload members are each a `--field NAME` and one typed value
# in the spelling `afdata object` uses:
#
#     afdata_log info "Copied files" --field target --text="$dir" --field files --json="$n"
#
# Join a value from a variable with `=`: one that starts with `-` is refused
# after a space, where it could be an option.
#
# Give a value its own field rather than writing it into the message: a reader
# gets it by name and type, and a `_secret` name is masked.
#
# The names are listed, because a message or a hint may begin with `--` too. The
# end-to-end test holds both lists to what `afdata emit` declares.
_afdata_is_event_option() {
  case "$1" in
    --field | --trace | --timestamp-now | --secret-name | --url-name) return 0 ;;
    --foreign-at | --max-input-bytes | --hint | --retryable) return 0 ;;
    --field=* | --trace=* | --secret-name=* | --url-name=*) return 0 ;;
    --foreign-at=* | --max-input-bytes=* | --hint=* | --retryable=*) return 0 ;;
  esac
  return 1
}

_afdata_is_value_option() {
  case "$1" in
    --text | --text-file | --text-fd | --text-env) return 0 ;;
    --json | --json-file | --json-fd | --json-env) return 0 ;;
    --text=* | --text-file=* | --text-fd=* | --text-env=*) return 0 ;;
    --json=* | --json-file=* | --json-fd=* | --json-env=*) return 0 ;;
  esac
  return 1
}

# Bash 3.2 joins the words of a slice such as "${@:3}" when IFS has no space in
# it. IFS belongs to the script that loaded this kit, so every function that
# takes a slice sets its own.

# What follows a helper's own arguments is nothing, or starts with an option.
_afdata_options_valid() {
  [ "$#" -eq 0 ] || _afdata_is_event_option "$1"
}

afdata_log() {
  local IFS=' '
  local usage="usage: afdata_log <debug|info|warn|error> <MESSAGE> [--field <NAME> <VALUE>]... [EMIT OPTION]..."
  if [ "$#" -lt 2 ] || [ -z "$2" ] || ! _afdata_options_valid "${@:3}"; then
    _afdata_function_error \
      "afdata_log requires LEVEL and a nonempty MESSAGE, then only emit options such as --field" \
      "$usage"
    return 2
  fi
  local level="$1" message="$2"
  shift 2
  case "$level" in
    debug | info | warn | error) ;;
    *)
      _afdata_function_error \
        "afdata_log LEVEL must be debug, info, warn, or error" \
        "$usage"
      return 2
      ;;
  esac
  _afdata_emit log "$@" -- "$level" "$message"
}

# Emit one progress event. How far the work is goes in fields that name what
# they count, such as `--field done_bytes --json="$n"`.
afdata_progress() {
  local IFS=' '
  if [ "$#" -lt 1 ] || [ -z "$1" ] || ! _afdata_options_valid "${@:2}"; then
    _afdata_function_error \
      "afdata_progress requires a nonempty MESSAGE, then only emit options such as --field" \
      "usage: afdata_progress <MESSAGE> [--field <NAME> <VALUE>]... [EMIT OPTION]..."
    return 2
  fi
  local message="$1"
  shift
  _afdata_emit progress "$@" -- "$message"
}

# Emit an event whose payload is one value: KIND, then a MESSAGE or one typed
# value, with the options of `afdata emit`.
_afdata_value_event() {
  local IFS=' '
  local kind="$1" name="afdata_$1" child=false under="" take
  local value=() options=()
  shift
  if _afdata_raw_output; then
    _afdata_function_error \
      "$name is not available in a raw-output script" \
      "write the bare value with printf '%s' instead"
    return 2
  fi
  # A child invoked through afdata_call participates in its parent's event
  # stream. The outermost script owns the unique terminal result, so a
  # successful child completion is diagnostic rather than terminal.
  if [ "$kind" = result ] && [ -n "${_AFDATA_BASH_CHILD:-}" ]; then
    child=true
  fi
  if [ -n "${1:-}" ] && ! _afdata_is_value_option "$1" && ! _afdata_is_event_option "$1" \
    && _afdata_options_valid "${@:2}"; then
    if [ "$child" = true ]; then
      afdata_log info "$@"
    else
      _afdata_emit "$kind" "${@:2}" -- "$1"
    fi
    return
  fi
  if [ -n "${1:-}" ] && { _afdata_is_value_option "$1" || _afdata_is_event_option "$1"; }; then
    # In a child's log the value is the member `result`, so the value goes right
    # after that name and a region of it starts below there.
    [ "$child" = false ] || under=/result
    while [ "$#" -gt 0 ]; do
      take=2
      case "$1" in
        --timestamp-now | --*=*) take=1 ;;
        --*) ;;
        *) take=1 ;;
      esac
      [ "$take" -le "$#" ] || take=1
      if _afdata_is_value_option "$1"; then
        # A second value, or an option left without its operand, is an error.
        if [ "${#value[@]}" -gt 0 ] || { [ "$take" -eq 1 ] && [ "${1#*=}" = "$1" ]; }; then
          value=()
          break
        fi
        value=("${@:1:take}")
      elif [ "$1" = --foreign-at ] && [ "$take" -eq 2 ]; then
        options+=("--foreign-at=$under$2")
      elif [ "${1#--foreign-at=}" != "$1" ]; then
        options+=("--foreign-at=$under${1#--foreign-at=}")
      else
        options+=("${@:1:take}")
      fi
      shift "$take"
    done
  fi
  if [ "${#value[@]}" -eq 0 ]; then
    _afdata_function_error \
      "$name requires a nonempty MESSAGE or one typed value such as --json JSON" \
      "usage: $name <MESSAGE | --text <TEXT> | --json <JSON> | --text-file <FILE> | --json-file <FILE> | --text-fd <N> | --json-fd <N> | --text-env <VAR> | --json-env <VAR>> [EMIT OPTION]..."
    return 2
  fi
  if [ "$child" = true ]; then
    _afdata_emit log --field result ${value[@]+"${value[@]}"} ${options[@]+"${options[@]}"} -- info "child result"
  else
    _afdata_emit "$kind" ${value[@]+"${value[@]}"} ${options[@]+"${options[@]}"}
  fi
}

# Emit one piece of the output, for a script whose output is a sequence: rows,
# pages, notifications. It goes where the result goes, and a child's data stays
# data under afdata_call, because the reader would miss it. What the reader can
# do without is afdata_progress. One afdata_result still ends the stream.
afdata_data() {
  _afdata_value_event data "$@"
}

afdata_result() {
  _afdata_value_event result "$@"
}

afdata_error() {
  local hint="" code="${1:-}" message="${2:-}"
  local valid=true
  if [ "$#" -lt 2 ] || [ -z "$code" ] || [ -z "$message" ]; then
    valid=false
  else
    shift 2
    if [ "$#" -gt 0 ] && ! _afdata_is_event_option "$1"; then
      hint="$1"
      [ -n "$hint" ] || valid=false
      shift
    fi
    _afdata_options_valid "$@" || valid=false
  fi
  if [ "$valid" = false ]; then
    _afdata_function_error \
      "afdata_error requires nonempty CODE and MESSAGE and accepts a nonempty HINT, then emit options such as --field" \
      "usage: afdata_error <CODE> <MESSAGE> [HINT] [--field <NAME> <VALUE>]... [EMIT OPTION]..."
    return 2
  fi
  if [ -n "$hint" ]; then
    _afdata_emit error --hint="$hint" "$@" -- "$code" "$message"
  else
    _afdata_emit error "$@" -- "$code" "$message"
  fi
}

_afdata_function_error() {
  local message="$1"
  local hint="$2"
  if ! _afdata_emit error --hint="$hint" --retryable=false -- cli_error "$message"; then
    :
  fi
  return 2
}

# Read an enumeration into a Bash array: afdata_into ARRAY_NAME VERB ARGS...
#
# VERB is values, keys or paths; ARGS are that verb's own arguments, and
# `--nul` is added here. Use it as a plain command, never inside `$(...)`:
#
#     afdata_into names values "$file" /name --each /items --missing-ok
#
# so afdata's exit status reaches `set -e` instead of being discarded by a
# substitution. On failure the array is left empty and afdata's status is
# returned unchanged. Records are NUL-framed, so a value holding a newline stays
# one element and an empty record stays one empty element.
#
# NUL cannot live in a shell variable, so the output goes through a temporary
# file rather than a command substitution; it is removed before returning on
# every path. No `mapfile` and no namerefs, which Bash 3.2 lacks, hence the
# validated name and `eval`. Locals carry the reserved prefix because Bash has
# dynamic scope: a plain local named like the caller's array would swallow the
# assignment.
afdata_into() {
  if [ "$#" -lt 3 ]; then
    _afdata_function_error \
      "afdata_into requires ARRAY_NAME, VERB, and the verb's arguments" \
      "usage: afdata_into <ARRAY_NAME> <values|keys|paths> <ARGS>..."
    return 2
  fi
  if ! _afdata_args_valid_var "$1"; then
    _afdata_function_error \
      "afdata_into requires a non-reserved shell variable name" \
      "usage: afdata_into <ARRAY_NAME> <values|keys|paths> <ARGS>..."
    return 2
  fi
  case "$2" in
    values | keys | paths) ;;
    *)
      _afdata_function_error \
        "afdata_into VERB must be values, keys, or paths" \
        "usage: afdata_into <ARRAY_NAME> <values|keys|paths> <ARGS>..."
      return 2
      ;;
  esac

  local _afdata_internal_array="$1"
  local _afdata_internal_verb="$2"
  local _afdata_internal_tmp _afdata_internal_status=0 _afdata_internal_item
  local IFS=' '
  shift 2
  eval "$_afdata_internal_array=()"
  _afdata_internal_tmp="$(mktemp)" || return 1
  # Keep a leading option and its argument together, including a bare --.
  case "$1" in
    -?*) set -- --nul "$@" ;;
    *) set -- "$1" --nul "${@:2}" ;;
  esac
  afdata_cli "$_afdata_internal_verb" "$@" > "$_afdata_internal_tmp" \
    || _afdata_internal_status=$?
  if [ "$_afdata_internal_status" -eq 0 ]; then
    while IFS= read -r -d '' _afdata_internal_item; do
      eval "$_afdata_internal_array+=(\"\$_afdata_internal_item\")"
    done < "$_afdata_internal_tmp"
  fi
  rm -f -- "$_afdata_internal_tmp"
  return "$_afdata_internal_status"
}

# Read a command's output into a Bash array, one element per line, or with -0
# one per NUL-terminated record: afdata_lines [-0] ARRAY_NAME COMMAND [ARG ...]
#
#     afdata_lines -0 scripts git ls-files -z -- '*.sh'
#     for script in ${scripts[@]+"${scripts[@]}"}; do ...; done
#
# No output is no elements, so ${#scripts[@]} is a count. The last line needs no
# newline, and a carriage return stays part of its line. When COMMAND fails the
# array is left empty and its status is returned, which `< <(COMMAND)` would
# have lost. Use it as a plain command, never inside `$(...)` or a pipeline.
#
# COMMAND runs in a subshell, as under afdata_try: the assignments of a shell
# function do not reach the caller, and it stops at its first failure under
# `set -e` unless this call is itself tested (`||`, `if`). Its stderr is
# untouched. For fields of a document use afdata_into.
afdata_lines() {
  local _afdata_internal_delimiter=$'\n'
  if [ "${1:-}" = "-0" ]; then
    _afdata_internal_delimiter=""
    shift
  fi
  if [ "$#" -lt 2 ] || [ -z "$2" ]; then
    _afdata_function_error \
      "afdata_lines requires ARRAY_NAME and a command" \
      "usage: afdata_lines [-0] <ARRAY_NAME> COMMAND [ARG ...]"
    return 2
  fi
  if ! _afdata_args_valid_var "$1"; then
    _afdata_function_error \
      "afdata_lines requires a non-reserved shell variable name" \
      "usage: afdata_lines [-0] <ARRAY_NAME> COMMAND [ARG ...]"
    return 2
  fi
  local _afdata_internal_array="$1"
  local _afdata_internal_tmp _afdata_internal_status _afdata_internal_item
  local _afdata_internal_errexit _afdata_internal_err_trap
  shift
  eval "$_afdata_internal_array=()"
  _afdata_internal_tmp="$(mktemp "${TMPDIR:-/tmp}/afdata-lines.XXXXXX")" || return
  _afdata_errexit_suspend
  (_afdata_errexit_resume; "$@") > "$_afdata_internal_tmp"
  _afdata_internal_status=$?
  _afdata_errexit_resume
  if [ "$_afdata_internal_status" -eq 0 ]; then
    while IFS= read -r -d "$_afdata_internal_delimiter" _afdata_internal_item \
      || [ -n "$_afdata_internal_item" ]; do
      eval "$_afdata_internal_array+=(\"\$_afdata_internal_item\")"
    done < "$_afdata_internal_tmp"
  fi
  rm -f -- "$_afdata_internal_tmp"
  return "$_afdata_internal_status"
}

# Ask a question of a text or a document, for `if` and `while`:
# afdata_test VERB FILE [ARG ...], with the verbs and arguments of `afdata test`.
#
#     if afdata_test has "$config" /server/port; then ...
#     if afdata_test contains - --not --text="$name" <<<"$listing"; then ...
#
# Returns 0 for yes and 1 for no. Bash would take every other status for a no as
# well, so a question that could not be judged - a missing file, a malformed
# document, no afdata to ask - ends the shell with that status instead, and its
# error is already on stderr. (Without an afdata there is only Bash's own message:
# nothing could write an event.) `!` and --not negate alike. Call it in
# the script's own shell: on the right of a pipe, or inside `(...)` or `$(...)`,
# only that subshell would end.
afdata_test() {
  local _afdata_internal_status=0
  _afdata_predicate test "$@" || _afdata_internal_status=$?
  [ "$_afdata_internal_status" -le 1 ] || exit "$_afdata_internal_status"
  return "$_afdata_internal_status"
}

# Ask any program that answers as afdata test does, 0 for yes, 1 for no and more
# for neither, such as grep, cmp, diff and `git diff --quiet`:
# afdata_ask COMMAND [ARG ...].
#
#     if afdata_ask grep -Eq "$pattern" "$file"; then ...
#     if ! afdata_ask git diff --cached --quiet; then ...
#
# Returns 0 or 1. On any other status, such as that of grep for a file that is
# not there, the shell ends with it and a child_process_failed error. So `!` is safe
# here, and is the only way to negate a program without a --not. Call it as
# afdata_test is called, and not with a shell function, in which Bash would
# ignore `set -e`.
afdata_ask() {
  if [ "$#" -eq 0 ]; then
    _afdata_function_error \
      "afdata_ask requires a command" \
      "usage: afdata_ask COMMAND [ARG ...]"
    exit 2
  fi
  local _afdata_internal_status=0
  "$@" || _afdata_internal_status=$?
  if [ "$_afdata_internal_status" -gt 1 ]; then
    afdata_error child_process_failed \
      "${1##*/} gave no answer: exit code $_afdata_internal_status" \
      "only 0 is a yes and only 1 a no; inspect the child output above" \
      --field command_name --text="${1##*/}" \
      --field exit_code --json="$_afdata_internal_status" || :
    exit "$_afdata_internal_status"
  fi
  return "$_afdata_internal_status"
}

# Require what afdata_test asks: afdata_assert VERB FILE [ARG ...]. Unless it
# holds, the shell ends with the status of `afdata assert`, which has reported
# why. That works where `set -e` does not: in a function called by `if`, `&&` or
# `||`, Bash ignores a failing command, and this one still ends the script.
afdata_assert() {
  local _afdata_internal_status=0
  _afdata_predicate assert "$@" || _afdata_internal_status=$?
  [ "$_afdata_internal_status" -eq 0 ] || exit "$_afdata_internal_status"
}

_afdata_predicate() {
  local role="$1"
  shift
  if [ "$#" -lt 2 ]; then
    _afdata_function_error \
      "afdata_$role requires VERB and FILE" \
      "usage: afdata_$role <contains|has-line|has|equals> <FILE> [ARG ...]"
    return 2
  fi
  afdata_cli "$role" "$@"
}

# Create a temporary file (or directory with -d) under $TMPDIR, store its path
# in the variable named VAR, and remove it when the shell exits.
#
# $TMPDIR may be any directory, such as one on the volume a finished file is
# renamed into. The path goes through `file guard --under $TMPDIR` before anything
# trusts it, and the cleanup holds it to that same directory, so the cleanup can
# never be the first place that discovers a refusal.
#
# Cleanup is chained onto any EXIT trap the caller already set: the existing
# command runs first, then the registered paths are removed. A caller that
# replaces the EXIT trap afterwards drops the cleanup; the next afdata_mktemp
# call re-attaches it.
#
# Every shell removes what it created and nothing else: a subshell `(...)` has
# paths of its own, removed when it ends, and leaves its caller's alone. Do not
# call this inside `$(...)`, whose end removes the path it would hand over.
# Bash 3.2 may leave a subshell's paths behind: it runs no EXIT trap for a
# function in the background or in a pipe, and see _afdata_attach_tmp_trap.
_AFDATA_TMP_PATHS=()
_AFDATA_TMP_LEVEL="$BASH_SUBSHELL"

_afdata_cleanup_tmp() {
  local _afdata_internal_path
  # `${arr[@]+...}` keeps an empty array valid under `set -u` on Bash 3.2.
  for _afdata_internal_path in ${_AFDATA_TMP_PATHS[@]+"${_AFDATA_TMP_PATHS[@]}"}; do
    afdata_cli file remove --under="${_afdata_internal_path%/*}" -- "$_afdata_internal_path" >/dev/null 2>&1 || :
  done
  _AFDATA_TMP_PATHS=()
}

afdata_mktemp() {
  local _afdata_internal_dir=false
  if [ "${1:-}" = "-d" ]; then
    _afdata_internal_dir=true
    shift
  fi
  if [ "$#" -ne 1 ]; then
    _afdata_function_error \
      "afdata_mktemp requires VAR" \
      "usage: afdata_mktemp [-d] <VAR>"
    return 2
  fi
  if ! _afdata_args_valid_var "$1"; then
    _afdata_function_error \
      "afdata_mktemp requires a non-reserved shell variable name" \
      "usage: afdata_mktemp [-d] <VAR>"
    return 2
  fi
  local _afdata_internal_var="$1" _afdata_internal_path
  local _afdata_internal_refusal _afdata_internal_status=0
  local _afdata_internal_root="${TMPDIR:-/tmp}"
  # A relative path would name something else once the script changes directory.
  case "$_afdata_internal_root" in
    /* | [A-Za-z]:[/\\]*) ;;
    *) _afdata_internal_root="$PWD/$_afdata_internal_root" ;;
  esac
  if [ "$_afdata_internal_dir" = true ]; then
    _afdata_internal_path="$(mktemp -d "$_afdata_internal_root/afdata.XXXXXX")" || return
  else
    _afdata_internal_path="$(mktemp "$_afdata_internal_root/afdata.XXXXXX")" || return
  fi
  _afdata_internal_refusal="$(
    afdata_cli file guard --under="${_afdata_internal_path%/*}" -- "$_afdata_internal_path" 2>&1 >/dev/null
  )" || _afdata_internal_status=$?
  if [ "$_afdata_internal_status" -ne 0 ]; then
    # mktemp created it a moment ago, so deleting it directly is not the
    # removal of an unchecked path that `file remove` exists to prevent.
    rm -rf -- "$_afdata_internal_path"
    printf '%s\n' "$_afdata_internal_refusal" >&2
    return "$_afdata_internal_status"
  fi
  if [ "$BASH_SUBSHELL" != "$_AFDATA_TMP_LEVEL" ]; then
    _AFDATA_TMP_PATHS=()
    _AFDATA_TMP_LEVEL="$BASH_SUBSHELL"
    _AFDATA_TMP_PATHS+=("$_afdata_internal_path")
    _afdata_attach_tmp_trap inherited
  else
    _AFDATA_TMP_PATHS+=("$_afdata_internal_path")
    _afdata_attach_tmp_trap
  fi
  printf -v "$_afdata_internal_var" '%s' "$_afdata_internal_path"
}

# Make sure the current EXIT trap runs _afdata_cleanup_tmp, keeping whatever
# command the caller already installed. With `inherited`, this is the first path
# of a subshell, where `trap -p` can print the trap of the shell that forked it.
# That one is not armed here, and arming it would delete what its owner still
# uses.
_afdata_attach_tmp_trap() {
  local _afdata_internal_current
  if [ "${1:-}" = inherited ]; then
    # Bash 4+ stops printing it at the first attempt to set any trap, even one
    # refused for its signal name.
    trap - _AFDATA_NO_SUCH_SIGNAL 2>/dev/null || :
    _afdata_internal_current="$(trap -p EXIT)"
    case "$_afdata_internal_current" in
      *_afdata_cleanup_tmp*) _afdata_internal_current="" ;;
      ?*)
        # Bash 3.2 does not say whose this is. A file left behind is better than
        # running the cleanup of another shell.
        [ "${BASH_VERSINFO[0]}" -ge 4 ] || return 0
        ;;
    esac
  else
    _afdata_internal_current="$(trap -p EXIT)"
  fi
  case "$_afdata_internal_current" in
    *_afdata_cleanup_tmp*) return 0 ;;
  esac
  if [ -z "$_afdata_internal_current" ]; then
    trap '_afdata_cleanup_tmp' EXIT
    return 0
  fi
  # `trap -p` prints `trap -- 'COMMAND' EXIT` already shell-quoted; re-reading
  # it as an array yields COMMAND as element 2.
  local -a _afdata_internal_words
  eval "_afdata_internal_words=($_afdata_internal_current)"
  trap "${_afdata_internal_words[2]}"'
_afdata_cleanup_tmp' EXIT
}

# Bash ignores errexit in all of a command it tests, so `if "$@"` would let a
# shell function carry on past its own failures and end well. A runner that needs
# the status turns errexit off here, runs COMMAND in a subshell that turns it
# on again, and takes `$?`. Both halves work on the caller's locals
# _afdata_internal_errexit and _afdata_internal_err_trap.
_afdata_errexit_suspend() {
  _afdata_internal_errexit=false
  case "$-" in *e*) _afdata_internal_errexit=true ;; esac
  # Under errtrace an ERR trap would fire for the status being taken.
  _afdata_internal_err_trap="$(trap -p ERR)"
  trap - ERR
  set +e
}

_afdata_errexit_resume() {
  if [ -n "$_afdata_internal_err_trap" ]; then
    eval "$_afdata_internal_err_trap"
  fi
  if [ "$_afdata_internal_errexit" = true ]; then
    set -e
  fi
}

# Run COMMAND with stdout in the variable named OUT_VAR, stderr in ERR_VAR (the
# literal &1 merges it into OUT_VAR, the convention afdata_spawn uses) and its
# exit status in STATUS_VAR, and return 0 whatever the command did, so
# `set -e` never fires on the captured failure and the caller asserts on the
# values instead:
#
#     afdata_try out err status some-command --flag
#     [ "$status" -eq 3 ] || fail "..."
#     afdata_try out '&1' status some-command --flag
#
# The three names must differ. COMMAND runs in a subshell, so a shell function
# stops at its first failure under `set -e`, and its variable assignments do not
# reach the caller. Returns 2 on a usage error.
afdata_try() {
  if [ "$#" -lt 4 ] || [ -z "$4" ]; then
    _afdata_function_error \
      "afdata_try requires OUT_VAR, ERR_VAR, STATUS_VAR and a command" \
      "usage: afdata_try <OUT_VAR> <ERR_VAR|&1> <STATUS_VAR> COMMAND [ARG ...]"
    return 2
  fi
  if ! _afdata_args_valid_var "$1" || ! _afdata_args_valid_var "$3" \
    || { [ "$2" != "&1" ] && ! _afdata_args_valid_var "$2"; } \
    || [ "$1" = "$3" ] || [ "$1" = "$2" ] || [ "$2" = "$3" ]; then
    _afdata_function_error \
      "afdata_try requires distinct, valid output variable names" \
      "usage: afdata_try <OUT_VAR> <ERR_VAR|&1> <STATUS_VAR> COMMAND [ARG ...]"
    return 2
  fi
  local _afdata_internal_out_var="$1" _afdata_internal_err_var="$2"
  local _afdata_internal_status_var="$3"
  local _afdata_internal_out _afdata_internal_err="" _afdata_internal_status
  local _afdata_internal_errfile="" _afdata_internal_errexit _afdata_internal_err_trap
  shift 3
  if [ "$_afdata_internal_err_var" = "&1" ]; then
    _afdata_errexit_suspend
    _afdata_internal_out="$(_afdata_errexit_resume; "$@" 2>&1)"
    _afdata_internal_status=$?
    _afdata_errexit_resume
  else
    # Stderr goes through a file so stdout and stderr are two captures.
    _afdata_internal_errfile="$(mktemp "${TMPDIR:-/tmp}/afdata-try.XXXXXX")" || return $?
    _afdata_errexit_suspend
    _afdata_internal_out="$(_afdata_errexit_resume; "$@" 2>"$_afdata_internal_errfile")"
    _afdata_internal_status=$?
    _afdata_errexit_resume
    _afdata_internal_err="$(cat "$_afdata_internal_errfile")" || {
      _afdata_internal_status=$?
      rm -f "$_afdata_internal_errfile"
      return "$_afdata_internal_status"
    }
    rm -f "$_afdata_internal_errfile" || return $?
  fi
  printf -v "$_afdata_internal_out_var" '%s' "$_afdata_internal_out"
  if [ "$_afdata_internal_err_var" != "&1" ]; then
    printf -v "$_afdata_internal_err_var" '%s' "$_afdata_internal_err"
  fi
  printf -v "$_afdata_internal_status_var" '%s' "$_afdata_internal_status"
  return 0
}

# Invoke another executable that uses this Bash kit while keeping terminal
# ownership in the current script. The child keeps its live data, progress, logs
# and errors; only its successful afdata_result becomes an info log, whose
# `result` field holds the value a --json result carried. The child also takes
# this script's output format and destination. A script started any other way
# writes as if it were run on its own. Use afdata_run instead for raw programs or
# children that do not load this library.
afdata_call() {
  if [ "${1:-}" = "--" ]; then
    shift
  fi
  if [ -z "${1:-}" ]; then
    _afdata_function_error \
      "afdata_call requires a command" \
      "usage: afdata_call [--] <AFDATA_BASH_COMMAND> [ARG ...]"
    return 2
  fi
  AFDATA_OUTPUT="${AFDATA_OUTPUT:-json}" AFDATA_OUTPUT_TO="${AFDATA_OUTPUT_TO:-split}" \
    _AFDATA_BASH_CHILD=1 "$@"
}

# Run a child process in passthrough mode by default. --quiet buffers combined
# output, discards it on success, and replays it on stderr on failure. Only the
# wrapper's start/completion messages are AFDATA log events; a failure is a
# terminal child_process_failed error. Arguments are intentionally not logged
# because they may contain secrets. The command runs in a subshell, as it does in
# afdata_try and afdata_timeout.
afdata_run() {
  local _afdata_internal_quiet=false
  if [ "${1:-}" = "--quiet" ]; then
    _afdata_internal_quiet=true
    shift
  fi
  if [ "${1:-}" = "--" ]; then
    shift
  fi
  if [ -z "${1:-}" ]; then
    _afdata_function_error \
      "afdata_run requires a command" \
      "usage: afdata_run [--quiet] [--] <COMMAND> [ARG ...]"
    return 2
  fi

  local _afdata_internal_command_name="${1##*/}"
  local _afdata_internal_child_status _afdata_internal_output=""
  local _afdata_internal_errexit _afdata_internal_err_trap
  local _afdata_internal_named=(--field command_name --text="$_afdata_internal_command_name")
  afdata_log info "Running ${_afdata_internal_command_name}" "${_afdata_internal_named[@]}"

  _afdata_errexit_suspend
  if [ "$_afdata_internal_quiet" = true ]; then
    # Buffer the child's combined output in memory rather than a temp file, so
    # an interrupted or signalled script leaves nothing to clean up and no
    # caller trap is touched.
    _afdata_internal_output="$(_afdata_errexit_resume; "$@" 2>&1)"
  else
    (_afdata_errexit_resume; "$@")
  fi
  _afdata_internal_child_status=$?
  _afdata_errexit_resume

  if [ "$_afdata_internal_child_status" -eq 0 ]; then
    afdata_log info "${_afdata_internal_command_name} completed" "${_afdata_internal_named[@]}"
    return 0
  fi
  if [ -n "$_afdata_internal_output" ]; then
    printf '%s\n' "$_afdata_internal_output" >&2
  fi
  afdata_error child_process_failed \
    "${_afdata_internal_command_name} failed with exit code ${_afdata_internal_child_status}" \
    "inspect the child output above" "${_afdata_internal_named[@]}" \
    --field exit_code --json="$_afdata_internal_child_status" || :
  return "$_afdata_internal_child_status"
}

# Background process lifecycle. Deadlines count `sleep 0.1` ticks instead of
# reading a clock: bash 3.2 has no sub-second clock, so a deadline can arrive
# late but never early.

# A forked background child holds the caller's EXIT trap until it execs. If a
# signal stops it in that window (a spawn followed at once by a stop, on a slow
# machine), the shell runs the caller's cleanup in the child and deletes what
# the caller still needs. The trap is therefore cleared around the fork and put
# back, so the child never has one. Callers use the two halves as a pair.
_afdata_exit_trap_suspend() {
  _AFDATA_SUSPENDED_EXIT_TRAP=""
  # In a subshell the caller's EXIT trap is not armed, yet `trap -p` can still
  # print it, and putting it back would arm it there. The shell running this
  # code is the main one only when its pid is $$: BASHPID says so on Bash 4+,
  # and on Bash 3.2 the parent of an exec'd child is the shell evaluating the
  # substitution.
  local _afdata_internal_self="${BASHPID:-}"
  if [ -z "$_afdata_internal_self" ]; then
    _afdata_internal_self="$(exec sh -c 'echo "$PPID"')"
  fi
  if [ "$_afdata_internal_self" = "$$" ]; then
    _AFDATA_SUSPENDED_EXIT_TRAP="$(trap -p EXIT)"
    trap - EXIT
  fi
}

_afdata_exit_trap_resume() {
  if [ -n "$_AFDATA_SUSPENDED_EXIT_TRAP" ]; then
    eval "$_AFDATA_SUSPENDED_EXIT_TRAP"
  fi
  _AFDATA_SUSPENDED_EXIT_TRAP=""
}

# Start COMMAND detached from stdin, with stdout to OUT and stderr to ERR
# (the literal &1 merges it into OUT), in its own process group so a signal can
# reach its descendants. The pid is returned in AFDATA_SPAWN_PID. The caller's
# monitor-mode (`set -m`) state is restored before returning.
afdata_spawn() {
  if [ "$#" -lt 3 ] || [ -z "$3" ]; then
    _afdata_function_error \
      "afdata_spawn requires OUT, ERR and a command" \
      "usage: afdata_spawn OUT ERR COMMAND [ARG ...]"
    return 2
  fi
  local _afdata_internal_out="$1" _afdata_internal_err="$2"
  local _afdata_internal_monitor=false
  shift 2
  case "$-" in *m*) _afdata_internal_monitor=true ;; esac
  set -m
  _afdata_exit_trap_suspend
  if [ "$_afdata_internal_err" = "&1" ]; then
    "$@" </dev/null >"$_afdata_internal_out" 2>&1 &
  else
    "$@" </dev/null >"$_afdata_internal_out" 2>"$_afdata_internal_err" &
  fi
  _afdata_exit_trap_resume
  # Read by the caller.
  # shellcheck disable=SC2034
  AFDATA_SPAWN_PID=$!
  if [ "$_afdata_internal_monitor" = false ]; then
    set +m
  fi
  return 0
}

# Print the first complete line OUT receives. Returns 1 when SECONDS pass
# first, and 3 when PID exits first without having written a complete line (a
# partial line is not printed). SECONDS is a whole number.
afdata_wait_line() {
  if [ "$#" -ne 3 ]; then
    _afdata_function_error \
      "afdata_wait_line requires OUT, PID and SECONDS" \
      "usage: afdata_wait_line OUT PID SECONDS"
    return 2
  fi
  if ! _afdata_pid_valid "$2"; then
    _afdata_function_error \
      "afdata_wait_line PID must be a process number, got: $2" \
      "usage: afdata_wait_line OUT PID SECONDS"
    return 2
  fi
  if ! _afdata_seconds_valid "$3"; then
    _afdata_function_error \
      "afdata_wait_line SECONDS must be a non-negative whole number, got: $3" \
      "usage: afdata_wait_line OUT PID SECONDS"
    return 2
  fi
  local _afdata_internal_out="$1" _afdata_internal_pid="$2"
  local _afdata_internal_ticks=$((10#$3 * 10)) _afdata_internal_lines
  while :; do
    # OUT may not exist yet: the child opens it after the fork.
    _afdata_internal_lines=$(wc -l 2>/dev/null <"$_afdata_internal_out") || _afdata_internal_lines=0
    if [ $((_afdata_internal_lines + 0)) -gt 0 ]; then break; fi
    if ! kill -0 "$_afdata_internal_pid" 2>/dev/null; then break; fi
    if [ "$_afdata_internal_ticks" -le 0 ]; then return 1; fi
    sleep 0.1
    _afdata_internal_ticks=$((_afdata_internal_ticks - 1))
  done
  # The process may have written its line just before exiting.
  _afdata_internal_lines=$(wc -l 2>/dev/null <"$_afdata_internal_out") || _afdata_internal_lines=0
  if [ $((_afdata_internal_lines + 0)) -le 0 ]; then return 3; fi
  head -n 1 "$_afdata_internal_out"
}

# Whether TARGET, a pid or -pid for its whole process group, still runs. `kill
# -0` also finds processes that have exited and wait to be reaped, and the first
# process of a container may never reap the orphans of a group. Where /proc says
# so, those do not count.
_afdata_target_runs() {
  kill -0 -- "$1" 2>/dev/null || return 1
  [[ "$1" == -* ]] && [ -r "/proc/$$/stat" ] || return 0
  local _afdata_internal_file _afdata_internal_stat
  local _afdata_internal_state _afdata_internal_parent _afdata_internal_group _afdata_internal_rest
  for _afdata_internal_file in /proc/[0-9]*/stat; do
    _afdata_internal_stat=""
    # A process may exit between the listing and the read.
    { IFS= read -r -d "" _afdata_internal_stat <"$_afdata_internal_file" || :; } 2>/dev/null
    # PID (NAME) STATE PARENT GROUP ..., where NAME may hold anything.
    IFS=" " read -r _afdata_internal_state _afdata_internal_parent _afdata_internal_group \
      _afdata_internal_rest <<<"${_afdata_internal_stat##*) }"
    if [ "$_afdata_internal_group" = "${1#-}" ] && [[ "$_afdata_internal_state" != [ZX] ]]; then
      return 0
    fi
  done
  return 1
}

# Send SIGNAL (a name such as TERM) to TARGET, a pid or -pid for its whole
# process group, wait up to SECONDS (default 10) for all of TARGET to exit, then
# escalate to KILL with a warn log. A group outlives its first process while a
# descendant runs. Always reaps the child; returns 0 once TARGET is gone.
afdata_stop() {
  if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
    _afdata_function_error \
      "afdata_stop requires SIGNAL and TARGET" \
      "usage: afdata_stop SIGNAL TARGET [SECONDS]"
    return 2
  fi
  if ! _afdata_signal_valid "$1"; then
    _afdata_function_error \
      "afdata_stop SIGNAL must be the name of a signal, got: $1" \
      "name one, for example TERM or INT"
    return 2
  fi
  if ! _afdata_target_valid "$2"; then
    _afdata_function_error \
      "afdata_stop TARGET must be a process number, or - and one for its group, got: $2" \
      "usage: afdata_stop SIGNAL TARGET [SECONDS]"
    return 2
  fi
  if ! _afdata_seconds_valid "${3:-10}"; then
    _afdata_function_error \
      "afdata_stop SECONDS must be a non-negative whole number, got: $3" \
      "usage: afdata_stop SIGNAL TARGET [SECONDS]"
    return 2
  fi
  local _afdata_internal_signal="$1" _afdata_internal_target="$2"
  local _afdata_internal_ticks=$((10#${3:-10} * 10))
  local _afdata_internal_pid="${_afdata_internal_target#-}"
  local _afdata_internal_escalated=false
  # A signalled job started under `set -m` makes an interactive-style shell
  # print "Terminated: 15" when it is reaped; that notice is noise here.
  # KILL cannot be refused, so a second is ample for it to take effect.
  {
    if _afdata_target_runs "$_afdata_internal_target"; then
      kill "-$_afdata_internal_signal" -- "$_afdata_internal_target" 2>/dev/null || :
      while _afdata_target_runs "$_afdata_internal_target"; do
        if [ "$_afdata_internal_ticks" -le 0 ]; then
          [ "$_afdata_internal_escalated" = false ] || break
          _afdata_internal_escalated=true
          _afdata_internal_ticks=10
          kill -KILL -- "$_afdata_internal_target" 2>/dev/null || :
        fi
        sleep 0.1
        _afdata_internal_ticks=$((_afdata_internal_ticks - 1))
      done
    fi
    wait "$_afdata_internal_pid" || :
  } 2>/dev/null
  if [ "$_afdata_internal_escalated" = true ]; then
    local _afdata_internal_what=Process
    [ "$_afdata_internal_target" = "$_afdata_internal_pid" ] || _afdata_internal_what="Process group"
    afdata_log warn "$_afdata_internal_what ${_afdata_internal_pid} ignored ${_afdata_internal_signal}; sent KILL" \
      --field pid --json="$_afdata_internal_pid" --field signal --text="$_afdata_internal_signal"
  fi
  ! _afdata_target_runs "$_afdata_internal_target"
}

# Run COMMAND with the caller's stdin and redirections, in its own process
# group. When SECONDS pass first, stops the whole group with afdata_stop TERM
# (KILL after 5 seconds) and returns 124 (the coreutils convention), so a
# child the command started (a `sleep` in a script, a helper process) cannot
# outlive the deadline or keep a `$(...)` pipe open. Otherwise returns the
# command's own status.
#
# COMMAND runs in a subshell, so a function's variable assignments do not
# reach the caller. SECONDS of 0 sets no deadline and leaves COMMAND in the
# caller's process group. The wait loop uses `command sleep`, so a caller that
# defines a `sleep` function still gets a wall-clock deadline. On timeout a
# warn log names the command. A command that reads the terminal is
# stopped (background process group) until the deadline.
afdata_timeout() {
  if [ "$#" -lt 2 ] || [ -z "$2" ]; then
    _afdata_function_error \
      "afdata_timeout requires SECONDS and a command" \
      "usage: afdata_timeout SECONDS COMMAND [ARG ...]"
    return 2
  fi
  if ! _afdata_seconds_valid "$1"; then
    _afdata_function_error \
      "afdata_timeout SECONDS must be a non-negative whole number, got: $1" \
      "usage: afdata_timeout SECONDS COMMAND [ARG ...]"
    return 2
  fi
  local _afdata_internal_seconds="$1"
  local _afdata_internal_monitor=false
  shift
  if [[ "$_afdata_internal_seconds" =~ ^0+$ ]]; then
    (
      trap - EXIT
      "$@"
    )
    return $?
  fi
  local _afdata_internal_ticks=$((10#$_afdata_internal_seconds * 10)) _afdata_internal_pid
  case "$-" in *m*) _afdata_internal_monitor=true ;; esac
  # Job control gives the background command its own process group, whose id
  # is its pid; `setsid` is not available on macOS.
  set -m
  _afdata_exit_trap_suspend
  "$@" <&0 &
  _afdata_exit_trap_resume
  _afdata_internal_pid=$!
  if [ "$_afdata_internal_monitor" = false ]; then
    set +m
  fi
  while kill -0 "$_afdata_internal_pid" 2>/dev/null; do
    if [ "$_afdata_internal_ticks" -le 0 ]; then
      afdata_log warn "${1##*/} timed out after ${_afdata_internal_seconds}s" \
        --field command_name --text="${1##*/}" \
        --field timeout_s --json="$((10#$_afdata_internal_seconds))"
      afdata_stop TERM "-$_afdata_internal_pid" 5 || :
      return 124
    fi
    command sleep 0.1
    _afdata_internal_ticks=$((_afdata_internal_ticks - 1))
  done
  if wait "$_afdata_internal_pid"; then return 0; else return $?; fi
}

afdata_args_begin() {
  if [ "$#" -ne 1 ]; then
    _afdata_function_error \
      "afdata_args_begin requires a usage line" \
      "usage: afdata_args_begin <USAGE>"
    return 2
  fi

  AFDATA_ARGS_USAGE="$1"
  AFDATA_OUTPUT="${AFDATA_OUTPUT:-json}"
  AFDATA_OUTPUT_TO="${AFDATA_OUTPUT_TO:-split}"
  # What the user set is for the outermost script alone. A called script leaves
  # both in the environment, where only its own process takes them.
  [ -n "${_AFDATA_BASH_CHILD:-}" ] || export -n AFDATA_OUTPUT AFDATA_OUTPUT_TO
  _AFDATA_RAW_OUTPUT=false
  case "$AFDATA_OUTPUT" in
    json | yaml | plain) ;;
    *)
      AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split _afdata_function_error \
        "invalid AFDATA_OUTPUT environment variable: expected json, yaml, or plain" \
        "$AFDATA_ARGS_USAGE"
      return 2
      ;;
  esac
  case "$AFDATA_OUTPUT_TO" in
    split | stdout | stderr) ;;
    *)
      AFDATA_OUTPUT=json AFDATA_OUTPUT_TO=split _afdata_function_error \
        "invalid AFDATA_OUTPUT_TO environment variable: expected split, stdout, or stderr" \
        "$AFDATA_ARGS_USAGE"
      return 2
      ;;
  esac
  _AFDATA_ARGS_PHASE=declaring
  _AFDATA_ARGS_OPTION_VARS=()
  _AFDATA_ARGS_OPTION_FLAGS=()
  _AFDATA_ARGS_OPTION_VALUE_NAMES=()
  _AFDATA_ARGS_OPTION_DESCRIPTIONS=()
  _AFDATA_ARGS_OPTION_DEFAULTS=()
  _AFDATA_ARGS_OPTION_TYPES=()
  _AFDATA_ARGS_OPTION_CHOICES=()
  _AFDATA_ARGS_OPTION_ARITIES=()
  _AFDATA_ARGS_OPTION_REQUIRED=()
  _AFDATA_ARGS_FLAG_VARS=()
  _AFDATA_ARGS_FLAG_FLAGS=()
  _AFDATA_ARGS_FLAG_DESCRIPTIONS=()
  _AFDATA_ARGS_POSITIONAL_VARS=()
  _AFDATA_ARGS_POSITIONAL_NAMES=()
  _AFDATA_ARGS_POSITIONAL_DESCRIPTIONS=()
  _AFDATA_ARGS_POSITIONAL_MODES=()
  _AFDATA_ARGS_POSITIONAL_TYPES=()
  _AFDATA_ARGS_REST_NAME=""
  _AFDATA_ARGS_REST_DESCRIPTION=""
  _AFDATA_ARGS_REST_REQUIRED=false
  _AFDATA_ARGS_NONEMPTY=" "
  _AFDATA_ARGS_REGISTRY=""
  _AFDATA_ARGS_REGISTRY_DEFAULTS=()
  AFDATA_ARGS_REST=()
  AFDATA_ARGS_ACTION=""
  AFDATA_ARGS_ORDER=()
}

# Take the whole interface from FILE, a cli-spec-v2 registry, in place of
# afdata_args_begin and declarations. It is for a script with subcommands, or
# with arguments that only some calls may combine.
#
# afdata_args_parse then sets AFDATA_ARGS_ACTION to the action the command line
# selected, and one variable for each argument of its command, named by the
# argument's id: `true` or `false` for a flag, an array for a repeatable
# argument, and otherwise a string, empty when it was not given and has no
# default. A sourced operand holds the value itself. AFDATA_ARGS_ORDER lists the
# id of each argument typed, in order.
afdata_args_registry() {
  if [ "$#" -ne 1 ] || [ -z "$1" ] || [ "$1" = - ]; then
    _afdata_function_error \
      "afdata_args_registry requires a registry file" \
      "usage: afdata_args_registry <FILE>; a script's stdin belongs to its arguments"
    return 2
  fi
  local _afdata_internal_output="${AFDATA_OUTPUT:-}"
  local _afdata_internal_output_to="${AFDATA_OUTPUT_TO:-}"
  afdata_args_begin "${0##*/} --help" || return
  _AFDATA_ARGS_PHASE=registry
  _AFDATA_ARGS_REGISTRY="$1"
  # What the caller chose outranks the registry's default, as it does a
  # declared script's.
  if [ -n "$_afdata_internal_output" ]; then
    _AFDATA_ARGS_REGISTRY_DEFAULTS=(--default-output "$_afdata_internal_output")
  fi
  if [ -n "$_afdata_internal_output_to" ]; then
    _AFDATA_ARGS_REGISTRY_DEFAULTS[${#_AFDATA_ARGS_REGISTRY_DEFAULTS[@]}]=--default-output-to
    _AFDATA_ARGS_REGISTRY_DEFAULTS[${#_AFDATA_ARGS_REGISTRY_DEFAULTS[@]}]="$_afdata_internal_output_to"
  fi
}

# Refuse FUNCTION where a registry file already declares every argument.
_afdata_args_declaring() {
  [ "${_AFDATA_ARGS_PHASE:-}" = registry ] || return 0
  _afdata_function_error "$1 cannot add to a registry file" \
    "declare it in the registry, or use afdata_args_begin and no registry"
}

# Declare that the script's stdout is a bare value it writes itself. Call it
# between afdata_args_begin and afdata_args_parse.
afdata_args_raw_output() {
  if [ "$#" -ne 0 ]; then
    _afdata_function_error \
      "afdata_args_raw_output takes no arguments" \
      "usage: afdata_args_raw_output"
    return 2
  fi
  if [ "${_AFDATA_ARGS_PHASE:-}" != declaring ]; then
    _afdata_function_error \
      "afdata_args_raw_output must be called between afdata_args_begin and afdata_args_parse" \
      "usage: afdata_args_begin ...; afdata_args_raw_output; afdata_args_parse \"\$@\""
    return 2
  fi
  _AFDATA_RAW_OUTPUT=true
  AFDATA_OUTPUT_TO=stderr
}

_afdata_args_valid_var() {
  [[ "$1" =~ ^[a-zA-Z_][a-zA-Z0-9_]*$ ]] \
    && [[ "$1" != _afdata_* ]] \
    && [[ "$1" != _AFDATA_* ]] \
    && [[ "$1" != AFDATA_* ]]
}

_afdata_args_valid_flag() {
  [[ "$1" =~ ^--[a-z][a-z0-9]*(-[a-z0-9]+)*$ ]]
}

_afdata_args_flag_in_use() {
  local candidate="$1"
  local index
  case "$candidate" in
    --help|--docs|--output|--output-to) return 0 ;;
  esac
  for ((index = 0; index < ${#_AFDATA_ARGS_OPTION_FLAGS[@]}; index++)); do
    [ "${_AFDATA_ARGS_OPTION_FLAGS[index]}" = "$candidate" ] && return 0
  done
  for ((index = 0; index < ${#_AFDATA_ARGS_FLAG_FLAGS[@]}; index++)); do
    [ "${_AFDATA_ARGS_FLAG_FLAGS[index]}" = "$candidate" ] && return 0
  done
  return 1
}

_afdata_args_var_in_use() {
  local candidate="$1"
  local index
  for ((index = 0; index < ${#_AFDATA_ARGS_OPTION_VARS[@]}; index++)); do
    [ "${_AFDATA_ARGS_OPTION_VARS[index]}" = "$candidate" ] && return 0
  done
  for ((index = 0; index < ${#_AFDATA_ARGS_FLAG_VARS[@]}; index++)); do
    [ "${_AFDATA_ARGS_FLAG_VARS[index]}" = "$candidate" ] && return 0
  done
  for ((index = 0; index < ${#_AFDATA_ARGS_POSITIONAL_VARS[@]}; index++)); do
    [ "${_AFDATA_ARGS_POSITIONAL_VARS[index]}" = "$candidate" ] && return 0
  done
  return 1
}

# One option with one value. An empty DEFAULT means none.
afdata_args_option() {
  _afdata_args_single afdata_args_option string "$@"
}

# A value that is a whole number, or any number: an option as afdata_args_option
# declares it, or, when a NAME stands in place of the --flag, a positional as
# afdata_args_positional does. A name that declares a number, such as
# --timeout-ms, needs one of these.
afdata_args_integer() {
  _afdata_args_single afdata_args_integer integer "$@"
}

afdata_args_number() {
  _afdata_args_single afdata_args_number number "$@"
}

# FUNCTION TYPE, then the arguments FUNCTION was called with.
_afdata_args_single() {
  local _afdata_internal_function="$1" _afdata_internal_type="$2"
  shift 2
  if [ "$_afdata_internal_type" != string ] && _afdata_args_names_positional "$@"; then
    _afdata_args_declare_positional "$_afdata_internal_function" \
      "{\"kind\":\"$_afdata_internal_type\"}" "$@"
    return
  fi
  if [ "$#" -lt 4 ] || [ "$#" -gt 5 ]; then
    _afdata_function_error \
      "$_afdata_internal_function requires VARIABLE, FLAG, VALUE_NAME, DESCRIPTION, and an optional DEFAULT" \
      "usage: $_afdata_internal_function <VARIABLE> <--long-flag> <VALUE_NAME> <DESCRIPTION> [DEFAULT]"
    return 2
  fi
  if [ -n "${5-}" ] && ! _afdata_args_literal_valid "$_afdata_internal_type" "$5"; then
    _afdata_function_error "the default of '$2' is not a JSON $_afdata_internal_type" \
      "write it as JSON does, for example 5, or pass an empty DEFAULT for none"
    return 2
  fi
  _afdata_args_declare_option "$_afdata_internal_type" single "$1" "$2" "$3" "$4" "${5-}" "" || return
  printf -v "$1" '%s' "${5-}"
}

# Whether a typed declaration, VARIABLE and what follows, is of a positional:
# what stands in the place of the flag is a name.
_afdata_args_names_positional() {
  case "${2-}" in "" | -*) return 1 ;; esac
}

# Whether TEXT, written bare into the registry, is a JSON value of TYPE.
_afdata_args_literal_valid() {
  case "$1" in
    integer) [[ "$2" =~ ^-?(0|[1-9][0-9]*)$ ]] ;;
    number) [[ "$2" =~ ^-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][-+]?[0-9]+)?$ ]] ;;
  esac
}

# A value the caller may pass from somewhere other than the command line, which
# `ps` and shell history show. Each CHANNEL is an option of its own, at most one
# of which may be given:
#
#     argv     --NAME VALUE       the value itself
#     env      --NAME-env VAR     an environment variable
#     file     --NAME-file PATH   a whole file, verbatim; - is stdin
#     fd       --NAME-fd N        an inherited descriptor, 3 or above
#     prompt   --NAME-prompt      the terminal, without echo; secrets only
#
# VARIABLE holds the value itself, read once the whole command line is legal, or
# is empty when no channel was given.
afdata_args_source() {
  if [ "$#" -lt 5 ]; then
    _afdata_function_error \
      "afdata_args_source requires VARIABLE, FLAG, VALUE_NAME, DESCRIPTION, and the channels" \
      "usage: afdata_args_source <VARIABLE> <--long-flag> <VALUE_NAME> <DESCRIPTION> <argv|env|file|fd|prompt>..."
    return 2
  fi
  local _afdata_internal_channel _afdata_internal_channels=" "
  local IFS=' '
  for _afdata_internal_channel in "${@:5}"; do
    case "$_afdata_internal_channel" in
      argv | env | file | fd | prompt) ;;
      *)
        _afdata_function_error "invalid source channel '$_afdata_internal_channel'" \
          "valid channels: argv, env, file, fd, prompt"
        return 2
        ;;
    esac
    case "$_afdata_internal_channels" in
      *" $_afdata_internal_channel "*)
        _afdata_function_error "duplicate source channel '$_afdata_internal_channel'" \
          "list each channel once"
        return 2
        ;;
    esac
    _afdata_internal_channels="$_afdata_internal_channels$_afdata_internal_channel "
  done
  _afdata_args_declare_option source single "$1" "$2" "$3" "$4" "" "$_afdata_internal_channels" || return
  printf -v "$1" '%s' ""
}

# A value that is one of a closed set. For an option an empty DEFAULT means none.
# With a NAME in place of the --flag it is a positional, which has no VALUE_NAME,
# and required|optional stands where the DEFAULT does.
afdata_args_enum() {
  local _afdata_internal_positional=false
  if _afdata_args_names_positional "$@"; then
    _afdata_internal_positional=true
    if [ "$#" -lt 5 ]; then
      _afdata_function_error \
        "afdata_args_enum requires VARIABLE, NAME, DESCRIPTION, required|optional, and the values" \
        "usage: afdata_args_enum <VARIABLE> <NAME> <DESCRIPTION> <required|optional> <VALUE>..."
      return 2
    fi
    # The checks below find the values after the DEFAULT of an option.
    set -- "$1" "$2" "$4" "$3" "" "${@:5}"
  elif [ "$#" -lt 6 ]; then
    _afdata_function_error \
      "afdata_args_enum requires VARIABLE, FLAG, VALUE_NAME, DESCRIPTION, DEFAULT, and the values" \
      "usage: afdata_args_enum <VARIABLE> <--long-flag> <VALUE_NAME> <DESCRIPTION> <DEFAULT> <VALUE>..."
    return 2
  fi
  local _afdata_internal_choice _afdata_internal_choices="" _afdata_internal_known=false
  local IFS=' '
  [ -n "$5" ] || _afdata_internal_known=true
  for _afdata_internal_choice in "${@:6}"; do
    if [ -z "$_afdata_internal_choice" ]; then
      _afdata_function_error "a value of '$2' is empty" "list the nonempty values it accepts"
      return 2
    fi
    [ "$_afdata_internal_choice" != "$5" ] || _afdata_internal_known=true
    _afdata_json_string "$_afdata_internal_choice"
    _afdata_internal_choices="$_afdata_internal_choices${_afdata_internal_choices:+,}$_AFDATA_JSON_STRING"
  done
  if [ "$_afdata_internal_known" = false ]; then
    _afdata_function_error "the default of '$2' is not one of its values" \
      "pass one of the values, or an empty DEFAULT for none"
    return 2
  fi
  if [ "$_afdata_internal_positional" = true ]; then
    _afdata_args_declare_positional afdata_args_enum \
      "{\"kind\":\"enum\",\"values\":[$_afdata_internal_choices]}" "$1" "$2" "$4" "$3"
    return
  fi
  _afdata_args_declare_option enum single "$1" "$2" "$3" "$4" "$5" "$_afdata_internal_choices" || return
  printf -v "$1" '%s' "$5"
}

# An option that may be given any number of times. VARIABLE becomes an array of
# its values in command-line order. TYPE is what each value is: string, the
# default, integer, or number.
afdata_args_list() {
  if [ "$#" -lt 4 ] || [ "$#" -gt 5 ]; then
    _afdata_function_error \
      "afdata_args_list requires VARIABLE, FLAG, VALUE_NAME, DESCRIPTION, and an optional TYPE" \
      "usage: afdata_args_list <VARIABLE> <--long-flag> <VALUE_NAME> <DESCRIPTION> [string|integer|number]"
    return 2
  fi
  case "${5-string}" in
    string | integer | number) ;;
    *)
      _afdata_function_error "invalid list type '$5'" "valid types: string, integer, number"
      return 2
      ;;
  esac
  _afdata_args_declare_option "${5-string}" list "$1" "$2" "$3" "$4" "" "" || return
  eval "$1=()"
}

# Record one option:
# TYPE ARITY VARIABLE FLAG VALUE_NAME DESCRIPTION DEFAULT CHOICES.
# TYPE is a value type, or source. ARITY is single or list. CHOICES is the
# values of an enum as JSON strings joined by commas, or the channels of a
# source as words.
_afdata_args_declare_option() {
  local _afdata_internal_type="$1" _afdata_internal_arity="$2"
  shift 2
  _afdata_args_declaring "an option" || return
  if ! _afdata_args_valid_var "$1"; then
    _afdata_function_error "invalid or reserved Bash variable name '$1'" \
      "use snake_case without the _afdata_, _AFDATA_, or AFDATA_ prefix"
    return 2
  fi
  if ! _afdata_args_valid_flag "$2"; then
    _afdata_function_error "invalid AFDATA flag '$2'" "use a long kebab-case flag, for example --config-path"
    return 2
  fi
  if _afdata_args_var_in_use "$1" || _afdata_args_flag_in_use "$2"; then
    _afdata_function_error "duplicate argument declaration '$1' / '$2'" "use a unique variable and flag"
    return 2
  fi

  local _afdata_internal_index="${#_AFDATA_ARGS_OPTION_VARS[@]}"
  _AFDATA_ARGS_OPTION_VARS[_afdata_internal_index]="$1"
  _AFDATA_ARGS_OPTION_FLAGS[_afdata_internal_index]="$2"
  _AFDATA_ARGS_OPTION_VALUE_NAMES[_afdata_internal_index]="$3"
  _AFDATA_ARGS_OPTION_DESCRIPTIONS[_afdata_internal_index]="$4"
  _AFDATA_ARGS_OPTION_DEFAULTS[_afdata_internal_index]="$5"
  _AFDATA_ARGS_OPTION_TYPES[_afdata_internal_index]="$_afdata_internal_type"
  _AFDATA_ARGS_OPTION_CHOICES[_afdata_internal_index]="$6"
  _AFDATA_ARGS_OPTION_ARITIES[_afdata_internal_index]="$_afdata_internal_arity"
  _AFDATA_ARGS_OPTION_REQUIRED[_afdata_internal_index]=false
}

# Require options declared before, by VARIABLE: a call that leaves one out is a
# usage error. A source is given through any one of its channels, and a list at
# least once. AFDATA_ARGS_REST requires at least one trailing argument.
afdata_args_required() {
  if [ "$#" -eq 0 ]; then
    _afdata_function_error "afdata_args_required requires a VARIABLE" \
      "usage: afdata_args_required <VARIABLE>..."
    return 2
  fi
  _afdata_args_declaring afdata_args_required || return
  local _afdata_internal_variable _afdata_internal_index _afdata_internal_found
  for _afdata_internal_variable in "$@"; do
    if [ "$_afdata_internal_variable" = AFDATA_ARGS_REST ] && [ -n "$_AFDATA_ARGS_REST_NAME" ]; then
      _AFDATA_ARGS_REST_REQUIRED=true
      continue
    fi
    _afdata_internal_found=""
    for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_OPTION_VARS[@]}; _afdata_internal_index++)); do
      if [ "${_AFDATA_ARGS_OPTION_VARS[_afdata_internal_index]}" = "$_afdata_internal_variable" ]; then
        _afdata_internal_found="$_afdata_internal_index"
      fi
    done
    if [ -z "$_afdata_internal_found" ]; then
      _afdata_function_error "'$_afdata_internal_variable' is not an option declared before" \
        "declare the option first; a flag is never required, and a positional says so itself"
      return 2
    fi
    if [ -n "${_AFDATA_ARGS_OPTION_DEFAULTS[_afdata_internal_found]}" ]; then
      _afdata_function_error "'$_afdata_internal_variable' has a default, so it is never missing" \
        "drop the default or the requirement"
      return 2
    fi
    _AFDATA_ARGS_OPTION_REQUIRED[_afdata_internal_found]=true
  done
}

# Refuse an empty string for options, lists or positionals of text declared
# before, by VARIABLE, or for trailing arguments, by AFDATA_ARGS_REST. An unset
# variable in the caller's command line arrives as one, and a path is never empty
# on purpose.
afdata_args_nonempty() {
  if [ "$#" -eq 0 ]; then
    _afdata_function_error "afdata_args_nonempty requires a VARIABLE" \
      "usage: afdata_args_nonempty <VARIABLE>..."
    return 2
  fi
  _afdata_args_declaring afdata_args_nonempty || return
  local _afdata_internal_variable _afdata_internal_index _afdata_internal_found
  for _afdata_internal_variable in "$@"; do
    _afdata_internal_found=false
    if [ "$_afdata_internal_variable" = AFDATA_ARGS_REST ] && [ -n "$_AFDATA_ARGS_REST_NAME" ]; then
      _afdata_internal_found=true
    fi
    for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_OPTION_VARS[@]}; _afdata_internal_index++)); do
      if [ "${_AFDATA_ARGS_OPTION_VARS[_afdata_internal_index]}" = "$_afdata_internal_variable" ] \
        && [ "${_AFDATA_ARGS_OPTION_TYPES[_afdata_internal_index]}" = string ]; then
        _afdata_internal_found=true
      fi
    done
    for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_POSITIONAL_VARS[@]}; _afdata_internal_index++)); do
      if [ "${_AFDATA_ARGS_POSITIONAL_VARS[_afdata_internal_index]}" = "$_afdata_internal_variable" ] \
        && [ -z "${_AFDATA_ARGS_POSITIONAL_TYPES[_afdata_internal_index]}" ]; then
        _afdata_internal_found=true
      fi
    done
    if [ "$_afdata_internal_found" = false ]; then
      _afdata_function_error "'$_afdata_internal_variable' is not a text option or positional declared before" \
        "declare it first; a number, an enum value and a source are never an empty string"
      return 2
    fi
    _AFDATA_ARGS_NONEMPTY="$_AFDATA_ARGS_NONEMPTY$_afdata_internal_variable "
  done
}

# Store the registry type of the text argument VARIABLE in
# _AFDATA_ARGS_STRING_TYPE.
_afdata_args_string_type() {
  _AFDATA_ARGS_STRING_TYPE='{"kind":"string"}'
  case "$_AFDATA_ARGS_NONEMPTY" in
    *" $1 "*) _AFDATA_ARGS_STRING_TYPE='{"kind":"string","nonempty":true}' ;;
  esac
}

afdata_args_flag() {
  if [ "$#" -ne 3 ]; then
    _afdata_function_error \
      "afdata_args_flag requires VARIABLE, FLAG, and DESCRIPTION" \
      "usage: afdata_args_flag <VARIABLE> <--long-flag> <DESCRIPTION>"
    return 2
  fi
  _afdata_args_declaring afdata_args_flag || return
  if ! _afdata_args_valid_var "$1"; then
    _afdata_function_error "invalid or reserved Bash variable name '$1'" \
      "use snake_case without the _afdata_, _AFDATA_, or AFDATA_ prefix"
    return 2
  fi
  if ! _afdata_args_valid_flag "$2"; then
    _afdata_function_error "invalid AFDATA flag '$2'" "use a long kebab-case flag, for example --dry-run"
    return 2
  fi
  if _afdata_args_var_in_use "$1" || _afdata_args_flag_in_use "$2"; then
    _afdata_function_error "duplicate argument declaration '$1' / '$2'" "use a unique variable and flag"
    return 2
  fi

  local _afdata_internal_index="${#_AFDATA_ARGS_FLAG_VARS[@]}"
  _AFDATA_ARGS_FLAG_VARS[_afdata_internal_index]="$1"
  _AFDATA_ARGS_FLAG_FLAGS[_afdata_internal_index]="$2"
  _AFDATA_ARGS_FLAG_DESCRIPTIONS[_afdata_internal_index]="$3"
  printf -v "$1" '%s' false
}

afdata_args_positional() {
  _afdata_args_declare_positional afdata_args_positional "" "$@"
}

# FUNCTION TYPE, then the arguments that declare a positional. TYPE is its
# registry type as JSON, or empty for text.
_afdata_args_declare_positional() {
  local _afdata_internal_function="$1" _afdata_internal_type="$2"
  shift 2
  if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
    _afdata_function_error \
      "$_afdata_internal_function requires VARIABLE, NAME, DESCRIPTION, and optional|required for a positional" \
      "usage: $_afdata_internal_function <VARIABLE> <NAME> <DESCRIPTION> [required|optional]"
    return 2
  fi
  _afdata_args_declaring "$_afdata_internal_function" || return
  if ! _afdata_args_valid_var "$1"; then
    _afdata_function_error "invalid or reserved Bash variable name '$1'" \
      "use snake_case without the _afdata_, _AFDATA_, or AFDATA_ prefix"
    return 2
  fi
  if _afdata_args_var_in_use "$1"; then
    _afdata_function_error "duplicate argument variable '$1'" "use a unique Bash variable"
    return 2
  fi

  local _afdata_internal_mode="${4:-required}"
  if [ "$_afdata_internal_mode" != required ] && [ "$_afdata_internal_mode" != optional ]; then
    _afdata_function_error "invalid positional mode '$_afdata_internal_mode'" "valid modes: required, optional"
    return 2
  fi
  local _afdata_internal_index
  for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_POSITIONAL_MODES[@]}; _afdata_internal_index++)); do
    if [ "${_AFDATA_ARGS_POSITIONAL_MODES[_afdata_internal_index]}" = optional ] \
      && [ "$_afdata_internal_mode" = required ]; then
      _afdata_function_error \
        "required positional '$2' cannot follow an optional positional" \
        "declare required positional arguments first"
      return 2
    fi
  done

  _afdata_internal_index="${#_AFDATA_ARGS_POSITIONAL_VARS[@]}"
  _AFDATA_ARGS_POSITIONAL_VARS[_afdata_internal_index]="$1"
  _AFDATA_ARGS_POSITIONAL_NAMES[_afdata_internal_index]="$2"
  _AFDATA_ARGS_POSITIONAL_DESCRIPTIONS[_afdata_internal_index]="$3"
  _AFDATA_ARGS_POSITIONAL_MODES[_afdata_internal_index]="$_afdata_internal_mode"
  _AFDATA_ARGS_POSITIONAL_TYPES[_afdata_internal_index]="$_afdata_internal_type"
  printf -v "$1" '%s' ""
}

afdata_args_rest() {
  if [ "$#" -ne 2 ]; then
    _afdata_function_error \
      "afdata_args_rest requires NAME and DESCRIPTION" \
      "usage: afdata_args_rest <NAME> <DESCRIPTION>"
    return 2
  fi
  _afdata_args_declaring afdata_args_rest || return
  if [ -n "$_AFDATA_ARGS_REST_NAME" ]; then
    _afdata_function_error "duplicate rest argument declaration '$1'" "declare at most one rest argument"
    return 2
  fi
  _AFDATA_ARGS_REST_NAME="$1"
  _AFDATA_ARGS_REST_DESCRIPTION="$2"
  AFDATA_ARGS_REST=()
}

# Store TEXT as a JSON string literal in _AFDATA_JSON_STRING. A function that
# printed it would cost a subshell for each declared argument.
_afdata_json_string() {
  local _afdata_internal_text="$1"
  # The replacements are quoted variables and the expansions are not quoted as a
  # whole: every other spelling reads a backslash differently across versions.
  local _afdata_internal_from="\\" _afdata_internal_to="\\\\" _afdata_internal_code
  _afdata_internal_text=${_afdata_internal_text//"$_afdata_internal_from"/"$_afdata_internal_to"}
  _afdata_internal_from="\""
  _afdata_internal_to="\\\""
  _afdata_internal_text=${_afdata_internal_text//"$_afdata_internal_from"/"$_afdata_internal_to"}
  if [[ "$_afdata_internal_text" == *[[:cntrl:]]* ]]; then
    for _afdata_internal_code in {1..31}; do
      printf -v _afdata_internal_to '\\u%04x' "$_afdata_internal_code"
      printf -v _afdata_internal_from '%b' "\\x${_afdata_internal_to#??00}"
      _afdata_internal_text=${_afdata_internal_text//"$_afdata_internal_from"/"$_afdata_internal_to"}
    done
  fi
  _AFDATA_JSON_STRING="\"$_afdata_internal_text\""
}

# Append one argument to the caller's registry: ID SYNTAX TYPE VALUE_NAME ABOUT
# [EXTRA]. SYNTAX, TYPE and EXTRA are JSON; TYPE carries its own constraints.
_afdata_args_describe() {
  local _afdata_internal_entry
  _afdata_internal_entry="{\"argument_id\":\"$1\",\"syntax\":$2,\"value_type\":$3"
  if [ -n "$4" ]; then
    _afdata_json_string "$4"
    _afdata_internal_entry="$_afdata_internal_entry,\"value_name\":$_AFDATA_JSON_STRING"
  fi
  if [ -n "$5" ]; then
    _afdata_json_string "$5"
    _afdata_internal_entry="$_afdata_internal_entry,\"about\":$_AFDATA_JSON_STRING"
  fi
  _afdata_internal_entry="$_afdata_internal_entry${6:-}}"
  _afdata_internal_arguments="$_afdata_internal_arguments${_afdata_internal_arguments:+,}$_afdata_internal_entry"
}

# Append a sourced operand to the caller's registry, one argument per channel
# and the group that allows one of them: FLAG VALUE_NAME ABOUT CHANNELS
# REQUIRED.
_afdata_args_describe_source() {
  local _afdata_internal_operand="${1#--}"
  _afdata_internal_operand="${_afdata_internal_operand//-/_}"
  local _afdata_internal_channel _afdata_internal_suffix _afdata_internal_members=""
  local _afdata_internal_type _afdata_internal_name _afdata_internal_how _afdata_internal_extra
  local IFS=' '
  # The channels were checked when they were declared: words, nothing to glob.
  # shellcheck disable=SC2086
  for _afdata_internal_channel in $4; do
    _afdata_internal_suffix="-$_afdata_internal_channel"
    _afdata_internal_type='{"kind":"string"}'
    case "$_afdata_internal_channel" in
      argv) _afdata_internal_suffix="" _afdata_internal_name="$2" _afdata_internal_how="" ;;
      env) _afdata_internal_name=VAR _afdata_internal_how="from an environment variable" ;;
      file) _afdata_internal_name=PATH _afdata_internal_how="from a file, or - for stdin" ;;
      fd)
        _afdata_internal_type='{"kind":"integer","range":[3,2147483647]}'
        _afdata_internal_name=N
        _afdata_internal_how="from an inherited file descriptor"
        ;;
      prompt)
        _afdata_internal_type='{"kind":"flag"}'
        _afdata_internal_name=""
        _afdata_internal_how="asked for on the terminal without echo"
        ;;
    esac
    _afdata_internal_extra=",\"source\":{\"operand\":\"$_afdata_internal_operand\",\"channel\":\"$_afdata_internal_channel\"}"
    _afdata_args_describe "$_afdata_internal_operand${_afdata_internal_suffix/-/_}" \
      "{\"kind\":\"long\",\"name\":\"$1$_afdata_internal_suffix\"}" "$_afdata_internal_type" \
      "$_afdata_internal_name" "$3${3:+${_afdata_internal_how:+, }}$_afdata_internal_how" \
      "$_afdata_internal_extra"
    _afdata_internal_members="$_afdata_internal_members${_afdata_internal_members:+,}\"$_afdata_internal_operand${_afdata_internal_suffix/-/_}\""
  done
  _afdata_internal_optional="$_afdata_internal_optional${_afdata_internal_optional:+,}$_afdata_internal_members"
  _afdata_internal_groups="$_afdata_internal_groups${_afdata_internal_groups:+,}{\"members\":[$_afdata_internal_members],\"required\":$5}"
}

# Store the declared interface as a cli-spec-v2 registry in _AFDATA_ARGS_SPEC.
# A script has one command and one shape. Its positionals have no name a caller
# types, so they take ids no long option can map to. What a declaration may not
# say, such as a default for a secret, is the compiler's to refuse.
_afdata_args_build_spec() {
  local _afdata_internal_arguments="" _afdata_internal_required="" _afdata_internal_optional=""
  local _afdata_internal_groups=""
  local _afdata_internal_index _afdata_internal_flag _afdata_internal_id _afdata_internal_extra
  local _afdata_internal_type
  local _afdata_internal_positionals="${#_AFDATA_ARGS_POSITIONAL_VARS[@]}"
  for ((_afdata_internal_index = 0; _afdata_internal_index < _afdata_internal_positionals; _afdata_internal_index++)); do
    _afdata_internal_id="positional__$_afdata_internal_index"
    _afdata_internal_type="${_AFDATA_ARGS_POSITIONAL_TYPES[_afdata_internal_index]}"
    if [ -z "$_afdata_internal_type" ]; then
      _afdata_args_string_type "${_AFDATA_ARGS_POSITIONAL_VARS[_afdata_internal_index]}"
      _afdata_internal_type="$_AFDATA_ARGS_STRING_TYPE"
    fi
    _afdata_args_describe "$_afdata_internal_id" \
      "{\"kind\":\"positional\",\"index\":$_afdata_internal_index}" "$_afdata_internal_type" \
      "${_AFDATA_ARGS_POSITIONAL_NAMES[_afdata_internal_index]}" \
      "${_AFDATA_ARGS_POSITIONAL_DESCRIPTIONS[_afdata_internal_index]}"
    if [ "${_AFDATA_ARGS_POSITIONAL_MODES[_afdata_internal_index]}" = required ]; then
      _afdata_internal_required="$_afdata_internal_required${_afdata_internal_required:+,}\"$_afdata_internal_id\""
    else
      _afdata_internal_optional="$_afdata_internal_optional${_afdata_internal_optional:+,}\"$_afdata_internal_id\""
    fi
  done
  if [ -n "$_AFDATA_ARGS_REST_NAME" ]; then
    _afdata_args_string_type AFDATA_ARGS_REST
    _afdata_args_describe positional__rest \
      "{\"kind\":\"positional\",\"index\":$_afdata_internal_positionals}" "$_AFDATA_ARGS_STRING_TYPE" \
      "$_AFDATA_ARGS_REST_NAME" "$_AFDATA_ARGS_REST_DESCRIPTION" ',"repeatable":true'
    if [ "$_AFDATA_ARGS_REST_REQUIRED" = true ]; then
      _afdata_internal_required="$_afdata_internal_required${_afdata_internal_required:+,}\"positional__rest\""
    else
      _afdata_internal_optional="$_afdata_internal_optional${_afdata_internal_optional:+,}\"positional__rest\""
    fi
  fi
  for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_OPTION_VARS[@]}; _afdata_internal_index++)); do
    _afdata_internal_flag="${_AFDATA_ARGS_OPTION_FLAGS[_afdata_internal_index]}"
    _afdata_internal_id="${_afdata_internal_flag#--}"
    _afdata_internal_id="${_afdata_internal_id//-/_}"
    _afdata_internal_type="${_AFDATA_ARGS_OPTION_TYPES[_afdata_internal_index]}"
    if [ "$_afdata_internal_type" = source ]; then
      _afdata_args_describe_source "$_afdata_internal_flag" \
        "${_AFDATA_ARGS_OPTION_VALUE_NAMES[_afdata_internal_index]}" \
        "${_AFDATA_ARGS_OPTION_DESCRIPTIONS[_afdata_internal_index]}" \
        "${_AFDATA_ARGS_OPTION_CHOICES[_afdata_internal_index]}" \
        "${_AFDATA_ARGS_OPTION_REQUIRED[_afdata_internal_index]}"
      continue
    fi
    _afdata_internal_extra="${_AFDATA_ARGS_OPTION_DEFAULTS[_afdata_internal_index]}"
    if [ -n "$_afdata_internal_extra" ]; then
      case "$_afdata_internal_type" in
        integer | number) ;;
        *)
          _afdata_json_string "$_afdata_internal_extra"
          _afdata_internal_extra="$_AFDATA_JSON_STRING"
          ;;
      esac
      _afdata_internal_extra=",\"default\":$_afdata_internal_extra"
    fi
    if [ "$_afdata_internal_type" = enum ]; then
      _afdata_internal_type="{\"kind\":\"enum\",\"values\":[${_AFDATA_ARGS_OPTION_CHOICES[_afdata_internal_index]}]}"
    elif [ "$_afdata_internal_type" = string ]; then
      _afdata_args_string_type "${_AFDATA_ARGS_OPTION_VARS[_afdata_internal_index]}"
      _afdata_internal_type="$_AFDATA_ARGS_STRING_TYPE"
    else
      _afdata_internal_type="{\"kind\":\"$_afdata_internal_type\"}"
    fi
    if [ "${_AFDATA_ARGS_OPTION_ARITIES[_afdata_internal_index]}" = list ]; then
      _afdata_internal_extra="$_afdata_internal_extra,\"repeatable\":true"
    fi
    _afdata_args_describe "$_afdata_internal_id" \
      "{\"kind\":\"long\",\"name\":\"$_afdata_internal_flag\"}" "$_afdata_internal_type" \
      "${_AFDATA_ARGS_OPTION_VALUE_NAMES[_afdata_internal_index]}" \
      "${_AFDATA_ARGS_OPTION_DESCRIPTIONS[_afdata_internal_index]}" "$_afdata_internal_extra"
    if [ "${_AFDATA_ARGS_OPTION_REQUIRED[_afdata_internal_index]}" = true ]; then
      _afdata_internal_required="$_afdata_internal_required${_afdata_internal_required:+,}\"$_afdata_internal_id\""
    else
      _afdata_internal_optional="$_afdata_internal_optional${_afdata_internal_optional:+,}\"$_afdata_internal_id\""
    fi
  done
  for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_FLAG_VARS[@]}; _afdata_internal_index++)); do
    _afdata_internal_flag="${_AFDATA_ARGS_FLAG_FLAGS[_afdata_internal_index]}"
    _afdata_internal_id="${_afdata_internal_flag#--}"
    _afdata_internal_id="${_afdata_internal_id//-/_}"
    _afdata_args_describe "$_afdata_internal_id" \
      "{\"kind\":\"long\",\"name\":\"$_afdata_internal_flag\"}" '{"kind":"flag"}' "" \
      "${_AFDATA_ARGS_FLAG_DESCRIPTIONS[_afdata_internal_index]}"
    _afdata_internal_optional="$_afdata_internal_optional${_afdata_internal_optional:+,}\"$_afdata_internal_id\""
  done

  local _afdata_internal_protocol='"kind":"protocol","formats":["json","yaml","plain"],"destinations":["split","stdout","stderr"],"file_sinks":[]'
  local _afdata_internal_output='{"kind":"raw","file_sinks":[]}'
  if ! _afdata_raw_output; then
    _afdata_internal_output="{$_afdata_internal_protocol,\"default_format\":\"${AFDATA_OUTPUT:-json}\",\"default_destination\":\"${AFDATA_OUTPUT_TO:-split}\"}"
  fi
  local _afdata_internal_name
  _afdata_json_string "${0##*/}"
  _afdata_internal_name="$_AFDATA_JSON_STRING"
  _afdata_json_string "Usage: ${AFDATA_ARGS_USAGE:-${0##*/}}"
  _AFDATA_ARGS_SPEC="{\"\$schema\":\"https://agentfirstkit.com/spec/agent-first-data/cli-spec-v2.schema.json\",\"name\":$_afdata_internal_name,\"about\":$_AFDATA_JSON_STRING,\"lifecycle_output\":{$_afdata_internal_protocol,\"default_format\":\"plain\",\"default_destination\":\"split\"},\"commands\":[{\"command_path\":[],\"arguments\":[$_afdata_internal_arguments],\"combinations\":[{\"combination_id\":\"run\",\"action_id\":\"run\",\"required\":[$_afdata_internal_required],\"optional\":[$_afdata_internal_optional],\"groups\":[$_afdata_internal_groups],\"output\":$_afdata_internal_output}]}]}"
}

# Judge the arguments against the declared interface and store the outcome's
# fields in _AFDATA_ARGS_OUTCOME. `afdata cli resolve` owns every rule: what is
# legal, how a usage error reads, how a source is read, and what help says. A
# refusal has already been reported on stderr; its status is returned.
_afdata_args_resolve() {
  local _afdata_internal_field _afdata_internal_count
  local _afdata_internal_specfile="" _afdata_internal_operand="$_AFDATA_ARGS_REGISTRY"
  local IFS=' '
  if [ -z "$_afdata_internal_operand" ]; then
    _afdata_args_build_spec
    # A source may be stdin, so the registry must not be. Reading in the CLI
    # keeps a secret out of every argument list.
    case " ${_AFDATA_ARGS_OPTION_TYPES[*]-} " in
      *" source "*)
        _afdata_internal_specfile="$(mktemp)" || return 1
        printf '%s' "$_AFDATA_ARGS_SPEC" >"$_afdata_internal_specfile"
        _afdata_internal_operand="$_afdata_internal_specfile"
        ;;
    esac
  fi
  if [ -n "$_afdata_internal_operand" ]; then
    case "$OSTYPE" in
      msys*|cygwin*) _afdata_internal_operand="$(cygpath -m -- "$_afdata_internal_operand")" ;;
    esac
  fi
  _AFDATA_ARGS_OUTCOME=()
  # NUL cannot pass through `$(...)`, and a process substitution discards its
  # command's status, so the status travels as the last field.
  while IFS= read -r -d '' _afdata_internal_field; do
    _AFDATA_ARGS_OUTCOME[${#_AFDATA_ARGS_OUTCOME[@]}]="$_afdata_internal_field"
  done < <( # afdata-lint-allow: the status is the last field
    _afdata_internal_status=0
    if [ -n "$_afdata_internal_operand" ]; then
      afdata_cli cli resolve --nul --read-sources --spec-file="$_afdata_internal_operand" \
        ${_AFDATA_ARGS_REGISTRY_DEFAULTS[@]+"${_AFDATA_ARGS_REGISTRY_DEFAULTS[@]}"} -- "$@"
    else
      afdata_cli cli resolve --nul --spec-file - -- "$@" <<<"$_AFDATA_ARGS_SPEC"
    fi || _afdata_internal_status=$?
    printf '%s\0' "$_afdata_internal_status"
  )
  [ -z "$_afdata_internal_specfile" ] || rm -f -- "$_afdata_internal_specfile"
  _afdata_internal_count=$((${#_AFDATA_ARGS_OUTCOME[@]} - 1))
  _afdata_internal_field="${_AFDATA_ARGS_OUTCOME[_afdata_internal_count]}"
  unset "_AFDATA_ARGS_OUTCOME[$_afdata_internal_count]"
  return "$_afdata_internal_field"
}

# Print the text a `--help` or `--docs` outcome carries.
_afdata_args_print_text() {
  if [ "${_AFDATA_ARGS_OUTCOME[2]}" = stderr ]; then
    printf '%s' "${_AFDATA_ARGS_OUTCOME[3]}" >&2
  else
    printf '%s' "${_AFDATA_ARGS_OUTCOME[3]}"
  fi
}

# Print help without exiting, for a script that shows it on its own terms.
afdata_args_help() {
  _afdata_args_resolve --help || return
  _afdata_args_print_text
}

# Assign one resolved argument, ID one|many VALUES..., to the variable its id
# names.
_afdata_args_assign_registry() {
  local _afdata_internal_id="$1" _afdata_internal_arity="$2"
  shift 2
  if ! _afdata_args_valid_var "$_afdata_internal_id"; then
    _afdata_function_error "argument id '$_afdata_internal_id' is not usable as a Bash variable" \
      "rename the argument in the registry"
    return 2
  fi
  if [ "$_afdata_internal_arity" = many ]; then
    # The name was just checked; the values are only read.
    eval "$_afdata_internal_id=(\${1+\"\$@\"})"
  else
    printf -v "$_afdata_internal_id" '%s' "${1-}"
  fi
}

# Assign one resolved argument, ID VALUE, to the variable that declared it.
_afdata_args_assign() {
  local _afdata_internal_index _afdata_internal_id
  case "$1" in
    positional__rest)
      AFDATA_ARGS_REST[${#AFDATA_ARGS_REST[@]}]="$2"
      return
      ;;
    positional__*)
      printf -v "${_AFDATA_ARGS_POSITIONAL_VARS[${1#positional__}]}" '%s' "$2"
      return
      ;;
  esac
  _afdata_internal_id="--${1//_/-}"
  for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_OPTION_FLAGS[@]}; _afdata_internal_index++)); do
    if [ "${_AFDATA_ARGS_OPTION_FLAGS[_afdata_internal_index]}" = "$_afdata_internal_id" ]; then
      if [ "${_AFDATA_ARGS_OPTION_ARITIES[_afdata_internal_index]}" = list ]; then
        # The name was checked when it was declared; the value is only read.
        eval "${_AFDATA_ARGS_OPTION_VARS[_afdata_internal_index]}+=(\"\$2\")"
      else
        printf -v "${_AFDATA_ARGS_OPTION_VARS[_afdata_internal_index]}" '%s' "$2"
      fi
      return
    fi
  done
  for ((_afdata_internal_index = 0; _afdata_internal_index < ${#_AFDATA_ARGS_FLAG_FLAGS[@]}; _afdata_internal_index++)); do
    if [ "${_AFDATA_ARGS_FLAG_FLAGS[_afdata_internal_index]}" = "$_afdata_internal_id" ]; then
      printf -v "${_AFDATA_ARGS_FLAG_VARS[_afdata_internal_index]}" '%s' "$2"
      return
    fi
  done
}

# Parse arguments for an executable script. Like conventional argument parsers,
# this exits the script with 0 for --help and 2 for malformed arguments. Nothing
# is assigned until the whole command line is known to be legal.
afdata_args_parse() {
  # Every parser-local name uses a reserved prefix. Bash has dynamic scope, so
  # a plain local such as `mode` would otherwise intercept assignment to an
  # application variable with that name on Bash 3.2 (which lacks namerefs).
  local _afdata_internal_field _afdata_internal_count _afdata_internal_id _afdata_internal_arity
  local _afdata_internal_value
  local IFS=' '
  _AFDATA_ARGS_PHASE=parsed
  _afdata_args_resolve "$@" || exit $?
  if [ "${_AFDATA_ARGS_OUTCOME[0]}" = text ]; then
    _afdata_args_print_text
    exit 0
  fi

  # run FORMAT DESTINATION ACTION, COUNT and the ids typed, then for each
  # argument ID one|many, COUNT and its values.
  _afdata_internal_count="${_AFDATA_ARGS_OUTCOME[4]}"
  if [ -n "$_AFDATA_ARGS_REGISTRY" ]; then
    # Read by the script that called the parser.
    # shellcheck disable=SC2034
    AFDATA_ARGS_ACTION="${_AFDATA_ARGS_OUTCOME[3]}"
    # shellcheck disable=SC2034
    AFDATA_ARGS_ORDER=("${_AFDATA_ARGS_OUTCOME[@]:5:_afdata_internal_count}")
    if [ -z "${_AFDATA_ARGS_OUTCOME[1]}" ]; then
      _AFDATA_RAW_OUTPUT=true
      AFDATA_OUTPUT_TO=stderr
    fi
  fi
  _afdata_internal_field=$((5 + _afdata_internal_count))
  while [ "$_afdata_internal_field" -lt "${#_AFDATA_ARGS_OUTCOME[@]}" ]; do
    _afdata_internal_id="${_AFDATA_ARGS_OUTCOME[_afdata_internal_field]}"
    _afdata_internal_arity="${_AFDATA_ARGS_OUTCOME[_afdata_internal_field + 1]}"
    _afdata_internal_count="${_AFDATA_ARGS_OUTCOME[_afdata_internal_field + 2]}"
    _afdata_internal_field=$((_afdata_internal_field + 3))
    if [ -n "$_AFDATA_ARGS_REGISTRY" ]; then
      _afdata_args_assign_registry "$_afdata_internal_id" "$_afdata_internal_arity" \
        "${_AFDATA_ARGS_OUTCOME[@]:_afdata_internal_field:_afdata_internal_count}" || exit $?
    else
      for _afdata_internal_value in "${_AFDATA_ARGS_OUTCOME[@]:_afdata_internal_field:_afdata_internal_count}"; do
        _afdata_args_assign "$_afdata_internal_id" "$_afdata_internal_value"
      done
    fi
    _afdata_internal_field=$((_afdata_internal_field + _afdata_internal_count))
  done
  if ! _afdata_raw_output; then
    AFDATA_OUTPUT="${_AFDATA_ARGS_OUTCOME[1]}"
    AFDATA_OUTPUT_TO="${_AFDATA_ARGS_OUTCOME[2]}"
  fi
}
