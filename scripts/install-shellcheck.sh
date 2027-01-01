#!/bin/bash
# Provision the one ShellCheck version this project's checks are defined
# against, and own the version number so nothing else has to repeat it.
#
# This file is mirrored verbatim into every spore that runs the check in its own
# CI, and the copies are compared byte for byte, so nothing in it may depend on
# where it sits.

set -euo pipefail

AFDATA="${AFDATA_BIN:-afdata}"
SHELLCHECK_VERSION=0.11.0

emit_log() {
  "$AFDATA" emit log "$@"
}

emit_result() {
  "$AFDATA" emit result "$@"
}

emit_error() {
  "$AFDATA" emit error "$@" || :
}

cache_dir() {
  local root="${SHELLCHECK_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/agentfirstkit}"
  printf '%s\n' "$root/shellcheck-$SHELLCHECK_VERSION"
}

asset_name() {
  local kernel machine
  kernel="$(uname -s)"
  machine="$(uname -m)"
  case "$kernel" in
    Linux) kernel=linux ;;
    Darwin) kernel=darwin ;;
    *)
      printf 'unsupported\n'
      return 0
      ;;
  esac
  case "$machine" in
    x86_64 | amd64) machine=x86_64 ;;
    arm64 | aarch64) machine=aarch64 ;;
    *)
      printf 'unsupported\n'
      return 0
      ;;
  esac
  printf 'shellcheck-v%s.%s.%s.tar.gz\n' "$SHELLCHECK_VERSION" "$kernel" "$machine"
}

binary_version() {
  local report line
  report="$("$1" --version)" || return
  while IFS= read -r line; do
    case "$line" in
      "version: "*)
        printf '%s\n' "${line#version: }"
        return 0
        ;;
    esac
  done <<<"$report"
  emit_error shellcheck_version_unreadable "$1 did not report a version"
  return 1
}

install() {
  local dir binary asset url
  dir="$(cache_dir)"
  binary="$dir/shellcheck"
  if [ -x "$binary" ]; then
    printf '%s\n' "$binary"
    return 0
  fi

  asset="$(asset_name)"
  if [ "$asset" = unsupported ]; then
    emit_error shellcheck_unsupported_platform \
      "no pinned ShellCheck build for $(uname -s)/$(uname -m)" \
      --hint "the Linux and macOS legs check the same files"
    return 1
  fi

  url="https://github.com/koalaman/shellcheck/releases/download/v$SHELLCHECK_VERSION/$asset"
  emit_log info "Provisioning ShellCheck $SHELLCHECK_VERSION from $url"
  mkdir -p "$dir"
  curl -fsSL --retry 6 --retry-all-errors "$url" -o "$dir/$asset" || return
  tar -xzf "$dir/$asset" -C "$dir" --strip-components=1 || return
  "$AFDATA" file remove "$dir/$asset" --under "$dir" >/dev/null || return
  if [ ! -x "$binary" ]; then
    emit_error shellcheck_archive_invalid "$asset did not contain a shellcheck binary"
    return 1
  fi
  local got
  got="$(binary_version "$binary")" || return
  if [ "$got" != "$SHELLCHECK_VERSION" ]; then
    emit_error shellcheck_version_mismatch \
      "downloaded ShellCheck reports $got, expected $SHELLCHECK_VERSION"
    return 1
  fi
  printf '%s\n' "$binary"
}

resolve_for_check() {
  local binary found
  binary="$(cache_dir)/shellcheck"
  if [ ! -x "$binary" ]; then
    if command -v shellcheck >/dev/null 2>&1; then
      binary=shellcheck
    else
      case "$(uname -s)" in
        Linux | Darwin)
          emit_error shellcheck_missing \
            "ShellCheck $SHELLCHECK_VERSION is required and was not found" \
            --hint "install it (e.g. brew install shellcheck), or run $0 --install to fetch the pinned build"
          return 1
          ;;
        *)
          printf 'skip\n'
          return 0
          ;;
      esac
    fi
  fi
  found="$(binary_version "$binary")" || return
  if [ "$found" != "$SHELLCHECK_VERSION" ]; then
    emit_error shellcheck_version_drift \
      "ShellCheck $found is installed, but these checks are defined against $SHELLCHECK_VERSION" \
      --hint "upgrade to $SHELLCHECK_VERSION, or, if $found is the newer one, move the pin in this file and re-run"
    return 1
  fi
  printf '%s\n' "$binary"
}

shell_scripts() {
  "$AFDATA" file list "$1" --recursive --suffix .sh \
    --exclude-dir .git --exclude-dir target --exclude-dir node_modules \
    --exclude-dir .venv --exclude-dir dist --exclude-dir build \
    --exclude-dir __pycache__ --raw --to lines
}

check() {
  local root="${1:-.}"
  local binary file files=()
  binary="$(resolve_for_check)" || return 1
  if [ "$binary" = skip ]; then
    emit_result "ShellCheck skipped on $(uname -s): the Linux and macOS runs check the same files"
    return 0
  fi

  local found_scripts=""
  found_scripts="$(shell_scripts "$root")" || return 1
  if [ -n "$found_scripts" ]; then
    while IFS= read -r file; do
      [ -n "$file" ] || continue
      files+=("$file")
    done <<<"$found_scripts"
  fi

  if [ "${#files[@]}" -eq 0 ]; then
    emit_result "ShellCheck: no shell scripts under $root"
    return 0
  fi
  if ! "$binary" -x ${files[@]+"${files[@]}"} </dev/null >&2; then
    emit_error shellcheck_failed "ShellCheck reported findings" \
      --hint "fix the findings listed above"
    return 1
  fi
  emit_result "ShellCheck $SHELLCHECK_VERSION clean: ${#files[@]} script(s)"
}

print_version=false
print_path=false
install_pinned=false
check_tree=false
check_root=""
modes=0

while [ "$#" -gt 0 ]; do
  case "$1" in
    --help)
      printf 'Usage: install-shellcheck.sh [--print-version | --print-path | --install | --check [ROOT]]\n'
      exit 0
      ;;
    --print-version)
      print_version=true
      modes=$((modes + 1))
      shift
      ;;
    --print-path)
      print_path=true
      modes=$((modes + 1))
      shift
      ;;
    --install)
      install_pinned=true
      modes=$((modes + 1))
      shift
      ;;
    --check)
      check_tree=true
      modes=$((modes + 1))
      shift
      ;;
    --)
      shift
      break
      ;;
    -*)
      emit_error cli_unknown_argument "unknown option: $1"
      exit 1
      ;;
    *)
      if [ -n "$check_root" ]; then
        emit_error cli_error "unexpected positional argument"
        exit 1
      fi
      check_root="$1"
      shift
      ;;
  esac
done

if [ "$#" -gt 0 ]; then
  if [ "$#" -gt 1 ] || [ -n "$check_root" ]; then
    emit_error cli_error "unexpected positional argument"
    exit 1
  fi
  check_root="$1"
fi

if [ "$modes" -gt 1 ]; then
  emit_error cli_error "choose one of --print-version, --print-path, --install and --check"
  exit 2
fi
if [ -n "$check_root" ] && [ "$check_tree" != true ]; then
  emit_error cli_error "ROOT is only used with --check"
  exit 2
fi

if [ "$print_version" = true ]; then
  printf '%s\n' "$SHELLCHECK_VERSION"
elif [ "$print_path" = true ]; then
  printf '%s\n' "$(cache_dir)/shellcheck"
elif [ "$check_tree" = true ]; then
  check "${check_root:-.}"
elif [ "$install_pinned" = true ] || [ "$modes" -eq 0 ]; then
  install
fi
