#!/bin/bash
# Sync or validate the offline AFDATA assets bundled by release packages.
#
# Usage: sync_offline_assets.sh [--check]
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

args=""
afdata_resolve args --spec-file - --spec-format yaml -- "$@" <<'YAML'
name: sync_offline_assets.sh
about: Sync or validate offline AFDATA contract copies across packages
args:
  - id: check
    option: --check
    type: flag
    about: Validate without writing
YAML

check=""
afdata_arg check "$args" check

LIBRARY_CONTRACTS=(
  spec/suffix-registry-v2.json
  spec/slug-character-table-v1.json
  spec/protocol-v1-event.schema.json
)
CLI_CONTRACTS=(
  spec/cli-help-v4.schema.json
  spec/cli-spec-v3.schema.json
  spec/plan-v1.schema.json
)

SKILL_ASSET_ROOT=skills/agent-first-data/references
PACKAGE_ASSET_ROOTS=(
  go/assets
  python/agent_first_data/assets
  typescript/assets
  "$SKILL_ASSET_ROOT"
)

cd "$ROOTPATH"

FAILURES=""
fail() {
  FAILURES="$FAILURES$1"$'\n'
}

select_contracts() {
  contracts=("${LIBRARY_CONTRACTS[@]}")
  if [ "$1" = "$SKILL_ASSET_ROOT" ]; then
    contracts+=("${CLI_CONTRACTS[@]}")
  fi
}

for asset_root in "${PACKAGE_ASSET_ROOTS[@]}"; do
  select_contracts "$asset_root"
  if [ "$check" != true ]; then
    mkdir -p "$asset_root"
    printf '%s\n' ${contracts[@]+"${contracts[@]}"} | afdata_cli file stage --root "$ROOTPATH" --from-lines - \
      --destination "$asset_root" --replace --under "$ROOTPATH" >/dev/null
    continue
  fi
  for canonical in ${contracts[@]+"${contracts[@]}"}; do
    target="$asset_root/${canonical##*/}"
    if [ ! -e "$target" ]; then
      fail "missing $target"
    elif ! afdata_test same-bytes "$canonical" "$target"; then
      fail "stale $target; run scripts/sync_offline_assets.sh"
    fi
  done
done

for asset_root in "${PACKAGE_ASSET_ROOTS[@]}"; do
  [ -d "$asset_root" ] || continue
  select_contracts "$asset_root"
  for found in "$asset_root"/*.json; do
    [ -e "$found" ] || continue
    expected=false
    for canonical in ${contracts[@]+"${contracts[@]}"}; do
      if [ "${found##*/}" = "${canonical##*/}" ]; then
        expected=true
      fi
    done
    if [ "$expected" = false ]; then
      fail "orphan $found; it is not a contract this package carries"
    fi
  done
done

if [ -n "$FAILURES" ]; then
  afdata_error offline_assets_out_of_sync "${FAILURES%$'\n'}" \
    --hint "Run scripts/sync_offline_assets.sh" || exit 1
fi
if [ "$check" = true ]; then
  afdata_result "offline assets in sync"
else
  afdata_result "offline assets synced"
fi
