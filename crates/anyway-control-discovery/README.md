# anyway-control-discovery

The rules of AES70 (OCA) device discovery over DNS-SD, in Rust: which
service types AES70 uses and how their spellings on the wire are read, the
TXT record a device announces and how a received one is read, the instance
name a device announces and how it is renamed after a conflict, one record
per device across all the ways it was seen, and which of those ways a
controller connects by. Without features it is `no_std` (with `alloc`),
has no dependencies but `anyway-control-model` (for `PROTOVERS`), and does no I/O: no sockets, no threads, no clock.

With the feature `net` it also has the network side (module `net`):
announcing a device, browsing for devices, finding one by name, and a
connector that finds it again at each attempt, over the mDNS engine of
[`anyway-dns`](https://crates.io/crates/anyway-dns) (its socket
driver). See "The network side" below.

It is an alpha. Several of its rules
rest on sources this project has not read yet (the discovery clause of
AES70-3-2024); they are listed under "Provisional rules" below and in
`PROVISIONAL`.

## What is not in it yet

- IPv4 only. The address types are `IpAddr`, but IPv6 addresses received
  are dropped (and counted) this round, and IPv6 listeners are not
  announced.
- No registration through the system's daemon (macOS `mDNSResponder`,
  Avahi): the `net` feature runs its own responder beside it.
- Names are not put in Unicode normal form C (RFC 6763 §4.1.3 recommends
  it; that needs tables this crate does not carry).
- No `anyway-control browse` yet, and `virtual-amp` does not announce itself yet:
  they come next, on this crate.

## What it does

- `Transport`: the four service types AES70-3-2024 Table 4 defines: `_oca._tcp`
  (OCP.1 over TCP), `_ocasec._tcp` (TLS), `_oca._udp` (UDP) and
  `_ocaws._tcp` (WebSocket). There is no secure UDP type (8.4.3.3.6), so
  `_ocasec._udp` is unknown.
  `Transport::from_service_type` reads them in any ASCII case, with or
  without the domain `local` and the trailing dot; another domain
  (`ServiceTypeError::Domain`), a subtype, an empty label anywhere or any
  other type (`ServiceTypeError::Unknown`) is refused. `Transport::usable` says which
  ones the picker may choose: TCP and WebSocket.
- `Txt`: `Txt::for_service` builds the record a service announces:
  `txtvers=1`, then `protovers=3` (the version the device manager reports,
  `anyway_control_model::OCA_VERSION`; up to 0.1.0-alpha.5 it was 1, and a received
  record that says 1 or any other number is read as it is), then for `_ocaws._tcp` only
  `path=<path>`, omitted at the root `/`. `Txt::parse` reads a received one
  leniently, as RFC 6763 §6 asks: a key with no `=` has no value, keys
  compare case-insensitively and the first of a key wins, values are bytes
  (binary and non-UTF-8 kept as they are), and unknown keys are kept. A
  string with an empty key or a key outside printable ASCII, a string over
  255 bytes, a repeated key, and every string past the first 64 are
  dropped and counted (`Txt::dropped`); when a cap dropped any,
  `Txt::truncated` says so, and `ws_path` is then invalid rather than the
  root if the key is missing. `txtvers`, `protovers` and
  `ws_path` read the three AES70 keys, each with a defined result for every
  value.
- `instance_name`: the device name, else the model name, else
  `AES70 device` (a name that shows nothing is unusable), cut to 63 bytes on
  a character boundary and not between a character and its combining marks.
  `numbered_instance` is the renamed form after a conflict, `Name (2)`,
  still within 63 bytes.
- `DeviceTable`: one `DeviceRecord` per instance name, holding one `Way`
  per service type and interface it was seen on (`DeviceTable::seen`); a
  way lost removes only that way, and the record goes with its last
  (`DeviceTable::lost`). It is bounded (`TableLimits`: devices, ways per
  device, addresses per way, TXT bytes per way), so a flood of spoofed names
  cannot grow it. When full it refuses new names and ways and counts the
  refusals (`DeviceTable::is_full`, `DeviceTable::full_refusals`); nothing
  is evicted, and room comes back only through `lost`.
- `DeviceRecord::candidates` and `DeviceRecord::pick`: the ways to connect,
  best first: TCP, then WebSocket, never the secure types or UDP (this
  project has no TLS or UDP yet: `PickError::NoWay` says which were
  offered), in a fixed order among addresses and interfaces. When the ways
  name more than one host, `pick` chooses none (`PickError::Ambiguous`
  lists each host with its interfaces and candidates);
  `DeviceRecord::hosts`, `pick_on(interface)` and `pick_host(host)` let the
  caller choose. That is an aid for the user interface, not
  authentication.

