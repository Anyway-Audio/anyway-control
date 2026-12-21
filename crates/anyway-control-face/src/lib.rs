// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AES70 face of the Anyway device core.
//!
//! A device that sends or receives synchronous audio implements [`Host`]
//! over its own settings and state and calls [`build`] on its
//! `anyway_control_device::Device`; the face then serves the objects every
//! Anyway device has: the transport object (`Streams`, the standard
//! OcaMediaTransportApplication), the AnywayDevice object, and on an
//! engine (feature `engine`) the AnywayEngine object. The face checks
//! every edit and asks the host's hook before the host sees it as one
//! [`Change`]; the host applies and saves it. [`numbers`] is the register
//! of every number a controller sees.
//!
//! `no_std` with `alloc`; every list is bounded by the device's limits or
//! the face's own caps. [`testing::VirtualHost`] is an in-memory host with
//! a store, a phantom latch and a power loss, the host the face's rules
//! are tested against.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod adaptation;
pub mod change;
pub mod device;
#[cfg(feature = "engine")]
pub mod engine;
pub mod face;
pub mod history;
pub mod host;
pub mod id;
pub mod model;
pub mod numbers;
pub mod testing;
pub mod transport;
pub mod wire;

pub use change::{Change, ChangeSource};
pub use device::{AnywayDevice, ANYWAY_DEVICE};
#[cfg(feature = "engine")]
pub use engine::{AnywayEngine, EngineFacts, Page, ANYWAY_ENGINE};
pub use face::{announce, build, operational_state, Face, FaceOptions};
pub use history::{History, HistoryLine, Source};
#[cfg(feature = "std")]
pub use host::MutexCell;
pub use host::{Host, HostCell};
pub use model::*;
pub use transport::Transport;

