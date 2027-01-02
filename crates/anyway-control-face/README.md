# anyway-control-face

The AES70 face of the Anyway device core: the objects every Anyway device
serves, the register of their numbers, and the `Host` trait a device
implements over its own settings. `no_std` with `alloc`.

A device builds its `anyway_control_device::Device` (with the managers and
agents of its kind), implements `Host` and calls `build`. The face then
serves:

| Object | Role | Class | What it carries |
|---|---|---|---|
| 4096 | `Streams` | OcaMediaTransportApplication | Receivers as input endpoints, sends as output endpoints, ports, per-endpoint counter sets |
| 4097 | `Anyway Device` | AnywayDevice (class index 2) | Fine states, send states, device states, clock and its settings, the history ring, the session's access, latencies, power-loss restore, restart, factory reset, and which running device answers (the instance) |
| 4098 | `Anyway Engine` | AnywayEngine (class index 3, feature `engine`) | Streams seen and devices found (paged), the page's URL, alerts and what they say as numbers and details, health, clock history, events (paged) |
| 4099 | `Control Network` | OcaControlNetwork (class ID 1.4.1, deprecated in AES70-2-2024) | The OCP.1 control protocol, the service name, and the control port with its system interfaces as the host says them; read-only |

A device that measures levels adds `meters::Meters`: the block `Meters`,
the standard's sensors per channel and an observer list per group. It is
not part of `build`: a device without it says nothing of levels.

Every edit is one `Change`. The face checks its input, then that the
session's role meets `Change::need()`, then asks `Host::authorize`; only
then does `Host::apply` see it, and the host saves it before it answers.
The face holds the host in a `HostCell` (`MutexCell` with feature `std`,
a critical-section cell on a microcontroller) and never calls the device
while inside it. `announce` raises what the host's notices say changed.

The register is `src/numbers.rs`, described in `NUMBERS.md`, with
`numbers.json` generated from it (pages and tools read the JSON). A test
keeps the JSON equal to the constants; regenerate it with
`ANYWAY_WRITE_NUMBERS=1 cargo test -p anyway-control-face --test numbers`.

`testing::VirtualHost` is an in-memory host shaped like a small device: a
store of two copies with a checksum and a schema version (the newest valid
copy wins, then the other, then factory settings), lazy gain saves, a +48 V
latch kept across a software restart and cleared by a power loss, and a
factory reset that keeps the device ID. `testing::VirtualFirmware` is its
two firmware slots (trial, confirm, revert). The face's tests run against
them, and the crate builds for `thumbv7em-none-eabihf`.

## An alert in another language

An alert's Text is the engine's English, always whole. A screen that
writes the sentence itself reads GetAlertDetails (AnywayEngine, class
version 5) beside it:

1. Read GetAlertDetails again, all its pages, whenever the Alerts property
   is raised. It has no property of its own, and Generation is always 0.
   The next page starts at Start plus the entries received, which may be
   fewer than Count. Ask for the next page only when the last one has
   arrived: an answer takes up to 15 KiB, and a small device queues no
   more than four of them for a session.
2. Use an entry only for the alert whose Sequence **and** Text are both the
   same. The two lists are read at different moments.
3. No entry, or an entry with a message number, a slot or a kind the screen
   does not know: show the **whole** alert in the engine's English, never
   half a sentence. The same for an engine that refuses the method
   (NotImplemented where nothing is numbered; an engine of an earlier class
   version answers BadMethod, or PermissionDenied to a session without
   Administer).
4. Acknowledge as before, with the engine's own English:
   AcknowledgeAlert(Sequence, Text).
5. Names travel as they are, and anybody on the network can choose one.
   Before a person sees a detail's Text, replace its control characters and
   its direction controls (U+202A to U+202E, U+2066 to U+2069), then
   isolate it. Set it as text, never as HTML.

What the message numbers mean is the engine's to say. Of one number,
neither the meaning nor the details ever change. The kinds of detail are in
`NUMBERS.md` (`detail_kind`).

## Features

- `std`: `MutexCell`, and `std::error::Error` for the error types.
- `engine`: the AnywayEngine class and the `EngineFacts` trait.

## Rust version

Rust 1.95, the workspace's `rust-version` (every Anyway repository uses
the same one). `scripts/msrv.sh` checks the crate on 1.95.0.

## AES70-2018 objects left out

