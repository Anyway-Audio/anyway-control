// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AnywayEngine object (class index 3, role `Anyway Engine`, feature
//! `engine`): what an engine sees of the network and of its own health,
//! only on a device with capability bit 4. Its lists that can grow past 64
//! are paged: `(start, count)` answers `(total, generation, items)`, and
//! their property raises only the generation.
//!
//! Class version 2 adds what every controller of the engine agrees on and
//! the face keeps itself, in memory, for the run: the alerts acknowledged
//! (each as its text read) and the events' cutoff (ClearEvents hides the
//! events up to the newest; the log is never touched); and the engine's
//! metrics URL.
//!
//! Class version 3 adds the relays: StartRelay forwards a stream the
//! engine sees, its RTP datagrams unchanged, by unicast to a controller
//! that cannot hear multicast (a phone on Wi-Fi), under a lease the
//! controller renews; StopRelay ends it, GetRelays lists them. A session
//! that may not administer the device may aim a relay only at its own
//! address, as with Lightweight notifications, so that the engine cannot
//! be made to send a stream at another host.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr, SocketAddr};

use anyway_control_device::generated::{dispatch_oca_agent, OcaRoot};
use anyway_control_device::model::{
    ClassInfo, EventInfo, Getter, MethodId, MethodInfo, OcaStatus, ParamInfo, PropertyId,
    PropertyInfo, TypeDesc, OCA_AGENT,
};
use anyway_control_device::ocp1::{Encode, Params};
use anyway_control_device::{impl_agent, AgentBase, Context, Grant, Object};

use crate::change::{Change, ChangeSource};
use crate::host::{with, Cell, Host};
use crate::model::{RelayAnswer, RelayAsk, RelayFacts, RELAY_PORT_MIN};
use crate::numbers::{self, class_index, engine as g, roles};
use crate::transport::permit;
use crate::wire::{
    output, output_page, output_values, AcknowledgedAlertEntry, AlertEntry, ClockPointEntry,
    EventEntry, EventsClearedEntry, FoundDeviceEntry, HealthEntry, RelayEntry, StreamSeenEntry,
    ACKNOWLEDGED_ALERT, ALERT, CLOCK_POINT, EVENT, EVENTS_CLEARED, FOUND_DEVICE, HEALTH, RELAY,
    STREAM_SEEN,
};

/// The most items one page carries.
pub const PAGE_MAX: u16 = 64;
/// The most alerts GetAlerts answers.
pub const ALERTS_MAX: usize = 64;
/// The most points GetClockHistory answers.
pub const CLOCK_HISTORY_MAX: u16 = 300;

/// A list's total and generation, with a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub total: u32,
    /// Raised by one whenever the list changes.
    pub generation: u32,
}

/// What an engine tells the face. Each paged method fills `out` with at
/// most `count` items from `start` (the face caps `count` at
/// [`PAGE_MAX`]).
pub trait EngineFacts {
    fn streams_seen(&self, start: u32, count: u16, out: &mut Vec<StreamSeenEntry>) -> Page;
    fn devices_found(&self, start: u32, count: u16, out: &mut Vec<FoundDeviceEntry>) -> Page;
    /// The engine's page, `http://a.b.c.d:port/`; empty when it serves
    /// none.
    fn web_url(&self) -> &str;
    /// The alerts raised now, oldest first.
    fn alerts(&self, out: &mut Vec<AlertEntry>);
    fn health(&self) -> HealthEntry;
    /// Up to `count` points, newest first.
    fn clock_history(&self, count: u16, out: &mut Vec<ClockPointEntry>);
    /// Events, newest first.
    fn events(&self, start: u32, count: u16, out: &mut Vec<EventEntry>) -> Page;
    /// The events after sequence number `seq`, oldest first, for the
    /// announcer.
    fn events_since(&self, seq: u64, out: &mut Vec<EventEntry>);
    /// Where the engine serves its metrics, `http://a.b.c.d:port/path`;
    /// empty when it serves none (the default).
    fn metrics_url(&self) -> &str {
        ""
    }
    /// The relays running, in the host's order, and their generation
    /// (raised by one whenever one starts, stops or lapses; not for its
    /// counts). By default none: an engine that relays nothing.
    fn relays(&self, out: &mut Vec<RelayFacts>) -> u32 {
        let _ = out;
        0
    }
}

