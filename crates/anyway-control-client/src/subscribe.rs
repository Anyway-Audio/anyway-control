// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The subscription table: users counted per (emitter, event), the style
//! the device takes, and the wire commands that add and remove
//! subscriptions. `Connection` does the sending; this module decides.

use crate::generated::calls::oca_subscription_manager as sm;
use crate::{Answer, Call, CommandId, Error, Notification};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
use anyway_control_model::{
    ClassInfo, EventId, OcaEvent, OcaEventID, OcaMethod, OcaMethodID, OcaNotificationDeliveryMode,
    OcaStatus, PropertyId,
};
use anyway_control_ocp1::{PropertyChangedRaw, Value};

/// OcaRoot's PropertyChanged event (1.1).
const PROPERTY_CHANGED: EventId = EventId { level: 1, index: 1 };

/// Which subscription methods a device takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Style {
    /// AES70-2024's `AddSubscription2` (3.8) and `RemoveSubscription2` (3.9).
    New,
    /// The older `AddSubscription` (3.1) and `RemoveSubscription` (3.2).
    Old,
}

/// An (emitter, event) pair.
pub(crate) type Key = (u32, EventId);

/// A wire command to send for a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wire {
    Add(Style),
    Remove(Style),
}

impl Wire {
    /// The call that does it for `key`.
    pub(crate) fn call(self, key: Key) -> Call<()> {
        match self {
            Wire::Add(style) => add_call(key, style),
            Wire::Remove(style) => remove_call(key, style),
        }
    }
}

/// What the end of a wire command, or a failure to send one, gives:
/// answers for users, in the order of their calls, and a command to send
/// next, if any.
#[derive(Default)]
pub(crate) struct Outcome {
    pub(crate) answers: Vec<(CommandId, Result<(), Error>)>,
    pub(crate) next: Option<(Key, Wire)>,
}

/// One user's request.
#[derive(Clone, Copy)]
struct Request {
    id: CommandId,
    subscribe: bool,
}

/// The command on the wire for a pair and the requests it answers.
struct Op {
    add: bool,
    style: Style,
    /// The command, once sent.
    wire: Option<CommandId>,
    /// The requests applied together by this command, in order.
    requests: Vec<Request>,
    /// The user count once an add succeeds.
    target: usize,
}

struct Entry {
    /// Users holding the pair, as of the requests answered or settled.
    users: usize,
    /// Whether the device holds the subscription, as far as is known.
    held: bool,
    /// The style it is held in.
    style: Style,
    op: Option<Op>,
    /// Requests that came while `op` was on the wire and could not join
    /// it, in order.
    after: Vec<Request>,
}

impl Entry {
    /// Whether the pair has users: some hold it, or a subscribe is on the
    /// wire.
    fn visible(&self) -> bool {
        self.users > 0 || self.op.as_ref().is_some_and(|o| o.add)
    }

    fn idle(&self) -> bool {
        self.op.is_none() && self.after.is_empty()
    }
}

/// The user count after requests (`true` for a subscribe) from `users`
/// (an unsubscribe of no user changes nothing).
fn count_after(users: usize, requests: impl IntoIterator<Item = bool>) -> usize {
    requests.into_iter().fold(users, |n, subscribe| {
        if subscribe {
            n.saturating_add(1)
        } else {
            n.saturating_sub(1)
        }
    })
}

/// Every pair subscribed or on its way, by (emitter, event).
///
/// A pair has at most one command on the wire. Requests made while it is
/// on the wire wait (a subscribe joins a subscribe on the wire when nothing
/// waits before it), and when it ends they are applied together: their net
/// effect sends one command, or none when the device already holds what
/// they ask for, and every request is answered in the order made.
#[derive(Default)]
pub(crate) struct Subscriptions {
    entries: BTreeMap<Key, Entry>,
    /// The pair each subscription command on the wire is for.
    wires: BTreeMap<CommandId, Key>,
    style: Option<Style>,
    /// The style to try first while none is settled: what the device's
    /// version says (see `DeviceVersion::subscription_style`).
    first: Option<Style>,
    dropped: u64,
    /// Pairs with users (see `Entry::visible`).
    visible: usize,
    /// Requests not yet answered.
    waiting: usize,
}

impl Subscriptions {
    /// The style the device takes; `None` until a subscribe has settled it.
    pub(crate) fn style(&self) -> Option<Style> {
        self.style
    }