## Example

```rust
use std::net::{IpAddr, Ipv4Addr};
use anyway_control_discovery::{instance_name, Change, DeviceTable, Seen, TableLimits, Transport, Txt};

// What a device announces.
let instance = instance_name("Stage Left Amp", "Model 2");
let txt = Txt::for_service(Transport::Tcp, None).unwrap();
assert_eq!(txt.to_strings(), [&b"txtvers=1"[..], b"protovers=3"]);

// What a controller found, as a browser hands it over.
let addresses = [IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10))];
let strings = txt.to_strings();
let mut table = DeviceTable::new(TableLimits::default());
let seen = Seen::new("_oca._tcp.local.", &instance, 1, "amp.local.", 65000)
    .with_addresses(&addresses)
    .with_txt(&strings);
assert_eq!(table.seen(&seen), Ok(Change::Added));

let way = table.get("Stage Left Amp").unwrap().pick().unwrap();
assert_eq!((way.transport, way.address, way.port), (Transport::Tcp, addresses[0], 65000));
```

## The network side (feature `net`)

Everything runs on `net::Engine`, a small blocking trait over an mDNS
responder and browser (register, browse, list interfaces, a clock). The
real engine is `net::AnywayEngine`, a thin adapter over
`anyway_dns::driver::Mdns` (re-exported as `net::anyway_dns`); the
tests implement the trait with simulated time and no sockets.

The public face is async, on tokio as `anyway-control-net` is: `Announcement`,
`DeviceBrowser`, `find` and `Connector` each run the blocking core on a
thread of their own, which owns the engine's clone, and talk to it over
tokio's channels. No call blocks a runtime thread and none needs
`spawn_blocking`. Threads rather than tasks because the engine's calls
block (anyway-dns answers each command through its driver thread) and
so may dropping its last handle. The blocking core stays public at no
cost: `Announcer`, `BlockingBrowser`, `find_blocking`.

```rust,no_run
# async fn run() -> Result<(), Box<dyn std::error::Error>> {
# #[cfg(feature = "net")] {
use anyway_control_discovery::net::anyway_dns::driver::MdnsConfig;
use anyway_control_discovery::net::{find, Announcement, Connector, FindOptions, Listener, AnywayEngine};

let engine = AnywayEngine::start(MdnsConfig::default())?;

// A device: one service per listener, driving itself; goodbye on drop.
let listeners = [Listener::tcp("0.0.0.0:65000".parse()?)];
let amp = Announcement::start(&engine, "Stage Left Amp", "Model 2", &listeners);

// A controller: by name, then again at each attempt, with the host saved.
let found = find(&engine, "Stage Left Amp", &FindOptions::default()).await?;
let connector = Connector::from_found(&engine, &found);
let stream = connector.connect().await?; // or mirror(move || connector.connect(), ..)
# drop((amp, stream));
# }
# Ok(())
# }
```