const CLASS_ID: [u16; 6] = numbers::class_id(class_index::ENGINE);

const GET_LABEL: MethodId = anyway_control_device::model::oca_agent::GET_LABEL;
const SET_LABEL: MethodId = anyway_control_device::model::oca_agent::SET_LABEL;

const fn param(name: &'static str, type_name: &'static str, ty: TypeDesc) -> ParamInfo {
    ParamInfo {
        name,
        type_name,
        ty,
    }
}

const PAGE_IN: [ParamInfo; 2] = [
    param("Start", "OcaUint32", TypeDesc::U32),
    param("Count", "OcaUint16", TypeDesc::U16),
];

const fn method(
    name: &'static str,
    id: MethodId,
    inputs: &'static [ParamInfo],
    outputs: &'static [ParamInfo],
) -> MethodInfo {
    MethodInfo {
        name,
        id,
        inputs,
        outputs,
        deprecated: false,
        alias_of: None,
    }
}

const fn property(
    name: &'static str,
    id: PropertyId,
    type_name: &'static str,
    ty: TypeDesc,
    get: MethodId,
) -> PropertyInfo {
    PropertyInfo {
        name,
        id,
        type_name,
        ty,
        deprecated: false,
        alias_of: None,
        getter: Some(Getter {
            method: get,
            value: 0,
            min: None,
            max: None,
        }),
        setter: None,
    }
}

