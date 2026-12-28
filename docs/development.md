# Development: layout, checks, regenerating, the model file

## Layout

- `tools/anyway-control-gen/`: the generator, its tests, and `overrides.toml`.
- `tools/anyway-control-cli/`: `anyway-control`, a command-line controller (`anyway-control info`, `anyway-control tree`, `anyway-control get`, `anyway-control set`, `anyway-control call`, `anyway-control watch`, `anyway-control browse`); not published.
- `crates/anyway-control-model/`: the generated model crate; the files in `src/generated/` are never edited by hand.
- `crates/anyway-control-ocp1/`: the wire protocol crate; `src/generated.rs` is written by the generator and never edited by hand.
- `crates/anyway-control-device/`: the device-side crate; `src/generated.rs` is written by the generator and never edited by hand.
- `crates/anyway-control-client/`: the controller-side crate; `src/generated.rs` is written by the generator and never edited by hand.
- `crates/anyway-control-net/`: the tokio network adapters (device server over TCP and any byte stream); no generated code.
- `crates/anyway-control-web/`: the browser crate (session, JSON API, wasm exports); no generated code.
- `crates/anyway-control-nmos/`: the NMOS data model (IS-04, IS-05, BCP-002, IS-09), no I/O; `tests/fixtures/amwa` holds the AMWA schemas and examples (Apache-2.0, their NOTICE kept), not in the published package.
- `crates/anyway-control-face/`: the device core's AES70 face (`no_std`): the `Host` trait, the transport, AnywayDevice and AnywayEngine objects, the register (`NUMBERS.md`, `numbers.json`) and the in-memory `VirtualHost`; no generated code.
- `crates/anyway-control-discovery/`: the DNS-SD rules (service types, TXT, instance names, device table, picker), and with feature `net` announce, browse, find and connector over `anyway-dns`; no generated code.
- `scripts/check.sh`: the full check.
- `scripts/interop.sh`: checks the wire protocol against AES70py (needs `reference/aes70py` or `pip install aes70py==1.2`, and Python 3.12 or newer; not part of the full check; CI runs it).
- `scripts/no-real-mdns.sh`: fails if a test runs `anyway-control` other than through `tools/anyway-control-cli/tests/support/anyway_control.rs`, or if code outside three gated places, or a doc code block that runs, can start a real multicast DNS driver (part of the full check).
- `scripts/device-check.sh`: starts the `virtual-amp` example on 127.0.0.1 and drives it with AES70py as the controller (same needs; not part of the full check; CI runs it).
- `scripts/controller-check.sh`: starts the `virtual-amp` example and runs every `anyway-control` command against it; `--outside` adds read-only runs against the public AES70 test devices (not part of the full check).
- `scripts/recovery-check.sh`: kills the `virtual-amp` process while two `anyway-control watch` controllers (TCP and WebSocket) watch it, starts a new one on the same ports, and checks that each says the connection is lost, comes back with the new device's value and gets a later change (loopback; run by CI, not part of the full check).
- `scripts/endurance.sh`: the 8-hour endurance run (gate M-B-13): two `anyway-control watch` controllers (TCP and WebSocket) on `virtual-amp`'s meters, on loopback; it stops and fails in the minute a process ends, a controller prints no new change or a note, or an output file is replaced, and writes its outputs outside any git working tree (Linux; run by hand). `scripts/test-endurance.sh` tests it with samples a second apart (run by CI, not part of the full check).
- `scripts/web-secure-size.sh`: the same for the module of a page's secure connection (`tools/anyway-control-page-secure`), with its JavaScript, over 200,000 bytes gzipped (needs a clang with the target wasm32 and `llvm-ar` too; run by CI).
- `scripts/web-size.sh`: builds `anyway-control-web`'s WebAssembly module in release, prints its size raw and gzipped and fails over 200,000 bytes gzipped (needs the wasm-bindgen CLI of `Cargo.lock`'s version; run by CI, not part of the full check).
- `scripts/msrv.sh`: each library crate on the `rust-version` it declares (part of the full check; CI fails if a toolchain is missing).
- `scripts/semver-report.sh`: `cargo semver-checks` against the last release on crates.io; a breaking change fails it unless CHANGELOG.md lists it under "## Unreleased" (a line naming the crate and each broken item in backquotes, marked "Breaking"; see CONTRIBUTING.md, "Semver checks"), as does a check that cannot run; CI runs it.
- `scripts/privacy-scan.sh`: fails if the tracked files, or the files of any crate `cargo publish` would upload, hold private network detail (private addresses, host names, home folders, mail addresses), with `scripts/privacy-allowlist.txt` for the synthetic ones the tests need and an optional private deny-list that is never committed; `scripts/test-privacy-scan.sh` tests it (CI's "Privacy scan and licence notices" job runs both, with `scripts/check-licence-notice.sh`).
- `scripts/check-words.sh`: fails on the old pair of words for clocks (clocks are leader and follower; "grandmaster" stays), except what `scripts/check-words-allowlist.txt` gives a reason for (names fixed by a foreign schema or program); `--self-test` tests it (part of `scripts/check.sh`, and CI's "Privacy scan and licence notices" job).
- `scripts/lan-web-check.sh` and `scripts/link-recovery-check.sh`: bench runs that need two machines on a wired LAN, not run by CI: the web listener's rules across a real LAN (gate M-B-08), and the controllers' recovery after this machine's link goes down and up (gate M-B-19). Each writes a dated log outside the repository; the log holds addresses and stays private.
- `scripts/web-node-test.sh`: builds that module for Node, starts the `virtual-amp` example with its web listener on 127.0.0.1 and drives the module against it over WebSocket from Node 22, with Node's own `WebSocket` (needs Node 22 or newer and the wasm-bindgen CLI of `Cargo.lock`'s version; part of the full check).
- `scripts/web-page.sh`: builds the `virtual-amp` example's control page (the module and its glue for the browser, the page's own files, gzipped copies) into one directory for `virtual-amp --web ADDR --page DIR`, and prints its sizes; it writes only its ten file names and refuses a directory holding anything else, a symbolic link, or a path in the repository git does not ignore (`--self-test` tests those rules); see `crates/anyway-control-net/examples/virtual-amp-page/README.md` (part of the full check, through `scripts/web-node-test.sh`).
- `scripts/web-page-test.sh`: the control page without a browser: the build script's self-test, a static check of its files against the web listener's Content-Security-Policy (`scripts/web-page-check.sh`) and its pure logic under Node (part of the full check).
- `scripts/web-tools.sh`: installs that wasm-bindgen CLI into `~/.cache/anyway-control-wasm-tools` (CI runs it before the check).
- `reference/`: the official model file and reference checkouts (not committed).

