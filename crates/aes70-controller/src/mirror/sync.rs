//! The mirror's work: queues of commands to start, the commands started,
//! and how their answers are dispatched.

use super::{Mirror, MirrorState, ValueState};
use crate::generated::calls::oca_device_manager as dm;
use crate::generic::{self, Member, Reading};
use crate::{Answer, CommandId, Connection, Error, IdentityAnswer, IdentityRead, Token};
use aes70_model::object_numbers::DEVICE_MANAGER;
use aes70_model::{
    oca_root, OcaManagerDescriptor, OcaStatus, PropertyId, OCA_BLOCK, ROOT_BLOCK_ONO,
};
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

/// Commands of the mirror's own on the connection at once; the rest wait
/// in the mirror, leaving the connection's queue to its other users.
const MAX_STARTED: usize = 32;

/// One piece of work, a command to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Work {
    Identity(IdentityRead),
    Managers,
    Role(u32),
    Members(u32),
    Subscribe(u32),
    Unsubscribe(u32),
    Read(u32, PropertyId),
    /// The value waiting for this property.
    Write(u32, PropertyId),
}

impl Work {
    /// Subscription work, which has a queue of its own.
    fn is_subscription(self) -> bool {
        matches!(self, Work::Subscribe(_) | Work::Unsubscribe(_))
    }
}

struct Job {
    work: Work,
    /// Part of the sync: `Live` waits for it.
    sync: bool,
}

/// A started command and how to read its answer.
enum Started {
    Identity(IdentityRead, Token<IdentityAnswer>),
    Managers(Token<Vec<OcaManagerDescriptor>>),
    Role(u32, Token<String>),
    Members(u32, Token<Vec<Member>>),
    Subscribe(u32),
    Unsubscribe(u32),
    Read(u32, PropertyId, Token<Reading>),
    /// A write, with its serial.
    Write(u32, PropertyId, u64, Token<()>),
}

/// The work queues and the started commands. The queues hold at most a few
/// jobs per object and property held (re-reads of a block's members or of
/// a property are queued once). Subscriptions and other commands are queued
/// apart, so that one refused as `Busy` never holds up the other kind.
#[derive(Default)]
pub(super) struct Jobs {
    commands: VecDeque<Job>,
    subscriptions: VecDeque<Job>,
    started: BTreeMap<CommandId, (Started, bool)>,
    /// Sync jobs queued or started.
    sync_left: usize,
    /// Members re-reads queued, not yet started.
    members_queued: BTreeSet<u32>,
    /// Property re-reads queued, not yet started.
    reads_queued: BTreeSet<(u32, PropertyId)>,
    fallback_queued: bool,
    /// Subscribe and unsubscribe jobs queued or started, per object.
    sub_ops: BTreeMap<u32, usize>,
    /// Objects whose subscription the device has confirmed.
    pub(super) confirmed: BTreeSet<u32>,
    /// Watched objects whose reads wait for their subscribe's answer.
    pub(super) awaiting: BTreeSet<u32>,
    /// Objects a block listed while another block held them, with that
    /// block: if the holder lets go, the object moves there.
    pub(super) claims: BTreeMap<u32, u32>,
}

impl Mirror {
    /// Queues `work`, part of the sync while syncing.
    pub(super) fn push(&mut self, work: Work) {
        let sync = self.state == MirrorState::Syncing;
        match work {
            Work::Members(b) if !self.jobs.members_queued.insert(b) => return,
            Work::Read(o, id) if !self.jobs.reads_queued.insert((o, id)) => return,
            Work::Subscribe(o) | Work::Unsubscribe(o) => {
                *self.jobs.sub_ops.entry(o).or_default() += 1;
            }
            _ => {}
        }
        if sync {
            self.jobs.sync_left += 1;
        }
        let job = Job { work, sync };
        if work.is_subscription() {
            self.jobs.subscriptions.push_back(job);
        } else {
            self.jobs.commands.push_back(job);
        }
    }

    /// The sync's first work: identity, managers, and the root block.
    pub(super) fn begin_sync(&mut self) {
        for r in IdentityRead::FIRST {
            self.push(Work::Identity(r));
        }
        self.push(Work::Managers);
        self.adopt(ROOT_BLOCK_ONO, OCA_BLOCK.class_id.into(), None, None);
    }

    /// A job has ended.
    fn done(&mut self, work: Work, sync: bool) {
        if sync {
            self.jobs.sync_left -= 1;
        }
        if let Work::Subscribe(o) | Work::Unsubscribe(o) = work {
            if let Some(n) = self.jobs.sub_ops.get_mut(&o) {
                *n -= 1;
                if *n == 0 {
                    self.jobs.sub_ops.remove(&o);
                }
            }
        }
    }