- `Announcement::start(engine, device_name, model_name, listeners)`: one
  DNS-SD service per `Listener` (TCP, or WebSocket with its path), with
  the TXT record of `Txt::for_service`. It returns at once; its thread
  registers, and `Announcement::state` (`AnnouncementState`) and
  `changed().await` show what it does.
  - A listener bound to one address is published on the interface
    holding that address only (127.0.0.1 on the loopback interface
    only); one bound to 0.0.0.0 on every interface the engine uses.
    Listeners of the same type, port and path are one service on their
    interfaces together.
  - A listener that cannot be announced is skipped with its reason
    (`AnnouncementState::skipped`, `SkipReason`): IPv6, port 0 (not bound
    yet), a type other than TCP and WebSocket, a bad path, an address on
    no interface the engine uses, a second port for a type, or the
    engine's refusal.
  - **One port per type** (a limit of anyway-dns 0.1.0-beta.2: one
    registration per instance name and type, whatever the interfaces).
    Two TCP listeners on different ports, say each on its own address
    after asking for port 0, give one service: the first listener's, on
    its interface only. The second is skipped (`OnePortPerType { kept }`).
    A browser on the second listener's interface then sees no such
    device at all; on the first, the device with the first port only.
  - The instance name is `instance_name(device, model)`. The thread
    sleeps until a command or the engine's wake
    (`EngineRegistration::wake_on_change`: the engine calls it when a
    registration's name or live state changes, or it stops). An engine
    that gives none, as `AnywayEngine` (anyway-dns 0.1.0-beta.2 has
    no way to wait on a registration's events and a command channel at
    once), is looked at every `ANNOUNCE_TICK` (50 ms) until every service
    is live under one name, then every `IDLE_TICK` (5 s); that is the
    fallback of a waking engine too. When a conflict renamed one service,
    it moves every service of the device to
    `numbered_instance(name, n)`, counting, so that they stay under one
    name; the device name is not changed. Where the engine renamed by
    another rule (anyway-dns reads a number off a name already ending in
    ` (N)`), this crate's name is registered instead. Nothing depends on
    the caller.
  - `set_device_name` and `set_names` follow the device name: a
    different instance name withdraws every service and announces it
    again, numbering from the start.
  - It ends when closed or dropped, when the engine stops underneath it
    (`Engine::check`, asked at each wake: within `IDLE_TICK` for
    `AnywayEngine`), or when its thread panics (the panic is contained
    and the services withdrawn as it unwinds): the state then says
    `stopped`, and `ended` says why (`AnnouncementEnd::Closed`,
    `Engine(EngineError::Stopped)`, `Panicked(text)`).
    `Announcement::subscribe` gives a receiver of the state that outlives
    it.
  - Dropped, it never blocks: its thread withdraws every service (the
    engine sends the goodbyes) and drops the engine's clone.
    `Announcement::close` waits for that, blocking (not on a runtime
    thread).
  - The interfaces are read when announcing and at each rename; an
    address that moves to another interface later is not followed.
- `announce_server(engine, &Server, &DeviceHandle, ServerAnnounceOptions)`
  (feature `server`, which brings `anyway-control-net` with `device` only, and
  `anyway-control-device`): an `Announcement` of the listeners of `Server::bound`
  (with feature `server-web`, which turns on `anyway-control-net`'s `web`, the web
  listener too, as `_ocaws._tcp` at `ServerAnnounceOptions::ws_path`,
  which `Bound` does not carry; without it a web listener is not
  announced), under the device name and model name read
  through the `DeviceHandle` (`PROP_DEVICE_NAME`, and the product's name),
  read again every `name_poll` (1 s) and followed. A task on the current
  tokio runtime reads them; nothing is registered until the server runs.
  The glue is in this crate, not in `anyway-control-net`, which is published and
  depends on nothing of this one.
- `DeviceBrowser::start(engine, BrowseOptions)` browses every AES70
  service type and merges what the engine resolves into a `DeviceTable`
  bounded by `TableLimits`; `next().await` returns the next change,
  `DeviceEvent::Found`, `Updated` or `Lost`.
  - A way lost by goodbye, by its records' expiry or by its interface
    going is removed alike (anyway-dns reports all three as lost).
  - Interfaces the engine calls loopback are marked so
    (`Seen::with_loopback_interface`): elsewhere a loopback address is
    dropped.
  - Bounded: its channel holds `BROWSE_QUEUE` (16) events; past it the
    thread waits, and the engine's own queue holds the rest (anyway-dns:
    a channel of `MdnsConfig::event_capacity`, 64 by default, then its
    browser's bounded, coalescing queue).
  - An engine that stops ends it: `Err(EngineError::Stopped)`, for good.
- `find(engine, name, FindOptions).await` browses for at most `timeout`
  (3 s); once the name is seen it listens `settle` (250 ms) longer, then
  chooses with `DeviceRecord::pick`, or `pick_host` with a saved host. It
  returns `Found` (the record, the way, its host) or `FindError`:
  `NotFound` (with the names seen), `Ambiguous` (every host claiming the
  name, with its ways), `HostNotSeen` (the saved host is not among those
  claiming it: another host is never taken in its place), `NoWay`
  (nothing usable: a WebSocket way whose path is not a path is skipped,
  never connected to at the root), or `Engine` (`Stopped` as soon as the
  engine stops: never a spin to the timeout). Dropping the future ends
  its thread within 100 ms of the engine's time, not at its timeout; a
  `Connector::resolve` given up ends its find the same way.
- `Connector` (`new`, `from_found`, `with_options`, `with_host`): `find`
  again at every `resolve().await`, with a browse of its own and nothing
  cached, so a device that moved is followed. `connect().await` resolves
  and opens TCP (`TCP_NODELAY`): the connect closure of
  `anyway_control_net::controller::mirror`, as is. A WebSocket-only device is
  `Unsupported` there; `resolve` gives its path.

Dropping the last handle of an `AnywayEngine` blocks the thread that
drops it while the driver sends its goodbyes and joins its thread (about
300 ms, at most 1.5 s, anyway-dns's `SHUTDOWN_LIMIT`). The async types
hold their clones on their own threads, so that never happens on a
runtime thread; drop your own last clone off the runtime too.

What the engine does on the network is `anyway-dns`'s (its README):
one socket on port 5353 with `SO_REUSEADDR` and `SO_REUSEPORT` beside the
system's responder, bound to the group on Linux, the probing, renaming,
announcing and goodbyes of RFC 6762, IPv4 only, every queue bounded.

Tested:

- Against a simulated engine (`tests/net.rs`, `tests/fake`), with no
  mDNS socket and a simulated clock: each rule above; the announcement
  moving every sibling after a conflict with nothing called on it; the
  engine stopping mid-browse and mid-find (blocking and async); waits of
  `Duration::MAX`; the connector under `anyway_control_net`'s live mirror (each
  attempt a new browse; a moved device followed; an intruder on another
  host not taken); `connect` to a TCP listener of the test's own on
  127.0.0.1.
- `announce_server` (`tests/net_server.rs`) on a real `anyway_control_net` server
  on 127.0.0.1, with the simulated engine: its listener announced on the
  loopback interface only, the device name followed, the model name when
  it is empty.
- On real sockets over loopback only (`tests/net_loopback.rs`, ignored,
  run with `AES70_MDNS_TESTS=1 cargo test -p anyway-control-discovery --features
  net --test net_loopback -- --ignored`): two announcers of one name and a
  browser in one process, through anyway-dns's test hook (its
  `test-hooks` feature, a dev-dependency here: a private group and port on
  the loopback interface, multicast time to live 0, never 224.0.0.251 or
  port 5353). Found, the second renamed `(2)` with its device name kept,
  each lost on drop; a driver shut down ends a browse with `Stopped`. CI
  runs it on Linux and macOS (on GitHub's macOS runners not yet known to
  work), with anyway-control's `tests/discovery_loopback.rs` (virtual amplifiers
  announced by `announce_server`, `anyway-control browse` and `anyway-control` by name in
  another process).
