// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What answers and notifications change: the managers, a block's member
//! list (objects added, moved and removed), and watched values.

use super::sync::Work;
use super::{Mirror, MirrorState, ValueState};
use crate::generic::{self, Member};
use crate::Notification;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
use anyway_control_model::{
    oca_block, oca_root, OcaManagerDescriptor, OcaPropertyChangeType, PropertyId, OCA_BLOCK,
};
use anyway_control_ocp1::{PropertyChangedRaw, Value};

/// The property of a block whose getter is `GetActionObjects` (3.5).
fn is_members_property(id: PropertyId) -> bool {
    OCA_BLOCK.properties.iter().any(|p| {
        p.id == id
            && p.getter
                .is_some_and(|g| g.method == oca_block::GET_ACTION_OBJECTS)
    })
}

impl Mirror {
    /// The device manager's list of managers. In a recovery, a manager held
    /// that is no longer listed, or listed with another class ID, is removed
    /// (and the new one added).
    pub(super) fn take_managers(&mut self, list: Vec<OcaManagerDescriptor>) {
        if self.recovery.is_some() {
            let listed: BTreeMap<u32, &Vec<u16>> = list
                .iter()
                .map(|d| (d.object_number, &d.class_id.0))
                .collect();
            for m in self.managers.clone() {
                let held = self.objects.get(&m).map(|e| &e.class_id);
                if !listed.get(&m).is_some_and(|c| held == Some(*c)) {
                    self.remove_object(m);
                }
            }
        }
        for d in list {
            if self.objects.contains_key(&d.object_number) {
                continue;
            }
            if !self.adopt(d.object_number, d.class_id.0, None, Some(d.name)) {
                break;
            }
            self.managers.push(d.object_number);
        }
    }

    /// Block `b`'s member list as the device gave it. An object held under
    /// another block is skipped (the first owner keeps it), and `b` is
    /// remembered as claiming it; an object without an owner (the root
    /// block, a manager) or `b` itself is skipped. A member no longer
    /// listed moves to a block claiming it, else is removed with its
    /// subtree. The block's `members_read` becomes true; once `Live`, a
    /// read that works after one that failed on this connection gives
    /// `Change::Object`.
    ///
    /// The old list is replaced in one go and the members dropped taken
    /// out with it: the work is in the lists' length (and the subtrees
    /// removed), not their product.
    pub(super) fn take_members(&mut self, b: u32, list: Vec<Member>) {
        let Some(old) = self.objects.get_mut(&b).and_then(|e| e.members.take()) else {
            return;
        };
        if let Some(e) = self.objects.get_mut(&b) {
            // Back until replaced: the members kept are found under `b`.
            e.members = Some(Vec::new());
        }
        let mut new = Vec::new();
        let mut seen = BTreeSet::new();
        for m in list {
            if !seen.insert(m.ono) {
                continue;
            }
            let held = self.objects.get(&m.ono);
            if held.is_some_and(|o| o.owner == Some(b) && o.class_id != m.class_id) {
                // Another object at the same number: the old one is gone.
                // `b`'s list is being replaced: it need not be searched.
                self.remove_detached(m.ono);
            }
            match self.objects.get(&m.ono).map(|o| o.owner) {
                Some(Some(owner)) if owner == b => {
                    new.push(m.ono);
                    if self.jobs.claims.get(&m.ono) == Some(&b) {
                        self.jobs.claims.remove(&m.ono);
                    }
                }
                Some(Some(_)) if m.ono != b => {
                    if self.jobs.claims.len() < self.limits.max_objects {
                        self.jobs.claims.insert(m.ono, b);
                    }
                }
                Some(_) => {}
                None => {
                    if self.adopt(m.ono, m.class_id, Some(b), None) {
                        new.push(m.ono);
                    }
                }
            }
        }
        let failed = self.members_failed.remove(&b);
        if new != old {
            self.tree_changed();
        }
        if let Some(e) = self.objects.get_mut(&b) {
            new.shrink_to_fit();
            e.members = Some(new);
            e.members_read = true;
        }
        if failed && self.state == MirrorState::Live {
            self.feed.push(super::Change::Object(b));
        }
        for o in old {
            if !seen.contains(&o) {
                self.let_go(o);
            }
        }
    }

    /// Member `o` is no longer listed by its owner, whose list no longer
    /// holds it: it moves to the block claiming it, if that can hold it
    /// (the claim is checked by reading that block again), else it is
    /// removed.
    fn let_go(&mut self, o: u32) {
        match self.jobs.claims.remove(&o) {
            Some(to) if self.can_move(o, to) => {
                if let Some(e) = self.objects.get_mut(&o) {
                    e.owner = Some(to);
                }
                if let Some(m) = self.objects.get_mut(&to).and_then(|e| e.members.as_mut()) {
                    m.push(o);
                }
                self.tree_changed();
                self.entry_changed(o);
                self.push(Work::Members(to));
            }
            _ => self.remove_detached(o),
        }
    }

