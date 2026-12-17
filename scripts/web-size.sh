#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds aes70-web's WebAssembly module (feature wasm, profile
# wasm-release), runs wasm-bindgen on it, and prints the module's size raw
# and gzipped (-9), before and after wasm-bindgen; brotli -q 11 and
# wasm-opt -Oz figures too when those tools are installed.
#
#   scripts/web-size.sh [--target nodejs|web]   (default: web)
#
# Needs the target wasm32-unknown-unknown and the wasm-bindgen CLI of the
# exact version in Cargo.lock: $WASM_BINDGEN, else
# $HOME/.cache/primo-wasm-tools/bin/wasm-bindgen, else the one on PATH.
# Install it with
#   cargo install --locked --root "$HOME/.cache/primo-wasm-tools" wasm-bindgen-cli --version <version>
# Leaves the package in $CARGO_TARGET_DIR/aes70-web-pkg/<target>. Exits 0
# with a SKIP line when the target or the CLI is missing.
#
# Fails (exit 1) when the module after wasm-bindgen is more than
# 200,000 bytes gzipped (-9): the budget, 200 KB, the project's decision.
# Measured 186,601 bytes (567,330 raw) on 2026-12-17 with wasm-bindgen
# 0.2.130, so the margin is 13,399 bytes, 7.2 %. $WEB_GZIP_BUDGET overrides
# it (a ruling, reversible). CI runs this script (AES70_REQUIRE_WEB=1: a missing tool fails it).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/web-common.sh
target=web
if [ "${1:-}" = "--target" ]; then
    target="${2:?--target needs nodejs or web}"
fi
web_build "$target" || exit 0
src="$WEB_RUSTC_WASM"
bg="$WEB_PKG/aes70_web_bg.wasm"
size() { stat -c %s "$1" 2>/dev/null || stat -f %z "$1"; }
gz() { gzip -9c "$1" | wc -c | tr -d ' '; }
printf '%-28s %10s %10s\n' module raw gzip-9
printf '%-28s %10d %10d\n' "rustc (wasm-release)" "$(size "$src")" "$(gz "$src")"
printf '%-28s %10d %10d\n' "wasm-bindgen $WEB_BINDGEN_VERSION" "$(size "$bg")" "$(gz "$bg")"
budget="${WEB_GZIP_BUDGET:-200000}"
gzipped="$(gz "$bg")"
if command -v brotli >/dev/null 2>&1; then
    printf '%-28s %10s %10d (brotli -q 11)\n' "" "" "$(brotli -c -q 11 "$bg" | wc -c | tr -d ' ')"
fi
# wasm-opt -Oz (binaryen 133) made the module 9 % smaller raw but 10 %
# larger gzipped: shown for comparison, not used.
if command -v wasm-opt >/dev/null 2>&1; then
    opt="$WEB_PKG/aes70_web_bg.opt.wasm"
    wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int -o "$opt" "$bg"
    printf '%-28s %10d %10d\n' "wasm-opt -Oz (not used)" "$(size "$opt")" "$(gz "$opt")"
    rm -f "$opt"
else
    echo "(wasm-opt not installed: no -Oz figure)"
fi
if [ "$gzipped" -gt "$budget" ]; then
    echo "FAIL: the module is $gzipped bytes gzipped, over the budget of $budget" >&2
    exit 1
fi
echo "within the budget: $gzipped of $budget bytes gzipped"