- The idle announcement: no look while settled with a waking engine
  (300 ms watched), only every `IDLE_TICK` without; an engine stopped
  underneath and a panic each end it with the reason; 100 `find`s whose
  futures are dropped leave no thread holding the engine within 2 s.

Not tested: beside a system responder (Avahi, `mDNSResponder`,
systemd-resolved) on the same machine, on a real network, against another
implementation (`dns-sd`, `avahi-browse`, AES70 Explorer, the compliance
tool), on macOS's sockets (until CI's macOS job has run it), or with more
than the loopback interface.
anyway-dns's README lists what of that it has not run either.

### Limits of the network side

- `TableLimits` bound the browser's table; `BrowseOptions::limits`.
- `find` and each `Connector` resolve hold one browse and one thread
  while they run; a `Connector` holds at most four resolves waiting.
- The interfaces are listed again, to learn of one not seen before, at
  most once a second.
- One instance name per device; one port per service type.
- One wait in `AnywayEngine` lasts at most a day (`Instant` cannot hold
  every `Duration`); a longer one returns with nothing, as the trait
  allows.

## Rust version

1.81, the workspace's (`core::error::Error`), without features.
`scripts/check.sh` checks it with Rust 1.81.0 and builds it for
`thumbv7em-none-eabihf` and `wasm32-unknown-unknown`.

