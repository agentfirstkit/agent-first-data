#!/bin/bash
# Assert that CLI help-v4 JSON and plain render the same registered shapes.
#
# Usage: validate_help_formats_agree.sh [PATH_TO_CLI]
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

args=""
afdata_resolve args --spec-file - --spec-format yaml -- "$@" <<'YAML'
name: validate_help_formats_agree.sh
about: Assert CLI help-v4 JSON and plain help render the same shapes
args:
  - id: binary
    positional: true
    value_name: PATH_TO_CLI
    about: Binary whose help is compared (default target/debug/afdata)
YAML

binary=""
afdata_arg binary "$args" binary ""
if [ -z "$binary" ]; then
  binary="$ROOTPATH/target/debug/afdata"
fi
if [ ! -e "$binary" ]; then
  afdata_error binary_not_found "binary not found: $binary" || exit 1
fi

# shellcheck disable=SC2016
HELP_SCHEMA_URL="$(afdata_cli read --raw --to text "$ROOTPATH/spec/cli-help-v4.schema.json" '/$id')"'#/$defs/help'

WORK="$(mktemp -d "${TMPDIR:-/tmp}/afdata-help-agree.XXXXXX")"
trap 'afdata_cli file remove "$WORK" --under-tmp >/dev/null 2>&1' EXIT

disagree() {
  afdata_error help_formats_disagree "Help formats disagree: $1" || :
  exit 1
}

help_value() {
  afdata_cli read --raw --to text "$WORK/help.json" "$1" --default-text "${2-}" </dev/null
}

load_help() {
  "$binary" "$@" --help --output json </dev/null >"$WORK/help.json"
  "$binary" "$@" --help --output plain </dev/null >"$WORK/help.txt"
}

help_keys_into() {
  local _var="$1" _path="$2" _out="" _line
  _out="$(afdata_cli keys --raw --to lines "$WORK/help.json" "$_path" --missing-ok </dev/null)"
  eval "$_var=()"
  [ -n "$_out" ] || return 0
  while IFS= read -r _line; do
    eval "$_var+=(\"\$_line\")"
  done <<<"$_out"
}

program=""
PENDING=("")
head_fields=() shape_indexes=() shape_fields=() note_names=() default_names=() sub_indexes=() option_indexes=()
VISITED=" "
SHAPES_COUNT=0
VISITED_COUNT=0
while [ "${#PENDING[@]}" -gt 0 ]; do
  last=$((${#PENDING[@]} - 1))
  command_path="${PENDING[$last]}"
  unset "PENDING[$last]"
  if [[ "$VISITED" == *" [$command_path] "* ]]; then
    continue
  fi
  VISITED="${VISITED}[$command_path] "
  VISITED_COUNT=$((VISITED_COUNT + 1))

  # shellcheck disable=SC2086
  load_help $command_path

  # shellcheck disable=SC2016
  head_fields=()
  for pointer in /kind /result/code /result/help/\$schema /result/help/command_path /result/help/about; do
    head_fields[${#head_fields[@]}]="$(help_value "$pointer")" || disagree "unreadable help"
  done
  kind="${head_fields[0]}"
  code="${head_fields[1]}"
  schema="${head_fields[2]}"
  model_path="${head_fields[3]}"
  about="${head_fields[4]}"
  [ "$kind" = result ] || disagree "help for [$command_path] is not a result event"
  [ "$code" = help ] || disagree "help for [$command_path] has code '$code'"
  [ "$schema" = "$HELP_SCHEMA_URL" ] || disagree "help for [$command_path] has schema '$schema'"
  if [ -z "$command_path" ]; then
    program="$model_path"
    [ -n "$program" ] || disagree "root help has no program name"
  elif [ "$model_path" != "$program $command_path" ]; then
    disagree "expected $program $command_path, got $model_path"
  fi

  plain="$(cat "$WORK/help.txt")"
  if [ -n "$about" ]; then
    case "$plain" in
      "$about") plain="" ;;
      "$about"$'\n\n'*) plain="${plain#"$about"$'\n\n'}" ;;
      *) disagree "description differs for $model_path" ;;
    esac
  fi
  help_keys_into shape_indexes /result/help/shapes
  shape_count="${#shape_indexes[@]}"
  expected=""
  for index in ${shape_indexes[@]+"${shape_indexes[@]}"}; do
    shape="/result/help/shapes/$index"
    shape_fields=()
    for pointer in "$shape/id" "$shape/about" "$shape/usage"; do
      shape_fields[${#shape_fields[@]}]="$(help_value "$pointer")" || disagree "unreadable shape"
    done
    [ -n "${shape_fields[0]}" ] && [ -n "${shape_fields[2]}" ] || disagree "incomplete shape $index for $model_path"
    if [ "$shape_count" -gt 1 ]; then
      [ -n "${shape_fields[1]}" ] || disagree "shape $index for $model_path lacks a description"
      expected="$expected${shape_fields[0]}  ${shape_fields[1]}"$'\n'
    elif [ -n "${shape_fields[1]}" ]; then
      disagree "$model_path has one shape that repeats a description"
    fi
    expected="$expected${shape_fields[2]}"$'\n'
  done
  SHAPES_COUNT=$((SHAPES_COUNT + shape_count))

  actual=""
  while IFS= read -r line; do
    case "$line" in
      "") break ;;
      "  defaults: "*) continue ;;
      *) actual="$actual$line"$'\n' ;;
    esac
  done <<<"$plain"
  if [ "$expected" != "$actual" ]; then
    disagree "help syntax differs for $model_path: json=[$expected], plain=[$actual]"
  fi

  option_indexes=()
  help_keys_into option_indexes /result/help/options
  for index in ${option_indexes[@]+"${option_indexes[@]}"}; do
    option="$(help_value "/result/help/options/$index")"
    [[ "$plain" == *"$option"* ]] || disagree "missing common option $option for $model_path"
  done
  missing_notes=""
  help_keys_into note_names /result/help/notes
  for name in ${note_names[@]+"${note_names[@]}"}; do
    note="$(help_value "/result/help/notes/$name")"
    if [[ "$plain" != *"$name"* || "$plain" != *"$note"* ]]; then
      missing_notes="$missing_notes $name: $note;"
    fi
  done
  if [ -n "$missing_notes" ]; then
    disagree "plain help for $model_path omits argument notes the JSON carries:$missing_notes"
  fi
  missing_defaults=""
  help_keys_into default_names /result/help/defaults
  for name in ${default_names[@]+"${default_names[@]}"}; do
    value="$(help_value "/result/help/defaults/$name")"
    if [[ "$plain" != *"$name=$value"* && "$plain" != *"$name=\"$value\""* ]]; then
      missing_defaults="$missing_defaults $name=$value"
    fi
  done
  if [ -n "$missing_defaults" ]; then
    disagree "plain help for $model_path omits defaults the JSON carries:$missing_defaults"
  fi

  help_keys_into sub_indexes /result/help/subcommands
  for index in ${sub_indexes[@]+"${sub_indexes[@]}"}; do
    template="$(help_value "/result/help/subcommands/$index")"
    case "$template" in
      "$program "*" --help") ;;
      *) disagree "non-canonical subcommand help template: '$template'" ;;
    esac
    template="${template#"$program "}"
    PENDING+=("${template% --help}")
  done
done

afdata_result "help formats agree: $VISITED_COUNT commands, $SHAPES_COUNT registered shapes"