## Check

    scripts/check.sh

This runs formatting, clippy, the tests, the generator in `--check` mode (skipped when the model file is absent), the documentation (with `-D warnings`), a build of `anyway-control-model`, `anyway-control-ocp1`, `anyway-control-device` and `anyway-control-client` for `thumbv7em-none-eabihf`, and the same four and `anyway-control-web` for `wasm32-unknown-unknown`, `anyway-control-device` and `anyway-control-client` with and without their `std` feature and `anyway-control-web` with and without `wasm` (skipped, with a `SKIP` line, when that target is not installed: `rustup target add wasm32-unknown-unknown`).

For `anyway-control-web` the check runs clippy (with `wasm`), the documentation, a check with Rust 1.95.0, the `wasm32-unknown-unknown` builds above, and `scripts/web-node-test.sh`: the wasm module, built for Node, against `virtual-amp`'s web listener over WebSocket, then the control page's script, in a stand-in DOM under Node (not a browser), against the same device (about 15 s with the build cached). `scripts/web-page-test.sh` checks the page's files statically (no inline script or style, no URL to anywhere else) and tests its pure logic under Node. That test prints a `SKIP` line with the reason, as the checks above do, when Node, the `wasm32-unknown-unknown` target or the wasm-bindgen CLI is missing (`scripts/web-tools.sh` installs the CLI); with `AES70_REQUIRE_WEB=1`, which CI sets, a missing tool fails the check. A Node older than 22 (the first with `WebSocket` on by default) fails it always. `scripts/controller-check.sh` is run by hand and is not in CI; `scripts/interop.sh` and `scripts/device-check.sh` run in CI's `aes70py` job (AES70py 1.2 from PyPI), and `scripts/web-size.sh` in the Linux job.

