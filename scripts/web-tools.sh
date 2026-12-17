#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
#
# Installs the wasm-bindgen CLI of exactly the version Cargo.lock holds for
# the wasm-bindgen library (the two must match) into
# $HOME/.cache/anyway-control-wasm-tools, where scripts/web-common.sh looks first;
# does nothing when that directory already has it. CI runs this before the
# check, with that directory in its cache. Compiles the CLI from crates.io
# with --locked, a few minutes on a cold cache.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/web-common.sh
want="$(web_lock_version)"
if [ -z "$want" ]; then
    echo "error: no wasm-bindgen in Cargo.lock" >&2
    exit 1
fi
root="$HOME/.cache/anyway-control-wasm-tools"
if [ -x "$root/bin/wasm-bindgen" ] && [ "$("$root/bin/wasm-bindgen" --version | awk '{ print $2 }')" = "$want" ]; then
    echo "wasm-bindgen $want already in $root"
    exit 0
fi
cargo install --locked --root "$root" wasm-bindgen-cli --version "=$want"
have="$("$root/bin/wasm-bindgen" --version | awk '{ print $2 }')"
if [ "$have" != "$want" ]; then
    echo "error: installed wasm-bindgen $have, wanted $want" >&2
    exit 1
fi
echo "wasm-bindgen $have installed in $root"
