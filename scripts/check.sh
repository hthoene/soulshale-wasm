#!/usr/bin/env bash
# Every check of CI (.github/workflows/ci.yml), or one part of them; CI runs each part as a job:
#
#   scripts/check.sh          everything, one part after the other
#   scripts/check.sh lint     the quick checks, the generated WIT and SDK code
#   scripts/check.sh tests    every test but those of the SDKs: the generator, the manifest, and
#                             the layer's suites against the fake host (conformance of every
#                             function through WebAssembly, the sandbox suite, versions)
#   scripts/check.sh sdks     the Go bindings and the tests of the SDKs: C when WASI_SDK_PATH
#                             points to wasi-sdk, Go with componentize-go, C# with the .NET SDK,
#                             Java with a JDK and Gradle; SOULSHALE_SDK_TESTS=require makes a
#                             missing Go, .NET or Java toolchain fail
set -euo pipefail
cd "$(dirname "$0")/.."

# The tests of the SDKs by their name. `tests` skips exactly what `sdks` runs, over the same
# packages, so that every test runs in one of the two.
sdk_tests=_plugin_runs_as_a_component

run_tests() {
    cargo test --locked --workspace --exclude soulshale-wasm-guest \
        --exclude soulshale-wasm-example-hello --exclude soulshale-wasm-conformance \
        --exclude soulshale-wasm-test-hostile --exclude soulshale-wasm-test-worlds \
        --exclude soulshale-wasm-test-calls \
        --no-fail-fast "$@"
}

lint() {
    scripts/quick-check.sh
    # The checked-in WIT and the SDKs' generated code match the plugin ABI the build pins.
    cargo run --locked --quiet -p soulshale-wasm-gen -- --check wit
}

tests() {
    run_tests -- --skip "$sdk_tests"
}

sdks() {
    # The checked-in Go bindings match the WIT.
    if [ "${SOULSHALE_SDK_TESTS:-}" = require ] || command -v componentize-go >/dev/null; then
        sdk/go/bindings.sh --check
    fi
    run_tests -- "$sdk_tests"
}

case "${1:-all}" in
    all) lint; tests; sdks ;;
    lint | tests | sdks) "$1" ;;
    *) echo "usage: scripts/check.sh [lint|tests|sdks]" >&2; exit 2 ;;
esac
