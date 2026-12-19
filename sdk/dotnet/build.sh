#!/usr/bin/env bash
# Builds a C# plugin into a WebAssembly component.
#
#   sdk/dotnet/build.sh <plugin .csproj> <out.wasm>
#
# The project imports sdk/dotnet/Soulshale.props. Needs the .NET 10 SDK (Linux or Windows,
# x64); the first build downloads componentize-dotnet and the NativeAOT-LLVM compiler. Pack the
# result with `soulshale-wasm pack <out.wasm> --manifest wasm-plugin.toml`.
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 <plugin .csproj> <out.wasm>" >&2
    exit 2
fi
project=$(realpath "$1")
out=$(realpath -m "$2")
name=$(basename "$project" .csproj)
dotnet build --nologo -v quiet -clp:NoSummary -c Release "$project"
cp "$(dirname "$project")/bin/Release/net10.0/wasi-wasm/publish/$name.wasm" "$out"
echo "built $out"
