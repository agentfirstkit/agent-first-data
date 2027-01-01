#!/bin/bash
# Keep `cli-spec-v3.schema.json` in step with the Rust types it describes.
#
# Usage: validate_cli_spec_schema.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_resolve - --spec-file - --spec-format yaml -- "$@" >/dev/null <<'YAML'
name: validate_cli_spec_schema.sh
about: Check cli-spec-v3.schema.json fields against Rust CliSpec structs
YAML

SPEC_RS="$ROOTPATH/rust/src/cli_spec/spec.rs"
SCHEMA="$ROOTPATH/spec/cli-spec-v3.schema.json"

STRUCTS=(CliSpec CommandSpec ArgSpec Combination ArgGroup)
# shellcheck disable=SC2016
SCHEMA_PATHS=(
  '/properties'
  '/$defs/command/properties'
  '/$defs/argument/properties'
  '/$defs/combination/properties'
  '/$defs/combination/properties/groups/items/properties'
)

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

in_array() {
  local needle="$1" item
  shift
  for item in "$@"; do
    [ "$item" != "$needle" ] || return 0
  done
  return 1
}

FAILURES=""
TOTAL=0
index=0
while [ "$index" -lt "${#STRUCTS[@]}" ]; do
  struct="${STRUCTS[$index]}"
  path="${SCHEMA_PATHS[$index]}"
  index=$((index + 1))

  if afdata_test has-line "$SPEC_RS" --not --text="pub struct $struct {"; then
    afdata_error cli_spec_struct_missing "$SPEC_RS: cannot find \`pub struct $struct\`" || exit 1
  fi
  declared=()
  fields_out="$(rust_fields "$struct")"
  if [ -n "$fields_out" ]; then
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      declared+=("$line")
    done <<<"$fields_out"
  fi
  TOTAL=$((TOTAL + ${#declared[@]}))

  described=()
  keys_out=""
  if ! keys_out="$(afdata_cli keys --raw --to lines "$SCHEMA" "$path" 2>/dev/null)"; then
    FAILURES="$FAILURES  - schema is missing $path for \`$struct\`"$'\n'
    continue
  fi
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    described+=("$line")
  done <<<"$keys_out"

  where="${path#/}"
  for name in ${declared[@]+"${declared[@]}"}; do
    if ! in_array "$name" ${described[@]+"${described[@]}"}; then
      FAILURES="$FAILURES  - \`$struct.$name\` has no \`$where/$name\` in cli-spec-v3: a spec carrying it fails its own schema (additionalProperties is false)"$'\n'
    fi
  done
  for name in ${described[@]+"${described[@]}"}; do
    if ! in_array "$name" ${declared[@]+"${declared[@]}"}; then
      FAILURES="$FAILURES  - cli-spec-v3 describes \`$where/$name\`, but \`$struct\` has no such field"$'\n'
    fi
  done
done

if [ -n "$FAILURES" ]; then
  afdata_error cli_spec_schema_drift "cli-spec-v3 schema drift:"$'\n'"${FAILURES%$'\n'}" || exit 1
fi

afdata_result "cli-spec-v3 schema ok: $TOTAL fields across ${#STRUCTS[@]} types"
