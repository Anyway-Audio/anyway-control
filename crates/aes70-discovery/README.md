# aes70-discovery

The rules of AES70 (OCA) device discovery over DNS-SD, in Rust, with no
networking: which service types AES70 uses and how their spellings on the
wire are read, the TXT record a device announces and how a received one is
read, the instance name a device announces and how it is renamed after a
conflict, one record per device across all the ways it was seen, and which
of those ways a controller connects by. It is `no_std` (with `alloc`), has
no dependencies, and does no I/O: no sockets, no threads, no clock.

It is an alpha release, and only the first part of discovery. Several of its
rules rest on sources this project has not read yet (the discovery clause of
AES70-3-2024); they are listed under "Provisional rules" below and in
`PROVISIONAL`. It is not published (`publish = false`) until the network side
(`browse`, `find`, the connector) is in.

## What is not in it yet

- No network. Nothing here sends or receives mDNS. A DNS-SD browser and
  responder (a separate crate, not released yet) will feed this crate plain
  records (service type, instance name, interface, host, port, IPv4
  addresses, TXT strings as bytes) and take its TXT record and instance
  names to announce.
- No `browse`, `find`, `announce` or connector: they come with that crate.
- IPv4 only. The address types are `IpAddr`, but IPv6 addresses received
  are dropped (and counted) this round.
- Names are not put in Unicode normal form C (RFC 6763 §4.1.3 recommends
  it; that needs tables this crate does not carry).

## What it does

- `Transport`: the five service types registered for AES70: `_oca._tcp`
  (OCP.1 over TCP), `_ocasec._tcp` (TLS), `_oca._udp` (UDP),
  `_ocasec._udp` (DTLS) and `_ocaws._tcp` (WebSocket).
  `Transport::from_service_type` reads them in any ASCII case, with or
  without the domain `local` and the trailing dot; another domain
  (`ServiceTypeError::Domain`), a subtype, an empty label anywhere or any
  other type (`ServiceTypeError::Unknown`) is refused. `Transport::usable` says which
  ones the picker may choose: TCP and WebSocket.
- `Txt`: `Txt::for_service` builds the record a service announces:
  `txtvers=1`, then `protovers=1`, then for `_ocaws._tcp` only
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
use aes70_discovery::{instance_name, Change, DeviceTable, Seen, TableLimits, Transport, Txt};

// What a device announces.
let instance = instance_name("Stage Left Amp", "Model 2");
let txt = Txt::for_service(Transport::Tcp, None).unwrap();
assert_eq!(txt.to_strings(), [&b"txtvers=1"[..], b"protovers=1"]);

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

## Rust version

1.81, the workspace's (`core::error::Error`). `scripts/check.sh` checks it
with Rust 1.81.0 when that toolchain is installed, and builds it for
`thumbv7em-none-eabihf` and `wasm32-unknown-unknown`.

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

## For the network side (tasks 8-9)

What the browser and responder feeding this crate must do, as this crate
cannot:

- pass instance names unescaped (the first label as text, not with `\.`
  or `\032` escapes);
- convert each TXT record to its strings as bytes, without length bytes;
- filter addresses to those of the interface the answer came in on;
- mark loopback interfaces (`Seen::with_loopback_interface`);
- pass interface ids, the same id for the same interface every time;
- call `DeviceTable::lost` when a record expires, not only on a goodbye;
- bound the browser itself (its cache and queues): the table refuses when
  full but does not stop what feeds it;
- keep the device name as the base for `numbered_instance`, counting
  attempts, rather than numbering an already numbered name;
- rate-limit renames (RFC 6762 §8.1 TO VERIFY: after 15 conflicts in 10 s);
- put network dependencies behind a `std` feature, so that a raised
  rust-version they bring does not touch the rules.

## Provisional rules

- an announced TXT record is txtvers=1, then protovers=1, then (for _ocaws._tcp only, and not at the root) path= and the path, in that order; protovers=1 is the owner's ruling, not yet checked against the discovery clause of AES70-3-2024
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

Still to check against AES70-3-2024 (TO VERIFY in the project's discovery
plan): whether `txtvers` must come first and `protovers` second; what
`protovers` means (1, or the device manager's OcaVersion); further keys
(such as `modelGUID`, kept as an unknown key meanwhile); the instance-name
rule; the port range; where `path` is defined; the secure WebSocket type.

## Licence

Mozilla Public License 2.0 (the `LICENSE` file), as the rest of Primo Mobile.
