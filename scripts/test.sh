#!/bin/bash
# Run checks for all agent-first-data language implementations.
#
# The mode is assigned by the AFDATA argument parser.
# shellcheck disable=SC2154
set -euo pipefail
# Force Python UTF-8 mode so scripts reading source files / fixtures / subprocess
# output decode as UTF-8 regardless of OS locale. Windows defaults to cp1252 and
# chokes on non-ASCII bytes (e.g. em dashes in Go/Rust doc comments).
export PYTHONUTF8=1
# Test runs import helpers from scripts/. Keep them from leaving an untracked
# scripts/__pycache__ directory in the checkout.
export PYTHONDONTWRITEBYTECODE=1
# Git Bash rewrites an argument that starts with `/` into a Windows path, which
# would turn every JSON Pointer passed to afdata into something else. Switch the
# rewriting off, and have `pwd` (here and in every script this one runs) and the
# temporary directory answer in the form native programs read as it is.
case "$(uname -s)" in
  MINGW* | MSYS*)
    export MSYS2_ARG_CONV_EXCL='*'
    pwd() { builtin pwd -W; }
    export -f pwd
    TMPDIR="$(cygpath -m "${TMPDIR:-/tmp}")"
    export TMPDIR
    ;;
esac
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOTPATH="$(cd "$SCRIPT_DIR/.." && pwd)"
PYTOOL=python3

# Build this tree's afdata and export it as AFDATA_BIN, so this script and every
# helper it runs use this code rather than an installed release (or nothing, on a
# machine with no afdata on PATH). Windows names the binary afdata.exe. They run a
# copy: the tests build target/debug/afdata again with fewer features, and a
# binary without its commands would take this script down with it.
build_afdata() {
  local target_dir="${CARGO_TARGET_DIR:-$ROOTPATH/target}" name=afdata
  (cd "$ROOTPATH" && cargo build --quiet --bin afdata)
  [ ! -x "$target_dir/debug/afdata.exe" ] || name=afdata.exe
  mkdir -p "$target_dir/gate"
  "$target_dir/debug/$name" file copy "$target_dir/debug/$name" "$target_dir/gate/$name" \
    --under "$target_dir" --replace >/dev/null
  export AFDATA_BIN="$target_dir/gate/$name"
}
build_afdata

# Every script here sources its Bash kit from that binary, so a kit that cannot
# be exported or does not parse would fail them all with errors that name the
# script, not the cause. Say so here, once. The kit cannot report on itself.
_AFDATA_BASH_SOURCE="$("$AFDATA_BIN" shell bash)" || {
  echo "afdata shell bash failed: the Bash kit cannot be exported" >&2
  exit 1
}
if ! bash -n <<<"$_AFDATA_BASH_SOURCE"; then
  echo "afdata shell bash emitted a kit that does not parse" >&2
  exit 1
fi
# shellcheck source=/dev/stdin
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

afdata_args_begin "scripts/test.sh [MODE]"
afdata_args_positional mode MODE "static, go, unit, e2e, bench, trash (macOS; leaves a file in the trash), or all (the default)" optional
afdata_args_parse "$@"
mode="${mode:-all}"
case "$mode" in
  static | go | unit | e2e | bench | trash | all) ;;
  *)
    afdata_error invalid_test_mode "MODE must be static, go, unit, e2e, bench, trash, or all" || exit 2
    ;;
esac

AFDATA_NPM_CACHE="${AFDATA_NPM_CACHE:-${TMPDIR:-/tmp}/agent-first-data-npm-cache}"
export NPM_CONFIG_CACHE="${NPM_CONFIG_CACHE:-$AFDATA_NPM_CACHE}"
mkdir -p "$NPM_CONFIG_CACHE"

ensure_typescript_deps() {
  if [ ! -d "$ROOTPATH/typescript/node_modules" ]; then
    (cd "$ROOTPATH/typescript" && afdata_run npm ci --ignore-scripts)
  fi
}

