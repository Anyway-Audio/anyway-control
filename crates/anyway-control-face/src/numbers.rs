// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The register: every number, string and key of the Anyway device core
//! that a controller sees, one constant each. `NUMBERS.md` says what each
//! means and keeps the register's rule (a number is taken by adding its row
//! in the same change; a released number is never reused; a withdrawn row
//! stays); `numbers.json` is [`numbers_json`]'s output, checked in, and a
//! test keeps it equal to these constants. Every value is Provisional until
//! 1.0; after it the register only grows.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::model::{EventId, MethodId, PropertyId};

/// The organisation ID in the class IDs: `00 00 00`, the value
/// AES70-1-2024 6.2.2.5.4 defines as undefined authority. No IEEE Company
/// ID is registered yet; when one is, it replaces this in one release.
/// Until 0.1.0-beta.3 this was the placeholder `FF FF FF`.
pub const ORGANISATION_ID: [u8; 3] = [0x00, 0x00, 0x00];

/// The version of the device core contract, in GetDeviceInfo and TXT
/// `anyway=`.
pub const CORE_VERSION: u16 = 1;

/// The class version of AnywayDevice (and AnywayEngine's first).
pub const CLASS_VERSION: u16 = 1;

/// The class version of AnywayDevice: 2 adds the instance of the running
/// device (method 3.16, property 3.7); 3 adds the checks (method 3.17,
/// property 3.8) and the report (method 3.18); 4 adds what its texts say by
/// number (method 3.19) and why it refused (method 3.20). Earlier versions'
/// members are unchanged.
pub const DEVICE_CLASS_VERSION: u16 = 4;

/// The class version of AnywayRoutes: 1 is ChangeEndpointChannelMap alone
/// (method 3.1); 2 adds the Take, the sets (methods 3.2 to 3.5, property
/// 3.1) and the place (methods 3.6 to 3.9).
pub const ROUTES_CLASS_VERSION: u16 = 2;

/// The class version of AnywayEngine: 2 adds the acknowledged alerts,
/// the events' cutoff and the metrics URL (members 3.8 to 3.12,
/// properties 3.6 to 3.8); 3 adds the PTP guards, the trusted-leader list
/// and the held step (methods 3.13 to 3.16, properties 3.9 and 3.10); 4
/// adds the groups of outputs (methods 3.17 and 3.18, property 3.11); 5
/// adds the Dante lines (methods 3.19 to 3.27, property 3.12) and the
/// alerts' details (method 3.40); 6 adds the word that a Dante line's
/// receiver is set up (method 3.28, a flag of the line); 7 adds the Dante
/// output blocks (methods 3.29 to 3.38, property 3.13, a rank for each
/// engine of SetDanteChain), which replace the lines' own members
/// (methods 3.19, 3.20, 3.23, 3.24 and 3.28, property 3.12): an engine that
/// has blocks answers NotImplemented to those.
/// 8 adds the PTP clocks heard (method 3.41).
/// Earlier versions' members are unchanged.
pub const ENGINE_CLASS_VERSION: u16 = 8;

/// Class indices, the last field of an Anyway class ID.
pub mod class_index {
    /// AnywayRouteSubscriptions: withdrawn, never reused (released under
    /// the old placeholder organisation ID `FF FF FF`).
    pub const ROUTE_SUBSCRIPTIONS_WITHDRAWN: u16 = 1;
    /// AnywayDevice.
    pub const DEVICE: u16 = 2;
    /// AnywayEngine.
    pub const ENGINE: u16 = 3;
    /// Reserved for the sound card's own class, if it needs one.
    pub const RESERVED_CARD: u16 = 4;
    /// Reserved for the hub's aggregate class.
    pub const RESERVED_HUB: u16 = 5;
    /// AnywaySecurity: who is approved, pairing and the device lock. The
    /// class is in `anyway-control-net` (feature `secure`).
    pub const SECURITY: u16 = 6;
    /// AnywayRoutes: routes changed by what is to be different, the sets
    /// of routes and the place of a computer.
    pub const ROUTES: u16 = 7;
    /// The first index kept for testing (AES70-1-2024 6.2.2.5.3 Table 1).
    pub const TESTING_FIRST: u16 = 0xFF00;
    /// The last index kept for testing.
    pub const TESTING_LAST: u16 = 0xFFFE;
}

/// OcaAgent's class ID.
pub const OCA_AGENT_CLASS_ID: [u16; 2] = [1, 2];

/// The class ID of the Anyway class of index `index`: OcaAgent's two
/// fields, the sentinel 65535, then the organisation ID as the reserved
/// byte 0 with its first byte, and its last two bytes, then the index (the
/// layout of the model's OcaClassAuthorityID).
pub const fn class_id(index: u16) -> [u16; 6] {
    // OcaAgent's class ID (1.2), written out: reading the model's static in
    // a const fn needs Rust 1.83, and the crate's is 1.82. A test checks
    // it against the model.
    let agent = OCA_AGENT_CLASS_ID;
    let org = ORGANISATION_ID;
    [
        agent[0],
        agent[1],
        0xFFFF,
        org[0] as u16,
        ((org[1] as u16) << 8) | org[2] as u16,
        index,
    ]
}

/// Role strings: controllers find the objects by them.
pub mod roles {
    /// The transport object (OcaMediaTransportApplication).
    pub const STREAMS: &str = "Streams";
    /// The AnywayDevice object.
    pub const DEVICE: &str = "Anyway Device";
    /// The AnywayEngine object.
    pub const ENGINE: &str = "Anyway Engine";
    /// The AnywayRoutes object.
    pub const ROUTES: &str = "Anyway Routes";
    /// The OcaIdentificationActuator object.
    pub const IDENTIFY: &str = "Identify";
    /// The OcaControlNetwork object (AES70-1-2018 7.3.1 requires one).
    pub const CONTROL_NETWORK: &str = "Control Network";
    /// The AnywaySecurity object.
    pub const SECURITY: &str = "Anyway Security";
    /// The block of a device's level meters (`meters::Meters`), and in it
    /// the four observer lists.
    pub const METERS: &str = "Meters";
    /// The card's inputs, by input port.
    pub const INPUT_LEVELS: &str = "Input Levels";
    /// The card's outputs, by output port.
    pub const OUTPUT_LEVELS: &str = "Output Levels";
    /// What is received for each output port, before the card.
    pub const RECEIVE_LEVELS: &str = "Receive Levels";
    /// What is sent, by output endpoint and channel.
    pub const SEND_LEVELS: &str = "Send Levels";
}

/// The object numbers a new device gives the face's objects. Controllers
/// find them by role; these are not contract.
pub mod objects {
    /// The transport object.
    pub const STREAMS: u32 = 4096;
    /// The AnywayDevice object.
    pub const DEVICE: u32 = 4097;
    /// The AnywayEngine object.
    pub const ENGINE: u32 = 4098;
    /// The OcaControlNetwork object.
    pub const CONTROL_NETWORK: u32 = 4099;
    /// The AnywaySecurity object. Contract, unlike the others: a controller
    /// that may read nothing yet has to find it.
    pub const SECURITY: u32 = 64_000;
    /// The AnywayRoutes object.
    pub const ROUTES: u32 = 64_001;
    /// The OcaIdentificationActuator object.
    pub const IDENTIFY: u32 = 64_002;
}

const fn m(index: u16) -> MethodId {
    MethodId { level: 3, index }
}

const fn p(index: u16) -> PropertyId {
    PropertyId { level: 3, index }
}

const fn e(index: u16) -> EventId {
    EventId { level: 3, index }
}

/// AnywayDevice's members.
pub mod device {
    use super::{e, m, p};
    use anyway_control_device::model::{EventId, MethodId, PropertyId};