    /// The style to try first while none is settled; `None` is the new
    /// one.
    pub(crate) fn set_first(&mut self, first: Option<Style>) {
        self.first = first;
    }

    /// The style a subscribe is sent in now.
    fn current(&self) -> Style {
        self.style.or(self.first).unwrap_or(Style::New)
    }

    /// Pairs with users.
    pub(crate) fn count(&self) -> usize {
        self.visible
    }

    /// Notifications dropped for want of a user.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Requests waiting for an answer.
    pub(crate) fn waiting(&self) -> usize {
        self.waiting
    }

    /// Whether `wire` is a subscription command.
    pub(crate) fn is_wire(&self, wire: CommandId) -> bool {
        self.wires.contains_key(&wire)
    }

    /// Whether `n` has a user; counts it as dropped when not.
    pub(crate) fn take(&mut self, n: &Notification) -> bool {
        let wanted = self
            .entries
            .get(&(n.emitter, n.event))
            .is_some_and(Entry::visible);
        if !wanted {
            self.dropped = self.dropped.saturating_add(1);
        }
        wanted
    }

    /// `Busy` when a subscribe to `key` would pass `max` pairs.
    pub(crate) fn admit(&self, key: Key, subscribe: bool, max: usize) -> Result<(), Error> {
        if subscribe && !self.entries.contains_key(&key) && self.entries.len() >= max {
            return Err(Error::Busy);
        }
        Ok(())
    }

    /// The command a request on `key` sends at once, if any: only when
    /// nothing is on the wire or waiting for the pair.
    pub(crate) fn wire_for(&self, key: Key, subscribe: bool) -> Option<Wire> {
        let (users, held, style) = match self.entries.get(&key) {
            Some(e) if !e.idle() => return None,
            Some(e) => (e.users, e.held, e.style),
            None => (0, false, Style::New),
        };
        self.plan(count_after(users, [subscribe]), held, style)
    }

    /// The command that brings the device from `held` to `target` users,
    /// if any.
    fn plan(&self, target: usize, held: bool, style: Style) -> Option<Wire> {
        match (target > 0, held) {
            (true, false) => Some(Wire::Add(self.current())),
            (false, true) => Some(Wire::Remove(style)),
            _ => None,
        }
    }

    /// Records request `id` on `key`; `wire` is the command sent for it,
    /// when [`Subscriptions::wire_for`] named one. True when it is answered
    /// at once (OK).
    pub(crate) fn request(
        &mut self,
        key: Key,
        id: CommandId,
        subscribe: bool,
        wire: Option<CommandId>,
    ) -> bool {
        let request = Request { id, subscribe };
        if !subscribe && !self.entries.contains_key(&key) {
            return true;
        }
        let before = self.visible_of(key);
        let entry = self.entries.entry(key).or_insert(Entry {
            users: 0,
            held: false,
            style: Style::New,
            op: None,
            after: Vec::new(),
        });
        self.waiting += 1;
        if let Some(op) = &mut entry.op {
            if subscribe && op.add && entry.after.is_empty() {
                op.target = op.target.saturating_add(1);
                op.requests.push(request);
            } else {
                entry.after.push(request);
            }
            self.touch(key, before);
            return false;
        }
        entry.after.push(request);
        let mut out = Outcome::default();
        let next = self.settle(key, &mut out.answers);
        if let (Some(_), Some(wire)) = (next, wire) {
            self.started(key, wire);
        }
        self.waiting -= out.answers.len();
        self.touch(key, before);
        !out.answers.is_empty()
    }

    /// The command for `key` that [`Outcome::next`] named went out as `wire`.
    pub(crate) fn started(&mut self, key: Key, wire: CommandId) {
        if let Some(op) = self.entries.get_mut(&key).and_then(|e| e.op.as_mut()) {
            op.wire = Some(wire);
            self.wires.insert(wire, key);
        }
    }

