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
//! Class version 3 adds the engine's PTP guards, both off by default: the
//! trusted-leader list (follow only the grandmasters listed) and the step
//! guard's held step (a step of the grandmaster's time beyond the engine's
//! limit, held until accepted). The engine keeps them; the face checks
//! what a controller sends and passes it to the host as a [`Change`].
//!
//! Class version 4 adds the groups of outputs: which sound device of the
//! engine's computer each output port is of, and how that device fares.
//!
//! Class version 5 adds the Dante lines ([`crate::dante`]): streams of a
//! fixed address, each for one Dante receiver that a person subscribed to
//! it once in Dante Controller, and what each of their channels carries.
//! It also adds what the alerts say as numbers and details beside their
//! English text, for a screen that writes the sentence itself.
//!
//! Class version 6 adds a person's word that a Dante line's receiver is set
//! up.
//!
//! Class version 7 adds the Dante output blocks, which replace the lines'
//! own members: an engine that has blocks answers NotImplemented to
//! GetDanteLines, AddDanteLine, AcceptDanteReceiver, SetDanteDelay and
//! SetDanteSetUp, and raises DanteBlocks in place of DanteLines.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::generated::{dispatch_oca_agent, OcaRoot};
use anyway_control_device::model::{
    ClassInfo, EventInfo, Getter, MethodId, MethodInfo, OcaLongBlob, OcaStatus, ParamInfo,
    PropertyId, PropertyInfo, TypeDesc, OCA_AGENT,
};
use anyway_control_device::ocp1::{Encode, Params};
use anyway_control_device::{impl_agent, AgentBase, Context, Object, MAX_TEXT_LEN};

use crate::change::{Change, ChangeSource};
use crate::control_network::cut;
use crate::dante::{self, Held};
use crate::host::{with, Cell, Host};
use crate::model::Applied;
use crate::numbers::{self, class_index, engine as g, roles};
use crate::transport::permit;
use crate::wire::{
    output, output_page, AcknowledgedAlertEntry, AlertDetailsEntry, AlertEntry, ClockPointEntry,
    DanteBlocksEntry, DanteLinesEntry, DantePresenceEntry, DanteReceiverEntry, DanteSourceEntry,
    EventEntry, EventsClearedEntry, FoundDeviceEntry, HealthEntry, HeldStepEntry, OutputGroupEntry,
    StreamSeenEntry, TrustedLeadersEntry, ACKNOWLEDGED_ALERT, ALERT, ALERT_DETAILS, CLOCK_POINT,
    DANTE_BLOCKS, DANTE_LINE, DANTE_LINES, DANTE_PRESENCE, DANTE_RECEIVER, DANTE_SOURCE, EVENT,
    EVENTS_CLEARED, FOUND_DEVICE, HEALTH, HELD_STEP, OUTPUT_GROUP, STREAM_SEEN, TRUSTED_LEADERS,
};

/// The most items one page carries.
pub const PAGE_MAX: u16 = 64;
/// The most alerts GetAlerts answers.
pub const ALERTS_MAX: usize = 64;
/// The most points GetClockHistory answers.
pub const CLOCK_HISTORY_MAX: u16 = 300;
/// The most grandmasters a trusted-leader list holds (as Anyway Stream's
/// allow-list does).
pub const TRUSTED_LEADERS_MAX: usize = 64;

/// The most groups of outputs GetOutputGroups answers.
pub const OUTPUT_GROUPS_MAX: usize = 64;

