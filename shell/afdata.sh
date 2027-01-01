#!/usr/bin/env bash
# Sourceable AFDATA Bash 3.2+ and Zsh helper library.
# Keep sourcing silent and preserve the caller's shell options.

# shellcheck disable=SC2034
AFDATA_SHELL_API_VERSION=1
AFDATA_OUTPUT="${AFDATA_OUTPUT:-json}"
AFDATA_OUTPUT_TO="${AFDATA_OUTPUT_TO:-split}"

afdata_cli() {
  "${AFDATA_BIN:-afdata}" "$@"
}

_afdata_emit() {
  local kind="$1"
  shift
  afdata_cli emit "$kind" \
    --output "${AFDATA_OUTPUT:-json}" \
    --output-to "${AFDATA_OUTPUT_TO:-split}" \
    "$@"
}

afdata_log() {
  _afdata_emit log "$@"
}

afdata_progress() {
  _afdata_emit progress "$@"
}

afdata_data() {
  _afdata_emit data "$@"
}

afdata_result() {
  _afdata_emit result "$@"
}

afdata_error() {
  _afdata_emit error "$@" || :
  exit 1
}

afdata_step() {
  afdata_cli shell step \
    --output "${AFDATA_OUTPUT:-json}" \
    --output-to "${AFDATA_OUTPUT_TO:-split}" \
    -- "$@" || exit "$?"
}

afdata_test() {
  local answer="" rc=0
  local tail=()
  if [ "$#" -gt 0 ]; then tail=(--raw); fi
  if [ "${AFDATA_OUTPUT_TO:-split}" = stdout ]; then
    { answer="$(afdata_cli bool "$@" ${tail[@]+"${tail[@]}"} 2>&9)" || rc=$?; } 9>&1
  else
    answer="$(afdata_cli bool "$@" ${tail[@]+"${tail[@]}"})" || rc=$?
  fi
  if [ "$rc" -ne 0 ]; then
    exit 1
  fi
  case "$answer" in
    true) return 0 ;;
    false) return 1 ;;
    *) exit 1 ;;
  esac
}

# Resolve script argv against a JSON, YAML, or TOML spec (full cli-spec-v3
# registry or compact script spec). On --help/--version/--docs, prints the
# rendered text and exits 0. On usage or spec error, exits 1 (stderr already
# carries the structured error event). On success, updates AFDATA_OUTPUT and
# AFDATA_OUTPUT_TO when the resolved shape uses protocol output, and stores the
# protocol `result` event JSON in VAR (or writes it to stdout when VAR is `-`).
#
# Usage:
#   afdata_resolve VAR --spec-file FILE [--spec-format FORMAT] [--read-sources] [-- ARG ...]
#   afdata_resolve VAR --spec SPEC      [--spec-format FORMAT] [--read-sources] [-- ARG ...]
afdata_resolve() {
  if [ "$#" -lt 2 ]; then
    afdata_error cli_error "afdata_resolve requires a variable name (or -) and --spec or --spec-file"
  fi
  local _afdata_resolve_target="$1"
  shift
  if [ "$_afdata_resolve_target" != "-" ]; then
    case "$_afdata_resolve_target" in
      [A-Za-z_]*)
        case "$_afdata_resolve_target" in
          *[!A-Za-z0-9_]*)
            afdata_error cli_error "afdata_resolve target must be a valid variable name or -"
            ;;
        esac
        ;;
      *)
        afdata_error cli_error "afdata_resolve target must be a valid variable name or -"
        ;;
    esac
  fi

  local _afdata_resolve_opts=() _afdata_resolve_saw_sep=false
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --)
        _afdata_resolve_saw_sep=true
        shift
        break
        ;;
      --spec | --spec-file | --spec-format)
        if [ "$#" -lt 2 ]; then
          afdata_error cli_error "missing value for $1"
        fi
        _afdata_resolve_opts+=("$1" "$2")
        shift 2
        ;;
      --spec=* | --spec-file=* | --spec-format=* | --read-sources)
        _afdata_resolve_opts+=("$1")
        shift
        ;;
      *)
        afdata_error cli_error "unexpected argument for afdata_resolve before --" \
          --hint "separate script arguments with --"
        ;;
    esac
  done
  if [ "$_afdata_resolve_saw_sep" != true ] && [ "$#" -gt 0 ]; then
    afdata_error cli_error "separate script arguments with --"
  fi

  if [ -n "${AFDATA_OUTPUT:-}" ]; then
    _afdata_resolve_opts+=(--default-output "$AFDATA_OUTPUT")
  fi
  if [ -n "${AFDATA_OUTPUT_TO:-}" ]; then
    _afdata_resolve_opts+=(--default-output-to "$AFDATA_OUTPUT_TO")
  fi

  local _afdata_resolve_out="" _afdata_resolve_rc=0
  _afdata_resolve_out="$(afdata_cli cli resolve ${_afdata_resolve_opts[@]+"${_afdata_resolve_opts[@]}"} -- "$@")" || _afdata_resolve_rc=$?
  if [ "$_afdata_resolve_rc" -ne 0 ]; then
    exit "$_afdata_resolve_rc"
  fi

  local _afdata_resolve_outcome="" _afdata_resolve_fmt="" _afdata_resolve_dest=""
  _afdata_resolve_outcome="$(afdata_cli read - /result/outcome --raw --to text <<<"$_afdata_resolve_out")" || exit 1
  _afdata_resolve_dest="$(afdata_cli read - /result/output/destination --raw --to text --default-text "" <<<"$_afdata_resolve_out")" || exit 1
  if [ "$_afdata_resolve_outcome" = text ]; then
    if [ "$_afdata_resolve_dest" = stderr ]; then
      afdata_cli read - /result/text --raw --to text <<<"$_afdata_resolve_out" >&2 || exit 1
    else
      afdata_cli read - /result/text --raw --to text <<<"$_afdata_resolve_out" || exit 1
    fi
    exit 0
  fi

  _afdata_resolve_fmt="$(afdata_cli read - /result/output/format --raw --to text --default-text "" <<<"$_afdata_resolve_out")" || exit 1
  if [ -n "$_afdata_resolve_fmt" ]; then AFDATA_OUTPUT="$_afdata_resolve_fmt"; fi
  if [ -n "$_afdata_resolve_dest" ]; then AFDATA_OUTPUT_TO="$_afdata_resolve_dest"; fi

  if [ "$_afdata_resolve_target" = "-" ]; then
    printf '%s\n' "$_afdata_resolve_out"
  else
    printf -v "$_afdata_resolve_target" '%s' "$_afdata_resolve_out"
  fi
}

