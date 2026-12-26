#!/bin/bash
# Sync or validate the offline AFDATA assets bundled by release packages.
#
# Each package carries byte-identical copies of the machine-readable contracts it
# implements. The Go, Python and TypeScript libraries leave argv to their
# language, so the CLI registry and help schemas are not among theirs; the
# installed skill, whose reader also has the command, carries every contract.
# Narrative skill references are maintained separately.
#
# Syncing only ever writes the canonical lists, so a contract deleted from
# `spec/` lingers in every package tree, and `typescript/package.json`
# (`files: assets`) and `python/pyproject.toml` (`assets/*.json`) would ship it.
# Checking for missing files alone cannot see that, so orphans are reported too.
#
# Usage: sync_offline_assets.sh [--check]

# check is assigned by afdata_args_parse, which this file gets from
# `afdata shell bash` at runtime — not from a file a static checker can read.
# shellcheck disable=SC2154
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_args_begin "sync_offline_assets.sh [OPTIONS]"
afdata_args_flag check --check "Validate without writing"
afdata_args_parse "$@"

# Canonical contracts, relative to the root.
LIBRARY_CONTRACTS=(
  spec/suffix-registry-v2.json
  spec/slug-character-table-v1.json
  spec/protocol-v1-event.schema.json
)
CLI_CONTRACTS=(
  spec/cli-help-v3.schema.json
  spec/cli-spec-v2.schema.json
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

# Set `contracts` to what the package at $1 carries.
select_contracts() {
  contracts=("${LIBRARY_CONTRACTS[@]}")
  if [ "$1" = "$SKILL_ASSET_ROOT" ]; then
    contracts+=("${CLI_CONTRACTS[@]}")
  fi
}

for asset_root in "${PACKAGE_ASSET_ROOTS[@]}"; do
  select_contracts "$asset_root"
  for canonical in ${contracts[@]+"${contracts[@]}"}; do
    target="$asset_root/${canonical##*/}"
    if [ "$check" = true ]; then
      if [ ! -e "$target" ]; then
        fail "missing $target"
      elif ! cmp -s "$canonical" "$target"; then
        fail "stale $target; run scripts/sync_offline_assets.sh"
      fi
      continue
    fi
    mkdir -p "$asset_root"
    cp "$canonical" "$target"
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
  afdata_error offline_assets_out_of_sync "${FAILURES%$'\n'}" "Run scripts/sync_offline_assets.sh" || exit 1
fi
if [ "$check" = true ]; then
  afdata_result "offline assets in sync"
else
  afdata_result "offline assets synced"
fi
