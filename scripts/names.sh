#!/usr/bin/env bash
# Name check: the C names of the plugin ABI have the prefix `Soul` (types) and `SOUL_`
# (constants); no tracked text file uses a two-letter prefix for them.
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail
cd "$(dirname "$0")/.."
if git grep -nIE '\bSs[A-Z][A-Za-z]|\bSS_[A-Z]' -- .; then
    echo "names: the plugin ABI's prefix is Soul (types) and SOUL_ (constants)" >&2
    exit 1
fi
