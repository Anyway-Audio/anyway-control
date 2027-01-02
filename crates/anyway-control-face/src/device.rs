// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AnywayDevice object (class index 2, role `Anyway Device`): what the
//! standard classes have no place for, on every core device. A class
//! derived from OcaAgent with a proprietary class ID; its members are at
//! level 3 (AES70-1-2024 6.2.2.6.1).
//!
//! Class version 2 adds the instance: which running device answers
//! ([`Host::instance`]); version 3 the checks and the report
//! ([`Host::checks`], [`Host::report`]).

use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::generated::{dispatch_oca_agent, OcaRoot};
use anyway_control_device::model::{
    ClassInfo, EventInfo, Getter, MethodId, MethodInfo, OcaStatus, ParamInfo, PropertyInfo,
    TypeDesc, OCA_AGENT,
};
use anyway_control_device::ocp1::Params;
use anyway_control_device::{impl_agent, AgentBase, Context, Need, Object, Role};

use crate::change::{Change, ChangeSource};
use crate::history::{role_number, Source};
use crate::host::{with, Cell, Host};
use crate::model::{Applied, ClockSettings, DeviceLimits, EndpointId, Latency};
use crate::numbers::{self, class_index, device as d, latency_kind, roles, source_kind};
use crate::transport::{destination, receivers, senders, submit};
use crate::wire::{
    output, AccessEntry, CheckEntry, ClockEntry, DeviceClockEntry, DeviceInfoEntry,
    DeviceStateEntry, HistoryEntry, LatencyEntry, PowerLossEntry, SendStateEntry, StateEntry,
    ACCESS, CHECK, DEVICE_CLOCK, DEVICE_INFO, DEVICE_STATE, HISTORY_LINE, LATENCY, POWER_LOSS,
    REPORT, SEND_STATE, STATE,
};

/// The most one GetHistory answer carries, encoded: the newest lines that
/// fit.
pub const HISTORY_ANSWER_MAX: usize = 16 * 1024;

/// The highest PTP domain SetClockSettings takes (IEEE 1588-2019: 128 to
/// 255 are reserved).
pub const MAX_DOMAIN: u8 = 127;

const CLASS_ID: [u16; 6] = numbers::class_id(class_index::DEVICE);

const GET_LABEL: MethodId = anyway_control_device::model::oca_agent::GET_LABEL;
const SET_LABEL: MethodId = anyway_control_device::model::oca_agent::SET_LABEL;

const fn param(name: &'static str, type_name: &'static str, ty: TypeDesc) -> ParamInfo {
    ParamInfo {
        name,
        type_name,
        ty,
    }
}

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

const fn getter(method: MethodId) -> Option<Getter> {
    Some(Getter {
        method,
        value: 0,
        min: None,
        max: None,
    })
}

const fn property(
    name: &'static str,
    id: anyway_control_device::model::PropertyId,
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
        getter: getter(get),
        setter: None,
    }
}

const ENDPOINT: ParamInfo = param("Endpoint", "OcaUint32", TypeDesc::U32);