/// The rules of this crate that neither AES70 nor the device crate
/// settles, one entry per rule; do not present them as settled. The README
/// lists the same entries.
pub const PROVISIONAL: &[&str] = &[
    "every number, role string, TXT key and format in the register (numbers.rs, NUMBERS.md, numbers.json) is Provisional until 1.0; after it a number is only added, never reused or redefined",
    "the class IDs are OcaAgent's (1.2), then 65535, then the reserved byte 0 with the first organisation ID byte, then the other two packed into one field, then the class index; the organisation ID is 00 00 00, undefined authority (AES70-1-2024 6.2.2.5.4), until an IEEE Company ID is registered",
    "AnywayDevice and AnywayEngine start at class version 1, their members at level 3; AnywayRouteSubscriptions (index 1) is withdrawn and its number never reused",
    "a time on the wire is an OcaTime followed by a u8 source: 0 not set, 1 PTP-locked TAI, 2 the system clock",
    "a history line and an event carry their source: kind (0 the device, 1 local, 2 anonymous, 3 paired, 4 site member, 5 engine, 6 token, 255 other), the principal's ID as its first 8 bytes in 16 lower-case hex digits or empty, its name, the way in (0 none, 1 TCP, 2 WebSocket, 3 TLS, 4 WebSocket over TLS, 5 NMOS, 6 local, 7 other) and the peer as text or empty",
    "the face checks a change's input, then that the session's role meets the change's Need, then the host's authorize hook, before the host applies it; a counter reset (Need Administer) is checked the same way but kept by the face, never applied by the host",
    "GetHistory answers at most count lines older than before (all when before is left out), newest first, as many as fit in 16 KiB encoded",
    "SetClockSettings takes a domain from 0 to 127; a larger one is ParameterOutOfRange",
    "Restart and FactoryReset answer Locked while the device lock (state bit 1) is on; FactoryReset answers ParameterError unless its device ID is the device's own",
    "SetLinkOffset and SetPowerLossRestore answer ParameterOutOfRange for an endpoint that is not a receiver or an object that is not a phantom switch",
    "DeviceInfo is raised when the capability bits, the state bits or the limits change, never for uptime or time; Clock when the host says more than its measured values changed; the lists whole, when they differ from what was last raised",
    "a page of AnywayEngine carries at most 64 items; GetAlerts at most 64; GetClockHistory at most 300 points; StreamsSeen and DevicesFound raise only their generation; WebURL and Health are never raised",
    "the device state codes 3 (the store's newest copy did not read, the older one did) and 4 (neither read: factory settings) are the face's own",
    "state bit 5 says firmware signed by an owner's key (not the release key) is running, and bit 6 that a press on the unit has opened the owner-install window, for 30 s; a factory reset clears an enrolled owner key; both are carried in st= and GetDeviceInfo",
    "an endpoint's counter set ID is its endpoint ID as four big-endian bytes; its counters have IDs 1 to 4; a reset's offset is dropped when the counters are of another open of the send, and for one counter when it reads below its offset",
    "a receiver's description is at most 4096 bytes, and a stream wider than the device's channels per received stream is refused; GetMaxChannelsPerEndpoint answers that number",
    "the transport object, the AnywayDevice object and the AnywayEngine object are placed at 4096, 4097 and 4098 when those numbers are free, else at the next free ones; controllers find them by role",
    "the device manager, the subscription manager and the root block are not lockable unless the face is built with lock_everything",
    "the device manager's operational state is Updating with no details while the host says a firmware update is under way, else NormalOperation with no details when there is no device state, else Fault with the codes as big-endian 16-bit numbers, in code order; it is set only when it differs from what the manager holds",
    "the adaptation data formats anyway-route-stream 1 and anyway-route-send 1 are the face's own, not AES70's AES67 adaptation; text whose first line is another is refused and never stored",
    "AnywayEngine's class version 2 kept version 1's members and added AcknowledgeAlert, GetAcknowledgedAlerts, ClearEvents, GetEventsCleared and GetMetricsURL (methods 3.8 to 3.12) and AcknowledgedAlerts, EventsCleared and MetricsURL (properties 3.6 to 3.8) added; AnywayDevice stays at version 1",
    "AcknowledgeAlert and ClearEvents are Operate and go through the host's authorize hook, and the face keeps what they set itself, in memory, never applied by the host: an alert is acknowledged only as its text reads now (another text, or an alert not standing, is ParameterOutOfRange), stops being acknowledged when its text changes and is forgotten when it ends; ClearEvents keeps the newest event's sequence number and time as the cutoff (all zero until the first), and the event log is never touched; AcknowledgedAlerts and EventsCleared are raised when they change, MetricsURL never",
    "AnywayEngine is class version 3: the members of versions 1 and 2 unchanged, with StartRelay, RenewRelay, StopRelay and GetRelays (methods 3.13 to 3.16) and Relays (property 3.9) added; capability bit 8 says the engine relays",
    "StartRelay, RenewRelay and StopRelay are Operate and go through the host's authorize hook; a session that may not administer the device may aim a relay only at its own address (an empty address is its own; an IPv4 address in IPv6 form is the IPv4 one; its own IPv6 address keeps its scope) and renew or stop only one aimed there, else PermissionDenied; a port below 1024, a multicast, broadcast or unspecified address are ParameterOutOfRange, an address that does not parse BadFormat, an empty address from a session with no address ParameterError, a stream or relay the host does not have ParameterOutOfRange, a relay past the host's caps BufferOverflow; Relays raises only the relays' generation",
    "SetLabel on the transport object, AnywayDevice and AnywayEngine is Administer, as every Label is, at most MAX_TEXT_LEN bytes, empty allowed; the host keeps it (Change::SetObjectLabel, read back by Host::object_label), and an object without one answers its role",
    "SetPortName on the transport object is Administer, as an endpoint's label is; a port the device does not have is ParameterOutOfRange; the ports are raised whole when a name changes",
    "AddPort and DeletePort on the transport object are Administer; they answer InvalidRequest unless the device has capability bit 17 (settable ports, a virtual sound card); AddPort adds after the last port of its direction and answers its ID, BufferOverflow past 64 in a direction; DeletePort removes only the last port of its direction (another is InvalidRequest, one the device does not have ParameterOutOfRange); the ports are raised whole after either",
];
