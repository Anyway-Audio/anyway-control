#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
# Interop check of aes70-ocp1 against AES70py (MIT: reference/aes70py, not committed, or pip install aes70py==1.2).
# Not part of scripts/check.sh. Needs Python 3.12 or newer; installs nothing.
#
# Exit status: 0 no MISMATCH (lines may still be UNCHECKED or LIBRARY-FAULT, which
#              do not fail the run; or the reference checkout is absent),
#              1 a mismatch, 2 bad vector input,
#              3 no Python >= 3.12 found, or (AES70_REQUIRE_AES70PY=1) AES70py
#              absent (nothing was run). AES70_PYTHON names the Python to use first.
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
    echo "SKIP: no Python >= 3.12 (AES70py needs it); interop check NOT RUN" >&2
    exit 3
fi

if [ -z "$aes70py_path" ] && ! "$py" -c 'import aes70' >/dev/null 2>&1; then
    if [ "${AES70_REQUIRE_AES70PY:-0}" = 1 ]; then
        echo "error: AES70py is not installed (pip install aes70py==1.2) and reference/aes70py is absent; interop check NOT RUN" >&2
        exit 3
    fi
    echo "SKIP: reference/aes70py absent and AES70py not installed; nothing was checked"
    exit 0
fi

vectors="$(cargo run -q -p aes70-ocp1 --example vectors)"
printf '%s\n' "$vectors" | PYTHONPATH="$aes70py_path" "$py" scripts/interop-aes70py.py
