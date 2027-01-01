#!/bin/bash
# Assert every committed copy of this spore's version agrees.
#
# Usage: validate_versions.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_resolve - --spec-file - --spec-format yaml -- "$@" >/dev/null <<'YAML'
name: validate_versions.sh
about: Assert every committed version manifest matches Cargo.toml
YAML

read_doc() {
  local file="$1" key="$2"
  shift 2
  afdata_cli read --raw --to text "$ROOTPATH/$file" "$key" "$@" </dev/null
}

cargo_lock_self_version() {
  local name names=() versions=() line index=0 names_out="" versions_out=""
  name="$(read_doc Cargo.toml /package/name --input-format toml)"
  names_out="$(afdata_cli query --raw --to lines "$ROOTPATH/Cargo.lock" --select /name --within /package --input-format toml </dev/null)"
  versions_out="$(afdata_cli query --raw --to lines "$ROOTPATH/Cargo.lock" --select /version --within /package --input-format toml </dev/null)"
  if [ -n "$names_out" ]; then
    while IFS= read -r line; do
      names+=("$line")
    done <<<"$names_out"
  fi
  if [ -n "$versions_out" ]; then
    while IFS= read -r line; do
      versions+=("$line")
    done <<<"$versions_out"
  fi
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
lock_versions[0]="$(read_doc typescript/package-lock.json /version)"
lock_versions[1]="$(read_doc typescript/package-lock.json /packages//version)"

GO_VERSION="$(afdata_cli text find "$ROOTPATH/go/version.go" --regex --text='(?m)^const Version = "([^"]+)"$' --capture 1 --count 1 --raw)"

FOUND="$(
  printf 'Cargo.toml\t%s\n' "$CANONICAL"
  printf 'Cargo.lock\t%s\n' "$(cargo_lock_self_version)"
  printf 'python/pyproject.toml\t%s\n' \
    "$(read_doc python/pyproject.toml /project/version --input-format toml)"
  printf 'typescript/package.json\t%s\n' \
    "$(read_doc typescript/package.json /version)"
  printf 'typescript/package-lock.json\t%s\n' "${lock_versions[0]}"
  printf 'typescript/package-lock.json (packages)\t%s\n' "${lock_versions[1]}"
  printf 'spore.core.json\t%s\n' "$(read_doc spore.core.json /version)"
  printf 'go/version.go\t%s\n' "$GO_VERSION"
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
