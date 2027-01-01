#!/bin/bash
# Run checks for all agent-first-data language implementations.
set -euo pipefail
export PYTHONUTF8=1
export PYTHONDONTWRITEBYTECODE=1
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
# helper it runs use this code rather than an installed release.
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

args=""
afdata_resolve args --spec-file - --spec-format yaml -- "$@" <<'YAML'
name: scripts/test.sh
about: Run checks for all agent-first-data language implementations
args:
  - id: mode
    positional: true
    type: enum
    value_name: MODE
    default: all
    values: [static, go, rust, bash, unit, e2e, bench, trash, all]
    about: Test mode to run
YAML

mode=""
afdata_arg mode "$args" mode

TEMP_DIRS=()
cleanup_temps() {
  local dir
  for dir in ${TEMP_DIRS[@]+"${TEMP_DIRS[@]}"}; do
    afdata_cli file remove "$dir" --under-tmp >/dev/null 2>&1
  done
}
trap cleanup_temps EXIT

make_temp_dir() {
  local dir
  dir="$(mktemp -d "${TMPDIR:-/tmp}/afdata-test.XXXXXX")"
  TEMP_DIRS+=("$dir")
  printf '%s' "$dir"
}

run_cmd() {
  local quiet=false
  if [ "${1:-}" = --quiet ]; then
    quiet=true
    shift
  fi
  if [ "$quiet" = true ]; then
    local out="" status=0
    out="$("$@" 2>&1)" || status=$?
    if [ "$status" -ne 0 ]; then
      printf '%s\n' "$out" >&2
      return "$status"
    fi
  else
    "$@" >&2
  fi
}

call_child() {
  "$@" >/dev/null
}

AFDATA_NPM_CACHE="${AFDATA_NPM_CACHE:-${TMPDIR:-/tmp}/agent-first-data-npm-cache}"
export NPM_CONFIG_CACHE="${NPM_CONFIG_CACHE:-$AFDATA_NPM_CACHE}"
mkdir -p "$NPM_CONFIG_CACHE"

ensure_typescript_deps() {
  if [ ! -d "$ROOTPATH/typescript/node_modules" ]; then
    (cd "$ROOTPATH/typescript" && run_cmd npm ci --ignore-scripts)
  fi
}

