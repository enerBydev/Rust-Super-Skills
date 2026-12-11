#!/usr/bin/env bash
# Large-corpus benchmark for ruststack (backlog item I4).
#
# Generates a synthetic knowledge snapshot (~500 MB by default) under /tmp -
# never inside the repository - then times the commands that walk it:
# `index`, `validate`, `search` and `scan`.
#
# Usage:
#   scripts/bench-corpus.sh [size-mb] [corpus-dir]
#
# Environment:
#   CARGO_TARGET_DIR  build directory (default: <repo>/target)
#   RUSTSTACK_BIN     benchmark an existing binary instead of building one
#   RUNS              timed repetitions per command (default 3; best is shown)
#
# The corpus is deterministic: the same size produces the same layout, so
# before/after numbers are comparable. It is plain ASCII Markdown, which
# exercises the ASCII fast paths but not the Unicode fallbacks. Timings
# depend on the machine, its load and the page cache: compare runs on the
# same machine, and treat the absolute milliseconds as indicative only.
#
# Every benchmarked command must exit 0; a failure aborts the run instead of
# being silently timed.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SIZE_MB="${1:-500}"
CORPUS="${2:-/tmp/opencode/ruststack-corpus}"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
BIN="${RUSTSTACK_BIN:-$TARGET_DIR/release/ruststack}"
RUNS="${RUNS:-3}"

if [ ! -x "$BIN" ]; then
  echo "building ruststack (release)..." >&2
  (cd "$REPO_ROOT" && cargo build --release -p ruststack >&2)
fi

# ── corpus ──────────────────────────────────────────────────────────────────
rm -rf "$CORPUS"
mkdir -p "$CORPUS"
cp "$REPO_ROOT/SKILL.md" "$CORPUS/"
cp -r "$REPO_ROOT/skills" "$REPO_ROOT/adapters" "$REPO_ROOT/evals" \
  "$REPO_ROOT/sources" "$CORPUS/"
mkdir -p "$CORPUS/.ruststack"
printf '{"version":1,"sources":{}}\n' >"$CORPUS/.ruststack/lock.json"

# One 64 KiB block of realistic Rust documentation prose, repeated to build
# each reference file. A few common terms ("signal", "borrow checker") make
# hit-heavy searches measurable.
BLOCK="$(mktemp)"
trap 'rm -f "$BLOCK"' EXIT
{
  i=0
  while [ "$(wc -c <"$BLOCK")" -lt 65536 ]; do
    i=$((i + 1))
    cat <<EOF
## Section $i

The borrow checker rejects aliasing mutable references, so the compiler
forces the owner to prove uniqueness before handing out \`&mut\`. Async
runtimes schedule futures on a work-stealing executor; cancellation is
cooperative and a dropped future stops at the next await point.

\`\`\`rust
fn handler() -> impl IntoResponse {
    let signal = use_signal(|| 0);
    axum::Json(serde_json::json!({ "value": signal }))
}
\`\`\`

SQLx migrations run inside a transaction; diesel and seaorm expose their
own query builders. Cargo workspaces share a lockfile, clippy lints gate
CI, and miri catches undefined behaviour that the type system misses.

EOF
  done
} >"$BLOCK"
BLOCK_BYTES=$(wc -c <"$BLOCK")

DOMAINS=(core async web ui data tooling meta)
SOURCES=(rust-book async-book axum dioxus-docs sqlx cargo-book api-guidelines)
FILES_PER_SOURCE=$(((SIZE_MB * 1024 * 1024) / (BLOCK_BYTES * 8) / ${#DOMAINS[@]} / ${#SOURCES[@]} + 1))

for domain in "${DOMAINS[@]}"; do
  for source in "${SOURCES[@]}"; do
    dir="$CORPUS/references/$domain/$source"
    mkdir -p "$dir"
    for ((file = 0; file < FILES_PER_SOURCE; file++)); do
      out="$dir/doc-$file.md"
      printf '# %s/%s doc %s\n\n' "$domain" "$source" "$file" >"$out"
      for ((repeat = 0; repeat < 8; repeat++)); do
        cat "$BLOCK" >>"$out"
      done
    done
  done
done

echo "corpus: $(du -sh "$CORPUS" | cut -f1), $(find "$CORPUS/references" -type f | wc -l) reference files in $CORPUS"
echo "binary: $BIN"
echo

# ── timing ─────────────────────────────────────────────────────────────────
now_us() {
  if [ -n "${EPOCHREALTIME:-}" ]; then
    echo "${EPOCHREALTIME/./}"
  else
    echo $(($(date +%s) * 1000000))
  fi
}

bench() {
  local label="$1"
  shift
  local best="" i start end elapsed
  if ! "$@" >/dev/null 2>&1; then
    echo "benchmark command failed: $*" >&2
    exit 1
  fi
  for ((i = 0; i < RUNS; i++)); do
    start=$(now_us)
    if ! "$@" >/dev/null 2>&1; then
      echo "benchmark command failed: $*" >&2
      exit 1
    fi
    end=$(now_us)
    elapsed=$(((end - start) / 1000))
    if [ -z "$best" ] || [ "$elapsed" -lt "$best" ]; then
      best=$elapsed
    fi
  done
  printf '%-42s %8s ms\n' "$label" "$best"
}

# Write the generated manifests once so `index --check` measures the read path.
"$BIN" --root "$CORPUS" index >/dev/null

bench "index --check" "$BIN" --root "$CORPUS" index --check
bench "validate" "$BIN" --root "$CORPUS" validate
bench "search: absent term (full scan)" "$BIN" --root "$CORPUS" search zqzqzq --limit 0
bench "search: common term (100k hits cap)" "$BIN" --root "$CORPUS" search signal --limit 100000
bench "search: common term (default limit)" "$BIN" --root "$CORPUS" search signal
bench "scan" "$BIN" --root "$CORPUS" scan
