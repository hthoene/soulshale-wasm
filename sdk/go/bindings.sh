#!/usr/bin/env bash
# Generates the Go bindings of the plugin API into bindings/ with componentize-go (the imports
# and the export glue; the export packages in bindings/exports/export_* are the SDK's own).
#
#   sdk/go/bindings.sh            regenerates them (after `cargo run -p soulshale-wasm-gen`)
#   sdk/go/bindings.sh --check    fails when the checked-in bindings differ
#
# Needs componentize-go (https://github.com/bytecodealliance/componentize-go) and Go.
set -euo pipefail

sdk=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
module=$(sed -n 's/^module //p' "$sdk/go.mod")
out="$sdk/bindings"
if [ "${1:-}" = "--check" ]; then
    out=$(mktemp -d)
    trap 'rm -rf "$out"' EXIT
fi
rm -rf "$out/imports" "$out/exports/wit_exports"
(cd "$sdk" && componentize-go --ignore-toml-files -d wit -w soulshale:guest/plugin \
    bindings --output "$out" --pkg-name "$module/bindings" --format >/dev/null)
if [ "${1:-}" = "--check" ]; then
    for d in imports exports/wit_exports; do
        if ! diff -r -q "$sdk/bindings/$d" "$out/$d" >/dev/null; then
            echo "the Go bindings are out of date: run sdk/go/bindings.sh" >&2
            exit 1
        fi
    done
fi
