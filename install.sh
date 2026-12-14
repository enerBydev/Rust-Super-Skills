#!/usr/bin/env bash
# Install Rust-Super-Skills into an agent layout.
#
# Builds (or reuses) the `ruststack` binary, optionally verifies its SHA-256,
# and runs `ruststack install`. Nothing is installed globally unless --global is
# passed.
#
# Usage: ./install.sh [options]
#
# Options:
#   --target LIST        all, opencode, claude, codex, gemini, cursor, copilot
#                        (default: all)
#   --dest DIR           destination root (default: the project root)
#   --global             install into each CLI's global config directory
#   --link               symlink instead of copying (Unix)
#   --with-references    copy the knowledge snapshot
#   --with-cli           ship the ruststack binary inside the pack
#   --hooks              merge prompt-hook settings into each CLI config
#   --max-bundle-bytes N byte budget for the snapshot
#   --force              overwrite differing files
#   --check              verify an existing install instead of writing
#   --bin PATH           use this ruststack binary instead of building
#   --sha256 HEX         expected SHA-256 of the binary (verified before use)
#   --dry-run            print the commands without running them
#   -h, --help           show this help
#
# Environment:
#   CARGO_TARGET_DIR     cargo target directory (default: ./target)
#   RUSTSTACK_BIN        same as --bin
#   RUSTSTACK_SHA256     same as --sha256
set -euo pipefail
cd "$(dirname "$0")"

usage() {
    sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'
}

die() {
    echo "install.sh: $*" >&2
    exit 2
}

target=all
dest=""
global=0
link=0
with_references=0
with_cli=0
hooks=0
max_bundle_bytes=""
force=0
check=0
bin="${RUSTSTACK_BIN:-}"
expected_sha="${RUSTSTACK_SHA256:-}"
dry_run=0

while [ $# -gt 0 ]; do
    case "$1" in
        --target) [ $# -ge 2 ] || die "--target requires a value"; target="$2"; shift 2 ;;
        --dest) [ $# -ge 2 ] || die "--dest requires a value"; dest="$2"; shift 2 ;;
        --global) global=1; shift ;;
        --link) link=1; shift ;;
        --with-references) with_references=1; shift ;;
        --with-cli) with_cli=1; shift ;;
        --hooks) hooks=1; shift ;;
        --max-bundle-bytes) [ $# -ge 2 ] || die "--max-bundle-bytes requires a value"; max_bundle_bytes="$2"; shift 2 ;;
        --force) force=1; shift ;;
        --check) check=1; shift ;;
        --bin) [ $# -ge 2 ] || die "--bin requires a value"; bin="$2"; shift 2 ;;
        --sha256) [ $# -ge 2 ] || die "--sha256 requires a value"; expected_sha="$2"; shift 2 ;;
        --dry-run) dry_run=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1" ;;
    esac
done

install_args=(install --target "$target")
if [ -n "$dest" ]; then install_args+=(--dest "$dest"); fi
if [ -n "$max_bundle_bytes" ]; then install_args+=(--max-bundle-bytes "$max_bundle_bytes"); fi
if [ "$global" = 1 ]; then install_args+=(--global); fi
if [ "$link" = 1 ]; then install_args+=(--link); fi
if [ "$with_references" = 1 ]; then install_args+=(--with-references); fi
if [ "$with_cli" = 1 ]; then install_args+=(--with-cli); fi
if [ "$hooks" = 1 ]; then install_args+=(--hooks); fi
if [ "$force" = 1 ]; then install_args+=(--force); fi
if [ "$check" = 1 ]; then install_args+=(--check); fi

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        echo "install.sh: no SHA-256 tool found (need sha256sum or shasum)" >&2
        return 1
    fi
}

if [ -z "$bin" ]; then
    target_dir="${CARGO_TARGET_DIR:-target}"
    bin="$target_dir/release/ruststack"
    if [ "$dry_run" = 1 ]; then
        echo "+ cargo build --release -p ruststack"
    else
        cargo build --release -p ruststack
    fi
fi

if [ "$dry_run" = 0 ]; then
    if [ ! -x "$bin" ]; then
        echo "install.sh: binary not found or not executable: $bin" >&2
        exit 1
    fi
    actual_sha="$(sha256_of "$bin")"
    if [ -n "$expected_sha" ]; then
        expected_sha="$(printf '%s' "$expected_sha" | tr 'A-F' 'a-f')"
        if [ "$actual_sha" != "$expected_sha" ]; then
            echo "install.sh: SHA-256 mismatch for $bin" >&2
            echo "  expected: $expected_sha" >&2
            echo "  actual:   $actual_sha" >&2
            exit 1
        fi
        echo "install.sh: SHA-256 verified: $actual_sha"
    else
        echo "install.sh: binary SHA-256: $actual_sha (pass --sha256 to pin it)"
    fi
fi

echo "+ $bin ${install_args[*]}"
if [ "$dry_run" = 0 ]; then
    exec "$bin" "${install_args[@]}"
fi