# pytest runs the tests; build + twine are installed too so release hooks can
# reuse this venv. Keep it inside the Python package tree so local Python
# tooling is colocated with pyproject.toml.
ensure_python_test_deps() {
  if python3 -c 'import pytest, build, twine, setuptools' >/dev/null 2>&1; then
    return
  fi
  local venv="${AFDATA_PYVENV:-$ROOTPATH/python/.venv}"
  # venv layout differs by platform: bin/python on Unix, Scripts/python.exe on
  # Windows. Resolve through venv_python instead of hardcoding bin/python, or the
  # provision path 127s on Windows CI.
  local py
  py="$(venv_python "$venv")"
  if ! "$py" -c 'import pytest, build, twine, setuptools' >/dev/null 2>&1; then
    afdata_log info "Provisioning a Python venv with the test tools" --field path --text="$venv"
    python3 -m venv "$venv"
    py="$(venv_python "$venv")"
    "$py" -m pip install -q --upgrade pip pytest build twine setuptools
  fi
  PYTOOL="$py"
}

venv_python() {
  local venv="$1"
  if [ -x "$venv/bin/python" ]; then
    printf '%s\n' "$venv/bin/python"
  else
    printf '%s\n' "$venv/Scripts/python.exe"
  fi
}

# Every Bash file in the checkout, so a script is covered by existing rather
# than by someone remembering to add it to a list here. Naming two files by
# hand is how this project's own scripts/ went unchecked while the kit and its
# e2e were checked.
bash_sources() {
  find "$ROOTPATH" -name '*.sh' \
    -not -path "$ROOTPATH/target/*" \
    -not -path '*/node_modules/*' \
    -not -path '*/.venv/*' \
    -print | LC_ALL=C sort
}

# ShellCheck, at exactly the pinned version or not at all — from the installer
# rather than from a second copy of the same logic here.
#
# This function used to reimplement `install-shellcheck.sh --check`: the same
# version pin, the same platform skip, the same one-argument-list call. Two
# copies means a fix reaches one of them, and the one it missed was this: the
# analyzer inherited the caller's stdin, so `-x` following a script's
# `source=/dev/stdin` waits on a terminal that never closes.
run_shellcheck() {
  afdata_call "$SCRIPT_DIR/install-shellcheck.sh" --check "$ROOTPATH"
}