    pub const GET_DEVICE_INFO: MethodId = m(1);
    pub const GET_STATES: MethodId = m(2);
    pub const GET_SEND_STATES: MethodId = m(3);
    pub const GET_DEVICE_STATES: MethodId = m(4);
    pub const REPICK_SEND_GROUP: MethodId = m(5);
    pub const GET_CLOCK: MethodId = m(6);
    pub const SET_CLOCK_SETTINGS: MethodId = m(7);
    pub const GET_HISTORY: MethodId = m(8);
    pub const GET_MY_ACCESS: MethodId = m(9);
    pub const GET_LATENCIES: MethodId = m(10);
    pub const SET_LINK_OFFSET: MethodId = m(11);
    pub const GET_POWER_LOSS_RESTORE: MethodId = m(12);
    pub const SET_POWER_LOSS_RESTORE: MethodId = m(13);
    pub const RESTART: MethodId = m(14);
    pub const FACTORY_RESET: MethodId = m(15);
    /// Class version 2.
    pub const GET_INSTANCE: MethodId = m(16);
    /// Class version 3.
    pub const GET_CHECKS: MethodId = m(17);
    pub const GET_REPORT: MethodId = m(18);
    /// Class version 4.
    pub const GET_TEXT_DETAILS: MethodId = m(19);
    pub const GET_REFUSAL: MethodId = m(20);

    pub const PROP_DEVICE_INFO: PropertyId = p(1);
    pub const PROP_STATES: PropertyId = p(2);
    pub const PROP_SEND_STATES: PropertyId = p(3);
    pub const PROP_DEVICE_STATES: PropertyId = p(4);
    pub const PROP_CLOCK: PropertyId = p(5);
    pub const PROP_POWER_LOSS_RESTORE: PropertyId = p(6);
    /// Class version 2.
    pub const PROP_INSTANCE: PropertyId = p(7);
    /// Class version 3.
    pub const PROP_CHECKS: PropertyId = p(8);

    pub const EVENT_HISTORY_ADDED: EventId = e(1);
}

/// AnywayEngine's members.
pub mod engine {
    use super::{e, m, p};
    use anyway_control_device::model::{EventId, MethodId, PropertyId};

    pub const GET_STREAMS_SEEN: MethodId = m(1);
    pub const GET_DEVICES_FOUND: MethodId = m(2);
    pub const GET_WEB_URL: MethodId = m(3);
    pub const GET_ALERTS: MethodId = m(4);
    pub const GET_HEALTH: MethodId = m(5);
    pub const GET_CLOCK_HISTORY: MethodId = m(6);
    pub const GET_EVENTS: MethodId = m(7);
    /// Class version 2.
    pub const ACKNOWLEDGE_ALERT: MethodId = m(8);
    pub const GET_ACKNOWLEDGED_ALERTS: MethodId = m(9);
    pub const CLEAR_EVENTS: MethodId = m(10);
    pub const GET_EVENTS_CLEARED: MethodId = m(11);
    pub const GET_METRICS_URL: MethodId = m(12);
    /// Class version 3.
    pub const GET_TRUSTED_LEADERS: MethodId = m(13);
    pub const SET_TRUSTED_LEADERS: MethodId = m(14);
    pub const GET_HELD_STEP: MethodId = m(15);
    pub const ACCEPT_HELD_STEP: MethodId = m(16);
    /// Class version 4.
    pub const GET_OUTPUT_GROUPS: MethodId = m(17);
    pub const MOVE_SPEAKERS: MethodId = m(18);
    /// Class version 5; replaced in class version 7 (the blocks).
    pub const GET_DANTE_LINES: MethodId = m(19);
    /// Replaced in class version 7.
    pub const ADD_DANTE_LINE: MethodId = m(20);
    /// Class version 5, kept for blocks.
    pub const REMOVE_DANTE_LINE: MethodId = m(21);
    pub const SET_DANTE_ROUTE: MethodId = m(22);
    /// Class version 5; replaced in class version 7.
    pub const ACCEPT_DANTE_RECEIVER: MethodId = m(23);
    pub const SET_DANTE_DELAY: MethodId = m(24);
    /// Class version 5, kept for blocks.
    pub const SET_DANTE_CHAIN: MethodId = m(25);
    pub const GET_DANTE_DOCUMENT: MethodId = m(26);
    pub const PUT_DANTE_DOCUMENT: MethodId = m(27);
    /// Class version 6; replaced in class version 7.
    pub const SET_DANTE_SET_UP: MethodId = m(28);
    /// Class version 7: the Dante output blocks.
    pub const GET_DANTE_BLOCKS: MethodId = m(29);
    pub const ADD_DANTE_BLOCK: MethodId = m(30);
    pub const RENAME_DANTE_BLOCK: MethodId = m(31);
    pub const SET_DANTE_LABEL: MethodId = m(32);
    pub const SET_DANTE_BLOCK_DELAY: MethodId = m(33);
    pub const SET_DANTE_BLOCK_HOME: MethodId = m(34);
    pub const TAKE_OVER_DANTE_BLOCKS: MethodId = m(35);
    /// Class version 7: what another engine needs to place blocks, the
    /// order of the blocks, and Rebalance.
    pub const GET_DANTE_PRESENCE: MethodId = m(36);
    pub const SET_DANTE_BLOCK_ORDER: MethodId = m(37);
    pub const REBALANCE_DANTE_BLOCKS: MethodId = m(38);
    // 3.39 is set aside for a member being built.
    /// Class version 5.
    pub const GET_ALERT_DETAILS: MethodId = m(40);
    /// Class version 8.
    pub const GET_CLOCKS_HEARD: MethodId = m(41);

    pub const PROP_STREAMS_SEEN: PropertyId = p(1);
    pub const PROP_DEVICES_FOUND: PropertyId = p(2);
    pub const PROP_WEB_URL: PropertyId = p(3);
    pub const PROP_ALERTS: PropertyId = p(4);
    pub const PROP_HEALTH: PropertyId = p(5);
    /// Class version 2.
    pub const PROP_ACKNOWLEDGED_ALERTS: PropertyId = p(6);
    pub const PROP_EVENTS_CLEARED: PropertyId = p(7);
    pub const PROP_METRICS_URL: PropertyId = p(8);
    /// Class version 3.
    pub const PROP_TRUSTED_LEADERS: PropertyId = p(9);
    pub const PROP_HELD_STEP: PropertyId = p(10);
    /// Class version 4.
    pub const PROP_OUTPUT_GROUPS: PropertyId = p(11);
    /// Class version 5; replaced in class version 7.
    pub const PROP_DANTE_LINES: PropertyId = p(12);
    /// Class version 7.
    pub const PROP_DANTE_BLOCKS: PropertyId = p(13);

    pub const EVENT_EVENT_ADDED: EventId = e(1);
}

/// AnywayRoutes' members.
pub mod routes {
    use super::{m, p};
    use anyway_control_device::model::{MethodId, PropertyId};

    pub const CHANGE_ENDPOINT_CHANNEL_MAP: MethodId = m(1);
    /// Class version 2.
    pub const TAKE: MethodId = m(2);
    pub const GET_SETS: MethodId = m(3);
    pub const GET_SET: MethodId = m(4);
    pub const PUT_SET: MethodId = m(5);
    pub const GET_PLACE: MethodId = m(6);
    pub const TAKE_PLACE: MethodId = m(7);
    pub const GET_PLACE_STATE: MethodId = m(8);
    pub const SET_PLACE_PLAYS: MethodId = m(9);

    /// Class version 2.
    pub const PROP_SETS: PropertyId = p(1);
}

/// The Anyway TXT keys, after `txtvers` and `protovers` (and `path`), in
/// this order.
pub mod txt {
    pub const ANYWAY: &str = "anyway";
    pub const AID: &str = "aid";
    pub const CAPS: &str = "caps";
    pub const ST: &str = "st";
    pub const FW: &str = "fw";
    /// The number of the computer's place, decimal; absent when it is 0.
    pub const PLACE: &str = "place";
    /// The longest `fw=` value.
    pub const FW_MAX_LEN: usize = 23;
    /// The longest key.
    pub const KEY_MAX_LEN: usize = 9;
}