# Validate that $1 is a safe shell variable name.
_afdata_valid_var() {
  case "$1" in
    [A-Za-z_]*)
      case "$1" in
        *[!A-Za-z0-9_]*) return 1 ;;
      esac
      return 0
      ;;
    *) return 1 ;;
  esac
}

# Read one scalar value from an afdata_resolve result into VAR.
# KEY starting with `/` is a JSON Pointer (e.g. `/result/action_id`);
# otherwise KEY names an argument id under `/result/values/<KEY>`.
# When DEFAULT is supplied (4th arg), missing or null yields DEFAULT.
#
# Usage:
#   afdata_arg VAR "$resolved" KEY [DEFAULT]
afdata_arg() {
  if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
    afdata_error cli_error "afdata_arg requires VAR, RESOLVED, KEY, and optional DEFAULT"
  fi
  if ! _afdata_valid_var "$1"; then
    afdata_error cli_error "afdata_arg target must be a valid variable name"
  fi
  local _afdata_arg_var="$1" _afdata_arg_json="$2" _afdata_arg_key="$3" _afdata_arg_ptr="" _afdata_arg_val=""
  case "$_afdata_arg_key" in
    /*) _afdata_arg_ptr="$_afdata_arg_key" ;;
    *) _afdata_arg_ptr="/result/values/$_afdata_arg_key" ;;
  esac
  if [ "$#" -eq 4 ]; then
    _afdata_arg_val="$(afdata_cli read - "$_afdata_arg_ptr" --raw --to text --default-text "$4" <<<"$_afdata_arg_json")" || exit 1
  else
    _afdata_arg_val="$(afdata_cli read - "$_afdata_arg_ptr" --raw --to text <<<"$_afdata_arg_json")" || exit 1
  fi
  printf -v "$_afdata_arg_var" '%s' "$_afdata_arg_val"
}

# Read a repeatable array argument from an afdata_resolve result into ARRAY_VAR.
# Sets ARRAY_VAR to empty when the optional argument was not supplied.
#
# Usage:
#   afdata_arg_lines ARRAY_VAR "$resolved" KEY
afdata_arg_lines() {
  if [ "$#" -ne 3 ]; then
    afdata_error cli_error "afdata_arg_lines requires ARRAY_VAR, RESOLVED, and KEY"
  fi
  if ! _afdata_valid_var "$1"; then
    afdata_error cli_error "afdata_arg_lines target must be a valid variable name"
  fi
  local _afdata_arg_var="$1" _afdata_arg_json="$2" _afdata_arg_key="$3" _afdata_arg_ptr="" _afdata_arg_out="" _afdata_arg_line=""
  case "$_afdata_arg_key" in
    /*) _afdata_arg_ptr="$_afdata_arg_key" ;;
    *) _afdata_arg_ptr="/result/values/$_afdata_arg_key" ;;
  esac
  eval "$_afdata_arg_var=()"
  if afdata_test has - "$_afdata_arg_ptr" <<<"$_afdata_arg_json"; then
    _afdata_arg_out="$(afdata_cli query - --within "$_afdata_arg_ptr" --raw --to lines <<<"$_afdata_arg_json")" || exit 1
    if [ -n "$_afdata_arg_out" ]; then
      while IFS= read -r _afdata_arg_line || [ -n "$_afdata_arg_line" ]; do
        eval "$_afdata_arg_var+=(\"\$_afdata_arg_line\")"
      done <<<"$_afdata_arg_out"
    fi
  fi
}
