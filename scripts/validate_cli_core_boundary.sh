#!/bin/bash
# Enforce the dependency direction between the CLI core and AFDATA.
#
# Usage: validate_cli_core_boundary.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_resolve - --spec-file - --spec-format yaml -- "$@" >/dev/null <<'YAML'
name: validate_cli_core_boundary.sh
about: Enforce the dependency boundary between rust/src/cli_spec and AFDATA
YAML

CORE_REL="rust/src/cli_spec"
ADAPTER_REL="rust/src/cli_afdata.rs"
CORE="$ROOTPATH/$CORE_REL"
ADAPTER="$ROOTPATH/$ADAPTER_REL"

if [ ! -d "$CORE" ]; then
  afdata_error cli_core_missing "missing CLI core directory: $CORE_REL" || exit 1
fi
if [ ! -f "$ADAPTER" ]; then
  afdata_error cli_adapter_missing "missing AFDATA adapter: $ADAPTER_REL" || exit 1
fi

W_BEFORE='(^|[^A-Za-z0-9_])'
W_AFTER='($|[^A-Za-z0-9_])'
BANNED_PATTERNS=(
  "${W_BEFORE}crate::"
  "${W_BEFORE}super::super::"
  "${W_BEFORE}serde_json::Value${W_AFTER}"
  "${W_BEFORE}std::io${W_AFTER}"
  "${W_BEFORE}std::fs${W_AFTER}"
  "${W_BEFORE}std::process${W_AFTER}"
  "${W_BEFORE}(e)?print(ln)?!"
  "_secret"
)
BANNED_WHY=(
  "references another AFDATA module"
  "escapes to the crate root, bypassing the crate:: ban"
  "names serde_json::Value (feature-unification hazard)"
  "performs process I/O"
  "touches the filesystem"
  "touches the process"
  "writes to a standard stream"
  "hardcodes AFDATA's \`_secret\` naming convention"
)

FAILURES=""
CHECKED=0
SOURCES=()
found_sources="$(afdata_cli file list "$CORE" --recursive --suffix .rs --raw --to lines)"
if [ -n "$found_sources" ]; then
  while IFS= read -r path; do
    [ -n "$path" ] || continue
    SOURCES+=("$path")
  done <<<"$found_sources"
fi

for path in ${SOURCES[@]+"${SOURCES[@]}"}; do
  CHECKED=$((CHECKED + 1))
  rel="${path#"$ROOTPATH"/}"
  stripped="$(awk '
    { stripped = $0; sub(/^[ \t\r]+/, "", stripped) }
    stripped ~ /^\/\// { next }
    { code = $0; i = index(code, "//"); if (i > 0) code = substr(code, 1, i - 1); print NR ":" code }
  ' "$path")"
  index=0
  while [ "$index" -lt "${#BANNED_PATTERNS[@]}" ]; do
    matched=""
    grep_status=0
    matched="$(grep -E -- "${BANNED_PATTERNS[$index]}" <<<"$stripped")" || grep_status=$?
    if [ "$grep_status" -gt 1 ]; then
      afdata_error cli_core_rule_unusable "a boundary rule could not be searched for" \
        --field pattern --text="${BANNED_PATTERNS[$index]}" || :
      exit 1
    fi
    if [ -n "$matched" ]; then
      while IFS= read -r numbered; do
        [ -n "$numbered" ] || continue
        number="${numbered%%:*}"
        line="${numbered#*:}"
        trimmed="$(printf '%s' "$line" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')"
        FAILURES="$FAILURES$rel:$number: ${BANNED_WHY[$index]}"$'\n'"    $trimmed"$'\n'
      done <<<"$matched"
    fi
    index=$((index + 1))
  done
done

if afdata_test contains "$ADAPTER" --not --text=crate::cli_spec \
  || afdata_test contains "$ADAPTER" --not --text=crate::protocol; then
  FAILURES="$FAILURES$ADAPTER_REL: the adapter must bridge crate::cli_spec and crate::protocol; if it no longer does, the boundary moved"$'\n'
fi

if [ -n "$FAILURES" ]; then
  afdata_error cli_core_boundary_violation "CLI core boundary violations:"$'\n'"${FAILURES%$'\n'}" || exit 1
fi

afdata_result "CLI core boundary OK ($CHECKED files under $CORE_REL/)"
