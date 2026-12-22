#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
# The endurance run on loopback (gate M-B-13): the virtual-amp example, whose
# meters change ten times a second, watched by two `anyway-control watch`
# controllers, one over TCP and one over WebSocket, for 8 hours. Linux only
# (it reads /proc). Not part of scripts/check.sh.
#
# Usage: scripts/endurance.sh [--minutes N] [--out DIR]
#   --minutes N  how long (default 480)
#   --out DIR    a new directory for the outputs (default
#                ~/.local/state/anyway-control/endurance-<date and time>).
#                Refused inside a git working tree: `git stash`, `checkout`
#                and `pull` replace a tracked file, the controllers go on
#                writing to the deleted one, and the run then looks as if
#                the changes had stopped (the run of 2026-12-19).
#
# Every sample (one a minute) is a row of samples.csv. The run stops at once,
# prints FAIL with the reason and exits 1, when in a sample
#   - a process has ended,
#   - an output file is no longer the one its controller writes to,
#   - a controller has printed no new change since the last sample, or
#   - a controller printed a note ("# lost connection", "# missed changes").
# For the third it first writes stall.txt: each process's state and CPU time,
# and the meters read twice over a new connection, which tells an amplifier
# that has stopped from notifications that have. At the end the memory of
# each process may be at most 5 % over what it was at minute 60.
#
# Exit status: 0 PASS, 1 FAIL or a program did not build or start, 2 usage.
# ENDURANCE_SAMPLE_SECS (default 60) is for scripts/test-endurance.sh only: a
# "minute" is that long.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

usage() {
    echo "usage: scripts/endurance.sh [--minutes N] [--out DIR]" >&2
    exit 2
}
minutes=480 out="" every="${ENDURANCE_SAMPLE_SECS:-60}"
while [ $# -gt 0 ]; do
    case $1 in
    --minutes) minutes="${2:-}" && shift 2 || usage ;;
    --out) out="${2:-}" && shift 2 || usage ;;
    *) usage ;;
    esac
done
case $minutes in '' | *[!0-9]* | 0*) usage ;; esac
if [ ! -r /proc/self/stat ]; then
    echo "error: this needs Linux's /proc" >&2
    exit 1
fi
[ -n "$out" ] || out="${XDG_STATE_HOME:-$HOME/.local/state}/anyway-control/endurance-$(date +%Y%m%dT%H%M%S)"
if [ -e "$out" ]; then
    echo "error: $out exists; give a new directory" >&2
    exit 2
fi
mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
if [ "$(git -C "$out" rev-parse --is-inside-work-tree 2>/dev/null)" = true ]; then
    rmdir "$out"
    echo "error: $out is in a git working tree, where git may replace the outputs during the run; give a directory outside it" >&2
    exit 2
fi

# Builds with cargo and prints the path of the executable named $1.
built() {
    local name="$1"
    shift
    cargo build -q "$@" --message-format=json-render-diagnostics |
        sed -n 's/.*"executable":"\([^"]*\/'"$name"'\)".*/\1/p' | tail -n 1
}
amp="$(built virtual-amp -p anyway-control-net --features web --example virtual-amp)" || amp=""
cli="$(built anyway-control -p anyway-control-cli --bin anyway-control)" || cli=""
if [ -z "$amp" ] || [ -z "$cli" ]; then
    echo "error: virtual-amp or anyway-control did not build (see the compiler output above); nothing was run" >&2
    exit 1
fi
# Copies, so that a build during the run does not change what runs.
cp "$amp" "$out/virtual-amp"
cp "$cli" "$out/anyway-control"
amp="$out/virtual-amp" cli="$out/anyway-control"

amp_pid="" tcp_pid="" ws_pid=""
cleanup() {
    for p in "$tcp_pid" "$ws_pid" "$amp_pid"; do
        # CONT too: a stopped process takes no TERM.
        [ -n "$p" ] && kill "$p" 2>/dev/null && kill -CONT "$p" 2>/dev/null || true
    done
    wait 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM

say() { echo "$*" | tee -a "$out/summary.txt"; }
fail() {
    say "FAIL minute ${m:-0} ($(date -Is)): $1"
    say "outputs: $out"
    exit 1
}

"$amp" --bind 127.0.0.1 --port 0 --web 127.0.0.1:0 >"$out/amp.out" 2>&1 &
amp_pid=$!
tcp="" web=""
for _ in $(seq 1 100); do
    tcp="$(sed -n 's/^listening on //p' "$out/amp.out")"
    web="$(sed -n 's/^web listening on //p' "$out/amp.out")"
    [ -n "$tcp" ] && [ -n "$web" ] && break
    sleep 0.1
done
[ -n "$tcp" ] && [ -n "$web" ] || fail "virtual-amp did not start (amp.out)"
"$cli" watch "127.0.0.1:$tcp" "Ch 1/Level" >"$out/tcp.out" 2>"$out/tcp.err" &
tcp_pid=$!
"$cli" watch "ws://127.0.0.1:$web/" "Ch 2/Level" >"$out/ws.out" 2>"$out/ws.err" &
ws_pid=$!
for f in tcp ws; do
    for _ in $(seq 1 100); do
        grep -q 'Level\.Reading = ' "$out/$f.out" && break
        sleep 0.1
    done
done
say "start $(date -Is) commit=$(git rev-parse --short HEAD 2>/dev/null || echo unknown) amp=$amp_pid tcp=$tcp_pid ws=$ws_pid minutes=$minutes"

rss() { awk '/^VmRSS/{print $2}' "/proc/$1/status" 2>/dev/null || true; }
# User and system time in clock ticks (fields 14 and 15 of stat; the name,
# field 2, has no space in it here).
cpu() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || true; }
changes() { grep -c 'Level\.Reading = ' "$out/$1.out" || true; }