# Markdown teaches the assign-then-test form: a command substitution that is
# not the right-hand side of an assignment swallows the exit status, so a
# failure reads as "absent" or "false" and the script carries on.
check_doc_afdata_substitutions() {
  local hits
  hits="$(grep -rnE '"\$\(afdata ' --include='*.md' "$ROOTPATH/docs" "$ROOTPATH/skills" \
    | grep -vE '[A-Za-z_][A-Za-z0-9_]*="\$\(afdata ' || true)"
  if [ -n "$hits" ]; then
    afdata_error doc_afdata_substitution "Markdown substitutes the afdata CLI outside an assignment" \
      "assign first, then test" --field matches --text="$hits" || return 1
  fi
}

# Markdown must not teach feeding a loop from an afdata enumeration held in a
# variable: `$(...)` strips every trailing newline, so trailing empty values
# vanish, and `<<<` appends one, so an empty result still yields one empty
# iteration. Columns lose their alignment without any error. Use afdata_into
# (a Bash array) or redirect the output to a file and read that.
check_doc_afdata_here_string_loops() {
  local file files var vars hits="" found
  afdata_lines files find "$ROOTPATH/docs" "$ROOTPATH/skills" -name '*.md'
  for file in ${files[@]+"${files[@]}"}; do
    vars="$(grep -E '^[[:space:]]*[A-Za-z_][A-Za-z0-9_]*="\$\(.*afdata[[:space:]].*\<(values|keys|paths)\>' "$file" \
      | sed -E 's/^[[:space:]]*([A-Za-z_][A-Za-z0-9_]*)=.*/\1/' | sort -u || true)"
    while IFS= read -r var; do
      [ -n "$var" ] || continue
      found="$(grep -nE "<<<[[:space:]]*\"\\$\{?${var}\}?\"" "$file" || true)"
      [ -z "$found" ] || hits="${hits}${file}: \$${var}"$'\n'"${found}"$'\n'
    done <<<"$vars"
  done
  if [ -n "$hits" ]; then
    afdata_error doc_afdata_here_string "Markdown feeds a loop from an afdata values/keys/paths variable with <<<" \
      "use afdata_into or a file" --field matches --text="$hits" || return 1
  fi
}

# Lint the code this host never compiles. Each CI leg lints its own platform, so
# only a local run needs the others; without this a platform error is first seen
# after the push.
lint_other_platforms() {
  [ -z "${CI:-}" ] || return 0
  local host installed target
  host="$(rustc --print host-tuple)"
  installed="$(rustup target list --installed)"
  for target in x86_64-unknown-linux-musl x86_64-pc-windows-msvc aarch64-apple-darwin; do
    [ "$target" != "$host" ] || continue
    if afdata_test has-line - --not --text="$target" <<<"$installed"; then
      afdata_error rust_target_missing "a platform this crate ships for cannot be checked here" \
        "run \`rustup target add $target\`" --field target --text="$target" || return 1
    fi
    afdata_log info "Rust clippy for another platform" --field target --text="$target"
    (cd "$ROOTPATH" && afdata_run cargo clippy --quiet --all-targets --all-features --target "$target" -- -D warnings)
  done
}

run_static() {
  (cd "$ROOTPATH" && afdata_run python3 scripts/generate_slug_table.py --check)
  afdata_log info "Rust (fmt + clippy)"
  (cd "$ROOTPATH" && afdata_run cargo fmt --all --check)
  (cd "$ROOTPATH" && afdata_run cargo clippy --all-targets --all-features -- -D warnings)
  # Half of the CLI core's dependency direction, proved by the compiler rather
  # than by convention: with `cli` off, neither the compiler nor its adapter is
  # linked, so this only builds while the rest of the crate depends on neither.
  # The other half — the core not reaching back into AFDATA — is
  # validate_cli_core_boundary.sh.
  (cd "$ROOTPATH" && afdata_run cargo clippy --quiet --no-default-features -- -D warnings)
  lint_other_platforms
  afdata_log info "Bash (syntax + ShellCheck)"
  # The kit advertises Bash 3.2+, so check it against the oldest bash present
  # rather than whichever one is first on PATH. On macOS /bin/bash is 3.2 while
  # a Homebrew bash 5 usually shadows it, and 5 accepts constructs 3.2 rejects —
  # so a plain `bash -n` certifies a file the shebang's interpreter refuses.
  # (On Linux /bin/bash is normally 5.x too; there the check is no weaker than
  # it was, and the macOS side is where the claim actually gets tested.)
  local script scripts
  afdata_lines scripts bash_sources
  for script in ${scripts[@]+"${scripts[@]}"}; do
    "${OLDEST_BASH:-/bin/bash}" -n "$script"
  done
  run_shellcheck
  check_doc_afdata_substitutions
  check_doc_afdata_here_string_loops
  # The gate must finish even when its caller keeps stdin open, which is what a
  # terminal does. Scripts here declare `source=/dev/stdin` for the generated
  # Bash kit, and ShellCheck follows that under `-x`.
  afdata_call "$SCRIPT_DIR/validate_shellcheck_stdin.sh"
  afdata_log info "Spec registry"
  afdata_call "$SCRIPT_DIR/validate_registry.sh"
  (cd "$ROOTPATH" && afdata_run python3 scripts/validate_doc_examples.py)
  (cd "$ROOTPATH" && afdata_run python3 scripts/validate_protocol_docs.py)
  (cd "$ROOTPATH" && afdata_run python3 scripts/validate_protocol_schema.py)
  (cd "$ROOTPATH" && afdata_run python3 scripts/validate_api_surface.py)
  afdata_call "$SCRIPT_DIR/validate_cli_core_boundary.sh"
  afdata_call "$SCRIPT_DIR/validate_cli_spec_schema.sh"
  afdata_call "$SCRIPT_DIR/validate_versions.sh"
  afdata_call "$SCRIPT_DIR/sync_offline_assets.sh" --check
  afdata_call "$SCRIPT_DIR/validate_no_binaries.sh"
  afdata_log info "Go (gofmt + compile)"
  unformatted_go="$(
    cd "$ROOTPATH/go" &&
      find . -name '*.go' -type f -print0 | xargs -0 gofmt -l
  )"
  if [ -n "$unformatted_go" ]; then
    afdata_error go_unformatted "Go files need formatting" "run gofmt -w on them" \
      --field files --text="$unformatted_go" || exit 1
  fi
  (cd "$ROOTPATH/go" && afdata_run go test -run '^$' ./...)
  afdata_log info "Python (syntax)"
  (cd "$ROOTPATH/python" && afdata_run --quiet python3 -m compileall agent_first_data tests)
  afdata_log info "TypeScript (typecheck)"
  ensure_typescript_deps
  (cd "$ROOTPATH/typescript" && afdata_run npx tsc --noEmit)
}