/// Capability bits (`caps=`), by bit number. 18 to 31 are reserved.
pub mod caps {
    pub const SENDS: u32 = 0;
    pub const RECEIVES: u32 = 1;
    pub const FOLLOWS_BY_NAME: u32 = 2;
    pub const PAGE_HOST: u32 = 3;
    pub const ENGINE_FACTS: u32 = 4;
    pub const NMOS_NODE: u32 = 5;
    pub const NMOS_PROXY: u32 = 6;
    pub const ISSUER: u32 = 7;
    pub const RELAY: u32 = 8;
    pub const AGGREGATOR: u32 = 9;
    pub const KEEPER: u32 = 10;
    pub const SECOND_PORT: u32 = 11;
    pub const PREAMP: u32 = 12;
    pub const SECURE_TRANSPORT: u32 = 13;
    pub const HOSTED: u32 = 14;
    pub const RTSP: u32 = 15;
    /// Set by an engine, never announced: a DevicesFound entry for a Dante
    /// device found only by Dante's own DNS-SD (`_netaudio-arc._udp`,
    /// `_netaudio-cmc._udp`), browsed and resolved, never controlled. It
    /// has no AES70: its WebSocket URL is empty and its Address is its bare
    /// address (`a.b.c.d`, no port). Its Device ID is the 8 bytes of its
    /// cmc TXT `id=` (an EUI-64, its PTP clock's identity), then 8 zero
    /// bytes; all zero when it announces none.
    pub const DANTE_FOUND: u32 = 16;
    /// Settable ports: the device's sound card is virtual (programs on
    /// the machine play to its inputs and hear its outputs), so the
    /// transport object's AddPort and DeletePort set how many outputs and
    /// inputs it has, each 0 to [`MAX_SETTABLE_PORTS`](super::MAX_SETTABLE_PORTS).
    /// Clear: the ports are a hardware device's, fixed, and AddPort and
    /// DeletePort answer InvalidRequest.
    pub const SETTABLE_PORTS: u32 = 17;
}

/// The most ports a device with settable ports (capability bit 17) has in
/// each direction.
pub const MAX_SETTABLE_PORTS: u16 = 64;

/// State bits (`st=` and GetDeviceInfo), by bit number.
pub mod st {
    pub const UNCLAIMED: u32 = 0;
    pub const LOCKED: u32 = 1;
    pub const FAILSAFE: u32 = 2;
    pub const STORE_FELL_BACK: u32 = 3;
    pub const FIRMWARE_TRIAL: u32 = 4;
    /// Firmware signed by an owner's key, not the release key, is running.
    pub const UNOFFICIAL_FIRMWARE: u32 = 5;
    /// The owner-install window is open: a press on the unit lets an
    /// owner's key be enrolled.
    pub const OWNER_INSTALL_OPEN: u32 = 6;
}

/// A receiver's fine state, in GetStates.
pub mod fine {
    pub const DISABLED: u8 = 0;
    pub const MISSING: u8 = 1;
    pub const FOUND: u8 = 2;
    pub const RECEIVING: u8 = 3;
    pub const CONFLICT: u8 = 4;
    pub const FORMAT_MISMATCH: u8 = 5;
    pub const NO_OUTPUT_DEVICE: u8 = 6;
    pub const NO_OUTPUTS: u8 = 7;
    /// On, and not run: the device's limit is reached.
    pub const HELD: u8 = 8;
}

/// A receiver's flag bits, in GetStates.
pub mod flags {
    pub const UNIT_REPLACED: u16 = 1;
    pub const RENAMED: u16 = 2;
    pub const CLOCK_HOLDOVER: u16 = 4;
    pub const CLOCK_CHANGED: u16 = 8;
    pub const STREAM_CLOCK: u16 = 16;
    pub const SECOND_PATH_NOT_PLAYED: u16 = 32;
    pub const NAME_CONFLICT: u16 = 64;
    pub const FIRST_PATH_DOWN: u16 = 128;
    pub const SECOND_PATH_DOWN: u16 = 256;
    pub const RESYNCING: u16 = 512;
    /// The subscription receives not all the channels it uses: the send
    /// lost channels this subscription uses, and the others play on.
    pub const CHANNELS_MISSING: u16 = 1024;
}

/// A send's fine state, in GetSendStates.
pub mod send_fine {
    pub const DISABLED: u8 = 0;
    pub const SENDING: u8 = 1;
    pub const OPENING: u8 = 2;
    pub const NEEDS_WIRED: u8 = 3;
    pub const NO_NETWORK: u8 = 4;
    pub const NO_CLOCK: u8 = 5;
    pub const NO_SOURCE: u8 = 6;
    pub const SOURCE_MISSING: u8 = 7;
    pub const FAILED: u8 = 8;
    pub const UNSUPPORTED: u8 = 9;
    pub const CONFLICT: u8 = 10;
    pub const NAME_CONFLICT: u8 = 11;
    /// On, and not sent: the device's limit is reached.
    pub const HELD: u8 = 12;
}

/// A send's flag bits, in GetSendStates.
pub mod send_flags {
    pub const HIGH_LATENCY: u16 = 1;
    pub const OWN_CLOCK: u16 = 2;
    pub const PACKETS_FAILING: u16 = 4;
    pub const SERVING_CLOCK: u16 = 8;
    pub const NAME_TAKEN: u16 = 16;
}

/// ErrorHalt's error codes in an endpoint's status.
pub mod error_halt {
    pub const NAME_CONFLICT: u16 = 1;
    pub const FORMAT: u16 = 2;
    pub const SEND_FORMAT: u16 = 3;
    pub const SEND_CONFLICT: u16 = 4;
    pub const SEND_NAME: u16 = 5;
    /// A receiver or a send that is on and held over the device's limit.
    pub const HELD: u16 = 6;
}

/// Device state codes, in GetDeviceStates and the device manager's
/// operational state.
pub mod device_state {
    pub const NEEDS_WIRED_NETWORK: u16 = 1;
    pub const NO_INPUT_DEVICE: u16 = 2;
    /// The store's newest copy did not read; the older one did.
    pub const STORE_OLDER_COPY: u16 = 3;
    /// Neither copy of the store read: factory settings.
    pub const STORE_FACTORY: u16 = 4;
    /// It is to take the place of another computer and looks for that one.
    pub const PLACE_LOOKING: u16 = 5;
    /// The other computer still answers: nothing was changed.
    pub const PLACE_OTHER_ANSWERS: u16 = 6;
    /// Another computer has this one's place: this one is silent.
    pub const PLACE_TAKEN: u16 = 7;
    /// The first code kept for the sound card.
    pub const CARD_FIRST: u16 = 16;
    /// The last code kept for the sound card.
    pub const CARD_LAST: u16 = 19;
}

/// The first lines of an endpoint's adaptation data, and the device
/// core's Adaptation Identifier.
pub mod adaptation {
    /// The Adaptation Identifier of the Anyway device core (AES70-1-2024
    /// 7.1: an adaptation is named by a concise string, and those starting
    /// "oca" in any case are reserved), answered by the transport object's
    /// GetAdaptationIdentifier (OcaNetworkApplication 2.7). The number is
    /// the core contract's version, [`super::CORE_VERSION`].
    pub const IDENTIFIER: &str = "Anyway1";
    /// A receiver's (input endpoint's).
    pub const STREAM: &str = "anyway-route-stream 1";
    /// A send's (output endpoint's).
    pub const SEND: &str = "anyway-route-send 1";
    /// A receiver's under the old name: read, never written.
    pub const LEGACY_STREAM: &str = "cielo-stream 1";
    /// A send's under the old name: read, never written.
    pub const LEGACY_SEND: &str = "cielo-send 1";
}

/// The namespace of a node's NMOS IDs, derived from the device ID.
pub const NMOS_NAMESPACE: &str = "e25efd54-a575-49eb-bb0c-29a6bf29e2b4";

/// The namespace of a hardware device's ID, derived from its EUI-48.
pub const HARDWARE_AID_NAMESPACE: &str = "3fad98f0-0ef2-4bad-bc2c-067f3ecc10b1";

/// The source of a time, after its OcaTime.
pub mod time_source {
    pub const NOT_SET: u8 = 0;
    pub const PTP_TAI: u8 = 1;
    pub const SYSTEM: u8 = 2;
}

/// A history line's or event's source: the kind of who made it.
pub mod source_kind {
    pub const DEVICE: u8 = 0;
    pub const LOCAL: u8 = 1;
    pub const ANONYMOUS: u8 = 2;
    pub const PAIRED: u8 = 3;
    pub const SITE_MEMBER: u8 = 4;
    pub const ENGINE: u8 = 5;
    pub const TOKEN: u8 = 6;
    pub const OTHER: u8 = 255;
}

