// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Losing the connection and recovering on a new one: what the reader
//! was told before the loss, and what of it a recovery reports again.

use super::sync::{Jobs, Work};
use super::{Change, Mirror, MirrorState, ValueState};
use crate::{Error, IdentityReader};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use anyway_control_model::{OCA_BLOCK, ROOT_BLOCK_ONO};

/// What the reader knew at the loss, kept until a recovery goes `Live`.
#[derive(Debug, Default)]
pub(super) struct Recovery {
    /// The objects held at the loss (and not removed since), with whether
    /// each was followed and whether its members were read.
    followed: BTreeMap<u32, (bool, bool)>,
    /// Those of them whose role or owner changed during the recovery.
    touched: BTreeSet<u32>,
    /// `Change::Truncated` has been given.
    pub(super) truncated: bool,
}

impl Mirror {
    /// The connection is gone, for `error`: `Lost`, every `Current` value
    /// `Stale`, nothing followed, every write failed. The commands started
    /// stay the mirror's (their answers do nothing) until the connection's
    /// `Event::Closed` or the next `start`. No effect unless syncing or
    /// `Live`.
    pub(super) fn lost(&mut self, error: Error) {
        if !matches!(self.state, MirrorState::Syncing | MirrorState::Live) {
            return;
        }
        self.orphans = self.jobs.started_ids().collect();
        self.jobs = Jobs::default();
        self.subscribed.clear();
        if self.recovery.is_none() {
            self.recovery = Some(Recovery {
                followed: self
                    .objects
                    .iter()
                    .map(|(&o, e)| (o, (e.followed, e.members_read)))
                    .collect(),
                touched: BTreeSet::new(),
                truncated: self.truncated,
            });
        }
        self.members_failed.clear();
        for e in self.objects.values_mut() {
            e.followed = false;
            e.members_read = false;
            for p in &mut e.properties {
                p.state = match core::mem::replace(&mut p.state, ValueState::NotRead) {
                    ValueState::Current(v) => ValueState::Stale(v),
                    other => other,
                };
            }
        }
        self.set_state(MirrorState::Lost);
        self.fail_all_writes(&error);
    }

    /// A recovery's first work, on a new connection: nothing of the old one
    /// is kept. The device's version is read again, then (see
    /// [`Mirror::recovery_work`]) the rest.
    pub(super) fn begin_recovery(&mut self) {
        self.orphans.clear();
        self.jobs = Jobs::default();
        self.subscribed.clear();
        self.identity = IdentityReader::default();
        self.truncated = false;
        self.read_version();
    }

    /// A recovery's work once the version is known: the identity and the
    /// managers are read again, every object's role (but a manager's),
    /// every block's members, with a subscription; every watched object is
    /// subscribed and read again.
    pub(super) fn recovery_work(&mut self) {
        self.read_identity();
        // Lost before the first sync knew the device's version: the root
        // block is still to come.
        if !self.objects.contains_key(&ROOT_BLOCK_ONO) {
            self.adopt(ROOT_BLOCK_ONO, OCA_BLOCK.class_id.into(), None, None);
        }
        let held: Vec<u32> = self.objects.keys().copied().collect();
        let managers: BTreeSet<u32> = self.managers.iter().copied().collect();
        for o in held {
            let Some(e) = self.objects.get(&o) else {
                continue;
            };
            let (block, watched) = (e.members.is_some(), e.watched);
            let has_label = crate::generic::label_property(e.class).is_some();
            if !managers.contains(&o) {
                self.push(Work::Role(o));
            }
            if has_label {
                self.push(Work::Label(o));
            }
            if block {
                self.push(Work::Members(o));
                self.request_subscribe(o);
            }
            if watched {
                self.request_subscribe(o);
                self.jobs.awaiting.insert(o);
            } else if self.watch_all {
                self.watch_known(o);
            }
        }
    }

    /// A recovery's sync is done: `Change::Object` for each object held at
    /// the loss whose `followed` or `members_read` differs from then or
    /// whose role or owner changed, and for each object added since that is
    /// followed.
    pub(super) fn end_recovery(&mut self) {
        let Some(r) = self.recovery.take() else {
            return;
        };
        for (o, e) in &self.objects {
            let differs = match r.followed.get(o) {
                Some(&(followed, read)) => {
                    r.touched.contains(o) || e.followed != followed || e.members_read != read
                }
                None => e.followed,
            };
            if differs {
                self.feed.push(Change::Object(*o));
            }
        }
    }

    /// Whether `ObjectAdded` and `ObjectRemoved` are given: once `Live`,
    /// and during a recovery.
    pub(super) fn announces_objects(&self) -> bool {
        self.state == MirrorState::Live || self.recovery.is_some()
    }

    /// Object `ono`'s role, label or owner changed: `Change::Object` once `Live`;
    /// during a recovery, at its end for an object held at the loss.
    pub(super) fn entry_changed(&mut self, ono: u32) {
        if let Some(r) = &mut self.recovery {
            if r.followed.contains_key(&ono) {
                r.touched.insert(ono);
            }
        } else if self.state == MirrorState::Live {
            self.feed.push(Change::Object(ono));
        }
    }

    /// Object `ono` was removed during a recovery: it is no longer one held
    /// at the loss.
    pub(super) fn recovery_forget(&mut self, ono: u32) {
        if let Some(r) = &mut self.recovery {
            r.followed.remove(&ono);
            r.touched.remove(&ono);
        }
    }
}
