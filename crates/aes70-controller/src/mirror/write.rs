// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Writes through the mirror: per property at most one command in flight
//! and one value waiting, the copy changed only by what the device reports.

use super::{Change, Mirror, MirrorState};
use crate::{generic, Call, Connection, Error};
use aes70_model::{ClassInfo, MethodId, PropertyId};
use aes70_ocp1::{encode_value, Params, Value};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// One property's writes.
#[derive(Debug, Default)]
struct Slot {
    /// The serial of the command on the connection, and its value.
    in_flight: Option<(u64, Value)>,
    /// The value to send once nothing is in flight.
    waiting: Option<Waiting>,
    /// A notification of the property carrying the value in flight came
    /// after the command was sent.
    notified: bool,
}

/// A write checked against the copy; made by [`Mirror::check_write`],
/// spent by [`Mirror::set_prepared`]. It holds what it was checked for
/// (the object, the property and the value) with the setter and the value
/// encoded, so it can only be spent as checked. An adapter may hold it
/// across turns (in a queue of writes for its task); `set_prepared` checks
/// again what can have changed meanwhile.
#[derive(Debug)]
pub struct Prepared {
    ono: u32,
    id: PropertyId,
    value: Value,
    /// The class of the object when checked.
    class: &'static ClassInfo,
    method: MethodId,
    bytes: Vec<u8>,
}

impl Prepared {
    /// The object written.
    pub fn ono(&self) -> u32 {
        self.ono
    }

    /// The property written.
    pub fn id(&self) -> PropertyId {
        self.id
    }

    /// The value written.
    pub fn value(&self) -> &Value {
        &self.value
    }
}

/// A value waiting to be written, encoded once, with its setter.
#[derive(Debug)]
struct Waiting {
    value: Value,
    method: MethodId,
    bytes: Vec<u8>,
}

/// The writes not yet ended: one slot per (object, property) with a
/// command in flight or a value waiting, at most `MirrorLimits::max_changes`.
#[derive(Debug, Default)]
pub(super) struct Writes {
    slots: BTreeMap<(u32, PropertyId), Slot>,
    /// The serial of the next command sent.
    next: u64,
}

/// Every (`ono`, property) key.
fn keys_of(ono: u32) -> core::ops::RangeInclusive<(u32, PropertyId)> {
    let first = PropertyId { level: 0, index: 0 };
    let last = PropertyId {
        level: u16::MAX,
        index: u16::MAX,
    };
    (ono, first)..=(ono, last)
}

impl Mirror {
    /// Writes `value` to property `id` of object `ono`. The copy is not
    /// changed: it shows what the device reports (a watched property's
    /// notification, or a read-back). Per property at most one write is on
    /// the connection and one value waits; a newer value replaces the one
    /// waiting, and one equal to the value in flight drops it. A write the
    /// device refuses ends with `Change::WriteFailed`, as does one the
    /// connection refuses as `Error::OutputFull` (the device is not
    /// taking bytes).
    ///
    /// Errors, and nothing is sent: `NotLive` unless the mirror is
    /// `Live`; `UnknownObject` for an object it does not hold; `NoSetter`
    /// for a property the object's class lacks or cannot set; `Encode` for
    /// a value that does not fit the property's type; `TooLarge` for one
    /// past `MirrorLimits::max_value_bytes`; `Busy` while
    /// `MirrorLimits::max_changes` `WriteFailed` changes wait to be taken
    /// (the feed never drops a write's failure), whatever the property, or
    /// when `max_changes` other properties have writes not yet ended, a
    /// failure waiting counting as one.
    pub fn set(
        &mut self,
        conn: &mut Connection,
        ono: u32,
        id: PropertyId,
        value: Value,
        now: u64,
    ) -> Result<(), Error> {
        if !self.is_on(conn) {
            return Err(Error::NotLive);
        }
        let prepared = self.check_write::<()>(ono, id, value, &BTreeMap::new())?;
        self.set_prepared(conn, prepared, now)
    }