/// The class: AnywayDevice, derived from OcaAgent.
pub static ANYWAY_DEVICE: ClassInfo = ClassInfo {
    name: "AnywayDevice",
    class_id: &CLASS_ID,
    version: numbers::DEVICE_CLASS_VERSION,
    parent: Some(&OCA_AGENT),
    is_abstract: false,
    deprecated: false,
    properties: &[
        property(
            "DeviceInfo",
            d::PROP_DEVICE_INFO,
            "AnywayDeviceInfo",
            TypeDesc::Struct(&DEVICE_INFO),
            d::GET_DEVICE_INFO,
        ),
        property(
            "States",
            d::PROP_STATES,
            "Vec<AnywayState>",
            TypeDesc::List(&TypeDesc::Struct(&STATE)),
            d::GET_STATES,
        ),
        property(
            "SendStates",
            d::PROP_SEND_STATES,
            "Vec<AnywaySendState>",
            TypeDesc::List(&TypeDesc::Struct(&SEND_STATE)),
            d::GET_SEND_STATES,
        ),
        property(
            "DeviceStates",
            d::PROP_DEVICE_STATES,
            "Vec<AnywayDeviceState>",
            TypeDesc::List(&TypeDesc::Struct(&DEVICE_STATE)),
            d::GET_DEVICE_STATES,
        ),
        property(
            "Clock",
            d::PROP_CLOCK,
            "AnywayDeviceClock",
            TypeDesc::Struct(&DEVICE_CLOCK),
            d::GET_CLOCK,
        ),
        property(
            "PowerLossRestore",
            d::PROP_POWER_LOSS_RESTORE,
            "Vec<AnywayPowerLossRestore>",
            TypeDesc::List(&TypeDesc::Struct(&POWER_LOSS)),
            d::GET_POWER_LOSS_RESTORE,
        ),
        property(
            "Instance",
            d::PROP_INSTANCE,
            "OcaBlobFixedLen<16>",
            TypeDesc::Array(&TypeDesc::U8, 16),
            d::GET_INSTANCE,
        ),
        property(
            "Checks",
            d::PROP_CHECKS,
            "Vec<AnywayCheck>",
            TypeDesc::List(&TypeDesc::Struct(&CHECK)),
            d::GET_CHECKS,
        ),
    ],
    methods: &[
        method(
            "GetDeviceInfo",
            d::GET_DEVICE_INFO,
            &[],
            &[param(
                "Info",
                "AnywayDeviceInfo",
                TypeDesc::Struct(&DEVICE_INFO),
            )],
        ),
        method(
            "GetStates",
            d::GET_STATES,
            &[],
            &[param(
                "States",
                "Vec<AnywayState>",
                TypeDesc::List(&TypeDesc::Struct(&STATE)),
            )],
        ),
        method(
            "GetSendStates",
            d::GET_SEND_STATES,
            &[],
            &[param(
                "States",
                "Vec<AnywaySendState>",
                TypeDesc::List(&TypeDesc::Struct(&SEND_STATE)),
            )],
        ),
        method(
            "GetDeviceStates",
            d::GET_DEVICE_STATES,
            &[],
            &[param(
                "States",
                "Vec<AnywayDeviceState>",
                TypeDesc::List(&TypeDesc::Struct(&DEVICE_STATE)),
            )],
        ),
        method(
            "RepickSendGroup",
            d::REPICK_SEND_GROUP,
            &[ENDPOINT],
            &[param("Destination", "OcaString", TypeDesc::String)],
        ),
        method(
            "GetClock",
            d::GET_CLOCK,
            &[],
            &[param(
                "Clock",
                "AnywayDeviceClock",
                TypeDesc::Struct(&DEVICE_CLOCK),
            )],
        ),
        method(
            "SetClockSettings",
            d::SET_CLOCK_SETTINGS,
            &[
                param("Domain", "OcaUint8", TypeDesc::U8),
                param("Priority1", "OcaUint8", TypeDesc::U8),
                param("Priority2", "OcaUint8", TypeDesc::U8),
                param("NeverLead", "OcaBoolean", TypeDesc::Bool),
            ],
            &[],
        ),
        method(
            "GetHistory",
            d::GET_HISTORY,
            &[
                param("Count", "OcaUint16", TypeDesc::U16),
                param("Before", "OcaUint64", TypeDesc::U64),
            ],
            &[param(
                "Lines",
                "Vec<AnywayHistoryLine>",
                TypeDesc::List(&TypeDesc::Struct(&HISTORY_LINE)),
            )],
        ),
        method(
            "GetMyAccess",
            d::GET_MY_ACCESS,
            &[],
            &[param("Access", "AnywayAccess", TypeDesc::Struct(&ACCESS))],
        ),
        method(
            "GetLatencies",
            d::GET_LATENCIES,
            &[],
            &[param(
                "Latencies",
                "Vec<AnywayLatency>",
                TypeDesc::List(&TypeDesc::Struct(&LATENCY)),
            )],
        ),
        method(
            "SetLinkOffset",
            d::SET_LINK_OFFSET,
            &[ENDPOINT, param("Microseconds", "OcaUint32", TypeDesc::U32)],
            &[],
        ),
        method(
            "GetPowerLossRestore",
            d::GET_POWER_LOSS_RESTORE,
            &[],
            &[param(
                "Restore",
                "Vec<AnywayPowerLossRestore>",
                TypeDesc::List(&TypeDesc::Struct(&POWER_LOSS)),
            )],
        ),
        method(
            "SetPowerLossRestore",
            d::SET_POWER_LOSS_RESTORE,
            &[
                param("ONo", "OcaONo", TypeDesc::U32),
                param("Restore", "OcaBoolean", TypeDesc::Bool),
            ],
            &[],
        ),
        method("Restart", d::RESTART, &[], &[]),
        method(
            "FactoryReset",
            d::FACTORY_RESET,
            &[param(
                "DeviceID",
                "OcaBlobFixedLen<16>",
                TypeDesc::Array(&TypeDesc::U8, 16),
            )],
            &[],
        ),
        method(
            "GetInstance",
            d::GET_INSTANCE,
            &[],
            &[param(
                "Instance",
                "OcaBlobFixedLen<16>",
                TypeDesc::Array(&TypeDesc::U8, 16),
            )],
        ),
        method(
            "GetChecks",
            d::GET_CHECKS,
            &[],
            &[param(
                "Checks",
                "Vec<AnywayCheck>",
                TypeDesc::List(&TypeDesc::Struct(&CHECK)),
            )],
        ),
        method(
            "GetReport",
            d::GET_REPORT,
            &[],
            &[param("Report", "AnywayReport", TypeDesc::Struct(&REPORT))],
        ),
        method(
            "GetTextDetails",
            d::GET_TEXT_DETAILS,
            &[param(
                "Texts",
                "Vec<OcaString>",
                TypeDesc::List(&TypeDesc::String),
            )],
            &[param(
                "Details",
                "Vec<AnywayTextDetails>",
                TypeDesc::List(&TypeDesc::Struct(&crate::wire::TEXT_DETAILS)),
            )],
        ),
        method(
            "GetRefusal",
            d::GET_REFUSAL,
            &[],
            &[param(
                "Refusal",
                "AnywayRefusal",
                TypeDesc::Struct(&crate::wire::REFUSAL),
            )],
        ),
    ],
    events: &[EventInfo {
        name: "HistoryAdded",
        id: d::EVENT_HISTORY_ADDED,
        data_type_name: "AnywayHistoryLine",
        data: TypeDesc::Struct(&HISTORY_LINE),
        deprecated: false,
        alias_of: None,
    }],
};

