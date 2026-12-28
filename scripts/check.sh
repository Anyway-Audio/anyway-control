#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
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
# Every source file starts with the licence header (CONTRIBUTING.md).
scripts/check-licence-notice.sh
# Clocks are leader and follower; the word check and its own tests.
scripts/check-words.sh --self-test
scripts/check-words.sh
# The CLA check's own tests, and CLA.md against its recorded SHA-256.
scripts/check-cla.sh --self-test
# No test, example or doctest can start multicast DNS on this machine's
# network unasked (see the script).
scripts/no-real-mdns.sh
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p anyway-control-net --all-targets --all-features -- -D warnings
cargo clippy -p anyway-control-web --all-targets --features wasm -- -D warnings
cargo clippy -p anyway-control-web --all-targets --features secure -- -D warnings
# anyway-control-discovery's network side (features net and server);
# without them it is in the workspace runs above.
cargo clippy -p anyway-control-discovery --all-targets --all-features -- -D warnings
cargo clippy -p anyway-control-discovery --all-targets --features net -- -D warnings
# server without server-web: anyway-control-net with device only (no web).
cargo clippy -p anyway-control-discovery --all-targets --features server -- -D warnings
# anyway-control's test hook (tests/discovery_loopback.rs, which CI runs on its own).
cargo clippy -p anyway-control-cli --all-targets --features test-hooks -- -D warnings
cargo test --workspace
# The NMOS registry (feature registry) and its listener: the workspace run
# has them through anyway-nmos-registry; named here so that they cannot
# silently stop running. Loopback TCP only; no multicast DNS is started.
cargo clippy -p anyway-control-nmos --all-targets --all-features -- -D warnings
cargo clippy -p anyway-control-nmos-net --all-targets --all-features -- -D warnings
cargo test -p anyway-control-nmos --all-features
cargo test -p anyway-control-nmos-net --all-features
cargo check -p anyway-control-nmos-net --no-default-features
# The NMOS model does no I/O: only is12-net brings tokio in, on any target.
cargo check -p anyway-control-nmos --no-default-features --features is12-net
for f in "" is12 registry,is12; do
    cargo tree -p anyway-control-nmos --no-default-features --features "$f" -e normal --prefix none --target all |
        awk '/^(tokio|mio|futures|tungstenite|anyway-http)/ { print "error: anyway-control-nmos (features: '"$f"') pulls in " $0; bad = 1 } END { exit bad }'
done
# Each crate alone, with only its own features and dev-dependencies: in
# the workspace's build a dev-dependency's features are unified for all
# (anyway-control-discovery's anyway-control-net with controller, say), which could hide a
# feature another crate forgot to ask for.
for crate in anyway-control-model anyway-control-ocp1 anyway-control-device anyway-control-client anyway-control-net anyway-control-web anyway-control-discovery anyway-control-nmos anyway-control-nmos-net anyway-control-face anyway-control-gen anyway-control-cli anyway-nmos-registry anyway-nmos-control; do
    cargo check -p "$crate" --tests