/// The class: AnywayEngine, derived from OcaAgent.
pub static ANYWAY_ENGINE: ClassInfo = ClassInfo {
    name: "AnywayEngine",
    class_id: &CLASS_ID,
    version: numbers::ENGINE_CLASS_VERSION,
    parent: Some(&OCA_AGENT),
    is_abstract: false,
    deprecated: false,
    properties: &[
        property(
            "StreamsSeen",
            g::PROP_STREAMS_SEEN,
            "OcaUint32",
            TypeDesc::U32,
            g::GET_STREAMS_SEEN,
        ),
        property(
            "DevicesFound",
            g::PROP_DEVICES_FOUND,
            "OcaUint32",
            TypeDesc::U32,
            g::GET_DEVICES_FOUND,
        ),
        property(
            "WebURL",
            g::PROP_WEB_URL,
            "OcaString",
            TypeDesc::String,
            g::GET_WEB_URL,
        ),
        property(
            "Alerts",
            g::PROP_ALERTS,
            "Vec<AnywayAlert>",
            TypeDesc::List(&TypeDesc::Struct(&ALERT)),
            g::GET_ALERTS,
        ),
        property(
            "Health",
            g::PROP_HEALTH,
            "AnywayHealth",
            TypeDesc::Struct(&HEALTH),
            g::GET_HEALTH,
        ),
        property(
            "AcknowledgedAlerts",
            g::PROP_ACKNOWLEDGED_ALERTS,
            "Vec<AnywayAcknowledgedAlert>",
            TypeDesc::List(&TypeDesc::Struct(&ACKNOWLEDGED_ALERT)),
            g::GET_ACKNOWLEDGED_ALERTS,
        ),
        property(
            "EventsCleared",
            g::PROP_EVENTS_CLEARED,
            "AnywayEventsCleared",
            TypeDesc::Struct(&EVENTS_CLEARED),
            g::GET_EVENTS_CLEARED,
        ),
        property(
            "MetricsURL",
            g::PROP_METRICS_URL,
            "OcaString",
            TypeDesc::String,
            g::GET_METRICS_URL,
        ),
        property(
            "Relays",
            g::PROP_RELAYS,
            "OcaUint32",
            TypeDesc::U32,
            g::GET_RELAYS,
        ),
    ],
    methods: &[
        method(
            "GetStreamsSeen",
            g::GET_STREAMS_SEEN,
            &PAGE_IN,
            &[
                param("Total", "OcaUint32", TypeDesc::U32),
                param("Generation", "OcaUint32", TypeDesc::U32),
                param(
                    "Streams",
                    "Vec<AnywayStreamSeen>",
                    TypeDesc::List(&TypeDesc::Struct(&STREAM_SEEN)),
                ),
            ],
        ),
        method(
            "GetDevicesFound",
            g::GET_DEVICES_FOUND,
            &PAGE_IN,
            &[
                param("Total", "OcaUint32", TypeDesc::U32),
                param("Generation", "OcaUint32", TypeDesc::U32),
                param(
                    "Devices",
                    "Vec<AnywayFoundDevice>",
                    TypeDesc::List(&TypeDesc::Struct(&FOUND_DEVICE)),
                ),
            ],
        ),
        method(
            "GetWebURL",
            g::GET_WEB_URL,
            &[],
            &[param("URL", "OcaString", TypeDesc::String)],
        ),
        method(
            "GetAlerts",
            g::GET_ALERTS,
            &[],
            &[param(
                "Alerts",
                "Vec<AnywayAlert>",
                TypeDesc::List(&TypeDesc::Struct(&ALERT)),
            )],
        ),
        method(
            "GetHealth",
            g::GET_HEALTH,
            &[],
            &[param("Health", "AnywayHealth", TypeDesc::Struct(&HEALTH))],
        ),
        method(
            "GetClockHistory",
            g::GET_CLOCK_HISTORY,
            &[param("Count", "OcaUint16", TypeDesc::U16)],
            &[param(
                "Points",
                "Vec<AnywayClockPoint>",
                TypeDesc::List(&TypeDesc::Struct(&CLOCK_POINT)),
            )],
        ),
        method(
            "GetEvents",
            g::GET_EVENTS,
            &PAGE_IN,
            &[
                param("Total", "OcaUint32", TypeDesc::U32),
                param("Generation", "OcaUint32", TypeDesc::U32),
                param(
                    "Events",
                    "Vec<AnywayEvent>",
                    TypeDesc::List(&TypeDesc::Struct(&EVENT)),
                ),
            ],
        ),
        method(
            "AcknowledgeAlert",
            g::ACKNOWLEDGE_ALERT,
            &[
                param("Sequence", "OcaUint64", TypeDesc::U64),
                param("Text", "OcaString", TypeDesc::String),
            ],
            &[],
        ),
        method(
            "GetAcknowledgedAlerts",
            g::GET_ACKNOWLEDGED_ALERTS,
            &[],
            &[param(
                "Alerts",
                "Vec<AnywayAcknowledgedAlert>",
                TypeDesc::List(&TypeDesc::Struct(&ACKNOWLEDGED_ALERT)),
            )],
        ),
        method("ClearEvents", g::CLEAR_EVENTS, &[], &[]),
        method(
            "GetEventsCleared",
            g::GET_EVENTS_CLEARED,
            &[],
            &[param(
                "Cleared",
                "AnywayEventsCleared",
                TypeDesc::Struct(&EVENTS_CLEARED),
            )],
        ),
        method(
            "GetMetricsURL",
            g::GET_METRICS_URL,
            &[],
            &[param("URL", "OcaString", TypeDesc::String)],
        ),
        method(
            "StartRelay",
            g::START_RELAY,
            &[
                param("Origin", "OcaString", TypeDesc::String),
                param("SessionID", "OcaUint64", TypeDesc::U64),
                param("Stream", "OcaString", TypeDesc::String),
                param("Address", "OcaString", TypeDesc::String),
                param("Port", "OcaUint16", TypeDesc::U16),
            ],
            &[
                param("RelayID", "OcaUint32", TypeDesc::U32),
                param("Lease", "OcaUint16", TypeDesc::U16),
                param("SDP", "OcaString", TypeDesc::String),
            ],
        ),
        method(
            "RenewRelay",
            g::RENEW_RELAY,
            &[param("RelayID", "OcaUint32", TypeDesc::U32)],
            &[param("Lease", "OcaUint16", TypeDesc::U16)],
        ),
        method(
            "StopRelay",
            g::STOP_RELAY,
            &[param("RelayID", "OcaUint32", TypeDesc::U32)],
            &[],
        ),
        method(
            "GetRelays",
            g::GET_RELAYS,
            &[],
            &[
                param("Generation", "OcaUint32", TypeDesc::U32),
                param(
                    "Relays",
                    "Vec<AnywayRelay>",
                    TypeDesc::List(&TypeDesc::Struct(&RELAY)),
                ),
            ],
        ),
    ],
    events: &[EventInfo {
        name: "EventAdded",
        id: g::EVENT_EVENT_ADDED,
        data_type_name: "AnywayEvent",
        data: TypeDesc::Struct(&EVENT),
        deprecated: false,
        alias_of: None,
    }],
};