/// A source's way in.
pub mod via {
    pub const NONE: u8 = 0;
    pub const TCP: u8 = 1;
    pub const WEBSOCKET: u8 = 2;
    pub const TLS: u8 = 3;
    pub const WEBSOCKET_TLS: u8 = 4;
    pub const NMOS: u8 = 5;
    pub const LOCAL: u8 = 6;
    pub const OTHER: u8 = 7;
}

/// The role in GetMyAccess.
pub mod access_role {
    pub const VIEWER: u8 = 1;
    pub const OPERATOR: u8 = 2;
    pub const ADMIN: u8 = 3;
}

/// The Known bits of GetClock.
pub mod clock_known {
    pub const LEADER_IDENTITY: u16 = 1;
    pub const LEADER_QUALITY: u16 = 2;
    pub const OWN_IDENTITY: u16 = 4;
    pub const OWN_DATASET: u16 = 8;
    pub const OFFSET: u16 = 16;
    pub const JITTER: u16 = 32;
    pub const STEADINESS: u16 = 64;
    pub const TIMESTAMPING: u16 = 128;
}

/// The clock's role in GetClock.
pub mod clock_role {
    pub const NONE: u8 = 0;
    pub const LEADING: u8 = 1;
    pub const FOLLOWING: u8 = 2;
    pub const ALONE: u8 = 3;
}

/// The kind of an entry of GetLatencies.
pub mod latency_kind {
    /// A receiver's link offset.
    pub const LINK_OFFSET: u8 = 1;
    /// A sender's fixed input latency.
    pub const INPUT: u8 = 2;
}

/// A Dante line's state in GetDanteLines. No state says that the receiver
/// plays: that is never known.
pub mod dante_line {
    /// This engine does not carry the lines and does not know.
    pub const UNKNOWN: u8 = 0;
    pub const SENDING: u8 = 1;
    /// It waits for the PTP clock.
    pub const NO_CLOCK: u8 = 2;
    /// Another device sent to the line's address first: it waits.
    pub const TAKEN: u8 = 3;
    pub const FAILED: u8 = 4;
    /// Another engine of the chain sends it, and this one stands by.
    pub const NOT_OUR_TURN: u8 = 5;
    /// It is not sent for another reason, which the entry's Text says.
    pub const NOT_SENT: u8 = 6;
}

/// A Dante line's flags in GetDanteLines.
pub mod dante_line_flags {
    /// Another device sends to the line's address too.
    pub const INTRUDER: u16 = 1;
    /// Another system announces a line of this name.
    pub const NAME_TAKEN: u16 = 2;
    /// It was changed on two computers that were apart: one version holds,
    /// and the other waits until a person routes the line again.
    pub const TWO_VERSIONS: u16 = 4;
    /// A person said that its receiver is set up in Dante Controller, or
    /// it is in use (class version 6). Nobody checked it, and it does not
    /// say that the receiver plays.
    pub const SET_UP: u16 = 8;
    /// A block sent by an engine that is not its home (class version 7).
    pub const AWAY_FROM_HOME: u16 = 16;
}

/// The state of a Dante line's channel in GetDanteLines.
pub mod dante_source {
    pub const UNKNOWN: u8 = 0;
    /// No source chosen: silence.
    pub const NONE: u8 = 1;
    /// Its source arrives and is sent on.
    pub const SENT: u8 = 2;
    /// Silence: the source is missing, or is not known to be the one
    /// chosen. The entry's Text says which.
    pub const SILENT: u8 = 3;
    /// Silence: the source follows another PTP leader.
    pub const OTHER_CLOCK: u8 = 4;
    /// Silence: the source is not timed by PTP.
    pub const NO_CLOCK: u8 = 5;
    /// Silence: what sends in the source's place is another device than
    /// the one chosen, as far as can be told. SetDanteRoute with the
    /// source the channel has accepts it.
    pub const ANOTHER: u8 = 6;
    /// Sent on, and it may be another device than the one chosen (the
    /// entry's Text says why). The same call accepts it.
    pub const MAY_BE_ANOTHER: u8 = 7;
}

/// What is seen of a Dante line's receiver on the network.
pub mod dante_receiver {
    pub const UNKNOWN: u8 = 0;
    pub const HERE: u8 = 1;
    /// The same device under another name.
    pub const RENAMED: u8 = 2;
    /// Another device under its name (Heard).
    pub const OTHER_UNIT: u8 = 3;
    /// A device of its name that announces no device ID.
    pub const BY_NAME_ONLY: u8 = 4;
    pub const GONE: u8 = 5;
}

/// A computer of the chain that carries the Dante lines, or an engine of
/// the chain that may send the blocks.
pub mod dante_carrier {
    pub const UNKNOWN: u8 = 0;
    pub const SENDS: u8 = 1;
    pub const READY: u8 = 2;
    pub const NOT_HERE: u8 = 3;
}

/// What an engine of the chain is (class version 7).
pub mod dante_engine_kind {
    pub const UNKNOWN: u8 = 0;
    /// An engine on a Pi or a small device.
    pub const NODE: u8 = 1;
    /// An engine on a PC.
    pub const CONDUCTOR: u8 = 2;
}

/// A conductor's rank in the chain (class version 7): the primary takes
/// over first.
pub mod dante_rank {
    pub const NONE: u8 = 0;
    pub const PRIMARY: u8 = 1;
    pub const SECONDARY: u8 = 2;
}

/// How well a stream fits an engine's clock (class version 7).
pub mod dante_fit {
    pub const UNKNOWN: u8 = 0;
    /// Within 5 ms.
    pub const WITHIN_5: u8 = 1;
    /// Within 10 ms, not 5.
    pub const WITHIN_10: u8 = 2;
    /// Later than 10 ms.
    pub const TOO_LATE: u8 = 3;
}

/// What PutDanteDocument answers: whose document holds now.
pub mod dante_document {
    /// The one given.
    pub const GIVEN: u8 = 1;
    /// The one that was here.
    pub const KEPT: u8 = 2;
    /// One made of both.
    pub const JOINED: u8 = 3;
}

/// What a detail of an alert is (AnywayDetail, GetAlertDetails). A reader
/// that meets another kind shows the whole alert in the engine's English.
pub mod detail_kind {
    /// A name a person gave (Text): shown as it is.
    pub const NAME: u8 = 1;
    /// A clock identity, an address, an option (Text): shown as it is,
    /// always from left to right.
    pub const LITERAL: u8 = 2;
    /// A whole number (Number).
    pub const COUNT: u8 = 3;
    /// Nanoseconds (Number), not rounded.
    pub const DURATION: u8 = 4;
    /// A plain number in thousandths (Number).
    pub const DECIMAL: u8 = 5;
}

/// What a Take did with one output. Any but 0 and 1 stops the whole Take
/// when it was given lines.
pub mod take_result {
    /// Nothing stands against it, and nothing was changed: another line
    /// stopped the Take.
    pub const NOT_DONE: u8 = 0;
    pub const DONE: u8 = 1;
    /// The output plays something else than expected.
    pub const CHANGED_SINCE: u8 = 2;
    pub const NO_SUCH_OUTPUT: u8 = 3;
    pub const SOURCE_NOT_HEARD: u8 = 4;
    pub const NO_ROOM: u8 = 5;
}

/// By what the source of a Take's line was found.
pub mod source_match {
    /// It was not found, or nothing was asked for.
    pub const NONE: u8 = 0;
    /// The device ID and the send's UID.
    pub const DEVICE: u8 = 1;
    /// The origin and the session.
    pub const SESSION: u8 = 2;
    /// The name, which only one stream has.
    pub const NAME: u8 = 3;
}

/// A set's flags.
pub mod set_flags {
    /// Only an administrator changes it.
    pub const PROTECTED: u16 = 1;
    /// It was deleted: the mark that is kept, with no lines.
    pub const DELETED: u16 = 2;
    /// An engine made it for Undo.
    pub const UNDO: u16 = 4;
}

/// The kinds of a set's lines.
pub mod set_line {
    /// Output, send, channel, each a Uint16.
    pub const ROUTE: u8 = 1;
    /// The same, then the send and the channel that must still play there.
    pub const UNDO: u8 = 2;
    /// The send of a line whose output plays nothing.
    pub const NOTHING: u16 = 0xFFFF;
}

