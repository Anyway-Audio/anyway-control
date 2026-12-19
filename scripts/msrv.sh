#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
#
# Checks each library crate on the Rust version it declares (`rust-version`),
# with every feature it has that a user can switch on and its path
# dependencies as they are in this tree.
#
#   scripts/msrv.sh          check every crate (what scripts/check.sh runs)
#   scripts/msrv.sh --list   print the toolchains needed, one per line
#
# A toolchain that is not installed is a SKIP line, and an error when
# AES70_REQUIRE_TOOLCHAINS=1 (CI sets it), so a runner without one fails
# the check and never skips it.
#
# The table below is checked against `cargo metadata`: a crate whose
# declared rust-version has no entry at that version here, or an entry whose
# version is not the crate's declared one and not marked "extra", is an
# error, so a rust-version cannot be raised in a Cargo.toml and go
# unchecked. An "extra" entry checks a feature that needs a newer Rust than
# the crate declares (anyway-control-discovery's network side, anyway-control-net's).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

# crate | toolchain | extra? | cargo arguments
table=(
    "anyway-control-model|1.81.0||"
    "anyway-control-ocp1|1.81.0||--all-features"
    "anyway-control-device|1.82.0||--all-features"
    "anyway-control-client|1.83.0||--all-features"
    "anyway-control-web|1.83.0||--all-features"
    "anyway-control-net|1.85.0||--all-features"
    "anyway-control-discovery|1.81.0||"
    "anyway-control-discovery|1.85.0|extra|--all-features"
    "anyway-control-discovery|1.85.0|extra|--features net"
    # The library only (check, no --tests): its tests need 1.88, for the
    # icu_normalizer 2.4 under the boon dev-dependency; stable builds them.
    "anyway-control-nmos|1.85.0||"
    "anyway-control-face|1.82.0||--all-features"
)

if [ "${1:-}" = "--list" ]; then
    for row in "${table[@]}"; do
        IFS='|' read -r _ toolchain _ _ <<<"$row"
        echo "$toolchain"
    done | sort -u
    exit 0
fi

# Every workspace crate that declares a rust-version, as "name version".
declared="$(cargo metadata --no-deps --format-version 1 --locked | python3 -I -c '
import json, sys
for p in json.load(sys.stdin)["packages"]:
    v = p.get("rust_version")
    if v:
        print(p["name"], v if v.count(".") == 2 else v + ".0")
')"
bad=0
for row in "${table[@]}"; do
    IFS='|' read -r crate toolchain extra _ <<<"$row"
    [ -n "$extra" ] && continue
    if ! grep -qx "$crate $toolchain" <<<"$declared"; then
        echo "error: table says $crate is checked on $toolchain; its Cargo.toml declares: $(grep "^$crate " <<<"$declared" | cut -d' ' -f2)" >&2
        bad=1
    fi
done
while read -r crate version; do
    # Programs built from this repository, not libraries (not published).
    case $crate in anyway-control-cli | anyway-control-gen) continue ;; esac
    if ! printf '%s\n' "${table[@]}" | grep -q "^$crate|$version||"; then
        echo "error: $crate declares rust-version $version and scripts/msrv.sh has no entry for it" >&2
        bad=1
    fi
done <<<"$declared"
[ "$bad" = 0 ] || exit 1

skip() {
    if [ "${AES70_REQUIRE_TOOLCHAINS:-}" = "1" ]; then
        echo "error: $1 (AES70_REQUIRE_TOOLCHAINS=1: it may not be skipped)" >&2
        exit 1
    fi
    echo "SKIP: $1"
}
# Captured first: under pipefail, `grep -q` ending a pipe early can fail it.
installed="$(rustup toolchain list 2>/dev/null || true)"
for row in "${table[@]}"; do
    IFS='|' read -r crate toolchain _ args <<<"$row"
    if ! grep -q "^$toolchain" <<<"$installed"; then
        skip "Rust $toolchain not installed; $crate ${args:-(default features)} not checked on it"
        continue
    fi
    echo "msrv: $crate ${args:-(default features)} on $toolchain"
    # shellcheck disable=SC2086
    cargo "+$toolchain" check -p "$crate" $args
done
