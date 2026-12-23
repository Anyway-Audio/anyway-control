#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
#
# Builds the module of a control page's secure connection
# (tools/anyway-control-page-secure, profile wasm-release), runs wasm-bindgen
# on it, and prints its size raw and gzipped (-9), with and without wasm-opt
# where that is installed.
#
#   scripts/web-secure-size.sh [--target nodejs|web]   (default: web)
#
# Fails (exit 1) when the module after wasm-bindgen and the JavaScript that
# loads it are together more than 200,000 bytes gzipped: the owner's limit
# (2026-12-22).
#
# Needs what scripts/web-size.sh needs, and for ring's C a clang that has the
# target wasm32 ($CC_wasm32_unknown_unknown, else clang) and llvm-ar
# ($AR_wasm32_unknown_unknown): without one it prints SKIP and exits 0, or
# fails with AES70_REQUIRE_WEB=1 (CI). Leaves the package in
# $CARGO_TARGET_DIR/anyway-control-page-secure-pkg/<target>.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/web-common.sh
target=web
if [ "${1:-}" = "--target" ]; then
    target="${2:?--target needs nodejs or web}"
fi
export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-clang}"
# Debian and Ubuntu may have it only under its version: llvm-ar-18.
versioned_ar="$(compgen -c llvm-ar- | sort -V | tail -n 1 || true)"
command -v llvm-ar >/dev/null 2>&1 && versioned_ar=llvm-ar
export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-${versioned_ar:-llvm-ar}}"
export CFLAGS_wasm32_unknown_unknown="${CFLAGS_wasm32_unknown_unknown:--Oz}"
# Captured first: under pipefail, `grep -q` ending a pipe early can fail it.
clang_targets="$("$CC_wasm32_unknown_unknown" --print-targets 2>/dev/null || true)"
if ! grep -q 'wasm32' <<<"$clang_targets"; then
    web_skip "no clang with the target wasm32"
    exit 0
fi
if ! command -v "$AR_wasm32_unknown_unknown" >/dev/null 2>&1; then
    web_skip "$AR_wasm32_unknown_unknown not found"
    exit 0
fi
web_module anyway-control-page-secure anyway_control_page_secure "$target" || exit 0
bg="$WEB_PKG/anyway_control_page_secure_bg.wasm"
size() { stat -c %s "$1" 2>/dev/null || stat -f %z "$1"; }
gz() { gzip -9c "$1" | wc -c | tr -d ' '; }
printf '%-28s %10s %10s\n' module raw gzip-9
printf '%-28s %10d %10d\n' "wasm-bindgen $WEB_BINDGEN_VERSION" "$(size "$bg")" "$(gz "$bg")"
if command -v wasm-opt >/dev/null 2>&1; then
    opt="$WEB_PKG/opt.wasm"
    wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int -o "$opt" "$bg"
    printf '%-28s %10d %10d\n' "wasm-opt -Oz (not used)" "$(size "$opt")" "$(gz "$opt")"
    rm -f "$opt"
fi
budget=200000
js="$(gz "$WEB_PKG/anyway_control_page_secure.js")"
printf '%-28s %10d %10d\n' "its JavaScript" "$(size "$WEB_PKG/anyway_control_page_secure.js")" "$js"
gzipped=$(($(gz "$bg") + js))
if [ "$gzipped" -gt "$budget" ]; then
    echo "FAIL: they are $gzipped bytes gzipped, over the limit of $budget" >&2
    exit 1
fi
echo "within the limit: $gzipped of $budget bytes gzipped"