/// A receiver's entry; one with no state yet reads as Missing.
pub(crate) fn states(h: &dyn Host) -> Vec<StateEntry> {
    receivers(h)
        .into_iter()
        .map(|r| {
            let st = r.status.as_ref();
            StateEntry {
                endpoint: r.id.0,
                fine: st.map_or(numbers::fine::MISSING, |s| s.fine.number()),
                flags: st.map_or(0, |s| s.flags),
                name: r.config.stream.name.clone(),
                identity: r.config.stream.identity.clone().unwrap_or_default(),
                last_heard_unix_ms: st.map_or(0, |s| s.last_heard_unix_ms),
                delay_ms: st.map_or(0.0, |s| s.delay_ms),
            }
        })
        .collect()
}

/// A send's entry; one with no state yet reads as NoNetwork.
pub(crate) fn send_states(h: &dyn Host) -> Vec<SendStateEntry> {
    senders(h)
        .into_iter()
        .map(|s| {
            let st = s.status.as_ref();
            SendStateEntry {
                endpoint: s.id.0,
                fine: st.map_or(numbers::send_fine::NO_NETWORK, |s| s.fine.number()),
                flags: st.map_or(0, |s| s.flags),
                name: s.config.name.clone(),
                uid: s.config.uid.clone(),
                destination: destination(&s.config),
                sent: st.map_or(0, |s| s.counters[0]),
            }
        })
        .collect()
}

pub(crate) fn device_states(h: &dyn Host) -> Vec<DeviceStateEntry> {
    h.device_states()
        .iter()
        .map(|s| DeviceStateEntry {
            code: s.code,
            text: s.text.clone(),
        })
        .collect()
}

/// The clock; a device that runs none reads as no clock in domain 0 with
/// a small device's settings.
pub(crate) fn clock(h: &dyn Host) -> DeviceClockEntry {
    match h.clock() {
        Some(c) => DeviceClockEntry {
            clock: c.entry,
            priority1: c.settings.priority1,
            priority2: c.settings.priority2,
            never_lead: c.settings.never_lead,
        },
        None => {
            let s = ClockSettings::SMALL_DEVICE;
            DeviceClockEntry {
                clock: ClockEntry::default(),
                priority1: s.priority1,
                priority2: s.priority2,
                never_lead: s.never_lead,
            }
        }
    }
}

