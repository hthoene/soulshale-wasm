#!/usr/bin/env bash
# Every check of CI (.github/workflows/ci.yml), or one part of them; CI runs each part as a job:
#
#   scripts/check.sh          everything, one part after the other
#   scripts/check.sh lint     the quick checks, the generated WIT and SDK code
#   scripts/check.sh tests    every test but those of the SDKs, in three parts that CI runs side by
#                             side: tests-layer (the built layer in a real plugin host), tests-waits
#                             (guests that wait, hang or crash) and tests-rest (all others: the
#                             generator, the manifest, the tool, the conformance of every function
#                             through WebAssembly, versions)
#   scripts/check.sh sdks     the Go bindings and the tests of the SDKs: C when WASI_SDK_PATH
#                             points to wasi-sdk, Go with componentize-go, C# with the .NET SDK,
#                             Java with a JDK and Gradle; SOULSHALE_SDK_TESTS=require makes a
#                             missing Go, .NET or Java toolchain fail
#   scripts/check.sh windows  what differs on Windows: the access list of the compiled code's
#                             folder, and the folders and files of the plugins (not in "everything")
set -euo pipefail
cd "$(dirname "$0")/.."

# The files in crates/*/tests of each part. `tests-rest` runs every file no other part names, so
# that a new one always runs.
layer=(calls translations worlds)
waits=(backlog busy ending sandbox waiting)
sdk=(c_sdk dotnet_sdk go_sdk java_sdk)

# Always the same packages: with others, Cargo would build dependencies with other features.
run_tests() {
    cargo test --locked --workspace --exclude soulshale-wasm-guest \
        --exclude soulshale-wasm-example-hello --exclude soulshale-wasm-conformance \
        --exclude soulshale-wasm-test-hostile --exclude soulshale-wasm-test-worlds \
        --exclude soulshale-wasm-test-calls \
        --no-fail-fast "$@"
}

# The arguments that choose the test files `$@`.
files() {
    printf -- '--test\n%s\n' "$@"
}

# What the tests build themselves, in the background while Cargo builds the tests: they find it
# finished. The same commands as in crates/host/tests/common/mod.rs; a failure shows in the test
# that needs it.
target="${CARGO_TARGET_DIR:-$PWD/target}"
guest() {
    cargo build -q --release --target wasm32-wasip2 --target-dir "$target/guest-tests" -p "$1" || true
}
native() {
    CARGO_PROFILE_DEV_DEBUG=0 cargo build -q --target-dir "$target/layer-tests" -p "$1" || true
}

# Runs the tests `$@`; none starts before the background is done, as some measure time.
after_background() {
    local built=0
    run_tests --no-run "$@" || built=$?
    wait
    [ "$built" = 0 ] || return "$built"
    run_tests "$@"
}

lint() {
    scripts/quick-check.sh
    # The checked-in WIT and the SDKs' generated code match the plugin ABI the build pins.
    cargo run --locked --quiet -p soulshale-wasm-gen -- --check
}

tests_layer() {
    { guest soulshale-wasm-test-calls; guest soulshale-wasm-test-worlds; } &
    { native soulshale-wasm; native soulshale-wasm-test-worlds; } &
    mapfile -t args < <(files "${layer[@]}")
    after_background "${args[@]}"
}

tests_waits() {
    guest soulshale-wasm-test-hostile &
    mapfile -t args < <(files "${waits[@]}")
    after_background "${args[@]}"
}

tests_rest() {
    local file name rest=()
    for file in crates/*/tests/*.rs crates/*/tests/*/main.rs; do
        [ -e "$file" ] || continue
        name=$(basename "${file%/main.rs}" .rs)
        case " ${layer[*]} ${waits[*]} ${sdk[*]} " in
            *" $name "*) ;;
            *) rest+=("$name") ;;
        esac
    done
    guest soulshale-wasm-test-hostile &
    mapfile -t args < <(files "${rest[@]}")
    local failed=0
    after_background --lib --bins "${args[@]}" || failed=1
    run_tests --doc || failed=1
    return "$failed"
}

sdks() {
    # The checked-in Go bindings match the WIT.
    if [ "${SOULSHALE_SDK_TESTS:-}" = require ] || command -v componentize-go >/dev/null; then
        sdk/go/bindings.sh --check
    fi
    # The longest of their builds, like the guests above.
    if command -v dotnet >/dev/null; then
        mkdir -p "$target"
        { sdk/dotnet/build.sh examples/hello-dotnet/HelloDotnet.csproj "$target/hello-dotnet.wasm" || true; } &
    fi
    mapfile -t args < <(files "${sdk[@]}")
    after_background "${args[@]}"
}

windows() {
    guest soulshale-wasm-test-hostile &
    local args=(--locked -p soulshale-wasm --lib --test approvals --test limits --test released)
    local built=0
    cargo test "${args[@]}" --no-run || built=$?
    wait
    [ "$built" = 0 ] || return "$built"
    cargo test "${args[@]}" --no-fail-fast
}

case "${1:-all}" in
    all) lint; tests_layer; tests_waits; tests_rest; sdks ;;
    tests) tests_layer; tests_waits; tests_rest ;;
    tests-layer | tests-waits | tests-rest) "${1/-/_}" ;;
    lint | sdks | windows) "$1" ;;
    *) echo "usage: scripts/check.sh [lint|tests|tests-layer|tests-waits|tests-rest|sdks|windows]" >&2; exit 2 ;;
esac
