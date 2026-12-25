#!/bin/bash
# Assert every committed copy of this spore's version agrees.
#
# One spore ships four packages — crates.io, npm, PyPI, and a Go module — and
# the release pipeline reads the version from `Cargo.toml` alone. Every registry
# step is idempotent by version, so a bump that misses one language does not
# fail: npm and PyPI quietly skip publishing while crates.io and the GitHub
# release move forward, and `afdata.Version` in Go reports a version that was
# never shipped. That failure is invisible at release time and permanent
# afterwards, so the agreement is checked here.
#
# Every structured file is read with afdata rather than a regex. This one is
# worth dogfooding: the previous implementation matched `^version\s*=` inside a
# hand-rolled TOML section scan, which is the exact fragility afdata exists to
# remove, and it could not address `package-lock.json`'s root package at all —
# npm keys it by the empty string, which afdata's path grammar rejected until
# 0.27.1.
#
# `go/version.go` is Go source, not a document, so it stays a grep.
#
# Usage: validate_versions.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_args_begin "validate_versions.sh [OPTIONS]"
afdata_args_parse "$@"

read_doc() {
  # FILE PATH [--input-format FORMAT ...]
  local file="$1" key="$2"
  shift 2
  afdata_cli value "$ROOTPATH/$file" "$key" "$@" </dev/null
}

# The lockfile's own entry. Its index moves as dependencies come and go, and
# package names repeat across versions, so no field identifies an entry: match
# this package's name against both columns.
cargo_lock_self_version() {
  local name names=() versions=() index=0
  name="$(read_doc Cargo.toml /package/name --input-format toml)"
  afdata_into names values "$ROOTPATH/Cargo.lock" /name --each /package --input-format toml </dev/null
  afdata_into versions values "$ROOTPATH/Cargo.lock" /version --each /package --input-format toml </dev/null
  while [ "$index" -lt "${#names[@]}" ]; do
    if [ "${names[$index]}" = "$name" ]; then
      printf '%s' "${versions[$index]}"
      return 0
    fi
    index=$((index + 1))
  done
  afdata_error lock_entry_missing "Cargo.lock has no entry for this package" \
    --field package --text="$name" || return 1
}

CANONICAL="$(read_doc Cargo.toml /package/version --input-format toml)"
lock_versions=()
afdata_into lock_versions values "$ROOTPATH/typescript/package-lock.json" /version /packages//version \
  </dev/null || lock_versions=("" "")

# where<TAB>found, one per line.
FOUND="$(
  printf 'Cargo.toml\t%s\n' "$CANONICAL"
  printf 'Cargo.lock\t%s\n' "$(cargo_lock_self_version)"
  printf 'python/pyproject.toml\t%s\n' \
    "$(read_doc python/pyproject.toml /project/version --input-format toml)"
  printf 'typescript/package.json\t%s\n' \
    "$(read_doc typescript/package.json /version)"
  # npm keys the root package by the empty string: `/packages//version`.
  printf 'typescript/package-lock.json\t%s\n' "${lock_versions[0]}"
  printf 'typescript/package-lock.json (packages)\t%s\n' "${lock_versions[1]}"
  printf 'spore.core.json\t%s\n' "$(read_doc spore.core.json /version)"
  printf 'go/version.go\t%s\n' \
    "$(sed -n 's/^const Version = "\(.*\)"$/\1/p' "$ROOTPATH/go/version.go")"
)"

DISAGREE=""
COUNT=0
while IFS=$'\t' read -r where found; do
  [ -n "$where" ] || continue
  COUNT=$((COUNT + 1))
  if [ "$found" != "$CANONICAL" ]; then
    DISAGREE="$DISAGREE  - $where: ${found:-<unreadable>}"$'\n'
  fi
done <<< "$FOUND"

if [ -n "$DISAGREE" ]; then
  afdata_error version_disagreement \
    "version disagreement (Cargo.toml says $CANONICAL):"$'\n'"${DISAGREE%$'\n'}" || :
  exit 1
fi

afdata_result "versions ok: $CANONICAL in $COUNT places"