pub(crate) fn info(h: &dyn Host) -> DeviceInfoEntry {
    let f = h.info();
    DeviceInfoEntry {
        core_version: numbers::CORE_VERSION,
        aid: f.aid,
        caps: f.caps,
        state: f.state,
        boot_counter: f.boot_counter,
        restart_count: f.restart_count,
        uptime_s: f.uptime_s,
        time: h.now().into(),
        max_senders: f.limits.max_senders,
        max_receivers: f.limits.max_receivers,
        max_channels_per_send: f.limits.max_channels_per_send,
        history_size: f.limits.history_size,
    }
}

pub(crate) fn power_loss(h: &dyn Host) -> Vec<PowerLossEntry> {
    let mut all = Vec::new();
    h.power_loss_restore(&mut |ono, restore| all.push(PowerLossEntry { ono, restore }));
    all
}

fn latencies(h: &dyn Host) -> Vec<LatencyEntry> {
    let mut all = Vec::new();
    h.latencies(&mut |id, l| {
        let (kind, us) = match l {
            Latency::LinkOffset(us) => (latency_kind::LINK_OFFSET, us),
            Latency::Input(us) => (latency_kind::INPUT, us),
        };
        all.push(LatencyEntry {
            endpoint: id.0,
            kind,
            us,
        })
    });
    all
}

/// Up to `count` lines older than sequence number `before`, newest first,
/// as many as fit in [`HISTORY_ANSWER_MAX`] encoded; a caller pages back
/// with the oldest one's sequence number.
fn history_page(h: &dyn Host, count: u16, before: u64) -> Vec<HistoryEntry> {
    let mut size = 2;
    h.history()
        .lines()
        .rev()
        .filter(|l| l.seq < before)
        .take(usize::from(count))
        .map(HistoryEntry::from)
        .take_while(|e| {
            size += e.wire_len();
            size <= HISTORY_ANSWER_MAX
        })
        .collect()
}

/// What the object may raise: `None` is "not looked at".
#[derive(Default)]
pub(crate) struct Shown {
    pub info: Option<DeviceInfoEntry>,
    pub states: Option<Vec<StateEntry>>,
    pub sends: Option<Vec<SendStateEntry>>,
    pub device: Option<Vec<DeviceStateEntry>>,
    pub clock: Option<DeviceClockEntry>,
    pub power: Option<Vec<PowerLossEntry>>,
    pub checks: Option<Vec<CheckEntry>>,
}

/// The host's checks, no more than are allowed.
pub(crate) fn checks(h: &dyn Host) -> Option<Vec<CheckEntry>> {
    let mut all = h.checks()?;
    all.truncate(numbers::limits::CHECKS);
    Some(all)
}

/// Whether two lists say the same, but for the ages.
fn same_checks(a: &[CheckEntry], b: &[CheckEntry]) -> bool {
    let same = |(a, b): (&CheckEntry, &CheckEntry)| {
        (a.kind, a.result, a.endpoint) == (b.kind, b.result, b.endpoint)
            && a.text == b.text
            && a.parts == b.parts
    };
    a.len() == b.len() && a.iter().zip(b).all(same)
}

impl Shown {
    pub(crate) fn of(h: &dyn Host) -> Shown {
        Shown {
            info: Some(info(h)),
            states: Some(states(h)),
            sends: Some(send_states(h)),
            device: Some(device_states(h)),
            clock: Some(clock(h)),
            power: Some(power_loss(h)),
            checks: checks(h),
        }
    }
}

/// The part of DeviceInfo whose change raises it: not uptime or time.
fn raised_part(i: &DeviceInfoEntry) -> (u32, u32, DeviceLimits) {
    (
        i.caps,
        i.state,
        DeviceLimits {
            max_senders: i.max_senders,
            max_receivers: i.max_receivers,
            max_channels_per_send: i.max_channels_per_send,
            max_channels_per_receive: 0,
            history_size: i.history_size,
        },
    )
}

/// The AnywayDevice object.
pub struct AnywayDevice {
    base: AgentBase,
    cell: Cell,
    told: Shown,
    told_seq: u64,
}

