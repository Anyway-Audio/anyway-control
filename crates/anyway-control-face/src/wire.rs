// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The wire layouts of AnywayDevice and AnywayEngine: each entry as a Rust
//! struct, its OCP.1 encoding (the fields in order, each as OCP.1 encodes
//! its type) and its description for the class's ClassInfo. Times are an
//! OcaTime followed by a `u8` time source ([`WireTime`]).

use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::model::{FieldDesc, OcaTime, StructDesc, TypeDesc};
use anyway_control_device::ocp1::{Decode, DecodeError, Encode, EncodeError, Reader};

use crate::history::{HistoryLine, Source};
use crate::model::FaceTime;

macro_rules! wire {
    (
        $(#[$m:meta])*
        $name:ident, $desc:ident, $wire:literal {
            $( $(#[$fm:meta])* $field:ident : $ty:ty = $fname:literal => $td:expr ),* $(,)?
        }
    ) => {
        $(#[$m])*
        #[derive(Clone, Debug, Default, PartialEq)]
        pub struct $name {
            $( $(#[$fm])* pub $field: $ty, )*
        }

        impl Encode for $name {
            fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
                $( self.$field.encode(out)?; )*
                Ok(())
            }
        }

        impl Decode for $name {
            fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
                Ok($name { $( $field: Decode::decode(r)?, )* })
            }
        }

        #[doc = concat!("The description of [`", stringify!($name), "`].")]
        pub static $desc: StructDesc = StructDesc {
            name: $wire,
            fields: &[ $( FieldDesc { name: $fname, ty: $td }, )* ],
        };
    };
}

const U8: TypeDesc = TypeDesc::U8;
const U16: TypeDesc = TypeDesc::U16;
const U32: TypeDesc = TypeDesc::U32;
const U64: TypeDesc = TypeDesc::U64;
const I64: TypeDesc = TypeDesc::I64;
const F32: TypeDesc = TypeDesc::F32;
const BOOL: TypeDesc = TypeDesc::Bool;
const TEXT: TypeDesc = TypeDesc::String;
const BITS: TypeDesc = TypeDesc::BitSet;
const AID: TypeDesc = TypeDesc::Array(&TypeDesc::U8, 16);

wire! {
    /// A time: OcaTime (negative, seconds, nanoseconds), then its source
    /// (`numbers::time_source`).
    WireTime, TIME, "AnywayTime" {
        negative: bool = "Negative" => BOOL,
        seconds: u64 = "Seconds" => U64,
        nanoseconds: u32 = "Nanoseconds" => U32,
        source: u8 = "Source" => U8,
    }
}

impl From<FaceTime> for WireTime {
    fn from(t: FaceTime) -> WireTime {
        WireTime {
            negative: t.time.negative,
            seconds: t.time.seconds,
            nanoseconds: t.time.nanoseconds,
            source: t.source.number(),
        }
    }
}

impl WireTime {
    /// The OcaTime part.
    pub fn time(&self) -> OcaTime {
        OcaTime {
            negative: self.negative,
            seconds: self.seconds,
            nanoseconds: self.nanoseconds,
        }
    }
}

wire! {
    /// Who made a change (secure-control's Source).
    SourceEntry, SOURCE, "AnywaySource" {
        kind: u8 = "Kind" => U8,
        principal: String = "Principal" => TEXT,
        name: String = "Name" => TEXT,
        via: u8 = "Via" => U8,
        peer: String = "Peer" => TEXT,
    }
}

impl From<&Source> for SourceEntry {
    fn from(s: &Source) -> SourceEntry {
        SourceEntry {
            kind: s.kind,
            principal: s.principal.clone(),
            name: s.name.clone(),
            via: s.via,
            peer: s.peer.clone(),
        }
    }
}

wire! {
    /// GetDeviceInfo's answer and the DeviceInfo property.
    DeviceInfoEntry, DEVICE_INFO, "AnywayDeviceInfo" {
        core_version: u16 = "CoreVersion" => U16,
        aid: [u8; 16] = "DeviceID" => AID,
        caps: u32 = "Capabilities" => U32,
        state: u32 = "State" => U32,
        boot_counter: u32 = "BootCounter" => U32,
        restart_count: u32 = "RestartCount" => U32,
        uptime_s: u64 = "Uptime" => U64,
        time: WireTime = "Time" => TypeDesc::Struct(&TIME),
        max_senders: u16 = "MaxSenders" => U16,
        max_receivers: u16 = "MaxReceivers" => U16,
        max_channels_per_send: u16 = "MaxChannelsPerSend" => U16,
        history_size: u16 = "HistorySize" => U16,
    }
}

wire! {
    /// One receiver's fine state, in GetStates and the States property.
    StateEntry, STATE, "AnywayState" {
        endpoint: u32 = "EndpointID" => U32,
        /// `numbers::fine`.
        fine: u8 = "FineState" => U8,
        /// `numbers::flags`.
        flags: u16 = "Flags" => BITS,
        name: String = "StreamName" => TEXT,
        /// Empty when not known.
        identity: String = "Identity" => TEXT,
        /// Milliseconds since 1970; 0 never.
        last_heard_unix_ms: u64 = "LastHeard" => U64,
        /// Milliseconds; 0 not known.
        delay_ms: f32 = "Delay" => F32,
    }
}

wire! {
    /// One send's state, in GetSendStates and the SendStates property.
    SendStateEntry, SEND_STATE, "AnywaySendState" {
        endpoint: u32 = "EndpointID" => U32,
        /// `numbers::send_fine`.
        fine: u8 = "FineState" => U8,
        /// `numbers::send_flags`.
        flags: u16 = "Flags" => BITS,
        name: String = "StreamName" => TEXT,
        uid: String = "Uid" => TEXT,
        /// `a.b.c.d:port`.
        destination: String = "Destination" => TEXT,
        /// Packets sent since the send last opened.
        sent: u64 = "Sent" => U64,
    }
}

wire! {
    /// One state of the device, in GetDeviceStates and the DeviceStates
    /// property.
    DeviceStateEntry, DEVICE_STATE, "AnywayDeviceState" {
        /// `numbers::device_state`.
        code: u16 = "Code" => U16,
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// The engine's trusted-leader list (AnywayEngine, class version 3):
    /// whether it is on, and the grandmasters it lets lead, by clock
    /// identity (`00-1D-C1-FF-FE-12-34-56`). Off (the default) carries no
    /// list.
    TrustedLeadersEntry, TRUSTED_LEADERS, "AnywayTrustedLeaders" {
        on: bool = "On" => BOOL,
        leaders: Vec<String> = "Leaders" => TypeDesc::List(&TEXT),
    }
}

wire! {
    /// The step the engine's step guard holds (AnywayEngine, class version
    /// 3): whether one is held, and how far the grandmaster's time moved,
    /// new minus old, in nanoseconds (0 when none).
    HeldStepEntry, HELD_STEP, "AnywayHeldStep" {
        held: bool = "Held" => BOOL,
        by_ns: i64 = "By" => I64,
    }
}

wire! {
    /// The PTP clock as it runs. A field whose bit in `known`
    /// (`numbers::clock_known`) is clear reads 0 or empty: unknown.
    ClockEntry, CLOCK, "AnywayClock" {
        domain: u8 = "Domain" => U8,
        /// `numbers::clock_role`.
        role: u8 = "Role" => U8,
        locked: bool = "Locked" => BOOL,
        known: u16 = "Known" => BITS,
        leader_identity: String = "LeaderIdentity" => TEXT,
        leader_priority1: u8 = "LeaderPriority1" => U8,
        leader_class: u8 = "LeaderClass" => U8,
        leader_accuracy: u8 = "LeaderAccuracy" => U8,
        leader_variance: u16 = "LeaderVariance" => U16,
        own_identity: String = "OwnIdentity" => TEXT,
        own_priority1: u8 = "OwnPriority1" => U8,
        own_priority2: u8 = "OwnPriority2" => U8,
        own_class: u8 = "OwnClass" => U8,
        own_accuracy: u8 = "OwnAccuracy" => U8,
        own_variance: u16 = "OwnVariance" => U16,
        offset_ns: i64 = "Offset" => I64,
        jitter_ns: i64 = "Jitter" => I64,
        steadiness: u16 = "Steadiness" => U16,
        /// 1 software, 2 hardware.
        timestamping: u8 = "Timestamping" => U8,
    }
}

wire! {
    /// GetClock's answer and the Clock property: the clock as it runs, then
    /// the settings kept.
    DeviceClockEntry, DEVICE_CLOCK, "AnywayDeviceClock" {
        clock: ClockEntry = "Clock" => TypeDesc::Struct(&CLOCK),
        priority1: u8 = "Priority1" => U8,
        priority2: u8 = "Priority2" => U8,
        never_lead: bool = "NeverLead" => BOOL,
    }
}

wire! {
    /// One history line, in GetHistory and the HistoryAdded event.
    HistoryEntry, HISTORY_LINE, "AnywayHistoryLine" {
        seq: u64 = "Sequence" => U64,
        time: WireTime = "Time" => TypeDesc::Struct(&TIME),
        /// The endpoint it is about; 0 the device.
        endpoint: u32 = "EndpointID" => U32,
        line: String = "Line" => TEXT,
        source: SourceEntry = "Source" => TypeDesc::Struct(&SOURCE),
    }
}

impl From<&HistoryLine> for HistoryEntry {
    fn from(l: &HistoryLine) -> HistoryEntry {
        HistoryEntry {
            seq: l.seq,
            time: l.time.clone().into(),
            endpoint: l.endpoint,
            line: l.line.clone(),
            source: (&l.source).into(),
        }
    }
}

impl HistoryEntry {
    /// The line without who made the change and from where (the source's
    /// name, principal ID and peer): what a session below Operator, and
    /// every HistoryAdded event, is given. The kind and the way in stay.
    pub(crate) fn without_who(mut self) -> HistoryEntry {
        self.source.principal = String::new();
        self.source.name = String::new();
        self.source.peer = String::new();
        self
    }

    /// Its encoded length.
    pub(crate) fn wire_len(&self) -> usize {
        let s = &self.source;
        8 + (1 + 8 + 4 + 1)
            + 4
            + 2
            + self.line.len()
            + 1
            + (2 + s.principal.len())
            + (2 + s.name.len())
            + 1
            + (2 + s.peer.len())
    }
}

wire! {
    /// GetMyAccess's answer.
    AccessEntry, ACCESS, "AnywayAccess" {
        /// `numbers::access_role`.
        role: u8 = "Role" => U8,
        /// `numbers::source_kind`.
        principal_kind: u8 = "PrincipalKind" => U8,
        principal_name: String = "PrincipalName" => TEXT,
        /// The device lock (state bit 1).
        locked: bool = "Locked" => BOOL,
    }
}

wire! {
    /// One endpoint's latency, in GetLatencies.
    LatencyEntry, LATENCY, "AnywayLatency" {
        endpoint: u32 = "EndpointID" => U32,
        /// `numbers::latency_kind`.
        kind: u8 = "Kind" => U8,
        /// Microseconds.
        us: u32 = "Microseconds" => U32,
    }
}

wire! {
    /// One phantom switch's power-loss restore flag.
    PowerLossEntry, POWER_LOSS, "AnywayPowerLossRestore" {
        ono: u32 = "ONo" => U32,
        restore: bool = "Restore" => BOOL,
    }
}

wire! {
    /// One stream seen announced, in GetStreamsSeen.
    StreamSeenEntry, STREAM_SEEN, "AnywayStreamSeen" {
        name: String = "Name" => TEXT,
        /// The address in its origin, `a.b.c.d`.
        origin: String = "Origin" => TEXT,
        session_id: u64 = "SessionID" => U64,
        /// The address it was heard from, `a.b.c.d`.
        host: String = "Host" => TEXT,
        /// `a.b.c.d:port`.
        destination: String = "Destination" => TEXT,
        channels: u16 = "Channels" => U16,
        encoding: String = "Encoding" => TEXT,
        sample_rate: u32 = "SampleRate" => U32,
        packet_time_us: u32 = "PacketTime" => U32,
        /// One of this device's own sends.
        own: bool = "Own" => BOOL,
    }
}

wire! {
    /// One device found by DNS-SD, in GetDevicesFound.
    FoundDeviceEntry, FOUND_DEVICE, "AnywayFoundDevice" {
        name: String = "Name" => TEXT,
        /// `ws://a.b.c.d:port/path`; empty when it offers none.
        ws_url: String = "WebSocketURL" => TEXT,
        /// `a.b.c.d:port`, OCP.1 over TCP; empty when it offers none.
        address: String = "Address" => TEXT,
        /// Its TXT `aid=`; zero when it has none.
        aid: [u8; 16] = "DeviceID" => AID,
        /// Its TXT `caps=`; 0 when it has none.
        caps: u32 = "Capabilities" => U32,
    }
}

wire! {
    /// One alert raised now, in GetAlerts and the Alerts property.
    AlertEntry, ALERT, "AnywayAlert" {
        seq: u64 = "Sequence" => U64,
        kind: u8 = "Kind" => U8,
        /// 1 warn, 2 fail.
        level: u8 = "Level" => U8,
        endpoint: u32 = "EndpointID" => U32,
        since: WireTime = "Since" => TypeDesc::Struct(&TIME),
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// An alert acknowledged as its text read (AnywayEngine class version
    /// 2), in GetAcknowledgedAlerts and the AcknowledgedAlerts property.
    AcknowledgedAlertEntry, ACKNOWLEDGED_ALERT, "AnywayAcknowledgedAlert" {
        seq: u64 = "Sequence" => U64,
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// One detail of a part: what stands in one place of its sentence.
    DetailEntry, DETAIL, "AnywayDetail" {
        /// The place, from 0 in the order the message's description gives
        /// them. The same slot several times is a list, in order.
        slot: u8 = "Slot" => U8,
        /// `numbers::detail_kind`.
        kind: u8 = "Kind" => U8,
        /// Kinds 3 to 5; else 0.
        number: i64 = "Number" => I64,
        /// Kinds 1 and 2, as they are: not cleaned; else empty.
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// One sentence of an alert: the engine's number of the message, and
    /// its details.
    PartEntry, PART, "AnywayPart" {
        message: u16 = "Message" => U16,
        details: Vec<DetailEntry> = "Details" => TypeDesc::List(&TypeDesc::Struct(&DETAIL)),
    }
}

wire! {
    /// What an alert says, as numbers and details (AnywayEngine class
    /// version 5), in GetAlertDetails. Of the alert in GetAlerts whose
    /// Sequence and Text are both the same, and of no other.
    AlertDetailsEntry, ALERT_DETAILS, "AnywayAlertDetails" {
        seq: u64 = "Sequence" => U64,
        text: String = "Text" => TEXT,
        /// At least one; the first one's sentence includes the headline.
        parts: Vec<PartEntry> = "Parts" => TypeDesc::List(&TypeDesc::Struct(&PART)),
    }
}

wire! {
    /// What one text of the device says, as numbers and details
    /// (AnywayDevice class version 4), in GetTextDetails.
    TextDetailsEntry, TEXT_DETAILS, "AnywayTextDetails" {
        /// None: the device has no number for it.
        parts: Vec<PartEntry> = "Parts" => TypeDesc::List(&TypeDesc::Struct(&PART)),
    }
}

wire! {
    /// Why a change was refused, as the host says it.
    ReasonEntry, REASON, "AnywayReason" {
        /// In English; empty: the status is all there is.
        text: String = "Text" => TEXT,
        parts: Vec<PartEntry> = "Parts" => TypeDesc::List(&TypeDesc::Struct(&PART)),
    }
}

wire! {
    /// The session's last command that was refused (AnywayDevice class
    /// version 4), in GetRefusal; all zero and empty when none was.
    RefusalEntry, REFUSAL, "AnywayRefusal" {
        /// The object it was for, and its method.
        ono: u32 = "ONo" => U32,
        level: u16 = "MethodLevel" => U16,
        index: u16 = "MethodIndex" => U16,
        /// The OcaStatus it was answered with.
        status: u8 = "Status" => U8,
        reason: ReasonEntry = "Reason" => TypeDesc::Struct(&REASON),
    }
}

wire! {
    /// The events' cutoff (AnywayEngine class version 2), in
    /// GetEventsCleared and the EventsCleared property: the newest event
    /// when they were last cleared, its sequence number and time; all zero
    /// when they never were.
    EventsClearedEntry, EVENTS_CLEARED, "AnywayEventsCleared" {
        seq: u64 = "Sequence" => U64,
        time: WireTime = "Time" => TypeDesc::Struct(&TIME),
    }
}

wire! {
    /// One receiver's health, in GetHealth.
    LinkHealthEntry, LINK_HEALTH, "AnywayLinkHealth" {
        endpoint: u32 = "EndpointID" => U32,
        grade: u8 = "Grade" => U8,
        known: u16 = "Known" => BITS,
        lost: u64 = "Lost" => U64,
        late: u64 = "Late" => U64,
        resyncs: u64 = "Resyncs" => U64,
        missing_seconds: u64 = "MissingSeconds" => U64,
        headroom_ms: f32 = "Headroom" => F32,
        missing_total: u64 = "MissingTotal" => U64,
    }
}

wire! {
    /// GetHealth's answer.
    HealthEntry, HEALTH, "AnywayHealth" {
        known: u16 = "Known" => BITS,
        path_delay_ns: i64 = "PathDelay" => I64,
        offset_min_ns: i64 = "OffsetMin" => I64,
        offset_max_ns: i64 = "OffsetMax" => I64,
        jitter_min_ns: i64 = "JitterMin" => I64,
        jitter_max_ns: i64 = "JitterMax" => I64,
        leader_changes: u64 = "LeaderChanges" => U64,
        links: Vec<LinkHealthEntry> = "Links" => TypeDesc::List(&TypeDesc::Struct(&LINK_HEALTH)),
    }
}

wire! {
    /// One point of the clock's history, in GetClockHistory.
    ClockPointEntry, CLOCK_POINT, "AnywayClockPoint" {
        time: WireTime = "Time" => TypeDesc::Struct(&TIME),
        role: u8 = "Role" => U8,
        locked: bool = "Locked" => BOOL,
        known: u16 = "Known" => BITS,
        offset_ns: i64 = "Offset" => I64,
        path_delay_ns: i64 = "PathDelay" => I64,
        jitter_ns: i64 = "Jitter" => I64,
        leader: String = "Leader" => TEXT,
    }
}

wire! {
    /// One event of the event log, in GetEvents and the EventAdded event.
    EventEntry, EVENT, "AnywayEvent" {
        seq: u64 = "Sequence" => U64,
        time: WireTime = "Time" => TypeDesc::Struct(&TIME),
        /// The version of the kinds' numbering.
        version: u8 = "Version" => U8,
        kind: u16 = "Kind" => U16,
        endpoint: u32 = "EndpointID" => U32,
        source: SourceEntry = "Source" => TypeDesc::Struct(&SOURCE),
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// The outputs one sound device of the engine's computer has, a run of
    /// output ports, in GetOutputGroups.
    OutputGroupEntry, OUTPUT_GROUP, "AnywayOutputGroup" {
        /// The port number of its first output; the others follow it.
        first: u16 = "First" => U16,
        channels: u16 = "Channels" => U16,
        /// 0 the engine's card, 1 the output the computer uses (Speakers),
        /// 2 another output.
        kind: u8 = "Kind" => U8,
        name: String = "Name" => TEXT,
        /// The device it is now, where that can change (kind 1); else empty.
        now: String = "Now" => TEXT,
        /// 0 ready, 1 open, 2 not here, 3 could not be opened. In 2 and 3
        /// what is routed to it is silent, and is played nowhere else.
        state: u8 = "State" => U8,
        /// Kind 1: the output the computer uses now, where MoveSpeakers
        /// takes it: its name, and the engine's ID of it. Both empty where
        /// there is none.
        next: String = "Next" => TEXT,
        next_id: String = "NextID" => TEXT,
    }
}

wire! {
    /// The source of a Dante line's channel: a stream by its name and by
    /// whose it is, and the channel of it. A `channel` of 0 with nothing
    /// else is no source.
    DanteSourceEntry, DANTE_SOURCE, "AnywayDanteSource" {
        stream: String = "Stream" => TEXT,
        /// The address in the stream's `o=` line, `a.b.c.d`; empty when it
        /// is not known.
        origin: String = "Origin" => TEXT,
        session: u64 = "Session" => U64,
        /// From 1.
        channel: u16 = "Channel" => U16,
    }
}

wire! {
    /// One channel of a Dante line, in its order: its source, and whether
    /// that is sent on.
    DanteChannelEntry, DANTE_CHANNEL, "AnywayDanteChannel" {
        source: DanteSourceEntry = "Source" => TypeDesc::Struct(&DANTE_SOURCE),
        /// `numbers::dante_source`.
        state: u8 = "State" => U8,
        /// Why it is silent, in the engine's words; for one that is sent,
        /// what is in doubt of it (it may be another device). Else empty.
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// The Dante receiver a line is for, as a person chose it: its device
    /// ID (the 8 bytes Dante announces, then 8 zero bytes), its name and
    /// model then.
    DanteReceiverEntry, DANTE_RECEIVER, "AnywayDanteReceiver" {
        device_id: [u8; 16] = "DeviceID" => AID,
        name: String = "Name" => TEXT,
        model: String = "Model" => TEXT,
    }
}

wire! {
    /// One Dante line: a stream of a fixed address and session that one
    /// Dante receiver is subscribed to once.
    DanteLineEntry, DANTE_LINE, "AnywayDanteLine" {
        uid: [u8; 16] = "UID" => AID,
        /// The number in its name.
        number: u16 = "Number" => U16,
        /// As announced.
        name: String = "Name" => TEXT,
        group: String = "Group" => TEXT,
        port: u16 = "Port" => U16,
        /// 1 to 8 of them.
        channels: Vec<DanteChannelEntry> = "Channels" => TypeDesc::List(&TypeDesc::Struct(&DANTE_CHANNEL)),
        receiver: DanteReceiverEntry = "Receiver" => TypeDesc::Struct(&DANTE_RECEIVER),
        paired: WireTime = "Paired" => TypeDesc::Struct(&TIME),
        /// `numbers::dante_receiver`: what is seen of the receiver on the
        /// network. Whether it plays the line is never known.
        receiver_state: u8 = "ReceiverState" => U8,
        /// The device that answers to the receiver's name now, where it is
        /// another (state 3): what AcceptDanteReceiver takes. Else zeros.
        heard: [u8; 16] = "Heard" => AID,
        /// How often persons changed this line, on all computers.
        changes: u64 = "Changes" => U64,
        /// `numbers::dante_line`.
        state: u8 = "State" => U8,
        /// `numbers::dante_line_flags`.
        flags: u16 = "Flags" => BITS,
        /// Why its receiver hears nothing of it, in the engine's words;
        /// empty when it is sent, by this engine or by another computer.
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// A computer that may carry the Dante lines.
    DanteCarrierEntry, DANTE_CARRIER, "AnywayDanteCarrier" {
        device_id: [u8; 16] = "DeviceID" => AID,
        name: String = "Name" => TEXT,
        /// `numbers::dante_carrier`.
        state: u8 = "State" => U8,
    }
}

wire! {
    /// GetDanteLines' answer: the system's Dante lines as this engine has
    /// them, a page of them.
    DanteLinesEntry, DANTE_LINES, "AnywayDanteLines" {
        /// Made at random with the system's first line; zeros before.
        system: [u8; 16] = "System" => AID,
        /// The delay of every line, in milliseconds.
        delay_ms: u16 = "Delay" => U16,
        /// The computers that may carry the lines, first to last.
        chain: Vec<DanteCarrierEntry> = "Chain" => TypeDesc::List(&TypeDesc::Struct(&DANTE_CARRIER)),
        /// The most lines this engine can carry.
        max_lines: u16 = "MaxLines" => U16,
        /// For how many seconds more AddDanteLine is refused
        /// (ProcessingFailed): other systems' lines are looked for first.
        wait: u16 = "Wait" => U16,
        /// How many lines there are, on this page or not.
        total: u32 = "Total" => U32,
        /// Raised by one whenever anything of the lines changes, as the
        /// property DanteLines says it.
        generation: u32 = "Generation" => U32,
        /// Those of the page asked for, in the engine's order.
        lines: Vec<DanteLineEntry> = "Lines" => TypeDesc::List(&TypeDesc::Struct(&DANTE_LINE)),
        /// Why this engine carries none of them, in its words; else empty.
        text: String = "Text" => TEXT,
    }
}

mod shapes;
pub use shapes::*;

wire! {
    /// One channel of a Dante output block, in its order (class version 7):
    /// its label, its source, and whether that is sent on.
    DanteBlockChannelEntry, DANTE_BLOCK_CHANNEL, "AnywayDanteBlockChannel" {
        /// A person's name for it; may be empty.
        label: String = "Label" => TEXT,
        source: DanteSourceEntry = "Source" => TypeDesc::Struct(&DANTE_SOURCE),
        /// `numbers::dante_source`.
        state: u8 = "State" => U8,
        /// Why it is silent or late, in the engine's words; for one that
        /// is sent, what is in doubt of it. Else empty.
        text: String = "Text" => TEXT,
        /// How late its source arrives at the engine that sends the block,
        /// in milliseconds; 0: not measured.
        late_ms: u16 = "Late" => U16,
    }
}

wire! {
    /// One Dante output block (class version 7): one stream of a fixed
    /// address, session and size, which a Dante receiver subscribes to as
    /// one device, sent by one engine at a time.
    DanteBlockEntry, DANTE_BLOCK, "AnywayDanteBlock" {
        uid: [u8; 16] = "UID" => AID,
        /// The number of its stream.
        number: u16 = "Number" => U16,
        /// A person's name for it, which is its session's name.
        name: String = "Name" => TEXT,
        group: String = "Group" => TEXT,
        port: u16 = "Port" => U16,
        /// 1 to 8 of them.
        channels: Vec<DanteBlockChannelEntry> = "Channels" => TypeDesc::List(&TypeDesc::Struct(&DANTE_BLOCK_CHANNEL)),
        /// 5 or 10.
        delay_ms: u16 = "Delay" => U16,
        /// The engine that sends it while it is heard, by its device ID.
        home: [u8; 16] = "Home" => AID,
        /// The engine heard sending it now; zeros: none heard.
        sender: [u8; 16] = "Sender" => AID,
        /// How often persons changed this block, on all engines.
        changes: u64 = "Changes" => U64,
        /// `numbers::dante_line`.
        state: u8 = "State" => U8,
        /// `numbers::dante_line_flags`.
        flags: u16 = "Flags" => BITS,
        /// Why nothing of it is sent, in the engine's words; empty when it
        /// is sent, by this engine or by another.
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// An engine that may send the Dante output blocks (class version 7).
    DanteEngineEntry, DANTE_ENGINE, "AnywayDanteEngine" {
        device_id: [u8; 16] = "DeviceID" => AID,
        name: String = "Name" => TEXT,
        /// `numbers::dante_engine_kind`.
        kind: u8 = "Kind" => U8,
        /// `numbers::dante_rank`.
        rank: u8 = "Rank" => U8,
        /// `numbers::dante_carrier`.
        state: u8 = "State" => U8,
        /// How many blocks it sends now.
        sends: u16 = "Sends" => U16,
        /// The most blocks it can send, and the most channels in all.
        max_blocks: u16 = "MaxBlocks" => U16,
        max_channels: u16 = "MaxChannels" => U16,
    }
}

wire! {
    /// GetDanteBlocks' answer: the system's Dante output blocks as this
    /// engine has them, a page of them (class version 7).
    DanteBlocksEntry, DANTE_BLOCKS, "AnywayDanteBlocks" {
        /// Made at random with the system's first block; zeros before.
        system: [u8; 16] = "System" => AID,
        /// The engines that may send the blocks, first to last.
        chain: Vec<DanteEngineEntry> = "Chain" => TypeDesc::List(&TypeDesc::Struct(&DANTE_ENGINE)),
        /// For how many seconds more AddDanteBlock is refused
        /// (ProcessingFailed): other systems' blocks are looked for first.
        wait: u16 = "Wait" => U16,
        /// How many blocks there are, on this page or not.
        total: u32 = "Total" => U32,
        /// Raised by one whenever anything of the blocks changes, as the
        /// property DanteBlocks says it.
        generation: u32 = "Generation" => U32,
        /// Those of the page asked for, in the engine's order.
        blocks: Vec<DanteBlockEntry> = "Blocks" => TypeDesc::List(&TypeDesc::Struct(&DANTE_BLOCK)),
        /// Why this engine sends none of them, in its words; else empty.
        text: String = "Text" => TEXT,
    }
}

wire! {
    /// How well one announced stream fits an engine's clock: a part of
    /// [`DantePresenceEntry`] (class version 7).
    DanteFitEntry, DANTE_FIT, "AnywayDanteFit" {
        /// The stream's name, as announced.
        stream: String = "Stream" => TEXT,
        /// `numbers::dante_fit`.
        fit: u8 = "Fit" => U8,
    }
}

wire! {
    /// GetDantePresence's answer: what another engine of the chain needs
    /// to place blocks on this one (class version 7).
    DantePresenceEntry, DANTE_PRESENCE, "AnywayDantePresence" {
        device_id: [u8; 16] = "DeviceID" => AID,
        /// `numbers::dante_engine_kind`.
        kind: u8 = "Kind" => U8,
        /// `numbers::dante_rank`.
        rank: u8 = "Rank" => U8,
        /// The most blocks it can send, and the most channels in all.
        max_blocks: u16 = "MaxBlocks" => U16,
        max_channels: u16 = "MaxChannels" => U16,
        /// The UIDs of the blocks it sends now; at most 16 are carried.
        sending: Vec<[u8; 16]> = "Sending" => TypeDesc::List(&AID),
        /// How the streams it hears fit its clock; at most 64 are carried.
        fits: Vec<DanteFitEntry> = "Fits" => TypeDesc::List(&TypeDesc::Struct(&DANTE_FIT)),
        /// Of the document it holds, and how many changes and Rebalances
        /// it has seen.
        digest: u64 = "Digest" => U64,
        changes: u64 = "Changes" => U64,
        rebalance: u64 = "Rebalance" => U64,
        /// It could send no block now, as it has no clock to send by or
        /// no wired network: none is given to it.
        cannot_send: bool = "CannotSend" => BOOL,
    }
}

/// Writes one output; `DeviceError`, with `out` as it was, when it does
/// not encode.
pub(crate) fn output<T: Encode>(
    out: &mut Vec<u8>,
    value: &T,
) -> Result<u8, anyway_control_device::model::OcaStatus> {
    let start = out.len();
    match value.encode(out) {
        Ok(()) => Ok(1),
        Err(_) => {
            out.truncate(start);
            Err(anyway_control_device::model::OcaStatus::DeviceError)
        }
    }
}

/// A paged answer: the total, the list's generation, the page.
#[cfg(feature = "engine")]
pub(crate) fn output_page<T: Encode>(
    out: &mut Vec<u8>,
    total: u32,
    generation: u32,
    items: &Vec<T>,
) -> Result<u8, anyway_control_device::model::OcaStatus> {
    let start = out.len();
    let r = total
        .encode(out)
        .and_then(|()| generation.encode(out))
        .and_then(|()| items.encode(out));
    match r {
        Ok(()) => Ok(3),
        Err(_) => {
            out.truncate(start);
            Err(anyway_control_device::model::OcaStatus::DeviceError)
        }
    }
}

/// The status for parameters that did not decode, as the device crate's
/// dispatch answers: `ParameterError` for parameters missing, `BadFormat`
/// for bytes in an invalid format (the model's `OcaStatus` meanings).
pub(crate) fn decode_status(
    e: anyway_control_device::ocp1::DecodeError,
) -> anyway_control_device::model::OcaStatus {
    use anyway_control_device::model::OcaStatus;
    match e {
        anyway_control_device::ocp1::DecodeError::ParameterCount { .. } => {
            OcaStatus::ParameterError
        }
        _ => OcaStatus::BadFormat,
    }
}
