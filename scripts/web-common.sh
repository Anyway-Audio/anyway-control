# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
#
# Sourced by scripts/web-size.sh, scripts/web-secure-size.sh and
# scripts/web-node-test.sh: builds a module and runs wasm-bindgen on it.

if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

# The wasm-bindgen version Cargo.lock holds.
web_lock_version() {
    awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock
}

# web_skip <reason>: a tool is missing. Prints "SKIP: <reason>" and returns,
# as scripts/check.sh does for a missing toolchain; with AES70_REQUIRE_WEB=1
# (CI sets it) it is an error instead (exit 1), so a runner that lacks
# a tool fails the check and never skips the test.
web_skip() {
    if [ "${AES70_REQUIRE_WEB:-}" = "1" ]; then
        echo "error: $1 (AES70_REQUIRE_WEB=1: the Node test may not be skipped)" >&2
        exit 1
    fi
    echo "SKIP: $1"
}

# web_build <nodejs|web>: sets WEB_RUSTC_WASM, WEB_PKG and
# WEB_BINDGEN_VERSION; returns 1, after a SKIP line (web_skip), when the
# target or the CLI is missing; exits on a build failure.
web_build() {
    web_module anyway-control-web anyway_control_web "$1" --features wasm
}

# web_module <package> <its library's name> <nodejs|web> [cargo's arguments]:
# web_build's work, for any package that makes a module.
web_module() {
    local package="$1" library="$2" target="$3"
    shift 3
    # Captured first: under pipefail, `grep -q` ending a pipe early can fail it.
    local targets
    targets="$(rustup target list --installed 2>/dev/null || true)"
    if ! grep -qx 'wasm32-unknown-unknown' <<<"$targets"; then
        web_skip "target wasm32-unknown-unknown not installed (rustup target add wasm32-unknown-unknown)"
        return 1
    fi
    local want bindgen have
    want="$(web_lock_version)"
    bindgen="${WASM_BINDGEN:-}"
    if [ -z "$bindgen" ]; then
        if [ -x "$HOME/.cache/anyway-control-wasm-tools/bin/wasm-bindgen" ]; then
            bindgen="$HOME/.cache/anyway-control-wasm-tools/bin/wasm-bindgen"
        elif [ -x "$HOME/.cache/primo-wasm-tools/bin/wasm-bindgen" ]; then
            # The directory's name before the rename; still read.
            bindgen="$HOME/.cache/primo-wasm-tools/bin/wasm-bindgen"
        elif command -v wasm-bindgen >/dev/null 2>&1; then
            bindgen="$(command -v wasm-bindgen)"
        fi
    fi
    if [ -z "$bindgen" ]; then
        web_skip "wasm-bindgen CLI $want not found (scripts/web-tools.sh installs it)"
        return 1
    fi
    have="$("$bindgen" --version | awk '{ print $2 }')"
    if [ "$have" != "$want" ]; then
        echo "error: $bindgen is wasm-bindgen $have; Cargo.lock has $want" >&2
        exit 1
    fi
    local dir="${CARGO_TARGET_DIR:-target}"
    # `|| exit 1`: `set -e` does not hold in here, for callers write
    # `web_build ... || exit 0`, and a failed build must not pass, nor the
    # module of an earlier one be measured.
    cargo build -q -p "$package" "$@" --profile wasm-release --target wasm32-unknown-unknown || exit 1
    WEB_RUSTC_WASM="$dir/wasm32-unknown-unknown/wasm-release/$library.wasm"
    WEB_PKG="$dir/$package-pkg/$target"
    WEB_BINDGEN_VERSION="$have"
    rm -rf "$WEB_PKG"
    "$bindgen" --target "$target" --remove-name-section --remove-producers-section \
        --out-dir "$WEB_PKG" "$WEB_RUSTC_WASM" || exit 1
}
