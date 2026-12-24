#!/usr/bin/env bash
# The fast checks: the ABI name prefix, formatting and clippy, for the native crates and for the
# guest crates on wasm32-wasip2. Keep in sync with scripts/check.sh and .github/workflows/ci.yml.
set -euo pipefail
cd "$(dirname "$0")/.."

bash scripts/names.sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --target wasm32-wasip2 -p soulshale-wasm-guest -p soulshale-wasm-example-hello \
    -p soulshale-wasm-conformance -p soulshale-wasm-test-hostile \
    -p soulshale-wasm-test-worlds -p soulshale-wasm-test-calls -- -D warnings