/// The engine's facts, or nothing for a host that has none.
fn facts<R>(h: &dyn Host, f: impl FnOnce(&dyn EngineFacts) -> R) -> Result<R, OcaStatus> {
    h.engine().map(f).ok_or(OcaStatus::NotImplemented)
}

pub(crate) fn alerts(e: &dyn EngineFacts) -> Vec<AlertEntry> {
    let mut all = Vec::new();
    e.alerts(&mut all);
    all.truncate(ALERTS_MAX);
    all
}

/// The relays running, as the wire carries them, and their generation.
fn relays(e: &dyn EngineFacts) -> (u32, Vec<RelayEntry>) {
    let mut all = Vec::new();
    let generation = e.relays(&mut all);
    let entries = all
        .into_iter()
        .map(|r| RelayEntry {
            relay_id: r.id,
            origin: r.origin,
            session_id: r.session_id,
            stream: r.stream,
            destination: alloc::format!("{}", r.to),
            lease_left: r.lease_left_s,
            packets: r.packets,
            bytes: r.bytes,
        })
        .collect();
    (generation, entries)
}

/// The generation of the relays, for the announcer.
pub(crate) fn relays_generation(e: &dyn EngineFacts) -> u32 {
    e.relays(&mut Vec::new())
}

/// Whether the session holding `grant` may aim a relay at `ip`: its own
/// address, or any for a session that may administer the device (and the
/// device's own code, with no grant).
fn may_aim(grant: Option<&Grant>, ip: IpAddr) -> bool {
    let Some(g) = grant else { return true };
    let own = g
        .peer
        .is_some_and(|p| p.ip().to_canonical() == ip.to_canonical());
    own || g.role.meets(anyway_control_device::Need::Administer)
}