    /// True when no subscribe or unsubscribe of `o` is queued or started.
    fn subscription_settled(&self, o: u32) -> bool {
        !self.jobs.sub_ops.contains_key(&o)
    }

    /// Starts queued work while there is room, subscriptions first, then
    /// goes `Live` when the sync is done.
    /// Nothing is done unless syncing or `Live` on the mirror's own
    /// connection.
    pub(super) fn pump(&mut self, conn: &mut Connection, now: u64) {
        let working = matches!(self.state, MirrorState::Syncing | MirrorState::Live);
        if !working || !self.is_on(conn) {
            return;
        }
        self.run_queue(conn, now, true);
        self.run_queue(conn, now, false);
        if self.state == MirrorState::Syncing && self.jobs.sync_left == 0 {
            self.end_recovery();
            self.set_state(MirrorState::Live);
        }
    }

    /// Starts jobs from one queue until it is empty, the mirror has
    /// `MAX_STARTED` commands out, or the connection is `Busy`: that job then
    /// stays first for the next call. A subscribe refused because the
    /// connection's subscription limit is reached is not retried (see
    /// [`Mirror::cannot_subscribe`]).
    fn run_queue(&mut self, conn: &mut Connection, now: u64, subscriptions: bool) {
        while self.state != MirrorState::Lost && self.jobs.started.len() < MAX_STARTED {
            let queue = if subscriptions {
                &mut self.jobs.subscriptions
            } else {
                &mut self.jobs.commands
            };
            let Some(job) = queue.pop_front() else {
                return;
            };
            self.unmark(job.work);
            match self.begin(conn, job.work, now) {
                Ok(Some((id, started))) => {
                    self.jobs.started.insert(id, (started, job.sync));
                }
                Ok(None) => self.done(job.work, job.sync),
                Err(Error::Busy) => match job.work {
                    Work::Subscribe(o)
                        if !conn.can_subscribe(o, oca_root::EVENT_PROPERTY_CHANGED) =>
                    {
                        self.done(job.work, job.sync);
                        // A later subscribe or unsubscribe of `o` still
                        // queued decides; this one simply never happened.
                        if self.subscription_settled(o) {
                            self.cannot_subscribe(o);
                        }
                    }
                    _ => {
                        self.mark(job.work);
                        if subscriptions {
                            self.jobs.subscriptions.push_front(job);
                        } else {
                            self.jobs.commands.push_front(job);
                        }
                        return;
                    }
                },
                Err(Error::Closed(reason)) => {
                    self.lost(Error::Closed(reason));
                    return;
                }
                Err(e) => {
                    self.done(job.work, job.sync);
                    self.failed(job.work, e);
                }
            }
        }
    }

    /// The dedup mark of a re-read leaves with it from the queue.
    fn unmark(&mut self, work: Work) {
        match work {
            Work::Members(b) => {
                self.jobs.members_queued.remove(&b);
            }
            Work::Read(o, id) => {
                self.jobs.reads_queued.remove(&(o, id));
            }
            _ => {}
        }
    }

    /// Puts back the dedup mark of a job put back.
    fn mark(&mut self, work: Work) {
        match work {
            Work::Members(b) => {
                self.jobs.members_queued.insert(b);
            }
            Work::Read(o, id) => {
                self.jobs.reads_queued.insert((o, id));
            }
            _ => {}
        }
    }

    /// The connection holds as many subscriptions as it may: `o` goes
    /// without one. A block is still walked (its members read once); a
    /// watched object is left unwatched. The mirror is truncated.
    fn cannot_subscribe(&mut self, o: u32) {
        self.subscribed.remove(&o);
        self.jobs.awaiting.remove(&o);
        if self.objects.get(&o).is_some_and(|e| e.watched) {
            self.unwatch_known(o);
        }
        self.truncate();
    }

