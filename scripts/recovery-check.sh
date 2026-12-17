#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
# Recovery on loopback (gate M-B-19, the device process's restart): two
# `oca watch` controllers, one over TCP and one over WebSocket (aes70-net's
# mirror, which is aes70-controller's live mirror), watch "Ch 1/Gain" of the
# virtual-amp example. The example's process is then killed with SIGKILL
# (no goodbye on the wire) and started again, on the same ports, a new
# device whose gain is 0 dB again. Each controller must
#   - print "# lost connection" (it says the connection is lost),
#   - print "# reconnected" and the new device's value (0 dB: the value of
#     the dead device, -6 dB, is not shown as live), and
#   - get a change made afterwards (the subscription is made again).
# Not part of scripts/check.sh. Loopback only (127.0.0.1); nothing is
# announced. A link going down and up needs a real link and is not tested.
#
# Exit status: 0 every check OK, 1 a check failed or a program did not
# build or start.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

# Builds with cargo and prints the path of the executable named $1.
built() {
    local name="$1"
    shift
    cargo build -q "$@" --message-format=json-render-diagnostics |
        sed -n 's/.*"executable":"\([^"]*\/'"$name"'\)".*/\1/p' | tail -n 1
}
amp="$(built virtual-amp -p aes70-net --features web --example virtual-amp)" || amp=""
oca="$(built oca -p oca --bin oca)" || oca=""
if [ -z "$amp" ] || [ -z "$oca" ]; then
    echo "error: virtual-amp or oca did not build (see the compiler output above); nothing was checked" >&2
    exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/recovery-check.XXXXXX")"
amp_pid="" tcp_pid="" ws_pid=""
cleanup() {
    for p in "$tcp_pid" "$ws_pid" "$amp_pid"; do
        [ -n "$p" ] && kill "$p" 2>/dev/null || true
    done
    wait 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# Waits up to $3 seconds for a line matching the extended expression $2 in
# the file $1.
wait_for() {
    local file="$1" pattern="$2" secs="$3"
    for _ in $(seq 1 $((secs * 10))); do
        grep -qE -- "$pattern" "$file" 2>/dev/null && return 0
        sleep 0.1
    done
    return 1
}

# Like wait_for, but only in the lines after the first $2 lines of file $1.
wait_for_after() {
    local file="$1" skip="$2" pattern="$3" secs="$4"
    for _ in $(seq 1 $((secs * 10))); do
        tail -n +"$((skip + 1))" "$file" 2>/dev/null | grep -qE -- "$pattern" && return 0
        sleep 0.1
    done
    return 1
}

failed=0
ok() { echo "OK   $1"; }
bad() {
    echo "FAIL $1"
    for f in tcp ws; do
        echo "        $f watch output:"
        sed 's/^/          /' "$work/$f" | tail -n 8
    done
    failed=1
}
# expect <label> <file> <pattern> <seconds>
expect() {
    if wait_for "$2" "$3" "$4"; then ok "$1"; else bad "$1 (no line matching: $3)"; fi
}

start_amp() {
    # $1 and $2: the TCP port and the web address; 0 and 127.0.0.1:0 the first time.
    "$amp" --bind 127.0.0.1 --port "$1" --web "$2" >"$work/amp" 2>&1 &
    amp_pid=$!
    local tcp="" web=""
    for _ in $(seq 1 100); do
        tcp="$(sed -n 's/^listening on //p' "$work/amp")"
        web="$(sed -n 's/^web listening on //p' "$work/amp")"
        [ -n "$tcp" ] && [ -n "$web" ] && break
        sleep 0.1
    done
    if [ -z "$tcp" ] || [ -z "$web" ]; then
        echo "error: virtual-amp did not start; its output:" >&2
        cat "$work/amp" >&2
        exit 1
    fi
    tcp_port="$tcp"
    web_port="$web"
}

start_amp 0 127.0.0.1:0
echo "virtual-amp (pid $amp_pid) on tcp 127.0.0.1:$tcp_port, web 127.0.0.1:$web_port"

"$oca" watch "127.0.0.1:$tcp_port" "Ch 1/Gain" >"$work/tcp" 2>"$work/tcp.err" &
tcp_pid=$!
"$oca" watch "ws://127.0.0.1:$web_port/" "Ch 1/Gain" >"$work/ws" 2>"$work/ws.err" &
ws_pid=$!
expect "tcp controller live, gain 0 dB" "$work/tcp" '^Ch 1/Gain\.Gain = 0$' 20
expect "ws controller live, gain 0 dB" "$work/ws" '^Ch 1/Gain\.Gain = 0$' 20

"$oca" set "127.0.0.1:$tcp_port" "Ch 1/Gain" Gain -6 >/dev/null
expect "tcp controller sees -6 dB" "$work/tcp" '^Ch 1/Gain\.Gain = -6$' 10
expect "ws controller sees -6 dB" "$work/ws" '^Ch 1/Gain\.Gain = -6$' 10

# The device process dies, with no goodbye.
kill -KILL "$amp_pid"
wait "$amp_pid" 2>/dev/null || true
amp_pid=""
expect "tcp controller says the connection is lost" "$work/tcp" '^# lost connection$' 20
expect "ws controller says the connection is lost" "$work/ws" '^# lost connection$' 20
if grep -q '^# reconnected$' "$work/tcp" "$work/ws"; then
    bad "a controller reconnected while no device ran"
fi

# A new device process, the same ports, its gain 0 dB. Lines before this
# point (the old device's 0 and -6 dB) do not count for what follows.
tcp_before="$(wc -l <"$work/tcp")" ws_before="$(wc -l <"$work/ws")"
old_tcp="$tcp_port" old_web="$web_port"
start_amp "$old_tcp" "127.0.0.1:$old_web"
if [ "$tcp_port" != "$old_tcp" ] || [ "$web_port" != "$old_web" ]; then
    bad "the new device did not take the old ports"
fi
echo "virtual-amp restarted (pid $amp_pid)"
expect "tcp controller reconnects" "$work/tcp" '^# reconnected$' 40
expect "ws controller reconnects" "$work/ws" '^# reconnected$' 40
# A fresh 0 dB line after the restart: the new device's value, not the dead
# device's -6 dB shown as live.
for f in tcp ws; do
    before="$tcp_before"
    [ "$f" = ws ] && before="$ws_before"
    if wait_for_after "$work/$f" "$before" '^Ch 1/Gain\.Gain = 0$' 10; then
        ok "$f controller shows the new device's 0 dB after the restart"
    else
        bad "$f controller did not show 0 dB after the restart"
    fi
    last="$(grep '^Ch 1/Gain\.Gain = ' "$work/$f" | tail -n 1)"
    if [ "$last" = 'Ch 1/Gain.Gain = 0' ]; then
        ok "$f controller's last gain line is 0 dB"
    else
        bad "$f controller's last gain line is '$last'"
    fi
done

# The subscription is made again: a change on the new device arrives.
"$oca" set "127.0.0.1:$tcp_port" "Ch 1/Gain" Gain -9 >/dev/null
expect "tcp controller gets a change after the restart" "$work/tcp" '^Ch 1/Gain\.Gain = -9$' 10
expect "ws controller gets a change after the restart" "$work/ws" '^Ch 1/Gain\.Gain = -9$' 10

if [ "$failed" -eq 0 ]; then
    echo "recovery check: all OK"
else
    echo "recovery check: FAILED"
fi
exit "$failed"