    /// The first half of [`Mirror::set`], for an adapter that takes a
    /// write in one task and sends it in another: what `set` refuses that
    /// the copy shows, in its order, and otherwise a [`Prepared`] write of
    /// `value` to property `id` of object `ono`, to be spent by
    /// [`Mirror::set_prepared`]. Nothing is sent and nothing changes.
    /// `queued` are writes waiting elsewhere to be handed to
    /// `set_prepared` (an adapter's queue, one per property, as the adapter
    /// handle's): they count against `MirrorLimits::max_changes` as the
    /// mirror's own do.
    ///
    /// Errors: `NotLive` unless the mirror is `Live` (it takes no
    /// connection, so a foreign one is caught by `set_prepared`);
    /// `UnknownObject`, `NoSetter`, `Encode`, `TooLarge` and `Busy` as
    /// for `set`. Never panics.
    pub fn check_write<Q>(
        &self,
        ono: u32,
        id: PropertyId,
        value: Value,
        queued: &BTreeMap<(u32, PropertyId), Q>,
    ) -> Result<Prepared, Error> {
        if self.state != MirrorState::Live {
            return Err(Error::NotLive);
        }
        let entry = self.objects.get(&ono).ok_or(Error::UnknownObject)?;
        // From the class: an object not watched has no property entries.
        let info = generic::properties(entry.class)
            .into_iter()
            .find(|p| p.id == id)
            .ok_or(Error::NoSetter)?;
        let method = generic::setter(entry.class, info)
            .ok_or(Error::NoSetter)?
            .id;
        let mut bytes = Vec::new();
        encode_value(&info.ty, &value, &mut bytes).map_err(Error::Encode)?;
        if bytes.len() > self.limits.max_value_bytes {
            return Err(Error::TooLarge);
        }
        // Failures not yet taken bound every write, the property's own
        // included: each may add one more.
        if self.feed.failed() >= self.limits.max_changes {
            return Err(Error::Busy);
        }
        let key = (ono, id);
        if !self.writes.slots.contains_key(&key) && !queued.contains_key(&key) {
            let others = queued
                .keys()
                .filter(|k| !self.writes.slots.contains_key(k))
                .count();
            let held = self.writes.slots.len() + others + self.feed.failed();
            if held >= self.limits.max_changes {
                return Err(Error::Busy);
            }
        }
        Ok(Prepared {
            ono,
            id,
            value,
            class: entry.class,
            method,
            bytes,
        })
    }

    /// The second half of [`Mirror::set`]: writes what `prepared` was
    /// checked for (its object, property and value) on `conn`, as `set`
    /// does from there on. What can have changed since the check is checked
    /// again, and on an error nothing is sent and nothing changes:
    /// `NotLive` unless the mirror is `Live` and `conn` is the connection
    /// it was last started on (a foreign connection is never written to);
    /// `UnknownObject` when the object is gone or is now of another class
    /// than when checked (a recovery found another object at that number);
    /// `Busy` when `MirrorLimits::max_changes` other properties have
    /// writes not yet ended. An adapter that cannot spend a `Prepared` it
    /// holds reports it with [`Mirror::write_refused`]. Never panics.
    pub fn set_prepared(
        &mut self,
        conn: &mut Connection,
        prepared: Prepared,
        now: u64,
    ) -> Result<(), Error> {
        if self.state != MirrorState::Live || !self.is_on(conn) {
            return Err(Error::NotLive);
        }
        let Prepared {
            ono,
            id,
            value,
            class,
            method,
            bytes,
        } = prepared;
        match self.objects.get(&ono) {
            Some(entry) if entry.class.class_id == class.class_id => {}
            _ => return Err(Error::UnknownObject),
        }
        let key = (ono, id);
        if !self.writes.slots.contains_key(&key)
            && self.writes.slots.len() >= self.limits.max_changes
        {
            return Err(Error::Busy);
        }
        let slot = self.writes.slots.entry(key).or_default();
        let waiting = Waiting {
            value,
            method,
            bytes,
        };
        match &slot.in_flight {
            Some((_, v)) if *v == waiting.value => slot.waiting = None,
            Some(_) => slot.waiting = Some(waiting),
            None => {
                let queued = slot.waiting.replace(waiting).is_some();
                if !queued {
                    self.push(super::sync::Work::Write(ono, id));
                }
            }
        }
        self.pump(conn, now);
        Ok(())
    }