The features `net` and `server` need Rust 1.85 (anyway-dns's, tokio's
and anyway-control-net's `rust-version`) and `std`: `scripts/check.sh` checks them
with Rust 1.85.0, never with 1.81.0.

## Limits set by the project

- At most 64 strings of a received TXT record are read (`MAX_TXT_STRINGS`),
  each at most 255 bytes (`MAX_TXT_STRING_LEN`).
- `TableLimits::default()`: 256 devices, 16 ways per device, 8 addresses
  per way, 1300 bytes of TXT record per way as on the wire (about one
  packet's worth; RFC 6763 §6.2 advises far smaller records).
- A received instance name must be 1 to 63 bytes with no control
  character, a host 1 to 255 bytes with no control character, a port not
  0; anything else is refused (`SeenError`).
- A received address that names no peer on the link is dropped and counted
  (`Way::dropped_addresses`): 0.0.0.0/8, 240.0.0.0/4 (with the broadcast
  address), multicast, IPv6 this round, and loopback (127.0.0.0/8) unless
  the browser marks the interface as a loopback interface
  (`Seen::with_loopback_interface`). A peer could otherwise point a
  controller at its own machine. Repeated addresses are kept once.

## For a network side

What a browser and responder feeding this crate must do, as this crate's
rules cannot, and how the `net` feature does it:

- pass instance names unescaped (the first label as text, not with `\.`
  or `\032` escapes): anyway-dns's `ServiceInfo::instance` is the
  label as text, and a name registered is one label as given
  (`Name::instance`), dots and backslashes included;
- convert each TXT record to its strings as bytes, without length bytes:
  `Txt::strings`;
- filter addresses to those of the interface the answer came in on:
  anyway-dns reports the host's addresses on that interface;
- mark loopback interfaces (`Seen::with_loopback_interface`): from the
  engine's interface list (the system's flag);
- pass interface ids, the same id for the same interface every time: the
  system's interface index;
- call `DeviceTable::lost` when a record expires, not only on a goodbye:
  anyway-dns reports expiry as lost;
- bound the browser itself (its cache and queues): anyway-dns's
  `BrowseLimits` and event channel; `DeviceBrowser` adds no queue;
- keep the device name as the base for `numbered_instance`, counting
  attempts, rather than numbering an already numbered name:
  `Announcement`'s thread (`Announcer::poll`);
- rate-limit renames (RFC 6762 §8.1 TO VERIFY: after 15 conflicts in 10 s):
  anyway-dns's responder does;
- put network dependencies behind a feature, so that a raised
  rust-version they bring does not touch the rules: `net`.

## Provisional rules

- the path key of _ocaws._tcp carries the WebSocket path; absent means the root, unless a cap (string count, string length, bytes per way) dropped strings, when it is invalid; a value that is not a path (empty, a flag, no leading /, a byte outside ! to ~, a #) makes that way unusable
- a path value with no leading / is refused, not read as relative to the root: where path is defined (AES70-3, or AES70-4 Table 5) is not yet read, and guessing could send a controller to the wrong resource
- the secure WebSocket service type is not known, so no spelling of it is accepted
- the instance name is the device name, else the model name, else AES70 device; control characters become spaces, characters that show nothing (white space, zero-width, bidirectional controls) are trimmed from the ends, a name with nothing else is unusable, and it is cut to 63 bytes on a character boundary, before a character whose combining marks would be cut off (best effort, with no Unicode tables)
- a renamed instance is the name, cut so that the whole fits in 63 bytes, then a space and the number in parentheses, from (2)
- one record per instance name, whatever the interface: names that differ only in ASCII case are one name, others are compared byte for byte
- ways to connect are picked TCP first, then WebSocket; the secure types and UDP are never picked; among addresses, link-local (169.254/16) last, then the lowest address, then the lowest interface
- when the ways of one record name more than one host (ASCII case and one trailing dot aside), pick chooses none and lists each host (PickError::Ambiguous); pick_on and pick_host choose explicitly; this is an aid for the user interface, not authentication
- received IPv6 addresses are dropped and counted: the owner ruled IPv4 only for now
- a received port is any port but 0; the port range 49152 to 65535 that the compliance tool asks of devices is not checked
- find chooses 250 ms after it first sees the name (FindOptions::settle), not at its timeout: answers shared by several responders come 20 to 120 ms after a question (RFC 6762 §6), so a host that claims the name later than that is not seen by that find
- an announced device keeps one instance name for all its services: a conflict on one moves them all to the next number; a second port (or path) for a service type cannot share that name and is not announced

Still to check against AES70-3-2024 (TO VERIFY in the project's discovery
plan): whether `txtvers` must come first and `protovers` second; what
further keys
(such as `modelGUID`, kept as an unknown key meanwhile); the instance-name
rule; the port range; where `path` is defined; the secure WebSocket type.
- the Anyway keys follow txtvers, protovers and path, in the order anyway, aid, caps, st, fw; anyway=1 is the version of the keys and of the device core contract, never a level letter
- aid is exactly 32 lower-case hex digits when written and read in either case; caps and st are lower-case hex without leading zeros when written and 1 to 8 hex digits when read; fw is major.minor.build, three runs of decimal digits, at most 23 bytes when written and any text of at most 23 bytes when read; only anyway=1 is written; a record whose anyway key is absent or not a number, or whose other Anyway keys do not read, has no Anyway keys
- the whole TXT record is at most 1300 bytes (RFC 6763 section 6.2 SHOULD, each string and its length byte); the Anyway keys are refused with AnywayKeyError::TooLong when it would pass that, and a listener whose record cannot take them is not announced
- a constrained responder (anyway-dns ResponderLimits::small, max_txt_len 200) takes the worst _oca record this crate writes (121 bytes) but may refuse a record with a long WebSocket path; the Anyway keys add about 100 bytes to a path
- capability and state bits a reader does not know are kept as received and ignored

## Licence

GNU Affero General Public License, version 3 or later (AGPL-3.0-or-later;
the `LICENSE` file), as the rest of Anyway Control, from the release after
`0.1.0-alpha.6`; see the repository's README, "Licence".
