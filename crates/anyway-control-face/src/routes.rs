// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! AnywayRoutes (class index 7, role `Anyway Routes`): routes changed by
//! what is to be different, not given whole; the sets of routes an engine
//! keeps; and the place of a computer.
//!
//! Two controllers that change one stream's outputs at once each made
//! their map of the same one before, so with SetEndpointChannelMap the
//! later call takes the earlier one's change back, and both are told OK.
//! With ChangeEndpointChannelMap each says its own entries alone. A Take
//! says several outputs' sources at once: all of it is done, or nothing.
//!
//! The face reads and checks what a controller gives; what a Take, a set
//! or a place does is the host's ([`RoutesFacts`], [`Change`]).

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use anyway_control_device::generated::{dispatch_oca_agent, OcaRoot};
use anyway_control_device::model::{
    oca_media_transport_application, ClassInfo, Getter, MethodId, MethodInfo, OcaIODirection,
    OcaMultiMap, OcaPortID, OcaStatus, ParamInfo, PropertyInfo, TypeDesc, OCA_AGENT,
    OCA_MEDIA_TRANSPORT_APPLICATION,
};
use anyway_control_device::ocp1::Params;
use anyway_control_device::{impl_agent, AgentBase, Context, Need, Object};

use crate::change::{Change, ChangeSource};
use crate::host::{with, Cell, Host};
use crate::model::{Applied, EndpointId, MapEntry, Refused};
use crate::numbers::{self, class_index, limits, roles, routes as r, set_flags};
use crate::transport::{check_text, submit};
use crate::wire::{
    decode_status, formatted, output, PlaceEntry, PlaceStateEntry, SetEntry, SetHeadEntry, SetLine,
    SourceKey, TakeEntry, PLACE, PLACE_STATE, SET, SET_HEAD, TAKE, TAKE_ANSWER,
};

const CLASS_ID: [u16; 6] = numbers::class_id(class_index::ROUTES);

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

/// A channel map, as the standard's SetEndpointChannelMap describes its
/// own.
const MAP: TypeDesc = {
    let methods = OCA_MEDIA_TRANSPORT_APPLICATION.methods;
    let wanted = oca_media_transport_application::SET_ENDPOINT_CHANNEL_MAP;
    let mut i = 0;
    while methods[i].id.level != wanted.level || methods[i].id.index != wanted.index {
        i += 1;
    }
    methods[i].inputs[1].ty
};
const SET_ID: ParamInfo = param(
    "ID",
    "OcaBlobFixedLen<16>",
    TypeDesc::Array(&TypeDesc::U8, 16),
);
const COUNTER: ParamInfo = param("Counter", "OcaUint32", TypeDesc::U32);

/// The class: AnywayRoutes, derived from OcaAgent.
pub static ANYWAY_ROUTES: ClassInfo = ClassInfo {
    name: "AnywayRoutes",
    class_id: &CLASS_ID,
    version: numbers::ROUTES_CLASS_VERSION,
    parent: Some(&OCA_AGENT),
    is_abstract: false,
    deprecated: false,
    properties: &[PropertyInfo {
        name: "Sets",
        id: r::PROP_SETS,
        type_name: "OcaUint32",
        ty: TypeDesc::U32,
        deprecated: false,
        alias_of: None,
        getter: Some(Getter {
            method: r::GET_SETS,
            value: 0,
            min: None,
            max: None,
        }),
        setter: None,
    }],
    methods: &[
        method(
            "ChangeEndpointChannelMap",
            r::CHANGE_ENDPOINT_CHANNEL_MAP,
            &[
                param("Endpoint", "OcaUint32", TypeDesc::U32),
                param("Set", "OcaMultiMap<OcaUint16, OcaPortID>", MAP),
                param("Clear", "OcaMultiMap<OcaUint16, OcaPortID>", MAP),
            ],
            &[],
        ),
        method(
            "Take",
            r::TAKE,
            &[param("Take", "AnywayTake", TypeDesc::Struct(&TAKE))],
            &[param(
                "Answer",
                "AnywayTakeAnswer",
                TypeDesc::Struct(&TAKE_ANSWER),
            )],
        ),
        method(
            "GetSets",
            r::GET_SETS,
            &[],
            &[
                COUNTER,
                param(
                    "Sets",
                    "Vec<AnywaySetHead>",
                    TypeDesc::List(&TypeDesc::Struct(&SET_HEAD)),
                ),
            ],
        ),
        method(
            "GetSet",
            r::GET_SET,
            &[SET_ID],
            &[param("Set", "AnywaySet", TypeDesc::Struct(&SET))],
        ),
        method(
            "PutSet",
            r::PUT_SET,
            &[param("Set", "AnywaySet", TypeDesc::Struct(&SET))],
            &[],
        ),
        method(
            "GetPlace",
            r::GET_PLACE,
            &[],
            &[param("Place", "AnywayPlace", TypeDesc::Struct(&PLACE))],
        ),
        method(
            "TakePlace",
            r::TAKE_PLACE,
            &[
                param("Place", "AnywayPlace", TypeDesc::Struct(&PLACE)),
                param("Known", "OcaUint64", TypeDesc::U64),
            ],
            &[],
        ),
        method(
            "GetPlaceState",
            r::GET_PLACE_STATE,
            &[],
            &[param(
                "State",
                "AnywayPlaceState",
                TypeDesc::Struct(&PLACE_STATE),
            )],
        ),
        method(
            "SetPlacePlays",
            r::SET_PLACE_PLAYS,
            &[param("Plays", "OcaBoolean", TypeDesc::Bool)],
            &[],
        ),
    ],
    events: &[],
};

