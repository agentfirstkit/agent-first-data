#!/bin/bash
# Fail when a build artifact is tracked in the package.
#
# Usage: validate_no_binaries.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_resolve - --spec-file - --spec-format yaml -- "$@" >/dev/null <<'YAML'
name: validate_no_binaries.sh
about: Fail when a binary build artifact is tracked in Git
YAML

PROBE_BYTES=8000

is_allowed_suffix() {
  case "$(printf '%s' "${1##*.}" | tr '[:upper:]' '[:lower:]')" in
    png|jpg|jpeg|gif|ico|webp|pdf|woff|woff2|ttf|otf) return 0 ;;
    *) return 1 ;;
  esac
}

has_nul_byte() {
  local raw stripped
  raw="$(head -c "$PROBE_BYTES" "$1" 2>/dev/null | wc -c | tr -d ' ')"
  stripped="$(head -c "$PROBE_BYTES" "$1" 2>/dev/null | LC_ALL=C tr -d '\000' | wc -c | tr -d ' ')"
  [ "$raw" != "$stripped" ]
}

cd "$ROOTPATH"

scanned=0
offenders=""
tracked_files=()
list_file="$(mktemp "${TMPDIR:-/tmp}/afdata-tracked.XXXXXX")"
trap 'afdata_cli file remove "$list_file" --under-tmp >/dev/null 2>&1' EXIT
git ls-files -z > "$list_file"
while IFS= read -r -d '' tracked; do
  tracked_files+=("$tracked")
done < "$list_file"

for tracked in ${tracked_files[@]+"${tracked_files[@]}"}; do
  scanned=$((scanned + 1))
  [ -f "$tracked" ] || continue
  is_allowed_suffix "$tracked" && continue
  if has_nul_byte "$tracked"; then
    size="$(wc -c < "$tracked" | tr -d ' ')"
    offenders="$offenders$(printf '%12s  %s' "$size" "$tracked")"$'\n'
  fi
done

if [ -n "$offenders" ]; then
  afdata_error tracked_binaries \
    "Binary files are tracked and would be published:"$'\n'"$(printf '%s' "$offenders" | sort -rn)" \
    --hint "Remove them and add an ignore rule before releasing." || :
  exit 1
fi

afdata_result "no tracked binaries: $scanned files checked"
