// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The face's own model of a device: what a host keeps and reports, in
//! types of this crate only. A host that keeps its settings in another
//! form shows them in these.

use alloc::string::String;
use alloc::vec::Vec;
use core::net::Ipv4Addr;

use anyway_control_device::model::OcaTime;

use crate::numbers;

/// An endpoint's ID: a receiver's (its first path's), a second path's, or
/// a send's. The host gives them; they are unique across all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EndpointId(pub u32);

/// One of the face's own objects, for what each object keeps of its own
/// (its Label, AES70-1-2024 8.3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum FaceObject {
    /// The transport object, role `Streams`.
    Streams,
    /// The AnywayDevice object.
    Device,
    /// The AnywayEngine object.
    Engine,
}

impl FaceObject {
    /// The object's role, which is also its Label until one is set.
    pub fn role(self) -> &'static str {
        match self {
            FaceObject::Streams => crate::numbers::roles::STREAMS,
            FaceObject::Device => crate::numbers::roles::DEVICE,
            FaceObject::Engine => crate::numbers::roles::ENGINE,
        }
    }
}

/// One of the device's ports, counted from 1 in its direction: an output
/// (where received channels play) or an input (what sends take).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PortRef {
    Output(u16),
    Input(u16),
}

/// The stream a receiver follows: its session name (SDP `s=`, matched
/// exactly), the unit's identity if known, and the stream's last known
/// description, kept as it is (at most [`MAX_SDP_LEN`] bytes).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamRef {
    pub name: String,
    pub identity: Option<String>,
    pub sdp: Option<String>,
}

/// The longest description a receiver keeps.
pub const MAX_SDP_LEN: usize = 4096;

/// One entry of a receiver's map: stream channel `channel` (from 1) plays
/// on output port `output` (from 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MapEntry {
    pub channel: u16,
    pub output: u16,
}

/// A receiver's second path (ST 2022-7): its own endpoint and description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecondPath {
    pub endpoint: EndpointId,
    pub sdp: Option<String>,
}

/// What a receiver keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReceiverConfig {
    pub label: String,
    pub enabled: bool,
    /// The stream, with the first path's description.
    pub stream: StreamRef,
    pub map: Vec<MapEntry>,
    /// The redundant set it belongs to; 0 for none.
    pub redundant_set: u16,
    pub second_path: Option<SecondPath>,
}

/// A send's stored format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendFormat {
    /// As SDP names it: `L16`, `L24`.
    pub encoding: String,
    pub sample_rate: u32,
    pub frames_per_packet: u32,
}

impl Default for SendFormat {
    /// L24 at 48 kHz, 1 ms packets (AES67-2023 7.1, 7.2.1).
    fn default() -> SendFormat {
        SendFormat {
            encoding: String::from("L24"),
            sample_rate: 48_000,
            frames_per_packet: 48,
        }
    }
}

/// What a send keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenderConfig {
    /// Its session name and label.
    pub name: String,
    pub enabled: bool,
    /// Its unique ID, made by the host.
    pub uid: String,
    pub format: SendFormat,
    pub group: Ipv4Addr,
    pub port: u16,
    pub session: u32,
    /// The input ports its channels take, channel 1 first.
    pub sources: Vec<u16>,
}

/// What a controller asks of a new send. The host makes its uid, format
/// and address (taking what [`SendAt`] asks, if it reads it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewSender {
    pub name: String,
    pub enabled: bool,
    pub sources: Vec<u16>,
}

/// What a controller may ask of a send's address in its adaptation data:
/// each part left out is the host's to pick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendAt {
    pub group: Option<Ipv4Addr>,
    pub port: Option<u16>,
    pub session: Option<u32>,
}

/// A receiver's fine state. Its number is in the register
/// ([`numbers::fine`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fine {
    Disabled,
    Missing,
    Found,
    Receiving,
    Conflict,
    FormatMismatch,
    NoOutputDevice,
    NoOutputs,
    /// On, and not run: the device's limit is reached.
    Held,
}

impl Fine {
    /// The register's number.
    pub fn number(self) -> u8 {
        use numbers::fine as n;
        match self {
            Fine::Disabled => n::DISABLED,
            Fine::Missing => n::MISSING,
            Fine::Found => n::FOUND,
            Fine::Receiving => n::RECEIVING,
            Fine::Conflict => n::CONFLICT,
            Fine::FormatMismatch => n::FORMAT_MISMATCH,
            Fine::NoOutputDevice => n::NO_OUTPUT_DEVICE,
            Fine::NoOutputs => n::NO_OUTPUTS,
            Fine::Held => n::HELD,
        }
    }
}

