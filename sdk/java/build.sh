#!/usr/bin/env bash
# Builds a Java plugin into a WebAssembly component.
#
#   sdk/java/build.sh <plugin project folder> <out.wasm>
#
# The project applies sdk/java/soulshale.gradle (see examples/hello-java). Needs JDK 25,
# Gradle 9 and the soulshale-wasm tool; without one on PATH it builds this checkout's. Pack
# the result with `soulshale-wasm pack <out.wasm> --manifest wasm-plugin.toml`, or run
# `gradle soulshalePlugin` in the project for both steps.
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <plugin project folder> <out.wasm>" >&2
    exit 2
fi
repo=$(cd "$(dirname "$0")/../.." && pwd)
out=$(realpath -m "$2")
tool=$(command -v soulshale-wasm || true)
if [ -z "$tool" ]; then
    cargo build -q --manifest-path "$repo/Cargo.toml" -p soulshale-wasm-pack
    tool="${CARGO_TARGET_DIR:-$repo/target}/debug/soulshale-wasm"
fi
gradle -q --console=plain -p "$1" soulshaleComponent -PsoulshaleWasm="$tool"
cp "$1/build/soulshale/component.wasm" "$out"
echo "built $out"
