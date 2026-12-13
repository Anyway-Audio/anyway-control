#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
# Interop check of aes70-ocp1 against AES70py (MIT, in reference/aes70py, not committed).
# Not part of scripts/check.sh. Needs Python 3.12 or newer; installs nothing.
#
# Exit status: 0 no MISMATCH (lines may still be UNCHECKED or LIBRARY-FAULT, which
#              do not fail the run; or the reference checkout is absent),
#              1 a mismatch, 2 bad vector input,
#              3 no Python >= 3.12 found (nothing was run).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

if [ ! -d reference/aes70py/src/aes70 ]; then
    echo "SKIP: reference/aes70py absent; nothing was checked"
    exit 0
fi

py=""
for cand in python3.14 python3.13 python3.12 python3 python; do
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

vectors="$(cargo run -q -p aes70-ocp1 --example vectors)"
printf '%s\n' "$vectors" | PYTHONPATH=reference/aes70py/src "$py" scripts/interop-aes70py.py
