#!/usr/bin/env bash
# Local quality gate: the exact checks CI runs.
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

echo "== validate =="
cargo run -q -p ruststack -- validate

echo "== index =="
cargo run -q -p ruststack -- index --check

echo "== notice =="
cargo run -q -p ruststack -- notice --check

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