impl AnywayDevice {
    pub(crate) fn new(cell: Cell) -> AnywayDevice {
        let (told, told_seq) = with(&*cell, |h| (Shown::of(&*h), h.history().last_seq()));
        AnywayDevice {
            base: AgentBase::new(roles::DEVICE),
            cell,
            told,
            told_seq,
        }
    }

    /// The sequence number of the last history line raised.
    pub(crate) fn told_seq(&self) -> u64 {
        self.told_seq
    }

    /// Raises what changed since it was last told: called by the
    /// announcer, outside the host cell.
    pub(crate) fn tell(&mut self, cx: &mut Context<'_>, shown: Shown, lines: Vec<HistoryEntry>) {
        if let Some(i) = shown.info {
            let before = self.told.info.as_ref().map(raised_part);
            if before != Some(raised_part(&i)) {
                cx.property_changed(d::PROP_DEVICE_INFO, &i);
                self.told.info = Some(i);
            }
        }
        if let Some(v) = shown
            .states
            .filter(|v| self.told.states.as_ref() != Some(v))
        {
            cx.property_changed(d::PROP_STATES, &v);
            self.told.states = Some(v);
        }
        if let Some(v) = shown.sends {
            self.tell_sends(cx, v);
        }
        if let Some(v) = shown
            .device
            .filter(|v| self.told.device.as_ref() != Some(v))
        {
            cx.property_changed(d::PROP_DEVICE_STATES, &v);
            self.told.device = Some(v);
        }
        // The host says when the clock changed in more than its measured
        // values; that is told.
        if let Some(v) = shown.clock {
            cx.property_changed(d::PROP_CLOCK, &v);
            self.told.clock = Some(v);
        }
        if let Some(v) = shown.power.filter(|v| self.told.power.as_ref() != Some(v)) {
            cx.property_changed(d::PROP_POWER_LOSS_RESTORE, &v);
            self.told.power = Some(v);
        }
        if let Some(v) = shown.checks {
            let told = self.told.checks.as_ref();
            if !told.is_some_and(|t| same_checks(t, &v)) {
                cx.property_changed(d::PROP_CHECKS, &v);
                self.told.checks = Some(v);
            }
        }
        for line in lines {
            if line.seq > self.told_seq {
                self.told_seq = line.seq;
                // To every subscriber alike, a Viewer too: without who.
                cx.event(d::EVENT_HISTORY_ADDED, &line.without_who());
            }
        }
    }

    fn tell_sends(&mut self, cx: &mut Context<'_>, sends: Vec<SendStateEntry>) {
        if self.told.sends.as_ref() != Some(&sends) {
            cx.property_changed(d::PROP_SEND_STATES, &sends);
            self.told.sends = Some(sends);
        }
    }

    /// Submits a change built from the host, then reads what `after` says.
    fn change<R>(
        &mut self,
        cx: &mut Context<'_>,
        make: impl FnOnce(&dyn Host) -> Result<Change, OcaStatus>,
        after: impl FnOnce(&dyn Host, Applied) -> R,
    ) -> Result<R, OcaStatus> {
        let src = ChangeSource::of(cx.grant());
        with(&*self.cell, |h| {
            let change = make(&*h)?;
            let applied = submit(h, &src, change)?;
            Ok(after(&*h, applied))
        })
    }

    fn repick(&mut self, cx: &mut Context<'_>, endpoint: u32) -> Result<String, OcaStatus> {
        let (at, sends) = self.change(
            cx,
            |h| {
                if !senders(h).iter().any(|s| s.id.0 == endpoint) {
                    return Err(OcaStatus::ParameterOutOfRange);
                }
                Ok(Change::RepickGroup(EndpointId(endpoint)))
            },
            |h, applied| {
                let at = match applied {
                    Applied::Destination(at) => at,
                    _ => senders(h)
                        .iter()
                        .find(|s| s.id.0 == endpoint)
                        .map(|s| destination(&s.config))
                        .unwrap_or_default(),
                };
                (at, send_states(h))
            },
        )?;
        self.tell_sends(cx, sends);
        Ok(at)
    }

