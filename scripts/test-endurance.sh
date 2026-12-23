#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
# Tests scripts/endurance.sh with samples a second apart: a run left alone
# passes; one that stops changing, or whose outputs git replaces (the run of
# 2026-12-19), fails and says which. Linux only; loopback; about 45 s.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
work="$(mktemp -d "${TMPDIR:-/tmp}/test-endurance.XXXXXX")"
run=""
cleanup() {
    [ -z "$run" ] || kill "$run" 2>/dev/null || true
    wait 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
export ENDURANCE_SAMPLE_SECS=1

failed=0
# check <label> <expected exit status> <expected line> <log>; `status` is set.
check() {
    if [ "$status" -eq "$2" ] && grep -qE -- "$3" "$4"; then
        echo "OK   $1"
    else
        echo "FAIL $1 (exit status $status, wanted $2 and a line matching: $3)"
        sed 's/^/       /' "$4"
        failed=1
    fi
}
# Starts a run of $2 samples in $work/$1 and waits until it has taken three.
start() {
    scripts/endurance.sh --minutes "$2" --out "$work/$1" >"$work/$1.log" 2>&1 &
    run=$!
    for _ in $(seq 1 6000); do
        [ "$(wc -l 2>/dev/null <"$work/$1/samples.csv" || echo 0)" -ge 4 ] && return 0
        kill -0 "$run" 2>/dev/null || break
        sleep 0.1
    done
    # A run that ended before its third sample (the virtual amplifier did not
    # start in time on a busy machine, say) has no outputs to work on: say so,
    # with the run's own log, and stop; do not go on to fail on a missing file.
    if [ "$(wc -l 2>/dev/null <"$work/$1/samples.csv" || echo 0)" -lt 4 ]; then
        echo "FAIL $1: the run did not take three samples (it ended, or took over 10 minutes); its log:"
        sed 's/^/       /' "$work/$1.log"
        exit 1
    fi
}
finish() {
    status=0
    wait "$run" || status=$?
    run=""
}
# The process ID of $2 (amp, tcp, ws) in the run $1.
pid_of() { sed -n "s/^start .* $2=\([0-9]*\).*/\1/p" "$work/$1/summary.txt"; }

start healthy 5
finish
check "a run left alone passes" 0 '^PASS 5 minutes, 6 samples' "$work/healthy.log"

# What `git stash` and `git stash pop` do to a tracked file: another file
# with the same bytes takes its name.
start replaced 60
cp "$work/replaced/tcp.out" "$work/copy"
mv "$work/copy" "$work/replaced/tcp.out"
finish
check "a replaced output file fails the run" 1 '^FAIL .* an output file was replaced' "$work/replaced.log"

# Alive, its connection open, and no line more.
start stalled 60
kill -STOP "$(pid_of stalled ws)"
finish
check "a run that stops changing fails" 1 '^FAIL .* the changes stopped' "$work/stalled.log"
status=0
grep -c 'Reading = ' "$work/stalled/stall.txt" >"$work/reads" || true
check "the stall report has the meters read over new connections" 0 '^[1-9]' "$work/reads"

git init -q "$work/repo"
status=0
scripts/endurance.sh --minutes 1 --out "$work/repo/out" >"$work/repo.log" 2>&1 || status=$?
check "a directory in a git working tree is refused" 2 'is in a git working tree' "$work/repo.log"

if [ "$failed" -eq 0 ]; then
    echo "endurance test: all OK"
else
    echo "endurance test: FAILED"
fi
exit "$failed"