The check also builds each crate with the Rust of its `rust-version` (1.95.0, the workspace's, for every crate, with the dependencies first resolved for it by `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo update` and `Cargo.lock` put back afterwards) when that toolchain is installed (`rustup toolchain install 1.95.0 --profile minimal`), and prints a `SKIP` line otherwise; with `AES70_REQUIRE_TOOLCHAINS=1`, which CI sets, a missing toolchain or `wasm32-unknown-unknown` target fails the check.

Without the model file, the checks and tests that need it print `SKIP: reference model absent` and pass. Set `AES70_REQUIRE_MODEL=1` to make its absence a failure instead, in `scripts/check.sh` and in every test that reads the model:

    AES70_REQUIRE_MODEL=1 scripts/check.sh

## Regenerate

    cargo run -p anyway-control-gen -- --xmi reference/AES70-2-2024-AnnexA.xmi --out crates/anyway-control-model/src/generated --ocp1-out crates/anyway-control-ocp1/src --device-out crates/anyway-control-device/src --controller-out crates/anyway-control-client/src

This writes the model crate's `src/generated/`, and the `src/generated.rs` of `anyway-control-ocp1`, `anyway-control-device` and `anyway-control-client`. Add `--check` to compare without writing: it exits 3 and lists the stale files if the committed files differ. The second line of `generated/mod.rs` is the SHA-256 of the model file the code was generated from, so `--check` also reports a different model file as stale.

## The model file

The model is AES70-2-2024 Annex A, the standard's class structure as an XMI file, © OCA Alliance, published on the [OCA Alliance website](https://ocaalliance.github.io/aes70.html). It is not committed; put it at `reference/AES70-2-2024-AnnexA.xmi`.

The generated code takes the standard's names, ID numbers and method signatures from that model. It does not copy the model's descriptive text.

The class model (AES70-2-2024 Annex A, © OCA Alliance) is read at build time from the copy the OCA Alliance publishes; this repository neither contains nor redistributes it. The generator takes from it only what interoperation requires: class, property, method and event names, their numeric identifiers, data-type layouts and method signatures. It never takes the model's descriptive text: the generator's `--docs` option is off for the committed code, and `--check` fails if any appears. The generated files are this project's work, under AGPL-3.0-or-later and the commercial licences of COMMERCIAL.md. The project claims no rights in the standard or the model. The OCA Alliance's terms for the model file: its page for AES70 says that AES70 "is an open, license-free specification that may be freely used at no cost", and the model file carries no copyright or licence text of its own (both read on 2026-12-18).

`tools/anyway-control-gen/overrides.toml` records every correction to the official model, each with its reason. Entries marked Provisional are best readings of the model that still need checking against the text of the standard. Its header lists every override kind and what the generator checks for each.

The class tables link each property to the method that reads it (`getter`) and the one that writes it (`setter`). The rule: the getter is the class's current method `Get` + the property's name, with no inputs and an output of the property's type (outputs of that type named `min…` / `max…` are its limits); the setter is `Set` + the property's name, with exactly one input of the property's type. Types are compared after replacing each typedef by its target (inside generic arguments too), so a typedef and its target link. An old (alias) property name takes the links of its current name. Where a method has another name, an `[[accessor]]` override names it (`getter = ""` or `setter = ""` forces none; `value_output` picks the getter's value output and skips its type check). Properties left without a getter are pinned in `crates/anyway-control-model/tests/unlinked_properties.txt`; the generator prints the counts.