    fn my_access(&self, cx: &Context<'_>) -> AccessEntry {
        let locked = with(&*self.cell, |h| h.info().locked());
        match cx.grant() {
            Some(g) => {
                let s = Source::of(g);
                AccessEntry {
                    role: role_number(g.role),
                    principal_kind: s.kind,
                    principal_name: s.name,
                    locked,
                }
            }
            None => AccessEntry {
                role: role_number(Role::Admin),
                principal_kind: source_kind::DEVICE,
                principal_name: String::new(),
                locked,
            },
        }
    }
}

fn none(param_count: u8, params: &[u8]) -> Result<(), OcaStatus> {
    <() as Params>::decode_params(param_count, params).map_err(crate::wire::decode_status)
}

fn inputs<P: Params>(param_count: u8, params: &[u8]) -> Result<P, OcaStatus> {
    P::decode_params(param_count, params).map_err(crate::wire::decode_status)
}

impl OcaRoot for AnywayDevice {}
impl_agent!(AnywayDevice, base);

/// The Need of an AnywayDevice method: the reads are Read; repicking a
/// send's group and a link offset are Operate, as routing is; the clock
/// settings, the power-loss flags, restart and factory reset are
/// Administer.
pub fn method_need(method: MethodId) -> Need {
    match method {
        d::REPICK_SEND_GROUP | d::SET_LINK_OFFSET | d::GET_REPORT => Need::Operate,
        d::SET_CLOCK_SETTINGS | d::SET_POWER_LOSS_RESTORE | d::RESTART | d::FACTORY_RESET => {
            Need::Administer
        }
        _ => anyway_control_device::method_access(&ANYWAY_DEVICE, method),
    }
}