/// Whether an engine plays in its place, in GetPlaceState.
pub mod place_state {
    pub const UNKNOWN: u8 = 0;
    /// It plays and sends, or would.
    pub const PLAYS: u8 = 1;
    /// It looks whether another has its place, and is silent so long.
    pub const LOOKS: u8 = 2;
    /// Another has its place: it is silent until a person says otherwise.
    pub const SILENT: u8 = 3;
}

/// The result of a check. 0 is what a field nobody filled in reads.
pub mod check_result {
    pub const NOT_CHECKED: u8 = 0;
    pub const GOOD: u8 = 1;
    pub const WARN: u8 = 2;
    pub const FAIL: u8 = 3;
}

/// The one register of alerts and checks: 1 to 127 are Route's alerts, 128
/// to 255 Clock's, from 256 checks that are no alerts.
pub mod alert {
    pub const ROUTE_FIRST: u16 = 1;
    pub const ROUTE_LAST: u16 = 127;
    pub const CLOCK_FIRST: u16 = 128;
    pub const CLOCK_LAST: u16 = 255;
    /// Two devices announce one name at one address or on the two paths.
    pub const TWO_OF_ONE_NAME: u16 = 51;
    /// The device that another stands in for is back.
    pub const ORIGINAL_BACK: u16 = 52;
    /// Another computer has this one's place.
    pub const PLACE_TAKEN: u16 = 53;
    /// No cable to the joined network.
    pub const JOIN_NO_CABLE: u16 = 54;
    /// Another clock leads in the joined network.
    pub const JOIN_OTHER_CLOCK: u16 = 55;
    /// The joined network does not follow this one's time.
    pub const JOIN_NOT_FOLLOWED: u16 = 56;
}

/// The checks that are no alerts.
pub mod check {
    /// Multicast arrives.
    pub const MULTICAST: u16 = 256;
    /// A switch asks for listeners (a querier).
    pub const QUERIER: u16 = 257;
    /// The cable: wired, its speed, its energy saving.
    pub const CABLE: u16 = 258;
    pub const CLOCK: u16 = 259;
    pub const SOUND: u16 = 260;
    /// The files can be saved.
    pub const FILES: u16 = 261;
    /// Devices find each other.
    pub const DISCOVERY: u16 = 262;
    /// The message address answers.
    pub const MESSAGE: u16 = 263;

    /// Every kind, with how old its result may be, in seconds: past it, it
    /// is "not checked".
    pub const KINDS: [(u16, u32); 8] = [
        (MULTICAST, 60),
        (QUERIER, 300),
        (CABLE, 60),
        (CLOCK, 10),
        (SOUND, 10),
        (FILES, 3_600),
        (DISCOVERY, 60),
        (MESSAGE, 86_400),
    ];

    /// The result a reader goes by: a kind's result past its age, or one
    /// above those known, is "not checked".
    pub fn result(kind: u16, result: u8, age: u32) -> u8 {
        let old = KINDS.iter().any(|&(k, max)| k == kind && age > max);
        if old || result > super::check_result::FAIL {
            super::check_result::NOT_CHECKED
        } else {
            result
        }
    }
}

/// The limits of the Take, the sets, the place, the checks and the report.
pub mod limits {
    /// The most lines of a Take.
    pub const TAKE_LINES: usize = 512;
    /// The most bytes of a Take, and of a set.
    pub const SET_BYTES: usize = 256 * 1024;
    /// The most lines of a set, over all its devices.
    pub const SET_LINES: usize = 4096;
    /// The most characters of a set's name.
    pub const SET_NAME: usize = 64;
    /// The most edits in a set's Earlier.
    pub const SET_EARLIER: usize = 8;
    /// The most sets an engine keeps; as many marks of deleted ones beside.
    pub const SETS: usize = 64;
    /// The most bytes of all sets an engine keeps.
    pub const SETS_BYTES: usize = 1024 * 1024;
    /// How many Takes' answers, and how many Undos, an engine keeps.
    pub const TAKES_KEPT: usize = 8;
    pub const UNDOS_KEPT: usize = 4;
    /// The most bytes of a place, and of a report: half of what a session
    /// may have waiting. A small device gives less.
    pub const PLACE_BYTES: usize = 512 * 1024;
    pub const REPORT_BYTES: usize = 512 * 1024;
    /// The highest number of a place: exact in every reader of JSON.
    pub const PLACE_NUMBER: u64 = (1 << 53) - 1;
    pub const CHECKS: usize = 64;
    /// A receiver's delay chosen by a person, in microseconds; 0 is
    /// automatic.
    pub const DELAY_US_MIN: u32 = 1_000;
    pub const DELAY_US_MAX: u32 = 250_000;
}

