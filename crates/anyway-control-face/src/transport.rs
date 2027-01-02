// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The transport object (role `Streams`): the receivers as the input
//! endpoints of the standard class OcaMediaTransportApplication and the
//! sends as its output endpoints; the device's output ports (where received
//! channels play) and input ports (what sends take).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use anyway_control_device::generated::{
    OcaMediaTransportApplication, OcaNetworkApplication, OcaRoot,
};
use anyway_control_device::model::{
    oca_media_transport_application as mta, OcaCounter, OcaCounterSet, OcaIODirection, OcaMap,
    OcaMediaFrameFormat, OcaMediaStreamCastMode, OcaMediaStreamEndpoint,
    OcaMediaStreamEndpointCommand as Command, OcaMediaStreamEndpointState as EpState,
    OcaMediaStreamEndpointStatus, OcaMediaStreamMode, OcaMultiMap, OcaPort, OcaPortID,
    OcaSecurityType, OcaStatus, OCA_MEDIA_TRANSPORT_APPLICATION,
};
use anyway_control_device::{impl_object, Context, Grant};

use crate::adaptation::{self, Adaptation};
use crate::change::{Change, ChangeSource};
use crate::host::{with, Cell, Host};
use crate::model::{
    Applied, EndpointId, FaceObject, Fine, MapEntry, NewSender, PortRef, ReceiverConfig,
    ReceiverStatus, SendAt, SendFine, SenderConfig, SenderStatus, StreamRef,
};
use crate::numbers::{caps, error_halt, flags, MAX_SETTABLE_PORTS};

/// The roles of a receiver's counters, IDs 1 to 4.
pub const COUNTER_ROLES: [&str; 4] = ["Lost packets", "Late packets", "Gaps played", "Resyncs"];
/// The roles of a send's counters, IDs 1 to 4.
pub const SEND_COUNTER_ROLES: [&str; 4] =
    ["Sent packets", "Failed packets", "Resyncs", "Source gaps"];

/// A receiver as the face reads it.
#[derive(Clone)]
pub(crate) struct Recv {
    pub id: EndpointId,
    pub config: ReceiverConfig,
    pub status: Option<ReceiverStatus>,
}

/// A send as the face reads it.
#[derive(Clone)]
pub(crate) struct Send {
    pub id: EndpointId,
    pub config: SenderConfig,
    pub status: Option<SenderStatus>,
}

pub(crate) fn receivers(h: &dyn Host) -> Vec<Recv> {
    let mut all = Vec::new();
    h.receivers(&mut |id, config, status| {
        all.push(Recv {
            id,
            config: config.clone(),
            status: status.cloned(),
        })
    });
    all
}

pub(crate) fn senders(h: &dyn Host) -> Vec<Send> {
    let mut all = Vec::new();
    h.senders(&mut |id, config, status| {
        all.push(Send {
            id,
            config: config.clone(),
            status: status.cloned(),
        })
    });
    all
}

fn sender(h: &dyn Host, id: u32) -> Option<Send> {
    senders(h).into_iter().find(|s| s.id.0 == id)
}

/// The receiver an endpoint belongs to and which of its paths it is.
fn find(h: &dyn Host, endpoint: u32) -> Option<(Recv, usize)> {
    receivers(h).into_iter().find_map(|r| {
        if r.id.0 == endpoint {
            Some((r, 0))
        } else if r
            .config
            .second_path
            .as_ref()
            .is_some_and(|p| p.endpoint.0 == endpoint)
        {
            Some((r, 1))
        } else {
            None
        }
    })
}

/// The stream mode of an endpoint with no description.
pub fn no_stream_mode() -> OcaMediaStreamMode {
    OcaMediaStreamMode {
        frame_format: OcaMediaFrameFormat::Undefined,
        encoding_type: String::new(),
        sampling_rate: 0.0,
        channel_count: 0,
        packet_time: 0.0,
    }
}

/// A description's rate and channel count, as the host reads them; the
/// empty mode when there is none or it does not read.
fn stream_mode(h: &dyn Host, sdp: Option<&str>) -> OcaMediaStreamMode {
    match sdp.and_then(|t| h.stream_facts(t)) {
        Some(f) => OcaMediaStreamMode {
            sampling_rate: f.sample_rate as f32,
            channel_count: f.channels,
            ..no_stream_mode()
        },
        None => no_stream_mode(),
    }
}

fn output_port(index: u16) -> OcaPortID {
    OcaPortID {
        direction: OcaIODirection::Output,
        index,
    }
}

pub(crate) fn input_port(index: u16) -> OcaPortID {
    OcaPortID {
        direction: OcaIODirection::Input,
        index,
    }
}

/// The endpoint of path `path` (0 or 1) of a receiver.
fn endpoint_of(h: &dyn Host, r: &Recv, path: usize) -> OcaMediaStreamEndpoint {
    let c = &r.config;
    let (id, sdp) = match (path, &c.second_path) {
        (1, Some(p)) => (p.endpoint.0, p.sdp.clone()),
        _ => (r.id.0, c.stream.sdp.clone()),
    };
    let mut map: Vec<(u16, OcaPortID)> = c
        .map
        .iter()
        .map(|e| (e.channel, output_port(e.output)))
        .collect();
    map.sort_by_key(|(ch, p)| (*ch, p.index));
    OcaMediaStreamEndpoint {
        id_internal: id,
        id_external: c.stream.identity.clone().unwrap_or_default().into_bytes(),
        direction: OcaIODirection::Input,
        user_label: c.label.clone(),
        network_assignment_i_ds: Vec::new(),
        stream_mode_capability_i_ds: Vec::new(),
        clock_o_no: 0,
        channel_map_dynamic: true,
        channel_map: OcaMultiMap(map),
        alignment_level: 0.0,
        current_stream_mode: stream_mode(h, sdp.as_deref()),
        security_type: OcaSecurityType::None,
        stream_cast_mode: OcaMediaStreamCastMode::Unknown,
        adaptation_data: adaptation::write(&Adaptation {
            name: c.stream.name.clone(),
            identity: c.stream.identity.clone(),
            sdp,
        }),
        redundant_set_id: c.redundant_set,
    }
}

/// Where a send goes, as "a.b.c.d:port".
pub fn destination(s: &SenderConfig) -> String {
    format!("{}:{}", s.group, s.port)
}