    /// Applies the requests waiting on idle pair `key` together: answers them
    /// at once when the device already holds what they ask for, else makes
    /// them one command's, returned to be sent.
    fn settle(
        &mut self,
        key: Key,
        answers: &mut Vec<(CommandId, Result<(), Error>)>,
    ) -> Option<(Key, Wire)> {
        let entry = self.entries.get(&key)?;
        if entry.after.is_empty() {
            return None;
        }
        let target = count_after(entry.users, entry.after.iter().map(|r| r.subscribe));
        let plan = self.plan(target, entry.held, entry.style);
        let entry = self.entries.get_mut(&key)?;
        let requests = core::mem::take(&mut entry.after);
        match plan {
            None => {
                entry.users = target;
                answers.extend(requests.iter().map(|r| (r.id, Ok(()))));
                None
            }
            Some(wire) => {
                let (add, style) = match wire {
                    Wire::Add(s) => (true, s),
                    Wire::Remove(s) => (false, s),
                };
                if add {
                    entry.style = style;
                } else {
                    entry.users = 0;
                }
                entry.op = Some(Op {
                    add,
                    style,
                    wire: None,
                    requests,
                    target,
                });
                Some((key, wire))
            }
        }
    }

    /// Wire command `wire` ended with `result`; `None` when it is not a
    /// subscription command. A new-style subscribe refused `NotImplemented`
    /// or `BadMethod`, before the new style has worked once, switches to
    /// the old style for good and is sent again; so does, the other way,
    /// an old-style subscribe sent first because the device's version said
    /// so. A subscribe that fails
    /// fails its subscribes (an unsubscribe waiting on it is OK) and leaves
    /// the pair with no users; a removal, whatever its result, forgets the
    /// subscription, its result going to the last unsubscribe it serves.
    pub(crate) fn finished(
        &mut self,
        wire: CommandId,
        result: &Result<Answer, Error>,
    ) -> Option<Outcome> {
        let key = self.wires.remove(&wire)?;
        let before = self.visible_of(key);
        let entry = self.entries.get_mut(&key)?;
        let mut op = entry.op.take()?;
        let mut out = Outcome::default();
        let refused = matches!(
            result,
            Err(Error::Status(
                OcaStatus::NotImplemented | OcaStatus::BadMethod
            ))
        );
        // The other style is tried once, unless the style refused is the
        // one settled on (by its working, or by the other's refusal).
        if op.add && refused && self.style != Some(op.style) {
            let other = match op.style {
                Style::New => Style::Old,
                Style::Old => Style::New,
            };
            self.style = Some(other);
            entry.style = other;
            op.style = other;
            op.wire = None;
            entry.op = Some(op);
            out.next = Some((key, Wire::Add(other)));
            return Some(out);
        }
        let result = result.as_ref().map(|_| ()).map_err(Clone::clone);
        if op.add && result.is_ok() && self.style.is_none() {
            self.style = Some(op.style);
        }
        Self::conclude(entry, op, result, &mut out.answers);
        out.next = self.settle(key, &mut out.answers);
        self.waiting -= out.answers.len();
        self.touch(key, before);
        Some(out)
    }

    /// The command named for `key` could not be sent: its requests end as
    /// if the device had answered `error`, except that a removal not sent
    /// leaves the device holding the subscription, with no users.
    pub(crate) fn not_sent(&mut self, key: Key, error: Error) -> Outcome {
        let mut out = Outcome::default();
        let before = self.visible_of(key);
        let Some(entry) = self.entries.get_mut(&key) else {
            return out;
        };
        let Some(op) = entry.op.take() else {
            return out;
        };
        let add = op.add;
        Self::conclude(entry, op, Err(error), &mut out.answers);
        if !add {
            entry.held = true;
        }
        out.next = self.settle(key, &mut out.answers);
        self.waiting -= out.answers.len();
        self.touch(key, before);
        out
    }

    /// Answers the requests of ended command `op` and updates `entry`.
    fn conclude(
        entry: &mut Entry,
        op: Op,
        result: Result<(), Error>,
        answers: &mut Vec<(CommandId, Result<(), Error>)>,
    ) {
        if op.add {
            if result.is_ok() {
                entry.held = true;
                entry.users = op.target;
            } else {
                entry.users = 0;
            }
            for r in &op.requests {
                let answer = if r.subscribe { result.clone() } else { Ok(()) };
                answers.push((r.id, answer));
            }
        } else {
            entry.held = false;
            entry.users = 0;
            let last = op.requests.iter().rposition(|r| !r.subscribe);
            for (i, r) in op.requests.iter().enumerate() {
                let answer = if Some(i) == last {
                    result.clone()
                } else {
                    Ok(())
                };
                answers.push((r.id, answer));
            }
        }
    }