/// What a receiver reports.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiverStatus {
    pub fine: Fine,
    /// The register's flag bits ([`numbers::flags`]).
    pub flags: u16,
    /// When a packet was last heard, in milliseconds since 1970; 0 never.
    pub last_heard_unix_ms: u64,
    /// The delay it plays at, in milliseconds; 0 not known.
    pub delay_ms: f32,
    /// Lost packets, late packets, gaps played, resyncs.
    pub counters: [u64; 4],
}

impl Default for ReceiverStatus {
    fn default() -> ReceiverStatus {
        ReceiverStatus {
            fine: Fine::Missing,
            flags: 0,
            last_heard_unix_ms: 0,
            delay_ms: 0.0,
            counters: [0; 4],
        }
    }
}

/// A send's fine state ([`numbers::send_fine`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SendFine {
    Disabled,
    Sending,
    Opening,
    NeedsWired,
    NoNetwork,
    NoClock,
    NoSource,
    SourceMissing,
    Failed,
    Unsupported,
    Conflict,
    NameConflict,
    /// On, and not sent: the device's limit is reached.
    Held,
}

impl SendFine {
    /// The register's number.
    pub fn number(self) -> u8 {
        use numbers::send_fine as n;
        match self {
            SendFine::Disabled => n::DISABLED,
            SendFine::Sending => n::SENDING,
            SendFine::Opening => n::OPENING,
            SendFine::NeedsWired => n::NEEDS_WIRED,
            SendFine::NoNetwork => n::NO_NETWORK,
            SendFine::NoClock => n::NO_CLOCK,
            SendFine::NoSource => n::NO_SOURCE,
            SendFine::SourceMissing => n::SOURCE_MISSING,
            SendFine::Failed => n::FAILED,
            SendFine::Unsupported => n::UNSUPPORTED,
            SendFine::Conflict => n::CONFLICT,
            SendFine::NameConflict => n::NAME_CONFLICT,
            SendFine::Held => n::HELD,
        }
    }
}

/// What a send reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenderStatus {
    pub fine: SendFine,
    /// The register's flag bits ([`numbers::send_flags`]).
    pub flags: u16,
    /// The description announced, while it is open.
    pub sdp: Option<String>,
    /// Sent packets, failed packets, resyncs, source gaps: since it last
    /// opened.
    pub counters: [u64; 4],
    /// Which open of the send the counters count (they start from zero at
    /// each).
    pub generation: u64,
}

impl Default for SenderStatus {
    fn default() -> SenderStatus {
        SenderStatus {
            fine: SendFine::NoNetwork,
            flags: 0,
            sdp: None,
            counters: [0; 4],
            generation: 0,
        }
    }
}

/// One state of the device as a whole: a code of the register
/// ([`numbers::device_state`]) and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceState {
    pub code: u16,
    pub text: String,
}

/// The device's PTP settings, changed by an admin (AnywayDevice 3.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSettings {
    /// 0 to 127.
    pub domain: u8,
    pub priority1: u8,
    pub priority2: u8,
    /// Never lead: do not offer to be the grandmaster (IEEE 1588-2019 9.2.2.1).
    pub never_lead: bool,
}

impl ClockSettings {
    /// A small device's defaults: domain 0, priority1 250, priority2 250,
    /// may lead as a last resort.
    pub const SMALL_DEVICE: ClockSettings = ClockSettings {
        domain: 0,
        priority1: 250,
        priority2: 250,
        never_lead: false,
    };
}

/// The device's clock as a host reports it: the clock as it runs, and the
/// settings kept. The host pushes [`Notice::Clock`] when anything but the
/// measured values (offset, jitter) changes.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockStatus {
    pub entry: crate::wire::ClockEntry,
    pub settings: ClockSettings,
}

/// One endpoint's latency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Latency {
    /// A receiver's link offset, in microseconds (a kept setting).
    LinkOffset(u32),
    /// A sender's fixed input latency, in microseconds (read-only).
    Input(u32),
}

