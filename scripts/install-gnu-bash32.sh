#!/bin/bash
# Build GNU Bash 3.2, the oldest Bash the kit supports, and print its path.
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
# shellcheck source=/dev/stdin
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

BASH_RELEASE=3.2.57
SOURCE_SHA256=3fa9daf85ebf35068f090ce51283ddeeb3c75eb5bc70b1a4a7cb05868bfe06a4
SOURCE_URL="https://ftp.gnu.org/gnu/bash/bash-$BASH_RELEASE.tar.gz"

afdata_resolve - --spec-file - --spec-format yaml -- "$@" >/dev/null <<'YAML'
name: install-gnu-bash32.sh
about: Build GNU Bash 3.2 on Linux and print its executable path
output: raw
YAML

if [ "$(uname -s)" != Linux ]; then
  afdata_error gnu_bash_unsupported_platform "GNU Bash $BASH_RELEASE is built on Linux only" \
    --hint "on macOS, /bin/bash is the Bash 3.2 to test" || exit 1
fi

cache="${XDG_CACHE_HOME:-$HOME/.cache}/agentfirstkit"
installed="$cache/gnu-bash-$BASH_RELEASE"
if [ -x "$installed" ]; then
  printf '%s\n' "$installed"
  exit 0
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/afdata-bash32.XXXXXX")"
trap 'afdata_cli file remove "$work" --under-tmp >/dev/null 2>&1' EXIT

archive="$work/bash.tar.gz"
curl -fsSL --retry 6 --retry-all-errors "$SOURCE_URL" -o "$archive"
digest="$(afdata_cli file hash "$archive" --raw)"
if [ "$digest" != "$SOURCE_SHA256" ]; then
  afdata_error gnu_bash_checksum_mismatch "$SOURCE_URL has SHA-256 $digest, expected $SOURCE_SHA256" || exit 1
fi
tar -xzf "$archive" -C "$work" --strip-components=1

flags="-std=gnu89 -w -fcommon"
(
  cd "$work"
  CFLAGS="-O1 $flags" ./configure --without-bash-malloc --disable-readline --disable-nls >/dev/null
  make -j "$(nproc)" CC_FOR_BUILD="cc $flags" bash >/dev/null
)

status=0
report="$("$work/bash" -c 'set -e; command false || :; echo "macOS behaviour"' 2>&1)" || status=$?
if [ "$status" -ne 1 ] || [ -n "$report" ]; then
  afdata_error gnu_bash_unexpected "the build does not behave as GNU Bash $BASH_RELEASE does: exit $status, output '$report'" || exit 1
fi
mkdir -p "$cache"
afdata_cli file copy "$work/bash" "$installed" --under "$cache" >/dev/null
printf '%s\n' "$installed"
