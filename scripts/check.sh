#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi
# skip <reason>: a toolchain or target is missing. Prints "SKIP: <reason>";
# with AES70_REQUIRE_TOOLCHAINS=1 (CI sets it) it is an error instead, so a
# runner that lacks one fails the check and never skips silently.
skip() {
    if [ "${AES70_REQUIRE_TOOLCHAINS:-}" = "1" ]; then
        echo "error: $1 (AES70_REQUIRE_TOOLCHAINS=1: it may not be skipped)" >&2
        exit 1
    fi
    echo "SKIP: $1"
}
cargo fmt --all --check
# No test, example or doctest can start multicast DNS on this machine's
# network unasked (see the script).
scripts/no-real-mdns.sh
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p aes70-net --all-targets --all-features -- -D warnings
cargo clippy -p aes70-web --all-targets --features wasm -- -D warnings
# aes70-discovery's network side (features net and server, Rust 1.85);
# without them it is in the workspace runs above.
cargo clippy -p aes70-discovery --all-targets --all-features -- -D warnings
cargo clippy -p aes70-discovery --all-targets --features net -- -D warnings
# server without server-web: aes70-net with device only (no web).
cargo clippy -p aes70-discovery --all-targets --features server -- -D warnings
# oca's test hook (tests/discovery_loopback.rs, which CI runs on its own).
cargo clippy -p oca --all-targets --features test-hooks -- -D warnings
cargo test --workspace
# Each crate alone, with only its own features and dev-dependencies: in
# the workspace's build a dev-dependency's features are unified for all
# (aes70-discovery's aes70-net with controller, say), which could hide a
# feature another crate forgot to ask for.
for crate in aes70-model aes70-ocp1 aes70-device aes70-controller aes70-net aes70-web aes70-discovery aes70-gen oca; do
    cargo check -p "$crate" --tests
done
cargo check -p oca --tests --features test-hooks
# oca's tests that run the program need its test-hooks build (no real
# multicast DNS driver in it), so the workspace run above skips them:
# named here, so that they cannot silently stop running (cargo fails on a
# --test it cannot build). The loopback one is ignored (CI runs it).
cargo test -p oca --features test-hooks --bin oca --test cli --test watch --test discovery_loopback
# With the doc tests: the crate README's examples.
cargo test -p aes70-net --all-features
# Against a simulated engine, no sockets; the loopback test is ignored
# (tests/net_loopback.rs says how to run it).
cargo test -p aes70-discovery --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-model -p aes70-ocp1
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-device -p aes70-controller
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-net --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-web --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-discovery
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-discovery --all-features
# Each feature of aes70-net builds alone.
cargo check -p aes70-net --no-default-features --features device
cargo check -p aes70-net --no-default-features --features controller
cargo check -p aes70-net --no-default-features --features websocket
cargo check -p aes70-net --no-default-features --features web
cargo check -p aes70-net --no-default-features --features websocket,unstable-tungstenite
cargo test -p aes70-net --no-default-features --features web,controller
if rustup toolchain list 2>/dev/null | grep -q '^1\.81\.0'; then
    cargo +1.81.0 check -p aes70-model -p aes70-ocp1 -p aes70-discovery
else
    skip "Rust 1.81.0 not installed; aes70-model, aes70-ocp1 and aes70-discovery not checked on their rust-version"
fi
if rustup toolchain list 2>/dev/null | grep -q '^1\.82\.0'; then
    cargo +1.82.0 check -p aes70-device
else
    skip "Rust 1.82.0 not installed; aes70-device not checked on its rust-version"
fi
if rustup toolchain list 2>/dev/null | grep -q '^1\.83\.0'; then
    cargo +1.83.0 check -p aes70-controller
    cargo +1.83.0 check -p aes70-web --features wasm
else
    skip "Rust 1.83.0 not installed; aes70-controller and aes70-web not checked on their rust-version"
fi
if rustup toolchain list 2>/dev/null | grep -q '^1\.85\.0'; then
    cargo +1.85.0 check -p aes70-net --all-features
    # Its network side needs 1.85, not the crate's 1.81: never built on 1.81.0.
    cargo +1.85.0 check -p aes70-discovery --features net
    cargo +1.85.0 check -p aes70-discovery --all-features
else
    skip "Rust 1.85.0 not installed; aes70-net and aes70-discovery's feature net not checked on their rust-version"
fi
if [ -f reference/AES70-2-2024-AnnexA.xmi ]; then
    cargo run -q -p aes70-gen -- --xmi reference/AES70-2-2024-AnnexA.xmi --out crates/aes70-model/src/generated --ocp1-out crates/aes70-ocp1/src --device-out crates/aes70-device/src --controller-out crates/aes70-controller/src --check
elif [ "${AES70_REQUIRE_MODEL:-}" = "1" ]; then
    echo "error: reference model absent and AES70_REQUIRE_MODEL=1: put it at reference/AES70-2-2024-AnnexA.xmi" >&2
    exit 1
else
    echo "SKIP: reference model absent"
fi
cargo build -p aes70-model --target thumbv7em-none-eabihf
cargo build -p aes70-ocp1 --target thumbv7em-none-eabihf
cargo build -p aes70-device --target thumbv7em-none-eabihf
cargo build -p aes70-controller --target thumbv7em-none-eabihf
cargo build -p aes70-discovery --target thumbv7em-none-eabihf
# The browser's AES70 client is these cores compiled to WebAssembly: they
# must keep building for wasm32-unknown-unknown, with and without std.
if rustup target list --installed 2>/dev/null | grep -qx 'wasm32-unknown-unknown'; then
    cargo build -p aes70-model --target wasm32-unknown-unknown
    cargo build -p aes70-ocp1 --target wasm32-unknown-unknown
    cargo build -p aes70-device --target wasm32-unknown-unknown
    cargo build -p aes70-device --features std --target wasm32-unknown-unknown
    cargo build -p aes70-controller --target wasm32-unknown-unknown
    cargo build -p aes70-controller --features std --target wasm32-unknown-unknown
    cargo build -p aes70-discovery --target wasm32-unknown-unknown
    # And the browser crate, with and without its exports.
    cargo build -p aes70-web --target wasm32-unknown-unknown
    cargo build -p aes70-web --features wasm --target wasm32-unknown-unknown
else
    skip "target wasm32-unknown-unknown not installed (rustup target add wasm32-unknown-unknown); the cores and aes70-web not built for WebAssembly"
fi
# The browser's engine, the wasm module, against a real device over a real
# WebSocket (virtual-amp's web listener on 127.0.0.1), driven from Node 22
# with its built-in WebSocket. SKIP, with the reason, when Node, the wasm
# target or the wasm-bindgen CLI of Cargo.lock's version is missing (see
# scripts/web-tools.sh); with AES70_REQUIRE_WEB=1, which CI sets, a
# missing tool is an error. A Node older than 22 is an error.
scripts/web-node-test.sh
# The virtual amplifier's control page without a browser: a static check of
# its files against the web listener's Content-Security-Policy (always), and
# its pure logic under Node (SKIP without Node, as above; an error with
# AES70_REQUIRE_WEB=1).
scripts/web-page-test.sh