/// The most entries one answer of GetAlertDetails carries.
pub const ALERT_DETAILS_PAGE_MAX: u16 = 16;
/// The most bytes one answer of GetAlertDetails takes: 15 KiB, so that four
/// answers asked for at once fit what the smallest device queues for a
/// session (a quarter of it is 16 KiB). It ends before the
/// entry that would pass it.
pub const ALERT_DETAILS_BYTES_MAX: usize = 15 * 1024;
/// The most bytes one entry takes encoded. A longer one is left out, as is
/// one with more parts or details than below: nothing is ever cut.
pub const ALERT_DETAILS_ENTRY_BYTES_MAX: usize = 4 * 1024;
/// The most parts of an entry.
pub const ALERT_PARTS_MAX: usize = 16;
/// The most details of a part.
pub const ALERT_PART_DETAILS_MAX: usize = 12;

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
    /// The trusted-leader list, as [`Change::SetTrustedLeaders`] set it:
    /// fills `out` with the grandmasters listed (`00-1D-C1-FF-FE-12-34-56`)
    /// and answers whether the list is on. Off (the default) answers false
    /// with nothing in `out`.
    fn trusted_leaders(&self, out: &mut Vec<String>) -> bool {
        let _ = out;
        false
    }
    /// The step the step guard holds, new minus old, in nanoseconds;
    /// `None` (the default) when none is held or the guard is off. A host
    /// pushes [`Notice::ClockGuards`](crate::model::Notice::ClockGuards)
    /// when it changes.
    fn step_held(&self) -> Option<i64> {
        None
    }
    /// The groups its output ports are in, in the order of their numbers;
    /// none (the default) for an engine that plays on one device. A host
    /// pushes [`Notice::Ports`](crate::model::Notice::Ports) when they
    /// change.
    fn output_groups(&self, out: &mut Vec<OutputGroupEntry>) {
        let _ = out;
    }
    /// All the Dante lines as this engine has them, with their states (the
    /// face makes the pages, and sets `total` and `generation`); `None`
    /// (the default) for an engine that does not do them, whose methods
    /// for them answer NotImplemented. A host pushes
    /// [`Notice::DanteLines`](crate::model::Notice::DanteLines) when
    /// anything in it changes. Counts of packets are not in it.
    fn dante_lines(&self) -> Option<DanteLinesEntry> {
        None
    }
    /// The same as the document the computers of a system pass to each
    /// other: the host's own form, which begins with its version. `None`
    /// (the default) where there is none yet.
    fn dante_document(&self) -> Option<Vec<u8>> {
        None
    }
    /// All the Dante output blocks as this engine has them, with their
    /// states (class version 7; the face makes the pages, and sets `total`
    /// and `generation`); `None` (the default) for an engine that has
    /// none, whose methods for them answer NotImplemented. An engine that
    /// has them answers NotImplemented to the lines' own members whatever
    /// [`EngineFacts::dante_lines`] says. A host pushes
    /// [`Notice::DanteLines`](crate::model::Notice::DanteLines) when
    /// anything in it changes.
    fn dante_blocks(&self) -> Option<DanteBlocksEntry> {
        None
    }
    /// What another engine of the chain needs to place blocks on this one
    /// (class version 7; the face cuts it to what an answer holds); `None`
    /// (the default) for an engine that has no blocks: GetDantePresence
    /// answers NotImplemented.
    fn dante_presence(&self) -> Option<DantePresenceEntry> {
        None
    }
    /// What the alerts raised now say, as numbers and details, in the order
    /// of [`EngineFacts::alerts`]: an entry for each alert whose sentence
    /// has a number, with the same sequence number and text; an alert
    /// without one is absent. `None` (the default) for an engine that
    /// numbers nothing: GetAlertDetails answers NotImplemented.
    fn alert_details(&self) -> Option<Vec<AlertDetailsEntry>> {
        None
    }
    /// The PTP clocks heard on the network, those from `start` on, at most
    /// `count`; a read at 0 has the network asked anew, at most every 10 s,
    /// and what answers is there at the next. It only asks and sets
    /// nothing. `None` (the default) answers NotImplemented.
    fn clocks_heard(
        &self,
        start: u32,
        count: u16,
        out: &mut Vec<crate::wire::ClockHeardEntry>,
    ) -> Option<Page> {
        let _ = (start, count, out);
        None
    }
}

/// An entry's encoded length; `None` for one the bounds leave out.
fn details_len(e: &AlertDetailsEntry) -> Option<usize> {
    let counts = (1..=ALERT_PARTS_MAX).contains(&e.parts.len())
        && e.parts
            .iter()
            .all(|p| p.details.len() <= ALERT_PART_DETAILS_MAX);
    let mut bytes = Vec::new();
    let encodes = counts && e.encode(&mut bytes).is_ok();
    (encodes && bytes.len() <= ALERT_DETAILS_ENTRY_BYTES_MAX).then_some(bytes.len())
}

/// The page of `all` from `start`, and how many there are without those
/// the bounds leave out.
fn details_page(
    all: Vec<AlertDetailsEntry>,
    start: u32,
    count: u16,
) -> (u32, Vec<AlertDetailsEntry>) {
    let kept: Vec<(usize, AlertDetailsEntry)> = all
        .into_iter()
        .filter_map(|e| Some((details_len(&e)?, e)))
        .collect();
    let total = u32::try_from(kept.len()).unwrap_or(u32::MAX);
    // The total, the generation and the list's own count.
    let mut bytes = 4 + 4 + 2;
    let page = kept
        .into_iter()
        .skip(usize::try_from(start).unwrap_or(usize::MAX))
        .take(usize::from(count.min(ALERT_DETAILS_PAGE_MAX)))
        .take_while(|(len, _)| {
            bytes += len;
            bytes <= ALERT_DETAILS_BYTES_MAX
        })
        .map(|(_, e)| e)
        .collect();
    (total, page)
}

pub(crate) fn groups_of(e: &dyn EngineFacts) -> Vec<OutputGroupEntry> {
    let mut all = Vec::new();
    e.output_groups(&mut all);
    all.truncate(OUTPUT_GROUPS_MAX);
    for g in &mut all {
        for text in [&mut g.name, &mut g.now, &mut g.next] {
            let end = cut(text, MAX_TEXT_LEN).len();
            text.truncate(end);
        }
        // Half an ID names nothing, and a name without one cannot be
        // chosen; and only the speakers go anywhere.
        if g.kind != 1 || g.next_id.is_empty() || g.next_id.len() > MAX_TEXT_LEN {
            g.next.clear();
            g.next_id.clear();
        }
    }
    all
}

