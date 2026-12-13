#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
    . "$HOME/.cargo/env"
fi
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p aes70-device --all-targets --features tokio -- -D warnings
cargo clippy -p aes70-controller --all-targets --features tokio -- -D warnings
cargo clippy -p aes70-net --all-targets --all-features -- -D warnings
cargo test --workspace
cargo test -p aes70-device --features tokio
# With the doc tests: the crate README's examples, the TCP ones included.
cargo test -p aes70-controller --features tokio
# With the doc tests: the crate README's examples.
cargo test -p aes70-net --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-model -p aes70-ocp1
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-device --features tokio
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-controller
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-controller --features tokio
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-net --all-features
# Each feature of aes70-net builds alone.
cargo check -p aes70-net --no-default-features --features device
cargo check -p aes70-net --no-default-features --features controller
if rustup toolchain list 2>/dev/null | grep -q '^1\.81\.0'; then
    cargo +1.81.0 check -p aes70-model -p aes70-ocp1
else
    echo "SKIP: Rust 1.81.0 not installed; aes70-model and aes70-ocp1 not checked on their rust-version"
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
