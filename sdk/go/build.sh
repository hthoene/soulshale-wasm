#!/usr/bin/env bash
# Builds a Go plugin into a WebAssembly component.
#
#   sdk/go/build.sh <plugin module folder> <out.wasm>
#
# The plugin's go.mod requires this module (github.com/hthoene/soulshale-wasm/sdk/go); a
# `replace` to a local checkout works as well. Needs Go 1.27.1 or newer and componentize-go
# (https://github.com/bytecodealliance/componentize-go). Pack the result with
# `soulshale-wasm pack <out.wasm> --manifest wasm-plugin.toml`.
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <plugin module folder> <out.wasm>" >&2
    exit 2
fi
out=$(realpath -m "$2")
cd "$1"
componentize-go build -o "$out"
echo "built $out"