/// The groups of the register as (name, entries) tables, in the order of
/// `numbers.json`.
fn groups() -> Vec<(&'static str, Vec<(&'static str, u64)>)> {
    let u = |v: u32| u64::from(v);
    let s = |v: u16| u64::from(v);
    let b = |v: u8| u64::from(v);
    let z = |v: usize| v as u64;
    alloc::vec![
        (
            "class_index",
            alloc::vec![
                (
                    "AnywayRouteSubscriptions (withdrawn)",
                    s(class_index::ROUTE_SUBSCRIPTIONS_WITHDRAWN)
                ),
                ("AnywayDevice", s(class_index::DEVICE)),
                ("AnywayEngine", s(class_index::ENGINE)),
                ("reserved: card", s(class_index::RESERVED_CARD)),
                ("reserved: hub", s(class_index::RESERVED_HUB)),
                ("AnywaySecurity", s(class_index::SECURITY)),
                ("AnywayRoutes", s(class_index::ROUTES)),
                ("testing: first", s(class_index::TESTING_FIRST)),
                ("testing: last", s(class_index::TESTING_LAST)),
            ],
        ),
        (
            "objects",
            alloc::vec![
                ("Streams", u(objects::STREAMS)),
                ("Anyway Device", u(objects::DEVICE)),
                ("Anyway Engine", u(objects::ENGINE)),
                ("Control Network", u(objects::CONTROL_NETWORK)),
                ("Anyway Security", u(objects::SECURITY)),
                ("Anyway Routes", u(objects::ROUTES)),
                ("Identify", u(objects::IDENTIFY)),
            ],
        ),
        (
            "caps",
            alloc::vec![
                ("sends", u(caps::SENDS)),
                ("receives", u(caps::RECEIVES)),
                ("follows_by_name", u(caps::FOLLOWS_BY_NAME)),
                ("page_host", u(caps::PAGE_HOST)),
                ("engine_facts", u(caps::ENGINE_FACTS)),
                ("nmos_node", u(caps::NMOS_NODE)),
                ("nmos_proxy", u(caps::NMOS_PROXY)),
                ("issuer", u(caps::ISSUER)),
                ("relay", u(caps::RELAY)),
                ("aggregator", u(caps::AGGREGATOR)),
                ("keeper", u(caps::KEEPER)),
                ("second_port", u(caps::SECOND_PORT)),
                ("preamp", u(caps::PREAMP)),
                ("secure_transport", u(caps::SECURE_TRANSPORT)),
                ("hosted", u(caps::HOSTED)),
                ("rtsp", u(caps::RTSP)),
                ("dante_found", u(caps::DANTE_FOUND)),
                ("settable_ports", u(caps::SETTABLE_PORTS)),
            ],
        ),
        (
            "st",
            alloc::vec![
                ("unclaimed", u(st::UNCLAIMED)),
                ("locked", u(st::LOCKED)),
                ("failsafe", u(st::FAILSAFE)),
                ("store_fell_back", u(st::STORE_FELL_BACK)),
                ("firmware_trial", u(st::FIRMWARE_TRIAL)),
                ("unofficial_firmware", u(st::UNOFFICIAL_FIRMWARE)),
                ("owner_install_open", u(st::OWNER_INSTALL_OPEN)),
            ],
        ),
        (
            "fine",
            alloc::vec![
                ("disabled", b(fine::DISABLED)),
                ("missing", b(fine::MISSING)),
                ("found", b(fine::FOUND)),
                ("receiving", b(fine::RECEIVING)),
                ("conflict", b(fine::CONFLICT)),
                ("format_mismatch", b(fine::FORMAT_MISMATCH)),
                ("no_output_device", b(fine::NO_OUTPUT_DEVICE)),
                ("no_outputs", b(fine::NO_OUTPUTS)),
                ("held", b(fine::HELD)),
            ],
        ),
        (
            "flags",
            alloc::vec![
                ("unit_replaced", s(flags::UNIT_REPLACED)),
                ("renamed", s(flags::RENAMED)),
                ("clock_holdover", s(flags::CLOCK_HOLDOVER)),
                ("clock_changed", s(flags::CLOCK_CHANGED)),
                ("stream_clock", s(flags::STREAM_CLOCK)),
                ("second_path_not_played", s(flags::SECOND_PATH_NOT_PLAYED)),
                ("name_conflict", s(flags::NAME_CONFLICT)),
                ("first_path_down", s(flags::FIRST_PATH_DOWN)),
                ("second_path_down", s(flags::SECOND_PATH_DOWN)),
                ("resyncing", s(flags::RESYNCING)),
                ("channels_missing", s(flags::CHANNELS_MISSING)),
            ],
        ),
        (
            "send_fine",
            alloc::vec![
                ("disabled", b(send_fine::DISABLED)),
                ("sending", b(send_fine::SENDING)),
                ("opening", b(send_fine::OPENING)),
                ("needs_wired", b(send_fine::NEEDS_WIRED)),
                ("no_network", b(send_fine::NO_NETWORK)),
                ("no_clock", b(send_fine::NO_CLOCK)),
                ("no_source", b(send_fine::NO_SOURCE)),
                ("source_missing", b(send_fine::SOURCE_MISSING)),
                ("failed", b(send_fine::FAILED)),
                ("unsupported", b(send_fine::UNSUPPORTED)),
                ("conflict", b(send_fine::CONFLICT)),
                ("name_conflict", b(send_fine::NAME_CONFLICT)),
                ("held", b(send_fine::HELD)),
            ],
        ),
        (
            "send_flags",
            alloc::vec![
                ("high_latency", s(send_flags::HIGH_LATENCY)),
                ("own_clock", s(send_flags::OWN_CLOCK)),
                ("packets_failing", s(send_flags::PACKETS_FAILING)),
                ("serving_clock", s(send_flags::SERVING_CLOCK)),
                ("name_taken", s(send_flags::NAME_TAKEN)),
            ],
        ),
        (
            "error_halt",
            alloc::vec![
                ("name_conflict", s(error_halt::NAME_CONFLICT)),
                ("format", s(error_halt::FORMAT)),
                ("send_format", s(error_halt::SEND_FORMAT)),
                ("send_conflict", s(error_halt::SEND_CONFLICT)),
                ("send_name", s(error_halt::SEND_NAME)),
                ("held", s(error_halt::HELD)),
            ],
        ),
        (
            "device_state",
            alloc::vec![
                ("needs_wired_network", s(device_state::NEEDS_WIRED_NETWORK)),
                ("no_input_device", s(device_state::NO_INPUT_DEVICE)),
                ("store_older_copy", s(device_state::STORE_OLDER_COPY)),
                ("store_factory", s(device_state::STORE_FACTORY)),
                ("place_looking", s(device_state::PLACE_LOOKING)),
                ("place_other_answers", s(device_state::PLACE_OTHER_ANSWERS)),
                ("place_taken", s(device_state::PLACE_TAKEN)),
                ("card_first", s(device_state::CARD_FIRST)),
                ("card_last", s(device_state::CARD_LAST)),
            ],
        ),
        (
            "time_source",
            alloc::vec![
                ("not_set", b(time_source::NOT_SET)),
                ("ptp_tai", b(time_source::PTP_TAI)),
                ("system", b(time_source::SYSTEM)),
            ],
        ),
        (
            "source_kind",
            alloc::vec![
                ("device", b(source_kind::DEVICE)),
                ("local", b(source_kind::LOCAL)),
                ("anonymous", b(source_kind::ANONYMOUS)),
                ("paired", b(source_kind::PAIRED)),
                ("site_member", b(source_kind::SITE_MEMBER)),
                ("engine", b(source_kind::ENGINE)),
                ("token", b(source_kind::TOKEN)),
                ("other", b(source_kind::OTHER)),
            ],
        ),
        (
            "via",
            alloc::vec![
                ("none", b(via::NONE)),
                ("tcp", b(via::TCP)),
                ("websocket", b(via::WEBSOCKET)),
                ("tls", b(via::TLS)),
                ("websocket_tls", b(via::WEBSOCKET_TLS)),
                ("nmos", b(via::NMOS)),
                ("local", b(via::LOCAL)),
                ("other", b(via::OTHER)),
            ],
        ),
        (
            "access_role",
            alloc::vec![
                ("viewer", b(access_role::VIEWER)),
                ("operator", b(access_role::OPERATOR)),
                ("admin", b(access_role::ADMIN)),
            ],
        ),
        (
            "clock_known",
            alloc::vec![
                ("leader_identity", s(clock_known::LEADER_IDENTITY)),
                ("leader_quality", s(clock_known::LEADER_QUALITY)),
                ("own_identity", s(clock_known::OWN_IDENTITY)),
                ("own_dataset", s(clock_known::OWN_DATASET)),
                ("offset", s(clock_known::OFFSET)),
                ("jitter", s(clock_known::JITTER)),
                ("steadiness", s(clock_known::STEADINESS)),
                ("timestamping", s(clock_known::TIMESTAMPING)),
            ],
        ),
        (
            "clock_role",
            alloc::vec![
                ("none", b(clock_role::NONE)),
                ("leading", b(clock_role::LEADING)),
                ("following", b(clock_role::FOLLOWING)),
                ("alone", b(clock_role::ALONE)),
            ],
        ),
        (
            "latency_kind",
            alloc::vec![
                ("link_offset", b(latency_kind::LINK_OFFSET)),
                ("input", b(latency_kind::INPUT)),
            ],
        ),
        (
            "dante_line",
            alloc::vec![
                ("unknown", b(dante_line::UNKNOWN)),
                ("sending", b(dante_line::SENDING)),
                ("no_clock", b(dante_line::NO_CLOCK)),
                ("taken", b(dante_line::TAKEN)),
                ("failed", b(dante_line::FAILED)),
                ("not_our_turn", b(dante_line::NOT_OUR_TURN)),
                ("not_sent", b(dante_line::NOT_SENT)),
            ],
        ),
        (
            "dante_line_flags",
            alloc::vec![
                ("intruder", s(dante_line_flags::INTRUDER)),
                ("name_taken", s(dante_line_flags::NAME_TAKEN)),
                ("two_versions", s(dante_line_flags::TWO_VERSIONS)),
                ("set_up", s(dante_line_flags::SET_UP)),
                ("away_from_home", s(dante_line_flags::AWAY_FROM_HOME)),
            ],
        ),
        (
            "dante_source",
            alloc::vec![
                ("unknown", b(dante_source::UNKNOWN)),
                ("none", b(dante_source::NONE)),
                ("sent", b(dante_source::SENT)),
                ("silent", b(dante_source::SILENT)),
                ("other_clock", b(dante_source::OTHER_CLOCK)),
                ("no_clock", b(dante_source::NO_CLOCK)),
                ("another", b(dante_source::ANOTHER)),
                ("may_be_another", b(dante_source::MAY_BE_ANOTHER)),
            ],
        ),
        (
            "dante_receiver",
            alloc::vec![
                ("unknown", b(dante_receiver::UNKNOWN)),
                ("here", b(dante_receiver::HERE)),
                ("renamed", b(dante_receiver::RENAMED)),
                ("other_unit", b(dante_receiver::OTHER_UNIT)),
                ("by_name_only", b(dante_receiver::BY_NAME_ONLY)),
                ("gone", b(dante_receiver::GONE)),
            ],
        ),
        (
            "dante_carrier",
            alloc::vec![
                ("unknown", b(dante_carrier::UNKNOWN)),
                ("sends", b(dante_carrier::SENDS)),
                ("ready", b(dante_carrier::READY)),
                ("not_here", b(dante_carrier::NOT_HERE)),
            ],
        ),
        (
            "dante_engine_kind",
            alloc::vec![
                ("unknown", b(dante_engine_kind::UNKNOWN)),
                ("node", b(dante_engine_kind::NODE)),
                ("conductor", b(dante_engine_kind::CONDUCTOR)),
            ],
        ),
        (
            "dante_rank",
            alloc::vec![
                ("none", b(dante_rank::NONE)),
                ("primary", b(dante_rank::PRIMARY)),
                ("secondary", b(dante_rank::SECONDARY)),
            ],
        ),
        (
            "dante_fit",
            alloc::vec![
                ("unknown", b(dante_fit::UNKNOWN)),
                ("within_5", b(dante_fit::WITHIN_5)),
                ("within_10", b(dante_fit::WITHIN_10)),
                ("too_late", b(dante_fit::TOO_LATE)),
            ],
        ),
        (
            "dante_document",
            alloc::vec![
                ("given", b(dante_document::GIVEN)),
                ("kept", b(dante_document::KEPT)),
                ("joined", b(dante_document::JOINED)),
            ],
        ),
        (
            "detail_kind",
            alloc::vec![
                ("name", b(detail_kind::NAME)),
                ("literal", b(detail_kind::LITERAL)),
                ("count", b(detail_kind::COUNT)),
                ("duration", b(detail_kind::DURATION)),
                ("decimal", b(detail_kind::DECIMAL)),
            ],
        ),
        (
            "take_result",
            alloc::vec![
                ("not_done", b(take_result::NOT_DONE)),
                ("done", b(take_result::DONE)),
                ("changed_since", b(take_result::CHANGED_SINCE)),
                ("no_such_output", b(take_result::NO_SUCH_OUTPUT)),
                ("source_not_heard", b(take_result::SOURCE_NOT_HEARD)),
                ("no_room", b(take_result::NO_ROOM)),
            ],
        ),
        (
            "source_match",
            alloc::vec![
                ("none", b(source_match::NONE)),
                ("device", b(source_match::DEVICE)),
                ("session", b(source_match::SESSION)),
                ("name", b(source_match::NAME)),
            ],
        ),
        (
            "set_flags",
            alloc::vec![
                ("protected", s(set_flags::PROTECTED)),
                ("deleted", s(set_flags::DELETED)),
                ("undo", s(set_flags::UNDO)),
            ],
        ),
        (
            "set_line",
            alloc::vec![
                ("route", b(set_line::ROUTE)),
                ("undo", b(set_line::UNDO)),
                ("nothing", s(set_line::NOTHING)),
            ],
        ),
        (
            "place_state",
            alloc::vec![
                ("unknown", b(place_state::UNKNOWN)),
                ("plays", b(place_state::PLAYS)),
                ("looks", b(place_state::LOOKS)),
                ("silent", b(place_state::SILENT)),
            ],
        ),
        (
            "check_result",
            alloc::vec![
                ("not_checked", b(check_result::NOT_CHECKED)),
                ("good", b(check_result::GOOD)),
                ("warn", b(check_result::WARN)),
                ("fail", b(check_result::FAIL)),
            ],
        ),
        (
            "alert",
            alloc::vec![
                ("route_first", s(alert::ROUTE_FIRST)),
                ("route_last", s(alert::ROUTE_LAST)),
                ("clock_first", s(alert::CLOCK_FIRST)),
                ("clock_last", s(alert::CLOCK_LAST)),
                ("two_of_one_name", s(alert::TWO_OF_ONE_NAME)),
                ("original_back", s(alert::ORIGINAL_BACK)),
                ("place_taken", s(alert::PLACE_TAKEN)),
                ("join_no_cable", s(alert::JOIN_NO_CABLE)),
                ("join_other_clock", s(alert::JOIN_OTHER_CLOCK)),
                ("join_not_followed", s(alert::JOIN_NOT_FOLLOWED)),
            ],
        ),
        (
            "check",
            alloc::vec![
                ("multicast", s(check::MULTICAST)),
                ("querier", s(check::QUERIER)),
                ("cable", s(check::CABLE)),
                ("clock", s(check::CLOCK)),
                ("sound", s(check::SOUND)),
                ("files", s(check::FILES)),
                ("discovery", s(check::DISCOVERY)),
                ("message", s(check::MESSAGE)),
            ],
        ),
        (
            "limits",
            alloc::vec![
                ("take_lines", z(limits::TAKE_LINES)),
                ("set_bytes", z(limits::SET_BYTES)),
                ("set_lines", z(limits::SET_LINES)),
                ("set_name", z(limits::SET_NAME)),
                ("set_earlier", z(limits::SET_EARLIER)),
                ("sets", z(limits::SETS)),
                ("sets_bytes", z(limits::SETS_BYTES)),
                ("takes_kept", z(limits::TAKES_KEPT)),
                ("undos_kept", z(limits::UNDOS_KEPT)),
                ("place_bytes", z(limits::PLACE_BYTES)),
                ("report_bytes", z(limits::REPORT_BYTES)),
                ("place_number", limits::PLACE_NUMBER),
                ("checks", z(limits::CHECKS)),
                ("delay_us_min", u(limits::DELAY_US_MIN)),
                ("delay_us_max", u(limits::DELAY_US_MAX)),
            ],
        ),
        (
            "check_max_age",
            check::KINDS
                .iter()
                .zip([
                    "multicast",
                    "querier",
                    "cable",
                    "clock",
                    "sound",
                    "files",
                    "discovery",
                    "message",
                ])
                .map(|(&(_, age), name)| (name, u(age)))
                .collect(),
        ),
    ]
}

