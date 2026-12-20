#!/usr/bin/env bash
# Builds the layer package build/dist/plugins/wasm/ (plugin.toml, the library, LICENSE, NOTICE)
# and its release archive build/release/wasm-<version>-<target>.tar.gz with the directory wasm/.
# Soulshale's plugins.wasm.auto-setup downloads the archive from the GitHub release and unpacks
# it into plugins/; copying build/dist/plugins/wasm/ into a server's plugins/ installs the layer
# by hand.
# Usage: scripts/package.sh [<target> [<library>]]
#   <target>   Rust target triple of the archive (default: this machine's)
#   <library>  the layer library built for <target> (soulshale_wasm.dll, libsoulshale_wasm.dylib,
#              libsoulshale_wasm.so) in place of a build on this machine
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' package/plugin.toml)"
TARGET="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
LIBRARY="${2:-}"
if [[ -z "$LIBRARY" ]]; then
    cargo build --release --locked -p soulshale-wasm --lib
    for name in libsoulshale_wasm.so libsoulshale_wasm.dylib soulshale_wasm.dll; do
        [[ -f "target/release/$name" ]] && LIBRARY="target/release/$name"
    done
    [[ -n "$LIBRARY" ]] || { echo "no layer library in target/release" >&2; exit 1; }
fi
DIST=build/dist/plugins/wasm
rm -rf "$DIST"
mkdir -p "$DIST" build/release
cp package/plugin.toml "$LIBRARY" LICENSE NOTICE "$DIST/"
NAME="wasm-$VERSION-$TARGET.tar.gz"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime='@0' \
    -C build/dist/plugins -czf "build/release/$NAME" wasm
echo "packaged build/release/$NAME"