/// The device's limits, in GetDeviceInfo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceLimits {
    pub max_senders: u16,
    pub max_receivers: u16,
    pub max_channels_per_send: u16,
    /// The most channels a received stream may have (not in GetDeviceInfo;
    /// GetMaxChannelsPerEndpoint answers it).
    pub max_channels_per_receive: u16,
    pub history_size: u16,
}

impl DeviceLimits {
    /// The core minimum of a small device: 8 senders, 8 receivers, 8
    /// channels a send and a received stream, a history of 32.
    pub const SMALL: DeviceLimits = DeviceLimits {
        max_senders: 8,
        max_receivers: 8,
        max_channels_per_send: 8,
        max_channels_per_receive: 8,
        history_size: 32,
    };
}

/// Where a time comes from ([`numbers::time_source`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum TimeSource {
    #[default]
    NotSet,
    PtpTai,
    System,
}

impl TimeSource {
    /// The register's number.
    pub fn number(self) -> u8 {
        match self {
            TimeSource::NotSet => numbers::time_source::NOT_SET,
            TimeSource::PtpTai => numbers::time_source::PTP_TAI,
            TimeSource::System => numbers::time_source::SYSTEM,
        }
    }
}

/// Now, as a host gives it: its monotonic milliseconds, and the time of
/// day with where it comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceTime {
    pub mono_ms: u64,
    pub time: OcaTime,
    pub source: TimeSource,
}

impl FaceTime {
    /// A time with no time of day: only `mono_ms`.
    pub fn mono(mono_ms: u64) -> FaceTime {
        FaceTime {
            mono_ms,
            time: OcaTime {
                negative: false,
                seconds: 0,
                nanoseconds: 0,
            },
            source: TimeSource::NotSet,
        }
    }

    /// Milliseconds since the epoch of `time` (0 when not set).
    pub fn epoch_ms(&self) -> u64 {
        if self.time.negative {
            return 0;
        }
        self.time
            .seconds
            .saturating_mul(1000)
            .saturating_add(u64::from(self.time.nanoseconds / 1_000_000))
    }
}

/// What a host tells of itself in GetDeviceInfo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceFacts {
    /// The device ID.
    pub aid: [u8; 16],
    /// Capability bits ([`numbers::caps`]).
    pub caps: u32,
    /// State bits ([`numbers::st`]).
    pub state: u32,
    pub boot_counter: u32,
    pub restart_count: u32,
    pub uptime_s: u64,
    pub limits: DeviceLimits,
    /// A firmware update is under way (the operational state reads
    /// Updating).
    pub updating: bool,
}

impl DeviceFacts {
    /// Whether capability bit `bit` is set.
    pub fn has_cap(&self, bit: u32) -> bool {
        bit < 32 && self.caps & (1 << bit) != 0
    }

    /// Whether state bit `bit` is set.
    pub fn has_state(&self, bit: u32) -> bool {
        bit < 32 && self.state & (1 << bit) != 0
    }

    /// Whether the device lock is on (state bit 1).
    pub fn locked(&self) -> bool {
        self.has_state(numbers::st::LOCKED)
    }
}

/// The device's ports: output ports (where received channels play) and
/// input ports (what sends take), each named, numbered from 1.
#[derive(Clone, Copy, Debug)]
pub struct Ports<'a> {
    pub outputs: &'a [String],
    pub inputs: &'a [String],
}

/// One system interface the control port is served on, as the host knows
/// it (AES70-3-2018 5.6.4.1 names what a controller is told of it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemInterface {
    /// The operating system's interface index.
    pub index: u32,
    /// The host name of the interface; empty when none is known.
    pub hostname: String,
    /// The interface's IP address as text (dotted decimal or colon
    /// hexadecimal), where the control port listens; empty when unknown.
    pub address: String,
    /// The length of its subnet mask in bits.
    pub prefix_len: u8,
    /// Its MAC address.
    pub mac: [u8; 6],
    /// Whether its link is up.
    pub link_up: bool,
    /// The link speed in bits per second; 0 when unknown.
    pub speed_bps: u64,
    /// Whether the link is wireless (else wired Ethernet).
    pub wireless: bool,
}

/// What the host knows of how it is controlled: the OCP.1 control port and
/// the system interfaces it is served on. The host's own words, shown by
/// the control network object; the face adds nothing to them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlNetworkFacts {
    /// The TCP port the device listens on for OCP.1; 0 when the host does
    /// not say.
    pub port: u16,
    /// The DNS-SD service (instance) name the device announces now,
    /// collision renames included; `None` when the host does not say, and
    /// the control network object then derives it from the device name.
    pub service_name: Option<String>,
    /// The system interfaces the device is served on; none when the host
    /// does not say.
    pub interfaces: Vec<SystemInterface>,
}