/// A send's stream mode: its stored format and its channel count.
fn send_stream_mode(s: &SenderConfig) -> OcaMediaStreamMode {
    let f = &s.format;
    let packet_time = match f.sample_rate {
        0 => 0.0,
        rate => (f64::from(f.frames_per_packet) / f64::from(rate)) as f32,
    };
    OcaMediaStreamMode {
        frame_format: OcaMediaFrameFormat::RTP,
        encoding_type: f.encoding.clone(),
        sampling_rate: f.sample_rate as f32,
        channel_count: s.sources.len() as u16,
        packet_time,
    }
}

/// The output endpoint of a send; the description is in its adaptation
/// data while it is open. Its cast mode is Unicast when it goes to a unicast
/// address, else Multicast.
fn send_endpoint_of(s: &Send) -> OcaMediaStreamEndpoint {
    let c = &s.config;
    // A channel with no input is not in the map.
    let map = (1..).zip(&c.sources).filter(|&(_, &n)| n != 0);
    let map = map.map(|(k, &n)| (k, input_port(n)));
    OcaMediaStreamEndpoint {
        id_internal: s.id.0,
        id_external: c.uid.clone().into_bytes(),
        direction: OcaIODirection::Output,
        user_label: c.name.clone(),
        network_assignment_i_ds: Vec::new(),
        stream_mode_capability_i_ds: Vec::new(),
        clock_o_no: 0,
        channel_map_dynamic: true,
        channel_map: OcaMultiMap(map.collect()),
        alignment_level: 0.0,
        current_stream_mode: send_stream_mode(c),
        security_type: OcaSecurityType::None,
        stream_cast_mode: if c.group.is_multicast() {
            OcaMediaStreamCastMode::Multicast
        } else {
            OcaMediaStreamCastMode::Unicast
        },
        adaptation_data: adaptation::write_send(
            &c.name,
            &c.uid,
            &destination(c),
            s.status.as_ref().and_then(|st| st.sdp.as_deref()),
        ),
        redundant_set_id: 0,
    }
}

/// Every path, as input endpoints, then every send, as output endpoints,
/// in the host's order.
pub(crate) fn endpoints(h: &dyn Host) -> Vec<OcaMediaStreamEndpoint> {
    let mut all = Vec::new();
    for r in receivers(h) {
        all.push(endpoint_of(h, &r, 0));
        if r.config.second_path.is_some() {
            all.push(endpoint_of(h, &r, 1));
        }
    }
    all.extend(senders(h).iter().map(send_endpoint_of));
    all
}

/// The standard state for a fine state; a receiver with no state yet
/// reads as Missing.
pub fn status_for(fine: Option<Fine>) -> OcaMediaStreamEndpointStatus {
    let (state, error_code) = match fine.unwrap_or(Fine::Missing) {
        Fine::Disabled | Fine::NoOutputs => (EpState::NotReady, 0),
        Fine::Missing | Fine::NoOutputDevice => (EpState::Ready, 0),
        Fine::Found => (EpState::Connected, 0),
        Fine::Receiving => (EpState::Running, 0),
        Fine::Conflict => (EpState::ErrorHalt, error_halt::NAME_CONFLICT),
        Fine::FormatMismatch => (EpState::ErrorHalt, error_halt::FORMAT),
        Fine::Held => (EpState::ErrorHalt, error_halt::HELD),
    };
    OcaMediaStreamEndpointStatus { state, error_code }
}

/// The standard state for a send's fine state; a send with no state yet
/// reads as Ready.
pub fn send_status_for(fine: Option<SendFine>) -> OcaMediaStreamEndpointStatus {
    let (state, error_code) = match fine {
        Some(SendFine::Disabled) => (EpState::NotReady, 0),
        Some(SendFine::Opening) => (EpState::Connected, 0),
        Some(SendFine::Sending) => (EpState::Running, 0),
        Some(SendFine::Unsupported) => (EpState::ErrorHalt, error_halt::SEND_FORMAT),
        Some(SendFine::Conflict) => (EpState::ErrorHalt, error_halt::SEND_CONFLICT),
        Some(SendFine::NameConflict) => (EpState::ErrorHalt, error_halt::SEND_NAME),
        Some(SendFine::Held) => (EpState::ErrorHalt, error_halt::HELD),
        _ => (EpState::Ready, 0),
    };
    OcaMediaStreamEndpointStatus { state, error_code }
}

/// Each path of two reads as its receiver while it brings the stream;
/// Ready while it is down and the receiver receives on the other; a second
/// path NotReady while it is not played.
fn status_of(r: &Recv, path: usize) -> OcaMediaStreamEndpointStatus {
    let st = r.status.as_ref();
    let has = |bit: u16| st.is_some_and(|s| s.flags & bit != 0);
    let receiving = st.is_some_and(|s| s.fine == Fine::Receiving);
    match path {
        1 if has(flags::SECOND_PATH_NOT_PLAYED) => status_for(Some(Fine::Disabled)),
        0 if has(flags::FIRST_PATH_DOWN) && receiving => status_for(Some(Fine::Missing)),
        1 if has(flags::SECOND_PATH_DOWN) && receiving => status_for(Some(Fine::Missing)),
        _ => status_for(st.map(|s| s.fine)),
    }
}

pub(crate) fn statuses(h: &dyn Host) -> OcaMap<u32, OcaMediaStreamEndpointStatus> {
    let mut all = Vec::new();
    for r in receivers(h) {
        all.push((r.id.0, status_of(&r, 0)));
        if let Some(p) = &r.config.second_path {
            all.push((p.endpoint.0, status_of(&r, 1)));
        }
    }
    for s in senders(h) {
        all.push((s.id.0, send_status_for(s.status.as_ref().map(|st| st.fine))));
    }
    OcaMap(all)
}

/// The name of the output port `index`; `None` for one the device does not
/// have.
fn output_name(h: &dyn Host, index: u16) -> Option<String> {
    let first = usize::from(index).checked_sub(1)?;
    if let Some(name) = h.ports().outputs.get(first) {
        return Some(name.clone());
    }
    let mut found = None;
    h.more_outputs(&mut |n, name| {
        if n == index {
            found = Some(String::from(name));
        }
    });
    found
}

/// The numbers of the outputs the device has: the card's, then the further
/// ones ([`Host::more_outputs`]).
fn output_numbers(h: &dyn Host) -> BTreeSet<u16> {
    let card = u16::try_from(h.ports().outputs.len()).unwrap_or(u16::MAX);
    let mut all: BTreeSet<u16> = (1..=card).collect();
    h.more_outputs(&mut |n, _| {
        all.insert(n);
    });
    all
}