run_unit() {
  afdata_log info "Rust (tests)"
  (cd "$ROOTPATH" && afdata_run cargo test --lib --tests)
  # The library's own tests must respect the same feature boundary as downstream
  # consumers. This catches tests that accidentally import CLI-only APIs while
  # `default-features = false`, instead of proving only that the library builds.
  (cd "$ROOTPATH" && afdata_run cargo test --lib --test document_symlinks --no-default-features)
  (cd "$ROOTPATH" && afdata_run cargo test --lib --no-default-features --features cli)
  (cd "$ROOTPATH" && afdata_run cargo test --lib --no-default-features --features tracing)
  (cd "$ROOTPATH" && afdata_run cargo test --lib --no-default-features --features stream-redirect)
  (cd "$ROOTPATH" && afdata_run cargo test --all-features)
  (cd "$ROOTPATH" && afdata_run cargo test --example agent_cli --no-default-features --features cli)

  # Each document backend is a standalone downstream capability. Check only
  # its feature boundary rather than expanding the test matrix into combinations.
  local backend
  for backend in file slug yaml toml dotenv ini markdown plist skill skill-admin schema-validate schemars; do
    afdata_log info "Rust feature alone" --field feature --text="$backend"
    (cd "$ROOTPATH" && afdata_run cargo clippy --quiet --no-default-features --features "$backend" -- -D warnings)
  done
  afdata_log info "Go (tests)"
  # Shared fixtures live outside the Go module, so Go's test cache does not
  # reliably invalidate when only those inputs change.
  (cd "$ROOTPATH/go" && afdata_run go test -count=1 -v ./...)
  afdata_log info "Python (tests)"
  (cd "$ROOTPATH/python" && PYTHONPATH=. afdata_run "$PYTOOL" -m pytest tests/ -v)
  afdata_log info "TypeScript (tests)"
  ensure_typescript_deps
  # Load the transformer directly: the tsx CLI also opens an IPC listener for
  # its process supervisor, which these finite Node tests do not need.
  (cd "$ROOTPATH/typescript" && afdata_run npm test)
}

