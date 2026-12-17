#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
# Checks the virtual-amp example of aes70-net with AES70py (MIT, in
# reference/aes70py, not committed) as the controller. Not part of
# scripts/check.sh. Needs Python 3.12 or newer. AES70py needs the package
# `promise`: when the Python found cannot import it, version 2.3 is installed
# with pip into a virtual environment under target/device-check-venv (with its
# own dependency, `six`; nothing outside target/).
#
# Starts the example on a port the system chooses and always stops it.
#
# Exit status: 0 no MISMATCH (LIBRARY-FAULT lines do not fail the run; or the
#              reference checkout is absent),
#              1 a mismatch, the example did not build, or it did not start,
#              3 no Python >= 3.12 found, AES70py absent with AES70_REQUIRE_AES70PY=1,
#              or `promise` could not be installed
#              (nothing was checked).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

# AES70py is read from reference/aes70py (a checkout, not committed) when
# that exists, else from the Python's own site-packages (pip install
# aes70py==1.2, as CI does). With neither, the check is skipped, or fails
# with AES70_REQUIRE_AES70PY=1 (which CI sets).
aes70py_path=""
if [ -d reference/aes70py/src/aes70 ]; then
    aes70py_path=reference/aes70py/src
fi

py=""
for cand in ${AES70_PYTHON:-} python3.14 python3.13 python3.12 python3 python; do
    if command -v "$cand" >/dev/null 2>&1 &&
        "$cand" -c 'import sys; sys.exit(0 if sys.version_info >= (3, 12) else 1)' >/dev/null 2>&1; then
        py="$cand"
        break
    fi
done
if [ -z "$py" ]; then
    echo "SKIP: no Python >= 3.12 (AES70py needs it); device check NOT RUN" >&2
    exit 3
fi

if [ -z "$aes70py_path" ] && ! "$py" -c 'import aes70' >/dev/null 2>&1; then
    if [ "${AES70_REQUIRE_AES70PY:-0}" = 1 ]; then
        echo "error: AES70py is not installed (pip install aes70py==1.2) and reference/aes70py is absent; device check NOT RUN" >&2
        exit 3
    fi
    echo "SKIP: reference/aes70py absent and AES70py not installed; nothing was checked"
    exit 0
fi
# The version pinned is the one this script was checked with.
promise_version=2.3
if ! "$py" -c 'import promise' >/dev/null 2>&1; then
    venv=target/device-check-venv
    if ! "$venv/bin/python" -c 'import promise' >/dev/null 2>&1; then
        echo "installing AES70py's dependency 'promise' into $venv"
        if ! { "$py" -m venv "$venv" && "$venv/bin/python" -m pip install -q --disable-pip-version-check "promise==$promise_version"; }; then
            echo "SKIP: could not install 'promise'; device check NOT RUN" >&2
            exit 3
        fi
    fi
    py="$venv/bin/python"
fi

# Build the example and find its executable, so that the process started is
# the example itself (not cargo) and can be stopped.
# Compiler messages are rendered to stderr, so a build error is visible.
build_status=0
amp="$(cargo build -q -p aes70-net --features device --example virtual-amp \
    --message-format=json-render-diagnostics |
    "$py" -c '
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "compiler-artifact" and m["target"]["name"] == "virtual-amp" and m.get("executable"):
        print(m["executable"])
')" || build_status=$?
if [ "$build_status" -ne 0 ] || [ -z "$amp" ]; then
    echo "error: the virtual-amp example did not build (see the compiler output above); nothing was checked" >&2
    exit 1
fi

out="$(mktemp "${TMPDIR:-/tmp}/device-check.XXXXXX")"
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
trap 'stop_amp; rm -f "$out"' EXIT
trap 'exit 130' INT TERM

# By address, without --announce: no multicast DNS on this machine's network.
"$amp" --bind 127.0.0.1 --port 0 >"$out" 2>&1 &
amp_pid=$!
port=""
for _ in $(seq 1 100); do
    port="$(sed -n 's/^listening on //p' "$out")"
    [ -n "$port" ] && break
    if ! kill -0 "$amp_pid" 2>/dev/null; then
        break
    fi
    sleep 0.1
done
if [ -z "$port" ]; then
    echo "error: virtual-amp did not start listening; its output:" >&2
    cat "$out" >&2
    exit 1
fi
echo "virtual-amp listening on port $port"

status=0
PYTHONPATH="$aes70py_path" "$py" scripts/device-check-aes70py.py "$port" || status=$?
stop_amp
echo "virtual-amp said: $(tr '\n' ' ' <"$out")"
exit "$status"