/// The members of a class as (name, "3.n") pairs.
type Members = [(&'static str, (u16, u16))];

const DEVICE_METHODS: &Members = &[
    ("GetDeviceInfo", (3, 1)),
    ("GetStates", (3, 2)),
    ("GetSendStates", (3, 3)),
    ("GetDeviceStates", (3, 4)),
    ("RepickSendGroup", (3, 5)),
    ("GetClock", (3, 6)),
    ("SetClockSettings", (3, 7)),
    ("GetHistory", (3, 8)),
    ("GetMyAccess", (3, 9)),
    ("GetLatencies", (3, 10)),
    ("SetLinkOffset", (3, 11)),
    ("GetPowerLossRestore", (3, 12)),
    ("SetPowerLossRestore", (3, 13)),
    ("Restart", (3, 14)),
    ("FactoryReset", (3, 15)),
    ("GetInstance", (3, 16)),
    ("GetChecks", (3, 17)),
    ("GetReport", (3, 18)),
    ("GetTextDetails", (3, 19)),
    ("GetRefusal", (3, 20)),
];

const DEVICE_PROPERTIES: &Members = &[
    ("DeviceInfo", (3, 1)),
    ("States", (3, 2)),
    ("SendStates", (3, 3)),
    ("DeviceStates", (3, 4)),
    ("Clock", (3, 5)),
    ("PowerLossRestore", (3, 6)),
    ("Instance", (3, 7)),
    ("Checks", (3, 8)),
];

const DEVICE_EVENTS: &Members = &[("HistoryAdded", (3, 1))];

const ENGINE_METHODS: &Members = &[
    ("GetStreamsSeen", (3, 1)),
    ("GetDevicesFound", (3, 2)),
    ("GetWebURL", (3, 3)),
    ("GetAlerts", (3, 4)),
    ("GetHealth", (3, 5)),
    ("GetClockHistory", (3, 6)),
    ("GetEvents", (3, 7)),
    ("AcknowledgeAlert", (3, 8)),
    ("GetAcknowledgedAlerts", (3, 9)),
    ("ClearEvents", (3, 10)),
    ("GetEventsCleared", (3, 11)),
    ("GetMetricsURL", (3, 12)),
    ("GetTrustedLeaders", (3, 13)),
    ("SetTrustedLeaders", (3, 14)),
    ("GetHeldStep", (3, 15)),
    ("AcceptHeldStep", (3, 16)),
    ("GetOutputGroups", (3, 17)),
    ("MoveSpeakers", (3, 18)),
    ("GetDanteLines", (3, 19)),
    ("AddDanteLine", (3, 20)),
    ("RemoveDanteLine", (3, 21)),
    ("SetDanteRoute", (3, 22)),
    ("AcceptDanteReceiver", (3, 23)),
    ("SetDanteDelay", (3, 24)),
    ("SetDanteChain", (3, 25)),
    ("GetDanteDocument", (3, 26)),
    ("PutDanteDocument", (3, 27)),
    ("SetDanteSetUp", (3, 28)),
    ("GetDanteBlocks", (3, 29)),
    ("AddDanteBlock", (3, 30)),
    ("RenameDanteBlock", (3, 31)),
    ("SetDanteLabel", (3, 32)),
    ("SetDanteBlockDelay", (3, 33)),
    ("SetDanteBlockHome", (3, 34)),
    ("TakeOverDanteBlocks", (3, 35)),
    ("GetDantePresence", (3, 36)),
    ("SetDanteBlockOrder", (3, 37)),
    ("RebalanceDanteBlocks", (3, 38)),
    ("GetAlertDetails", (3, 40)),
    ("GetClocksHeard", (3, 41)),
];

const ENGINE_PROPERTIES: &Members = &[
    ("StreamsSeen", (3, 1)),
    ("DevicesFound", (3, 2)),
    ("WebURL", (3, 3)),
    ("Alerts", (3, 4)),
    ("Health", (3, 5)),
    ("AcknowledgedAlerts", (3, 6)),
    ("EventsCleared", (3, 7)),
    ("MetricsURL", (3, 8)),
    ("TrustedLeaders", (3, 9)),
    ("HeldStep", (3, 10)),
    ("OutputGroups", (3, 11)),
    ("DanteLines", (3, 12)),
    ("DanteBlocks", (3, 13)),
];

const ENGINE_EVENTS: &Members = &[("EventAdded", (3, 1))];

const ROUTES_METHODS: &Members = &[
    ("ChangeEndpointChannelMap", (3, 1)),
    ("Take", (3, 2)),
    ("GetSets", (3, 3)),
    ("GetSet", (3, 4)),
    ("PutSet", (3, 5)),
    ("GetPlace", (3, 6)),
    ("TakePlace", (3, 7)),
    ("GetPlaceState", (3, 8)),
    ("SetPlacePlays", (3, 9)),
];

const ROUTES_PROPERTIES: &Members = &[("Sets", (3, 1))];

/// The members of AnywayRoutes by name: methods, properties, events.
pub fn routes_members() -> [&'static Members; 3] {
    [ROUTES_METHODS, ROUTES_PROPERTIES, &[]]
}

/// The members of AnywayDevice by name: methods, properties, events.
pub fn device_members() -> [&'static Members; 3] {
    [DEVICE_METHODS, DEVICE_PROPERTIES, DEVICE_EVENTS]
}

/// The members of AnywayEngine by name: methods, properties, events.
pub fn engine_members() -> [&'static Members; 3] {
    [ENGINE_METHODS, ENGINE_PROPERTIES, ENGINE_EVENTS]
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn members_json(out: &mut String, indent: &str, members: &Members) {
    out.push_str("{\n");
    for (i, (name, (level, index))) in members.iter().enumerate() {
        let comma = if i + 1 < members.len() { "," } else { "" };
        out.push_str(&format!(
            "{indent}  {}: \"{level}.{index}\"{comma}\n",
            quote(name)
        ));
    }
    out.push_str(indent);
    out.push('}');
}

fn class_json(
    out: &mut String,
    name: &str,
    index: u16,
    version: u16,
    role: &str,
    object: u32,
    members: [&Members; 3],
) {
    let id = class_id(index);
    let id: Vec<String> = id.iter().map(|f| format!("{f}")).collect();
    out.push_str(&format!("    {}: {{\n", quote(name)));
    out.push_str(&format!("      \"index\": {index},\n"));
    out.push_str(&format!("      \"class_id\": [{}],\n", id.join(", ")));
    out.push_str(&format!("      \"class_version\": {version},\n"));
    out.push_str(&format!("      \"role\": {},\n", quote(role)));
    out.push_str(&format!("      \"object\": {object},\n"));
    for (i, key) in ["methods", "properties", "events"].iter().enumerate() {
        out.push_str(&format!("      \"{key}\": "));
        members_json(out, "      ", members[i]);
        out.push_str(if i < 2 { ",\n" } else { "\n" });
    }
    out.push_str("    }");
}

/// The register as JSON, the content of `numbers.json`: what pages and
/// tools read instead of copying numbers.
pub fn numbers_json() -> String {
    let mut out = String::from("{\n");
    out.push_str("  \"register\": \"anyway-control-face\",\n");
    out.push_str("  \"provisional\": true,\n");
    let org: Vec<String> = ORGANISATION_ID.iter().map(|b| format!("{b}")).collect();
    out.push_str(&format!(
        "  \"organisation_id\": [{}],\n  \"organisation_id_placeholder\": true,\n",
        org.join(", ")
    ));
    out.push_str(&format!("  \"core_version\": {CORE_VERSION},\n"));
    out.push_str("  \"classes\": {\n");
    class_json(
        &mut out,
        "AnywayDevice",
        class_index::DEVICE,
        DEVICE_CLASS_VERSION,
        roles::DEVICE,
        objects::DEVICE,
        device_members(),
    );
    out.push_str(",\n");
    class_json(
        &mut out,
        "AnywayEngine",
        class_index::ENGINE,
        ENGINE_CLASS_VERSION,
        roles::ENGINE,
        objects::ENGINE,
        engine_members(),
    );
    out.push_str(",\n");
    class_json(
        &mut out,
        "AnywayRoutes",
        class_index::ROUTES,
        ROUTES_CLASS_VERSION,
        roles::ROUTES,
        objects::ROUTES,
        routes_members(),
    );
    out.push_str("\n  },\n");
    out.push_str(&format!(
        "  \"roles\": {{\"streams\": {}, \"device\": {}, \"engine\": {}, \"routes\": {}, \"identify\": {}, \"meters\": {}, \"input_levels\": {}, \"output_levels\": {}, \"receive_levels\": {}, \"send_levels\": {}}},\n",
        quote(roles::STREAMS),
        quote(roles::DEVICE),
        quote(roles::ENGINE),
        quote(roles::ROUTES),
        quote(roles::IDENTIFY),
        quote(roles::METERS),
        quote(roles::INPUT_LEVELS),
        quote(roles::OUTPUT_LEVELS),
        quote(roles::RECEIVE_LEVELS),
        quote(roles::SEND_LEVELS)
    ));
    out.push_str(&format!(
        "  \"txt\": {{\"keys\": [{}, {}, {}, {}, {}, {}], \"fw_max_len\": {}, \"key_max_len\": {}}},\n",
        quote(txt::ANYWAY),
        quote(txt::AID),
        quote(txt::CAPS),
        quote(txt::ST),
        quote(txt::FW),
        quote(txt::PLACE),
        txt::FW_MAX_LEN,
        txt::KEY_MAX_LEN
    ));
    out.push_str(&format!(
        "  \"adaptation\": {{\"identifier\": {}, \"stream\": {}, \"send\": {}, \"legacy_stream\": {}, \"legacy_send\": {}}},\n",
        quote(adaptation::IDENTIFIER),
        quote(adaptation::STREAM),
        quote(adaptation::SEND),
        quote(adaptation::LEGACY_STREAM),
        quote(adaptation::LEGACY_SEND)
    ));
    out.push_str(&format!(
        "  \"max_settable_ports\": {MAX_SETTABLE_PORTS},\n"
    ));
    out.push_str(&format!(
        "  \"namespaces\": {{\"nmos\": {}, \"hardware_aid\": {}}},\n",
        quote(NMOS_NAMESPACE),
        quote(HARDWARE_AID_NAMESPACE)
    ));
    let groups = groups();
    for (g, (name, entries)) in groups.iter().enumerate() {
        out.push_str(&format!("  {}: {{\n", quote(name)));
        for (i, (key, value)) in entries.iter().enumerate() {
            let comma = if i + 1 < entries.len() { "," } else { "" };
            out.push_str(&format!("    {}: {value}{comma}\n", quote(key)));
        }
        let comma = if g + 1 < groups.len() { "," } else { "" };
        out.push_str(&format!("  }}{comma}\n"));
    }
    out.push_str("}\n");
    out
}
