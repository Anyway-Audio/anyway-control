// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the answers to the mirror's commands do: a member list or the
//! managers taken, a role, label or value stored, a subscription confirmed. A
//! command that timed out is sent again once for the manager list, a
//! block's members and a subscribe.

use super::sync::{Retry, Started, Work};
use super::{Mirror, MirrorState, ValueState};
use crate::generic::Reading;
use crate::{Answer, CommandId, Error, IdentityAnswer, IdentityRead};
use anyway_control_model::{OcaStatus, PropertyId};

impl Mirror {
    /// The answer to command `id`; false when it is not the mirror's. A
    /// command ended by the connection closing makes the mirror `Lost` at
    /// once (the close ends every command before `Event::Closed` comes).
    pub(super) fn answer(&mut self, id: CommandId, result: &Result<Answer, Error>) -> bool {
        if self.orphans.remove(&id) {
            return true;
        }
        let Some((started, sync)) = self.jobs.started.remove(&id) else {
            return false;
        };
        if let Err(e @ Error::Closed(_)) = result {
            self.lost(e.clone());
            return true;
        }
        let work = started.work();
        self.done(work, sync);
        self.answered(started, result);
        true
    }

    fn answered(&mut self, started: Started, result: &Result<Answer, Error>) {
        let gone = matches!(result, Err(Error::Status(OcaStatus::BadONo)));
        let timed_out = matches!(result, Err(Error::Timeout));
        match started {
            Started::Version(r, t) => self.take_version(r, t.finish(result.clone())),
            Started::Identity(r, t) => self.take_identity(r, t.finish(result.clone())),
            Started::Managers(t) => match t.finish(result.clone()) {
                Ok(list) => {
                    self.jobs.retried.remove(&(Retry::Managers, 0));
                    self.take_managers(list);
                }
                Err(_) if timed_out && self.retry(Retry::Managers, 0) => {
                    self.push(Work::Managers);
                }
                Err(_) => {
                    // Given up: a later read that times out is sent again.
                    self.jobs.retried.remove(&(Retry::Managers, 0));
                    self.truncate();
                }
            },
            Started::Role(o, _) if gone => self.remove_object(o),
            Started::Role(o, t) => self.set_role(o, t.finish(result.clone()).ok()),
            // Best effort: a timeout keeps what was known and stops label
            // reads on this connection; a refusal by status (`BadONo`
            // included: the object stays) or an answer past
            // `max_value_bytes` leaves the label unknown.
            Started::Label(_, _) if timed_out => self.labels_timed_out(),
            Started::Label(o, t) => {
                let too_large = result
                    .as_ref()
                    .is_ok_and(|a| a.params.len() > self.limits.max_value_bytes);
                let label = if too_large {
                    None
                } else {
                    t.finish(result.clone()).ok()
                };
                self.label_known(o, label);
            }
            Started::Members(b, _) if gone => self.remove_object(b),
            Started::Members(b, t) => match t.finish(result.clone()) {
                Ok(list) => {
                    self.jobs.retried.remove(&(Retry::Members, b));
                    self.take_members(b, list);
                }
                Err(_) if timed_out && self.retry(Retry::Members, b) => {
                    self.push(Work::Members(b));
                }
                Err(_) => {
                    self.jobs.retried.remove(&(Retry::Members, b));
                    self.members_unread(b);
                }
            },
            // Sent again only while nothing later for `o` is queued and the
            // mirror still wants the subscription.
            Started::Subscribe(o)
                if timed_out
                    && self.subscription_settled(o)
                    && self.subscribed.contains(&o)
                    && self.retry(Retry::Subscribe, o) =>
            {
                self.push(Work::Subscribe(o));
            }
            Started::Subscribe(o) => {
                self.jobs.retried.remove(&(Retry::Subscribe, o));
                self.subscribe_ended(o, result.is_ok());
            }
            Started::Unsubscribe(_) => {}
            Started::Read(o, _, _) | Started::Check(o, _, _) | Started::Write(o, _, _, _)
                if gone =>
            {
                self.remove_object(o)
            }
            Started::Write(o, id, serial, t) => {
                self.write_answered(o, id, serial, t.finish(result.clone()));
            }
            // Refused, the mirror goes without: the slow re-reads are left.
            Started::Listen(_) => {}
            Started::Read(o, id, t) => self.read_answered(o, id, t.finish(result.clone()), result),
            // No answer in time says nothing of the value held.
            Started::Check(..) if timed_out => {}
            Started::Check(o, id, t) => {
                let answer = t.finish(result.clone());
                self.quietly(|m| m.read_answered(o, id, answer, result));
            }
        }
    }

