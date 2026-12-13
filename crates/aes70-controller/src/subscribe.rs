//! The subscription table: users counted per (emitter, event), the style
//! the device takes, and the wire commands that add and remove
//! subscriptions. `Connection` does the sending; this module decides.

use crate::generated::calls::oca_subscription_manager as sm;
use crate::{Answer, Call, CommandId, Error, Notification};
use aes70_model::object_numbers::SUBSCRIPTION_MANAGER;
use aes70_model::{
    ClassInfo, EventId, OcaEvent, OcaEventID, OcaMethod, OcaMethodID, OcaNotificationDeliveryMode,
    OcaStatus, PropertyId,
};
use aes70_ocp1::{DecodeError, PropertyChangedRaw, Value};
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// OcaRoot's PropertyChanged event (1.1).
const PROPERTY_CHANGED: EventId = EventId { level: 1, index: 1 };

/// Which subscription methods a device takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// AES70-2024's `AddSubscription2` (3.8) and `RemoveSubscription2` (3.9).
    New,
    /// The older `AddSubscription` (3.1) and `RemoveSubscription` (3.2).
    Old,
}

/// An (emitter, event) pair.
pub(crate) type Key = (u32, EventId);

/// What a `subscribe` takes.
pub(crate) enum Join {
    /// The pair is held: answer at once.
    Now,
    /// The pair's subscribe is on the wire: wait for its outcome.
    Wait,
    /// Nobody holds the pair: send the subscribe in this style.
    Send(Style),
}

/// What an `unsubscribe` takes.
pub(crate) enum Leave {
    /// Nobody holds the pair: answer at once, nothing changes.
    NotHeld,
    /// Other users remain: drop one and answer at once.
    Drop,
    /// The last user: send the removal in this style.
    Send(Style),
}

/// What the end of a wire command means.
pub(crate) enum Finished {
    /// Answer these users with the command's result.
    Done(Vec<CommandId>),
    /// The new style was refused: send the subscribe again, old style.
    Retry(Key),
}

/// The command on the wire for a pair, if any.
enum Op {
    Idle,
    /// A subscribe; the users waiting for its outcome.
    Adding(Vec<CommandId>),
    /// The removal; the user who asked for it.
    Removing(CommandId),
}

struct Entry {
    /// Users holding the pair or waiting to; 0 while the removal is on
    /// the wire.
    users: usize,
    /// The style of the subscription held or being made.
    style: Style,
    op: Op,
}

/// Every pair subscribed or on its way, by (emitter, event).
#[derive(Default)]
pub(crate) struct Subscriptions {
    entries: BTreeMap<Key, Entry>,
    /// The pair each subscription command on the wire is for.
    wires: BTreeMap<CommandId, Key>,
    style: Option<Style>,
    dropped: u64,
}

impl Subscriptions {
    /// The style the device takes; `None` until a subscribe has settled it.
    pub(crate) fn style(&self) -> Option<Style> {
        self.style
    }

    /// Pairs with at least one user.
    pub(crate) fn count(&self) -> usize {
        self.entries.values().filter(|e| e.users > 0).count()
    }

    /// Notifications dropped for want of a user.
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Whether `n` has a user; counts it as dropped when not.
    pub(crate) fn take(&mut self, n: &Notification) -> bool {
        let wanted = self
            .entries
            .get(&(n.emitter, n.event))
            .is_some_and(|e| e.users > 0);
        if !wanted {
            self.dropped = self.dropped.saturating_add(1);
        }
        wanted
    }

    /// What a subscribe to `key` takes; `Busy` past `max` pairs or while
    /// the pair's removal is on the wire.
    pub(crate) fn join(&self, key: Key, max: usize) -> Result<Join, Error> {
        match self.entries.get(&key) {
            None if self.entries.len() >= max => Err(Error::Busy),
            None => Ok(Join::Send(self.style.unwrap_or(Style::New))),
            Some(e) => match e.op {
                Op::Idle => Ok(Join::Now),
                Op::Adding(_) => Ok(Join::Wait),
                Op::Removing(_) => Err(Error::Busy),
            },
        }
    }

    /// One more user of held pair `key`.
    pub(crate) fn joined(&mut self, key: Key) {
        if let Some(e) = self.entries.get_mut(&key) {
            e.users = e.users.saturating_add(1);
        }
    }

    /// One more user of `key`, waiting for the subscribe on the wire.
    pub(crate) fn wait(&mut self, key: Key, user: CommandId) {
        if let Some(e) = self.entries.get_mut(&key) {
            if let Op::Adding(waiters) = &mut e.op {
                e.users = e.users.saturating_add(1);
                waiters.push(user);
            }
        }
    }

