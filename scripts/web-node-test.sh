#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds aes70-web's module for Node (wasm-bindgen --target nodejs), starts
# aes70-net's virtual-amp example on a free port, and runs
# scripts/web-node-test.cjs against it: the wasm Engine connects over TCP,
# syncs, watches, writes, reads, calls, subscribes, survives a dropped
# socket. Needs Node (18 or newer), the target wasm32-unknown-unknown and
# the wasm-bindgen CLI of Cargo.lock's version (see scripts/web-size.sh);
# prints SKIP and exits 0 when one is missing. Not part of scripts/check.sh.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/web-common.sh
if ! command -v node >/dev/null 2>&1; then
    echo "SKIP: node not installed"
    exit 0
fi
web_build nodejs || exit 0
dir="${CARGO_TARGET_DIR:-target}"
cargo build -q -p aes70-net --features device --example virtual-amp
log="$(mktemp)"
"$dir/debug/examples/virtual-amp" --port 0 >"$log" 2>&1 &
amp=$!
trap 'kill "$amp" 2>/dev/null || true; rm -f "$log"' EXIT
port=""
for _ in $(seq 1 100); do
    port="$(sed -n 's/^listening on \([0-9][0-9]*\)$/\1/p' "$log")"
    [ -n "$port" ] && break
    if ! kill -0 "$amp" 2>/dev/null; then
        cat "$log" >&2
        echo "error: virtual-amp stopped" >&2
        exit 1
    fi
    sleep 0.1
done
if [ -z "$port" ]; then
    echo "error: virtual-amp did not say its port" >&2
    exit 1
fi
echo "node $(node --version), virtual-amp on port $port"
node scripts/web-node-test.cjs "$WEB_PKG" "$port"
