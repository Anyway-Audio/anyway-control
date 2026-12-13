# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Sourced by scripts/web-size.sh and scripts/web-node-test.sh: builds
# aes70-web's module and runs wasm-bindgen on it.

if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi

# The wasm-bindgen version Cargo.lock holds.
web_lock_version() {
    awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock
}

# web_build <nodejs|web>: sets WEB_RUSTC_WASM, WEB_PKG and
# WEB_BINDGEN_VERSION; returns 1, after a SKIP line, when the target or the
# CLI is missing; exits on a build failure.
web_build() {
    local target="$1"
    if ! rustup target list --installed 2>/dev/null | grep -qx 'wasm32-unknown-unknown'; then
        echo "SKIP: target wasm32-unknown-unknown not installed (rustup target add wasm32-unknown-unknown)"
        return 1
    fi
    local want bindgen have
    want="$(web_lock_version)"
    bindgen="${WASM_BINDGEN:-}"
    if [ -z "$bindgen" ]; then
        if [ -x "$HOME/.cache/primo-wasm-tools/bin/wasm-bindgen" ]; then
            bindgen="$HOME/.cache/primo-wasm-tools/bin/wasm-bindgen"
        elif command -v wasm-bindgen >/dev/null 2>&1; then
            bindgen="$(command -v wasm-bindgen)"
        fi
    fi
    if [ -z "$bindgen" ]; then
        echo "SKIP: wasm-bindgen CLI $want not found (cargo install --locked --root \"\$HOME/.cache/primo-wasm-tools\" wasm-bindgen-cli --version $want)"
        return 1
    fi
    have="$("$bindgen" --version | awk '{ print $2 }')"
    if [ "$have" != "$want" ]; then
        echo "error: $bindgen is wasm-bindgen $have; Cargo.lock has $want" >&2
        exit 1
    fi
    local dir="${CARGO_TARGET_DIR:-target}"
    cargo build -q -p aes70-web --features wasm --profile wasm-release --target wasm32-unknown-unknown
    WEB_RUSTC_WASM="$dir/wasm32-unknown-unknown/wasm-release/aes70_web.wasm"
    WEB_PKG="$dir/aes70-web-pkg/$target"
    WEB_BINDGEN_VERSION="$have"
    rm -rf "$WEB_PKG"
    "$bindgen" --target "$target" --remove-name-section --remove-producers-section \
        --out-dir "$WEB_PKG" "$WEB_RUSTC_WASM"
}
