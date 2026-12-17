#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Builds aes70-web's module for Node (wasm-bindgen --target nodejs: a
# CommonJS package that Node loads with require(), no flags and no bundler),
# starts aes70-net's virtual-amp example with its web listener on 127.0.0.1
# at a free port (TCP on 127.0.0.1 too), and runs scripts/web-node-test.cjs
# against it: the wasm Engine connects over WebSocket with Node's own global
# WebSocket (on by default since Node 22.0.0), syncs, watches, writes,
# reads, calls, subscribes, sees a change made through a second connection,
# survives a closed socket; then runs the control page's script
# (scripts/web-page-dom-test.cjs, a stand-in DOM, not a browser) against the
# same device. Only 127.0.0.1 is used.
#
# Needs Node 22 or newer (an older Node is an error), the target
# wasm32-unknown-unknown and the wasm-bindgen CLI of Cargo.lock's version
# (scripts/web-tools.sh installs it; see scripts/web-size.sh). When Node, the
# target or the CLI is missing it prints SKIP and the reason and exits 0, as
# scripts/check.sh does for a missing toolchain, unless AES70_REQUIRE_WEB=1
# (CI): then that is an error. The test ends in 60 s at the latest.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/web-common.sh
if ! command -v node >/dev/null 2>&1; then
    web_skip "node not installed (Node 22 or newer)"
    exit 0
fi
node_major="$(node -p 'process.versions.node.split(".")[0]')"
if [ "$node_major" -lt 22 ]; then
    echo "error: node $(node --version) found; the test needs Node 22 or newer (its global WebSocket)" >&2
    exit 1
fi
web_build nodejs || exit 0
dir="${CARGO_TARGET_DIR:-target}"
# The feature set of scripts/check.sh's test build: nothing to recompile.
cargo build -q -p aes70-net --all-features --example virtual-amp
ampbin="$dir/debug/examples/virtual-amp"
log="$(mktemp)"
# Loopback, without --announce: no multicast DNS on this machine's network.
"$ampbin" --bind 127.0.0.1 --port 0 --web 127.0.0.1:0 >"$log" 2>&1 &
amp=$!
trap 'kill "$amp" 2>/dev/null || true; wait "$amp" 2>/dev/null || true; rm -f "$log"' EXIT
port=""
for _ in $(seq 1 100); do
    port="$(sed -n 's/^web listening on \([0-9][0-9]*\)$/\1/p' "$log")"
    [ -n "$port" ] && break
    if ! kill -0 "$amp" 2>/dev/null; then
        cat "$log" >&2
        echo "error: virtual-amp stopped" >&2
        exit 1
    fi
    sleep 0.1
done
if [ -z "$port" ]; then
    cat "$log" >&2
    echo "error: virtual-amp did not say its web port" >&2
    exit 1
fi
echo "node $(node --version), wasm-bindgen $WEB_BINDGEN_VERSION, virtual-amp web listener on 127.0.0.1:$port"
# A watchdog beside the script's own deadline (20 s): kills a Node that hangs
# after $WEB_NODE_TEST_TIMEOUT seconds (60). It is a subshell that waits for
# its own `sleep`, and kills that on TERM, so stopping it leaves nothing.
node scripts/web-node-test.cjs "$WEB_PKG" "ws://127.0.0.1:$port/" &
test_pid=$!
(
    trap 'kill "$nap" 2>/dev/null; exit 0' TERM
    sleep "${WEB_NODE_TEST_TIMEOUT:-60}" &
    nap=$!
    wait "$nap"
    echo "error: the Node test did not end in ${WEB_NODE_TEST_TIMEOUT:-60} s; killed" >&2
    kill -9 "$test_pid" 2>/dev/null
) &
dog=$!
trap 'kill "$amp" "$dog" 2>/dev/null || true; wait "$amp" "$dog" 2>/dev/null || true; rm -f "$log"' EXIT
status=0
wait "$test_pid" || status=$?
if [ "$status" -ne 0 ]; then
    echo "error: the Node test failed (exit $status)" >&2
    exit "$status"
fi
# The control page's script against the same device, in a stand-in DOM (not
# a browser: see scripts/web-page-dom-test.cjs), as a desktop and as a
# phone. The page is built for the browser (--target web) into a
# directory of its own. The desktop run is given that directory through a
# symbolic link, as a temporary directory often is (macOS: /var is
# /private/var), so a path compared in one spelling and seen in the other
# fails here, on every system.
page="$(mktemp -d)"
trap 'kill "$amp" "$dog" 2>/dev/null || true; wait "$amp" "$dog" 2>/dev/null || true; rm -f "$log"; rm -rf "$page"' EXIT
mkdir "$page/built"
ln -s built "$page/link"
scripts/web-page.sh "$page/built" >/dev/null
for mode in desktop phone; do
    dir="$page/built"
    [ "$mode" = desktop ] && dir="$page/link"
    if ! node scripts/web-page-dom-test.cjs "$dir" "127.0.0.1:$port" "$mode"; then
        echo "error: the page's script failed in the stand-in DOM ($mode)" >&2
        exit 1
    fi
done
# Recovery (gate M-B-19): the device's process is killed with SIGKILL during
# the page's run and a new one started on the same address; the page says
# the connection is lost, then shows the new device's values. This ends the
# test: the device it started is gone.
if ! node scripts/web-page-dom-test.cjs "$page/built" "127.0.0.1:$port" restart "$amp" "$ampbin"; then
    echo "error: the page did not recover after the device's process restarted" >&2
    exit 1
fi