    /// The writes on the connection, not yet answered.
    pub fn writes_in_flight(&self) -> usize {
        self.writes
            .slots
            .values()
            .filter(|s| s.in_flight.is_some())
            .count()
    }

    /// The call writing the value waiting for (`ono`, `id`); `None` when
    /// nothing waits, a write is already in flight, or the object is gone.
    pub(super) fn write_call(&self, ono: u32, id: PropertyId) -> Option<Call<()>> {
        let slot = self
            .writes
            .slots
            .get(&(ono, id))
            .filter(|s| s.in_flight.is_none())?;
        let w = slot.waiting.as_ref()?;
        if !self.objects.contains_key(&ono) {
            return None;
        }
        let params = w.bytes.clone();
        Some(Call::raw(ono, w.method, 1, params, <()>::decode_params))
    }

    /// The waiting value of (`ono`, `id`) went on the connection; its
    /// serial.
    pub(super) fn write_sent(&mut self, ono: u32, id: PropertyId) -> u64 {
        let serial = self.writes.next;
        self.writes.next += 1;
        if let Some(slot) = self.writes.slots.get_mut(&(ono, id)) {
            slot.in_flight = slot.waiting.take().map(|w| (serial, w.value));
            slot.notified = false;
        }
        serial
    }

    /// The waiting value of (`ono`, `id`) could not be sent, for `error`.
    pub(super) fn write_unsent(&mut self, ono: u32, id: PropertyId, error: Error) {
        let Some(slot) = self.writes.slots.get_mut(&(ono, id)) else {
            return;
        };
        if slot.waiting.take().is_some() {
            self.feed.push(Change::WriteFailed { ono, id, error });
        }
        if slot.in_flight.is_none() {
            self.writes.slots.remove(&(ono, id));
        }
    }

    /// A notification of (`ono`, `id`)'s value `value` came: it confirms
    /// the write in flight only when it carries the value written.
    pub(super) fn write_notified(&mut self, ono: u32, id: PropertyId, value: &Value) {
        if let Some(slot) = self.writes.slots.get_mut(&(ono, id)) {
            slot.notified |= slot.in_flight.as_ref().is_some_and(|(_, v)| v == value);
        }
    }

    /// The device answered write `serial` of (`ono`, `id`). A refusal is
    /// `WriteFailed`. On OK, a watched property is read back unless it is
    /// followed and its notification came. Then the waiting value, if any,
    /// is sent.
    pub(super) fn write_answered(
        &mut self,
        ono: u32,
        id: PropertyId,
        serial: u64,
        result: Result<(), Error>,
    ) {
        let key = (ono, id);
        let Some(slot) = self.writes.slots.get_mut(&key) else {
            return;
        };
        if slot.in_flight.as_ref().map(|(s, _)| *s) != Some(serial) {
            return;
        }
        slot.in_flight = None;
        let notified = core::mem::take(&mut slot.notified);
        let next = slot.waiting.is_some();
        if !next {
            self.writes.slots.remove(&key);
        }
        match result {
            Err(error) => self.feed.push(Change::WriteFailed { ono, id, error }),
            Ok(()) => {
                let read_back = self
                    .objects
                    .get(&ono)
                    .is_some_and(|e| e.watched && !(e.followed && notified));
                if read_back {
                    self.push(super::sync::Work::Read(ono, id));
                }
            }
        }
        if next {
            self.push(super::sync::Work::Write(ono, id));
        }
    }

    /// Ends every write of object `ono` with `WriteFailed` carrying
    /// `error`.
    pub(super) fn fail_writes_of(&mut self, ono: u32, error: &Error) {
        let ids: Vec<PropertyId> = self
            .writes
            .slots
            .range(keys_of(ono))
            .map(|(k, _)| k.1)
            .collect();
        for id in ids {
            self.writes.slots.remove(&(ono, id));
            let error = error.clone();
            self.feed.push(Change::WriteFailed { ono, id, error });
        }
    }

    /// Ends every write with `WriteFailed` carrying `error`.
    pub(super) fn fail_all_writes(&mut self, error: &Error) {
        let slots = core::mem::take(&mut self.writes.slots);
        for (ono, id) in slots.into_keys() {
            let error = error.clone();
            self.feed.push(Change::WriteFailed { ono, id, error });
        }
    }
}
