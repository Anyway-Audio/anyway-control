# What exists today

Every crate and tool in this repository, and what the library does and does not do yet. The short version is in the [README](../README.md); each crate's own README lists its Provisional rules.

Up to `0.1.0-alpha.6` the crates were published as `aes70-*` under MPL-2.0;
those names were retired and removed from crates.io, and nothing more is
published under them. `0.1.0-alpha.7` was the first release under the
`anyway-control-*` names, for all but `anyway-control-discovery`, whose first
release is `0.1.0-alpha.8`. [CHANGELOG.md](../CHANGELOG.md) lists every
release; [changes.md](changes.md) has the long form up to `0.1.0-alpha.7`.

- `tools/anyway-control-gen`: a generator that reads the official class model and writes Rust source.
- `crates/anyway-control-model`: the generated crate. It is `no_std` (with `alloc`), has no dependencies, and holds the AES70 data types and the class ID tables.
- `crates/anyway-control-ocp1`: the OCP.1 wire protocol. It is `no_std` (with `alloc`) and depends only on `anyway-control-model`. It encodes and decodes every data type, builds and parses PDUs of all message types, and cuts a byte stream into PDUs. A few encodings rest on thin sources and are listed as Provisional in its README.
- `crates/anyway-control-device`: the device side. Its core is `no_std` (with `alloc`): one generated trait per class for a device maker to implement, a `Device` holding the object tree and the controllers' sessions (subscriptions, keep-alives, locks), and ready-made blocks, managers and controls (gain, mute, level sensor and more). It has no networking: `anyway-control-net` serves a device over TCP. The `virtual-amp` example of `anyway-control-net` is a two-channel amplifier. See its README for what is missing.
- `crates/anyway-control-client`: the controller side. Its core is `no_std` (with `alloc`): a `Connection` that sends commands to one device, matches the answers and holds the subscriptions, with no networking of its own; a generated typed call, proxy and notification reader for every class; generic access by name with dynamic values; and a live mirror of a device's tree and watched values with a feed of changes. It has no networking: `anyway-control-net` connects it over TCP, the mirror reconnecting by itself. See its README.
- `crates/anyway-control-net`: the network adapters, on tokio. With feature `controller` it connects a controller and runs the live mirror over TCP or any byte stream. With feature `device` it serves a device over TCP from one server with any number of listeners, and over any connected byte stream handed to it (a TLS stream, a pipe); it holds no rule of the standard of its own (its only rules are the mirror supervisor's reconnection and write queue, listed as Provisional in its README). See its README.
- `crates/anyway-control-web`: the controller in a web page. A `Session` wraps the controller core for one device with no I/O and no clock (bytes in and out, milliseconds in, the next deadline out): the connection, the live mirror, requests, subscriptions, reconnection with backoff, keep-alive lapses. An `Engine` puts it behind a JSON API for JavaScript, and with feature `wasm` it is a WebAssembly module exporting `Engine`. The page's WebSocket glue is not in it yet. With feature `secure` it has a page's end of the secure transport; `tools/anyway-control-page-secure` makes that a module of its own. No page uses it yet. See its README.
- `crates/anyway-control-discovery`: discovery over DNS-SD. Its rules are `no_std` (with `alloc`), with no dependency but `anyway-control-model`: AES70's service types and their spellings, the TXT record a device announces and the lenient reading of a received one, instance names cut to 63 bytes and renamed `Name (2)`, one record per device across its service types and interfaces, and the choice of the way to connect (TCP, then WebSocket). With feature `net` it announces a device (one service per listener, on the listener's interface, renamed together on a conflict, goodbye on drop; feature `server` reads an `anyway-control-net` server's listeners and follows its device name), browses, finds a device by name (or lists every host claiming it) and gives a connector that finds it again at each attempt, over the mDNS engine of `anyway-dns`; IPv4 only, run against a simulated engine, on loopback, and once on a wired network beside Linux's own responder (see "Help wanted"). Several rules are Provisional (see its README). Published from `0.1.0-alpha.8`.
- `crates/anyway-control-nmos`: the AMWA NMOS data model, with no I/O (no sockets, no threads, no clock: TAI times are passed in). IS-04 v1.3 resources (Node, Device, Source, Flow, Sender, Receiver; audio Sources, Flows and Receivers) read and written as exactly the JSON of the AMWA schemas, TAI `<seconds>:<nanoseconds>` versions that only increase, UUIDs in the schemas' form with name-based IDs derived from the node ID; IS-05 v1.1 and v1.2 for RTP (staged and active parameters, `PATCH` bodies, transport files, constraints, `auto` by the schemas' defaults), its staging and activation state machine (immediate, scheduled absolute and relative, cancel, the 423 lock) and bulk; BCP-002-01 group hints and BCP-002-02 asset tags; IS-09 system parameters, read side (a differing PTP domain is reported, never applied). Every resource it writes is tested against the AMWA JSON schemas, and the AMWA examples round-trip. It also has the Node API and Connection API request handler and the registration state machine, both with no I/O. With feature `is12`, IS-12 and the BCP-008 status monitors (`docs/design/nmos-is12.md`), and with `is12-net` their WebSocket sessions on a program's listener, the crate's only I/O. It is the model for Anyway Route's NMOS node; the sockets, DNS-SD and timers are Route's. On crates.io from `0.1.0-beta.1`. See its README.
- `crates/anyway-control-nmos-net`: NMOS over the network, on tokio (not published yet). One HTTP/1.1 listener with peer, size and time bounds, the WebSocket connections of a registry's subscriptions and the timer behind garbage collection and data Grains; with feature `announce`, the registry's DNS-SD advertisement through `anyway-dns`. The Node API and the Connection API are still served by Anyway Route's own listener.
- `tools/anyway-nmos-registry`: `anyway-nmos-registry`, an IS-04 registry as a program (`docs/nmos-registry.md`): the Registration API and the Query API of v1.0 to v1.3 with WebSocket subscriptions. Plain HTTP, no authorization, state in memory.
- `tools/anyway-nmos-control`: `anyway-nmos-control`, an NMOS controller for a terminal: finds a registry (or reads the Nodes themselves), lists, watches, connects, holds changes and takes them together, undoes. Its example `mock-node` is a made-up device to try it on.
- `tools/anyway-control-cli`: `anyway-control`, a command-line controller built on it (`info`, `tree`, `get`, `set`, `call`, `watch`, and `browse`, the devices announced on the network; a device is given by address or by name); built from this repository (`cargo run -p anyway-control-cli -- ...`), not published. See its README.

