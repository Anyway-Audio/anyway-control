#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
# Checks the `anyway-control` tool (tools/anyway-control-cli) against the virtual-amp example of
# anyway-control-net: info, tree, get, set, watch and call, one OK or FAIL line
# each. Not part of scripts/check.sh.
#
#   scripts/controller-check.sh [--outside]
#
# Starts the example on a port the system chooses and always stops it.
#
# With --outside it then runs, read-only, info, tree, get / and watch
# (one change, at most 20 s) against the public AES70 test devices
# eu.aes70x.net:65000 and usa.aes70x.net:65000, printing OK, FAIL or
# UNREACHABLE (info could not connect, or got no answer within its 30 s:
# one line for the host, its other commands skipped; an info that loses the
# connection is one FAIL, the rest skipped too). Nothing but those four
# commands is ever sent to them: no set and no call. Their lines do not
# change the exit status.
#
# Exit status: 0 every local check OK,
#              1 a local check failed, or the tool or the example did not
#              build, or the example did not start,
#              64 bad usage.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

outside=0
for arg in "$@"; do
    case "$arg" in
    --outside) outside=1 ;;
    *)
        echo "usage: scripts/controller-check.sh [--outside]" >&2
        exit 64
        ;;
    esac
done

# Builds with cargo and prints the path of the executable named $1, so that
# the process started is the program itself (not cargo) and can be stopped.
# Compiler messages are rendered to stderr, so a build error is visible.
built() {
    local name="$1"
    shift
    cargo build -q "$@" --message-format=json-render-diagnostics |
        sed -n 's/.*"executable":"\([^"]*\/'"$name"'\)".*/\1/p' | tail -n 1
}

# One cargo command at a time.
amp="$(built virtual-amp -p anyway-control-net --features device --example virtual-amp)" || amp=""
if [ -z "$amp" ]; then
    echo "error: the virtual-amp example did not build (see the compiler output above); nothing was checked" >&2
    exit 1
fi
cli="$(built anyway-control -p anyway-control-cli --bin anyway-control)" || cli=""
if [ -z "$cli" ]; then
    echo "error: anyway-control did not build (see the compiler output above); nothing was checked" >&2
    exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/controller-check.XXXXXX")"
amp_pid=""
stop_amp() {
    if [ -n "$amp_pid" ] && kill -0 "$amp_pid" 2>/dev/null; then
        kill -INT "$amp_pid" 2>/dev/null || true
        for _ in $(seq 1 50); do
            kill -0 "$amp_pid" 2>/dev/null || break
            sleep 0.1
        done
        if kill -0 "$amp_pid" 2>/dev/null; then
            echo "virtual-amp did not stop on Ctrl-C; killing it" >&2
            kill -KILL "$amp_pid" 2>/dev/null || true
        fi
        wait "$amp_pid" 2>/dev/null || true
    fi
    amp_pid=""
}
trap 'stop_amp; rm -rf "$work"' EXIT
trap 'exit 130' INT TERM

# By address, without --announce: no multicast DNS on this machine's network.
"$amp" --bind 127.0.0.1 --port 0 >"$work/amp" 2>&1 &
amp_pid=$!
port=""
for _ in $(seq 1 100); do
    port="$(sed -n 's/^listening on //p' "$work/amp")"
    [ -n "$port" ] && break
    if ! kill -0 "$amp_pid" 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [ -z "$port" ]; then
    echo "error: virtual-amp did not start listening; its output:" >&2
    cat "$work/amp" >&2
    exit 1
fi
echo "virtual-amp listening on port $port"
amp_at="127.0.0.1:$port"

# Runs anyway-control with the arguments after $1, its output in $work/out and
# $work/err; sets `code` to its exit status.
run_oca() {
    code=0
    "$cli" "$@" >"$work/out" 2>"$work/err" || code=$?
}

# The last lines anyway-control printed, indented, for a FAIL line.
show() {
    tail -n 5 "$work/out" | sed 's/^/        out: /'
    tail -n 5 "$work/err" | sed 's/^/        err: /'
}

failed=0
# check <label> <line> <anyway-control arguments...>: OK when anyway-control exits 0 and prints
# a line matching the extended regular expression <line> in full.
check() {
    local label="$1" line="$2"
    shift 2
    run_oca "$@"
    if [ "$code" -eq 0 ] && grep -qxE -- "$line" "$work/out"; then
        echo "OK   $label"
    else
        echo "FAIL $label (exit $code; wanted a line matching: $line)"
        show
        failed=1
    fi
}

check "info" 'model: Virtual Amp' info "$amp_at"
check "tree" ' +Gain  OcaGain  #[0-9]+' tree "$amp_at"
check 'get "Ch 1/Gain"' 'Gain: 0  \(min -80, max 12\)' get "$amp_at" "Ch 1/Gain"
check 'set "Ch 1/Gain" Gain -6' '-6' set "$amp_at" "Ch 1/Gain" Gain -6
check 'get "Ch 1/Gain" Gain' '-6' get "$amp_at" "Ch 1/Gain" Gain
check 'set "Ch 1/Mute" State Muted' 'Muted' set "$amp_at" "Ch 1/Mute" State Muted
# A muted channel's level is -120 dB: as the starting value, or as the change
# the next meter tick makes. With no change, --timeout ends the watch.
check 'watch "Ch 1/Level" --count 1' 'Ch 1/Level\.Reading = -120' \
    watch "$amp_at" "Ch 1/Level" --count 1 --timeout 3
check 'call "Ch 1/Gain" GetGain' '-6' call "$amp_at" "Ch 1/Gain" GetGain
check 'tree over tcp://' ' +Gain  OcaGain  #[0-9]+' tree "tcp://$amp_at"

stop_amp

if [ "$outside" -eq 1 ]; then
    # Read-only: info, tree, get / and watch, nothing else.
    for host in eu.aes70x.net:65000 usa.aes70x.net:65000; do
        unreachable=0
        for what in info tree get watch; do
            label="$host $what"
            if [ "$unreachable" -eq 1 ]; then
                break
            fi
            case "$what" in
            info) run_oca info "$host" --timeout 30 ;;
            tree) run_oca tree "$host" --timeout 30 ;;
            get) run_oca get "$host" / --timeout 30 ;;
            watch) run_oca watch "$host" --count 1 --timeout 20 ;;
            esac
            if [ "$code" -eq 0 ]; then
                echo "OK   $label ($(wc -l <"$work/out" | tr -d ' ') lines; first: $(head -n 1 "$work/out"))"
            elif [ "$what" = info ] && [ "$code" -eq 2 ] &&
                grep -qE 'cannot connect|no outcome within' "$work/err"; then
                unreachable=1
                echo "UNREACHABLE $host ($(head -n 1 "$work/err"); its other commands skipped)"
            else
                echo "FAIL $label (exit $code)"
                show
                # Lost after connecting: the rest would only wait as long.
                if [ "$what" = info ] && [ "$code" -eq 2 ]; then
                    echo "        (its other commands skipped)"
                    unreachable=1
                fi
            fi
        done
    done
fi

exit "$failed"
