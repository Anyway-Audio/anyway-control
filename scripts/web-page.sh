#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds the virtual amplifier's control page into one directory, for
#   virtual-amp --web ADDR --page DIR
# (aes70-net's example; see crates/aes70-net/examples/virtual-amp-page):
# aes70-web's module and its wasm-bindgen glue for the browser
# (--target web, as scripts/web-size.sh builds them), the page's own
# index.html, page.css and page.mjs, and a gzip -9 copy of each beside it
# (name.gz), which the listener sends to a browser that takes gzip. Runs
# scripts/web-page-check.sh on the result and prints each file's size,
# raw and gzipped, and the totals.
#
#   scripts/web-page.sh [DIR]   (default: $CARGO_TARGET_DIR/aes70-web-page,
#                                else target/aes70-web-page)
#
# The directory is emptied first and is generated: nothing in it belongs in
# git (the default is inside the build directory, which git ignores).
# Needs the target wasm32-unknown-unknown and the wasm-bindgen CLI of
# Cargo.lock's version (scripts/web-tools.sh installs it): when either is
# missing it prints SKIP and the reason and exits 0, unless
# AES70_REQUIRE_WEB=1 (CI): then that is an error.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/web-common.sh
src=crates/aes70-net/examples/virtual-amp-page
out="${1:-${CARGO_TARGET_DIR:-target}/aes70-web-page}"
if ! web_build web; then
    echo "the control page was not built"
    exit 0
fi
case "$out" in
    "" | / | . | ..) echo "error: refusing to empty $out" >&2; exit 1 ;;
esac
rm -rf "$out"
mkdir -p "$out"
cp "$src/index.html" "$src/page.css" "$src/page.mjs" "$out/"
cp "$WEB_PKG/aes70_web.js" "$WEB_PKG/aes70_web_bg.wasm" "$out/"
size() { stat -c %s "$1" 2>/dev/null || stat -f %z "$1"; }
printf '%-22s %10s %10s\n' file raw gzip-9
page_raw=0
page_gz=0
for name in index.html page.css page.mjs aes70_web.js aes70_web_bg.wasm; do
    # -n: no name or time in the header, so the same input gives the same bytes.
    gzip -9 -n -c "$out/$name" >"$out/$name.gz"
    raw="$(size "$out/$name")"
    gz="$(size "$out/$name.gz")"
    printf '%-22s %10d %10d\n' "$name" "$raw" "$gz"
    case "$name" in
        index.html | page.css | page.mjs)
            page_raw=$((page_raw + raw))
            page_gz=$((page_gz + gz))
            ;;
    esac
    total_raw=$((${total_raw:-0} + raw))
    total_gz=$((${total_gz:-0} + gz))
done
printf '%-22s %10d %10d\n' "page (html, css, mjs)" "$page_raw" "$page_gz"
printf '%-22s %10d %10d\n' "all five" "$total_raw" "$total_gz"
scripts/web-page-check.sh "$out"
echo "page built in $out (wasm-bindgen $WEB_BINDGEN_VERSION); serve it with"
echo "  cargo run -p aes70-net --features web --example virtual-amp -- --bind IP --web IP:PORT --page $out"