/// A receiver's channel map as the face's, every port checked against the
/// outputs and every channel against the most a stream may have.
pub(crate) fn to_map(
    map: &OcaMultiMap<u16, OcaPortID>,
    h: &dyn Host,
    max_channels: u16,
) -> Result<Vec<MapEntry>, OcaStatus> {
    // (Made once: a map of thousands of entries asks for it for each.)
    let outputs = output_numbers(h);
    map.0
        .iter()
        .map(|(channel, p)| {
            let known = p.direction == OcaIODirection::Output && outputs.contains(&p.index);
            if !known || !(1..=max_channels).contains(channel) {
                return Err(OcaStatus::ParameterOutOfRange);
            }
            Ok(MapEntry {
                output: p.index,
                channel: *channel,
            })
        })
        .collect()
}

/// A send's channel map as its sources: channels 1 to n, each once, n at
/// most `max`, each port an input of the device; else ParameterOutOfRange.
/// With `gaps`, a channel before the last may be missing: its source is 0.
pub(crate) fn sources_of(
    map: &OcaMultiMap<u16, OcaPortID>,
    inputs: usize,
    max: u16,
    gaps: bool,
) -> Result<Vec<u16>, OcaStatus> {
    let mut entries: Vec<(u16, OcaPortID)> = map.0.clone();
    entries.sort_by_key(|(channel, _)| *channel);
    let n = usize::from(entries.last().map_or(0, |(channel, _)| *channel));
    let once = entries.windows(2).all(|w| w[0].0 != w[1].0);
    let covered = once
        && entries.first().is_some_and(|(channel, _)| *channel != 0)
        && (gaps || n == entries.len());
    let known = entries.iter().all(|(_, p)| {
        p.direction == OcaIODirection::Input && p.index >= 1 && usize::from(p.index) <= inputs
    });
    if n == 0 || n > usize::from(max) || !covered || !known {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    let mut sources = alloc::vec![0; n];
    for (channel, p) in entries {
        sources[usize::from(channel) - 1] = p.index;
    }
    Ok(sources)
}

/// What AddEndpoint asks of a send's address: read from its adaptation
/// data only for a host that takes it (else empty, the data not read), and
/// refused as the format says.
pub fn requested_at(data: &[u8], read: bool) -> Result<SendAt, OcaStatus> {
    if !read || data.is_empty() {
        return Ok(SendAt::default());
    }
    match adaptation::parse_send(data) {
        Ok(a) => Ok(a.at),
        Err(adaptation::SendDataError::Malformed(_)) => Err(OcaStatus::ParameterError),
        Err(adaptation::SendDataError::OutOfRange(_)) => Err(OcaStatus::ParameterOutOfRange),
    }
}

/// What AddEndpoint asks of a send's address for a host that takes only a
/// unicast one ([`Host::takes_unicast_send_address`]): the unicast address
/// and its port, when the text asks for one; else nothing, whatever the
/// text (another format, a multicast group, a port or session id: not the
/// host's to take, and not refused, as for a host that reads no address).
/// Text that asks for a unicast address (a `group:` line naming an IPv4
/// address that is not multicast, under the format's first line) is read
/// as `anyway-route-send 1` and refused as [`requested_at`] refuses it.
pub fn requested_unicast(data: &[u8]) -> Result<SendAt, OcaStatus> {
    if data.is_empty() {
        return Ok(SendAt::default());
    }
    match adaptation::parse_send(data) {
        Ok(a) => Ok(match a.at.group.filter(|g| !g.is_multicast()) {
            Some(group) => SendAt {
                group: Some(group),
                port: a.at.port,
                session: None,
            },
            None => SendAt::default(),
        }),
        Err(_) if !adaptation::asks_unicast(data) => Ok(SendAt::default()),
        Err(adaptation::SendDataError::Malformed(_)) => Err(OcaStatus::ParameterError),
        Err(adaptation::SendDataError::OutOfRange(_)) => Err(OcaStatus::ParameterOutOfRange),
    }
}

/// Where SetEndpointAdaptationData asks a send to go: `anyway-route-send
/// 1` with a multicast group, a port or both, and the send's own name.
fn moved_to(send: &Send, data: &[u8]) -> Result<SendAt, OcaStatus> {
    if data.is_empty() {
        return Err(OcaStatus::ParameterError);
    }
    let at = requested_at(data, true)?;
    let named = adaptation::parse_send(data).is_ok_and(|a| a.name == send.config.name);
    // Its session stays: it is not read back here, so none may be given.
    if !named || at.session.is_some() || (at.group.is_none() && at.port.is_none()) {
        return Err(OcaStatus::ParameterError);
    }
    if at.group.is_some_and(|g| !g.is_multicast()) {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    Ok(at)
}

/// The longest keep-alive interval a session asking for a send to a
/// unicast address may have set, in ms: the send is the session's, and a
/// session is closed after three silent intervals, so a phone that is gone
/// stops being sent to within 30 s. The face checks it when the send is
/// asked for. A session may raise its keep-alive, or turn it off, later
/// (AES70-3-2024 8.4.3.1.2), and the face is not told: the host that takes
/// such sends reads `Device::keep_alive_ms` for the send's session as it
/// runs and ends the send when the interval is no longer within this, as
/// it does when the session is gone.
pub const UNICAST_SEND_KEEP_ALIVE_MS: u64 = 10_000;

/// Whether the session holding `grant` (None: the device's own code) may
/// ask for a send to `at`: any multicast group, or none; a unicast address
/// only when it is the session's own peer address (IPv4, or IPv4-mapped
/// IPv6), unless the session may administer the device. Else
/// `PermissionDenied`: a send aimed at another host would make the device a
/// reflector, as a Lightweight notification would (the same rule).
pub(crate) fn may_aim_send(grant: Option<&Grant>, at: &SendAt) -> Result<(), OcaStatus> {
    let Some(to) = at.group.filter(|g| !g.is_multicast()) else {
        return Ok(());
    };
    let Some(grant) = grant else {
        return Ok(());
    };
    let own = grant
        .peer
        .is_some_and(|p| p.ip().to_canonical() == core::net::IpAddr::V4(to));
    if own || grant.role.meets(anyway_control_device::Need::Administer) {
        Ok(())
    } else {
        Err(OcaStatus::PermissionDenied)
    }
}

/// A description longer than a receiver keeps, or of a stream with more
/// channels than it takes: ParameterOutOfRange. Such a stream is never
/// joined; it is refused here rather than stored.
fn check_stream(h: &dyn Host, sdp: Option<&str>) -> Result<(), OcaStatus> {
    let Some(text) = sdp else { return Ok(()) };
    if text.len() > crate::model::MAX_SDP_LEN {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    let max = h.info().limits.max_channels_per_receive;
    if h.stream_facts(text).is_some_and(|f| f.widest > max) {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    Ok(())
}

/// The face's checks of every change, then the host's hook, then the host:
/// the session's role must meet the change's need, and the hook must allow
/// it.
pub(crate) fn submit(
    h: &mut dyn Host,
    src: &ChangeSource,
    change: Change,
) -> Result<Applied, OcaStatus> {
    permit(h, src, &change)?;
    let now = h.now();
    h.apply(now, src, change).map_err(|r| r.status())
}

/// The Label of `object`: the host's, else its role.
pub(crate) fn label_of(h: &dyn Host, object: FaceObject) -> String {
    h.object_label(object)
        .unwrap_or_else(|| object.role().to_string())
}

/// SetLabel on one of the face's objects (AES70-1-2024 8.3.2: every
/// object but a manager has a writable Label): at most `MAX_TEXT_LEN`
/// bytes (ParameterOutOfRange past it), then the checks of every change,
/// then the host, which saves it. `PropertyChanged` for `property` is
/// raised when the Label read back differs from the one before.
pub(crate) fn set_object_label(
    cell: &dyn crate::host::DynCell,
    cx: &mut Context<'_>,
    object: FaceObject,
    label: String,
    property: anyway_control_device::model::PropertyId,
) -> Result<(), OcaStatus> {
    if label.len() > anyway_control_device::MAX_TEXT_LEN {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    let src = ChangeSource::of(cx.grant());
    let (before, after) = with(cell, |h| {
        let before = label_of(&*h, object);
        submit(h, &src, Change::SetObjectLabel { object, label })?;
        Ok::<_, OcaStatus>((before, label_of(&*h, object)))
    })?;
    if before != after {
        cx.property_changed(property, &after);
    }
    Ok(())
}

/// The two checks before a change: the session's role meets its need, then
/// the host's authorize hook.
pub(crate) fn permit(h: &dyn Host, src: &ChangeSource, change: &Change) -> Result<(), OcaStatus> {
    if !src.grant.role.meets(change.need()) {
        return Err(OcaStatus::PermissionDenied);
    }
    h.authorize(src, change).map_err(|r| r.status())
}

/// What an endpoint ID names.
#[derive(Clone, Copy)]
enum Target {
    /// A receiver, by its first path's endpoint, which is the receiver's
    /// own: what is set through it is set for the receiver.
    Receiver(EndpointId),
    /// The second path of a redundant set. It is not the receiver: its
    /// state, label and map are the receiver's and are not set through
    /// it, so that a command meant for one leg never changes the other.
    SecondPath {
        /// Whether the receiver it belongs to is enabled.
        enabled: bool,
    },
    Send(EndpointId),
}

fn target(h: &dyn Host, endpoint: u32) -> Result<Target, OcaStatus> {
    if sender(h, endpoint).is_some() {
        return Ok(Target::Send(EndpointId(endpoint)));
    }
    match find(h, endpoint) {
        Some((r, 0)) => Ok(Target::Receiver(r.id)),
        Some((r, _)) => Ok(Target::SecondPath {
            enabled: r.config.enabled,
        }),
        None => Err(OcaStatus::ParameterOutOfRange),
    }
}

/// Text a controller gives that the device keeps and writes into
/// adaptation data (a stream's name, a unit's identity, a label): no
/// control character (ParameterError), so that it cannot add lines, and at
/// most `MAX_TEXT_LEN` bytes (ParameterOutOfRange).
pub(crate) fn check_text(text: &str) -> Result<(), OcaStatus> {
    if text.chars().any(char::is_control) {
        return Err(OcaStatus::ParameterError);
    }
    if text.len() > anyway_control_device::MAX_TEXT_LEN {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    Ok(())
}

/// What a reset subtracts from an endpoint's counters.
#[derive(Clone, Copy)]
struct Offset {
    values: [u64; 4],
    /// The send's open the values were counted in (0 for a receiver).
    generation: u64,
}

impl Offset {
    /// None, for every counter, when the counters are of another open;
    /// none, for one counter, when it reads below its offset. So a counter
    /// falls only at a reset or a reopen.
    fn now(self, raw: &Raw) -> [u64; 4] {
        if raw.generation != self.generation {
            return [0; 4];
        }
        let mut off = self.values;
        for (o, r) in off.iter_mut().zip(raw.values) {
            if r < *o {
                *o = 0;
            }
        }
        off
    }
}

/// An endpoint's counters as the host counts them.
struct Raw {
    values: [u64; 4],
    roles: [&'static str; 4],
    generation: u64,
}

fn raw_counters(h: &dyn Host, endpoint: u32) -> Result<Raw, OcaStatus> {
    if let Some(s) = sender(h, endpoint) {
        let st = s.status.as_ref();
        return Ok(Raw {
            values: st.map_or([0; 4], |st| st.counters),
            roles: SEND_COUNTER_ROLES,
            generation: st.map_or(0, |st| st.generation),
        });
    }
    let (r, path) = find(h, endpoint).ok_or(OcaStatus::ParameterOutOfRange)?;
    let values = match path {
        0 => r.status.as_ref().map_or([0; 4], |st| st.counters),
        _ => [0; 4],
    };
    Ok(Raw {
        values,
        roles: COUNTER_ROLES,
        generation: 0,
    })
}

/// The transport object.
pub struct Transport {
    cell: Cell,
    /// The counter values at each endpoint's last reset, with the open
    /// they were counted in; not kept across a restart.
    offsets: BTreeMap<u32, Offset>,
    /// As last raised, so that a change already told is not told again.
    told_endpoints: Option<Vec<OcaMediaStreamEndpoint>>,
    told_statuses: Option<OcaMap<u32, OcaMediaStreamEndpointStatus>>,
    told_ports: Option<Vec<OcaPort>>,
}

/// The ports of the transport object `owner`: the outputs, then the
/// inputs, each named.
pub(crate) fn ports(h: &dyn Host, owner: u32) -> Vec<OcaPort> {
    let p = h.ports();
    let port = |id, role| OcaPort { owner, id, role };
    let outputs = (1..).zip(p.outputs);
    let mut all: Vec<OcaPort> = outputs
        .map(|(i, name)| port(output_port(i), name.clone()))
        .collect();
    let mut last = u16::try_from(all.len()).unwrap_or(u16::MAX);
    h.more_outputs(&mut |i, name| {
        debug_assert!(
            i > last,
            "Host::more_outputs: {i} is not after {last}: numbers ascend, after the last of ports(), none twice"
        );
        last = i;
        all.push(port(output_port(i), String::from(name)));
    });
    let inputs = (1..).zip(p.inputs);
    all.extend(inputs.map(|(i, name)| port(input_port(i), name.clone())));
    all
}

impl Transport {
    pub(crate) fn new(cell: Cell) -> Transport {
        Transport {
            cell,
            offsets: BTreeMap::new(),
            told_endpoints: None,
            told_statuses: None,
            told_ports: None,
        }
    }

    /// Raises the ports when they differ from what was last raised: called
    /// by the announcer, outside the host cell.
    pub(crate) fn tell_ports(&mut self, cx: &mut Context<'_>, ports: Vec<OcaPort>) {
        if self.told_ports.as_ref() != Some(&ports) {
            cx.property_changed(mta::PROP_PORTS, &ports);
            self.told_ports = Some(ports);
        }
    }

    /// Makes an edit and, if it is made, raises the new endpoints. `make`
    /// checks the input against the host and gives the change.
    fn edit(
        &mut self,
        cx: &mut Context<'_>,
        make: impl FnOnce(&dyn Host) -> Result<Change, OcaStatus>,
    ) -> Result<Applied, OcaStatus> {
        let src = ChangeSource::of(cx.grant());
        let (applied, list) = with(&*self.cell, |h| {
            let change = make(&*h)?;
            let applied = submit(h, &src, change)?;
            Ok::<_, OcaStatus>((applied, endpoints(&*h)))
        })?;
        self.prune_offsets(&list);
        cx.property_changed(mta::PROP_ENDPOINTS, &list);
        self.told_endpoints = Some(list);
        Ok(applied)
    }

    /// Drops the reset offset of every endpoint that is not in `live`:
    /// one the host removed on its own never passed DeleteEndpoint, and
    /// its ID may be given again.
    fn prune_offsets(&mut self, live: &[OcaMediaStreamEndpoint]) {
        if !self.offsets.is_empty() {
            self.offsets
                .retain(|id, _| live.iter().any(|e| e.id_internal == *id));
        }
    }

    /// Raises what changed since it was last told: called by the
    /// announcer, outside the host cell.
    pub(crate) fn tell(
        &mut self,
        cx: &mut Context<'_>,
        endpoints: Vec<OcaMediaStreamEndpoint>,
        statuses: OcaMap<u32, OcaMediaStreamEndpointStatus>,
    ) {
        if self.told_endpoints.as_ref() != Some(&endpoints) {
            self.prune_offsets(&endpoints);
            cx.property_changed(mta::PROP_ENDPOINTS, &endpoints);
            self.told_endpoints = Some(endpoints);
        }
        if self.told_statuses.as_ref() != Some(&statuses) {
            cx.property_changed(mta::PROP_ENDPOINT_STATUSES, &statuses);
            self.told_statuses = Some(statuses);
        }
    }

    /// The endpoint's counters less its offset. An offset that no longer
    /// applies is dropped here, for good.
    fn counter_set(
        offsets: &mut BTreeMap<u32, Offset>,
        h: &dyn Host,
        endpoint: u32,
    ) -> Result<OcaCounterSet, OcaStatus> {
        let raw = raw_counters(h, endpoint)?;
        let offset = match offsets.get(&endpoint).copied() {
            Some(o) => {
                let now = o.now(&raw);
                offsets.insert(
                    endpoint,
                    Offset {
                        values: now,
                        generation: o.generation,
                    },
                );
                now
            }
            None => [0; 4],
        };
        let counters = (0..4)
            .map(|i| OcaCounter {
                id: i as u16 + 1,
                value: raw.values[i] - offset[i],
                initial_value: 0,
                role: raw.roles[i].to_string(),
                notifiers: Vec::new(),
            })
            .collect();
        Ok(OcaCounterSet {
            id: endpoint.to_be_bytes().to_vec(),
            counters,
        })
    }

    /// AddEndpoint for an output endpoint: a send of the inputs its map
    /// picks, named by its label. A send to a unicast address (from a host
    /// that takes one) is aimed at the caller's own address, as a
    /// Lightweight notification is: any other address is
    /// `PermissionDenied`, but for a session that may administer the device
    /// ([`may_aim_send`]; a host may refuse more, in its authorize hook);
    /// and the session must have set a keep-alive of at most
    /// [`UNICAST_SEND_KEEP_ALIVE_MS`] (else `ParameterError`).
    fn add_send(
        &mut self,
        cx: &mut Context<'_>,
        endpoint: OcaMediaStreamEndpoint,
        initial_status: EpState,
    ) -> Result<OcaMediaStreamEndpoint, OcaStatus> {
        if endpoint.redundant_set_id != 0 {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        if endpoint.user_label.is_empty() {
            return Err(OcaStatus::ParameterError);
        }
        check_text(&endpoint.user_label)?;
        let grant = cx.grant().cloned();
        let keep_alive = cx.keep_alive_ms();
        let applied = self.edit(cx, |h| {
            let limits = h.info().limits;
            let sources = sources_of(
                &endpoint.channel_map,
                h.ports().inputs.len(),
                limits.max_channels_per_send,
                h.takes_send_gaps(),
            )?;
            let data = &endpoint.adaptation_data;
            let at = if h.takes_send_address() {
                requested_at(data, true)?
            } else if h.takes_unicast_send_address() {
                requested_unicast(data)?
            } else {
                SendAt::default()
            };
            may_aim_send(grant.as_ref(), &at)?;
            let unicast = at.group.is_some_and(|g| !g.is_multicast());
            let change = Change::AddSender {
                sender: NewSender {
                    name: endpoint.user_label.clone(),
                    enabled: initial_status != EpState::NotReady,
                    sources,
                },
                at,
            };
            // A send to a unicast address is the session's: it must say
            // soon when it is gone. Asked after the role and the host's
            // hook (which may refuse the address itself), so a refused
            // address is PermissionDenied whatever the keep-alive.
            if unicast && grant.is_some() {
                permit(h, &ChangeSource::of(grant.as_ref()), &change)?;
                if !keep_alive.is_some_and(|ms| ms <= UNICAST_SEND_KEEP_ALIVE_MS) {
                    return Err(OcaStatus::ParameterError);
                }
            }
            Ok(change)
        })?;
        let Applied::Endpoint(id) = applied else {
            return Err(OcaStatus::DeviceError);
        };
        with(&*self.cell, |h| {
            sender(&*h, id.0).map(|s| send_endpoint_of(&s))
        })
        .ok_or(OcaStatus::DeviceError)
    }
}

impl OcaRoot for Transport {}

impl OcaNetworkApplication for Transport {
    /// The host's Label for it, else its role.
    fn get_label(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(with(&*self.cell, |h| label_of(&*h, FaceObject::Streams)))
    }

    /// Administer, as every Label is (AES70-1-2024 8.3.2); kept by the
    /// host.
    fn set_label(&mut self, cx: &mut Context<'_>, label: String) -> Result<(), OcaStatus> {
        set_object_label(
            &*self.cell,
            cx,
            FaceObject::Streams,
            label,
            anyway_control_device::model::oca_network_application::PROP_LABEL,
        )
    }

    /// The device core's Adaptation Identifier (AES70-1-2024 7.1).
    fn get_adaptation_identifier(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        Ok(crate::numbers::adaptation::IDENTIFIER.to_string())
    }

    /// The block holding it, as the device's agents answer.
    fn get_owner(&mut self, cx: &mut Context<'_>) -> Result<u32, OcaStatus> {
        Ok(cx.tree().parent(cx.this()).unwrap_or(0))
    }

    /// From the root block's member down to it, the root block not in it.
    fn get_path(&mut self, cx: &mut Context<'_>) -> Result<(Vec<String>, Vec<u32>), OcaStatus> {
        let tree = cx.tree();
        let (mut roles, mut onos) = (Vec::new(), Vec::new());
        let mut ono = cx.this();
        while let Some(parent) = tree.parent(ono) {
            roles.push(tree.role(ono).unwrap_or_default().to_string());
            onos.push(ono);
            ono = parent;
        }
        roles.reverse();
        onos.reverse();
        Ok((roles, onos))
    }
}

impl OcaMediaTransportApplication for Transport {
    /// The outputs, then the inputs.
    fn get_ports(&mut self, cx: &mut Context<'_>) -> Result<Vec<OcaPort>, OcaStatus> {
        let owner = cx.this();
        Ok(with(&*self.cell, |h| ports(&*h, owner)))
    }

    fn get_port_name(&mut self, _cx: &mut Context<'_>, id: OcaPortID) -> Result<String, OcaStatus> {
        with(&*self.cell, |h| {
            let input = |h: &dyn Host| {
                let i = usize::from(id.index).checked_sub(1)?;
                h.ports().inputs.get(i).cloned()
            };
            let name = match id.direction {
                OcaIODirection::Output => output_name(&*h, id.index),
                OcaIODirection::Input => input(&*h),
            };
            name.ok_or(OcaStatus::ParameterOutOfRange)
        })
    }

    /// A port's name: an admin's (as an endpoint's label is), checked
    /// against the device's ports (ParameterOutOfRange for one it does not
    /// have), then the host's. The ports are raised when it is made.
    fn set_port_name(
        &mut self,
        cx: &mut Context<'_>,
        id: OcaPortID,
        name: String,
    ) -> Result<(), OcaStatus> {
        let owner = cx.this();
        let src = ChangeSource::of(cx.grant());
        let (before, now) = with(&*self.cell, |h| {
            let before = ports(&*h, owner);
            let port = match id.direction {
                OcaIODirection::Output => PortRef::Output(id.index),
                OcaIODirection::Input => PortRef::Input(id.index),
            };
            if !before.iter().any(|p| p.id == id) {
                return Err(OcaStatus::ParameterOutOfRange);
            }
            submit(h, &src, Change::SetPortName { port, name })?;
            Ok::<_, OcaStatus>((before, ports(&*h, owner)))
        })?;
        // A name set to what it was raises nothing.
        self.told_ports.get_or_insert(before);
        self.tell_ports(cx, now);
        Ok(())
    }

    /// A port after the last of its direction, on a device whose ports are
    /// settable (capability bit 17: a virtual sound card); answers its ID.
    /// An admin's, as SetPortName is. A device whose ports are a hardware
    /// device's answers InvalidRequest; one already at
    /// [`MAX_SETTABLE_PORTS`] in that direction, BufferOverflow. An empty
    /// name lets the host name it. The ports are raised when it is made.
    fn add_port(
        &mut self,
        cx: &mut Context<'_>,
        name: String,
        mode: OcaIODirection,
    ) -> Result<OcaPortID, OcaStatus> {
        let owner = cx.this();
        let src = ChangeSource::of(cx.grant());
        let (id, now) = with(&*self.cell, |h| {
            if !h.info().has_cap(caps::SETTABLE_PORTS) {
                return Err(OcaStatus::InvalidRequest);
            }
            let p = h.ports();
            let count = match mode {
                OcaIODirection::Output => p.outputs.len(),
                OcaIODirection::Input => p.inputs.len(),
            };
            let index = u16::try_from(count + 1)
                .ok()
                .filter(|i| *i <= MAX_SETTABLE_PORTS)
                .ok_or(OcaStatus::BufferOverflow)?;
            let port = match mode {
                OcaIODirection::Output => PortRef::Output(index),
                OcaIODirection::Input => PortRef::Input(index),
            };
            submit(h, &src, Change::AddPort { port, name })?;
            let id = OcaPortID {
                direction: mode,
                index,
            };
            Ok::<_, OcaStatus>((id, ports(&*h, owner)))
        })?;
        self.tell_ports(cx, now);
        Ok(id)
    }

    /// Removes the last port of its direction, on a device whose ports are
    /// settable; only the last, so that no other port is numbered anew. A
    /// port the device does not have: ParameterOutOfRange; one that is not
    /// the last, or a device whose ports are fixed: InvalidRequest. The
    /// host keeps or drops the routes on it, and says which.
    fn delete_port(&mut self, cx: &mut Context<'_>, id: OcaPortID) -> Result<(), OcaStatus> {
        let owner = cx.this();
        let src = ChangeSource::of(cx.grant());
        let now = with(&*self.cell, |h| {
            if !h.info().has_cap(caps::SETTABLE_PORTS) {
                return Err(OcaStatus::InvalidRequest);
            }
            let p = h.ports();
            let (count, port) = match id.direction {
                OcaIODirection::Output => (p.outputs.len(), PortRef::Output(id.index)),
                OcaIODirection::Input => (p.inputs.len(), PortRef::Input(id.index)),
            };
            if id.index == 0 || usize::from(id.index) > count {
                return Err(OcaStatus::ParameterOutOfRange);
            }
            if usize::from(id.index) != count {
                return Err(OcaStatus::InvalidRequest);
            }
            submit(h, &src, Change::DeletePort(port))?;
            Ok::<_, OcaStatus>(ports(&*h, owner))
        })?;
        self.tell_ports(cx, now);
        Ok(())
    }

    /// The model's order: the most output endpoints (sends), then input
    /// endpoints (receivers).
    fn get_max_endpoint_counts(&mut self, _cx: &mut Context<'_>) -> Result<(u16, u16), OcaStatus> {
        let l = with(&*self.cell, |h| h.info().limits);
        Ok((l.max_senders, l.max_receivers))
    }

    fn get_max_ports_per_channel(&mut self, _cx: &mut Context<'_>) -> Result<u16, OcaStatus> {
        Ok(1)
    }

    /// One number for both directions: what a receiver takes. A send takes
    /// at most the limits' channels per send, and a map past that is
    /// refused.
    fn get_max_channels_per_endpoint(&mut self, _cx: &mut Context<'_>) -> Result<u16, OcaStatus> {
        Ok(with(&*self.cell, |h| {
            h.info().limits.max_channels_per_receive
        }))
    }

    fn get_endpoints(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<Vec<OcaMediaStreamEndpoint>, OcaStatus> {
        Ok(with(&*self.cell, |h| endpoints(&*h)))
    }

    fn get_endpoint(
        &mut self,
        _cx: &mut Context<'_>,
        id: u32,
    ) -> Result<OcaMediaStreamEndpoint, OcaStatus> {
        with(&*self.cell, |h| {
            if let Some(s) = sender(&*h, id) {
                return Ok(send_endpoint_of(&s));
            }
            let (r, path) = find(&*h, id).ok_or(OcaStatus::ParameterOutOfRange)?;
            Ok(endpoint_of(&*h, &r, path))
        })
    }

    fn get_endpoint_statuses(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaMap<u32, OcaMediaStreamEndpointStatus>, OcaStatus> {
        Ok(with(&*self.cell, |h| statuses(&*h)))
    }

    fn get_endpoint_status(
        &mut self,
        _cx: &mut Context<'_>,
        id: u32,
    ) -> Result<OcaMediaStreamEndpointStatus, OcaStatus> {
        with(&*self.cell, |h| {
            if let Some(s) = sender(&*h, id) {
                return Ok(send_status_for(s.status.as_ref().map(|st| st.fine)));
            }
            let (r, path) = find(&*h, id).ok_or(OcaStatus::ParameterOutOfRange)?;
            Ok(status_of(&r, path))
        })
    }

    fn add_endpoint(
        &mut self,
        cx: &mut Context<'_>,
        endpoint: OcaMediaStreamEndpoint,
        initial_status: EpState,
    ) -> Result<OcaMediaStreamEndpoint, OcaStatus> {
        if endpoint.direction == OcaIODirection::Output {
            return self.add_send(cx, endpoint, initial_status);
        }
        let a =
            adaptation::parse(&endpoint.adaptation_data).map_err(|_| OcaStatus::ParameterError)?;
        let identity = match a.identity {
            Some(id) => Some(id),
            None if endpoint.id_external.is_empty() => None,
            None => Some(
                String::from_utf8(endpoint.id_external.clone())
                    .map_err(|_| OcaStatus::ParameterError)?,
            ),
        };
        check_text(&a.name)?;
        check_text(identity.as_deref().unwrap_or_default())?;
        check_text(&endpoint.user_label)?;
        let applied = self.edit(cx, |h| {
            check_stream(h, a.sdp.as_deref())?;
            let max = h.info().limits.max_channels_per_receive;
            let map = to_map(&endpoint.channel_map, h, max)?;
            let set = endpoint.redundant_set_id;
            // A second path must name its set's stream; a set has two paths
            // at most. Its own map, label and initial status are not used.
            let pair = receivers(h)
                .into_iter()
                .find(|r| set != 0 && r.config.redundant_set == set);
            match pair {
                Some(r) if r.config.second_path.is_some() => Err(OcaStatus::ParameterOutOfRange),
                Some(r) if r.config.stream.name != a.name => Err(OcaStatus::ParameterError),
                Some(r) => Ok(Change::AddPath {
                    id: r.id,
                    sdp: a.sdp.clone(),
                }),
                None => Ok(Change::AddReceiver(ReceiverConfig {
                    label: endpoint.user_label.clone(),
                    enabled: initial_status != EpState::NotReady,
                    stream: StreamRef {
                        name: a.name.clone(),
                        identity: identity.clone(),
                        sdp: a.sdp.clone(),
                    },
                    map,
                    redundant_set: set,
                    second_path: None,
                })),
            }
        })?;
        let Applied::Endpoint(id) = applied else {
            return Err(OcaStatus::DeviceError);
        };
        with(&*self.cell, |h| {
            find(&*h, id.0).map(|(r, path)| endpoint_of(&*h, &r, path))
        })
        .ok_or(OcaStatus::DeviceError)
    }

    fn delete_endpoint(&mut self, cx: &mut Context<'_>, id: u32) -> Result<(), OcaStatus> {
        self.edit(cx, |h| {
            if sender(h, id).is_some() {
                return Ok(Change::Remove(EndpointId(id)));
            }
            match find(h, id) {
                Some((_, 0)) => Ok(Change::Remove(EndpointId(id))),
                Some(_) => Ok(Change::RemovePath(EndpointId(id))),
                None => Err(OcaStatus::ParameterOutOfRange),
            }
        })?;
        self.offsets.remove(&id);
        Ok(())
    }

    fn apply_endpoint_command(
        &mut self,
        cx: &mut Context<'_>,
        endpoint_id: u32,
        command: Command,
    ) -> Result<(), OcaStatus> {
        let on = match command {
            Command::ConnectAndStart | Command::Connect | Command::Start | Command::SetReady => {
                true
            }
            Command::StopAndDisconnect | Command::Disconnect | Command::Stop => false,
            Command::None => {
                with(&*self.cell, |h| target(&*h, endpoint_id))?;
                return Ok(());
            }
        };
        // A second path has no state of its own: asking for the state its
        // receiver is in is done already; anything else would change the
        // other leg, and is refused. DeleteEndpoint stops one leg.
        match with(&*self.cell, |h| target(&*h, endpoint_id))? {
            Target::SecondPath { enabled } if enabled == on => return Ok(()),
            Target::SecondPath { .. } => return Err(OcaStatus::InvalidRequest),
            Target::Receiver(_) | Target::Send(_) => {}
        }
        self.edit(cx, |h| {
            let id = match target(h, endpoint_id)? {
                Target::Receiver(id) | Target::Send(id) => id,
                Target::SecondPath { .. } => return Err(OcaStatus::InvalidRequest),
            };
            Ok(Change::SetEnabled { id, on })
        })
        .map(|_| ())
    }

    fn set_endpoint_user_label(
        &mut self,
        cx: &mut Context<'_>,
        endpoint_id: u32,
        label: String,
    ) -> Result<(), OcaStatus> {
        check_text(&label)?;
        self.edit(cx, |h| {
            // A send's label is its name: the only edit that renames it.
            let id = match target(h, endpoint_id)? {
                Target::Receiver(id) | Target::Send(id) => id,
                Target::SecondPath { .. } => return Err(OcaStatus::InvalidRequest),
            };
            Ok(Change::SetLabel { id, label })
        })
        .map(|_| ())
    }

    fn set_endpoint_channel_map(
        &mut self,
        cx: &mut Context<'_>,
        endpoint_id: u32,
        channel_map: OcaMultiMap<u16, OcaPortID>,
    ) -> Result<(), OcaStatus> {
        self.edit(cx, |h| {
            let limits = h.info().limits;
            let ports = h.ports();
            match target(h, endpoint_id)? {
                Target::Receiver(id) => Ok(Change::SetMap {
                    id,
                    map: to_map(&channel_map, h, limits.max_channels_per_receive)?,
                }),
                Target::SecondPath { .. } => Err(OcaStatus::InvalidRequest),
                Target::Send(id) => Ok(Change::SetSenderSources {
                    id,
                    sources: sources_of(
                        &channel_map,
                        ports.inputs.len(),
                        limits.max_channels_per_send,
                        h.takes_send_gaps(),
                    )?,
                }),
            }
        })
        .map(|_| ())
    }

    /// The stream a receiver names, through its first path's endpoint
    /// only. A send's is its address, for a host that moves sends; else it
    /// is refused.
    fn set_endpoint_adaptation_data(
        &mut self,
        cx: &mut Context<'_>,
        endpoint_id: u32,
        data: Vec<u8>,
    ) -> Result<(), OcaStatus> {
        let send = with(&*self.cell, |h| {
            sender(&*h, endpoint_id).map(|s| (s, h.moves_sends()))
        });
        if let Some((send, moves)) = send {
            if !moves {
                return Err(OcaStatus::ParameterError);
            }
            let at = moved_to(&send, &data)?;
            let change = Change::SetSenderAddress { id: send.id, at };
            return self.edit(cx, |_| Ok(change)).map(|_| ());
        }
        let a = adaptation::parse(&data).map_err(|_| OcaStatus::ParameterError)?;
        check_text(&a.name)?;
        check_text(a.identity.as_deref().unwrap_or_default())?;
        self.edit(cx, |h| {
            check_stream(h, a.sdp.as_deref())?;
            let r = match find(h, endpoint_id) {
                Some((r, 0)) => r,
                // A second path has no stream of its own to set.
                Some(_) => return Err(OcaStatus::InvalidRequest),
                None => return Err(OcaStatus::ParameterOutOfRange),
            };
            Ok(Change::SetSource {
                id: r.id,
                stream: StreamRef {
                    name: a.name,
                    identity: a.identity.or(r.config.stream.identity),
                    sdp: a.sdp,
                },
            })
        })
        .map(|_| ())
    }

    fn get_endpoint_counter_sets(
        &mut self,
        _cx: &mut Context<'_>,
    ) -> Result<OcaMap<u32, OcaCounterSet>, OcaStatus> {
        let offsets = &mut self.offsets;
        with(&*self.cell, |h| {
            endpoints(&*h)
                .iter()
                .map(|e| {
                    let set = Self::counter_set(offsets, &*h, e.id_internal)?;
                    Ok((e.id_internal, set))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(OcaMap)
        })
    }

    fn get_endpoint_counter_set(
        &mut self,
        _cx: &mut Context<'_>,
        endpoint_id: u32,
    ) -> Result<OcaCounterSet, OcaStatus> {
        let offsets = &mut self.offsets;
        with(&*self.cell, |h| {
            Self::counter_set(offsets, &*h, endpoint_id)
        })
    }

    fn get_endpoint_counter(
        &mut self,
        _cx: &mut Context<'_>,
        endpoint_id: u32,
        counter_id: u16,
    ) -> Result<OcaCounter, OcaStatus> {
        let offsets = &mut self.offsets;
        let set = with(&*self.cell, |h| {
            Self::counter_set(offsets, &*h, endpoint_id)
        })?;
        set.counters
            .into_iter()
            .find(|c| c.id == counter_id)
            .ok_or(OcaStatus::ParameterOutOfRange)
    }

    /// Resets the endpoint's whole set; the second input is not used. The
    /// offsets are the face's, shared by every session. Checked as
    /// [`Change::ResetCounters`]: the session's role against its need
    /// (Administer), then [`Host::authorize`]; the
    /// host never applies it.
    fn reset_endpoint_counter_set(
        &mut self,
        cx: &mut Context<'_>,
        endpoint_id: u32,
        _counter_id: u16,
    ) -> Result<(), OcaStatus> {
        let src = ChangeSource::of(cx.grant());
        let change = Change::ResetCounters(EndpointId(endpoint_id));
        let raw = with(&*self.cell, |h| {
            let raw = raw_counters(&*h, endpoint_id)?;
            permit(&*h, &src, &change)?;
            Ok::<_, OcaStatus>(raw)
        })?;
        self.offsets.insert(
            endpoint_id,
            Offset {
                values: raw.values,
                generation: raw.generation,
            },
        );
        Ok(())
    }
}

impl_object!(
    Transport,
    OcaMediaTransportApplication,
    OCA_MEDIA_TRANSPORT_APPLICATION,
    {
        fn reason(&mut self) -> Option<Vec<u8>> {
            crate::details::reason(&*self.cell)
        }
    }
);