    /// The users answered by wire command `wire` and those waiting after it,
    /// which the connection's close ends; `None` when it is not a
    /// subscription command.
    pub(crate) fn users_of(&mut self, wire: CommandId) -> Option<Vec<CommandId>> {
        let key = self.wires.remove(&wire)?;
        let entry = self.entries.get_mut(&key)?;
        let op = entry.op.take();
        let after = core::mem::take(&mut entry.after);
        Some(
            op.into_iter()
                .flat_map(|o| o.requests)
                .chain(after)
                .map(|r| r.id)
                .collect(),
        )
    }

    /// The device ended the subscription to `key` with an exception
    /// notification (AES70-1-2024 9.2.3; AES70-3-2024 6.2.4.7): it no
    /// longer holds it, so the pair is forgotten and its users with it. A
    /// later subscribe sends the add again. A pair with a command on the
    /// wire is only marked as not held: that command's answer settles it.
    pub(crate) fn ended(&mut self, key: Key) {
        let before = self.visible_of(key);
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        entry.held = false;
        if entry.idle() {
            entry.users = 0;
        }
        self.touch(key, before);
    }

    /// Forgets every pair (the connection closed).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.wires.clear();
        self.visible = 0;
        self.waiting = 0;
    }

    fn visible_of(&self, key: Key) -> bool {
        self.entries.get(&key).is_some_and(Entry::visible)
    }

    /// Keeps the count of visible pairs after a change to `key` (visible
    /// before when `before`), and forgets the pair when nothing is left of it.
    fn touch(&mut self, key: Key, before: bool) {
        let Some(entry) = self.entries.get(&key) else {
            return;
        };
        let now = entry.visible();
        if !entry.held && entry.users == 0 && entry.idle() {
            self.entries.remove(&key);
        }
        match (before, now) {
            (false, true) => self.visible += 1,
            (true, false) => self.visible -= 1,
            _ => {}
        }
    }
}

/// The `OcaEvent` of `key`.
fn oca_event((emitter, event): Key) -> OcaEvent {
    OcaEvent {
        emitter_o_no: emitter,
        event_id: OcaEventID {
            def_level: event.level,
            event_index: event.index,
        },
    }
}

/// The subscriber method of an old-style subscription (Provisional): method
/// 1.1 of object 0.
fn subscriber() -> OcaMethod {
    OcaMethod {
        o_no: 0,
        method_id: OcaMethodID {
            def_level: 1,
            method_index: 1,
        },
    }
}

/// The subscribe command for `key` in `style`: delivery mode `Normal`,
/// empty destination and, in the old style, an empty context.
#[allow(deprecated)]
pub(crate) fn add_call(key: Key, style: Style) -> Call<()> {
    let mode = OcaNotificationDeliveryMode::Normal;
    match style {
        Style::New => sm::add_subscription2(SUBSCRIPTION_MANAGER, oca_event(key), mode, Vec::new()),
        Style::Old => sm::add_subscription(
            SUBSCRIPTION_MANAGER,
            oca_event(key),
            subscriber(),
            Vec::new(),
            mode,
            Vec::new(),
        ),
    }
}

/// The removal command for `key` in `style`.
#[allow(deprecated)]
pub(crate) fn remove_call(key: Key, style: Style) -> Call<()> {
    match style {
        Style::New => sm::remove_subscription2(
            SUBSCRIPTION_MANAGER,
            oca_event(key),
            OcaNotificationDeliveryMode::Normal,
            Vec::new(),
        ),
        Style::Old => sm::remove_subscription(SUBSCRIPTION_MANAGER, oca_event(key), subscriber()),
    }
}

/// The property and new value a property-changed notification carries,
/// the value decoded as the type the model gives that property in `class`
/// or one of its ancestors (the emitter's class, which the notification does
/// not name). Errors: `OtherEvent` when `n` is not event 1.1;
/// `Decode` when its data does not parse or the value does not decode as
/// its type; `UnknownProperty` when the class has no such property;
/// `Exception`, with its data, for an exception notification of 1.1.
pub fn property_changed(
    n: &Notification,
    class: &'static ClassInfo,
) -> Result<(PropertyId, Value), Error> {
    if n.event != PROPERTY_CHANGED {
        return Err(Error::OtherEvent(n.event));
    }
    if n.exception {
        return Err(Error::Exception(n.data.clone()));
    }
    let raw = PropertyChangedRaw::parse(&n.data).map_err(Error::Decode)?;
    let info = class
        .property(raw.property)
        .ok_or(Error::UnknownProperty(raw.property))?;
    let value = raw.value_with(&info.ty).map_err(Error::Decode)?;
    Ok((raw.property, value))
}
