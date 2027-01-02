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
in `numbers.json` stays `true` while no ID is registered. Class version 3 for AnywayDevice, 8 for
AnywayEngine, 2 for AnywayRoutes (each version adds members; earlier
versions' are unchanged; AnywayEngine's version 7's Dante output blocks replace
members of the Dante lines, which an engine that has blocks answers
NotImplemented).

| Index | Class | Status |
|---|---|---|
| 1 | AnywayRouteSubscriptions | **Withdrawn**, never reused (released under the old placeholder ID `FF FF FF`) |
| 2 | AnywayDevice | Every core device; role `Anyway Device`, object 4097 |
| 3 | AnywayEngine | Only with capability bit 4; role `Anyway Engine`, object 4098 |
| 4 | Reserved | The sound card's own class, if it needs one |
| 5 | Reserved | The hub's aggregate class |
| 6 | AnywaySecurity | Only on a server with secure control (`anyway-control-net`, feature `secure`, where the class is); role `Anyway Security`, object 64000, which is contract: a controller that may read nothing yet has to find it |
| 7 | AnywayRoutes | Only in engines that have it; role `Anyway Routes`, object 64001 (class version 1 was Anyway Route's own, m 3.1 alone) |
| 0xFF00 to 0xFFFE | Testing | AES70-1-2024 6.2.2.5.3 Table 1 |

Roles: `Streams` (the transport object, OcaMediaTransportApplication,
object 4096), `Anyway Device`, `Anyway Engine`, `Control Network` (the standard
OcaControlNetwork, class ID 1.4.1, object 4099), `Anyway Security`,
`Anyway Routes`, `Identify` (a standard OcaIdentificationActuator, object
64002, only where something can show the device; its Label says what). Controllers find objects
by role; object numbers are not contract (`objects`).

Anyway Route adds standard objects of its own beside these, found by role
too. Their numbers and roles are taken, and given to nothing else:

| Object | Role | Class | Holds |
|---|---|---|---|
| 4100 | `Meters` | OcaBlock | The levels, below |
| 4101 | `Version Check` | OcaBooleanActuator | The system's switch "Look for new versions" |
| 4102 | `Newest Version` | OcaStringSensor | What is known of a newer version, a line `key=value` each |
| 4103 | `Dante Devices` | OcaStringSensor | What the Dante devices found say of themselves in their DNS-SD records |
| 4104 | `Networks Order` | OcaStringActuator | What a person orders for joining two networks, as JSON |
| 4105 | `Networks` | OcaStringSensor | What is known of the two networks, as JSON |

What they hold is described in Route's docs/aes70.md.

A device that measures levels (`meters::Meters`) has the block `Meters`
in the root block, and in it the OcaNumericObserverList objects `Input
Levels`, `Output Levels`, `Receive Levels` and `Send Levels`, and the
OcaAudioLevelSensor objects they observe, `Input 1 Peak`, `Input 1 RMS`,
`Send 1 Channel 1 Peak` and so on. Standard classes: no number of ours;
the block's and the lists' roles are in `roles`.

The lists are by position, so these rules hold from the first release that
has them:

- The four lists never change: two values a channel, the peak then the RMS,
  in dBFS, the channels in port order, or in the order of the output
  endpoints and their channels.
- Something new (a loudness, a true peak, another group of channels) is a
  new list under a role of its own, observing sensors of its own. A
  controller that does not know the role never subscribes to it.
- More channels only make a list longer. A controller takes a list that is
  not twice as long as the channels it knows as not measured, and reads the
  ports and endpoints again. A device whose list would pass 65,535 values,
  or what its controllers take, goes on in a second (`Send Levels 2`).
- A controller reads the rate (GetPeriod), and may read which sensor each
  value is of (GetObservedProperties, raised when it changes), in place of
  relying on position.
- A role withdrawn is never used for anything else.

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
| m 3.16 | GetInstance | Read; class version 2. 16 random bytes drawn at each start of the device, the same on every connection until it ends; NotImplemented where there are none. Two addresses that answer one device ID and one instance are one device; one device ID with two instances at once is two. No authentication: another device can say it too |
| p 3.1 | DeviceInfo | Raised on a change of caps, state bits or limits |
| p 3.2 | States | Raised whole |
| p 3.3 | SendStates | Raised whole |
| p 3.4 | DeviceStates | Raised whole |
| p 3.5 | Clock | Raised when more than the measured values change |
| p 3.6 | PowerLossRestore | Raised whole |
| p 3.7 | Instance | Never raised: it changes with the connection's end |
| m 3.17 | GetChecks | Class version 3. Read; at most 64 checks: Kind (`check`, or an alert's number on a device without AnywayEngine), Result (`check_result`), Endpoint (0: the device), Age in seconds, Text, Parts. Nothing is started by asking |
| m 3.18 | GetReport | Class version 3. Operate; the report, blanked, at most 512 KiB, and what its codes stand for, only of what AES70 shows already |
| m 3.19 | GetTextDetails(texts) | Class version 4. Read. What English texts of this device say, by number: for each text, in order, AnywayTextDetails: Parts as in AnywayAlertDetails, none where there is no number ("Texts by number" below). At most 16 texts and 15 KiB an answer: fewer entries than texts, ask the rest again. NotImplemented where the device numbers nothing |
| m 3.20 | GetRefusal | Class version 4. Read. The last command of this session that was refused, AnywayRefusal: ONo, MethodLevel, MethodIndex, Status (an OcaStatus) and Reason: Text (English; empty, the status is all there is) and Parts. All zero where none was |
| p 3.8 | Checks | Raised whole when a result or a text changes, at most once a second; not for an age |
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
| m 3.13 | GetTrustedLeaders | Class version 3. AnywayTrustedLeaders: On, and the grandmasters listed by clock identity (`00-1D-C1-FF-FE-12-34-56`); off with none by default |
| m 3.14 | SetTrustedLeaders(on, leaders) | Administer; class version 3. Follow only the grandmasters listed (the engine's own clock always counts as listed), each once, at most 64, never all ones or all zero; off carries no list. The engine applies it |
| m 3.15 | GetHeldStep | Class version 3. AnywayHeldStep: Held, and By, the step of the grandmaster's time the step guard holds, new minus old, in ns |
| m 3.16 | AcceptHeldStep(by) | Administer; class version 3. Follows the held step, only as GetHeldStep reads it now |
| m 3.17 | GetOutputGroups | Class version 4. At most 64 AnywayOutputGroup: First and Channels (a run of output ports), Kind (0 the card, 1 the output the computer uses, 2 another), Name, Now, State (0 ready, 1 open, 2 not here, 3 could not be opened), Next and NextID (kind 1: the output the computer uses now; empty when none) |
| m 3.18 | MoveSpeakers(id) | Operate; class version 4. The group of kind 1 plays on what the computer uses now, only while it is silent (state 2 or 3) and only where `id` is its NextID |
| m 3.19 | GetDanteLines(start, count) | Class version 5. A page of at most 16 lines. AnywayDanteLines: System, Delay (ms), Chain (the computers that may carry the lines, first to last), MaxLines, Wait (seconds until AddDanteLine will do), Total, Generation, Lines and Text. An AnywayDanteLine: UID, Number, Name, Group, Port, Channels (each its Source, State and Text), Receiver, Paired, ReceiverState, Heard, Changes, State, Flags and Text. NotImplemented on an engine that does not do Dante lines. Replaced in class version 7: NotImplemented on an engine that has Dante output blocks |
| m 3.20 | AddDanteLine(receiver, channels) | Operate; class version 5. 1 to 8 channels; answers the line made. Replaced in class version 7: NotImplemented on an engine that has Dante output blocks |
| m 3.21 | RemoveDanteLine(UID) | Operate; class version 5. Kept in class version 7: removes a block too |
| m 3.22 | SetDanteRoute(UID, channel, source) | Operate; class version 5. The channel of the line from 1; a source that is all empty is silence. The source it has, given again, accepts the device found for it now. Kept in class version 7: a block's channel too |
| m 3.23 | AcceptDanteReceiver(UID, device ID) | Operate; class version 5. Only the device that answers to the receiver's name now, as Heard reads. Replaced in class version 7: NotImplemented on an engine that has Dante output blocks |
| m 3.24 | SetDanteDelay(ms) | Operate; class version 5. 5 or 10. Replaced in class version 7: NotImplemented on an engine that has Dante output blocks |
| m 3.25 | SetDanteChain(device IDs, ranks) | Operate; class version 5. An engine that knows no spares refuses more than one, an ID that is neither its own nor found by it, and its own while another computer sends the lines. Class version 7 adds Ranks, one `dante_rank` for each ID, at most one primary and one secondary (ParameterError; a rank past 2 ParameterOutOfRange); the form without Ranks ranks none, and an engine of lines answers NotImplemented to any rank but none. On an engine of blocks it sets the engines that may send them |
| m 3.26 | GetDanteDocument | Class version 5. The lines as the engines keep them, an OcaLongBlob of at most 512 KiB; empty where there is none yet |
| m 3.27 | PutDanteDocument(document) | Operate; class version 5. Joined with the one here, the newer of each part holding; answers whose holds (`dante_document`). An engine that knows no spares may refuse every document |
| m 3.28 | SetDanteSetUp(UID, set up) | Operate; class version 6. A person's word that the line's receiver is set up in Dante Controller, kept with the line; nobody checks it. Replaced in class version 7: NotImplemented on an engine that has Dante output blocks |
| m 3.29 | GetDanteBlocks(start, count) | Class version 7. A page of at most 8 blocks, in their priority order, top first. AnywayDanteBlocks: System, Chain (AnywayDanteEngine: DeviceID, Name, Kind (`dante_engine_kind`), Rank (`dante_rank`), State (`dante_carrier`), Sends, MaxBlocks, MaxChannels), Wait (seconds until AddDanteBlock will do), Total, Generation, Blocks and Text. An AnywayDanteBlock: UID, Number, Name, Group, Port, Channels (each its Label, Source, State, Text and Late, ms, 0 not measured), Delay (ms), Home, Sender (zeros: none heard), Changes, State (`dante_line`), Flags (`dante_line_flags`) and Text. NotImplemented on an engine that has no blocks |
| m 3.30 | AddDanteBlock(name, channels, home) | Operate; class version 7. A name (not empty, no control characters, at most 255 bytes: ParameterError, ParameterOutOfRange), 1 to 8 channels (which sizes there are is the engine's), a home device ID not zero (ParameterError); answers its UID |
| m 3.31 | RenameDanteBlock(UID, name) | Operate; class version 7. The name as AddDanteBlock's |
| m 3.32 | SetDanteLabel(UID, channel, label) | Operate; class version 7. The channel from 1; the label may be empty, has no comma and no control characters (ParameterError), at most 255 bytes |
| m 3.33 | SetDanteBlockDelay(UID, ms) | Operate; class version 7. 5 or 10 |
| m 3.34 | SetDanteBlockHome(UID, device ID) | Operate; class version 7. Not zero |
| m 3.35 | TakeOverDanteBlocks(device ID) | Operate; class version 7. This engine gives up to that one, now, what it sends that the other would take; given its own ID, it takes over now (Take over now). Not zero |
| m 3.36 | GetDantePresence() | Class version 7. Read. AnywayDantePresence of this engine, what another engine of the chain needs to place blocks (design 7a): DeviceID, Kind (`dante_engine_kind`), Rank (`dante_rank`), MaxBlocks, MaxChannels, Sending (the UIDs of the blocks it sends, at most 16 carried), Fits (AnywayDanteFit: Stream, Fit (`dante_fit`); at most 64 carried, each name cut to 255 bytes), Digest, Changes, Rebalance. NotImplemented on an engine that has no blocks |
| m 3.37 | SetDanteBlockOrder(UIDs, take over) | Operate; class version 7. TakeOver is true when the person confirmed that the dragged block takes over at once (a scoped fresh placement in the same change). The blocks, top first: each UID at most once and not zero (ParameterError), at most 256 (ParameterOutOfRange). A UID the host does not know is the host's to refuse; a block left out keeps its place after those named |
| m 3.38 | RebalanceDanteBlocks() | Operate; class version 7. No parameter. Blocks back to their homes, the rest where they fit best. NotImplemented on an engine that has no blocks |
| m 3.40 | GetAlertDetails(start, count) | Class version 5. Paged, at most 16 and at most 15 KiB: total, generation (0, reserved), AnywayAlertDetails: Sequence, Text, Parts; a part is Message (a number of the engine's) and Details; a detail is Slot, Kind (`detail_kind`), Number, Text. Only the alerts whose sentence has a number. NotImplemented where the engine numbers nothing |
| p 3.1 | StreamsSeen | Raises the generation only |
| p 3.2 | DevicesFound | Raises the generation only |
| p 3.3 | WebURL | Never raised |
| p 3.4 | Alerts | Raised whole |
| p 3.5 | Health | Never raised |
| p 3.6 | AcknowledgedAlerts | Raised whole when it changes |
| p 3.7 | EventsCleared | Raised when it changes |
| p 3.8 | MetricsURL | Never raised |
| p 3.9 | TrustedLeaders | Raised when it changes |
| p 3.10 | HeldStep | Raised when it changes |
| p 3.11 | OutputGroups | Raised whole when it changes |
| p 3.12 | DanteLines | The generation of the lines, raised when anything in them changes: read them again. Replaced in class version 7: never raised by an engine that has blocks |
| p 3.13 | DanteBlocks | Class version 7. The generation of the blocks, raised when anything in them changes but Wait: read them again |
| e 3.1 | EventAdded | One event |

Method 3.39 is set aside for a member being built.

A page carries at most 64 items, one of GetAlertDetails at most 16. The face keeps the acknowledged alerts and
the events' cutoff itself, in memory, for the run: an acknowledgement is
forgotten when its alert ends.

On the transport object (4096), SetPortName (an output's or an input's
name) needs Administer, as an endpoint's label does. So do AddPort and
DeletePort (AES70's own methods 3.1 and 3.2), which a device answers only
with capability bit 17: AddPort adds a port after the last of its direction
(at most `max_settable_ports`, 64, in each), DeletePort removes the last.

Class version 8: m 3.41 GetClocksHeard(start, count), Read, answers the PTP
clocks heard as the other pages: Address, Maker, Answered (else all of it is
from what it announces), PortState (0 not known), StepsRemoved, and the
clock. A read at 0 has the network asked anew, at most every 10 s. 3.29 to
3.39 stay set aside.

## AnywayRoutes members (level 3)

| ID | Member | Need |
|---|---|---|
| m 3.1 | ChangeEndpointChannelMap(endpoint, set, clear) | Operate. Changes the entries it names and leaves the rest of the map as it stands |
| m 3.2 | Take(take) | Operate. Class version 2, as all below. Up to 512 outputs' sources at once, all or none, with what each is expected to play now; per output a result (`take_result`) and by what its source was found (`source_match`). The same number again gives the same answer. No lines: the engine's own of the set named |
| m 3.3 | GetSets() | Read. The list's number, and each set without its lines, marks of deleted ones (`set_flags`) included |
| m 3.4 | GetSet(ID) | Read. ParameterOutOfRange: not here |
| m 3.5 | PutSet(set) | Operate; Administer when it is or was protected. InvalidRequest: changed on another screen. Deleting is a set with flag 2 and no lines |
| m 3.6 | GetPlace() | Administer. Device ID, number, version, patch and labels as text |
| m 3.7 | TakePlace(place, known) | Administer. OK is "I am looking"; what comes of it is a device state. `known`: the highest number of the place read anywhere |
| m 3.8 | GetPlaceState() | Read. Device ID, number, whether it plays (`place_state`), where the other one is: with GetInstance, the proof of who answers |
| m 3.9 | SetPlacePlays(plays) | Administer. "Play here", or "Silence this one" |
| p 3.1 | Sets | The list's number: read the list again |

A place is a device ID with a number, which counts how often it was taken.
The number decides only between engines that do not play yet: an engine that
plays never falls silent by itself.

A line of a set is a kind (`set_line`) and that kind's bytes, each number a
Uint16: 1 is output, send (its place in the set's sends, from 0; 65535
nothing) and channel; 2, in a set for Undo, the same and then the send and
channel that must still play there. A kind not known is kept as it is and
left out of a recall. The limits are in `limits`.

## AnywaySecurity members (level 3)

Class version 1. The blobs are the messages of the crate `anyway-trust`.
Needs marked "owner" are met only by an approved admin or the device's own
machine, in the open mode too. Who did something comes with its kind
(`LockedByKind`, `AddedByKind`): 0 nobody or unknown, 1 the device's own
machine, 2 an approved controller, 3 anyone else.

| ID | Member | Need |
|---|---|---|
| m 3.1 | GetSecurityInfo | Read. Mode (0 open, 1 secure, 2 secure-strict), fingerprint, secure port (0 none), locked, by whom, the kind of who, whether an admin is approved |
| m 3.2 | RequestPairing(hello) | Read, over the secure transport only |
| m 3.3 | RevealPairing(reveal) | Read, over the secure transport only |
| m 3.4 | GetPairingDecision | Read, over the secure transport only |
| m 3.5 | GetRequests | Administer, owner |
| m 3.6 | ApprovePairing(code, role) | Administer, owner. Role 1 viewer, 2 operator, 3 admin |
| m 3.7 | DenyPairing(ID) | Administer, owner |
| m 3.8 | GetPeers | Administer, owner |
| m 3.9 | RemovePeer(fingerprint) | Administer, owner |
| m 3.10 | SetPeerRole(fingerprint, role) | Administer, owner |
| m 3.11 | SetDeviceLock(on) | Administer, owner |
| m 3.12 | BreakLock(object) | Administer, owner |
| m 3.13 | FollowKeyChange(key changes) | Read, over the secure transport only |
| m 3.14 | GetKeyChanges | Read |
| p 3.1 | SecurityInfo | Raised when it changes |
| p 3.2 | RequestsWaiting | Raised when it changes; no getter |

## TXT keys

After `txtvers=1`, `protovers=3` (and `path=` when not `/`), in this order:
`anyway=1` (the version of the keys and of the device core), `aid=` (32
lower-case hex digits), `caps=` and `st=` (lower-case hex, no leading
zeros), `fw=` (`major.minor.build`, at most 23 characters), and `place=`
(decimal, the number of the computer's place) when it is not 0. Keys at most 9
characters. A reader ignores unknown keys and bits.

Anyway Route announces two keys more, both passed from engine to engine:
`look=` (the switch `Version Check`: `1,3,1` is on, changed three times, the
highest count holds, and this engine asks) and `newest=` (the last answer:
`0.1.0-beta.6,20820,<device ID>`, the version, the day since 1970-01-01 and
who asked).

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
| 8 | Relay |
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
mismatch, 6 no output device, 7 no outputs, 8 held: on, and not run, since
the device's limit is reached.

Flags: 1 unit replaced, 2 renamed, 4 clock holdover, 8 clock changed, 16
stream clock, 32 second path not played, 64 name conflict, 128 first path
down, 256 second path down, 512 resyncing, 1024 channels missing: the send
lost channels this subscription uses, and the others play on.

## Send fine states (`send_fine`) and flags (`send_flags`)

Fine: 0 disabled, 1 sending, 2 opening, 3 needs a wired network, 4 no
network, 5 no PTP clock, 6 no source, 7 source missing, 8 failed, 9
unsupported format, 10 conflict, 11 halted: another origin announces its
name, 12 held: on, and not sent, since the device's limit is reached.

Flags: 1 high latency, 2 own clock, 4 packets failing, 8 serving as the
PTP leader, 16 another origin announces its name.

## ErrorHalt codes (`error_halt`)

1 name conflict, 2 a format the device cannot play, 3 a send's format the
device cannot send, 4 a send's address another origin announces, 5 a send
halted because another origin announces its name, 6 a receiver or a send
that is on and held over the device's limit.

## Device states (`device_state`)

1 needs a wired network, 2 no input device, 3 the store's newest copy did
not read and the older one did, 4 neither copy read: factory settings.
5 looks for the computer whose place it is to take, 6 that one still
answers and nothing was changed, 7 another has this one's place and it is
silent. 16 to 19 are kept for the sound card.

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

## Dante lines (AnywayEngine)

A line's state (`dante_line`): 0 unknown (this engine does not carry the
lines), 1 sending, 2 no PTP clock, 3 taken: another device sent to its
address first, and it waits, 4 failed, 5 not our turn: another engine of
the chain sends it, and this one stands by, 6 not sent for another reason
(Text). None says that the receiver plays: that is never known.

Its flags (`dante_line_flags`): 1 intruder: another device sends to its
address too, 2 name taken: another system announces a line of this name, 4
two versions: it was changed on two computers that were apart, and one
version waits until a person routes the line again, 8 set up (class version
6): a person said that its receiver is set up in Dante Controller, or the line
is in use; nobody checked it, and it does not say that the receiver plays, 16
away from home (class version 7): a block sent by an engine that is not its
home.

A channel (`dante_source`): 0 unknown, 1 none chosen, 2 sent: its source
arrives and is sent on, 3 silent: the source is missing, or not known to be
the one chosen, 4 other clock: the source follows another PTP leader, 5 no
clock: the source is not timed by PTP, 6 another: what sends in the source's
place is another device than the one chosen, 7 may be another: it is sent on,
and may be another device than the one chosen. In all but 2 and 7 the channel
is silent. At 6 and 7, SetDanteRoute with the source the channel has accepts
the device.

The receiver (`dante_receiver`): 0 unknown, 1 here, 2 renamed, 3 other unit:
another device answers to its name (Heard), 4 by name only: no device ID is
heard, 5 gone.

A computer of the chain (`dante_carrier`): 0 unknown, 1 sends, 2 ready, 3 not
here.

An engine of the chain of the blocks (class version 7): what it is
(`dante_engine_kind`): 0 unknown, 1 node (an engine on a Pi or a small
device), 2 conductor (an engine on a PC); its rank (`dante_rank`): 0 none, 1
primary, 2 secondary. The primary takes over first.

How a stream fits an engine's clock (`dante_fit`, class version 7): 0 unknown,
1 within 5 ms, 2 within 10 ms, 3 too late (later than 10 ms).

PutDanteDocument's answer (`dante_document`): 1 the document given holds, 2
the one that was here, 3 one made of both.

## Alerts and checks (`alert`, `check`, `check_result`, `check_max_age`)

A check is one thing looked at, with its result; an alert is a check that
went wrong. One register of numbers for all products: 1 to 127 are Route's
alerts, 128 to 255 Clock's, from 256 checks that are no alerts. Taken here
for Route: 51 two devices of one name, 52 the device that another stands in
for is back, 53 another computer has this one's place, 54 no cable to the
joined network, 55 another clock leads in the joined network, 56 the joined
network does not follow this one's time.

| Kind | What was looked at | Result good for |
|---|---|---|
| 256 | Multicast arrives | 60 s |
| 257 | A switch asks for listeners (a querier) | 300 s |
| 258 | The cable: wired, its speed, its energy saving | 60 s |
| 259 | The clock | 10 s |
| 260 | The sound runs | 10 s |
| 261 | The files can be saved | 1 h |
| 262 | Devices find each other | 60 s |
| 263 | The message address answers | 24 h |

Results: 0 not checked, 1 good, 2 warn, 3 fail. Above 3, older than that,
or a kind a device does not send: not checked.

## Latencies (`latency_kind`)

1 a receiver's link offset, 2 a sender's fixed input latency, both in
microseconds. A receiver is listed only when its delay was chosen: 0 is
automatic, 1,000 to 250,000 chosen (`limits`).

## Details of a sentence (`detail_kind`)

What a detail of a part is, in GetAlertDetails, GetTextDetails, GetRefusal
and GetChecks. A reader that meets another kind shows
the whole alert in the engine's English.

| Kind | Holds | In | Shown |
|---|---|---|---|
| 1 name | A name a person gave | Text | As it is, isolated from the text around it |
| 2 literal | A clock identity, an address, an option | Text | As it is, always from left to right |
| 3 count | A whole number | Number | The person's digits |
| 4 duration | Nanoseconds, not rounded | Number | In the unit the sentence is written in, rounded to the nearest; at an exact half the last digit may differ from the English. |
| 5 decimal | A plain number, in thousandths | Number | With the person's decimal sign |

The field not named is 0 or empty. Slot counts the places of the message
from 0; the same slot several times is a list, in order. A text travels as
it is: a screen cleans it, isolates it and never sets it as HTML (README,
"An alert in another language").

## Texts by number

Every sentence the device writes for a person is in English where it always
was, and has a message number with typed details beside it:

| Text | Its numbers |
|---|---|
| An alert | AnywayEngine GetAlertDetails (m 3.40) |
| A check | Its own Parts (AnywayDevice GetChecks, m 3.17) |
| A refused command | AnywayDevice GetRefusal (m 3.20) |
| A history line, an event, a device state, the Text of a Dante output block, of its channel and of the chain | AnywayDevice GetTextDetails (m 3.19): asked with the text as it was read |

A text is its own key: no entry or event has a field more, so every reader
of before reads on as it did. The same text has the same parts as long as
the device runs. A text it no longer keeps (the history's oldest lines go)
has none, and the English is shown.

The message numbers are the product's own: Anyway Route's are in its
words/sent.txt. What a number means, the order of its details, their kind,
unit and sign, and which one is a list never change once released.

After a refused command, GetRefusal is sent on the same connection and is
believed only when ONo and method are the command's own.

## Namespaces

- NMOS: a node's ID is the version 5 UUID of the 16 device ID bytes in
  `e25efd54-a575-49eb-bb0c-29a6bf29e2b4`; every other ID derives from the
  node ID.
- Hardware device ID: the version 5 UUID of the EUI-48 in
  `3fad98f0-0ef2-4bad-bc2c-067f3ecc10b1`.
