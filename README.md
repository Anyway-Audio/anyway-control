# Anyway Control

Anyway Control is the control part of Anyway Audio: AES70 (OCA) device
control in Rust, an open implementation of AES70-2024, the AES standard for
controlling and monitoring networked audio devices. Early days; see "What
exists today". Home page: <https://anyway.audio>.

It is one of three open projects that fit together:

- [Anyway Stream](https://github.com/Anyway-Audio/anyway-stream): AES67, the audio.
- **Anyway Control** (this one): AES70 (OCA), the control.
- [Anyway Route](https://github.com/Anyway-Audio/anyway-route): patching, built on both.
  Subscriptions live in the device, come back by themselves after a power
  cut or a pulled cable, and are set over AES70.

Licensed under the [GNU Affero General Public License, version 3 or
later](LICENSE) (AGPL-3.0-or-later) from the next release on, the first after
`0.1.0-alpha.6`. Releases already published keep their licence: MPL-2.0 from
`0.1.0-alpha.3` to `0.1.0-alpha.6`, MIT or Apache-2.0 before that. In short:
a product that ships these crates, or serves a changed version of them over
a network, shares its source under the same licence; commercial licences are
offered for products that cannot ([COMMERCIAL.md](COMMERCIAL.md)). See
"Licence" below.

The library is seven crates, all at `0.1.0-alpha.9` on crates.io
(AGPL-3.0-or-later): `anyway-control-model`, `anyway-control-ocp1`,
`anyway-control-device`, `anyway-control-client`, `anyway-control-net`,
`anyway-control-discovery` and `anyway-control-web`. `0.1.0-alpha.7` was the
first release under these names, for all but `anyway-control-discovery`,
whose first release is `0.1.0-alpha.8`. Up to `0.1.0-alpha.6` the crates were
published as `aes70-*` under MPL-2.0; those names were retired and removed
from crates.io, and nothing more is published under them. Expect the crates
to change as the rest of the library is built: see "Beta" below for what
is promised. Each crate pins the others to the exact same version.
[CHANGELOG.md](CHANGELOG.md) lists every release, `0.1.0-alpha.8` and
`0.1.0-alpha.9` included; the "Changes in" sections below have the long form
up to `0.1.0-alpha.7`. An eighth, `anyway-control-nmos` (the NMOS data model), and a ninth, `anyway-control-face` (the device core's AES70 face), are new and not published yet.

This project is independent. It is not affiliated with or endorsed by the OCA
Alliance or the Audio Engineering Society.

## Install

The crates are alpha releases; name the version, as a pre-release is not
picked by a plain requirement. These commands install `0.1.0-alpha.9`:

    cargo add anyway-control-model@=0.1.0-alpha.9 anyway-control-ocp1@=0.1.0-alpha.9
    cargo add anyway-control-device@=0.1.0-alpha.9 anyway-control-client@=0.1.0-alpha.9
    cargo add anyway-control-net@=0.1.0-alpha.9 --features device,controller
    cargo add anyway-control-discovery@=0.1.0-alpha.9 --features net
    cargo add anyway-control-web@=0.1.0-alpha.9

## What exists today

- `tools/anyway-control-gen`: a generator that reads the official class model and writes Rust source.
- `crates/anyway-control-model`: the generated crate. It is `no_std` (with `alloc`), has no dependencies, and holds the AES70 data types and the class ID tables.
- `crates/anyway-control-ocp1`: the OCP.1 wire protocol. It is `no_std` (with `alloc`) and depends only on `anyway-control-model`. It encodes and decodes every data type, builds and parses PDUs of all message types, and cuts a byte stream into PDUs. A few encodings rest on thin sources and are listed as Provisional in its README.
- `crates/anyway-control-device`: the device side. Its core is `no_std` (with `alloc`): one generated trait per class for a device maker to implement, a `Device` holding the object tree and the controllers' sessions (subscriptions, keep-alives, locks), and ready-made blocks, managers and controls (gain, mute, level sensor and more). It has no networking: `anyway-control-net` serves a device over TCP. The `virtual-amp` example of `anyway-control-net` is a two-channel amplifier. See its README for what is missing.
- `crates/anyway-control-client`: the controller side. Its core is `no_std` (with `alloc`): a `Connection` that sends commands to one device, matches the answers and holds the subscriptions, with no networking of its own; a generated typed call, proxy and notification reader for every class; generic access by name with dynamic values; and a live mirror of a device's tree and watched values with a feed of changes. It has no networking: `anyway-control-net` connects it over TCP, the mirror reconnecting by itself. See its README.
- `crates/anyway-control-net`: the network adapters, on tokio. With feature `controller` it connects a controller and runs the live mirror over TCP or any byte stream. With feature `device` it serves a device over TCP from one server with any number of listeners, and over any connected byte stream handed to it (a TLS stream, a pipe); it holds no rule of the standard of its own (its only rules are the mirror supervisor's reconnection and write queue, listed as Provisional in its README). See its README.
- `crates/anyway-control-web`: the controller in a web page. A `Session` wraps the controller core for one device with no I/O and no clock (bytes in and out, milliseconds in, the next deadline out): the connection, the live mirror, requests, subscriptions, reconnection with backoff, keep-alive lapses. An `Engine` puts it behind a JSON API for JavaScript, and with feature `wasm` it is a WebAssembly module exporting `Engine`. The page's WebSocket glue is not in it yet. See its README.
- `crates/anyway-control-discovery`: discovery over DNS-SD. Its rules are `no_std` (with `alloc`), with no dependency but `anyway-control-model`: AES70's service types and their spellings, the TXT record a device announces and the lenient reading of a received one, instance names cut to 63 bytes and renamed `Name (2)`, one record per device across its service types and interfaces, and the choice of the way to connect (TCP, then WebSocket). With feature `net` (Rust 1.85) it announces a device (one service per listener, on the listener's interface, renamed together on a conflict, goodbye on drop; feature `server` reads an `anyway-control-net` server's listeners and follows its device name), browses, finds a device by name (or lists every host claiming it) and gives a connector that finds it again at each attempt, over the mDNS engine of `anyway-dns`; IPv4 only, run against a simulated engine, on loopback, and once on a wired network beside Linux's own responder (see "Help wanted"). Several rules are Provisional (see its README). Published from `0.1.0-alpha.8`.
- `crates/anyway-control-nmos`: the AMWA NMOS data model, with no I/O (no sockets, no threads, no clock: TAI times are passed in). IS-04 v1.3 resources (Node, Device, Source, Flow, Sender, Receiver; audio Sources, Flows and Receivers) read and written as exactly the JSON of the AMWA schemas, TAI `<seconds>:<nanoseconds>` versions that only increase, UUIDs in the schemas' form with name-based IDs derived from the node ID; IS-05 v1.1 and v1.2 for RTP (staged and active parameters, `PATCH` bodies, transport files, constraints, `auto` by the schemas' defaults), its staging and activation state machine (immediate, scheduled absolute and relative, cancel, the 423 lock) and bulk; BCP-002-01 group hints and BCP-002-02 asset tags; IS-09 system parameters, read side (a differing PTP domain is reported, never applied). Every resource it writes is tested against the AMWA JSON schemas, and the AMWA examples round-trip. It also has the Node API and Connection API request handler and the registration state machine, both with no I/O. It is the model for Anyway Route's NMOS node; the sockets, DNS-SD and timers are Route's. Not published yet. See its README.
- `tools/anyway-control-cli`: `anyway-control`, a command-line controller built on it (`info`, `tree`, `get`, `set`, `call`, `watch`, and `browse`, the devices announced on the network; a device is given by address or by name); built from this repository (`cargo run -p anyway-control-cli -- ...`), not published. See its README.

Both sides speak OCP.1 over TCP, or over a byte stream you supply (a TLS
stream, a pipe): no UDP, no TLS of its own. Announcement and discovery
(mDNS / DNS-SD) are in `anyway-control-discovery` with feature `net`: the
`virtual-amp` example announces itself with it, and `anyway-control browse` and `anyway-control`
by name find devices with it (run on loopback, against a simulated engine,
and once on a wired network beside Avahi on Linux). Nothing here has been checked
against the text of the standard, a real device or the AES70 compliance tool.
The device side has been driven by one outside controller, AES70py
(`scripts/device-check.sh`); the controller side, through `anyway-control`, has read
the public AES70 test devices (`scripts/controller-check.sh --outside`).

## Trust and security

**Anyone who can reach a device's listener can control it.** There is no
login and no encryption: AES70's secure sessions are not implemented and the
crates have no TLS of their own (a TLS stream can be handed to a server).
Any AES70 controller, `anyway-control`, or any web page that may open the WebSocket
(`Origin` policy `SameHost` by default, so only the device's own page) can
read and write every control the device exposes.

- By default a server accepts only this machine and peers on the local
  subnet (`PeerFilter::LocalSubnets`). That keeps out other networks, not a
  neighbour: it trusts the source address, which a host on the same network
  can forge. `PeerFilter::Any` removes even that.
- A server can give every peer but this machine read-only sessions
  (`network_access(Access::ReadOnly)`); nothing does by default.
  "This machine" means loopback: a remote peer arriving through a proxy or
  forward on the device's machine (a container's userland proxy, an SSH
  `-L` forward, a reverse proxy) comes from 127.0.0.1 and gets full access,
  and so does any local program.
- The control page's rule that phones are view-only is a rule of the page's
  layout, not security: any other client on the network can still write.
- Reserved, not built: every command already passes one authorization
  hook (`anyway_control_device::Authorizer`) that sees who the session is
  (`Grant`: principal, role, way, address), and every method has a need
  (read, operate, administer). By default the hook decides exactly as
  before (read-only or full), so this changes nothing yet. Pairing, keys,
  roles beyond read-only and full, device lock and the secure page
  transport (WebSocket subprotocol `x-anyway-ocp1-tls`, refused today) are
  to come.
- Run a device only on a network whose users you trust, and keep it off the
  internet.

To report a security fault privately, see [SECURITY.md](SECURITY.md)
(GitHub's private vulnerability reporting); do not open a public issue.

## Beta

What the first beta promises, and what it does not.

- **Nothing is frozen until 1.0.** Every crate may still change its API, on
  the wire too, in any beta. Each breaking change is listed in
  [CHANGELOG.md](CHANGELOG.md), marked "Breaking", with what to change in
  code that used the old form. `scripts/semver-report.sh` reports breaking
  changes in CI against the last release on crates.io; it does not block
  them. Which crates become stable at 1.0, and what "stable" covers, is
  decided for the 1.0 release.
- **Tested, and how.** CI on Linux and macOS runs `scripts/check.sh` (the
  tests, clippy, documentation with `-D warnings`, each crate on its
  `rust-version`), the wire codec and `virtual-amp` against AES70py, the
  controllers' recovery after the device process restarts, and multicast
  DNS on loopback. `anyway-control-web` runs as WebAssembly under Node in
  CI, and once in headless Firefox on loopback; its module's size is held
  under 200,000 bytes gzipped. `thumbv7em-none-eabihf` is built, never run.
  Windows is never built or run. What has run outside CI, and what has not
  run at all, is under "Help wanted".
- **Trust.** Anyone who can reach a device's listener can control it: see
  "Trust and security".
- **Releases.** A published version is yanked only when it is harmful (a
  security fault, harm to the network, or a version that does not build
  from crates.io), never for an API change: see
  [docs/RELEASING.md](docs/RELEASING.md).

## Help wanted

Things this project could not try, so nothing here is checked against them.
Each is a gate the 1.0 release needs, and each is open to anyone who has the
gear:

- **A hardware AES70 device.** Our controller has read the public AES70 test
  devices (`scripts/controller-check.sh --outside`, 2026-12-17) and our
  device has been driven by AES70py (`scripts/device-check.sh`), and that is
  all. No maker's device has been tried, either side. Send `anyway-control info` and
  `anyway-control tree` output, and what a set did.
- **The AES70 compliance tool.** Not owned, and its terms are not known to
  us. `virtual-amp` has not been run against it.
- **A second independent controller**, a maker's app. Only AES70py has
  driven our device.
- **Browsers and phones.** The control page was run in headless Firefox on
  loopback and in a stand-in DOM under Node. It has not been run in a
  desktop browser by a person, in Chrome, Safari, on an iPhone or on
  Android. Send the browser, its version, and which of the page's checks
  failed.
- **Windows.** CI builds and tests on Linux and macOS only; nothing has run
  on Windows.
- **Discovery on more real networks.** On 2026-12-17 announcement and
  browsing ran once on a wired network on Linux beside Avahi: `avahi-browse`
  saw our announcement, ours saw Avahi's, a device was reached by name, and
  the system's own lookups kept working. That run was on a build from
  before the move to `anyway-dns`, and is to be repeated on the release
  candidate. Not yet run beside macOS's mDNSResponder (`dns-sd`), on
  Windows, or over Wi-Fi.
- **Recovery after a link goes down and up.** After the device's process is
  killed and started again, the page and the controller (`anyway-control`, over TCP and
  over WebSocket) say the connection is lost, come back with the new
  device's values and get later changes (`scripts/recovery-check.sh`, and
  the page's test in `scripts/web-node-test.sh`; loopback only). A controller
  machine's network link going down and up needs a real link and has not
  been tried; `scripts/link-recovery-check.sh` is written for it and has not
  been run yet.
- **The WebSocket listener across a real LAN.** Its hostile-input tests ran
  on loopback only. `scripts/lan-web-check.sh` is written for the LAN run
  (foreign `Origin` and `Host`, malformed frames, a peer from off the
  subnet) and has not been run yet.
- **The 8-hour endurance run** (`virtual-amp` with one controller over TCP
  and one over WebSocket, no subscription dropped, memory flat after the
  first hour). One run on loopback, on one machine, completed and passed on
  2026-12-17: the device and both controllers stayed up for the 8 hours,
  both controllers saw the same changes, and no process's memory grew after
  the first hour. That run was on a build from before the rename. None has
  been made across a real LAN, and none on the release candidate yet.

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
- `scripts/web-size.sh`: builds `anyway-control-web`'s WebAssembly module in release, prints its size raw and gzipped and fails over 200,000 bytes gzipped (needs the wasm-bindgen CLI of `Cargo.lock`'s version; run by CI, not part of the full check).
- `scripts/msrv.sh`: each library crate on the `rust-version` it declares (part of the full check; CI fails if a toolchain is missing).
- `scripts/semver-report.sh`: `cargo semver-checks` against the last release on crates.io; a report only, as no crate is frozen until 1.0 (see "Beta"), and a failure when the check cannot run; CI runs it.
- `scripts/privacy-scan.sh`: fails if the tracked files, or the files of any crate `cargo publish` would upload, hold private network detail (private addresses, host names, home folders, mail addresses), with `scripts/privacy-allowlist.txt` for the synthetic ones the tests need and an optional private deny-list that is never committed; `scripts/test-privacy-scan.sh` tests it (CI's "Privacy scan and licence notices" job runs both, with `scripts/check-licence-notice.sh`).
- `scripts/lan-web-check.sh` and `scripts/link-recovery-check.sh`: bench runs that need two machines on a wired LAN, not run by CI: the web listener's rules across a real LAN (gate M-B-08), and the controllers' recovery after this machine's link goes down and up (gate M-B-19). Each writes a dated log outside the repository; the log holds addresses and stays private.
- `scripts/web-node-test.sh`: builds that module for Node, starts the `virtual-amp` example with its web listener on 127.0.0.1 and drives the module against it over WebSocket from Node 22, with Node's own `WebSocket` (needs Node 22 or newer and the wasm-bindgen CLI of `Cargo.lock`'s version; part of the full check).
- `scripts/web-page.sh`: builds the `virtual-amp` example's control page (the module and its glue for the browser, the page's own files, gzipped copies) into one directory for `virtual-amp --web ADDR --page DIR`, and prints its sizes; it writes only its ten file names and refuses a directory holding anything else, a symbolic link, or a path in the repository git does not ignore (`--self-test` tests those rules); see `crates/anyway-control-net/examples/virtual-amp-page/README.md` (part of the full check, through `scripts/web-node-test.sh`).
- `scripts/web-page-test.sh`: the control page without a browser: the build script's self-test, a static check of its files against the web listener's Content-Security-Policy (`scripts/web-page-check.sh`) and its pure logic under Node (part of the full check).
- `scripts/web-tools.sh`: installs that wasm-bindgen CLI into `~/.cache/anyway-control-wasm-tools` (CI runs it before the check).
- `reference/`: the official model file and reference checkouts (not committed).

## Check

    scripts/check.sh

This runs formatting, clippy, the tests, the generator in `--check` mode (skipped when the model file is absent), the documentation (with `-D warnings`), a build of `anyway-control-model`, `anyway-control-ocp1`, `anyway-control-device` and `anyway-control-client` for `thumbv7em-none-eabihf`, and the same four and `anyway-control-web` for `wasm32-unknown-unknown`, `anyway-control-device` and `anyway-control-client` with and without their `std` feature and `anyway-control-web` with and without `wasm` (skipped, with a `SKIP` line, when that target is not installed: `rustup target add wasm32-unknown-unknown`).

For `anyway-control-web` the check runs clippy (with `wasm`), the documentation, a check with Rust 1.83.0, the `wasm32-unknown-unknown` builds above, and `scripts/web-node-test.sh`: the wasm module, built for Node, against `virtual-amp`'s web listener over WebSocket, then the control page's script, in a stand-in DOM under Node (not a browser), against the same device (about 15 s with the build cached). `scripts/web-page-test.sh` checks the page's files statically (no inline script or style, no URL to anywhere else) and tests its pure logic under Node. That test prints a `SKIP` line with the reason, as the checks above do, when Node, the `wasm32-unknown-unknown` target or the wasm-bindgen CLI is missing (`scripts/web-tools.sh` installs the CLI); with `AES70_REQUIRE_WEB=1`, which CI sets, a missing tool fails the check. A Node older than 22 (the first with `WebSocket` on by default) fails it always. `scripts/controller-check.sh` is run by hand and is not in CI; `scripts/interop.sh` and `scripts/device-check.sh` run in CI's `aes70py` job (AES70py 1.2 from PyPI), and `scripts/web-size.sh` in the Linux job.

The check also builds each crate with the Rust of its `rust-version` (1.81.0 for `anyway-control-model`, `anyway-control-ocp1` and `anyway-control-discovery`, 1.82.0 for `anyway-control-device` and `anyway-control-face`, 1.83.0 for `anyway-control-client` and `anyway-control-web`, 1.85.0 for `anyway-control-net`, `anyway-control-nmos` and `anyway-control-discovery` with feature `net`) when that toolchain is installed (`rustup toolchain install 1.85.0 --profile minimal`), and prints a `SKIP` line otherwise; with `AES70_REQUIRE_TOOLCHAINS=1`, which CI sets, a missing toolchain or `wasm32-unknown-unknown` target fails the check.

Without the model file, the checks and tests that need it print `SKIP: reference model absent` and pass. Set `AES70_REQUIRE_MODEL=1` to make its absence a failure instead, in `scripts/check.sh` and in every test that reads the model:

    AES70_REQUIRE_MODEL=1 scripts/check.sh

## Regenerate

    cargo run -p anyway-control-gen -- --xmi reference/AES70-2-2024-AnnexA.xmi --out crates/anyway-control-model/src/generated --ocp1-out crates/anyway-control-ocp1/src --device-out crates/anyway-control-device/src --controller-out crates/anyway-control-client/src

This writes the model crate's `src/generated/`, and the `src/generated.rs` of `anyway-control-ocp1`, `anyway-control-device` and `anyway-control-client`. Add `--check` to compare without writing: it exits 3 and lists the stale files if the committed files differ. The second line of `generated/mod.rs` is the SHA-256 of the model file the code was generated from, so `--check` also reports a different model file as stale.

## Changes in 0.1.0-alpha.7

The first steps of secure control: who may connect, and
read-only sessions.

- **Renamed:** the project is Anyway Control (it was Primo Mobile), and its
  repository is `Anyway-Audio/anyway-control`. Every crate has a new name;
  the code, the version line (the new crates start at `0.1.0-alpha.7`, the next number after the old `aes70-*` `0.1.0-alpha.6`) and the public API are
  the same, so the new crate is a straight rename of the old one. The old
  `aes70-*` names were retired and removed from crates.io, so no later
  release of them points to the new names. Keywords keep `aes70`, `oca` and
  `ocp1`, so a search for the standard still finds them.

  | Was | Is |
  |---|---|
  | `aes70-model` | `anyway-control-model` |
  | `aes70-ocp1` | `anyway-control-ocp1` |
  | `aes70-device` | `anyway-control-device` |
  | `aes70-controller` | `anyway-control-client` |
  | `aes70-net` | `anyway-control-net` |
  | `aes70-web` | `anyway-control-web` |
  | `aes70-discovery` (not published) | `anyway-control-discovery` |
  | `aes70-gen` (not published) | `anyway-control-gen` |
  | `oca` (`tools/oca`, not published) | `anyway-control-cli` (`tools/anyway-control-cli`) |

  In Rust code, `aes70_net` is now `anyway_control_net`, and so on (the
  controller's library name is `anyway_control_client`). The history below,
  for releases up to `0.1.0-alpha.6`, keeps the names of the time.
  `anyway-control-discovery` and the command-line tool depend on
  `anyway-dns` (`=0.1.0-beta.2`), the DNS crate of Anyway Stream.

- **Changed (the command line, announced strings, variables):**
  - The command-line tool's program is `anyway-control`, not `oca`, so that
    `anyway control ...` works through the git-style dispatch of the
    `anyway` command (it runs `anyway-<subcommand>` from the `PATH`). There
    is no `oca` alias. Its messages on stderr start with `anyway-control:`
    where they started with `oca:`.
  - Environment variables of the tool: `ANYWAY_CONTROL_NO_MDNS`,
    `ANYWAY_CONTROL_MDNS_TEST_FAKE` and `ANYWAY_CONTROL_MDNS_TEST_NETWORK`.
    The old names (`OCA_NO_MDNS`, `OCA_MDNS_TEST_FAKE`,
    `OCA_MDNS_TEST_NETWORK`) are still read when the new one is not set,
    with a note on stderr, and will be dropped in a later release. The
    `AES70_*` variables of the test scripts are named after the standard and
    are unchanged.
  - The `virtual-amp` example announces itself with manufacturer
    "Anyway Audio" (it was "Primo Mobile"). DNS-SD service types
    (`_oca._tcp`, `_ocaws._tcp`), the WebSocket path and subprotocol, and
    everything else on the wire are the standard's and are unchanged.
  - The wasm-bindgen CLI is installed into
    `~/.cache/anyway-control-wasm-tools` (the scripts still find
    `~/.cache/primo-wasm-tools`).

- **Changed (licence):** from this release on, every crate is licensed
  under AGPL-3.0-or-later (the GNU Affero General Public License, version 3
  or later), not MPL-2.0. Versions already published keep the licence they
  were published under (MPL-2.0 from `0.1.0-alpha.3` to `0.1.0-alpha.6`);
  nothing changes for them. What the AGPL asks: "Licence" below.
  Commercial licences, under conditions that keep AES70 control open:
  `COMMERCIAL.md`. New: `CLA.md` (a contributor licence agreement, signed
  by adding a GitHub login to `CLA-SIGNATURES`, checked by a new CI job,
  "CLA signatures"), `TRADEMARKS.md` (what "Anyway Control compatible"
  requires). Every source file's header, the generated ones included, is
  now `SPDX-License-Identifier: AGPL-3.0-or-later` and a copyright line,
  checked by the new `scripts/check-licence-notice.sh` (part of
  `scripts/check.sh`). The `virtual-amp` example's control page has a small
  "Source (AGPL)" link to this repository; `scripts/web-page-check.sh`
  allows exactly that one link.

- `anyway-control-net`, **behaviour change**: the device server's listeners accept
  only loopback peers and peers on the local subnet the connection arrived
  on (`PeerFilter::LocalSubnets`, the new default); `PeerFilter::Any`
  restores the old behaviour. Refusals are counted and reported. New
  dependency of its feature `device`: `if-addrs` (MIT OR BSD-3-Clause,
  already in the workspace).
- `anyway-control-device`: per-session access levels (`Access::Full`,
  `Access::ReadOnly`); a read-only session is answered `PermissionDenied`
  for every method that is not a read (deny by default), and read-only
  sessions get at most half of the session table. Sessions are full
  unless the server's access policy says otherwise
  (`ServerBuilder::access_policy`, `network_access` in `anyway-control-net`), so
  nothing changes by default.

See the `anyway-control-device` and `anyway-control-net` READMEs.

## Changes in 0.1.0-alpha.6

Released 2026-12-16. Every crate is `0.1.0-alpha.6` and the five library
crates pin each other to `=0.1.0-alpha.6`. `aes70-web` is new and is
published for the first time; `aes70-discovery` and `oca` are not
published. The breaking changes come first (AES70-3-2024 conformance, then
the AES70-1-2024 and AES70-2-2024 reading of `aes70-device`).

Breaking:

- `aes70-ocp1`, on the wire (AES70-3-2024 Table 2). Before: an `OcaVariant`
  had a one-byte selector; an `OcaArray2D` wrote rows, then columns; an
  `OcaList2D` was two counts and a flat body; an unsized `OcaArray1D` had a
  `u16` count. After: the selector is 16 bits; an `OcaArray2D` writes the
  column count, then the row count, then the items; an `OcaList2D` is a list
  of columns, each a counted list; an unsized `OcaArray1D` has no count (it
  is written only as the last value of a parameter list, and read as
  everything left). Peers of `0.1.0-alpha.5` or older do not agree with
  these four encodings.
- `aes70-ocp1`, in the API. `DecodeError::BadVariantIndex(u8)` is now
  `BadVariantIndex(u16)`. `OcaList2D` and `Value::Grid` of a `List2D` held
  rows and now hold columns. A PDU of no messages is refused
  (`DecodeError::NoMessages`, `EncodeError::NoMessages`; both enums are
  `#[non_exhaustive]`), and a keep-alive of zero now decodes. `PROVISIONAL`
  is down to three entries (was eight). New: `EncodeError::UnsizedArrayNotLast`,
  `Encode::is_unsized_array`. See its README.
- `aes70-net`, values. `ws::TEXT_CLOSE_CODE` is 1011 (was 1003). A
  WebSocket whose session ends for malformed OCP.1 data is closed with 1007
  (`ws::BAD_DATA_CLOSE_CODE`; it was 1000). New
  `DeviceHandle::accept_ws_stream`; new in `aes70-device`:
  `Device::take_bad_pdu`.
- `aes70-device`, API. Before: `AddError` had five variants and `Device::add`
  and `add_at` took any role. After: `AddError::EmptyRole` is a sixth, and
  both refuse an empty role for every object but the root block (AES70-1-2024
  8.3.1 reserves it). `AddError` is not `#[non_exhaustive]`, so a `match` on
  it without a wildcard arm no longer compiles: add `AddError::EmptyRole`
  (or `_`) to it, and give any object that has an empty role a name.
- `aes70-device`, behaviour (none changes a signature; each breaks a
  controller that relied on the old behaviour). The root block's role is
  empty (before: `"Root"`; look at object 100 instead). The managers and the
  root block are lockable (before: `NotImplemented` to a lock), and a lock
  on the device manager locks every object for the other sessions. A
  subscriber context over 4 bytes (before: 255) is `ParameterOutOfRange`,
  and `GetMaximumSubscriberContextLength` answers 4 (was 255).
  `AddPropertyChangeSubscription2List` answers `OK` with one status per
  pair (before: all or none), and an identical property-change subscription
  is `InvalidRequest` there and in `AddPropertyChangeSubscription2` (before:
  `OK`). `DisableNotifications` and `ReEnableNotifications` act on the whole
  device (before: the calling session) and raise the subscription manager's
  `NotificationsDisabled` and `SynchronizeState` events. See the
  `aes70-device` README.
- `aes70-discovery` (unpublished): `Transport::UdpSecure` and
  `_ocasec._udp` are removed (no such type in AES70-3-2024); `PROTOVERS` is
  `aes70_model::OCA_VERSION` (3, what the device manager answers; before: 1,
  so older Primo devices announce 1), no longer Provisional; the crate
  depends on `aes70-model`. New `aes70_model::OCA_VERSION`.

Additions to `aes70-device`: the device manager answers the methods
AES70-2-2018 required (`GetModelDescription`, `GetModelGUID`,
`GetDeviceRevisionID`, `GetState`, `GetEnabled`), and `DeviceInfo` has
`organization_id` and `model_code`. Not done: `GetMembersRecursive` (3.6)
answers only the 2024 form (the model gives the 2018 form the same ID and
nothing in a request tells them apart), and the status codes
`BadFormat`, `ProcessingFailed`, `PartiallySucceeded`, `Timeout`,
`PermissionDenied`, `OutOfMemory`, `Busy` and `ProtocolVersionError` are
still never returned (the model's one-line meanings do not settle when).

Other changes:

- `aes70-device`: new `Limits::max_trusted_keep_alive_ms` (default
  60_000). In a full session table, a session whose keep-alive interval is
  longer counts as one without a heartbeat, so the idle rule can evict it
  for a newcomer; before, any heartbeat (up to 65535 s) shielded it.
  `Limits` is `#[non_exhaustive]`. Provisional.

- `aes70-net`: at most 256 controller-side shutdowns of closed
  connections' streams run at once in the process; a stream closed past
  that is dropped without one (before, the shutdown tasks had no bound).
- `aes70-net`: a stream that answers `Interrupted` 1024 times in a row,
  with no byte read or written between, is taken as failed, on the device
  side and the controller side, instead of being retried on every poll
  for ever.
- `oca`: a malformed device argument (empty, `tcp://` alone, a path, no
  port, a bad port) is told what is wrong, no longer as if it were a
  device name; still exit 64.

- New crate `aes70-web`, at the workspace version and pinned to
  `aes70-controller` `=0.1.0-alpha.6`: a networking-free, clock-free
  `Session` for one device in a web page, the `Engine` JSON API over it,
  and with feature `wasm` its wasm-bindgen exports. Rust 1.83. First
  published with `0.1.0-alpha.6`. Its module has been run in Node and once
  in a headless Firefox on loopback, never in another browser or on a phone.
  See its README.
- `aes70-discovery` (feature `net`) and `oca`: `paradiso-dns` is pinned to
  `=0.1.0-beta.1` (was `=0.1.0-alpha.2`). No source change was needed.
- `scripts/check.sh` and CI build `aes70-model`, `aes70-ocp1`,
  `aes70-device` and `aes70-controller` (the last two with and without
  `std`) and `aes70-web` for `wasm32-unknown-unknown`.
- New crate `aes70-discovery`, at the workspace version, with no
  dependencies: the DNS-SD rules of AES70 discovery, no networking yet.
  Not published. Rust 1.81. `scripts/check.sh` checks it on 1.81.0 and builds it for
  `thumbv7em-none-eabihf` and `wasm32-unknown-unknown`. See its README.
- `aes70-discovery`, feature `net` (Rust 1.85): the network side, over
  `paradiso-dns` `=0.1.0-beta.1` (its `std` socket driver).
  `Announcement` (one DNS-SD service per listener, on the listener's
  interface only when bound to one address, renamed by `numbered_instance`
  on a conflict with the device name kept, following the device name,
  goodbye on drop), `DeviceBrowser` (found, updated, lost, into a bounded
  table), `find` (one device, or every host claiming the name) and
  `Connector` (finds again at each attempt, with the saved host), async on
  tokio over a small blocking `Engine` trait; with feature `server`,
  `announce_server` for an `aes70-net` server, following its device
  name. IPv4 only. Tested against a simulated engine, and
  on loopback with a private group and port (an ignored test). The check
  runs its clippy, tests and documentation, and checks it on 1.85.0.
- `aes70-discovery`: an idle `Announcement` waits for a command or the
  engine's wake (`EngineRegistration::wake_on_change`), with a 5 s
  fallback (`IDLE_TICK`); `ParadisoEngine` gives no wake and is looked at
  every 50 ms only while probing. An engine stopped underneath, or a
  panic in its thread, ends it, and `AnnouncementState::ended` says why.
  A dropped `find` future ends its thread within 100 ms. Feature `server`
  brings `aes70-net` with `device` only; new feature `server-web` (with
  `web`) announces the web listener too.
- `oca browse` lists the AES70 devices announced on the local network
  (`--json`, versioned, `--timeout`); every command takes a device's name
  (an argument that cannot be an address or a host name, or anything
  with `--instance`), found by DNS-SD; not found and ambiguous are exit 2
  with the candidates; a host name or IP address without its port is
  exit 64, never a query. `--no-mdns` (or `OCA_NO_MDNS`) turns multicast
  DNS off. Every test that runs `oca` needs its feature `test-hooks`,
  whose build has no real multicast DNS driver; `scripts/check.sh` runs
  them so, and fails if a test runs the program other than through
  `tests/support/oca.rs`.
- The `virtual-amp` example announces its TCP listener through
  `announce_server` with `--announce` only (off by default; never when
  bound to a loopback or IPv6 address: then no multicast DNS starts).
  `scripts/check.sh` fails if an example other than it, or a runnable
  doctest, can start a real driver. `aes70-net` gains a
  path-only dev-dependency on `aes70-discovery` for it (left out of its
  package, so the example does not build from the published crate).
- CI runs the multicast DNS loopback tests (aes70-discovery's
  `net_loopback`, oca's `discovery_loopback`) on Linux and macOS, as
  Paradiso runs its own.

## Changes in 0.1.0-alpha.5

- **Breaking: `aes70-device` and `aes70-controller` lose the `tokio` feature and their `tcp` module.** `aes70_device::tcp::{serve_tcp, Server, DeviceHandle}` are `aes70_net::device::...` and `aes70_controller::tcp::{connect_tcp, Client, Subscription, TypedSubscription, Lagged, mirror_tcp, MirrorHandle, MirrorOptions}` and the two buffer constants are `aes70_net::controller::...`, with the same signatures; the `virtual-amp` example is `cargo run -p aes70-net --features device --example virtual-amp`. The cores declare Rust 1.82 (`aes70-device`) and 1.83 (`aes70-controller`) and have no tokio; `aes70-net` needs 1.85. See "Moving from 0.1.0-alpha.4" in the `aes70-net` README.
- `aes70-device`: `Device::connect` returns `Option<Admitted>` (was
  `Option<SessionId>`): `Admitted::session` is the new session and
  `Admitted::evicted` the session closed to make room for it, whose
  transport is to be closed. Breaking: callers add `.session` (or
  `.map(|a| a.session)`). `Admitted` is `#[non_exhaustive]`.
- `aes70-device`: new `Limits::min_idle_evict_ms` (default 30_000) and
  the idle rule for a full session table: with `max_sessions` open, a new
  session takes the place of the session without a heartbeat (no
  keep-alive, or one of zero) that has been silent longest, lowest id on a
  tie, if that is at least `min_idle_evict_ms`; otherwise it is refused.
  The evicted session is closed as `Device::disconnect` closes one (queue
  dropped, subscriptions removed, locks released and announced). A session
  with a heartbeat is never evicted (since changed: see "Changes in
  0.1.0-alpha.6"). Provisional.
- `aes70-controller`: new trait `Subscriber` (a `Caller` that can also
  subscribe to typed events: `Typed<T>` and `subscribe_event`);
  `aes70_net::controller::Client` implements it. The generated `subscribe_<event>()`
  methods are on `<Class>Proxy<C>` for every `C: Subscriber` (no longer
  only over the TCP client) and return
  `C::Typed<T>`. Breaking only for code that wrote the return type out.
- `aes70-controller`: the mirror's adapter surface is public with no
  feature (was crate-private behind the feature `tokio`, now gone): `Mirror::turn`,
  `changes_queued`, `has_changes`, `connection_ended`, `task_ended`,
  `write_refused`, `check_write`, `set_prepared` and
  `mirror::Prepared`, for an adapter that runs the mirror in a task of
  its own. A `Prepared` carries the object, property and value it was
  checked for, so `set_prepared(conn, prepared, now)` writes exactly that;
  it is `UnknownObject` for an object now of another class, and
  `task_ended` gives `Change::Ended` once.
- New crate `aes70-net`: the tokio network
  adapters. Module `device` (feature `device`) is the TCP server of
  `aes70_device::tcp`, moved, with the same `serve_tcp`, `Server::run`,
  `Server::local_addr` and `DeviceHandle::with`. New there: `Server::builder` /
  `ServerBuilder` (`tcp`, `tcp_listener`, `start`) for any number of
  listeners sharing one session table, `Server::bound()` (`Bound`,
  `ListenerKind`), and `DeviceHandle::accept_stream`, which serves any
  connected `AsyncRead + AsyncWrite` stream (TLS, a pipe) as one
  session. A session the device evicts has its connection closed, and a
  stream whose session ends is shut down before it is dropped.
- `aes70-net`: module `controller` (feature `controller`) is the client
  of `aes70_controller::tcp`, moved, with the same `connect_tcp`,
  `Client`, `Subscription`, `TypedSubscription`, `Lagged` and buffer
  constants. New there:
  `connect_stream(stream, limits)`, which runs a connection over any
  connected `AsyncRead + AsyncWrite` stream (TLS, a pipe); a closed
  connection's stream is shut down before it is dropped.
- `aes70-net`: the live mirror of `aes70_controller::tcp`, moved into
  module `controller`, with the same `mirror_tcp`, `MirrorHandle` and
  `MirrorOptions`. New
  there: `mirror(connect, options)`, the mirror over any connected stream,
  `connect` called for every attempt, so it may give another address (or
  wrap the stream in TLS) each time.
- `aes70-device`: new `Device::sessions_open()`, how many sessions are
  open.
- `oca`: the device argument may be `tcp://host:port` as well as
  `host:port`; `udp://`, `ws://`, other schemes and an argument not ending
  in `:<port>` are usage errors (exit 64; a missing port used to be exit
  2). `oca` runs on `aes70-net`.
- All five crates (`aes70-model`, `aes70-ocp1`, `aes70-device`,
  `aes70-controller`, `aes70-net`) are `0.1.0-alpha.5` and pin each other
  to `=0.1.0-alpha.5`. `aes70-model` and `aes70-ocp1` change in version
  only.

## Changes in 0.1.0-alpha.4

- `aes70-controller`, `aes70-device`: the settings structs are
  `#[non_exhaustive]`, so a field added later is not a breaking change:
  `aes70_controller::Limits`, `aes70_controller::mirror::MirrorLimits`,
  `aes70_net::controller::MirrorOptions` (then `aes70_controller::tcp`), `aes70_device::DeviceInfo` and
  `aes70_device::Limits`. Their fields stay public, but outside their
  crate they can no longer be written as struct literals (not even with
  `..Default::default()`): start from `Default` and set fields
  (`let mut limits = Limits::default(); limits.max_outstanding = 4;`).
  Breaking for code that builds them with a literal; reading fields and
  `Default` are unchanged. `aes70-ocp1` has no such struct; wire and model
  types (PDUs, generated types) are untouched.
- `aes70-controller`: new `MirrorLimits::read_labels` (default true;
  over TCP `MirrorOptions::mirror.read_labels`). Off, the mirror sends no
  label getter of its own and every `ObjectEntry::label` stays `None`,
  label notifications included; a watched object's label property is still
  read and followed as one of its properties. On, nothing changes.
- All four crates are `0.1.0-alpha.4` and pin each other to
  `=0.1.0-alpha.4`.
- `aes70-controller`: one rule for role paths, in the new module
  `role_path` (`resolve`, `RolePathError`): per segment the member whose
  role is the segment exactly, else the one whose role is the segment in any
  case when only one is; two or more candidates at any step is
  `RolePathError::Ambiguous { segment, candidates }`. `Mirror::find` now
  returns `Result<u32, RolePathError>` (was `Option<u32>`, the lowest
  object number when several matched, exact match only) and
  `Mirror::find_all` is gone: an ambiguous path's error lists the
  candidates. `oca` uses the same function, so a path whose first segment
  names two objects now fails even when only one of them has the rest of
  the path.
- `aes70-controller`: new `Mirror::role_paths()`, every object's role path
  that `Mirror::find` gives back as that object, built in one pass over
  the tree; new `role_path::index`, the same over any tree. `RolePathError`
  is `#[non_exhaustive]`. New `Mirror::tree_generation()`, a number
  that moves only when an object is added or removed, a role changes or a
  block's member list changes, never for a label or a value: rebuild a
  `role_paths` index only when it has moved. A `Change::Object` alone is
  no reason to rebuild (most are labels). `oca watch` does so, so labels
  arriving no longer rebuild its index.
- `oca watch` prints an object whose role path would not name it again
  (same-role siblings, say) as `#<number>`; in JSON `path` is now always a
  string (it was `null` for an object with no known role path, and a
  same-role sibling got the shared, ambiguous path).
- `aes70-controller`: new `Limits::max_output_bytes` (default 1 MiB) bounds
  the bytes a `Connection` queues for a device that stops reading: a
  command, subscription or write past it fails with the new
  `Error::OutputFull` and queues nothing, the connection staying open;
  over the limit for three keep-alive intervals (keep-alives are still
  queued) the connection closes with `CloseReason::Limit("output bytes")`.
  A mirror write refused so ends with `Change::WriteFailed`. Code that
  builds `Limits` field by field needs the new field.
- `aes70-device`: adding objects to a block a session watches no longer
  announces the whole member list on every add. The device marks the block
  and sends one `ActionObjects` (3.2) change carrying the list as it then
  is at its next call that can queue output: `transmit`, `receive`
  (before each PDU), `handle_timeout`, `with`, `disconnect` or a session
  closing, `set_lockable` ending a lock. So n adds in a row cost one
  notification of n entries, not n growing lists. A subscriber whose queue
  the announcement overflows is now closed at that later call (`is_open`
  right after the adds still reads true), and a `transmit` for one session
  can close another; check `is_open` after `transmit` (the TCP server
  does, and closes the socket). A block too long to list (over 65535
  members) counts one dropped event per announcement, not one per add.
- `aes70-device`: the TCP server runs every `DeviceHandle::with` call
  already queued, up to 256 a turn, before it writes (it ran one per turn),
  and the job queue holds 256 calls (was 16): adds from many `with` calls
  queued together share one member announcement per output (1,000 adds
  from 1,000 calls queued at once: 8 notifications, not hundreds). A loop
  that awaits each `with` before the next still announces per add: make a
  bulk add in one `with`. No API change.
- `aes70-controller`: `MirrorLimits::max_total_bytes` now counts a
  watched value (and its limits) by the memory it holds, not by its wire
  bytes: every heap block it owns, each item of a list, struct, grid or map
  as a whole `Value`, plus two words per block; a scalar counts nothing
  beyond its property entry. A list of many small items counts many times
  its wire size, so a mirror watching such values truncates sooner than
  before (values past the budget are `Unreadable(TooLarge)`). The same
  count is released when the value is replaced or dropped.
  `max_value_bytes` still compares wire bytes. No API change.
- `aes70-controller`: a write `MirrorHandle::set` accepted no longer
  vanishes when the mirror's task ends other than by its handles going (a
  panic, an abort, its runtime shutting down, even before the task first
  ran): each write still queued or on the connection ends with
  `Change::WriteFailed` carrying the new `Error::TaskEnded`, and the
  feed's last change is the new `Change::Ended`. Once the task has ended,
  `set` returns `Err(Error::TaskEnded)` at once (it was `NotLive`),
  `watch`, `unwatch` and `watch_all` do nothing, `changed()` resolves at
  once (it could wait forever), and the wake function is called once. A
  loop of `changed().await` and `take_changes()` must stop at `Ended`.
  New `MirrorHandle::is_running()`. The feed no longer drops
  `WriteFailed` when full; instead failures not yet taken count against
  `MirrorLimits::max_changes` with the writes not ended, and while
  `max_changes` of them wait `set` is `Busy` for every property, so a
  program that never drains the feed sees `set` turn `Busy`
  (`Mirror::set` too). Code
  matching `Error` or `Change` exhaustively already needs a wildcard
  (both `#[non_exhaustive]`).
- `aes70-controller`: objects' labels in the mirror. `ObjectEntry` has a
  new public field `label: Option<String>` (code building an
  `ObjectEntry` by hand must set it). A label never fails and never
  delays the tree: the mirror reads labels only once `Live`, after all
  other work, at most 4 at once, for every object whose class has one (not
  the managers), and each label read that changes the entry arrives as
  `Change::Object`. A refusal by status (`BadONo` included; the
  object stays) or an answer past `max_value_bytes` leaves `None`; after
  a label read times out no more are asked on that connection and what was
  known is kept. A label's `PropertyChanged` (a followed object) keeps it
  fresh. The label and, now, the role are counted in `max_total_bytes` as
  the heap block each holds (the role was counted by its length); past the
  budget a label is `None` and the mirror truncated. Role paths (`find`,
  `role_paths`) are unchanged: labels play no part. New
  `generic::label_property(class)` and `generic::label_of(ono, class)`:
  AES70 has no label in OcaRoot (OcaWorker's is 2.3, read by 2.8;
  OcaAgent's 2.1), so it is found by class.
- `oca tree` reads each object's label after the tree itself and prints
  it, quoted and escaped (`"` and `\` too), after the role when it is not
  empty and not the role (`Gain  "Lead vocal"  OcaGain  #4097`); its JSON
  has a new `label` key on every object, `null` when unknown. It waits
  for labels only within the time left of `--timeout` and then prints the
  tree with the labels it has, exit 0, a note on stderr saying how many
  are missing; a label never answered, refused or cut off by a closed
  connection is never an error. New `--no-labels` reads none. `oca info`
  reads no labels.
- `aes70-controller`: typed subscriptions for every event, not only
  property changes. The generator writes `events::<class>::<EVENT>_EVENT`,
  a new `TypedEvent<T>` (class, event ID and reader; `class()`, `id()`,
  `decode(&n)`, `reader()`), for each event whose data decodes on its own (15 in the
  model; OcaRoot's PropertyChanged has none, `watch_property` covers it).
  New `Client::subscribe_event(emitter, event)` (now `aes70_net::controller::Client`), generic over it,
  gives a `TypedSubscription<T>` of the event's data; it fails as
  `subscribe` does, `Error::OutputFull` included. The emitter must be of
  the event's class (`TypedEvent::class()`) or a subclass, unchecked; each
  class's proxy over the TCP client has
  `subscribe_<event>()` per event of its class, which picks the right one.
  `TypedEvent` is made only by the generated code.
- `aes70-controller`: exception notifications (Notification2 with the
  exception flag) are no longer read as event data. A typed subscription
  (`watch_property`, `subscribe_event`) yields the new
  `Error::Exception(data)`, carrying the exception data as bytes;
  `property_changed` returns it; every generated reader gives `None`.
  Code that took an exception's bytes as a value now gets the error.
- `aes70-device`: new `DeviceManagerHook`, set with `DeviceManager::set_hook` (and
  removed with `DeviceManager::clear_hook`), lets the device maker accept,
  change or refuse `SetDeviceName`, `SetDeviceRole`,
  `SetUserInventoryCode`, `SetEnabled`, `SetMessage` and
  `SetLoggingEnabled`, from controllers and local code alike: the
  controller receives the hook's refusal status, and subscribers get
  `PropertyChanged` only for an accepted value that differs from the one
  held. A lock is checked before the hook. A hook answer of `Err(OK)`, or
  text over 255 bytes, is answered `DeviceError` and keeps nothing. With a
  hook, the other items work: `GetDeviceRole` and `GetMessage` answer the
  value kept (empty before), `GetUserInventoryCode`, `GetEnabled` and
  `GetLoggingEnabled` answer `NotImplemented` until a value is accepted.
  `SetResetKey` is deliberately not covered. The hook runs on the device's
  task and must return quickly and never call back into the device (see
  "Saving or refusing the device name" in the aes70-device README). A
  device that never had a hook behaves exactly as before.
  `DeviceManager`'s `Debug` output now lists these items and whether a hook
  is set.
- `aes70-controller`: the live mirror no longer reads an exception
  notification (Notification2 with the exception flag) of PropertyChanged
  as a property change: its data is exception data, so no stored value,
  limit or label changes (before, data that happened to parse as a change
  was stored as the value). The mirror gives the new
  `Change::Exception(ono)` instead, once while one for the object waits
  unread. `oca watch` ignores it.
- `aes70-controller`: the mirror's feed holds one `Change::Object` per
  object while it waits unread (a later one for the same object is not
  queued again, as for `Property`), and these wait apart from
  `max_changes`, up to `max_objects` of them. So the burst of label reads
  after `Live` on a large device no longer overflows the feed and pushes
  out watched values' changes. A reader that counted `Object` changes
  can see fewer (the entry is read from the mirror either way). The
  mirror's queue of labels to read is now kept per object (in object
  number order, once each), and an object removed leaves it.
- `aes70-controller`: a command, subscribe or write whose PDU alone is
  larger than `Limits::max_output_bytes` now fails with the new
  `Error::PduTooLarge` (it was `OutputFull`, which waiting never cured:
  a caller retrying on `OutputFull` looped for ever, and a mirror with a
  limit smaller than one command retried its sync for ever, never reaching
  `Live`). The mirror ends such work as if the device had refused it: a
  read is `Unreadable(PduTooLarge)`, a write ends with `WriteFailed`, a
  member or manager list is unread and the mirror truncated. A refused
  unsubscribe over TCP is not retried for it.
- `oca`: device strings in text and JSON output now also escape the
  zero-width space, the word joiner and the byte-order mark (U+200B,
  U+2060, U+FEFF, written `\u{200b}` and so on in text, `\u200b` in
  JSON), which could make two roles look alike. The zero-width joiners,
  which scripts and emoji need, are left as they are.
- `aes70-controller`: when the mirror gives up on a block's member list
  or the manager list (timed out twice), a later read of it that times out
  is again sent once more (before, the first retry used up the one retry
  for the rest of the connection).

## Changes in 0.1.0-alpha.3

- The licence is now MPL-2.0 (was MIT or Apache-2.0). Releases up to
  `0.1.0-alpha.2` keep the licence they were published under.
- New crate `aes70-controller`.
- `aes70-model`: `PropertyInfo` has two new public fields, `getter` and
  `setter`, linking a property to the methods that read and write it.
- `aes70-device`: identity and label text is limited to 255 bytes
  (`MAX_TEXT_LEN`); a block announces its member list to subscribers when an
  object is added at run time; new `testing::Echo` test object.

## Changes since 0.1.0-alpha.1

`aes70-model` `0.1.0-alpha.2` breaks the API of `0.1.0-alpha.1`:

- `ElementId` is gone. Class tables use `MethodId`, `PropertyId` and `EventId`
  (level and index), and `ClassInfo::method`, `property` and `event` take them.
- An open enum's proprietary variant is `Proprietary(ProprietaryValue<u8>)`, not
  `Proprietary(u8)`. Only the enum's `TryFrom` makes a `ProprietaryValue`, so a
  value the enum lists is never stored as proprietary.
- `OcaClassID` is `OcaClassID(Vec<u16>)` (its fields), no longer a generated struct.
- A field or parameter whose type only its context gives is `OcaAnyValue`, not
  `Vec<u8>`.
- `PropertyInfo`, `ParamInfo` and `EventInfo` have new public fields: the type
  description (`TypeDesc`) of the property, parameter or event data.
- `PropertyInfo` has new public fields `getter` (`Option<Getter>`) and `setter`
  (`Option<Setter>`): the methods that read and write the property.
- `OcaComponent` is open: every value but `BootLoader` (0) is device-specific
  and is held as `Proprietary(ProprietaryValue<u16>)`. The enum lost its
  `#[repr(u16)]`, so `as u16` casts no longer compile; use `value()`. Its
  description's `open_from` is `Some(1)`.

Added without breaking anything: `TypeDesc` and its tables (`TYPES`, `type_desc`,
`TYPE_COUNT`), and conversions between the ID types and `OcaMethodID`,
`OcaPropertyID` and `OcaEventID`.

## The model file

The model is AES70-2-2024 Annex A, the standard's class structure as an XMI file, © OCA Alliance, published on the [OCA Alliance website](https://ocaalliance.github.io/aes70.html). It is not committed; put it at `reference/AES70-2-2024-AnnexA.xmi`.

The generated code takes the standard's names, ID numbers and method signatures from that model. It does not copy the model's descriptive text.

The class model (AES70-2-2024 Annex A, © OCA Alliance) is read at build time from the copy the OCA Alliance publishes; this repository neither contains nor redistributes it. The generator takes from it only what interoperation requires: class, property, method and event names, their numeric identifiers, data-type layouts and method signatures. It never takes the model's descriptive text: the generator's `--docs` option is off for the committed code, and `--check` fails if any appears. The generated files are this project's work, under AGPL-3.0-or-later and the commercial licences of COMMERCIAL.md. The project claims no rights in the standard or the model. The OCA Alliance's terms for the model file: its page for AES70 says that AES70 "is an open, license-free specification that may be freely used at no cost", and the model file carries no copyright or licence text of its own (both read on 2026-12-18).

This position is to be reviewed by counsel before the first commercial licence is granted or before the 1.0 release, whichever comes first.

`tools/anyway-control-gen/overrides.toml` records every correction to the official model, each with its reason. Entries marked Provisional are best readings of the model that still need checking against the text of the standard. Its header lists every override kind and what the generator checks for each.

The class tables link each property to the method that reads it (`getter`) and the one that writes it (`setter`). The rule: the getter is the class's current method `Get` + the property's name, with no inputs and an output of the property's type (outputs of that type named `min…` / `max…` are its limits); the setter is `Set` + the property's name, with exactly one input of the property's type. Types are compared after replacing each typedef by its target (inside generic arguments too), so a typedef and its target link. An old (alias) property name takes the links of its current name. Where a method has another name, an `[[accessor]]` override names it (`getter = ""` or `setter = ""` forces none; `value_output` picks the getter's value output and skips its type check). Properties left without a getter are pinned in `crates/anyway-control-model/tests/unlinked_properties.txt`; the generator prints the counts.

## Sponsoring

The Sponsor button at the top of this page supports the maintainer. The
money goes to three things: hardware to test against (AES67 and AES70
devices from more makers than the few on the bench today), the
certificate and accounts needed to sign a Windows driver, and the
development tools the project is built with.

## Licence

Copyright (C) 2026 Chase Fiore.

**From the next release on** (the first release after `0.1.0-alpha.6`, for
every crate of this repository), this project is licensed under the GNU
Affero General Public License, version 3, or (at your option) any later
version: AGPL-3.0-or-later. The text is in [LICENSE](LICENSE).

**Releases already published keep the licence they were published under.**
Every version on crates.io up to and including `0.1.0-alpha.6` is under the
Mozilla Public License 2.0 (from `0.1.0-alpha.3`), and those up to
`0.1.0-alpha.2` under MIT or Apache-2.0. The source on the main branch before
this change (up to commit `afe1eb3`) is under MPL-2.0 too. This change does
not alter or withdraw those licences: anyone may keep using, changing and
shipping those versions under them.

In short, and not as a replacement for the licence (nor legal advice), what
AGPL-3.0-or-later asks of you:

- **Running it** for any purpose, commercial included, asks nothing of you;
  neither does changing it for your own private use.
- **If you ship it**, changed or not, on its own or inside a product (an
  application, a device's firmware), you pass on the same freedoms: the
  people you give it to get the licence text and the complete source code
  of the work based on this project, your changes included, under the same
  licence. A program built with these crates is usually such a work. On a
  device sold to consumers, that includes what they need to install a
  changed version.
- **If you change it and let people use it over a network** (a device's
  AES70 control or web page, a hosted service), you offer those people the
  source code of your changed version as well, even if you never ship a
  copy to them.

What the AGPL does **not** require: it does not make a product's AES70
control open (a licensee may restrict or remove it), and outside consumer
products it does not require that the owner can install a changed firmware.
That openness comes only from the conditions of a commercial licence
([COMMERCIAL.md](COMMERCIAL.md)) and of the "compatible" label
([TRADEMARKS.md](TRADEMARKS.md)).

Serving `anyway-control-web`'s WebAssembly module (or the `virtual-amp` control
page) to browsers ships it to them, so the source is owed even for an
unchanged module; the page links to it. Whether a separate JavaScript user
interface that uses the module only through its JSON facade is a work based
on it is a question for counsel; the project states no view on it yet.

If your product cannot meet these terms, a commercial licence may be
available, under conditions that keep the network open: see
[COMMERCIAL.md](COMMERCIAL.md). The project's names are covered by
[TRADEMARKS.md](TRADEMARKS.md).

Why this licence: the aim is control software for networked audio that any
manufacturer can build into a product and that stays open and independent of
any one company's platform. The AGPL keeps this library, and every
improvement made to it, open to everyone who receives it or uses it over a
network.

Contributions are accepted under the [Contributor Licence Agreement](CLA.md)
and the Developer Certificate of Origin; see
[CONTRIBUTING.md](CONTRIBUTING.md).