    /// Sends the command for `work`; `None` when there is nothing to send
    /// (its object is gone, or it is not watched any more).
    fn begin(
        &mut self,
        conn: &mut Connection,
        work: Work,
        now: u64,
    ) -> Result<Option<(CommandId, Started)>, Error> {
        let known = |o: u32| self.objects.contains_key(&o);
        Ok(Some(match work {
            Work::Identity(r) => {
                let t = conn.send(r.call(), now)?;
                (t.id(), Started::Identity(r, t))
            }
            Work::Managers => {
                let t = conn.send(dm::get_managers(DEVICE_MANAGER), now)?;
                (t.id(), Started::Managers(t))
            }
            Work::Role(o) if known(o) => {
                let t = conn.send(generic::role_of(o), now)?;
                (t.id(), Started::Role(o, t))
            }
            Work::Members(b) if known(b) => {
                let t = conn.send(generic::members(b), now)?;
                (t.id(), Started::Members(b, t))
            }
            Work::Subscribe(o) => (
                conn.subscribe(o, oca_root::EVENT_PROPERTY_CHANGED, now)?,
                Started::Subscribe(o),
            ),
            Work::Unsubscribe(o) => (
                conn.unsubscribe(o, oca_root::EVENT_PROPERTY_CHANGED, now)?,
                Started::Unsubscribe(o),
            ),
            Work::Read(o, id) => {
                let Some(entry) = self.objects.get(&o).filter(|e| e.watched) else {
                    return Ok(None);
                };
                let Some(call) = entry
                    .property(id)
                    .and_then(|p| generic::read(o, entry.class, p.info))
                else {
                    return Ok(None);
                };
                let t = conn.send(call, now)?;
                (t.id(), Started::Read(o, id, t))
            }
            Work::Write(o, id) => {
                let Some(call) = self.write_call(o, id) else {
                    return Ok(None);
                };
                let t = conn.send(call, now)?;
                let serial = self.write_sent(o, id);
                (t.id(), Started::Write(o, id, serial, t))
            }
            Work::Role(_) | Work::Members(_) => return Ok(None),
        }))
    }

    /// `work` could not be sent, for `e` (its parameters did not encode).
    fn failed(&mut self, work: Work, e: Error) {
        match work {
            Work::Identity(r) => self.take_identity(r, Err(e)),
            Work::Read(o, id) => self.store(o, id, ValueState::Unreadable(e), None, None),
            Work::Subscribe(o) => self.subscribe_ended(o, false),
            Work::Write(o, id) => self.write_unsent(o, id, e),
            _ => {}
        }
    }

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
        match started {
            Started::Identity(r, t) => self.take_identity(r, t.finish(result.clone())),
            Started::Managers(t) => {
                if let Ok(list) = t.finish(result.clone()) {
                    self.take_managers(list);
                }
            }
            Started::Role(o, _) if gone => self.remove_object(o),
            Started::Role(o, t) => self.set_role(o, t.finish(result.clone()).ok()),
            Started::Members(b, _) if gone => self.remove_object(b),
            Started::Members(b, t) => {
                if let Ok(list) = t.finish(result.clone()) {
                    self.take_members(b, list);
                }
            }
            Started::Subscribe(o) => self.subscribe_ended(o, result.is_ok()),
            Started::Unsubscribe(_) => {}
            Started::Read(o, _, _) | Started::Write(o, _, _, _) if gone => self.remove_object(o),
            Started::Write(o, id, serial, t) => {
                self.write_answered(o, id, serial, t.finish(result.clone()));
            }
            Started::Read(o, id, t) => {
                if !self.objects.get(&o).is_some_and(|e| e.watched) {
                    return;
                }
                let too_large = result
                    .as_ref()
                    .is_ok_and(|a| a.params.len() > self.limits.max_value_bytes);
                if too_large {
                    return self.store(o, id, ValueState::Unreadable(Error::TooLarge), None, None);
                }
                match t.finish(result.clone()) {
                    Ok(r) => self.store(o, id, ValueState::Current(r.value), r.min, r.max),
                    Err(e) => self.store(o, id, ValueState::Unreadable(e), None, None),
                }
            }
        }
    }

    /// A subscribe of `o` ended, `ok` or not. Once no later subscribe or
    /// unsubscribe of `o` is pending, the outcome stands. On success the
    /// subscription is confirmed and the object followed; a block that
    /// becomes followed has its members read again, so that none added
    /// while nothing followed it (before the subscribe, or after an earlier
    /// refusal) is missed. On a device's refusal the object is not followed,
    /// and once `Live` `Change::Object` says so. Either way the reads of a
    /// watched object waiting for it start (after a refusal its values are
    /// read once).
    fn subscribe_ended(&mut self, o: u32, ok: bool) {
        if !self.subscription_settled(o) {
            return;
        }
        if ok && self.subscribed.contains(&o) {
            self.jobs.confirmed.insert(o);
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

    fn take_identity(&mut self, r: IdentityRead, result: Result<IdentityAnswer, Error>) {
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

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;

impl Jobs {
    /// The commands started and not yet answered.
    pub(super) fn started_ids(&self) -> impl Iterator<Item = CommandId> + '_ {
        self.started.keys().copied()
    }
}

impl Started {
    /// The work this command does.
    fn work(&self) -> Work {
        match self {
            Started::Identity(r, _) => Work::Identity(*r),
            Started::Managers(_) => Work::Managers,
            Started::Role(o, _) => Work::Role(*o),
            Started::Members(b, _) => Work::Members(*b),
            Started::Subscribe(o) => Work::Subscribe(*o),
            Started::Unsubscribe(o) => Work::Unsubscribe(*o),
            Started::Read(o, id, _) => Work::Read(*o, *id),
            Started::Write(o, id, _, _) => Work::Write(*o, *id),
        }
    }
}
