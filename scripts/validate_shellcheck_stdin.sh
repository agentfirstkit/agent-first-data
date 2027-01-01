#!/bin/bash
# Prove the ShellCheck gate never inherits an indefinitely open stdin.
#
# Usage: validate_shellcheck_stdin.sh
set -euo pipefail

ROOTPATH="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPT_DIR="$ROOTPATH/scripts"

# shellcheck source-path=SCRIPTDIR source=in_tree_afdata.sh
. "$ROOTPATH/scripts/in_tree_afdata.sh"

afdata_resolve - --spec-file - --spec-format yaml -- "$@" >/dev/null <<'YAML'
name: validate_shellcheck_stdin.sh
about: Verify the ShellCheck gate finishes promptly when stdin stays open
YAML

INSTALLER="$SCRIPT_DIR/install-shellcheck.sh"
FIXTURE_DIR="$SCRIPT_DIR/fixtures"
DEADLINE_S=20

if [ ! -f "$INSTALLER" ]; then
  afdata_error shellcheck_installer_missing "missing $INSTALLER" || exit 1
fi
if [ ! -f "$FIXTURE_DIR/shellcheck-open-stdin.sh" ]; then
  afdata_error shellcheck_fixture_missing "missing the open-stdin fixture under $FIXTURE_DIR" || exit 1
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/afdata-sc-stdin.XXXXXX")"
trap 'afdata_cli file remove "$WORK" --under-tmp >/dev/null 2>&1' EXIT

BASH_BIN="$BASH"
if command -v cygpath >/dev/null 2>&1; then
  BASH_BIN="$(cygpath -w "$BASH_BIN")"
fi

status=0
python3 - "$BASH_BIN" "$DEADLINE_S" "$INSTALLER" "$FIXTURE_DIR" "$WORK/out" "$WORK/err" <<'PY' || status=$?
import os
import subprocess
import sys

bash_bin = sys.argv[1]
if os.name == "nt" and not os.path.isfile(bash_bin) and os.path.isfile(bash_bin + ".exe"):
    bash_bin += ".exe"
deadline = int(sys.argv[2])
installer, fixture_dir, out_path, err_path = sys.argv[3:7]
proc = subprocess.Popen(
    [bash_bin, installer, "--check", fixture_dir],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
)
try:
    proc.wait(timeout=deadline)
except subprocess.TimeoutExpired:
    proc.kill()
    proc.communicate()
    raise SystemExit(124)
out, err = proc.communicate()
with open(out_path, "wb") as f:
    f.write(out)
with open(err_path, "wb") as f:
    f.write(err)
raise SystemExit(proc.returncode)
PY

if [ "$status" -eq 124 ]; then
  afdata_error shellcheck_stdin_inherited \
    "the ShellCheck gate inherited an open stdin and did not finish within ${DEADLINE_S}s" || exit 1
fi

if [ "$status" -ne 0 ]; then
  cat "$WORK/out" "$WORK/err" >&2
  afdata_error shellcheck_gate_failed "the ShellCheck gate exited $status on its own fixture" || exit 1
fi

if afdata_test contains "$WORK/out" --text="ShellCheck skipped"; then
  afdata_log warn "no pinned ShellCheck on this platform, so the gate has no stdin to inherit; the Linux and macOS runs carry this check"
fi
afdata_result "ShellCheck gate finishes with an open stdin"