/// What a host with an AnywayRoutes object shows of it
/// ([`Host::routes`]). Each part is NotImplemented by default; what
/// changes something goes through [`Host::apply`].
pub trait RoutesFacts {
    /// Whether it does [`Change::Take`].
    fn takes(&self) -> bool {
        false
    }
    /// The sets it keeps, the marks of deleted ones and those made for
    /// Undo, with a number that goes up whenever the list changes (then
    /// it pushes [`Notice::Sets`](crate::model::Notice::Sets)); `None`,
    /// it keeps none.
    fn sets(&self) -> Option<(u32, Vec<SetHeadEntry>)> {
        None
    }
    /// One set.
    fn set(&self, id: &[u8; 16]) -> Option<SetEntry> {
        let _ = id;
        None
    }
    /// Its place, for the one who asks (`src`: the history says who).
    ///
    /// # Errors
    ///
    /// Why it gives none; [`Refused::NotImplemented`] by default.
    fn place(&self, src: &ChangeSource) -> Result<PlaceEntry, Refused> {
        let _ = src;
        Err(Refused::NotImplemented)
    }
    /// Whether it plays in its place; `None`, it knows no places.
    fn place_state(&self) -> Option<PlaceStateEntry> {
        None
    }
}

/// Whether a Take can be done as far as it can be told without the host:
/// at most `limits::TAKE_LINES` lines, each output once and not 0, each
/// source nothing or a stream with a channel; without lines, a set.
///
/// # Errors
///
/// The status a controller is answered.
pub fn check_take(t: &TakeEntry) -> Result<(), OcaStatus> {
    if t.number == [0; 8] || (t.lines.is_empty() && t.set == [0; 16]) {
        return Err(OcaStatus::ParameterError);
    }
    if t.lines.len() > limits::TAKE_LINES {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    check_text(&t.name)?;
    let source = |s: &SourceKey| {
        for text in [&s.uid, &s.name, &s.origin] {
            check_text(text)?;
        }
        let names = !(s.name.is_empty() && s.uid.is_empty() && s.session_id == 0);
        if s.is_nothing() || (names && s.channel != 0) {
            Ok(())
        } else {
            Err(OcaStatus::ParameterError)
        }
    };
    let mut outputs = BTreeSet::new();
    for l in &t.lines {
        if l.output == 0 || !outputs.insert(l.output) {
            return Err(OcaStatus::ParameterError);
        }
        source(&l.to)?;
        source(&l.expects)?;
    }
    Ok(())
}

/// Whether a set can be kept: its names, its limits, each device and each
/// output once, each line's send there. A line of a kind not known is
/// left as it is.
///
/// # Errors
///
/// The status a controller is answered.
pub fn check_set(s: &SetEntry) -> Result<(), OcaStatus> {
    let bad = Err(OcaStatus::ParameterError);
    let deleted = s.flags & set_flags::DELETED != 0;
    if s.format != crate::wire::FORMAT
        || s.name.chars().count() > limits::SET_NAME
        || s.line_count() > limits::SET_LINES
        || s.earlier.len() > limits::SET_EARLIER
    {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    if s.id == [0; 16]
        || s.edit == [0; 16]
        || s.earlier.contains(&s.edit)
        || (s.name.trim().is_empty() && !deleted)
        || (deleted && !(s.sends.is_empty() && s.devices.is_empty()))
    {
        return bad;
    }
    check_text(&s.name)?;
    check_text(&s.saved_by)?;
    for d in &s.sends {
        for text in [&d.device_name, &d.uid, &d.name, &d.origin] {
            check_text(text)?;
        }
        d.channels.iter().try_for_each(|n| check_text(n))?;
    }
    let there = |source: Option<(u16, u16)>| {
        source.is_none_or(|(send, channel)| usize::from(send) < s.sends.len() && channel != 0)
    };
    let mut ids = BTreeSet::new();
    for d in &s.devices {
        check_text(&d.name)?;
        check_text(&d.location)?;
        if d.device_id == [0; 16] {
            if d.name.is_empty() {
                return bad;
            }
        } else if !ids.insert(d.device_id) {
            return bad;
        }
        let mut numbers = BTreeSet::new();
        for o in &d.outputs {
            check_text(&o.name)?;
            if o.number == 0 || !numbers.insert(o.number) {
                return bad;
            }
        }
        let mut routed = BTreeSet::new();
        for l in &d.lines {
            let (output, good) = match l.read() {
                Some(SetLine::Route { output, source }) => (output, there(source)),
                Some(SetLine::Undo {
                    output,
                    source,
                    made,
                }) => (output, there(source) && there(made)),
                // One of a kind known that does not read is cut short.
                None if matches!(l.kind, numbers::set_line::ROUTE | numbers::set_line::UNDO) => {
                    return bad
                }
                None => continue,
            };
            if !good || output == 0 || !routed.insert(output) {
                return bad;
            }
        }
    }
    Ok(())
}

fn check_place(p: &PlaceEntry, known: u64) -> Result<(), OcaStatus> {
    if p.device_id == [0; 16]
        || core::str::from_utf8(&p.patch.0).is_err()
        || core::str::from_utf8(&p.labels.0).is_err()
    {
        return Err(OcaStatus::ParameterError);
    }
    // One more than the highest known has to fit.
    if p.number.max(known) >= limits::PLACE_NUMBER {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    check_text(&p.version)
}

type Entries = OcaMultiMap<u16, OcaPortID>;

/// The AnywayRoutes object.
pub struct AnywayRoutes {
    base: AgentBase,
    cell: Cell,
    told_sets: Option<u32>,
}

/// The number of the host's list of sets.
pub(crate) fn sets_of(h: &dyn Host) -> Option<u32> {
    h.routes()?.sets().map(|(n, _)| n)
}

fn facts<R>(
    h: &dyn Host,
    f: impl FnOnce(&dyn RoutesFacts) -> Result<R, OcaStatus>,
) -> Result<R, OcaStatus> {
    f(h.routes().ok_or(OcaStatus::NotImplemented)?)
}

fn inputs<P: Params>(param_count: u8, params: &[u8]) -> Result<P, OcaStatus> {
    P::decode_params(param_count, params).map_err(decode_status)
}

impl AnywayRoutes {
    pub(crate) fn new(cell: Cell) -> AnywayRoutes {
        let told_sets = with(&*cell, |h| sets_of(&*h));
        AnywayRoutes {
            base: AgentBase::new(roles::ROUTES),
            cell,
            told_sets,
        }
    }

    /// Raises the sets' number when it is another than was last raised.
    pub(crate) fn tell(&mut self, cx: &mut Context<'_>, sets: Option<u32>) {
        if let Some(n) = sets.filter(|n| self.told_sets != Some(*n)) {
            cx.property_changed(r::PROP_SETS, &n);
            self.told_sets = Some(n);
        }
    }

    /// Asked before a large input is read: an engine that does not do it
    /// holds none of it.
    fn does(&self, f: impl FnOnce(&dyn RoutesFacts) -> bool) -> Result<(), OcaStatus> {
        with(&*self.cell, |h| {
            facts(&*h, |x| f(x).then_some(()).ok_or(OcaStatus::NotImplemented))
        })
    }

    fn put_set(&mut self, cx: &mut Context<'_>, set: SetEntry) -> Result<(), OcaStatus> {
        check_set(&set)?;
        if set.flags & set_flags::UNDO != 0 {
            return Err(OcaStatus::ParameterError);
        }
        let src = ChangeSource::of(cx.grant());
        let sets = with(&*self.cell, |h| {
            let (_, heads) = facts(&*h, |x| x.sets().ok_or(OcaStatus::NotImplemented))?;
            let held = heads.iter().find(|s| s.id == set.id);
            // The same edit again: its answer was lost.
            if held.is_some_and(|s| s.edit == set.edit) {
                return Ok(None);
            }
            // Made from another edit than the one here: changed on another
            // screen meanwhile.
            if held.is_some_and(|s| !set.earlier.contains(&s.edit)) {
                return Err(OcaStatus::InvalidRequest);
            }
            let protected = (set.flags | held.map_or(0, |s| s.flags)) & set_flags::PROTECTED != 0;
            submit(h, &src, Change::PutSet { set, protected })?;
            Ok(sets_of(&*h))
        })?;
        self.tell(cx, sets);
        Ok(())
    }
}

impl OcaRoot for AnywayRoutes {}
impl_agent!(AnywayRoutes, base);

/// The Need of an AnywayRoutes method: routes and sets are Operate (a
/// protected set Administer, which its change says), a place's content and
/// what it does Administer, the rest Read.
pub fn method_need(method: MethodId) -> Need {
    match method {
        r::CHANGE_ENDPOINT_CHANNEL_MAP | r::TAKE | r::PUT_SET => Need::Operate,
        r::GET_PLACE | r::TAKE_PLACE | r::SET_PLACE_PLAYS => Need::Administer,
        _ => anyway_control_device::method_access(&ANYWAY_ROUTES, method),
    }
}

impl Object for AnywayRoutes {
    fn class(&self) -> &'static ClassInfo {
        &ANYWAY_ROUTES
    }

    fn reason(&mut self) -> Option<Vec<u8>> {
        crate::details::reason(&*self.cell)
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }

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
        let src = ChangeSource::of(cx.grant());
        match method {
            r::CHANGE_ENDPOINT_CHANNEL_MAP => {
                let (id, set, clear) = inputs::<(u32, Entries, Entries)>(param_count, params)
                    .map_err(|_| OcaStatus::BadFormat)?;
                // Read, joined and saved with the host held: nobody's change
                // comes between.
                with(&*self.cell, |h| {
                    if let Some(change) = joined(&*h, EndpointId(id), &set.0, &clear.0)? {
                        submit(h, &src, change)?;
                    }
                    Ok(0)
                })
            }
            r::TAKE => {
                self.does(|x| x.takes())?;
                let (take,) = formatted::<(TakeEntry,)>(param_count, params, limits::SET_BYTES)?;
                check_take(&take)?;
                let (applied, sets) = with(&*self.cell, |h| {
                    let applied = submit(h, &src, Change::Take(take))?;
                    Ok::<_, OcaStatus>((applied, sets_of(&*h)))
                })?;
                self.tell(cx, sets);
                match applied {
                    Applied::Take(answer) => output(out, &answer),
                    _ => Err(OcaStatus::DeviceError),
                }
            }
            r::GET_SETS => {
                inputs::<()>(param_count, params)?;
                let (n, sets) = with(&*self.cell, |h| {
                    facts(&*h, |x| x.sets().ok_or(OcaStatus::NotImplemented))
                })?;
                output(out, &n)?;
                output(out, &sets)?;
                Ok(2)
            }
            r::GET_SET => {
                self.does(|x| x.sets().is_some())?;
                let (id,) = inputs::<([u8; 16],)>(param_count, params)?;
                let set = with(&*self.cell, |h| facts(&*h, |x| Ok(x.set(&id))))?;
                output(out, &set.ok_or(OcaStatus::ParameterOutOfRange)?)
            }
            r::PUT_SET => {
                self.does(|x| x.sets().is_some())?;
                let (set,) = formatted::<(SetEntry,)>(param_count, params, limits::SET_BYTES)?;
                self.put_set(cx, set)?;
                Ok(0)
            }
            r::GET_PLACE => {
                inputs::<()>(param_count, params)?;
                let place = with(&*self.cell, |h| {
                    facts(&*h, |x| x.place(&src).map_err(|e| e.status()))
                })?;
                if place.patch.0.len() + place.labels.0.len() > limits::PLACE_BYTES {
                    return Err(OcaStatus::BufferOverflow);
                }
                output(out, &place)
            }
            r::TAKE_PLACE => {
                self.does(|x| x.place_state().is_some())?;
                let (place, known) =
                    formatted::<(PlaceEntry, u64)>(param_count, params, limits::PLACE_BYTES)?;
                check_place(&place, known)?;
                with(&*self.cell, |h| {
                    submit(h, &src, Change::TakePlace { place, known })
                })?;
                Ok(0)
            }
            r::GET_PLACE_STATE => {
                inputs::<()>(param_count, params)?;
                let state = with(&*self.cell, |h| {
                    facts(&*h, |x| x.place_state().ok_or(OcaStatus::NotImplemented))
                })?;
                output(out, &state)
            }
            r::SET_PLACE_PLAYS => {
                self.does(|x| x.place_state().is_some())?;
                let (plays,) = inputs::<(bool,)>(param_count, params)?;
                with(&*self.cell, |h| {
                    submit(h, &src, Change::SetPlacePlays(plays))
                })?;
                Ok(0)
            }
            _ if method.level == 3 => Err(OcaStatus::BadMethod),
            _ => dispatch_oca_agent(self, cx, method, param_count, params, out),
        }
    }
}

/// The change that puts the entries of `set` in endpoint `id`'s map and takes those of `clear` out
/// of it, which go only as they are given: channel and port. A subscription left with none is
/// removed. None: nothing would be different.
fn joined(
    h: &dyn Host,
    id: EndpointId,
    set: &[(u16, OcaPortID)],
    clear: &[(u16, OcaPortID)],
) -> Result<Option<Change>, OcaStatus> {
    let out_of_range = Err(OcaStatus::ParameterOutOfRange);
    let limits = h.info().limits;
    let (mut receive, mut second, mut send) = (None, false, None);
    h.receivers(&mut |e, c, _| {
        if e == id {
            receive = Some(c.map.clone());
        }
        second |= c.second_path.as_ref().is_some_and(|p| p.endpoint == id);
    });
    h.senders(&mut |e, c, _| {
        if e == id {
            send = Some(c.sources.clone());
        }
    });
    if second {
        return Err(OcaStatus::InvalidRequest);
    }
    let ports = h.ports();
    if let Some(sources) = send {
        // By the send's channel, each of which takes one input.
        let mut map: alloc::collections::BTreeMap<u16, u16> = (1..)
            .zip(sources.clone())
            .filter(|&(_, n)| n != 0)
            .collect();
        let input = |p: &OcaPortID| {
            p.direction == OcaIODirection::Input
                && (1..=ports.inputs.len()).contains(&usize::from(p.index))
        };
        map.retain(|k, n| !clear.iter().any(|(ch, p)| ch == k && p.index == *n));
        for (ch, p) in set {
            if !input(p) {
                return out_of_range;
            }
            map.insert(*ch, p.index);
        }
        let last = map.keys().next_back().copied().unwrap_or(0);
        if last == 0
            || last > limits.max_channels_per_send
            || map.contains_key(&0)
            || (usize::from(last) != map.len() && !h.takes_send_gaps())
        {
            return out_of_range;
        }
        // A channel with no input is silent and keeps its number.
        let next: Vec<u16> = (1..=last)
            .map(|k| map.get(&k).copied().unwrap_or(0))
            .collect();
        return Ok((next != sources).then_some(Change::SetSenderSources { id, sources: next }));
    }
    let Some(was) = receive else {
        // Removed meanwhile (an ID is never given again): what was to be taken away is gone.
        return if set.is_empty() {
            Ok(None)
        } else {
            out_of_range
        };
    };
    let mut listed: alloc::collections::BTreeSet<u16> = (1..).take(ports.outputs.len()).collect();
    h.more_outputs(&mut |n, _| {
        listed.insert(n);
    });
    let mut map = was.clone();
    map.retain(|m| {
        let goes = |(ch, p): &(u16, OcaPortID)| *ch == m.channel && p.index == m.output;
        !clear.iter().any(goes) && !set.iter().any(|(_, p)| p.index == m.output)
    });
    for (channel, p) in set {
        if p.direction != OcaIODirection::Output
            || !listed.contains(&p.index)
            || !(1..=limits.max_channels_per_receive).contains(channel)
        {
            return out_of_range;
        }
        map.push(MapEntry {
            channel: *channel,
            output: p.index,
        });
    }
    if map.is_empty() {
        return Ok(Some(Change::Remove(id)));
    }
    let same = map.len() == was.len() && map.iter().all(|m| was.contains(m));
    Ok((!same).then_some(Change::SetMap { id, map }))
}
