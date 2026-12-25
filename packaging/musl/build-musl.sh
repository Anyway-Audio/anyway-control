#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# Builds the static musl programs, run as root in a clean Alpine container of the machine's
# own architecture, from the repository:
#   docker run --rm -e RUST_TOOLCHAIN=1.100.1 -v "$PWD:/src" -w /src alpine:3.23 sh packaging/musl/build-musl.sh OUTDIR
# `cargo build --release --locked` of the three programs for <arch>-unknown-linux-musl, and
# writes OUTDIR/anyway-control, OUTDIR/anyway-nmos-control, OUTDIR/anyway-nmos-registry
# (stripped, static, no interpreter) and OUTDIR/THIRD-PARTY-NOTICES.txt.
# CARGO_TARGET_DIR is honoured; RUST_TOOLCHAIN (default stable; release.yml gives the
# release's pinned version) is what rustup installs. rustup's installer is downloaded by
# version and refused unless it has the SHA-256 written here.

set -eu
out=$1
# rustup-init, from https://static.rust-lang.org/rustup/archive/<version>/<target>/ (each
# file's .sha256 is beside it).
rustup_version=1.29.4
case "$(uname -m)" in
  x86_64) target=x86_64-unknown-linux-musl rustup_sum=a397e77f0ad7c5238e11a33ac1b3dfe93afe226fe58eea5193b137046c9e1fce ;;
  aarch64) target=aarch64-unknown-linux-musl rustup_sum=d1a89ace81f633bc00a712e34a95fb4131609ac7f1f1719657742709b18116c7 ;;
  *) echo "build-musl.sh: no musl build for $(uname -m)" >&2; exit 1 ;;
esac
[ -f /etc/alpine-release ] || { echo "build-musl.sh: run in an Alpine container" >&2; exit 1; }

apk add --no-cache build-base curl git python3 >/dev/null

work=$(mktemp -d)
if ! command -v cargo >/dev/null 2>&1; then
  curl -fsSL -o "$work/rustup-init" "https://static.rust-lang.org/rustup/archive/$rustup_version/$target/rustup-init"
  echo "$rustup_sum  $work/rustup-init" | sha256sum -c -
  chmod +x "$work/rustup-init"
  "$work/rustup-init" -y -q --profile minimal --default-toolchain "${RUST_TOOLCHAIN:-stable}"
  # shellcheck source=/dev/null
  . "$HOME/.cargo/env"
fi
# rust-toolchain.toml at the root names its own version; the pinned one is said outright.
export RUSTUP_TOOLCHAIN="${RUST_TOOLCHAIN:-stable}"
rustup target add "$target" >/dev/null 2>&1 || true
rustc --version

# With the musl target's crt-static default the programs are linked statically.
cargo build --release --locked --target "$target" \
  -p anyway-control-cli -p anyway-nmos-control -p anyway-nmos-registry
mkdir -p "$out"
for p in anyway-control anyway-nmos-control anyway-nmos-registry; do
  # Stripped (a small board's storage).
  strip -o "$out/$p" "${CARGO_TARGET_DIR:-target}/$target/release/$p"
done
musl_version=$(apk list -I musl | head -n 1 | cut -d' ' -f1 | sed 's/^musl-//; s/-r[0-9]*$//')
python3 -I scripts/third-party-notices.py --target "$target" --musl-version "$musl_version" -o "$out/THIRD-PARTY-NOTICES.txt"
rm -rf "$work"
# No interpreter, no shared library: static programs.
for p in anyway-control anyway-nmos-control anyway-nmos-registry; do
  if readelf -l "$out/$p" | grep -q 'INTERP'; then
    echo "build-musl.sh: $p has an interpreter (not static)" >&2; exit 1
  fi
  if readelf -d "$out/$p" 2>/dev/null | grep -q 'NEEDED'; then
    echo "build-musl.sh: $p needs a shared library (not static)" >&2; exit 1
  fi
  ls -l "$out/$p"
  "$out/$p" --version
done