    /// The first user of `key`; `wire` subscribes in `style`.
    pub(crate) fn adding(&mut self, key: Key, style: Style, wire: CommandId, user: CommandId) {
        self.entries.insert(
            key,
            Entry {
                users: 1,
                style,
                op: Op::Adding(vec![user]),
            },
        );
        self.wires.insert(wire, key);
    }

    /// The old-style subscribe that repeats `key`'s went out as `wire`.
    pub(crate) fn retrying(&mut self, key: Key, wire: CommandId) {
        self.wires.insert(wire, key);
    }

    /// Forgets `key`; the users waiting for its subscribe.
    pub(crate) fn fail(&mut self, key: Key) -> Vec<CommandId> {
        match self.entries.remove(&key).map(|e| e.op) {
            Some(Op::Adding(waiters)) => waiters,
            Some(Op::Removing(user)) => vec![user],
            _ => Vec::new(),
        }
    }

    /// What an unsubscribe from `key` takes; `Busy` for the last user while
    /// the pair's subscribe is on the wire.
    pub(crate) fn leave(&self, key: Key) -> Result<Leave, Error> {
        match self.entries.get(&key) {
            Some(e) if e.users > 1 => Ok(Leave::Drop),
            Some(e) if e.users == 1 => match e.op {
                Op::Idle => Ok(Leave::Send(e.style)),
                _ => Err(Error::Busy),
            },
            _ => Ok(Leave::NotHeld),
        }
    }

    /// One user fewer of `key`, not the last.
    pub(crate) fn left(&mut self, key: Key) {
        if let Some(e) = self.entries.get_mut(&key) {
            e.users = e.users.saturating_sub(1);
        }
    }

    /// The last user of `key` left; `wire` removes the subscription.
    pub(crate) fn removing(&mut self, key: Key, wire: CommandId, user: CommandId) {
        if let Some(e) = self.entries.get_mut(&key) {
            e.users = 0;
            e.op = Op::Removing(user);
            self.wires.insert(wire, key);
        }
    }

    /// Wire command `wire` ended with `result`; `None` when it is not a
    /// subscription command. A new-style subscribe refused `NotImplemented`
    /// or `BadMethod`, before the new style has worked once, switches to
    /// the old style for good and is retried; a subscribe that fails, and
    /// any removal, forgets the pair.
    pub(crate) fn finished(
        &mut self,
        wire: CommandId,
        result: &Result<Answer, Error>,
    ) -> Option<Finished> {
        let key = self.wires.remove(&wire)?;
        let entry = self.entries.get_mut(&key)?;
        match &mut entry.op {
            Op::Adding(waiters) => {
                let refused = matches!(
                    result,
                    Err(Error::Status(
                        OcaStatus::NotImplemented | OcaStatus::BadMethod
                    ))
                );
                if refused && entry.style == Style::New && self.style != Some(Style::New) {
                    entry.style = Style::Old;
                    self.style = Some(Style::Old);
                    return Some(Finished::Retry(key));
                }
                if result.is_ok() {
                    if entry.style == Style::New && self.style.is_none() {
                        self.style = Some(Style::New);
                    }
                    let waiters = core::mem::take(waiters);
                    entry.op = Op::Idle;
                    Some(Finished::Done(waiters))
                } else {
                    Some(Finished::Done(self.fail(key)))
                }
            }
            Op::Removing(_) => Some(Finished::Done(self.fail(key))),
            Op::Idle => None,
        }
    }

    /// The users of wire command `wire`, which the connection's close
    /// ends; `None` when it is not a subscription command.
    pub(crate) fn users_of(&mut self, wire: CommandId) -> Option<Vec<CommandId>> {
        let key = self.wires.remove(&wire)?;
        Some(self.fail(key))
    }

    /// Forgets every pair (the connection closed).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.wires.clear();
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
/// not name). `Error::Decode`: `n` is not event 1.1
/// (`UnknownEnumValue` of `OcaEventID`), its data does not parse, the class has
/// no such property (`UnknownEnumValue` of `OcaPropertyID`), or the value does
/// not decode as its type.
pub fn property_changed(
    n: &Notification,
    class: &'static ClassInfo,
) -> Result<(PropertyId, Value), Error> {
    let id = |level: u16, index: u16| (u32::from(level) << 16) | u32::from(index);
    if n.event != PROPERTY_CHANGED {
        return Err(Error::Decode(DecodeError::UnknownEnumValue {
            type_name: "OcaEventID",
            value: id(n.event.level, n.event.index),
        }));
    }
    let raw = PropertyChangedRaw::parse(&n.data).map_err(Error::Decode)?;
    let info =
        class
            .property(raw.property)
            .ok_or(Error::Decode(DecodeError::UnknownEnumValue {
                type_name: "OcaPropertyID",
                value: id(raw.property.level, raw.property.index),
            }))?;
    let value = raw.value_with(&info.ty).map_err(Error::Decode)?;
    Ok((raw.property, value))
}