    /// Block `b`'s member list could not be read: `members` stays as it
    /// was, `members_read` becomes false, the mirror is truncated, and once
    /// `Live` `Change::Object` says so (a recovery compares at its end).
    pub(super) fn members_unread(&mut self, b: u32) {
        let Some(e) = self.objects.get_mut(&b) else {
            return;
        };
        e.members_read = false;
        self.members_failed.insert(b);
        if self.state == MirrorState::Live {
            self.feed.push(super::Change::Object(b));
        }
        self.truncate();
    }

    /// Whether `o` can move under block `to`: `to` is a block held outside
    /// `o`'s subtree, and the subtree fits under it within `max_depth`.
    fn can_move(&self, o: u32, to: u32) -> bool {
        if !self.objects.get(&to).is_some_and(|e| e.members.is_some()) {
            return false;
        }
        let mut at = Some(to);
        while let Some(x) = at {
            if x == o {
                return false;
            }
            at = self.objects.get(&x).and_then(|e| e.owner);
        }
        // The subtree's height, breadth first.
        let mut height = 0;
        let mut level = alloc::vec![o];
        while !level.is_empty() {
            height += 1;
            level = level
                .iter()
                .filter_map(|x| self.objects.get(x).and_then(|e| e.members.as_ref()))
                .flatten()
                .copied()
                .collect();
        }
        self.depth_below(Some(to)) + height - 1 <= self.limits.max_depth
    }

    /// `value`, given by the device for property `id` of `ono` (`None`:
    /// past `max_value_bytes`): when it is the object's label, the
    /// entry's label follows (unknown when too large), unless labels are
    /// not read.
    pub(super) fn label_value(&mut self, ono: u32, id: PropertyId, value: Option<&Value>) {
        if !self.limits.read_labels {
            return;
        }
        let is_label = self
            .objects
            .get(&ono)
            .and_then(|e| generic::label_property(e.class))
            .is_some_and(|p| p.id == id);
        match (is_label, value) {
            (true, Some(Value::String(s))) => self.label_known(ono, Some(s.clone())),
            (true, None) => self.label_known(ono, None),
            _ => {}
        }
    }

    /// A notification; only property changes of objects held do anything.
    /// A change of an object's label is kept in its entry whether or not
    /// the object is watched (a block's subscription brings it too). An
    /// exception notification (its data exception data, not a change)
    /// changes no value: it gives `Change::Exception`, and the subscription
    /// it ended is made again (`quiet`).
    pub(super) fn notification(&mut self, n: &Notification) {
        if self.state == MirrorState::Lost || self.manager_notification(n) {
            return;
        }
        if n.event != oca_root::EVENT_PROPERTY_CHANGED {
            return;
        }
        if !self.objects.contains_key(&n.emitter) {
            return;
        }
        if n.exception {
            self.feed.push(super::Change::Exception(n.emitter));
            self.subscription_lapsed(n.emitter, n);
            return;
        }
        let Ok(raw) = PropertyChangedRaw::parse(&n.data) else {
            return;
        };
        // The manager's own go out while notifications are off.
        if n.emitter != SUBSCRIPTION_MANAGER {
            self.heard_a_change();
        }
        let ono = n.emitter;
        let Some(entry) = self.objects.get(&ono) else {
            return;
        };
        let watched = entry.watched;
        let label = generic::label_property(entry.class).filter(|p| p.id == raw.property);
        if entry.members.is_some() && is_members_property(raw.property) {
            self.push(Work::Members(ono));
        }
        if let Some(info) = label {
            let current = raw.change_type == OcaPropertyChangeType::CurrentChanged as u8;
            if current && raw.value.len() > self.limits.max_value_bytes {
                self.label_value(ono, info.id, None);
            } else if current {
                if let Ok(v) = raw.value_with(&info.ty) {
                    self.label_value(ono, info.id, Some(&v));
                }
            }
        }
        if watched && raw.property == oca_root::PROP_LOCK_STATE {
            self.lock_state_changed(ono);
        } else if watched {
            self.told_a_change(ono);
        }
        let Some(p) = self
            .objects
            .get(&ono)
            .filter(|_| watched)
            .and_then(|e| e.property(raw.property))
        else {
            return;
        };
        let (id, info, state) = (p.info.id, p.info, p.state.clone());
        let (min, max) = (p.min.clone(), p.max.clone());
        let value = if raw.value.len() > self.limits.max_value_bytes {
            Err(crate::Error::TooLarge)
        } else {
            raw.value_with(&info.ty).map_err(crate::Error::Decode)
        };
        let change = raw.change_type;
        match value {
            Ok(v) if change == OcaPropertyChangeType::CurrentChanged as u8 => {
                self.write_notified(ono, id, &v);
                self.store(ono, id, ValueState::Current(v), min, max);
            }
            Ok(v) if change == OcaPropertyChangeType::MinChanged as u8 => {
                self.store(ono, id, state, Some(v), max);
            }
            Ok(v) if change == OcaPropertyChangeType::MaxChanged as u8 => {
                self.store(ono, id, state, min, Some(v));
            }
            // A list item added, changed or deleted: the value carried is
            // not the whole property; read it again.
            Ok(_) => self.push(Work::Read(ono, id)),
            Err(e) => self.store(ono, id, ValueState::Unreadable(e), None, None),
        }
    }
}