# What tells a stopped amplifier from stopped notifications, for the next
# reader: written before anything is ended.
stall_report() {
    {
        echo "stall noticed $(date -Is), minute $m"
        for p in "$amp_pid" "$tcp_pid" "$ws_pid"; do
            echo "pid $p cpu ticks $(cpu "$p")"
            grep -E '^(Name|State|SigPnd|ShdPnd|voluntary)' "/proc/$p/status" || true
        done
        echo "the last lines printed:"
        tail -n 3 "$out/tcp.out" "$out/ws.out"
        for i in 1 2; do
            echo "read $i over a new connection:"
            "$cli" get --timeout 10 "127.0.0.1:$tcp" "Ch 1/Level" Reading 2>&1 || true
            "$cli" get --timeout 10 "ws://127.0.0.1:$web/" "Ch 2/Level" Reading 2>&1 || true
            sleep 0.7
        done
    } >"$out/stall.txt"
}

echo "minute,time,amp_rss_kb,tcp_rss_kb,ws_rss_kb,amp_cpu_ticks,tcp_cpu_ticks,ws_cpu_ticks,tcp_changes,ws_changes" >"$out/samples.csv"
last_tcp=-1 last_ws=-1
for ((m = 0; m <= minutes; m++)); do
    [ "$m" -eq 0 ] || sleep "$every"
    n_tcp="$(changes tcp)" n_ws="$(changes ws)"
    echo "$m,$(date -Is),$(rss "$amp_pid"),$(rss "$tcp_pid"),$(rss "$ws_pid"),$(cpu "$amp_pid"),$(cpu "$tcp_pid"),$(cpu "$ws_pid"),$n_tcp,$n_ws" >>"$out/samples.csv"
    kill -0 "$amp_pid" 2>/dev/null || fail "virtual-amp has ended (amp.out)"
    kill -0 "$tcp_pid" 2>/dev/null || fail "the TCP controller has ended (tcp.err)"
    kill -0 "$ws_pid" 2>/dev/null || fail "the WebSocket controller has ended (ws.err)"
    # Before the counts: a count read from a replaced file says nothing.
    [ "$out/tcp.out" -ef "/proc/$tcp_pid/fd/1" ] && [ "$out/ws.out" -ef "/proc/$ws_pid/fd/1" ] ||
        fail "an output file was replaced while its controller wrote to it: the counts are worthless, the programs may be well"
    if grep -q '^#' "$out/tcp.out" "$out/ws.out"; then
        fail "a controller printed a note: $(grep -h '^#' "$out/tcp.out" "$out/ws.out" | sort | uniq -c | tr -s ' \n' ' ')"
    fi
    if [ "$n_tcp" -le "$last_tcp" ] || [ "$n_ws" -le "$last_ws" ]; then
        stall_report
        fail "the changes stopped: TCP $last_tcp then $n_tcp, WebSocket $last_ws then $n_ws (stall.txt)"
    fi
    last_tcp="$n_tcp" last_ws="$n_ws"
done

m=$minutes
if [ "$minutes" -gt 60 ]; then
    grown="$(awk -F, 'NR > 1 && $1 == 60 { for (c = 3; c <= 5; c++) base[c] = $c }
        NR > 1 && $1 > 60 { for (c = 3; c <= 5; c++) if ($c > base[c] * 1.05) bad[c] = $c }
        END { split("x x amp TCP WebSocket", name, " ")
            for (c = 3; c <= 5; c++) if (c in bad) printf "%s %d to %d kB; ", name[c], base[c], bad[c] }' "$out/samples.csv")"
    [ -z "$grown" ] || fail "memory grew by more than 5 % after minute 60: $grown"
fi
say "end $(date -Is)"
say "PASS $minutes minutes, $((minutes + 1)) samples, changes: TCP $last_tcp, WebSocket $last_ws"
say "outputs: $out"