ensure_python_test_deps() {
  if python3 -c 'import pytest, build, twine, setuptools' >/dev/null 2>&1; then
    return
  fi
  local venv="${AFDATA_PYVENV:-$ROOTPATH/python/.venv}"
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

bash_sources() {
  afdata_cli file list "$ROOTPATH" --recursive --suffix .sh \
    --exclude-dir target --exclude-dir node_modules --exclude-dir .venv --exclude-dir .git \
    --raw --to lines
}

run_shellcheck() {
  call_child "$SCRIPT_DIR/install-shellcheck.sh" --check "$ROOTPATH"
}

check_doc_afdata_substitutions() {
  local hits
  hits="$(grep -rnE '"\$\(afdata ' --include='*.md' "$ROOTPATH/docs" "$ROOTPATH/skills" \
    | grep -vE '[A-Za-z_][A-Za-z0-9_]*="\$\(afdata ' || true)"
  if [ -n "$hits" ]; then
    afdata_error doc_afdata_substitution "Markdown substitutes the afdata CLI outside an assignment" \
      --hint "assign first, then test" --field matches --text="$hits" || return 1
  fi
}

check_doc_afdata_here_string_loops() {
  local dir file var vars hits="" found found_files=""
  local files=()
  for dir in "$ROOTPATH/docs" "$ROOTPATH/skills"; do
    found_files="$(afdata_cli file list "$dir" --recursive --suffix .md --raw --to lines)"
    if [ -n "$found_files" ]; then
      while IFS= read -r file; do
        [ -n "$file" ] || continue
        files+=("$file")
      done <<<"$found_files"
    fi
  done
  for file in ${files[@]+"${files[@]}"}; do
    vars="$(grep -E '^[[:space:]]*[A-Za-z_][A-Za-z0-9_]*="\$\(.*afdata[[:space:]]+(query|keys|paths)([[:space:]]|$)' "$file" \
      | sed -E 's/^[[:space:]]*([A-Za-z_][A-Za-z0-9_]*)=.*/\1/' | sort -u || true)"
    while IFS= read -r var; do
      [ -n "$var" ] || continue
      found="$(grep -nE "<<<[[:space:]]*\"\\$\{?${var}\}?\"" "$file" || true)"
      [ -z "$found" ] || hits="${hits}${file}: \$${var}"$'\n'"${found}"$'\n'
    done <<<"$vars"
  done
  if [ -n "$hits" ]; then
    afdata_error doc_afdata_here_string "Markdown feeds a loop from an afdata query/keys/paths variable with <<<" \
      --hint "use a file or process substitution" --field matches --text="$hits" || return 1
  fi
}

lint_other_platforms() {
  [ -z "${CI:-}" ] || return 0
  local host installed target
  host="$(rustc --print host-tuple)"
  installed="$(rustup target list --installed)"
  for target in x86_64-unknown-linux-musl x86_64-pc-windows-msvc aarch64-apple-darwin; do
    [ "$target" != "$host" ] || continue
    if afdata_test has-line - --not --text="$target" <<<"$installed"; then
      afdata_error rust_target_missing "a platform this crate ships for cannot be checked here" \
        --hint "run \`rustup target add $target\`" --field target --text="$target" || return 1
    fi
    afdata_log info "Rust clippy for another platform" --field target --text="$target"
    (cd "$ROOTPATH" && run_cmd cargo clippy --quiet --all-targets --all-features --target "$target" -- -D warnings)
  done
}

run_static() {
  (cd "$ROOTPATH" && run_cmd python3 scripts/generate_slug_table.py --check)
  afdata_log info "Rust (fmt + clippy)"
  (cd "$ROOTPATH" && run_cmd cargo fmt --all --check)
  (cd "$ROOTPATH" && run_cmd cargo clippy --all-targets --all-features -- -D warnings)
  (cd "$ROOTPATH" && run_cmd cargo clippy --quiet --no-default-features -- -D warnings)
  lint_other_platforms
  afdata_log info "Bash (syntax + ShellCheck)"
  local script found_scripts="" scripts=()
  found_scripts="$(bash_sources)"
  if [ -n "$found_scripts" ]; then
    while IFS= read -r script; do
      [ -n "$script" ] || continue
      scripts+=("$script")
    done <<<"$found_scripts"
  fi
  for script in ${scripts[@]+"${scripts[@]}"}; do
    "${OLDEST_BASH:-/bin/bash}" -n "$script"
  done
  afdata_cli shell check "$ROOTPATH/shell/afdata.sh" >/dev/null
  afdata_cli shell check --shell zsh "$ROOTPATH/shell/afdata.sh" >/dev/null
  run_shellcheck
  check_doc_afdata_substitutions
  check_doc_afdata_here_string_loops
  call_child "$SCRIPT_DIR/validate_shellcheck_stdin.sh"
  afdata_log info "Spec registry"
  call_child "$SCRIPT_DIR/validate_registry.sh"
  (cd "$ROOTPATH" && run_cmd python3 scripts/validate_doc_examples.py)
  (cd "$ROOTPATH" && run_cmd python3 scripts/validate_protocol_docs.py)
  (cd "$ROOTPATH" && run_cmd python3 scripts/validate_protocol_schema.py)
  (cd "$ROOTPATH" && run_cmd python3 scripts/validate_api_surface.py)
  call_child "$SCRIPT_DIR/validate_cli_core_boundary.sh"
  call_child "$SCRIPT_DIR/validate_cli_spec_schema.sh"
  call_child "$SCRIPT_DIR/validate_versions.sh"
  call_child "$SCRIPT_DIR/sync_offline_assets.sh" --check
  call_child "$SCRIPT_DIR/validate_no_binaries.sh"
  afdata_log info "Go (gofmt + compile)"
  unformatted_go="$(
    cd "$ROOTPATH/go" &&
      find . -name '*.go' -type f -print0 | xargs -0 gofmt -l
  )"
  if [ -n "$unformatted_go" ]; then
    afdata_error go_unformatted "Go files need formatting" --hint "run gofmt -w on them" \
      --field files --text="$unformatted_go" || exit 1
  fi
  (cd "$ROOTPATH/go" && run_cmd go test -run '^$' ./...)
  afdata_log info "Python (syntax)"
  (cd "$ROOTPATH/python" && run_cmd --quiet python3 -m compileall agent_first_data tests)
  afdata_log info "TypeScript (typecheck)"
  ensure_typescript_deps
  (cd "$ROOTPATH/typescript" && run_cmd npx tsc --noEmit)
}

run_unit() {
  afdata_log info "Rust (tests)"
  (cd "$ROOTPATH" && run_cmd cargo test --lib --tests)
  (cd "$ROOTPATH" && run_cmd cargo test --lib --test document_symlinks --no-default-features)
  (cd "$ROOTPATH" && run_cmd cargo test --lib --no-default-features --features cli)
  (cd "$ROOTPATH" && run_cmd cargo test --lib --no-default-features --features tracing)
  (cd "$ROOTPATH" && run_cmd cargo test --lib --no-default-features --features stream-redirect)
  (cd "$ROOTPATH" && run_cmd cargo test --all-features)
  (cd "$ROOTPATH" && run_cmd cargo test --example agent_cli --no-default-features --features cli)

  local backend
  for backend in file slug yaml toml dotenv ini markdown plist skill skill-admin schema-validate schemars; do
    afdata_log info "Rust feature alone" --field feature --text="$backend"
    (cd "$ROOTPATH" && run_cmd cargo clippy --quiet --no-default-features --features "$backend" -- -D warnings)
  done
  afdata_log info "Go (tests)"
  (cd "$ROOTPATH/go" && run_cmd go test -count=1 -v ./...)
  afdata_log info "Python (tests)"
  (cd "$ROOTPATH/python" && PYTHONPATH=. run_cmd "$PYTOOL" -m pytest tests/ -v)
  afdata_log info "TypeScript (tests)"
  ensure_typescript_deps
  (cd "$ROOTPATH/typescript" && run_cmd npm test)
}

run_package() {
  afdata_log info "Rust (package)"
  rust_package_list="$(cd "$ROOTPATH" && cargo package --allow-dirty --no-verify --list)"
  for asset in \
    shell/afdata.sh \
    shell/afdata.ps1 \
    spec/suffix-registry-v2.json \
    spec/slug-character-table-v1.json \
    spec/protocol-v1-event.schema.json \
    spec/cli-help-v3.schema.json \
    spec/cli-help-v4.schema.json \
    spec/plan-v1.schema.json \
    spec/cli-spec-v3.schema.json \
    skills/agent-first-data/SKILL.md \
    skills/agent-first-data/references/bash.md \
    skills/agent-first-data/references/workflows.md \
    skills/agent-first-data/references/guarded.md \
    skills/agent-first-data/references/cli-protocol.md \
    skills/agent-first-data/references/documents.md \
    skills/agent-first-data/references/naming-output.md \
    skills/agent-first-data/references/suffix-registry-v2.json \
    skills/agent-first-data/references/protocol-v1-event.schema.json \
    skills/agent-first-data/references/cli-help-v4.schema.json \
    skills/agent-first-data/references/plan-v1.schema.json \
    skills/agent-first-data/references/cli-spec-v3.schema.json
  do
    if afdata_test has-line - --not --text="$asset" <<<"$rust_package_list"; then
      afdata_error package_asset_missing "the Rust package lacks an offline asset" \
        --field asset --text="$asset" || exit 1
    fi
  done
  rust_smoke="$(make_temp_dir)"
  (cd "$ROOTPATH" && run_cmd --quiet cargo install --path . --root "$rust_smoke/cargo-root" --locked --features skill-admin)
  if [ -x "$rust_smoke/cargo-root/bin/afdata.exe" ]; then
    afdata_bin="$rust_smoke/cargo-root/bin/afdata.exe"
  else
    afdata_bin="$rust_smoke/cargo-root/bin/afdata"
  fi
  "$afdata_bin" --version >/dev/null
  "$afdata_bin" shell bash > "$rust_smoke/afdata.sh"
  afdata_cli assert same-bytes "$ROOTPATH/shell/afdata.sh" "$rust_smoke/afdata.sh" >/dev/null
  "$afdata_bin" shell zsh > "$rust_smoke/afdata.zsh"
  afdata_cli assert same-bytes "$ROOTPATH/shell/afdata.sh" "$rust_smoke/afdata.zsh" >/dev/null
  "$afdata_bin" shell powershell > "$rust_smoke/afdata.ps1"
  afdata_cli assert same-bytes "$ROOTPATH/shell/afdata.ps1" "$rust_smoke/afdata.ps1" >/dev/null
  "$afdata_bin" --docs > "$rust_smoke/cli.md"
  afdata_cli assert same-bytes "$ROOTPATH/docs/cli.md" "$rust_smoke/cli.md" >/dev/null
  "$afdata_bin" skill validate "$ROOTPATH/skills/agent-first-data"
  "$afdata_bin" skill install --skills-dir "$rust_smoke/skills" --force >/dev/null
  local src_file found_skill_files="" skill_files=()
  found_skill_files="$(afdata_cli file list "$ROOTPATH/skills/agent-first-data" --recursive --raw --to lines)"
  if [ -n "$found_skill_files" ]; then
    while IFS= read -r src_file; do
      [ -n "$src_file" ] || continue
      skill_files+=("$src_file")
    done <<<"$found_skill_files"
  fi
  for src_file in ${skill_files[@]+"${skill_files[@]}"}; do
    rel="${src_file#"$ROOTPATH/skills/agent-first-data/"}"
    if [ ! -f "$rust_smoke/skills/agent-first-data/$rel" ]; then
      afdata_error skill_asset_missing "skill install did not bundle a file" \
        --field path --text="$rel" || exit 1
    fi
  done
  mkdir -p "$rust_smoke/lib/src"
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

  afdata_log info "Python (package)"
  py_out="$(make_temp_dir)"
  had_py_build=0
  had_py_egg=0
  [ -d "$ROOTPATH/python/build" ] && had_py_build=1
  compgen -G "$ROOTPATH/python/*.egg-info" >/dev/null && had_py_egg=1
  (cd "$ROOTPATH/python" && run_cmd "$PYTOOL" -m build --no-isolation --outdir "$py_out")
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
    for egg_info in "$ROOTPATH/python"/*.egg-info; do
      [ -e "$egg_info" ] || continue
      afdata_cli file remove "$egg_info" --under "$ROOTPATH/python" >/dev/null
    done
  fi

  afdata_log info "TypeScript (package)"
  ensure_typescript_deps
  ts_pack_json="$(cd "$ROOTPATH/typescript" && npm run build >/dev/null && npm pack --dry-run --json)"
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
  ts_smoke="$(make_temp_dir)"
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
  go_smoke="$(make_temp_dir)"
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
  (cd "$ROOTPATH" && AFDATA_PYTOOL="$PYTOOL" run_cmd "$PYTOOL" tests/cli_e2e.py)
  afdata_log info "Closed reader is success in every SDK"
  AFDATA_PYTOOL="$PYTOOL" call_child "$ROOTPATH/tests/closed_reader_e2e.sh"
  afdata_log info "Shell helpers (Bash + Zsh + PowerShell)"
  (cd "$ROOTPATH" && run_cmd "$PYTOOL" tests/shell_helpers_fixture.py)
  bash "$ROOTPATH/tests/bash_e2e.sh"
  local oldest="${OLDEST_BASH:-/bin/bash}" shim
  # shellcheck disable=SC2016
  if [ "$("$oldest" -c 'echo "$BASH_VERSION"')" != "$(bash -c 'echo "$BASH_VERSION"')" ]; then
    shim="$(make_temp_dir)"
    ln -s "$oldest" "$shim/bash"
    afdata_log info "Shell helpers on the oldest Bash"
    PATH="$shim:$PATH" bash "$ROOTPATH/tests/bash_e2e.sh"
  fi
  afdata_log info "Help formats describe one surface"
  call_child "$SCRIPT_DIR/validate_help_formats_agree.sh" "$AFDATA_BIN"
}

run_bench() {
  afdata_log info "Rust formatter/redaction baselines"
  (cd "$ROOTPATH" && run_cmd cargo run --release --example afdata_bench --quiet)
}

remove_ts_dist=false
if [ "$mode" = "unit" ] || [ "$mode" = "e2e" ] || [ "$mode" = "all" ]; then
  [ -d "$ROOTPATH/typescript/dist" ] || remove_ts_dist=true
  ensure_python_test_deps
fi

case "$mode" in
  go)
    (cd "$ROOTPATH/go" && run_cmd go test -count=1 ./...)
    ;;
  static)
    run_static
    ;;
  rust)
    (cd "$ROOTPATH" && run_cmd cargo test --no-fail-fast --lib --tests)
    ;;
  bash)
    (cd "$ROOTPATH" && run_cmd "$PYTOOL" tests/shell_helpers_fixture.py)
    bash "$ROOTPATH/tests/bash_e2e.sh"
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
      afdata_error trash_test_unsupported "The trash test needs the trash command of macOS" || exit 1
    fi
    (cd "$ROOTPATH" && run_cmd cargo test --test cli_file trash_reaches_the_macos_trash -- --ignored --exact)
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
