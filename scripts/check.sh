#!/usr/bin/env bash
# Every check of CI (.github/workflows/ci.yml): the quick checks, the generated WIT, and the
# tests (the generator, the manifest, and the layer's suites against the fake host: conformance
# of every function through WebAssembly, the sandbox suite, versions and the C SDK, which runs
# when WASI_SDK_PATH points to wasi-sdk).
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/quick-check.sh
# The checked-in WIT matches the plugin ABI the build pins, and parses.
cargo run --locked --quiet -p soulshale-wasm-gen -- --check wit
cargo test --locked --workspace --exclude soulshale-wasm-guest --exclude soulshale-wasm-example-hello \
    --exclude soulshale-wasm-conformance --exclude soulshale-wasm-test-hostile --no-fail-fast
