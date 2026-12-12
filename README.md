# aes70-rs

An implementation of AES70-2024 (OCA), the audio device control standard, in Rust. Work in progress and unpublished.

Licensed under MIT OR Apache-2.0.

## What exists today

- `tools/aes70-gen`: a generator that reads the official class model and writes Rust source.
- `crates/aes70-model`: the generated crate. It is `no_std` (with `alloc`), has no dependencies, and holds the AES70 data types and the class ID tables.

There is no networking yet.

## Layout

- `tools/aes70-gen/`: the generator, its tests, and `overrides.toml`.
- `crates/aes70-model/`: the generated model crate; the files in `src/generated/` are never edited by hand.
- `scripts/check.sh`: the full check.
- `reference/`: the official model file (not committed).

## Check

    scripts/check.sh

This runs formatting, clippy, the tests, the generator in `--check` mode (skipped when the model file is absent), and a build of `aes70-model` for `thumbv7em-none-eabihf`.

Without the model file, the checks and tests that need it print `SKIP: reference model absent` and pass. Set `AES70_REQUIRE_MODEL=1` to make its absence a failure instead, in `scripts/check.sh` and in every test that reads the model:

    AES70_REQUIRE_MODEL=1 scripts/check.sh

## Regenerate

    cargo run -p aes70-gen -- --xmi reference/AES70-2-2024-AnnexA.xmi --out crates/aes70-model/src/generated

Add `--check` to compare without writing: it exits 3 and lists the stale files if the committed files differ. The second line of `generated/mod.rs` is the SHA-256 of the model file the code was generated from, so `--check` also reports a different model file as stale.

## The model file

The model is AES70-2-2024 Annex A, an XMI file from the OCA Alliance website. It is not committed; put it at `reference/AES70-2-2024-AnnexA.xmi`.

`tools/aes70-gen/overrides.toml` records every correction to the official model, each with its reason.