/// Where StartRelay's `address` and `port` aim, as the Lightweight
/// notifications' destination is read: an empty address is the session's
/// own; another address must parse (BadFormat), be unicast
/// (ParameterOutOfRange) and, for a session that may not administer the
/// device, be its own (PermissionDenied). A port below [`RELAY_PORT_MIN`]
/// is ParameterOutOfRange; an empty address from a session with no address
/// is ParameterError. Aimed at its own address, the peer's IPv6 scope is
/// kept; an IPv4 address in IPv6 form is given as IPv4.
fn relay_destination(
    grant: Option<&Grant>,
    address: &str,
    port: u16,
) -> Result<SocketAddr, OcaStatus> {
    if port < RELAY_PORT_MIN {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    let peer = grant.and_then(|g| g.peer);
    let ip = if address.is_empty() {
        peer.ok_or(OcaStatus::ParameterError)?.ip()
    } else {
        address
            .parse::<IpAddr>()
            .map_err(|_| OcaStatus::BadFormat)?
    };
    let ip = ip.to_canonical();
    if ip.is_unspecified() || ip.is_multicast() || ip == IpAddr::V4(Ipv4Addr::BROADCAST) {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    if !may_aim(grant, ip) {
        return Err(OcaStatus::PermissionDenied);
    }
    match (ip, peer) {
        // The peer's own IPv6 address, its scope kept.
        (IpAddr::V6(_), Some(mut own)) if own.ip().to_canonical() == ip => {
            own.set_port(port);
            Ok(own)
        }
        _ => Ok(SocketAddr::new(ip, port)),
    }
}

/// What the announcer found for the engine object.
#[derive(Default)]
pub(crate) struct EngineShown {
    pub relays: Option<u32>,
    pub streams_seen: Option<u32>,
    pub devices_found: Option<u32>,
    pub alerts: Option<Vec<AlertEntry>>,
    pub events: Vec<EventEntry>,
}

/// The alerts of `standing` acknowledged as their text reads now, in
/// their order.
fn acknowledged_of(
    standing: &[AlertEntry],
    kept: &BTreeMap<u64, String>,
) -> Vec<AcknowledgedAlertEntry> {
    standing
        .iter()
        .filter(|a| kept.get(&a.seq) == Some(&a.text))
        .map(|a| AcknowledgedAlertEntry {
            seq: a.seq,
            text: a.text.clone(),
        })
        .collect()
}

/// The AnywayEngine object.
pub struct AnywayEngine {
    base: AgentBase,
    cell: Cell,
    told_alerts: Option<Vec<AlertEntry>>,
    told_event: u64,
    /// The acknowledged alerts, by sequence number, as their text read;
    /// only alerts standing at the last look (at most [`ALERTS_MAX`]).
    acknowledged: BTreeMap<u64, String>,
    told_acknowledged: Vec<AcknowledgedAlertEntry>,
    cleared: EventsClearedEntry,
}

impl AnywayEngine {
    pub(crate) fn new(cell: Cell) -> AnywayEngine {
        AnywayEngine {
            base: AgentBase::new(roles::ENGINE),
            cell,
            told_alerts: None,
            told_event: 0,
            acknowledged: BTreeMap::new(),
            told_acknowledged: Vec::new(),
            cleared: EventsClearedEntry::default(),
        }
    }

    /// Keeps only the acknowledgements of alerts in `standing` with the
    /// text they were acknowledged as (one whose text changed is dropped,
    /// so it does not come back if the text does), and raises
    /// the acknowledged alerts when they differ from what was last raised.
    fn settle_acknowledged(&mut self, cx: &mut Context<'_>, standing: &[AlertEntry]) {
        self.acknowledged
            .retain(|seq, t| standing.iter().any(|a| a.seq == *seq && a.text == *t));
        let now = acknowledged_of(standing, &self.acknowledged);
        if now != self.told_acknowledged {
            cx.property_changed(g::PROP_ACKNOWLEDGED_ALERTS, &now);
            self.told_acknowledged = now;
        }
    }

    pub(crate) fn told_event(&self) -> u64 {
        self.told_event
    }

    pub(crate) fn tell(&mut self, cx: &mut Context<'_>, shown: EngineShown) {
        if let Some(generation) = shown.relays {
            cx.property_changed(g::PROP_RELAYS, &generation);
        }
        if let Some(generation) = shown.streams_seen {
            cx.property_changed(g::PROP_STREAMS_SEEN, &generation);
        }
        if let Some(generation) = shown.devices_found {
            cx.property_changed(g::PROP_DEVICES_FOUND, &generation);
        }
        if let Some(a) = shown
            .alerts
            .filter(|a| self.told_alerts.as_ref() != Some(a))
        {
            cx.property_changed(g::PROP_ALERTS, &a);
            self.settle_acknowledged(cx, &a);
            self.told_alerts = Some(a);
        }
        for e in shown.events {
            if e.seq > self.told_event {
                self.told_event = e.seq;
                cx.event(g::EVENT_EVENT_ADDED, &e);
            }
        }
    }
}

fn inputs<P: Params>(param_count: u8, params: &[u8]) -> Result<P, OcaStatus> {
    P::decode_params(param_count, params).map_err(crate::wire::decode_status)
}

/// What a method of AnywayEngine needs: reads are Read; acknowledging an
/// alert, clearing the events and starting, renewing or stopping a relay
/// are Operate, as routing is.
pub fn method_need(method: MethodId) -> anyway_control_device::Need {
    match method {
        g::ACKNOWLEDGE_ALERT
        | g::CLEAR_EVENTS
        | g::START_RELAY
        | g::RENEW_RELAY
        | g::STOP_RELAY => anyway_control_device::Need::Operate,
        _ => anyway_control_device::method_access(&ANYWAY_ENGINE, method),
    }
}

impl AnywayEngine {
    /// A relay asked for: on an engine only (NotImplemented on a host with
    /// no engine facts); a renewal or stop names a relay running
    /// (ParameterOutOfRange) aimed at the session's own address unless it
    /// may administer the device (PermissionDenied); then the session's
    /// role and the hook; then the host. The Relays property is raised
    /// when the relays' generation moved.
    fn relay(&mut self, cx: &mut Context<'_>, ask: RelayAsk) -> Result<RelayAnswer, OcaStatus> {
        let src = ChangeSource::of(cx.grant());
        let grant = cx.grant().cloned();
        let (answer, before, after) = with(&*self.cell, |h| {
            let before = facts(&*h, relays_generation)?;
            if let RelayAsk::Renew(id) | RelayAsk::Stop(id) = ask {
                let to = facts(&*h, |e| {
                    let mut all = Vec::new();
                    e.relays(&mut all);
                    all.into_iter().find(|r| r.id == id).map(|r| r.to)
                })?
                .ok_or(OcaStatus::ParameterOutOfRange)?;
                if !may_aim(grant.as_ref(), to.ip()) {
                    return Err(OcaStatus::PermissionDenied);
                }
            }
            let change = Change::Relay(ask.clone());
            permit(&*h, &src, &change)?;
            let now = h.now();
            let answer = h.relay(now, &src, ask).map_err(|r| r.status())?;
            let after = facts(&*h, relays_generation)?;
            Ok::<_, OcaStatus>((answer, before, after))
        })?;
        if after != before {
            cx.property_changed(g::PROP_RELAYS, &after);
        }
        Ok(answer)
    }
}

impl OcaRoot for AnywayEngine {}
impl_agent!(AnywayEngine, base);

impl Object for AnywayEngine {
    fn class(&self) -> &'static ClassInfo {
        &ANYWAY_ENGINE
    }

    fn method_access(&self, method: MethodId) -> anyway_control_device::Need {
        method_need(method)
    }

    fn dispatch(
        &mut self,
        cx: &mut Context<'_>,
        method: MethodId,
        param_count: u8,
        params: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus> {
        match method {
            g::GET_STREAMS_SEEN => {
                let (start, count) = inputs::<(u32, u16)>(param_count, params)?;
                let (page, items) = with(&*self.cell, |h| {
                    facts(&*h, |e| {
                        let mut items = Vec::new();
                        let page = e.streams_seen(start, count.min(PAGE_MAX), &mut items);
                        items.truncate(usize::from(count.min(PAGE_MAX)));
                        (page, items)
                    })
                })?;
                output_page(out, page.total, page.generation, &items)
            }
            g::GET_DEVICES_FOUND => {
                let (start, count) = inputs::<(u32, u16)>(param_count, params)?;
                let (page, items) = with(&*self.cell, |h| {
                    facts(&*h, |e| {
                        let mut items = Vec::new();
                        let page = e.devices_found(start, count.min(PAGE_MAX), &mut items);
                        items.truncate(usize::from(count.min(PAGE_MAX)));
                        (page, items)
                    })
                })?;
                output_page(out, page.total, page.generation, &items)
            }
            g::GET_WEB_URL => {
                inputs::<()>(param_count, params)?;
                let url: String = with(&*self.cell, |h| facts(&*h, |e| e.web_url().into()))?;
                output(out, &url)
            }
            g::GET_ALERTS => {
                inputs::<()>(param_count, params)?;
                output(out, &with(&*self.cell, |h| facts(&*h, alerts))?)
            }
            g::GET_HEALTH => {
                inputs::<()>(param_count, params)?;
                output(out, &with(&*self.cell, |h| facts(&*h, |e| e.health()))?)
            }
            g::GET_CLOCK_HISTORY => {
                let (count,) = inputs::<(u16,)>(param_count, params)?;
                let count = count.min(CLOCK_HISTORY_MAX);
                let points = with(&*self.cell, |h| {
                    facts(&*h, |e| {
                        let mut points = Vec::new();
                        e.clock_history(count, &mut points);
                        points.truncate(usize::from(count));
                        points
                    })
                })?;
                output(out, &points)
            }
            g::GET_EVENTS => {
                let (start, count) = inputs::<(u32, u16)>(param_count, params)?;
                let (page, items) = with(&*self.cell, |h| {
                    facts(&*h, |e| {
                        let mut items = Vec::new();
                        let page = e.events(start, count.min(PAGE_MAX), &mut items);
                        items.truncate(usize::from(count.min(PAGE_MAX)));
                        (page, items)
                    })
                })?;
                output_page(out, page.total, page.generation, &items)
            }
            g::ACKNOWLEDGE_ALERT => {
                let (seq, text) = inputs::<(u64, String)>(param_count, params)?;
                let src = ChangeSource::of(cx.grant());
                let change = Change::AcknowledgeAlert {
                    seq,
                    text: text.clone(),
                };
                let standing = with(&*self.cell, |h| {
                    let standing = facts(&*h, alerts)?;
                    // Only as its text reads now: an alert whose text
                    // changed since the controller read it is not
                    // acknowledged. The input is checked before the hook.
                    if !standing.iter().any(|a| a.seq == seq && a.text == text) {
                        return Err(OcaStatus::ParameterOutOfRange);
                    }
                    permit(&*h, &src, &change)?;
                    Ok::<_, OcaStatus>(standing)
                })?;
                self.acknowledged.insert(seq, text);
                self.settle_acknowledged(cx, &standing);
                Ok(0)
            }
            g::GET_ACKNOWLEDGED_ALERTS => {
                inputs::<()>(param_count, params)?;
                let standing = with(&*self.cell, |h| facts(&*h, alerts))?;
                output(out, &acknowledged_of(&standing, &self.acknowledged))
            }
            g::CLEAR_EVENTS => {
                inputs::<()>(param_count, params)?;
                let src = ChangeSource::of(cx.grant());
                let newest = with(&*self.cell, |h| {
                    let newest = facts(&*h, |e| {
                        let mut one = Vec::new();
                        e.events(0, 1, &mut one);
                        one.into_iter().next()
                    })?;
                    permit(&*h, &src, &Change::ClearEvents)?;
                    Ok::<_, OcaStatus>(newest)
                })?;
                if let Some(e) = newest {
                    let cleared = EventsClearedEntry {
                        seq: e.seq,
                        time: e.time,
                    };
                    if cleared != self.cleared {
                        cx.property_changed(g::PROP_EVENTS_CLEARED, &cleared);
                        self.cleared = cleared;
                    }
                }
                Ok(0)
            }
            g::GET_EVENTS_CLEARED => {
                inputs::<()>(param_count, params)?;
                with(&*self.cell, |h| facts(&*h, |_| ()))?;
                output(out, &self.cleared)
            }
            g::GET_METRICS_URL => {
                inputs::<()>(param_count, params)?;
                let url: String = with(&*self.cell, |h| facts(&*h, |e| e.metrics_url().into()))?;
                output(out, &url)
            }
            g::START_RELAY => {
                let (origin, session_id, stream, address, port) =
                    inputs::<(String, u64, String, String, u16)>(param_count, params)?;
                let to = relay_destination(cx.grant(), &address, port)?;
                let ask = RelayAsk::Start {
                    origin,
                    session_id,
                    stream,
                    to,
                };
                match self.relay(cx, ask)? {
                    RelayAnswer::Started { id, lease_s, sdp } => output_values(out, 3, |o| {
                        id.encode(o)?;
                        lease_s.encode(o)?;
                        sdp.encode(o)
                    }),
                    _ => Err(OcaStatus::DeviceError),
                }
            }
            g::RENEW_RELAY => {
                let (id,) = inputs::<(u32,)>(param_count, params)?;
                match self.relay(cx, RelayAsk::Renew(id))? {
                    RelayAnswer::Renewed { lease_s } => output(out, &lease_s),
                    _ => Err(OcaStatus::DeviceError),
                }
            }
            g::STOP_RELAY => {
                let (id,) = inputs::<(u32,)>(param_count, params)?;
                match self.relay(cx, RelayAsk::Stop(id))? {
                    RelayAnswer::Stopped => Ok(0),
                    _ => Err(OcaStatus::DeviceError),
                }
            }
            g::GET_RELAYS => {
                inputs::<()>(param_count, params)?;
                let (generation, all) = with(&*self.cell, |h| facts(&*h, relays))?;
                output_values(out, 2, |o| {
                    generation.encode(o)?;
                    all.encode(o)
                })
            }
            GET_LABEL => {
                inputs::<()>(param_count, params)?;
                let label = with(&*self.cell, |h| {
                    crate::transport::label_of(&*h, crate::model::FaceObject::Engine)
                });
                output(out, &label)
            }
            SET_LABEL => {
                let (label,) = inputs::<(String,)>(param_count, params)?;
                crate::transport::set_object_label(
                    &*self.cell,
                    cx,
                    crate::model::FaceObject::Engine,
                    label,
                    anyway_control_device::model::oca_agent::PROP_LABEL,
                )?;
                Ok(0)
            }
            _ if method.level == 3 => Err(OcaStatus::BadMethod),
            _ => dispatch_oca_agent(self, cx, method, param_count, params, out),
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}
