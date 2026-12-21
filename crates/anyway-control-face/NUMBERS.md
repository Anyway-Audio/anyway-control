# The register of the Anyway device core

Every number, string and key of the Anyway device core that a controller
sees. The constants are in `src/numbers.rs`; `numbers.json` is generated
from them and checked in, and a test keeps the two equal. Pages and tools
read `numbers.json` instead of copying numbers.

**The rule.** A number is taken by adding its row in the same pull request
that first uses it. A released number is never reused. A withdrawn row
stays, marked withdrawn.

Everything here is Provisional until 1.0. After 1.0 the register only
grows: a member number is never reused and a capability bit is never
redefined.

## Classes (`class_index`)

Class ID: `1.2.65535.<org hi>.<org lo>.<index>`: OcaAgent's two fields, the
sentinel 65535, the reserved byte 0 with the first organisation ID byte,
the other two bytes in one field, then the index. Organisation ID
`00 00 00`: undefined authority, the value AES70-1-2024 6.2.2.5.4 defines
for it, until an IEEE Company ID is registered; then the ID changes in one
release. So AnywayDevice is `1.2.65535.0.0.2` and AnywayEngine
`1.2.65535.0.0.3`. Releases up to 0.1.0-beta.2 used the placeholder
`FF FF FF` (`1.2.65535.255.65535.<index>`). `organisation_id_placeholder`
in `numbers.json` stays `true` while no ID is registered. Class version 1 for AnywayDevice, 2 for AnywayEngine
(version 2 adds members; version 1's are unchanged).

| Index | Class | Status |
|---|---|---|
| 1 | AnywayRouteSubscriptions | **Withdrawn**, never reused (released under the old placeholder ID `FF FF FF`) |
| 2 | AnywayDevice | Every core device; role `Anyway Device`, object 4097 |
| 3 | AnywayEngine | Only with capability bit 4; role `Anyway Engine`, object 4098 |
| 4 | Reserved | The sound card's own class, if it needs one |
| 5 | Reserved | The hub's aggregate class |
| 0xFF00 to 0xFFFE | Testing | AES70-1-2024 6.2.2.5.3 Table 1 |

Roles: `Streams` (the transport object, OcaMediaTransportApplication,
object 4096), `Anyway Device`, `Anyway Engine`. Controllers find objects
by role; object numbers are not contract (`objects`).

## AnywayDevice members (level 3)

| ID | Member | Need |
|---|---|---|
| m 3.1 | GetDeviceInfo | Read |
| m 3.2 | GetStates | Read |
| m 3.3 | GetSendStates | Read |
| m 3.4 | GetDeviceStates | Read |
| m 3.5 | RepickSendGroup(endpoint) | Operate |
| m 3.6 | GetClock | Read |
| m 3.7 | SetClockSettings(domain, priority1, priority2, neverLead) | Administer |
| m 3.8 | GetHistory(count, before) | Read |
| m 3.9 | GetMyAccess | Read |
| m 3.10 | GetLatencies | Read |
| m 3.11 | SetLinkOffset(endpoint, microseconds) | Operate |
| m 3.12 | GetPowerLossRestore | Read |
| m 3.13 | SetPowerLossRestore(ono, restore) | Administer |
| m 3.14 | Restart | Administer, refused while locked |
| m 3.15 | FactoryReset(device ID) | Administer, refused while locked, the device's own ID |
| p 3.1 | DeviceInfo | Raised on a change of caps, state bits or limits |
| p 3.2 | States | Raised whole |
| p 3.3 | SendStates | Raised whole |
| p 3.4 | DeviceStates | Raised whole |
| p 3.5 | Clock | Raised when more than the measured values change |
| p 3.6 | PowerLossRestore | Raised whole |
| e 3.1 | HistoryAdded | One line, with its Source |

On the transport object (4096), ResetEndpointCounterSet needs Administer
(the offsets are shared by every session) and goes through the host's
authorize hook; a page greys it for an operator.

## AnywayEngine members (level 3)

| ID | Member | Carries |
|---|---|---|
| m 3.1 | GetStreamsSeen(start, count) | Paged: total, generation, streams |
| m 3.2 | GetDevicesFound(start, count) | Paged: total, generation, devices (with device ID and caps) |
| m 3.3 | GetWebURL | The engine's page |
| m 3.4 | GetAlerts | At most 64 |
| m 3.5 | GetHealth | |
| m 3.6 | GetClockHistory(count) | At most 300 points |
| m 3.7 | GetEvents(start, count) | Paged |
| m 3.8 | AcknowledgeAlert(sequence, text) | Operate; class version 2. Only as the alert's text reads now |
| m 3.9 | GetAcknowledgedAlerts | Class version 2. Sequence and text of each standing alert acknowledged as it reads |
| m 3.10 | ClearEvents | Operate; class version 2. The newest event becomes the cutoff; the log is untouched |
| m 3.11 | GetEventsCleared | Class version 2. The cutoff's sequence and time; zero until the first |
| m 3.12 | GetMetricsURL | Class version 2. The engine's metrics, `http://a.b.c.d:port/path`; empty when none |
| m 3.13 | StartRelay(origin, session ID, stream, address, port) | Operate; class version 3. Answers relay ID, lease (s), SDP. The stream by its GetStreamsSeen Origin, SessionID and Destination; address empty: the session's own; another address only for Administer |
| m 3.14 | RenewRelay(relay ID) | Operate; class version 3. Answers the lease (s). Only a relay aimed at the session's own address, unless Administer |
| m 3.15 | StopRelay(relay ID) | Operate; class version 3. As RenewRelay |
| m 3.16 | GetRelays | Class version 3. Generation, relays (ID, stream, destination, lease left, datagrams, bytes) |
| p 3.1 | StreamsSeen | Raises the generation only |
| p 3.2 | DevicesFound | Raises the generation only |
| p 3.3 | WebURL | Never raised |
| p 3.4 | Alerts | Raised whole |
| p 3.5 | Health | Never raised |
| p 3.6 | AcknowledgedAlerts | Raised whole when it changes |
| p 3.7 | EventsCleared | Raised when it changes |
| p 3.8 | MetricsURL | Never raised |
| p 3.9 | Relays | Raises the generation only: a relay started, stopped or lapsed, not its counts |
| e 3.1 | EventAdded | One event |

A page carries at most 64 items. The face keeps the acknowledged alerts and
the events' cutoff itself, in memory, for the run: an acknowledgement is
forgotten when its alert ends.

A relay (class version 3, capability bit 8) forwards one stream the engine
sees, its RTP datagrams unchanged, by unicast to a controller that cannot
hear multicast. Its destination is read as a Lightweight notification's
is: a session that may not administer the device may aim it only at its
own address (any port of at least 1024), and renew or stop only a relay
aimed there; PermissionDenied otherwise. A multicast, broadcast or
unspecified address, or a port below 1024, is ParameterOutOfRange; an
address that does not parse BadFormat; a stream or relay the engine does
not have ParameterOutOfRange; a relay past the engine's caps
BufferOverflow. The engine stops a relay whose lease lapses or whose
stream is no longer announced.

On the transport object (4096), SetPortName (an output's or an input's
name) needs Administer, as an endpoint's label does. So do AddPort and
DeletePort (AES70's own methods 3.1 and 3.2), which a device answers only
with capability bit 17: AddPort adds a port after the last of its direction
(at most `max_settable_ports`, 64, in each), DeletePort removes the last.

## TXT keys

After `txtvers=1`, `protovers=3` (and `path=` when not `/`), in this order:
`anyway=1` (the version of the keys and of the device core), `aid=` (32
lower-case hex digits), `caps=` and `st=` (lower-case hex, no leading
zeros), `fw=` (`major.minor.build`, at most 23 characters). Keys at most 9
characters. A reader ignores unknown keys and bits.

## Capability bits (`caps`)

| Bit | Capability |
|---|---|
| 0 | Sends AES67 |
| 1 | Receives AES67 |
| 2 | Follows streams by name |
| 3 | Page host |
| 4 | Engine facts (AnywayEngine) |
| 5 | NMOS node |
| 6 | NMOS proxy |
| 7 | Issuer |
| 8 | Relay: AnywayEngine's StartRelay forwards a stream the engine sees by unicast to a controller (class version 3) |
| 9 | Aggregator |
| 10 | Keeper (reserved) |
| 11 | Second network port, ST 2022-7 |
| 12 | Preamp |
| 13 | Secure transport |
| 14 | Hosted program |
| 15 | RTSP DESCRIBE |
| 16 | Dante device found (set by an engine in DevicesFound, never announced): found only by Dante's DNS-SD (`_netaudio-arc._udp`, `_netaudio-cmc._udp`), browsed and resolved, never controlled; no WebSocket URL; its Address is its bare address `a.b.c.d` (no port); its Device ID is the 8 bytes of its `_netaudio-cmc._udp` TXT `id=` (an EUI-64, the identity of its PTP clock) then 8 zero bytes, or all zero when it announces none |
| 17 | Settable ports: the device's sound card is virtual (programs on the machine play to its inputs and hear its outputs), and the transport object's AddPort and DeletePort set how many outputs and inputs it has, 0 to 64 each (`max_settable_ports`). Clear: its ports are a hardware device's, fixed, and AddPort and DeletePort answer InvalidRequest |
| 18 to 31 | Reserved |

## State bits (`st`)

| Bit | State |
|---|---|
| 0 | Unclaimed |
| 1 | Device lock on |
| 2 | Failsafe or fallback image running |
| 3 | The store fell back to an older copy or to factory settings |
| 4 | New firmware awaiting confirmation |
| 5 | Unofficial firmware running: signed by an owner's key, not the release key (a page shows it) |
| 6 | Owner-install window open: a press on the unit lets an owner's key be enrolled, for 30 s; a factory reset clears an enrolled key |

## Receiver fine states (`fine`) and flags (`flags`)

Fine: 0 disabled, 1 missing, 2 found, 3 receiving, 4 conflict, 5 format
mismatch, 6 no output device, 7 no outputs.

Flags: 1 unit replaced, 2 renamed, 4 clock holdover, 8 clock changed, 16
stream clock, 32 second path not played, 64 name conflict, 128 first path
down, 256 second path down, 512 resyncing.

## Send fine states (`send_fine`) and flags (`send_flags`)

Fine: 0 disabled, 1 sending, 2 opening, 3 needs a wired network, 4 no
network, 5 no PTP clock, 6 no source, 7 source missing, 8 failed, 9
unsupported format, 10 conflict, 11 halted: another origin announces its
name.

Flags: 1 high latency, 2 own clock, 4 packets failing, 8 serving as the
PTP leader, 16 another origin announces its name.

## ErrorHalt codes (`error_halt`)

1 name conflict, 2 a format the device cannot play, 3 a send's format the
device cannot send, 4 a send's address another origin announces, 5 a send
halted because another origin announces its name.

## Device states (`device_state`)

1 needs a wired network, 2 no input device, 3 the store's newest copy did
not read and the older one did, 4 neither copy read: factory settings.
16 to 19 are kept for the sound card.

## Adaptation data

The device core's Adaptation Identifier (AES70-1-2024 7.1) is `Anyway1`
(`adaptation::IDENTIFIER`), answered by the transport object's
GetAdaptationIdentifier (2.7); its number follows the core version.

`anyway-route-stream 1` (a receiver's) and `anyway-route-send 1` (a send's).
`cielo-stream 1` and `cielo-send 1` are read, never written. A controller
never rewrites adaptation data whose first line it does not know.

## Times and sources

A time is an OcaTime followed by a `u8` source (`time_source`): 0 not set,
1 PTP-locked TAI, 2 the system clock.

A Source (`source_kind`, `via`): kind 0 the device, 1 local, 2 anonymous,
3 paired, 4 site member, 5 engine, 6 token, 255 other; the principal's ID
as 16 lower-case hex digits or empty; its name; the way in 0 none, 1 TCP,
2 WebSocket, 3 TLS, 4 WebSocket over TLS, 5 NMOS, 6 local, 7 other; the
peer as text or empty.

GetMyAccess's role (`access_role`): 1 viewer, 2 operator, 3 admin.

## The clock (`clock_known`, `clock_role`)

Known bits: 1 leader identity, 2 leader quality, 4 own identity, 8 own
dataset, 16 offset, 32 jitter, 64 steadiness, 128 timestamping. Role: 0 no
clock, 1 leading, 2 following, 3 alone.

## Latencies (`latency_kind`)

1 a receiver's link offset, 2 a sender's fixed input latency, both in
microseconds.

## Namespaces

- NMOS: a node's ID is the version 5 UUID of the 16 device ID bytes in
  `e25efd54-a575-49eb-bb0c-29a6bf29e2b4`; every other ID derives from the
  node ID.
- Hardware device ID: the version 5 UUID of the EUI-48 in
  `3fad98f0-0ef2-4bad-bc2c-067f3ecc10b1`.
