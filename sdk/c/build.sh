#!/usr/bin/env bash
# The C/C++ SDK of Soulshale's WebAssembly plugins.
#
#   sdk/c/build.sh                      builds the SDK into target/sdk-c/ (include/soulshale.h,
#                                       include/soulshale_calls.h, include/soulshale_wasm.h,
#                                       lib/libsoulshale_wasm_guest.a)
#   sdk/c/build.sh plugin.c [more.c] out.wasm
#                                       also compiles C (or C++) sources into a component
#
# Needs wasi-sdk (WASI_SDK_PATH, default /opt/wasi-sdk) and Rust's wasm32-wasip2 target.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
sdk="${WASI_SDK_PATH:-/opt/wasi-sdk}"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
out="$target_dir/sdk-c"

# The guest adapter as a static library: the plugin ABI's host inside the component.
cargo rustc --quiet --manifest-path "$root/Cargo.toml" -p soulshale-wasm-guest --release \
    --target wasm32-wasip2 --features c --crate-type staticlib
mkdir -p "$out/include" "$out/lib"
cp "$target_dir/wasm32-wasip2/release/libsoulshale_wasm_guest.a" "$out/lib/"
# wit-bindgen bundles C helpers for other WASI targets (on wasip2 the Rust standard library
# has `cabi_realloc`); --whole-archive below would pull them in.
"$sdk/bin/llvm-ar" d "$out/lib/libsoulshale_wasm_guest.a" \
    wit_bindgen_cabi_realloc.o wit_bindgen_cabi_wasip3.o 2>/dev/null || true
# The C header of the ABI version the adapter is built against.
abi=$(cargo metadata --quiet --format-version 1 --manifest-path "$root/Cargo.toml" |
    python3 -c 'import json, sys
m = json.load(sys.stdin)
print(next(p["manifest_path"] for p in m["packages"] if p["name"] == "soulshale-abi"))')
cp "$(dirname "$abi")/include/soulshale.h" "$root/sdk/c/soulshale_calls.h" \
    "$root/sdk/c/soulshale_wasm.h" "$out/include/"

if [ "$#" -lt 2 ]; then
    echo "SDK in $out"
    exit 0
fi
output="${*: -1}"
sources=("${@:1:$#-1}")
# The adapter's exports (the component's lifecycle and callbacks), which the plugin's code does
# not reference: kept with --whole-archive and exported by name.
exports=()
while read -r name; do
    exports+=("-Wl,--export=$name")
done < <("$sdk/bin/llvm-nm" --defined-only "$out/lib/libsoulshale_wasm_guest.a" 2>/dev/null |
    awk '$2 == "T" && ($3 ~ /^soulshale:guest\// || $3 ~ /^cabi_post_soulshale:guest\//) { print $3 }' | sort -u)
"$sdk/bin/clang" --target=wasm32-wasip2 -O2 -I "$out/include" -o "$output" "${sources[@]}" \
    -Wl,--whole-archive "$out/lib/libsoulshale_wasm_guest.a" -Wl,--no-whole-archive "${exports[@]}" \
    -Wl,--export=cabi_realloc
echo "built $output"