    /// The value of property `id` of `o` was read: `answer`, decoded from
    /// `result`.
    fn read_answered(
        &mut self,
        o: u32,
        id: PropertyId,
        answer: Result<Reading, Error>,
        result: &Result<Answer, Error>,
    ) {
        if !self.objects.get(&o).is_some_and(|e| e.watched) {
            return;
        }
        let too_large = result
            .as_ref()
            .is_ok_and(|a| a.params.len() > self.limits.max_value_bytes);
        if too_large {
            self.label_value(o, id, None);
            return self.store(o, id, ValueState::Unreadable(Error::TooLarge), None, None);
        }
        match answer {
            Ok(r) => {
                // What any session may read of a locked object says
                // nothing of the lock.
                let free = self
                    .objects
                    .get(&o)
                    .and_then(|e| e.property(id))
                    .and_then(|p| p.info.getter)
                    .is_some_and(|g| super::quiet::READ_UNDER_ANY_LOCK.contains(&g.method));
                if !free {
                    self.read_unlocked(o);
                }
                self.label_value(o, id, Some(&r.value));
                self.store(o, id, ValueState::Current(r.value), r.min, r.max);
            }
            // Another controller's lock: a value held is kept, as stale,
            // and what an earlier read found unreadable stays so.
            Err(e) if super::quiet::is_locked(&e) => {
                self.read_locked(o);
                let held = self
                    .objects
                    .get(&o)
                    .and_then(|e| e.property(id))
                    .is_some_and(|p| !matches!(p.state, ValueState::NotRead));
                if !held {
                    self.store(o, id, ValueState::Unreadable(e), None, None);
                }
            }
            Err(e) => self.store(o, id, ValueState::Unreadable(e), None, None),
        }
    }

    /// Whether a command of kind `what` for `ono` that timed out is to be
    /// sent again: once, until one works.
    fn retry(&mut self, what: Retry, ono: u32) -> bool {
        self.jobs.retried.insert((what, ono))
    }

    /// A subscribe of `o` ended, `ok` or not. Once no later subscribe or
    /// unsubscribe of `o` is pending, the outcome stands. On success the
    /// subscription is confirmed and the object followed; a block that
    /// becomes followed has its members read again, so that none added
    /// while nothing followed it (before the subscribe, or after an earlier
    /// refusal) is missed. On a device's refusal, or a second timeout, the
    /// object is not followed, and once `Live` `Change::Object` says so. Either way the reads of a
    /// watched object waiting for it start (after a refusal its values are
    /// read once).
    pub(super) fn subscribe_ended(&mut self, o: u32, ok: bool) {
        if !self.subscription_settled(o) {
            return;
        }
        if ok && self.subscribed.contains(&o) {
            self.jobs.confirmed.insert(o);
            self.lapse_over(o);
            let was = self.objects.get(&o).is_some_and(|e| e.followed);
            self.set_followed(o);
            let block = self
                .objects
                .get(&o)
                .is_some_and(|e| e.followed && e.members.is_some());
            if block && !was {
                self.push(Work::Members(o));
            }
        } else if !ok {
            self.subscribed.remove(&o);
            self.lapse_goes_on(o);
            if let Some(e) = self.objects.get_mut(&o) {
                e.followed = false;
                if self.state == MirrorState::Live {
                    self.feed.push(super::Change::Object(o));
                }
            }
        }
        if self.jobs.awaiting.remove(&o) {
            self.queue_reads(o);
        }
    }

    pub(super) fn take_identity(&mut self, r: IdentityRead, result: Result<IdentityAnswer, Error>) {
        self.identity.take(r, result);
        if self.identity.needs_fallback() && !self.jobs.fallback_queued {
            self.jobs.fallback_queued = true;
            self.push(Work::Identity(IdentityRead::ModelDescription));
        } else if self.identity.is_done() {
            let id = self.identity.identity();
            if self.told_identity.as_ref() != Some(id) {
                self.told_identity = Some(id.clone());
                self.feed.push(super::Change::Identity);
            }
        }
    }
}