/// Whether the speakers may be moved to the output `id`: they are silent
/// now, and that is the one they would go to.
fn may_move(e: &dyn EngineFacts, id: &str) -> Result<(), OcaStatus> {
    let all = groups_of(e);
    let speakers = all.iter().find(|g| g.kind == 1);
    match speakers.filter(|g| matches!(g.state, 2 | 3)) {
        None => Err(OcaStatus::InvalidRequest),
        Some(g) if id.is_empty() || g.next_id != id => Err(OcaStatus::ParameterOutOfRange),
        Some(_) => Ok(()),
    }
}

pub(crate) fn trusted_of(e: &dyn EngineFacts) -> TrustedLeadersEntry {
    let mut leaders = Vec::new();
    let on = e.trusted_leaders(&mut leaders);
    if !on {
        leaders.clear();
    }
    leaders.truncate(TRUSTED_LEADERS_MAX);
    TrustedLeadersEntry { on, leaders }
}

pub(crate) fn held_of(e: &dyn EngineFacts) -> HeldStepEntry {
    match e.step_held() {
        Some(by_ns) => HeldStepEntry { held: true, by_ns },
        None => HeldStepEntry::default(),
    }
}

/// A clock identity as eight hex bytes joined by `-`
/// (`00-1D-C1-FF-FE-12-34-56`), either case, in upper case; `None` for
/// any other text, and for all ones (every instance, IEEE 1588-2019
/// 7.5.2.2.3) and all zero (no clock), which name no one clock.
pub fn clock_identity(text: &str) -> Option<String> {
    let b = text.as_bytes();
    if b.len() != 23 {
        return None;
    }
    for (i, c) in b.iter().enumerate() {
        let ok = if i % 3 == 2 {
            *c == b'-'
        } else {
            c.is_ascii_hexdigit()
        };
        if !ok {
            return None;
        }
    }
    let upper = text.to_ascii_uppercase();
    if upper == "FF-FF-FF-FF-FF-FF-FF-FF" || upper == "00-00-00-00-00-00-00-00" {
        return None;
    }
    Some(upper)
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

const ID: TypeDesc = TypeDesc::Array(&TypeDesc::U8, 16);
const UID_IN: ParamInfo = param("UID", "OcaBlobFixedLen<16>", ID);
const NAME_IN: ParamInfo = param("Name", "OcaString", TypeDesc::String);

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
            "TrustedLeaders",
            g::PROP_TRUSTED_LEADERS,
            "AnywayTrustedLeaders",
            TypeDesc::Struct(&TRUSTED_LEADERS),
            g::GET_TRUSTED_LEADERS,
        ),
        property(
            "HeldStep",
            g::PROP_HELD_STEP,
            "AnywayHeldStep",
            TypeDesc::Struct(&HELD_STEP),
            g::GET_HELD_STEP,
        ),
        property(
            "OutputGroups",
            g::PROP_OUTPUT_GROUPS,
            "Vec<AnywayOutputGroup>",
            TypeDesc::List(&TypeDesc::Struct(&OUTPUT_GROUP)),
            g::GET_OUTPUT_GROUPS,
        ),
        property(
            "DanteLines",
            g::PROP_DANTE_LINES,
            "OcaUint32",
            TypeDesc::U32,
            g::GET_DANTE_LINES,
        ),
        property(
            "DanteBlocks",
            g::PROP_DANTE_BLOCKS,
            "OcaUint32",
            TypeDesc::U32,
            g::GET_DANTE_BLOCKS,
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
            "GetTrustedLeaders",
            g::GET_TRUSTED_LEADERS,
            &[],
            &[param(
                "Leaders",
                "AnywayTrustedLeaders",
                TypeDesc::Struct(&TRUSTED_LEADERS),
            )],
        ),
        method(
            "SetTrustedLeaders",
            g::SET_TRUSTED_LEADERS,
            &[
                param("On", "OcaBoolean", TypeDesc::Bool),
                param(
                    "Leaders",
                    "Vec<OcaString>",
                    TypeDesc::List(&TypeDesc::String),
                ),
            ],
            &[],
        ),
        method(
            "GetHeldStep",
            g::GET_HELD_STEP,
            &[],
            &[param(
                "Step",
                "AnywayHeldStep",
                TypeDesc::Struct(&HELD_STEP),
            )],
        ),
        method(
            "AcceptHeldStep",
            g::ACCEPT_HELD_STEP,
            &[param("By", "OcaInt64", TypeDesc::I64)],
            &[],
        ),
        method(
            "GetOutputGroups",
            g::GET_OUTPUT_GROUPS,
            &[],
            &[param(
                "Groups",
                "Vec<AnywayOutputGroup>",
                TypeDesc::List(&TypeDesc::Struct(&OUTPUT_GROUP)),
            )],
        ),
        method(
            "MoveSpeakers",
            g::MOVE_SPEAKERS,
            &[param("ID", "OcaString", TypeDesc::String)],
            &[],
        ),
        method(
            "GetDanteLines",
            g::GET_DANTE_LINES,
            &PAGE_IN,
            &[param(
                "Lines",
                "AnywayDanteLines",
                TypeDesc::Struct(&DANTE_LINES),
            )],
        ),
        method(
            "AddDanteLine",
            g::ADD_DANTE_LINE,
            &[
                param(
                    "Receiver",
                    "AnywayDanteReceiver",
                    TypeDesc::Struct(&DANTE_RECEIVER),
                ),
                param("Channels", "OcaUint16", TypeDesc::U16),
            ],
            &[param(
                "Line",
                "AnywayDanteLine",
                TypeDesc::Struct(&DANTE_LINE),
            )],
        ),
        method("RemoveDanteLine", g::REMOVE_DANTE_LINE, &[UID_IN], &[]),
        method(
            "SetDanteRoute",
            g::SET_DANTE_ROUTE,
            &[
                UID_IN,
                param("Channel", "OcaUint16", TypeDesc::U16),
                param(
                    "Source",
                    "AnywayDanteSource",
                    TypeDesc::Struct(&DANTE_SOURCE),
                ),
            ],
            &[],
        ),
        method(
            "AcceptDanteReceiver",
            g::ACCEPT_DANTE_RECEIVER,
            &[UID_IN, param("DeviceID", "OcaBlobFixedLen<16>", ID)],
            &[],
        ),
        method(
            "SetDanteDelay",
            g::SET_DANTE_DELAY,
            &[param("Delay", "OcaUint16", TypeDesc::U16)],
            &[],
        ),
        method(
            "SetDanteChain",
            g::SET_DANTE_CHAIN,
            &[
                param("DeviceIDs", "Vec<OcaBlobFixedLen<16>>", TypeDesc::List(&ID)),
                param("Ranks", "Vec<OcaUint8>", TypeDesc::List(&TypeDesc::U8)),
            ],
            &[],
        ),
        method(
            "GetDanteDocument",
            g::GET_DANTE_DOCUMENT,
            &[],
            &[param("Document", "OcaLongBlob", TypeDesc::LongBlob)],
        ),
        method(
            "PutDanteDocument",
            g::PUT_DANTE_DOCUMENT,
            &[param("Document", "OcaLongBlob", TypeDesc::LongBlob)],
            &[param("Holds", "OcaUint8", TypeDesc::U8)],
        ),
        method(
            "SetDanteSetUp",
            g::SET_DANTE_SET_UP,
            &[UID_IN, param("SetUp", "OcaBoolean", TypeDesc::Bool)],
            &[],
        ),
        method(
            "GetDanteBlocks",
            g::GET_DANTE_BLOCKS,
            &PAGE_IN,
            &[param(
                "Blocks",
                "AnywayDanteBlocks",
                TypeDesc::Struct(&DANTE_BLOCKS),
            )],
        ),
        method(
            "AddDanteBlock",
            g::ADD_DANTE_BLOCK,
            &[
                NAME_IN,
                param("Channels", "OcaUint16", TypeDesc::U16),
                param("Home", "OcaBlobFixedLen<16>", ID),
            ],
            &[UID_IN],
        ),
        method(
            "RenameDanteBlock",
            g::RENAME_DANTE_BLOCK,
            &[UID_IN, NAME_IN],
            &[],
        ),
        method(
            "SetDanteLabel",
            g::SET_DANTE_LABEL,
            &[
                UID_IN,
                param("Channel", "OcaUint16", TypeDesc::U16),
                param("Label", "OcaString", TypeDesc::String),
            ],
            &[],
        ),
        method(
            "SetDanteBlockDelay",
            g::SET_DANTE_BLOCK_DELAY,
            &[UID_IN, param("Delay", "OcaUint16", TypeDesc::U16)],
            &[],
        ),
        method(
            "SetDanteBlockHome",
            g::SET_DANTE_BLOCK_HOME,
            &[UID_IN, param("Home", "OcaBlobFixedLen<16>", ID)],
            &[],
        ),
        method(
            "TakeOverDanteBlocks",
            g::TAKE_OVER_DANTE_BLOCKS,
            &[param("DeviceID", "OcaBlobFixedLen<16>", ID)],
            &[],
        ),
        method(
            "GetDantePresence",
            g::GET_DANTE_PRESENCE,
            &[],
            &[param(
                "Presence",
                "AnywayDantePresence",
                TypeDesc::Struct(&DANTE_PRESENCE),
            )],
        ),
        method(
            "SetDanteBlockOrder",
            g::SET_DANTE_BLOCK_ORDER,
            &[
                param("UIDs", "Vec<OcaBlobFixedLen<16>>", TypeDesc::List(&ID)),
                param("TakeOver", "OcaBoolean", TypeDesc::Bool),
            ],
            &[],
        ),
        method("RebalanceDanteBlocks", g::REBALANCE_DANTE_BLOCKS, &[], &[]),
        method(
            "GetAlertDetails",
            g::GET_ALERT_DETAILS,
            &PAGE_IN,
            &[
                param("Total", "OcaUint32", TypeDesc::U32),
                param("Generation", "OcaUint32", TypeDesc::U32),
                param(
                    "Details",
                    "Vec<AnywayAlertDetails>",
                    TypeDesc::List(&TypeDesc::Struct(&ALERT_DETAILS)),
                ),
            ],
        ),
        method(
            "GetClocksHeard",
            g::GET_CLOCKS_HEARD,
            &PAGE_IN,
            &[
                param("Total", "OcaUint32", TypeDesc::U32),
                param("Generation", "OcaUint32", TypeDesc::U32),
                param(
                    "Clocks",
                    "Vec<AnywayClockHeard>",
                    TypeDesc::List(&TypeDesc::Struct(&crate::wire::CLOCK_HEARD)),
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

/// The engine's Dante blocks where it has them, else its lines;
/// NotImplemented for one that does neither.
fn held(h: &dyn Host) -> Result<Held, OcaStatus> {
    let (blocks, lines) = facts(h, |e| (e.dante_blocks(), e.dante_lines()))?;
    match (blocks, lines) {
        (Some(b), _) => Ok(Held::Blocks(b)),
        (None, Some(l)) => Ok(Held::Lines(l)),
        (None, None) => Err(OcaStatus::NotImplemented),
    }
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
    pub trusted: Option<TrustedLeadersEntry>,
    pub held: Option<HeldStepEntry>,
    pub groups: Option<Vec<OutputGroupEntry>>,
    pub dante: Option<DanteLinesEntry>,
    pub blocks: Option<DanteBlocksEntry>,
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
    told_trusted: TrustedLeadersEntry,
    told_held: HeldStepEntry,
    told_groups: Vec<OutputGroupEntry>,
    told_dante: Option<DanteLinesEntry>,
    dante_generation: u32,
    told_blocks: Option<DanteBlocksEntry>,
    blocks_generation: u32,
}

impl AnywayEngine {
    pub(crate) fn new(cell: Cell) -> AnywayEngine {
        // What the engine boots with is what controllers are told from: a list
        // on, or a step held, at start is raised when it changes.
        let (told_trusted, told_held, told_groups, told_dante, told_blocks) = with(&*cell, |h| {
            h.engine()
                .map(|e| {
                    let blocks = e.dante_blocks().map(|d| DanteBlocksEntry { wait: 0, ..d });
                    let dante = e.dante_lines().map(|d| DanteLinesEntry { wait: 0, ..d });
                    (trusted_of(e), held_of(e), groups_of(e), dante, blocks)
                })
                .unwrap_or_default()
        });
        AnywayEngine {
            base: AgentBase::new(roles::ENGINE),
            cell,
            told_alerts: None,
            told_event: 0,
            acknowledged: BTreeMap::new(),
            told_acknowledged: Vec::new(),
            cleared: EventsClearedEntry::default(),
            told_trusted,
            told_held,
            told_groups,
            told_dante,
            dante_generation: 1,
            told_blocks,
            blocks_generation: 1,
        }
    }

    /// Raises the trusted-leader list and the held step when they differ
    /// from what was last raised.
    fn settle_guards(
        &mut self,
        cx: &mut Context<'_>,
        trusted: Option<TrustedLeadersEntry>,
        held: Option<HeldStepEntry>,
    ) {
        if let Some(t) = trusted.filter(|t| *t != self.told_trusted) {
            cx.property_changed(g::PROP_TRUSTED_LEADERS, &t);
            self.told_trusted = t;
        }
        if let Some(h) = held.filter(|h| *h != self.told_held) {
            cx.property_changed(g::PROP_HELD_STEP, &h);
            self.told_held = h;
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

    /// One edit of the PTP guards: `check` against the engine's facts
    /// (an input the facts refuse is refused before the hook), then the
    /// checks of every change and the host; answers the guards as they
    /// read after.
    fn edit(
        &self,
        cx: &mut Context<'_>,
        change: Change,
        check: impl FnOnce(&dyn EngineFacts) -> Result<(), OcaStatus>,
    ) -> Result<(TrustedLeadersEntry, HeldStepEntry), OcaStatus> {
        let src = ChangeSource::of(cx.grant());
        with(&*self.cell, |h| {
            facts(&*h, check)??;
            crate::transport::submit(h, &src, change)?;
            facts(&*h, |e| (trusted_of(e), held_of(e)))
        })
    }

    /// Raises the Dante lines' generation when they differ from what they
    /// were when it was last raised. The seconds left (`wait`) are no
    /// difference: a controller counts them down itself.
    fn settle_dante(&mut self, cx: &mut Context<'_>, now: Option<DanteLinesEntry>) {
        let now = now.map(|d| DanteLinesEntry { wait: 0, ..d });
        if let Some(d) = now.filter(|d| self.told_dante.as_ref() != Some(d)) {
            self.dante_generation = self.dante_generation.wrapping_add(1);
            cx.property_changed(g::PROP_DANTE_LINES, &self.dante_generation);
            self.told_dante = Some(d);
        }
    }

    /// Raises the Dante blocks' generation as [`Self::settle_dante`] does
    /// the lines'.
    fn settle_blocks(&mut self, cx: &mut Context<'_>, now: Option<DanteBlocksEntry>) {
        let now = now.map(|d| DanteBlocksEntry { wait: 0, ..d });
        if let Some(d) = now.filter(|d| self.told_blocks.as_ref() != Some(d)) {
            self.blocks_generation = self.blocks_generation.wrapping_add(1);
            cx.property_changed(g::PROP_DANTE_BLOCKS, &self.blocks_generation);
            self.told_blocks = Some(d);
        }
    }

    /// Raises what an engine of blocks or of lines has changed.
    fn settle_held(&mut self, cx: &mut Context<'_>, now: Held) {
        match now {
            Held::Blocks(b) => self.settle_blocks(cx, Some(b)),
            Held::Lines(l) => self.settle_dante(cx, Some(l)),
        }
    }

    /// One edit of the Dante lines or blocks: `check` against them as they
    /// are now, before the hook; then the checks of every change and the
    /// host; answers what it made, with them as they read after.
    fn edit_dante(
        &mut self,
        cx: &mut Context<'_>,
        change: Change,
        check: impl FnOnce(&Held) -> Result<(), OcaStatus>,
    ) -> Result<(Applied, Held), OcaStatus> {
        let src = ChangeSource::of(cx.grant());
        let (applied, after) = with(&*self.cell, |h| {
            check(&held(&*h)?)?;
            let applied = crate::transport::submit(h, &src, change)?;
            Ok::<_, OcaStatus>((applied, held(&*h)?))
        })?;
        self.settle_held(cx, after.clone());
        Ok((applied, after))
    }

    /// One edit of the blocks that is about the block `uid`.
    fn edit_block(
        &mut self,
        cx: &mut Context<'_>,
        change: Change,
        uid: [u8; 16],
    ) -> Result<u8, OcaStatus> {
        self.edit_dante(cx, change, |d| dante::block(d.blocks()?, &uid).map(drop))?;
        Ok(0)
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
            self.settle_acknowledged(cx, &a);
            self.told_alerts = Some(a);
        }
        self.settle_guards(cx, shown.trusted, shown.held);
        if let Some(groups) = shown.groups.filter(|g| *g != self.told_groups) {
            cx.property_changed(g::PROP_OUTPUT_GROUPS, &groups);
            self.told_groups = groups;
        }
        match shown.blocks {
            Some(b) => self.settle_blocks(cx, Some(b)),
            None => self.settle_dante(cx, shown.dante),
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
/// alert, clearing the events, moving the speakers and every change to the
/// Dante lines and blocks are Operate, as routing is; the PTP guards (the trusted-leader list, accepting a held step) are
/// Administer, as the clock settings are.
pub fn method_need(method: MethodId) -> anyway_control_device::Need {
    match method {
        g::ACKNOWLEDGE_ALERT
        | g::CLEAR_EVENTS
        | g::MOVE_SPEAKERS
        | g::ADD_DANTE_LINE
        | g::REMOVE_DANTE_LINE
        | g::SET_DANTE_ROUTE
        | g::ACCEPT_DANTE_RECEIVER
        | g::SET_DANTE_DELAY
        | g::SET_DANTE_CHAIN
        | g::PUT_DANTE_DOCUMENT
        | g::SET_DANTE_SET_UP
        | g::ADD_DANTE_BLOCK
        | g::RENAME_DANTE_BLOCK
        | g::SET_DANTE_LABEL
        | g::SET_DANTE_BLOCK_DELAY
        | g::SET_DANTE_BLOCK_HOME
        | g::TAKE_OVER_DANTE_BLOCKS
        | g::SET_DANTE_BLOCK_ORDER
        | g::REBALANCE_DANTE_BLOCKS => anyway_control_device::Need::Operate,
        g::SET_TRUSTED_LEADERS | g::ACCEPT_HELD_STEP => anyway_control_device::Need::Administer,
        _ => anyway_control_device::method_access(&ANYWAY_ENGINE, method),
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
            g::GET_TRUSTED_LEADERS => {
                inputs::<()>(param_count, params)?;
                output(out, &with(&*self.cell, |h| facts(&*h, trusted_of))?)
            }
            g::SET_TRUSTED_LEADERS => {
                let (on, leaders) = inputs::<(bool, Vec<String>)>(param_count, params)?;
                // Checked before the hook: off carries no list (ParameterError);
                // on, each identity well formed (ParameterError), kept once (the
                // first of each, in order), at most TRUSTED_LEADERS_MAX
                // (ParameterOutOfRange).
                if !on && !leaders.is_empty() {
                    return Err(OcaStatus::ParameterError);
                }
                let mut kept: Vec<String> = Vec::new();
                for t in &leaders {
                    let id = clock_identity(t).ok_or(OcaStatus::ParameterError)?;
                    if !kept.contains(&id) {
                        if kept.len() == TRUSTED_LEADERS_MAX {
                            return Err(OcaStatus::ParameterOutOfRange);
                        }
                        kept.push(id);
                    }
                }
                let leaders = kept;
                let change = Change::SetTrustedLeaders(on.then_some(leaders));
                let trusted = self.edit(cx, change, |_| Ok(()))?;
                self.settle_guards(cx, Some(trusted.0), Some(trusted.1));
                Ok(0)
            }
            g::GET_HELD_STEP => {
                inputs::<()>(param_count, params)?;
                output(out, &with(&*self.cell, |h| facts(&*h, held_of))?)
            }
            g::ACCEPT_HELD_STEP => {
                let (by_ns,) = inputs::<(i64,)>(param_count, params)?;
                // Only the step held now, as the controller read it.
                let after = self.edit(cx, Change::AcceptStep { by_ns }, |e| {
                    if e.step_held() == Some(by_ns) {
                        Ok(())
                    } else {
                        Err(OcaStatus::ParameterOutOfRange)
                    }
                })?;
                self.settle_guards(cx, Some(after.0), Some(after.1));
                Ok(0)
            }
            g::GET_OUTPUT_GROUPS => {
                inputs::<()>(param_count, params)?;
                output(out, &with(&*self.cell, |h| facts(&*h, groups_of))?)
            }
            g::MOVE_SPEAKERS => {
                let (id,) = inputs::<(String,)>(param_count, params)?;
                let change = Change::MoveSpeakers { id: id.clone() };
                self.edit(cx, change, |e| may_move(e, &id))?;
                Ok(0)
            }
            g::GET_DANTE_LINES => {
                let (start, count) = inputs::<(u32, u16)>(param_count, params)?;
                let all = with(&*self.cell, |h| held(&*h)?.lines().cloned())?;
                let mut page = dante::page_of(all, start, count);
                page.generation = self.dante_generation;
                output(out, &page)
            }
            g::ADD_DANTE_LINE => {
                let (receiver, channels) =
                    inputs::<(DanteReceiverEntry, u16)>(param_count, params)?;
                dante::check_receiver(&receiver)?;
                dante::check_channels(channels)?;
                let change = Change::AddDanteLine { receiver, channels };
                let (applied, after) = self.edit_dante(cx, change, |d| d.lines().map(drop))?;
                let (Applied::DanteLine(uid), Held::Lines(mut after)) = (applied, after) else {
                    return Err(OcaStatus::DeviceError);
                };
                after.lines.retain(|l| l.uid == uid);
                let made = dante::page_of(after, 0, 1).lines.pop();
                output(out, &made.ok_or(OcaStatus::DeviceError)?)
            }
            g::REMOVE_DANTE_LINE => {
                let (uid,) = inputs::<([u8; 16],)>(param_count, params)?;
                self.edit_dante(cx, Change::RemoveDanteLine { uid }, |d| d.has(&uid))?;
                Ok(0)
            }
            g::SET_DANTE_ROUTE => {
                let (uid, channel, source) =
                    inputs::<([u8; 16], u16, DanteSourceEntry)>(param_count, params)?;
                let source = dante::check_source(source)?;
                let change = Change::SetDanteRoute {
                    uid,
                    channel,
                    source,
                };
                self.edit_dante(cx, change, |d| dante::check_channel(d, &uid, channel))?;
                Ok(0)
            }
            g::ACCEPT_DANTE_RECEIVER => {
                let (uid, device_id) = inputs::<([u8; 16], [u8; 16])>(param_count, params)?;
                let change = Change::AcceptDanteReceiver { uid, device_id };
                self.edit_dante(cx, change, |d| {
                    dante::check_accept(d.lines()?, &uid, &device_id)
                })?;
                Ok(0)
            }
            g::SET_DANTE_SET_UP => {
                let (uid, set_up) = inputs::<([u8; 16], bool)>(param_count, params)?;
                let change = Change::SetDanteSetUp { uid, set_up };
                self.edit_dante(cx, change, |d| dante::line(d.lines()?, &uid).map(drop))?;
                Ok(0)
            }
            g::SET_DANTE_DELAY => {
                let (ms,) = inputs::<(u16,)>(param_count, params)?;
                dante::check_delay(ms)?;
                self.edit_dante(cx, Change::SetDanteDelay { ms }, |d| d.lines().map(drop))?;
                Ok(0)
            }
            g::SET_DANTE_CHAIN => {
                // Class version 7 adds a rank for each engine; the form of
                // version 5, without ranks, ranks none.
                let (ids, ranks) = if param_count < 2 {
                    let (ids,) = inputs::<(Vec<[u8; 16]>,)>(param_count, params)?;
                    let none = alloc::vec![numbers::dante_rank::NONE; ids.len()];
                    (ids, none)
                } else {
                    inputs::<(Vec<[u8; 16]>, Vec<u8>)>(param_count, params)?
                };
                dante::check_chain(&ids)?;
                dante::check_ranks(&ids, &ranks)?;
                let ranked = ranks.iter().any(|r| *r != numbers::dante_rank::NONE);
                let is_blocks = with(&*self.cell, |h| held(&*h).map(|d| d.blocks().is_ok()))?;
                let change = match is_blocks {
                    true => Change::SetDanteBlockChain(ids.into_iter().zip(ranks).collect()),
                    // The lines know no ranks.
                    false if ranked => return Err(OcaStatus::NotImplemented),
                    false => Change::SetDanteChain(ids),
                };
                self.edit_dante(cx, change, |_| Ok(()))?;
                Ok(0)
            }
            g::GET_DANTE_DOCUMENT => {
                inputs::<()>(param_count, params)?;
                let document = with(&*self.cell, |h| {
                    held(&*h)?;
                    facts(&*h, |e| e.dante_document())
                })?;
                let document = document.unwrap_or_default();
                if document.len() > dante::DOCUMENT_MAX {
                    return Err(OcaStatus::DeviceError);
                }
                output(out, &OcaLongBlob(document))
            }
            g::PUT_DANTE_DOCUMENT => {
                let (document,) = inputs::<(OcaLongBlob,)>(param_count, params)?;
                dante::check_document(&document.0)?;
                let change = Change::PutDanteDocument(document.0);
                match self.edit_dante(cx, change, |_| Ok(()))?.0 {
                    Applied::DanteDocument(holds) => output(out, &holds),
                    _ => Err(OcaStatus::DeviceError),
                }
            }
            g::GET_DANTE_BLOCKS => {
                let (start, count) = inputs::<(u32, u16)>(param_count, params)?;
                let all = with(&*self.cell, |h| held(&*h)?.blocks().cloned())?;
                let mut page = dante::page_of_blocks(all, start, count);
                page.generation = self.blocks_generation;
                output(out, &page)
            }
            g::ADD_DANTE_BLOCK => {
                let (name, channels, home) =
                    inputs::<(String, u16, [u8; 16])>(param_count, params)?;
                dante::check_name(&name)?;
                dante::check_channels(channels)?;
                dante::check_engine(&home)?;
                let change = Change::AddDanteBlock {
                    name,
                    channels,
                    home,
                };
                let (applied, after) = self.edit_dante(cx, change, |d| d.blocks().map(drop))?;
                let (Applied::DanteLine(uid), Held::Blocks(after)) = (applied, after) else {
                    return Err(OcaStatus::DeviceError);
                };
                dante::block(&after, &uid).map_err(|_| OcaStatus::DeviceError)?;
                output(out, &uid)
            }
            g::RENAME_DANTE_BLOCK => {
                let (uid, name) = inputs::<([u8; 16], String)>(param_count, params)?;
                dante::check_name(&name)?;
                self.edit_block(cx, Change::RenameDanteBlock { uid, name }, uid)
            }
            g::SET_DANTE_LABEL => {
                let (uid, channel, label) = inputs::<([u8; 16], u16, String)>(param_count, params)?;
                dante::check_label(&label)?;
                let change = Change::SetDanteLabel {
                    uid,
                    channel,
                    label,
                };
                self.edit_dante(cx, change, |d| {
                    d.blocks()?;
                    dante::check_channel(d, &uid, channel)
                })?;
                Ok(0)
            }
            g::SET_DANTE_BLOCK_DELAY => {
                let (uid, ms) = inputs::<([u8; 16], u16)>(param_count, params)?;
                dante::check_delay(ms)?;
                self.edit_block(cx, Change::SetDanteBlockDelay { uid, ms }, uid)
            }
            g::SET_DANTE_BLOCK_HOME => {
                let (uid, home) = inputs::<([u8; 16], [u8; 16])>(param_count, params)?;
                dante::check_engine(&home)?;
                self.edit_block(cx, Change::SetDanteBlockHome { uid, home }, uid)
            }
            g::TAKE_OVER_DANTE_BLOCKS => {
                let (id,) = inputs::<([u8; 16],)>(param_count, params)?;
                dante::check_engine(&id)?;
                let change = Change::TakeOverDanteBlocks(id);
                self.edit_dante(cx, change, |d| d.blocks().map(drop))?;
                Ok(0)
            }
            g::GET_DANTE_PRESENCE => {
                inputs::<()>(param_count, params)?;
                let presence = with(&*self.cell, |h| facts(&*h, |e| e.dante_presence()))?;
                output(
                    out,
                    &dante::within_presence(presence.ok_or(OcaStatus::NotImplemented)?),
                )
            }
            g::SET_DANTE_BLOCK_ORDER => {
                let (uids, take_over) = inputs::<(Vec<[u8; 16]>, bool)>(param_count, params)?;
                dante::check_order(&uids)?;
                let change = Change::SetDanteBlockOrder { uids, take_over };
                self.edit_dante(cx, change, |d| d.blocks().map(drop))?;
                Ok(0)
            }
            g::REBALANCE_DANTE_BLOCKS => {
                inputs::<()>(param_count, params)?;
                self.edit_dante(cx, Change::RebalanceDanteBlocks, |d| d.blocks().map(drop))?;
                Ok(0)
            }
            g::GET_ALERT_DETAILS => {
                let (start, count) = inputs::<(u32, u16)>(param_count, params)?;
                let all = with(&*self.cell, |h| facts(&*h, |e| e.alert_details()))?;
                let (total, page) =
                    details_page(all.ok_or(OcaStatus::NotImplemented)?, start, count);
                // The generation is reserved: Alerts is what is raised.
                output_page(out, total, 0, &page)
            }
            g::GET_CLOCKS_HEARD => {
                let (start, count) = inputs::<(u32, u16)>(param_count, params)?;
                let mut items = Vec::new();
                let page = with(&*self.cell, |h| {
                    facts(&*h, |e| {
                        e.clocks_heard(start, count.min(PAGE_MAX), &mut items)
                    })
                })?
                .ok_or(OcaStatus::NotImplemented)?;
                items.truncate(usize::from(count.min(PAGE_MAX)));
                output_page(out, page.total, page.generation, &items)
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
