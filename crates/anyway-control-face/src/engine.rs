// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AnywayEngine object (class index 3, role `Anyway Engine`, feature
//! `engine`): what an engine sees of the network and of its own health,
//! only on a device with capability bit 4. Its lists that can grow past 64
//! are paged: `(start, count)` answers `(total, generation, items)`, and
//! their property raises only the generation.

use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::generated::{dispatch_oca_agent, OcaRoot};
use anyway_control_device::model::{
    ClassInfo, EventInfo, Getter, MethodId, MethodInfo, OcaStatus, ParamInfo, PropertyId,
    PropertyInfo, TypeDesc, OCA_AGENT,
};
use anyway_control_device::ocp1::Params;
use anyway_control_device::{impl_agent, AgentBase, Context, Object};

use crate::host::{with, Cell, Host};
use crate::numbers::{self, class_index, engine as g, roles};
use crate::wire::{
    output, output_page, AlertEntry, ClockPointEntry, EventEntry, FoundDeviceEntry, HealthEntry,
    StreamSeenEntry, ALERT, CLOCK_POINT, EVENT, FOUND_DEVICE, HEALTH, STREAM_SEEN,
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
}

const CLASS_ID: [u16; 6] = numbers::class_id(class_index::ENGINE);

const SET_LABEL: MethodId = MethodId { level: 2, index: 2 };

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
    version: numbers::CLASS_VERSION,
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

/// What the announcer found for the engine object.
#[derive(Default)]
pub(crate) struct EngineShown {
    pub streams_seen: Option<u32>,
    pub devices_found: Option<u32>,
    pub alerts: Option<Vec<AlertEntry>>,
    pub events: Vec<EventEntry>,
}

/// The AnywayEngine object.
pub struct AnywayEngine {
    base: AgentBase,
    cell: Cell,
    told_alerts: Option<Vec<AlertEntry>>,
    told_event: u64,
}

impl AnywayEngine {
    pub(crate) fn new(cell: Cell) -> AnywayEngine {
        AnywayEngine {
            base: AgentBase::new(roles::ENGINE),
            cell,
            told_alerts: None,
            told_event: 0,
        }
    }

    pub(crate) fn told_event(&self) -> u64 {
        self.told_event
    }

    pub(crate) fn tell(&mut self, cx: &mut Context<'_>, shown: EngineShown) {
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
    P::decode_params(param_count, params).map_err(|_| OcaStatus::ParameterError)
}

impl OcaRoot for AnywayEngine {}
impl_agent!(AnywayEngine, base);

impl Object for AnywayEngine {
    fn class(&self) -> &'static ClassInfo {
        &ANYWAY_ENGINE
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
            SET_LABEL => Err(OcaStatus::NotImplemented),
            _ if method.level == 3 => Err(OcaStatus::BadMethod),
            _ => dispatch_oca_agent(self, cx, method, param_count, params, out),
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}
