#!/usr/bin/env bash
# The release of the tool `soulshale-wasm` that the guides install: every `cargo install` line with
# soulshale-wasm-pack names the tag of the layer's version (package/plugin.toml), so that a tool of
# a newer state never builds for a server that is out.
#
#   scripts/tool-tag.sh           writes the tag into every line (release-if-changed.yml does)
#   scripts/tool-tag.sh --check   fails when a line names another tag, or none
#   scripts/tool-tag.sh --test    tests both on a copy
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
cd "${TOOL_TAG_ROOT:-$(dirname "$0")/..}"

if [ "${1:-}" = --test ]; then
    copy="$(mktemp -d)"
    trap 'rm -rf "$copy"' EXIT
    git init -q "$copy"
    mkdir "$copy/package"
    echo 'version = "1.2.3"' >"$copy/package/plugin.toml"
    line='cargo install --locked --git https://github.com/hthoene/soulshale-wasm'
    printf '%s\n' "$line soulshale-wasm-pack" "- run: $line --tag v1.2.2 soulshale-wasm-pack  # it" >"$copy/a.md"
    git -C "$copy" add .
    tag() { TOOL_TAG_ROOT="$copy" bash "$PWD/scripts/tool-tag.sh" "$@"; }
    if tag --check >/dev/null 2>&1; then echo "tool-tag: old tags pass the check" >&2; exit 1; fi
    tag
    tag --check
    printf '%s\n' "$line --tag v1.2.3 soulshale-wasm-pack" "- run: $line --tag v1.2.3 soulshale-wasm-pack  # it" \
        | diff - "$copy/a.md"
    exit
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' package/plugin.toml)"
[ -n "$version" ]
install='cargo install .*soulshale-wasm-pack'
if [ "${1:-}" = --check ]; then
    if git grep -nE "$install" -- '*.md' '*.yml' | grep -vF -- "--tag v$version soulshale-wasm-pack"; then
        echo "tool-tag: these lines have to install --tag v$version; run scripts/tool-tag.sh" >&2
        exit 1
    fi
    exit
fi
git grep -lE "$install" -- '*.md' '*.yml' | while read -r file; do
    sed -i -E "/$install/s/( --tag [^ ]+)? soulshale-wasm-pack/ --tag v$version soulshale-wasm-pack/" "$file"
done
