// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Writes through the mirror: per property at most one command in flight
//! and one value waiting, the copy changed only by what the device reports.

use super::{Change, Mirror, MirrorState};
use crate::{generic, Call, Connection, Error};
use aes70_model::{MethodId, PropertyId};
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
/// spent by [`Mirror::set_prepared`]. It holds the setter and the value,
/// encoded. For an adapter that runs the mirror in a task of its own.
#[derive(Debug)]
pub struct Prepared {
    method: MethodId,
    bytes: Vec<u8>,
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
        let prepared = self.check_write::<()>(ono, id, &value, &BTreeMap::new())?;
        self.set_prepared(conn, ono, id, value, prepared, now)
    }

    /// What [`Mirror::set`] refuses that the copy shows, in its order,
    /// and otherwise the setter and the encoded value. `queued` are writes
    /// waiting elsewhere to be handed to `set_prepared` (an adapter's
    /// queue, one per property, as the TCP handle's): they count against
    /// `MirrorLimits::max_changes` as the mirror's own do. For an adapter
    /// that runs the mirror in a task of its own.
    pub fn check_write<Q>(
        &self,
        ono: u32,
        id: PropertyId,
        value: &Value,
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
        encode_value(&info.ty, value, &mut bytes).map_err(Error::Encode)?;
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
        Ok(Prepared { method, bytes })
    }

    /// Writes a value [`Mirror::check_write`] passed, on `conn`; what can
    /// have changed since is checked again (`NotLive`, also off its own
    /// connection; `UnknownObject`; `Busy`). For an adapter that runs the
    /// mirror in a task of its own.
    pub fn set_prepared(
        &mut self,
        conn: &mut Connection,
        ono: u32,
        id: PropertyId,
        value: Value,
        prepared: Prepared,
        now: u64,
    ) -> Result<(), Error> {
        if self.state != MirrorState::Live || !self.is_on(conn) {
            return Err(Error::NotLive);
        }
        if !self.objects.contains_key(&ono) {
            return Err(Error::UnknownObject);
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
            method: prepared.method,
            bytes: prepared.bytes,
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
