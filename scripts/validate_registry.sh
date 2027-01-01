#!/bin/bash
# Validate the AFDATA registry and its direct documentation references.
#
# Usage: validate_registry.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_resolve - --spec-file - --spec-format yaml -- "$@" >/dev/null <<'YAML'
name: validate_registry.sh
about: Validate the AFDATA suffix registry and its documentation references
YAML

REGISTRY="$ROOTPATH/spec/suffix-registry-v2.json"
SPEC="$ROOTPATH/spec/agent-first-data.md"
SKILL_DIR="$ROOTPATH/skills/agent-first-data"
SKILL="$SKILL_DIR/SKILL.md"
FIXTURES="$ROOTPATH/spec/fixtures"

REQUIRED_TOP_LEVEL="\$id name description safe_integer matching currencies values suffixes"
REQUIRED_SUFFIX_KEYS="suffix category value"
BANNED_KEYS="deprecated legacy old_marker protocol_version schema_version"

fail() {
  afdata_error registry_invalid "registry validation failed: $1" || :
  exit 1
}

in_list() {
  case " $2 " in *" $1 "*) return 0 ;; *) return 1 ;; esac
}

raw_value() {
  local out
  out="$(afdata_cli read --raw "$REGISTRY" "$1")" || fail "cannot read $1"
  printf '%s' "$out"
}

read_lines() {
  local _var="$1" _line
  shift
  local _out="" _status=0
  _out="$("$@")" || _status=$?
  if [ "$_status" -ne 0 ]; then return "$_status"; fi
  eval "$_var=()"
  [ -n "$_out" ] || return 0
  while IFS= read -r _line; do
    eval "$_var+=(\"\$_line\")"
  done <<<"$_out"
}

require_keys() {
  local path="$1" label="$2" required="$3" present=() key
  read_lines present afdata_cli keys --raw --to lines "$REGISTRY" "$path" || fail "cannot read $label"
  for key in $required; do
    in_list "$key" "${present[*]-}" || fail "$label missing key: $key"
  done
}

afdata_cli count --raw "$REGISTRY" >/dev/null || fail "registry root must be an object"
top_keys=()
read_lines top_keys afdata_cli keys --raw --to lines "$REGISTRY" || fail "cannot read the registry root"
for key in $REQUIRED_TOP_LEVEL; do
  in_list "$key" "${top_keys[*]-}" || fail "missing top-level key: $key"
done

banned_hits=""
for key in $BANNED_KEYS; do
  hit="$(grep -nE "\"$key\"[[:space:]]*:" "$REGISTRY" || :)"
  [ -z "$hit" ] || banned_hits="$banned_hits$key: $hit"$'\n'
done
[ -z "$banned_hits" ] || fail "banned key present: ${banned_hits%$'\n'}"

safe_min="$(afdata_cli read "$REGISTRY" /safe_integer/minimum --raw --to text)"
safe_max="$(afdata_cli read "$REGISTRY" /safe_integer/maximum --raw --to text)"
safe_count="$(afdata_cli count --raw "$REGISTRY" /safe_integer)" || fail "cannot read safe_integer"
{ [ "$safe_min" = "-9007199254740991" ] && [ "$safe_max" = "9007199254740991" ] &&
  [ "$safe_count" = "2" ]; } || fail "safe_integer must be ±(2^53-1)"

value_types=()
read_lines value_types afdata_cli keys --raw --to lines "$REGISTRY" /values || fail "values must be an object"

indexes=()
read_lines indexes afdata_cli paths --raw --to lines "$REGISTRY" /suffixes || fail "suffixes must be a non-empty list"
[ "${#indexes[@]}" -gt 0 ] || fail "suffixes must be a non-empty list"
suffixes_json="$(raw_value /suffixes)"
case "$suffixes_json" in '['*) : ;; *) fail "suffixes must be a non-empty list" ;; esac

SUFFIXES=()
for path in ${indexes[@]+"${indexes[@]}"}; do
  entry_json="$(raw_value "$path")"
  case "$entry_json" in '{'*) : ;; *) fail "$path must be an object" ;; esac
  require_keys "$path" "$path" "$REQUIRED_SUFFIX_KEYS"
  suffix="$(afdata_cli read --raw --to text "$REGISTRY" "$path/suffix")" || fail "$path/suffix must be a string"
  case "$suffix" in _*) : ;; *) fail "$path.suffix must be an underscore-prefixed string" ;; esac
  if [ "${#SUFFIXES[@]}" -gt 0 ] && in_list "$suffix" "${SUFFIXES[*]-}"; then
    fail "duplicate suffix $suffix"
  fi
  SUFFIXES+=("$suffix")

  value_type="$(afdata_cli read --raw --to text "$REGISTRY" "$path/value")" || fail "$suffix: value must be a string"
  in_list "$value_type" "${value_types[*]-}" || fail "$suffix: value $value_type is not described in values"
  case "$suffix" in
    *'{code}'*) require_keys "$path" "$suffix" code_sets ;;
  esac
done

# --- references in the spec and the Skill text -----------------------------

frontmatter_keys="$(afdata_cli keys --raw --to lines "$SKILL" --input-format yaml-frontmatter)" ||
  fail "standard Skill must start with valid YAML frontmatter"
frontmatter_sorted="$(printf '%s\n' "$frontmatter_keys" | LC_ALL=C sort | tr '\n' ' ')"
[ "$frontmatter_sorted" = "description name " ] ||
  fail "standard Skill frontmatter must contain only name and description, got: $frontmatter_sorted"

skill_text="$(cat "$SKILL")"
for ref in "$SKILL_DIR"/references/*.md "$SKILL_DIR"/references/*.json; do
  skill_text="$skill_text"$'\n'"$(cat "$ref")"
done

for suffix in ${SUFFIXES[@]+"${SUFFIXES[@]}"}; do
  afdata_test contains "$SPEC" --text="\`$suffix\`" || fail "$suffix missing from formal spec"
  afdata_test contains - --text="\`$suffix\`" <<<"$skill_text" || fail "$suffix missing from Skill text"
done

# --- fixture coverage ------------------------------------------------------

matched_json="$(afdata_cli query "$FIXTURES/suffix_match.json" --select /suffix --unique --raw)" ||
  fail "cannot read suffix_match.json"
for suffix in ${SUFFIXES[@]+"${SUFFIXES[@]}"}; do
  afdata_test contains - --text="\"$suffix\"" <<<"$matched_json" || fail "$suffix has no case in suffix_match.json"
done

afdata_result "registry ok: ${#SUFFIXES[@]} suffix records"