run_package() {
  afdata_log info "Rust (package)"
  rust_package_list="$(cd "$ROOTPATH" && cargo package --allow-dirty --no-verify --list)"
  for asset in \
    bash/afdata.sh \
    spec/suffix-registry-v2.json \
    spec/slug-character-table-v1.json \
    spec/protocol-v1-event.schema.json \
    spec/cli-help-v3.schema.json \
    spec/cli-spec-v2.schema.json \
    skills/agent-first-data/SKILL.md \
    skills/agent-first-data/references/bash.md \
    skills/agent-first-data/references/cli-protocol.md \
    skills/agent-first-data/references/documents.md \
    skills/agent-first-data/references/naming-output.md \
    skills/agent-first-data/references/suffix-registry-v2.json \
    skills/agent-first-data/references/protocol-v1-event.schema.json \
    skills/agent-first-data/references/cli-help-v3.schema.json \
    skills/agent-first-data/references/cli-spec-v2.schema.json
  do
    if afdata_test has-line - --not --text="$asset" <<<"$rust_package_list"; then
      afdata_error package_asset_missing "the Rust package lacks an offline asset" \
        --field asset --text="$asset" || exit 1
    fi
  done
  rust_smoke=""
  afdata_mktemp -d rust_smoke
  (cd "$ROOTPATH" && afdata_run --quiet cargo install --path . --root "$rust_smoke/cargo-root" --locked --features skill-admin)
  if [ -x "$rust_smoke/cargo-root/bin/afdata.exe" ]; then
    afdata_bin="$rust_smoke/cargo-root/bin/afdata.exe"
  else
    afdata_bin="$rust_smoke/cargo-root/bin/afdata"
  fi
  "$afdata_bin" --version >/dev/null
  "$afdata_bin" shell bash > "$rust_smoke/afdata.sh"
  cmp "$ROOTPATH/bash/afdata.sh" "$rust_smoke/afdata.sh"
  # docs/cli.md is generated from the same registry that parses argv, so it
  # cannot describe a command the binary does not have.
  "$afdata_bin" --docs > "$rust_smoke/cli.md"
  cmp "$ROOTPATH/docs/cli.md" "$rust_smoke/cli.md"
  "$afdata_bin" skill validate "$ROOTPATH/skills/agent-first-data"
  # `skill install` must bundle every file in the skill directory (SKILL.md and
  # the whole references/ tree), not just SKILL.md. Install to a scratch dir and
  # assert the installed tree covers the source skill tree — this guards against
  # the installer silently dropping bundled assets, and against a new reference
  # file drifting out of the CLI's declared asset list.
  "$afdata_bin" skill install --skills-dir "$rust_smoke/skills" --force >/dev/null
  afdata_lines skill_files find "$ROOTPATH/skills/agent-first-data" -type f
  for src_file in ${skill_files[@]+"${skill_files[@]}"}; do
    rel="${src_file#"$ROOTPATH/skills/agent-first-data/"}"
    if [ ! -f "$rust_smoke/skills/agent-first-data/$rel" ]; then
      afdata_error skill_asset_missing "skill install did not bundle a file" \
        --field path --text="$rel" || exit 1
    fi
  done
  mkdir -p "$rust_smoke/lib/src"
  # Cargo reads this path natively; on Windows it must be a real drive path, not
  # the MSYS /d/a/... form (which Cargo resolves against C:\ and fails to find).
  smoke_dep_path="$ROOTPATH"
  if command -v cygpath >/dev/null 2>&1; then
    smoke_dep_path="$(cygpath -m "$ROOTPATH")"
  fi
  cat > "$rust_smoke/lib/Cargo.toml" <<EOF
[package]
name = "afdata-rust-smoke"
version = "0.0.0"
edition = "2021"

[dependencies]
agent-first-data = { path = "$smoke_dep_path", default-features = false }
EOF
  cat > "$rust_smoke/lib/src/lib.rs" <<'RS'
pub fn smoke() {
    let _ = agent_first_data::build_cli_error("smoke", None);
}
RS
  (cd "$rust_smoke/lib" && cargo check --quiet)
  # `$rust_smoke` (which houses `$afdata_bin` itself) is removed at the end of
  # this function instead of here, so the later Python/TypeScript/Go cleanups
  # below can keep reusing the same installed binary to guard themselves.
  afdata_log info "Python (package)"
  py_out=""
  afdata_mktemp -d py_out
  had_py_build=0
  had_py_egg=0
  [ -d "$ROOTPATH/python/build" ] && had_py_build=1
  compgen -G "$ROOTPATH/python/*.egg-info" >/dev/null && had_py_egg=1
  (cd "$ROOTPATH/python" && afdata_run "$PYTOOL" -m build --no-isolation --outdir "$py_out")
  # The release's registry dry-run checks the same artifacts; fail here first.
  "$PYTOOL" -m twine check "$py_out"/*
  "$PYTOOL" - "$py_out" <<'PY'
import sys
import zipfile
from pathlib import Path

wheel = next(Path(sys.argv[1]).glob("*.whl"))
required = {
    "agent_first_data/assets/suffix-registry-v2.json",
    "agent_first_data/assets/slug-character-table-v1.json",
    "agent_first_data/assets/protocol-v1-event.schema.json",
}
with zipfile.ZipFile(wheel) as archive:
    names = set(archive.namelist())
missing = sorted(required - names)
if missing:
    raise SystemExit(f"Python wheel missing offline assets: {missing}")
PY
  py_smoke="$py_out/venv"
  python3 -m venv "$py_smoke"
  py_smoke_python="$(venv_python "$py_smoke")"
  "$py_smoke_python" -m pip install -q --upgrade pip
  "$py_smoke_python" -m pip install -q "$py_out"/*.whl
  "$py_smoke_python" - <<'PY'
from importlib.resources import files

from agent_first_data import build_cli_error, is_valid_slug

event = build_cli_error("smoke")
assert event.to_dict()["kind"] == "error"
assert is_valid_slug("Café") and not is_valid_slug("nul.txt")
assets = files("agent_first_data") / "assets"
assert (assets / "suffix-registry-v2.json").is_file()
assert (assets / "protocol-v1-event.schema.json").is_file()
PY
  if [ "$had_py_build" -eq 0 ]; then
    afdata_cli file remove "$ROOTPATH/python/build" --under "$ROOTPATH/python" >/dev/null
  fi
  if [ "$had_py_egg" -eq 0 ]; then
    # One guarded call per match: the guard takes exactly one VALUE, which is
    # what makes an unquoted or word-split operand a rejection instead of a
    # partially-read one.
    for egg_info in "$ROOTPATH/python"/*.egg-info; do
      [ -e "$egg_info" ] || continue
      afdata_cli file remove "$egg_info" --under "$ROOTPATH/python" >/dev/null
    done
  fi
  afdata_log info "TypeScript (package)"
  ensure_typescript_deps
  ts_pack_json="$(cd "$ROOTPATH/typescript" && npm run build >/dev/null && npm pack --dry-run --json)"
  # JavaScript source is intentionally single-quoted shell text.
  # shellcheck disable=SC2016
  node -e '
const pack = JSON.parse(process.argv[1])[0];
const files = new Set(pack.files.map((file) => file.path));
const required = [
  "assets/suffix-registry-v2.json",
  "assets/slug-character-table-v1.json",
  "assets/protocol-v1-event.schema.json",
];
const missing = required.filter((file) => !files.has(file));
if (missing.length) {
  console.error(`TypeScript package missing offline assets: ${missing.join(", ")}`);
  process.exit(1);
}
' "$ts_pack_json"
  ts_smoke=""
  afdata_mktemp -d ts_smoke
  ts_tarball="$(cd "$ROOTPATH/typescript" && npm pack --json --pack-destination "$ts_smoke" | node -e 'const fs = require("fs"); const pack = JSON.parse(fs.readFileSync(0, "utf8"))[0]; console.log(pack.filename);')"
  (cd "$ts_smoke" && npm init -y >/dev/null && npm install --ignore-scripts "./$ts_tarball" >/dev/null)
  (
    cd "$ts_smoke"
    node --input-type=module - <<'JS'
import { buildCliError, isValidSlug } from "agent-first-data";
import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const event = buildCliError("smoke").toJSON();
if (event.kind !== "error") throw new Error("buildCliError smoke failed");
if (!isValidSlug("Café") || isValidSlug("nul.txt")) throw new Error("isValidSlug smoke failed");
const distIndex = fileURLToPath(import.meta.resolve("agent-first-data"));
const root = dirname(dirname(distIndex));
for (const file of [
  "assets/suffix-registry-v2.json",
  "assets/slug-character-table-v1.json",
  "assets/protocol-v1-event.schema.json",
]) {
  if (!existsSync(join(root, file))) throw new Error(`missing ${file}`);
}
JS
  )
  afdata_log info "Go (package)"
  go_smoke=""
  afdata_mktemp -d go_smoke
  mkdir -p "$go_smoke"
  (cd "$go_smoke" && go mod init afdata-go-smoke >/dev/null)
  (cd "$go_smoke" && go mod edit -replace github.com/agentfirstkit/agent-first-data/go="$ROOTPATH/go")
  (cd "$go_smoke" && go get github.com/agentfirstkit/agent-first-data/go@v0.0.0 >/dev/null)
  cat > "$go_smoke/afdata_smoke_test.go" <<'GO'
package smoke

import (
	"testing"

	afdata "github.com/agentfirstkit/agent-first-data/go"
)

func TestSmoke(t *testing.T) {
	event := afdata.BuildCliError("smoke", "")
	if !afdata.IsValidSlug("Café") || afdata.IsValidSlug("nul.txt") {
		t.Fatal("IsValidSlug smoke failed")
	}
	if event.Value()["kind"] != "error" {
		t.Fatalf("unexpected event: %#v", event.Value())
	}
}
GO
  (cd "$go_smoke" && go test ./...)
  test -f "$ROOTPATH/go/assets/suffix-registry-v2.json"
  test -f "$ROOTPATH/go/assets/protocol-v1-event.schema.json"
  return 0
}

run_e2e() {
  afdata_log info "Closed-world afdata CLI"
  ensure_typescript_deps
  (cd "$ROOTPATH" && AFDATA_PYTOOL="$PYTOOL" afdata_run "$PYTOOL" tests/cli_e2e.py)
  afdata_log info "Closed reader is success in every SDK"
  AFDATA_PYTOOL="$PYTOOL" afdata_call "$ROOTPATH/tests/closed_reader_e2e.sh"
  afdata_log info "Bash authoring kit"
  # The tests start every script with the first bash on PATH. The kit promises
  # Bash 3.2, which macOS keeps in /bin behind a newer one, so run both.
  bash "$ROOTPATH/tests/bash_e2e.sh"
  local oldest="${OLDEST_BASH:-/bin/bash}" shim
  # shellcheck disable=SC2016
  if [ "$("$oldest" -c 'echo "$BASH_VERSION"')" != "$(bash -c 'echo "$BASH_VERSION"')" ]; then
    afdata_mktemp -d shim
    ln -s "$oldest" "$shim/bash"
    afdata_log info "Bash authoring kit on the oldest Bash"
    PATH="$shim:$PATH" bash "$ROOTPATH/tests/bash_e2e.sh"
  fi
  afdata_log info "Help formats describe one surface"
  afdata_call "$SCRIPT_DIR/validate_help_formats_agree.sh" "$AFDATA_BIN"
}

run_bench() {
  afdata_log info "Rust formatter/redaction baselines"
  (cd "$ROOTPATH" && afdata_run cargo run --release --example afdata_bench --quiet)
}

remove_ts_dist=false
if [ "$mode" = "unit" ] || [ "$mode" = "e2e" ] || [ "$mode" = "all" ]; then
  # Tests and packaging both build dist. Clean up only a directory this run creates.
  [ -d "$ROOTPATH/typescript/dist" ] || remove_ts_dist=true
  ensure_python_test_deps
fi

case "$mode" in
  go)
    (cd "$ROOTPATH/go" && afdata_run go test -count=1 ./...)
    ;;
  static)
    run_static
    ;;
  unit)
    run_unit
    run_package
    ;;
  e2e)
    run_e2e
    ;;
  bench)
    run_bench
    ;;
  trash)
    if [ "$(uname -s)" != Darwin ]; then
      afdata_error trash_test_unsupported "The trash test needs the trash command of macOS" || exit 2
    fi
    (cd "$ROOTPATH" && afdata_run cargo test --test cli_file trash_reaches_the_macos_trash -- --ignored --exact)
    ;;
  all)
    run_static
    run_unit
    run_package
    run_e2e
    ;;
esac

if [ "$remove_ts_dist" = true ] && [ -d "$ROOTPATH/typescript/dist" ]; then
  afdata_cli file remove "$ROOTPATH/typescript/dist" --under "$ROOTPATH/typescript" >/dev/null
fi
afdata_result "All checks passed [$mode]"
