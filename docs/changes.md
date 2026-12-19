# Changes in the alphas

The long form of what changed, release by release, from `0.1.0-alpha.1` to `0.1.0-alpha.7`. These sections were the README's "Changes" sections and are kept as written, under the names of the time (`aes70-*` before the rename to `anyway-control-*`, Primo Mobile for Anyway Control). The short form, release by release, is [CHANGELOG.md](../CHANGELOG.md); a user-visible change gets an entry here and in the changelog.

## Changes in 0.1.0-alpha.7

The first steps of secure control: who may connect, and
read-only sessions.

- **Renamed:** the project is Anyway Control (it was Primo Mobile), and its
  repository is `Anyway-Audio/anyway-control`. Every crate has a new name;
  the code, the version line (the new crates start at `0.1.0-alpha.7`, the next number after the old `aes70-*` `0.1.0-alpha.6`) and the public API are
  the same, so the new crate is a straight rename of the old one. The old
  `aes70-*` crates stay on crates.io as they are (no yank); a later release
  of each will only point to the new name. Keywords keep `aes70`, `oca` and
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
