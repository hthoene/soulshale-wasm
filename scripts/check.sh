#!/usr/bin/env bash
# Every check of CI (.github/workflows/ci.yml): the quick checks, the generated WIT and SDK code,
# the Go bindings, and the tests (the generator, the manifest, and the layer's suites against the
# fake host: conformance of every function through WebAssembly, the sandbox suite, versions and
# the SDKs: C when WASI_SDK_PATH points to wasi-sdk, Go with componentize-go, C# with the .NET
# SDK, Java with a JDK and Gradle; SOULSHALE_SDK_TESTS=require makes a missing Go, .NET or Java
# toolchain fail).
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/quick-check.sh
# The checked-in WIT and the SDKs' generated code match the plugin ABI the build pins.
cargo run --locked --quiet -p soulshale-wasm-gen -- --check wit
# The checked-in Go bindings match the WIT.
if [ "${SOULSHALE_SDK_TESTS:-}" = require ] || command -v componentize-go >/dev/null; then
    sdk/go/bindings.sh --check
fi
cargo test --locked --workspace --exclude soulshale-wasm-guest --exclude soulshale-wasm-example-hello \
    --exclude soulshale-wasm-conformance --exclude soulshale-wasm-test-hostile --no-fail-fast