done
cargo check -p anyway-control-cli --tests --features test-hooks
# anyway-control's tests that run the program need its test-hooks build (no real
# multicast DNS driver in it), so the workspace run above skips them:
# named here, so that they cannot silently stop running (cargo fails on a
# --test it cannot build). The loopback one is ignored (CI runs it).
cargo test -p anyway-control-cli --features test-hooks --bin anyway-control --test cli --test watch --test discovery_loopback
# With the doc tests: the crate README's examples.
cargo test -p anyway-control-net --all-features
# Against a simulated engine, no sockets; the loopback test is ignored
# (tests/net_loopback.rs says how to run it).
cargo test -p anyway-control-discovery --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-model -p anyway-control-ocp1
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-device -p anyway-control-client
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-net --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-web --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-discovery
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-discovery --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-nmos
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-nmos --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-nmos-net --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p anyway-control-face --all-features
# The face without std or the engine, and each alone.
cargo check -p anyway-control-face --no-default-features
cargo check -p anyway-control-face --no-default-features --features engine
cargo check -p anyway-control-face --no-default-features --features std
# Each feature of anyway-control-net builds alone.
cargo check -p anyway-control-net --no-default-features --features device
cargo check -p anyway-control-net --no-default-features --features controller
cargo check -p anyway-control-net --no-default-features --features websocket
cargo check -p anyway-control-net --no-default-features --features web
cargo check -p anyway-control-net --no-default-features --features websocket,unstable-tungstenite
# Secure control on each side alone.
cargo clippy -p anyway-control-net --no-default-features --features secure,device -- -D warnings
cargo clippy -p anyway-control-net --no-default-features --features secure,controller -- -D warnings
cargo test -p anyway-control-net --no-default-features --features web,controller
# The fuzz targets and their seed maker still build (fuzz/ is its own
# workspace, so nothing above sees them). A check only, on this toolchain:
# running them wants nightly and cargo-fuzz (fuzz/README.md).
(cd fuzz && cargo check --locked --all-targets)
# Each library crate on the rust-version it declares, with all its
# features (the table and its checks against Cargo.toml are in the script).
# A missing toolchain is a SKIP, and an error with AES70_REQUIRE_TOOLCHAINS=1.
scripts/msrv.sh
if [ -f reference/AES70-2-2024-AnnexA.xmi ]; then
    cargo run -q -p anyway-control-gen -- --xmi reference/AES70-2-2024-AnnexA.xmi --out crates/anyway-control-model/src/generated --ocp1-out crates/anyway-control-ocp1/src --device-out crates/anyway-control-device/src --controller-out crates/anyway-control-client/src --check
elif [ "${AES70_REQUIRE_MODEL:-}" = "1" ]; then
    echo "error: reference model absent and AES70_REQUIRE_MODEL=1: put it at reference/AES70-2-2024-AnnexA.xmi" >&2
    exit 1
else
    echo "SKIP: reference model absent"
fi
cargo build -p anyway-control-model --target thumbv7em-none-eabihf
cargo build -p anyway-control-ocp1 --target thumbv7em-none-eabihf
cargo build -p anyway-control-device --target thumbv7em-none-eabihf
cargo build -p anyway-control-client --target thumbv7em-none-eabihf
cargo build -p anyway-control-client --features json --target thumbv7em-none-eabihf
cargo build -p anyway-control-discovery --target thumbv7em-none-eabihf
cargo build -p anyway-control-face --target thumbv7em-none-eabihf
cargo build -p anyway-control-face --features engine --target thumbv7em-none-eabihf
# The browser's AES70 client is these cores compiled to WebAssembly: they
# must keep building for wasm32-unknown-unknown, with and without std.
wasm_targets="$(rustup target list --installed 2>/dev/null || true)"
if grep -qx 'wasm32-unknown-unknown' <<<"$wasm_targets"; then
    cargo build -p anyway-control-model --target wasm32-unknown-unknown
    cargo build -p anyway-control-ocp1 --target wasm32-unknown-unknown
    cargo build -p anyway-control-device --target wasm32-unknown-unknown
    cargo build -p anyway-control-device --features std --target wasm32-unknown-unknown
    cargo build -p anyway-control-client --target wasm32-unknown-unknown
    cargo build -p anyway-control-client --features std --target wasm32-unknown-unknown
    cargo build -p anyway-control-discovery --target wasm32-unknown-unknown
    # And the browser crate, with and without its exports.
    cargo build -p anyway-control-web --target wasm32-unknown-unknown
    cargo build -p anyway-control-web --features wasm --target wasm32-unknown-unknown
else
    skip "target wasm32-unknown-unknown not installed (rustup target add wasm32-unknown-unknown); the cores and anyway-control-web not built for WebAssembly"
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
