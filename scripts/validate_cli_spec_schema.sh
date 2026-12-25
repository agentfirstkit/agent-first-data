#!/bin/bash
# Keep `cli-spec-v2.schema.json` in step with the Rust types it describes.
#
# `cli-spec-v2` is published as a machine-readable contract, and every object in
# it is `additionalProperties: false`. That makes the schema strict in one
# direction only: adding a field to the Rust structs does not fail any build, it
# just quietly produces documents that no longer validate against their own
# published schema. That is precisely how `display_name` and `build` drifted out
# of sync.
#
# So this gate compares, field by field, the serde field names of the four
# serializable spec types against the schema locations that describe them, in
# both directions. It is deliberately structural rather than a JSON Schema
# validation run: it needs no serialized sample and no schema library, and it
# fails the moment a field exists on one side and not the other.
#
# Usage: validate_cli_spec_schema.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_args_begin "validate_cli_spec_schema.sh [OPTIONS]"
afdata_args_parse "$@"

SPEC_RS="$ROOTPATH/rust/src/cli_spec/spec.rs"
SCHEMA="$ROOTPATH/spec/cli-spec-v2.schema.json"

# Rust struct, then the path of the schema object describing its fields.
STRUCTS=(CliSpec CommandSpec ArgSpec Combination)
# `$defs` is a literal JSON Schema key, not a shell expansion.
# shellcheck disable=SC2016
SCHEMA_PATHS=(
  '/properties'
  '/$defs/command/properties'
  '/$defs/argument/properties'
  '/$defs/combination/properties'
)

# The serialized names of one struct's `pub name:` fields, one per line: the
# `#[serde(rename = "...")]` above a field when it has one, else the field's own
# name. The body runs from the struct's opening line to the first line that
# starts with `}`.
rust_fields() {
  awk -v header="pub struct $1 {" '
    $0 == header { inside = 1; next }
    inside && /^}/ { exit }
    inside && match($0, /rename = "[^"]+"/) {
      renamed = substr($0, RSTART + 10, RLENGTH - 11)
    }
    inside && match($0, /^[ \t]*pub [a-z_][a-z0-9_]*[ \t]*:/) {
      field = substr($0, RSTART, RLENGTH)
      sub(/^[ \t]*pub /, "", field)
      sub(/[ \t]*:$/, "", field)
      print (renamed != "" ? renamed : field)
      renamed = ""
    }
  ' "$SPEC_RS"
}

# Whether $1 is one of the remaining arguments.
in_array() {
  local needle="$1" item
  shift
  for item in "$@"; do
    [ "$item" != "$needle" ] || return 0
  done
  return 1
}

declared=() described=()
FAILURES=""
TOTAL=0
index=0
while [ "$index" -lt "${#STRUCTS[@]}" ]; do
  struct="${STRUCTS[$index]}"
  path="${SCHEMA_PATHS[$index]}"
  index=$((index + 1))

  if ! grep -q "^pub struct $struct {" "$SPEC_RS"; then
    afdata_error cli_spec_struct_missing "$SPEC_RS: cannot find \`pub struct $struct\`" || exit 1
  fi
  declared=()
  while IFS= read -r name; do
    declared+=("$name")
  done < <(rust_fields "$struct")
  TOTAL=$((TOTAL + ${#declared[@]}))

  if ! afdata_into described keys "$SCHEMA" "$path" 2>/dev/null; then
    FAILURES="$FAILURES  - schema is missing $path for \`$struct\`"$'\n'
    continue
  fi

  where="${path#/}"
  for name in ${declared[@]+"${declared[@]}"}; do
    if ! in_array "$name" ${described[@]+"${described[@]}"}; then
      FAILURES="$FAILURES  - \`$struct.$name\` has no \`$where/$name\` in cli-spec-v2: a spec carrying it fails its own schema (additionalProperties is false)"$'\n'
    fi
  done
  for name in ${described[@]+"${described[@]}"}; do
    if ! in_array "$name" ${declared[@]+"${declared[@]}"}; then
      FAILURES="$FAILURES  - cli-spec-v2 describes \`$where/$name\`, but \`$struct\` has no such field"$'\n'
    fi
  done
done

if [ -n "$FAILURES" ]; then
  afdata_error cli_spec_schema_drift "cli-spec-v2 schema drift:"$'\n'"${FAILURES%$'\n'}" || exit 1
fi

afdata_result "cli-spec-v2 schema ok: $TOTAL fields across ${#STRUCTS[@]} types"
