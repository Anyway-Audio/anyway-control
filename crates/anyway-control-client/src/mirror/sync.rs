// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The mirror's work: queues of commands to start, the commands started,
//! and how their answers are dispatched.

use super::{Mirror, MirrorState, ValueState};
use crate::generated::calls::oca_device_manager as dm;
use crate::generic::{self, Member, Reading};
use crate::{CommandId, Connection, Error, IdentityAnswer, IdentityRead, Token, VersionRead};
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::object_numbers::DEVICE_MANAGER;
use anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
use anyway_control_model::{
    oca_root, EventId, OcaManagerDescriptor, PropertyId, OCA_BLOCK, ROOT_BLOCK_ONO,
};

/// Commands of the mirror's own on the connection at once; the rest wait
/// in the mirror, leaving the connection's queue to its other users.
pub(super) const MAX_STARTED: usize = 32;

/// Label reads started at once, at most: half the connection's default
/// window, so that labels a device never answers leave room for the rest.
const MAX_LABELS: usize = 4;

/// One piece of work, a command to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Work {
    Version(VersionRead),
    Identity(IdentityRead),
    Managers,
    Role(u32),
    Label(u32),
    Members(u32),
    Subscribe(u32),
    Unsubscribe(u32),
    /// Subscribe to an event of the subscription manager (`quiet`).
    Listen(EventId),
    Read(u32, PropertyId),
    /// A slow re-read of a value held (`quiet`), started without a queue.
    Check(u32, PropertyId),
    /// The value waiting for this property.
    Write(u32, PropertyId),
}

impl Work {
    /// Subscription work, which has a queue of its own.
    fn is_subscription(self) -> bool {
        matches!(
            self,
            Work::Subscribe(_) | Work::Unsubscribe(_) | Work::Listen(_)
        )
    }
}

struct Job {
    work: Work,
    /// Part of the sync: `Live` waits for it.
    sync: bool,
}

/// A command kind sent again once when it times out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Retry {
    Managers,
    Members,
    Subscribe,
}

/// A started command and how to read its answer.
pub(super) enum Started {
    Version(VersionRead, Token<u16>),
    Identity(IdentityRead, Token<IdentityAnswer>),
    Managers(Token<Vec<OcaManagerDescriptor>>),
    Role(u32, Token<String>),
    Label(u32, Token<String>),
    Members(u32, Token<Vec<Member>>),
    Subscribe(u32),
    Unsubscribe(u32),
    Listen(EventId),
    Read(u32, PropertyId, Token<Reading>),
    Check(u32, PropertyId, Token<Reading>),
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
    pub(super) started: BTreeMap<CommandId, (Started, bool)>,
    /// Sync jobs queued or started.
    sync_left: usize,
    /// Members re-reads queued, not yet started.
    members_queued: BTreeSet<u32>,
    /// Property re-reads queued, not yet started.
    reads_queued: BTreeSet<(u32, PropertyId)>,
    pub(super) fallback_queued: bool,
    /// The device's version is being read: no subscription is started and
    /// the rest of the first work is not queued until it is known.
    pub(super) version_wanted: bool,
    /// The version has been read and the connection not yet told.
    pub(super) version_ready: bool,
    /// Subscribe and unsubscribe jobs queued or started, per object.
    sub_ops: BTreeMap<u32, usize>,
    /// Objects whose subscription the device has confirmed.
    pub(super) confirmed: BTreeSet<u32>,
    /// Watched objects whose reads wait for their subscribe's answer.
    pub(super) awaiting: BTreeSet<u32>,
    /// Objects a block listed while another block held them, with that
    /// block: if the holder lets go, the object moves there.
    pub(super) claims: BTreeMap<u32, u32>,
    /// Commands that timed out and were sent again, by kind and object
    /// (0 for the managers), until one of the kind works.
    pub(super) retried: BTreeSet<(Retry, u32)>,
    /// Objects whose label is to be read, once each, in object-number
    /// order: started only while `Live` and no other work waits, never
    /// part of the sync. An object removed leaves it.
    labels: BTreeSet<u32>,
    /// Label reads started and not yet answered.
    labels_started: usize,
    /// A label read timed out on this connection: no more are asked.
    labels_off: bool,
}