/// What a host reads of a description (the face does not parse SDP).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamFacts {
    /// The first stream's channels.
    pub channels: u16,
    /// The most channels of any stream in the description.
    pub widest: u16,
    pub encoding: String,
    pub sample_rate: u32,
    pub packet_time_us: u32,
}

/// What an edit made.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Applied {
    Done,
    /// The endpoint added.
    Endpoint(EndpointId),
    /// A send's new destination, `a.b.c.d:port`.
    Destination(String),
    /// The Dante line or output block added, by its UID.
    DanteLine([u8; 16]),
    /// Whose Dante document holds now (`numbers::dante_document`).
    DanteDocument(u8),
    /// What a Take did with each output, or why it did nothing.
    #[cfg(feature = "engine")]
    Take(crate::wire::TakeAnswerEntry),
}

/// Why a host refused an edit; it changed nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refused {
    /// It could not be saved.
    NotSaved,
    /// Too many of a kind (receivers, sends, paths).
    TooMany,
    /// Text the host cannot keep (empty, control characters, a name taken).
    BadText,
    /// Text or a value longer or larger than the host keeps.
    TooLong,
    /// An endpoint, port or object the host does not have.
    Unknown,
    /// A value out of its range.
    OutOfRange,
    /// The device lock is on.
    Locked,
    /// The host does not do this.
    NotImplemented,
    /// The host failed.
    Failed,
    /// What is there stands against it (a Dante line this receiver has
    /// already, say): the same again is refused again.
    InTheWay,
    /// Not yet: the same will do in a moment.
    NotYet,
}

impl Refused {
    /// The status a controller is answered.
    pub fn status(&self) -> anyway_control_device::model::OcaStatus {
        use anyway_control_device::model::OcaStatus;
        match self {
            Refused::NotSaved | Refused::Failed => OcaStatus::DeviceError,
            Refused::TooMany => OcaStatus::BufferOverflow,
            Refused::BadText => OcaStatus::ParameterError,
            Refused::TooLong | Refused::Unknown | Refused::OutOfRange => {
                OcaStatus::ParameterOutOfRange
            }
            Refused::Locked => OcaStatus::Locked,
            Refused::NotImplemented => OcaStatus::NotImplemented,
            Refused::InTheWay => OcaStatus::InvalidRequest,
            Refused::NotYet => OcaStatus::ProcessingFailed,
        }
    }
}

impl core::fmt::Display for Refused {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Refused::NotSaved => "the edit could not be saved",
            Refused::TooMany => "too many",
            Refused::BadText => "text the device cannot keep",
            Refused::TooLong => "longer or larger than the device keeps",
            Refused::Unknown => "not on this device",
            Refused::OutOfRange => "out of range",
            Refused::Locked => "the device is locked",
            Refused::NotImplemented => "not done by this device",
            Refused::Failed => "the device failed",
            Refused::InTheWay => "what is there stands against it",
            Refused::NotYet => "not yet",
        })
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Refused {}

/// What changed, for the announcer: a host pushes one when something a
/// controller sees changed, by an edit or by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Notice {
    /// The receivers' or the sends' settings (the endpoints).
    Endpoints,
    /// A receiver's or a send's status.
    Status,
    /// The capability bits, the state bits or the limits.
    DeviceInfo,
    /// The device states.
    DeviceStates,
    /// The clock, in more than its measured values.
    Clock,
    /// A history line was added.
    History,
    /// The power-loss restore flags.
    PowerLossRestore,
    /// The streams seen (AnywayEngine).
    StreamsSeen,
    /// The devices found (AnywayEngine).
    DevicesFound,
    /// The alerts (AnywayEngine).
    Alerts,
    /// An event was logged (AnywayEngine).
    Event,
    /// The output or input ports' names.
    Ports,
    /// The PTP guards: the trusted-leader list or the step held
    /// (AnywayEngine).
    ClockGuards,
    /// The Dante lines or output blocks, or the state of one
    /// (AnywayEngine).
    DanteLines,
    /// The sets kept (AnywayRoutes).
    Sets,
    /// A check's result or text, not its age alone.
    Checks,
}
