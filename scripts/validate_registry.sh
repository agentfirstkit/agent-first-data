#!/bin/bash
# Validate the AFDATA registry and its direct documentation references.
#
# Checks: the registry's shape, that no suffix record carries a banned key,
# that every suffix appears in the formal spec and the Skill text, that the
# Skill frontmatter holds exactly `name` and `description`, and that every
# suffix has a case in the shared suffix_match.json fixture. Each language's
# tests hold its own tables to the registry.
#
# Usage: validate_registry.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_args_begin "validate_registry.sh [OPTIONS]"
afdata_args_parse "$@"

REGISTRY="$ROOTPATH/spec/suffix-registry-v2.json"
SPEC="$ROOTPATH/spec/agent-first-data.md"
SKILL_DIR="$ROOTPATH/skills/agent-first-data"
SKILL="$SKILL_DIR/SKILL.md"
FIXTURES="$ROOTPATH/spec/fixtures"

REQUIRED_TOP_LEVEL="\$id name description safe_integer matching currencies values suffixes"
REQUIRED_SUFFIX_KEYS="suffix category value"
BANNED_KEYS="deprecated legacy old_marker protocol_version schema_version"

fail() {
  afdata_error registry_invalid "registry validation failed: $1" || exit 1
  exit 1
}

# Whether word $1 is a member of the space-separated list $2.
in_list() {
  case " $2 " in *" $1 "*) return 0 ;; *) return 1 ;; esac
}

# The registry value at PATH as compact JSON text.
raw_value() {
  local out
  out="$(afdata_cli read "$REGISTRY" "$1")" || fail "cannot read $1"
  printf '%s' "$out"
}

# Fail unless the object at path $1 ($2 names it for the message) holds
# every key in the space-separated list $3. One read of its key list, not one
# lookup per key.
require_keys() {
  local path="$1" label="$2" required="$3" present=() key
  afdata_into present keys "$REGISTRY" "$path" || fail "cannot read $label"
  for key in $required; do
    in_list "$key" "${present[*]:-}" || fail "$label missing key: $key"
  done
}

afdata_cli count "$REGISTRY" >/dev/null || fail "registry root must be an object"
top_keys=()
afdata_into top_keys keys "$REGISTRY" || fail "cannot read the registry root"
for key in $REQUIRED_TOP_LEVEL; do
  in_list "$key" "${top_keys[*]:-}" || fail "missing top-level key: $key"
done

banned_hits=""
for key in $BANNED_KEYS; do
  hit="$(grep -nE "\"$key\"[[:space:]]*:" "$REGISTRY" || :)"
  [ -z "$hit" ] || banned_hits="$banned_hits$key: $hit"$'\n'
done
[ -z "$banned_hits" ] || fail "banned key present: ${banned_hits%$'\n'}"

scalars=()
afdata_into scalars values "$REGISTRY" /safe_integer/minimum /safe_integer/maximum \
  || fail "cannot read safe_integer"
safe_min="${scalars[0]}"
safe_max="${scalars[1]}"
safe_count="$(afdata_cli count "$REGISTRY" /safe_integer)" || fail "cannot read safe_integer"
{ [ "$safe_min" = "-9007199254740991" ] && [ "$safe_max" = "9007199254740991" ] &&
  [ "$safe_count" = "2" ]; } || fail "safe_integer must be ±(2^53-1)"

value_types=()
afdata_into value_types keys "$REGISTRY" /values || fail "values must be an object"

indexes=()
afdata_into indexes paths "$REGISTRY" /suffixes || fail "suffixes must be a non-empty list"
[ "${#indexes[@]}" -gt 0 ] || fail "suffixes must be a non-empty list"
suffixes_json="$(raw_value /suffixes)"
case "$suffixes_json" in '['*) : ;; *) fail "suffixes must be a non-empty list" ;; esac

SUFFIXES=()
for path in "${indexes[@]}"; do
  entry_json="$(raw_value "$path")"
  case "$entry_json" in '{'*) : ;; *) fail "$path must be an object" ;; esac
  require_keys "$path" "$path" "$REQUIRED_SUFFIX_KEYS"
  suffix="$(afdata_cli value "$REGISTRY" "$path/suffix")" || fail "$path/suffix must be a string"
  case "$suffix" in _*) : ;; *) fail "$path.suffix must be an underscore-prefixed string" ;; esac
  if [ "${#SUFFIXES[@]}" -gt 0 ] && in_list "$suffix" "${SUFFIXES[*]}"; then
    fail "duplicate suffix $suffix"
  fi
  SUFFIXES+=("$suffix")

  value_type="$(afdata_cli value "$REGISTRY" "$path/value")" || fail "$suffix: value must be a string"
  in_list "$value_type" "${value_types[*]:-}" || fail "$suffix: value $value_type is not described in values"
  case "$suffix" in
    *'{code}'*) require_keys "$path" "$suffix" code_sets ;;
  esac
done

# --- references in the spec and the Skill text -----------------------------

frontmatter_keys="$(afdata_cli keys "$SKILL" --input-format yaml-frontmatter)" ||
  fail "standard Skill must start with valid YAML frontmatter"
frontmatter_sorted="$(printf '%s\n' "$frontmatter_keys" | LC_ALL=C sort | tr '\n' ' ')"
[ "$frontmatter_sorted" = "description name " ] ||
  fail "standard Skill frontmatter must contain only name and description, got: $frontmatter_sorted"

skill_text="$(cat "$SKILL")"
while IFS= read -r ref; do
  skill_text="$skill_text"$'\n'"$(cat "$ref")"
done < <(find "$SKILL_DIR/references" -maxdepth 1 -type f \( -name '*.md' -o -name '*.json' \) | LC_ALL=C sort)

for suffix in "${SUFFIXES[@]}"; do
  grep -qF -- "\`$suffix\`" "$SPEC" || fail "$suffix missing from formal spec"
  grep -qF -- "\`$suffix\`" <<<"$skill_text" || fail "$suffix missing from Skill text"
done

# --- fixture coverage ------------------------------------------------------

matched=()
afdata_into matched values "$FIXTURES/suffix_match.json" /suffix --each "" --default-text "" ||
  fail "cannot read suffix_match.json"
for suffix in "${SUFFIXES[@]}"; do
  in_list "$suffix" "${matched[*]:-}" || fail "$suffix has no case in suffix_match.json"
done

afdata_result "registry ok: ${#SUFFIXES[@]} suffix records"