impl Mirror {
    /// Queues `work`, part of the sync while syncing.
    pub(super) fn push(&mut self, work: Work) {
        if let Work::Label(o) = work {
            if self.limits.read_labels && !self.jobs.labels_off {
                self.jobs.labels.insert(o);
            }
            return;
        }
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

    /// The sync's first work: the device's version, then (see
    /// [`Mirror::take_version`]) the subscriptions to the subscription
    /// manager's events (in the style the version chose), the identity,
    /// the managers and the root block.
    pub(super) fn begin_sync(&mut self) {
        self.read_version();
    }

    /// Queues the version reads; the rest of a sync's or a recovery's
    /// first work waits for their answers.
    pub(super) fn read_version(&mut self) {
        self.version = crate::VersionReader::default();
        self.jobs.version_wanted = true;
        for r in VersionRead::ALL {
            self.push(Work::Version(r));
        }
    }

    /// The identity reads the device's version leaves to send, and the
    /// managers.
    pub(super) fn read_identity(&mut self) {
        for r in IdentityRead::FIRST {
            if self.identity.wants(r) {
                self.push(Work::Identity(r));
            }
        }
        if self.identity.needs_fallback() {
            self.jobs.fallback_queued = true;
            self.push(Work::Identity(IdentityRead::ModelDescription));
        }
        self.push(Work::Managers);
    }

    /// A version read has ended. With the last one the version is known
    /// (each part the device did not give unknown): the identity reader
    /// is told, the connection at the next pump, and the rest of the first
    /// work is queued.
    pub(super) fn take_version(&mut self, r: VersionRead, result: Result<u16, Error>) {
        self.version.take(r, result);
        if !self.version.is_done() || !self.jobs.version_wanted {
            return;
        }
        self.jobs.version_wanted = false;
        self.jobs.version_ready = true;
        let version = self.version.version();
        self.device_version = Some(version);
        self.identity.assume_version(&version);
        if self.recovery.is_some() {
            self.recovery_work();
        } else {
            self.listen();
            self.read_identity();
            self.adopt(ROOT_BLOCK_ONO, OCA_BLOCK.class_id.into(), None, None);
        }
    }

    /// A job has ended.
    pub(super) fn done(&mut self, work: Work, sync: bool) {
        if sync {
            self.jobs.sync_left -= 1;
        }
        if let Work::Check(..) = work {
            self.check_done();
        }
        if let Work::Label(_) = work {
            self.jobs.labels_started = self.jobs.labels_started.saturating_sub(1);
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
    pub(super) fn subscription_settled(&self, o: u32) -> bool {
        !self.jobs.sub_ops.contains_key(&o)
    }

    /// Starts queued work while there is room, subscriptions first, then
    /// goes `Live` when the sync is done.
    /// Nothing is done unless syncing or `Live` on the mirror's own
    /// connection.
    pub(super) fn pump(&mut self, conn: &mut Connection, now: u64) {
        self.advance(now);
        let working = matches!(self.state, MirrorState::Syncing | MirrorState::Live);
        if !working || !self.is_on(conn) {
            return;
        }
        self.run_retries();
        // Twice at most: the version reads can end inside the first turn
        // (none of them could be sent), which queues the rest.
        for _ in 0..2 {
            let waiting = self.jobs.version_wanted;
            if core::mem::take(&mut self.jobs.version_ready) {
                if let Some(version) = &self.device_version {
                    conn.assume_version(version);
                }
            }
            if !waiting {
                self.run_queue(conn, now, true);
            }
            self.run_queue(conn, now, false);
            if !waiting || self.jobs.version_wanted {
                break;
            }
        }
        if self.state == MirrorState::Syncing && self.jobs.sync_left == 0 {
            self.end_recovery();
            self.set_state(MirrorState::Live);
            self.recount_checks();
        }
        self.run_labels(conn, now);
        self.run_checks(conn, now);
    }

    /// Object `o` is gone: its label is not to be read.
    pub(super) fn label_forget(&mut self, o: u32) {
        self.jobs.labels.remove(&o);
    }

    /// A label read timed out: none more are asked on this connection.
    pub(super) fn labels_timed_out(&mut self) {
        self.jobs.labels_off = true;
        self.jobs.labels.clear();
    }

    /// Starts label reads, last of all: only while `Live`, with nothing
    /// else waiting, at most `MAX_LABELS` at once, and none after a label
    /// read timed out.
    fn run_labels(&mut self, conn: &mut Connection, now: u64) {
        while self.state == MirrorState::Live
            && !self.jobs.labels_off
            && self.jobs.commands.is_empty()
            && self.jobs.subscriptions.is_empty()
            && self.jobs.labels_started < MAX_LABELS
            && self.jobs.started.len() < MAX_STARTED
        {
            let Some(o) = self.jobs.labels.pop_first() else {
                return;
            };
            match self.begin(conn, Work::Label(o), now) {
                Ok(Some((id, started))) => {
                    self.jobs.started.insert(id, (started, false));
                    self.jobs.labels_started += 1;
                }
                Ok(None) => {}
                Err(Error::OutputFull | Error::Busy) => {
                    self.jobs.labels.insert(o);
                    return;
                }
                Err(Error::Closed(reason)) => {
                    self.lost(Error::Closed(reason));
                    return;
                }
                // Did not encode: the label stays unknown.
                Err(_) => {}
            }
        }
    }

    /// Starts jobs from one queue until it is empty, the mirror has
    /// `MAX_STARTED` commands out, or the connection is `Busy` or
    /// `OutputFull`: that job then stays first for the next call. A write
    /// refused as `OutputFull` is not kept: it ends with
    /// `Change::WriteFailed`. A subscribe refused because the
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
                Err(Error::OutputFull) if !matches!(job.work, Work::Write(..)) => {
                    self.mark(job.work);
                    if subscriptions {
                        self.jobs.subscriptions.push_front(job);
                    } else {
                        self.jobs.commands.push_front(job);
                    }
                    return;
                }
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
                    Work::Listen(e) if !conn.can_subscribe(SUBSCRIPTION_MANAGER, e) => {
                        self.done(job.work, job.sync);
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
    /// watched object is left unwatched, and once `Live` `Change::Object`
    /// says so each time. The mirror is truncated.
    fn cannot_subscribe(&mut self, o: u32) {
        self.subscribed.remove(&o);
        self.jobs.awaiting.remove(&o);
        self.lapse_over(o);
        if let Some(followed) = self
            .objects
            .get(&o)
            .filter(|e| e.watched)
            .map(|e| e.followed)
        {
            self.unwatch_known(o);
            // A change of `followed` was announced by unwatch_known.
            if !followed && self.state == MirrorState::Live {
                self.feed.push(super::Change::Object(o));
            }
        }
        self.truncate();
    }

    /// Sends the command for `work`; `None` when there is nothing to send
    /// (its object is gone, or it is not watched any more).
    pub(super) fn begin(
        &mut self,
        conn: &mut Connection,
        work: Work,
        now: u64,
    ) -> Result<Option<(CommandId, Started)>, Error> {
        let known = |o: u32| self.objects.contains_key(&o);
        Ok(Some(match work {
            Work::Version(r) => {
                let t = conn.send(r.call(), now)?;
                (t.id(), Started::Version(r, t))
            }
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
            Work::Label(o) if known(o) => {
                let Some(call) = self
                    .objects
                    .get(&o)
                    .and_then(|e| generic::label_of(o, e.class))
                else {
                    return Ok(None);
                };
                let t = conn.send(call, now)?;
                (t.id(), Started::Label(o, t))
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
            Work::Listen(event) => Self::begin_listen(conn, event, now)?,
            Work::Read(o, id) | Work::Check(o, id) => {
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
                let started = match work {
                    Work::Check(..) => Started::Check,
                    _ => Started::Read,
                };
                (t.id(), started(o, id, t))
            }
            Work::Write(o, id) => {
                let Some(call) = self.write_call(o, id) else {
                    return Ok(None);
                };
                let t = conn.send(call, now)?;
                let serial = self.write_sent(o, id);
                (t.id(), Started::Write(o, id, serial, t))
            }
            Work::Role(_) | Work::Label(_) | Work::Members(_) => return Ok(None),
        }))
    }

    /// `work` could not be sent, for `e` (its parameters did not encode,
    /// or its command is larger than the connection's output limit): it
    /// ends as if the device had refused it.
    fn failed(&mut self, work: Work, e: Error) {
        match work {
            Work::Version(r) => self.take_version(r, Err(e)),
            Work::Identity(r) => self.take_identity(r, Err(e)),
            Work::Managers => self.truncate(),
            Work::Members(b) => self.members_unread(b),
            Work::Role(o) => self.set_role(o, None),
            Work::Label(o) => self.label_known(o, None),
            Work::Read(o, id) => self.store(o, id, ValueState::Unreadable(e), None, None),
            Work::Subscribe(o) => self.subscribe_ended(o, false),
            Work::Write(o, id) => self.write_unsent(o, id, e),
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;

impl Jobs {
    /// Nothing waits to be started, labels included.
    pub(super) fn idle(&self) -> bool {
        self.commands.is_empty() && self.subscriptions.is_empty() && self.labels.is_empty()
    }

    /// The commands started and not yet answered.
    pub(super) fn started_ids(&self) -> impl Iterator<Item = CommandId> + '_ {
        self.started.keys().copied()
    }
}

impl Started {
    /// The work this command does.
    pub(super) fn work(&self) -> Work {
        match self {
            Started::Version(r, _) => Work::Version(*r),
            Started::Identity(r, _) => Work::Identity(*r),
            Started::Managers(_) => Work::Managers,
            Started::Role(o, _) => Work::Role(*o),
            Started::Label(o, _) => Work::Label(*o),
            Started::Members(b, _) => Work::Members(*b),
            Started::Subscribe(o) => Work::Subscribe(*o),
            Started::Unsubscribe(o) => Work::Unsubscribe(*o),
            Started::Listen(e) => Work::Listen(*e),
            Started::Read(o, id, _) => Work::Read(*o, *id),
            Started::Check(o, id, _) => Work::Check(*o, *id),
            Started::Write(o, id, _, _) => Work::Write(*o, *id),
        }
    }
}