impl Object for AnywayDevice {
    fn class(&self) -> &'static ClassInfo {
        &ANYWAY_DEVICE
    }

    /// Reads are Read; the re-pick and the link offset are Operate, as
    /// routing is; the clock settings, the power-loss flags, restart and
    /// factory reset are Administer.
    fn method_access(&self, method: MethodId) -> Need {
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
            d::GET_DEVICE_INFO => {
                none(param_count, params)?;
                output(out, &with(&*self.cell, |h| info(&*h)))
            }
            d::GET_STATES => {
                none(param_count, params)?;
                output(out, &with(&*self.cell, |h| states(&*h)))
            }
            d::GET_SEND_STATES => {
                none(param_count, params)?;
                output(out, &with(&*self.cell, |h| send_states(&*h)))
            }
            d::GET_DEVICE_STATES => {
                none(param_count, params)?;
                output(out, &with(&*self.cell, |h| device_states(&*h)))
            }
            d::REPICK_SEND_GROUP => {
                let (endpoint,) = inputs::<(u32,)>(param_count, params)?;
                let at = self.repick(cx, endpoint)?;
                output(out, &at)
            }
            d::GET_CLOCK => {
                none(param_count, params)?;
                output(out, &with(&*self.cell, |h| clock(&*h)))
            }
            d::SET_CLOCK_SETTINGS => {
                let (domain, priority1, priority2, never_lead) =
                    inputs::<(u8, u8, u8, bool)>(param_count, params)?;
                if domain > MAX_DOMAIN {
                    return Err(OcaStatus::ParameterOutOfRange);
                }
                let settings = ClockSettings {
                    domain,
                    priority1,
                    priority2,
                    never_lead,
                };
                let now = self.change(cx, |_| Ok(Change::SetClock(settings)), |h, _| clock(h))?;
                cx.property_changed(d::PROP_CLOCK, &now);
                self.told.clock = Some(now);
                Ok(0)
            }
            d::GET_HISTORY => {
                let (count, before) = match param_count {
                    2 => inputs::<(u16, u64)>(param_count, params)?,
                    _ => inputs::<(u16,)>(param_count, params).map(|(c,)| (c, u64::MAX))?,
                };
                // Who administered the device, and from where, is for a
                // session that may at least operate it (and the device's
                // own code).
                let who = cx.grant().is_none_or(|g| g.role >= Role::Operator);
                let mut page = with(&*self.cell, |h| history_page(&*h, count, before));
                if !who {
                    page = page.into_iter().map(HistoryEntry::without_who).collect();
                }
                output(out, &page)
            }
            d::GET_MY_ACCESS => {
                none(param_count, params)?;
                output(out, &self.my_access(cx))
            }
            d::GET_LATENCIES => {
                none(param_count, params)?;
                output(out, &with(&*self.cell, |h| latencies(&*h)))
            }
            d::SET_LINK_OFFSET => {
                let (endpoint, us) = inputs::<(u32, u32)>(param_count, params)?;
                self.change(
                    cx,
                    |h| {
                        if !receivers(h).iter().any(|r| r.id.0 == endpoint) {
                            return Err(OcaStatus::ParameterOutOfRange);
                        }
                        Ok(Change::SetLinkOffset {
                            id: EndpointId(endpoint),
                            us,
                        })
                    },
                    |_, _| (),
                )?;
                Ok(0)
            }
            d::GET_POWER_LOSS_RESTORE => {
                none(param_count, params)?;
                output(out, &with(&*self.cell, |h| power_loss(&*h)))
            }
            d::SET_POWER_LOSS_RESTORE => {
                let (ono, on) = inputs::<(u32, bool)>(param_count, params)?;
                let now = self.change(
                    cx,
                    |h| {
                        if !power_loss(h).iter().any(|p| p.ono == ono) {
                            return Err(OcaStatus::ParameterOutOfRange);
                        }
                        Ok(Change::SetPowerLossRestore { ono, on })
                    },
                    |h, _| power_loss(h),
                )?;
                if self.told.power.as_ref() != Some(&now) {
                    cx.property_changed(d::PROP_POWER_LOSS_RESTORE, &now);
                    self.told.power = Some(now);
                }
                Ok(0)
            }
            d::GET_INSTANCE => {
                none(param_count, params)?;
                // All zero would make every device that says it one.
                let said = with(&*self.cell, |h| h.instance());
                let said = said.filter(|i| *i != [0; 16]);
                output(out, &said.ok_or(OcaStatus::NotImplemented)?)
            }
            d::GET_CHECKS => {
                none(param_count, params)?;
                let checks = with(&*self.cell, |h| checks(&*h));
                output(out, &checks.ok_or(OcaStatus::NotImplemented)?)
            }
            d::GET_REPORT => {
                none(param_count, params)?;
                let report = with(&*self.cell, |h| h.report()).map_err(|e| e.status())?;
                if report.text.0.len() > numbers::limits::REPORT_BYTES {
                    return Err(OcaStatus::BufferOverflow);
                }
                output(out, &report)
            }
            d::GET_TEXT_DETAILS => {
                let (texts,) = inputs::<(Vec<String>,)>(param_count, params)?;
                let all = with(&*self.cell, |h| crate::details::of_texts(&*h, &texts));
                output(out, &all.ok_or(OcaStatus::NotImplemented)?)
            }
            d::GET_REFUSAL => {
                none(param_count, params)?;
                output(out, &crate::details::refusal(cx))
            }
            d::RESTART => {
                none(param_count, params)?;
                self.change(
                    cx,
                    |h| {
                        if h.info().locked() {
                            return Err(OcaStatus::Locked);
                        }
                        Ok(Change::Restart)
                    },
                    |_, _| (),
                )?;
                Ok(0)
            }
            d::FACTORY_RESET => {
                let (aid,) = inputs::<([u8; 16],)>(param_count, params)?;
                self.change(
                    cx,
                    |h| {
                        let f = h.info();
                        if f.locked() {
                            return Err(OcaStatus::Locked);
                        }
                        if f.aid != aid {
                            return Err(OcaStatus::ParameterError);
                        }
                        Ok(Change::FactoryReset)
                    },
                    |_, _| (),
                )?;
                Ok(0)
            }
            GET_LABEL => {
                inputs::<()>(param_count, params)?;
                let label = with(&*self.cell, |h| {
                    crate::transport::label_of(&*h, crate::model::FaceObject::Device)
                });
                output(out, &label)
            }
            SET_LABEL => {
                let (label,) = inputs::<(String,)>(param_count, params)?;
                crate::transport::set_object_label(
                    &*self.cell,
                    cx,
                    crate::model::FaceObject::Device,
                    label,
                    anyway_control_device::model::oca_agent::PROP_LABEL,
                )?;
                Ok(0)
            }
            _ if method.level == 3 => Err(OcaStatus::BadMethod),
            _ => dispatch_oca_agent(self, cx, method, param_count, params, out),
        }
    }

    fn reason(&mut self) -> Option<Vec<u8>> {
        crate::details::reason(&*self.cell)
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}