Both sides speak OCP.1 over TCP, or over a byte stream you supply (a TLS
stream, a pipe). `anyway-control-net`'s feature `secure` adds a TLS 1.3
transport of our own for approved controllers, off by default; AES70's own
TLS session type is not built. Its keys, its pairing and its store of approved
peers are `anyway-trust`, a crate of [Anyway Base](https://github.com/Anyway-Audio/anyway-base).
Announcement and discovery
(mDNS / DNS-SD) are in `anyway-control-discovery` with feature `net`: the
`virtual-amp` example announces itself with it, and `anyway-control browse` and `anyway-control`
by name find devices with it (run on loopback, against a simulated engine,
and once on a wired network beside Avahi on Linux). The crates have been read
against the text of AES70-1, AES70-2 and AES70-3 (2024), clause by clause (what was
found is in the [CHANGELOG](../CHANGELOG.md)); no conformance is claimed, and no real
maker's device has been tried.
The device side has been driven by one outside controller, AES70py
(`scripts/device-check.sh`); the controller side, through `anyway-control`, has read
the public AES70 test devices (`scripts/controller-check.sh --outside`).

## Beta

What the first beta promises, and what it does not.

- **Nothing is frozen until 1.0.** Every crate may still change its API, on
  the wire too, in any beta. Each breaking change is listed in
  [CHANGELOG.md](../CHANGELOG.md), marked "Breaking", with what to change in
  code that used the old form. `scripts/semver-report.sh` finds breaking
  changes in CI against the last release on crates.io, and blocks one that
  the changelog does not list. Which crates become stable at 1.0, and what "stable" covers, is
  decided for the 1.0 release.
- **Tested, and how.** CI on Linux and macOS runs `scripts/check.sh` (the
  tests, clippy, documentation with `-D warnings`, each crate on its
  `rust-version`), the wire codec and `virtual-amp` against AES70py, the
  controllers' recovery after the device process restarts, and multicast
  DNS on loopback. `anyway-control-web` runs as WebAssembly under Node in
  CI, and once in headless Firefox on loopback; its module's size is held
  under 200,000 bytes gzipped. `thumbv7em-none-eabihf` is built, never run.
  On Windows CI runs the workspace's tests. What has run outside CI, and what has not
  run at all, is in [help-wanted.md](help-wanted.md).
- **Trust.** Anyone who can reach a device's listener can control it: see
  [trust-and-security.md](trust-and-security.md).
- **Releases.** A published version is yanked only when it is harmful (a
  security fault, harm to the network, or a version that does not build
  from crates.io), never for an API change: see
  [RELEASING.md](RELEASING.md).
