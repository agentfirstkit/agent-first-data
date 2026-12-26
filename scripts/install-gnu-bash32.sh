#!/bin/bash
# Build GNU Bash 3.2, the oldest Bash the kit supports, and print its path.
#
# The Bash 3.2 that macOS ships is not the one GNU released: Apple changed how
# errexit treats `command` and `( ... )`. A script can therefore pass on every
# Mac and end without a word on GNU Bash 3.2. No current distribution packages
# that version, so this builds it from the released source. Pass the printed
# path to scripts/test.sh as OLDEST_BASH.
#
# The build is for Linux. On macOS the system's own Bash 3.2 is what matters.

# shellcheck disable=SC2154  # Argument variables are assigned by the Bash kit.
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
# shellcheck source=/dev/stdin
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

BASH_RELEASE=3.2.57
SOURCE_SHA256=3fa9daf85ebf35068f090ce51283ddeeb3c75eb5bc70b1a4a7cb05868bfe06a4
SOURCE_URL="https://ftp.gnu.org/gnu/bash/bash-$BASH_RELEASE.tar.gz"

# Printing the path leaves stdout to it, so events and build output go to stderr.
afdata_args_begin "install-gnu-bash32.sh"
afdata_args_raw_output
afdata_args_parse "$@"

if [ "$(uname -s)" != Linux ]; then
  afdata_error gnu_bash_unsupported_platform "GNU Bash $BASH_RELEASE is built on Linux only" \
    "on macOS, /bin/bash is the Bash 3.2 to test" || exit
fi

cache="${XDG_CACHE_HOME:-$HOME/.cache}/agentfirstkit"
installed="$cache/gnu-bash-$BASH_RELEASE"
if [ -x "$installed" ]; then
  printf '%s\n' "$installed"
  exit 0
fi

afdata_mktemp -d work
archive="$work/bash.tar.gz"
afdata_run --quiet curl -fsSL --retry 6 --retry-all-errors "$SOURCE_URL" -o "$archive"
digest="$(sha256sum -- "$archive")"
if [ "${digest%% *}" != "$SOURCE_SHA256" ]; then
  afdata_error gnu_bash_checksum_mismatch "$SOURCE_URL has SHA-256 ${digest%% *}, expected $SOURCE_SHA256" || exit
fi
afdata_run --quiet tar -xzf "$archive" -C "$work" --strip-components=1

# The source predates C99: current compilers refuse its implicit declarations
# and its repeated definitions unless they are asked for the older language.
flags="-std=gnu89 -w -fcommon"
build() {
  cd "$work"
  CFLAGS="-O1 $flags" ./configure --without-bash-malloc --disable-readline --disable-nls
  make -j "$(nproc)" CC_FOR_BUILD="cc $flags" bash
}
afdata_run --quiet build

# A build that treats a tested `command` as macOS does would check nothing new.
afdata_try report '&1' status "$work/bash" -c 'set -e; command false || :; echo "macOS behaviour"'
if [ "$status" -ne 1 ] || [ -n "$report" ]; then
  afdata_error gnu_bash_unexpected "the build does not behave as GNU Bash $BASH_RELEASE does: exit $status, output '$report'" || exit
fi
mkdir -p "$cache"
afdata_cli file copy "$work/bash" "$installed" --under "$cache" >/dev/null
printf '%s\n' "$installed"
