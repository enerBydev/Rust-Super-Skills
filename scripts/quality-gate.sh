#!/usr/bin/env bash
# Local quality gate: the CI checks that can run in one local checkout.
# Supply-chain checks (cargo deny/audit) and the multi-OS matrix stay in CI.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "== fmt =="
cargo fmt --all -- --check

echo "== clippy =="
cargo clippy --workspace --all-targets -- -D warnings

echo "== test =="
cargo test --workspace

echo "== probe harness =="
scripts/probe-agents.sh --self-test

echo "== coverage =="
if cargo llvm-cov --version >/dev/null 2>&1; then
    cargo llvm-cov --workspace --fail-under-lines 80 --summary-only
else
    echo "warning: cargo-llvm-cov is not installed; skipping the 80% coverage gate" >&2
    echo "         install it with: cargo install cargo-llvm-cov --locked" >&2
fi

echo "== validate =="
cargo run -q -p ruststack -- validate

echo "== index =="
cargo run -q -p ruststack -- index --check

echo "== notice =="
cargo run -q -p ruststack -- notice --check

echo "== capabilities =="
cargo run -q -p ruststack -- capabilities --check

echo "== eval =="
cargo run -q -p ruststack -- eval

echo "== verify =="
cargo run -q -p ruststack -- verify

echo "== lint =="
cargo run -q -p ruststack -- lint

echo "== scan =="
cargo run -q -p ruststack -- scan --strict

echo "== doc =="
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

echo "== doctor =="
cargo run -q -p ruststack -- doctor

echo "quality gate: OK"