AES70-1-2018 clause 7.3.1 asks a device for at least one OcaControlNetwork
and, if it streams, OcaMediaTransportNetwork objects; AES70-2-2018 B.3.5
(Table B.5) lists them as required. AES70-2-2024 Annex B no longer
requires the control network object, and the class is deprecated there.
The face serves one OcaControlNetwork, which costs little and lets a
2018-era controller or the OCA compliance tool find it. It leaves out:

OcaNetwork and OcaStreamNetwork: AES70-2-2018 B.3.5 deprecates them (the
connection management versions 1 and 2) and says not to specify them in
new designs.

OcaMediaTransportNetwork: the streams are shown through the standard
OcaMediaTransportApplication (the `Streams` object), the class of
AES70-2-2024, so no second object describes the same streams.

## Provisional rules

- every number, role string, TXT key and format in the register (numbers.rs, NUMBERS.md, numbers.json) is Provisional until 1.0; after it a number is only added, never reused or redefined
- the class IDs are OcaAgent's (1.2), then 65535, then the reserved byte 0 with the first organisation ID byte, then the other two packed into one field, then the class index; the organisation ID is 00 00 00, undefined authority (AES70-1-2024 6.2.2.5.4), until an IEEE Company ID is registered
- AnywayDevice and AnywayEngine start at class version 1, their members at level 3; AnywayRouteSubscriptions (index 1) is withdrawn and its number never reused
- a time on the wire is an OcaTime followed by a u8 source: 0 not set, 1 PTP-locked TAI, 2 the system clock
- a history line and an event carry their source: kind (0 the device, 1 local, 2 anonymous, 3 paired, 4 site member, 5 engine, 6 token, 255 other), the principal's ID as its first 8 bytes in 16 lower-case hex digits or empty, its name, the way in (0 none, 1 TCP, 2 WebSocket, 3 TLS, 4 WebSocket over TLS, 5 NMOS, 6 local, 7 other) and the peer as text or empty
- who made a change and from where is for a session that may at least operate the device: GetHistory gives a session below Operator each line's source with the principal's ID, its name and the peer empty (the kind and the way in stay), and the HistoryAdded event, which goes to every subscriber alike, always carries the source so; a controller that may see them reads the line again by GetHistory
- the face checks a change's input, then that the session's role meets the change's Need, then the host's authorize hook, before the host applies it; a counter reset (Need Administer) is checked the same way but kept by the face, never applied by the host
- GetHistory answers at most count lines older than before (all when before is left out), newest first, as many as fit in 16 KiB encoded
- SetClockSettings takes a domain from 0 to 127; a larger one is ParameterOutOfRange
- Restart and FactoryReset answer Locked while the device lock (state bit 1) is on; FactoryReset answers ParameterError unless its device ID is the device's own
- SetLinkOffset and SetPowerLossRestore answer ParameterOutOfRange for an endpoint that is not a receiver or an object that is not a phantom switch
- DeviceInfo is raised when the capability bits, the state bits or the limits change, never for uptime or time; Clock when the host says more than its measured values changed; the lists whole, when they differ from what was last raised
- a page of AnywayEngine carries at most 64 items; GetAlerts at most 64; GetClockHistory at most 300 points; StreamsSeen, DevicesFound, DanteLines and DanteBlocks raise only their generation, and a page of the Dante lines or blocks carries at most 16; WebURL and Health are never raised
- the device state codes 3 (the store's newest copy did not read, the older one did) and 4 (neither read: factory settings) are the face's own
- state bit 5 says firmware signed by an owner's key (not the release key) is running, and bit 6 that a press on the unit has opened the owner-install window, for 30 s; a factory reset clears an enrolled owner key; both are carried in st= and GetDeviceInfo
- an endpoint's counter set ID is its endpoint ID as four big-endian bytes; its counters have IDs 1 to 4; a reset's offset is dropped when the counters are of another open of the send, and for one counter when it reads below its offset
- a receiver's description is at most 4096 bytes, and a stream wider than the device's channels per received stream is refused; GetMaxChannelsPerEndpoint answers that number
- the transport object, the AnywayDevice object and the AnywayEngine object are placed at 4096, 4097 and 4098 when those numbers are free, else at the next free ones; controllers find them by role
- the control network object (role Control Network, an OcaControlNetwork, class ID 1.4.1, class version 1) is in the root block at 4099 when free, else at the next free number; it is there for AES70-1-2018 7.3.1 and the 2018 compliance tool, deprecated in AES70-2-2024; it is read-only: GetControlProtocol answers OCP.1, GetServiceID the DNS-SD service name the host says it announces (ControlNetworkFacts::service_name, so a conflict rename is followed), else the instance name of the device name (control characters as spaces, invisible ends trimmed, cut to 63 bytes, "AES70 device" when nothing shows; AES70-3-2018 5.2.2), GetSystemInterfaces the host's control_network() interfaces, GetLabel its role and GetOwner and GetPath as the other objects do; SetLabel, SetServiceID, SetSystemInterfaces, GetState, GetErrorCode and Control answer NotImplemented; it raises nothing, so a change of interface shows at the next read; each interface is sent as the 2018 OcaNetworkSystemInterfaceDescriptor structure, two OcaBlobs one after the other with no length of their own (the AES70-3-2018 5.6.4.1 parameters, then the 5.6.2 address of the interface and the control port), the layout the OCA Micro source marshals and unmarshals; the model types the descriptor as one blob, so the face writes this one answer itself; the parameters are the CM3 form of 5.6.4.1, not the older one OCA Micro writes, unverified against a controller
- the device manager, the subscription manager and the root block are not lockable unless the face is built with FaceOptions::lock_everything (off by default), so that no session can lock the whole device, reads included, against every other controller: a departure the host declares from AES70-1-2024 clause 26 rule 10 (a lock on the device manager locks the device) and AES70-2-2024 B.3.1 (only a read-only object is not lockable), kept until a device can tell who may lock; with the option on every object is lockable and the device manager's lock locks the whole device
- a lock covers the object locked, and so what that object repeats of another: the device object's history, states and sends repeat the transport object's endpoints, so a LockNoReadWrite on the transport object alone leaves them readable and notified there; to keep the endpoints from the other controllers the holder locks both objects (or, with lock_everything, the device manager)
- the device manager's operational state is Updating with no details while the host says a firmware update is under way, else NormalOperation with no details when there is no device state, else Fault with the codes as big-endian 16-bit numbers, in code order; it is set only when it differs from what the manager holds
- the adaptation data formats anyway-route-stream 1 and anyway-route-send 1 are the face's own, not AES70's AES67 adaptation; text whose first line is another is refused and never stored
- the endpoint of a redundant set's second path names that path, not the receiver: ApplyEndpointCommand on it is OK when it asks for the state the receiver is in and InvalidRequest otherwise, SetEndpointUserLabel, SetEndpointChannelMap and SetEndpointAdaptationData on it are InvalidRequest, and the receiver is never changed through it; DeleteEndpoint removes that path alone
- text a controller gives that is kept and written into adaptation data (a stream's name, a unit's identity from the adaptation data or IDExternal, an endpoint's label, a send's name) is refused with a control character in it (ParameterError) or past MAX_TEXT_LEN bytes (ParameterOutOfRange), in AddEndpoint, SetEndpointUserLabel and SetEndpointAdaptationData; adaptation data is written with any control character in a name, identity or address as U+FFFD, so what is served always parses
- AnywayEngine is class version 8 (3.41 has a rule of its own): version 1's members unchanged; version 2 added AcknowledgeAlert, GetAcknowledgedAlerts, ClearEvents, GetEventsCleared and GetMetricsURL (methods 3.8 to 3.12) and AcknowledgedAlerts, EventsCleared and MetricsURL (properties 3.6 to 3.8); version 3 adds GetTrustedLeaders, SetTrustedLeaders, GetHeldStep and AcceptHeldStep (methods 3.13 to 3.16) and TrustedLeaders and HeldStep (properties 3.9 and 3.10); version 4 adds GetOutputGroups and MoveSpeakers (methods 3.17 and 3.18) and OutputGroups (property 3.11); version 5 adds the Dante lines (methods 3.19 to 3.27, property 3.12) and GetAlertDetails (method 3.40); version 6 adds SetDanteSetUp (method 3.28) and the flag 8 of a Dante line; version 7 adds the Dante output blocks (methods 3.29 to 3.38, property 3.13, flag 16 of a block, a rank for each engine of SetDanteChain), which replace GetDanteLines, AddDanteLine, AcceptDanteReceiver, SetDanteDelay, SetDanteSetUp and DanteLines on an engine that has blocks
- the instance, AnywayDevice's class version 2 (method 3.16, property 3.7): GetInstance answers 16 random bytes the host drew when it started (Host::instance), the same on every connection until it ends, never raised; NotImplemented where the host gives none, or 16 zeros; a device of class version 1 has no such method (BadMethod, or PermissionDenied to a session without Administer): a controller takes any refusal as no instance said; one device ID and one instance are one running device, one device ID and two instances at once are two devices (made from one image, say), and an instance that changed is a restart or another device; it is no authentication: a device can say the instance it read from another
- AcknowledgeAlert and ClearEvents are Operate and go through the host's authorize hook, and the face keeps what they set itself, in memory, never applied by the host: an alert is acknowledged only as its text reads now (another text, or an alert not standing, is ParameterOutOfRange), stops being acknowledged when its text changes and is forgotten when it ends; ClearEvents keeps the newest event's sequence number and time as the cutoff (all zero until the first), and the event log is never touched; AcknowledgedAlerts and EventsCleared are raised when they change, MetricsURL never
- the AnywayEngine PTP guards, class version 3 (methods 3.13 to 3.16, properties 3.9 and 3.10), are the engine's, both off by default: SetTrustedLeaders(On, Leaders) and AcceptHeldStep(By) are Administer and go through the host (Change::SetTrustedLeaders, Change::AcceptStep); a leader is a clock identity as eight hex bytes joined by '-', either case, passed to the host in upper case, never all ones (IEEE 1588-2019 7.5.2.2.3: every instance) or all zero; each is kept once, the first in order; malformed text, or off with a list, is ParameterError; on, at most 64 after that (more is ParameterOutOfRange; an empty list on lets only the engine's own clock lead); AcceptHeldStep takes only the step held now, as GetHeldStep reads (another, or none held, is ParameterOutOfRange); TrustedLeaders and HeldStep are raised when they change, after an edit or when the host pushes Notice::ClockGuards
- the groups of outputs, AnywayEngine's class version 4 (methods 3.17 and 3.18, property 3.11): GetOutputGroups answers at most 64 runs of output ports, each of one sound device of the engine's computer, by the number of the first and how many, with its kind (0 the engine's card, 1 the output the computer uses, 2 another), its name, the device it is now where that can change, and its state (0 ready, 1 open, 2 not here, 3 could not be opened: in 2 and 3 what is routed to it is silent and played nowhere else); none where the host says none; OutputGroups is raised whole when it changes, after the host pushes Notice::Ports; names are cut to MAX_TEXT_LEN bytes; the group of kind 1 also says the output the computer uses now, by name and by the engine's ID (Next, NextID; both empty where there is none, or for an ID past MAX_TEXT_LEN); MoveSpeakers(ID) is Operate, goes through the host (Change::MoveSpeakers), and has the group of kind 1 play there: InvalidRequest unless that group is in state 2 or 3, so that working speakers are never moved, and ParameterOutOfRange unless ID is NextID as it reads now, so that nobody moves them to an output they did not read
- the Dante output blocks, AnywayEngine's class version 7 (methods 3.29 to 3.38, property 3.13): a block is one stream of a fixed address, session and size that a Dante receiver subscribes to as one device, with a name, a label per channel, a delay of 5 or 10 ms and a home engine that sends it while it is heard; an engine that has blocks answers NotImplemented to GetDanteLines, AddDanteLine, AcceptDanteReceiver, SetDanteDelay and SetDanteSetUp and never raises DanteLines, and RemoveDanteLine, SetDanteRoute, SetDanteChain, GetDanteDocument and PutDanteDocument work on its blocks; an engine without blocks answers NotImplemented to each new member; GetDanteBlocks(Start, Count) answers a page of at most 8 with the engines of the chain, and DanteBlocks raises only its generation, as DanteLines does; every change is Operate and goes through the host; a block's name is not empty and has no control characters (ParameterError), a label may be empty and has no comma and no control characters (ParameterError), both at most 255 bytes (ParameterOutOfRange); AddDanteBlock takes 1 to 8 channels (which sizes there are is the engine's) and a home that is not zero (ParameterError), and answers its UID; a block or a channel that is not there is ParameterOutOfRange; SetDanteChain's Ranks gives each engine a rank (0 none, 1 primary, 2 secondary), at most one primary and one secondary, and its form without Ranks ranks none; TakeOverDanteBlocks(DeviceID) gives up to that engine now what this one sends that it would take, or, given this engine's own ID, takes over now; GetDantePresence (a read; NotImplemented where the engine has none to tell) answers what another engine of the chain needs to place blocks, at most 16 sending and 64 fits; SetDanteBlockOrder(UIDs, TakeOver) sets the blocks' priority, top first, each UID once and not zero (ParameterError), at most 256 (ParameterOutOfRange); RebalanceDanteBlocks takes no parameter; blocks are told in their priority order
- the Dante lines, AnywayEngine's class version 5 (methods 3.19 to 3.27, property 3.12): a line is a stream whose address and session never change, for one Dante receiver that a person subscribes to it in Dante Controller; no state says that the receiver plays or is connected, as that is never known; an engine that does not do them answers NotImplemented to each; GetDanteLines(Start, Count) answers a page of the system's lines with their states, at most 16 at once, with how many there are, and DanteLines raises only its generation, one more whenever anything in them changes, after the host pushes Notice::DanteLines, but not as Wait runs down, which a controller counts itself; it begins at 1 again when the engine starts, so a controller that has connected again reads the lines anew; every change is Operate and goes through the host; a receiver is named by its device ID (all zero, or an empty name, is ParameterError), and a line has 1 to 8 channels; a line or a channel that is not there is ParameterOutOfRange; SetDanteRoute with a source of nothing but zeros and empty text is silence, a channel counts from 1, and the source a channel has already, given again, accepts the device found for it now, which is what the channel states another (6: silent) and may be another (7: sent on) wait for; AcceptDanteReceiver takes only the device that answers to the receiver's name now, as Heard reads (InvalidRequest when none does, ParameterOutOfRange for another); SetDanteDelay takes 5 or 10 ms; SetDanteSetUp(UID, SetUp), of class version 6 (method 3.28), keeps with the line a person's word that its receiver is set up in Dante Controller, which nobody checks, and the line's flag 8 says it to every controller (an engine may say it as well of a line that is in use); SetDanteChain takes 1 to 16 device IDs, none of them zero or twice (ParameterError), and an engine that knows no spares refuses more than one, or an ID that is neither its own nor found by it (ParameterOutOfRange), and its own while another computer is heard sending the lines (InvalidRequest); a change that what is there stands against (a line for a receiver that has one, a document of another system) is InvalidRequest, and AddDanteLine is ProcessingFailed for as many seconds as Wait reads, while the engine looks for other systems' lines; GetDanteDocument and PutDanteDocument carry the lines as the engines keep them, at most 512 KiB, in a form of theirs that begins with its version: the face reads nothing in it; an engine that knows no spares may refuse every document (InvalidRequest), and PutDanteDocument answers whose holds now (1 the one given, 2 the one that was here, 3 one made of both)
- GetAlertDetails, AnywayEngine's class version 5 (method 3.40), is Read and answers what the standing alerts say as numbers and details, beside the English text that GetAlerts goes on giving: for each alert its Sequence, its Text and at least one part, a message number of the engine's and its details (Slot, Kind, Number, Text), the first part's sentence with the alert's headline in it; an alert whose sentence has no number yet is absent; Total counts what there is to read, Generation is 0 (reserved); at most 16 entries an answer, which ends before the entry that would take it past 15 KiB; an entry past 4 KiB encoded, with more than 16 parts, or with a part of more than 12 details is left out, never cut; NotImplemented where the engine numbers nothing (EngineFacts::alert_details); names and other texts travel as they are, not cleaned
- SetLabel on the transport object, AnywayDevice and AnywayEngine is Administer, as every Label is, at most MAX_TEXT_LEN bytes, empty allowed; the host keeps it (Change::SetObjectLabel, read back by Host::object_label), and an object without one answers its role
- the device manager's DeviceRole (3.6) is the host's: SetDeviceRole is Administer, at most MAX_TEXT_LEN bytes, empty clears it, and goes through the host (Change::SetDeviceRole, read back by Host::device_role, which a host keeps within MAX_TEXT_LEN or it is not served); the face serves the host's role from build, writes and raises nothing for it, and raises PropertyChanged to subscribers when it is set to another value; a host that does not handle Change::SetDeviceRole answers SetDeviceRole as its apply refuses it
- SetPortName on the transport object is Administer, as an endpoint's label is; a port the device does not have is ParameterOutOfRange; the ports are raised whole when a name changes
- AddPort and DeletePort on the transport object are Administer; they answer InvalidRequest unless the device has capability bit 17 (settable ports, a virtual sound card); AddPort adds after the last port of its direction and answers its ID, BufferOverflow past 64 in a direction; DeletePort removes only the last port of its direction (another is InvalidRequest, one the device does not have ParameterOutOfRange); the ports are raised whole after either
- AddEndpoint for a send, on a host that takes a send's address or only a unicast one, may name a unicast address as its group (anyway-route-send 1's group line; not 0.0.0.0/8 or 240.0.0.0/4): only the session's own peer address (IPv4, or IPv4-mapped IPv6), unless the session may administer the device, else PermissionDenied, as for Lightweight notifications; and only from a session that has set a keep-alive of at most 10 s, else ParameterError; the keep-alive is checked when the send is asked for and a session may change it afterwards, so the host ends such a send when its session's keep-alive (Device::keep_alive_ms) is no longer at most 10 s or the session is gone; a host that takes only a unicast address is given nothing else of the text, and text that asks for no unicast address is not refused
- the level meters (face::meters) are OcaAudioLevelSensor objects in a block of role Meters, two a channel (law Peak and law RMS), and four OcaNumericObserverList objects there (Input Levels, Output Levels, Receive Levels, Send Levels) that observe their readings: each list holds the peak then the RMS of each channel in order, tells one Observation every 100 ms whatever the channel count, and has no threshold and no setter; a channel that is not measured has reading state Unknown and reads NaN, on its sensors and in the list, never a low reading; the sensors and lists are read-only and not lockable (AES70-2-2024 B.3.1); Underrange is below -144 dBFS, Overrange on a peak sensor full scale reached; RMS is over the period, unweighted, a full-scale sine reading -3.01; a device measures only while a session is subscribed to a list or a sensor and notifications are on, or one was read in the last 5 s, and every value is unknown when that ends; all the sensors together raise at most about 100 readings a second to a controller that subscribes to each
- AnywayRoutes (class index 7, role Anyway Routes, object 64001, not contract) is class version 2: version 1 was ChangeEndpointChannelMap alone (method 3.1), Anyway Route's own; version 2 adds Take, GetSets, GetSet, PutSet, GetPlace, TakePlace, GetPlaceState and SetPlacePlays (methods 3.2 to 3.9) and Sets (property 3.1, the first output of GetSets); the face adds the object only for a host with Host::routes, and each part a host does not do is NotImplemented, asked before the input is read; Take, a set, a place and a report begin with their format, 1, and another is ParameterOutOfRange before the rest is read; a set may have changed on another screen: PutSet is InvalidRequest unless the edit held is among its Earlier, and OK, changing nothing, for the edit held; a protected set, held or given, needs Administer; a set for Undo is an engine's own (ParameterError); SetPlacePlays is a person's word, and nothing in the face silences an engine
- AnywayDevice's class version 3 adds GetChecks (method 3.17, property 3.8) and GetReport (method 3.18, Operate), NotImplemented where the host gives none; a check's result 0 is not checked, so that a field nobody filled in never reads as good; Checks is raised when a result or a text changes, not for an age; checks and alerts share one register of numbers (alert, check), and a kind's result older than check_max_age is read as not checked
- AnywayDevice's class version 4 adds GetTextDetails (method 3.19) and GetRefusal (method 3.20), both Read: GetTextDetails(Texts) answers, for each English text of this device given to it as the device gave it (a history line, an event's, a device state's, a Dante output block's, channel's or chain's, a check's), in their order, its parts as AnywayAlertDetails has them, none where the device has no number for it, and nothing that the asker did not send is in the answer but the numbers; at most 16 texts and 15 KiB an answer, so an answer with fewer entries than texts ends where it was full and the rest is asked again; an entry past 4 KiB encoded, with more than 16 parts, or with a part of more than 12 details has no parts, never cut ones; NotImplemented where the device numbers nothing (Host::text_details); GetRefusal answers the last command of the asking session that was refused, whatever refused it: its object, method and status, and the host's reason in English with its parts (Host::refusal), empty where the status is all there is, all zero where none was refused
- AnywayEngine's class version 8 adds GetClocksHeard (method 3.41), a page as the others; the generation is the host's and nothing is raised
- SetEndpointAdaptationData on a send is its address (anyway-route-send 1 with the send's own name and a multicast group, a port or both; a session is refused) for a host with Host::moves_sends, else ParameterError; a send's channel map may leave out a channel before the last for a host with Host::takes_send_gaps: its source is 0, it is silent, and the others keep their numbers; it is not in the map that is served
- Identify is a standard OcaIdentificationActuator in the root block (role Identify, object 64002, not contract), only for a host with Host::identifies, whose Label says what shows the device; the device's own code ends it after 10 s
- TXT place= is the number of the computer's place, decimal, after fw=, absent when it is 0; one that is no decimal number reads as 0 and the other keys stand

## Licence

AGPL-3.0-or-later. Copyright (C) 2026 Chase Fiore.
