//! The mirror's work: a queue of commands to start, the commands started,
//! and what their answers and the device's notifications do.

use super::{Change, Mirror, MirrorState, ValueState};
use crate::generated::calls::oca_device_manager as dm;
use crate::generic::{self, Member, Reading};
use crate::{
    Answer, CommandId, Connection, Error, IdentityAnswer, IdentityRead, Notification, Token,
};
use aes70_model::object_numbers::DEVICE_MANAGER;
use aes70_model::{
    oca_block, oca_root, OcaManagerDescriptor, OcaPropertyChangeType, OcaStatus, PropertyId,
    OCA_BLOCK, ROOT_BLOCK_ONO,
};
use aes70_ocp1::PropertyChangedRaw;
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
    Unsubscribe,
    Read(u32, PropertyId, Token<Reading>),
}

/// The work queue and the started commands. The queue holds at most a
/// few jobs per object and property held (re-reads of a block's members
/// or of a property are queued once).
#[derive(Default)]
pub(super) struct Jobs {
    queue: VecDeque<Job>,
    started: BTreeMap<CommandId, (Started, bool)>,
    /// Sync jobs queued or started.
    sync_left: usize,
    /// Members re-reads queued, not yet started.
    members_queued: BTreeSet<u32>,
    /// Property re-reads queued, not yet started.
    reads_queued: BTreeSet<(u32, PropertyId)>,
    fallback_queued: bool,
}

/// The property of a block whose getter is `GetActionObjects` (3.5).
fn is_members_property(id: PropertyId) -> bool {
    OCA_BLOCK.properties.iter().any(|p| {
        p.id == id
            && p.getter
                .is_some_and(|g| g.method == oca_block::GET_ACTION_OBJECTS)
    })
}

impl Mirror {
    /// Queues `work`, part of the sync while syncing.
    pub(super) fn push(&mut self, work: Work) {
        let sync = self.state == MirrorState::Syncing;
        match work {
            Work::Members(b) if !self.jobs.members_queued.insert(b) => return,
            Work::Read(o, id) if !self.jobs.reads_queued.insert((o, id)) => return,
            _ => {}
        }
        if sync {
            self.jobs.sync_left += 1;
        }
        self.jobs.queue.push_back(Job { work, sync });
    }

    /// The sync's first work: identity, managers, and the root block.
    pub(super) fn begin_sync(&mut self) {
        for r in IdentityRead::FIRST {
            self.push(Work::Identity(r));
        }
        self.push(Work::Managers);
        self.adopt(ROOT_BLOCK_ONO, OCA_BLOCK.class_id.into(), None, None);
    }

    /// A sync job has ended.
    fn done(&mut self, sync: bool) {
        if sync {
            self.jobs.sync_left -= 1;
        }
    }

    /// Starts queued work while there is room, then goes `Live` when the
    /// sync is done. Work the connection refuses as `Busy` stays first in
    /// the queue for the next call.
    pub(super) fn pump(&mut self, conn: &mut Connection, now: u64) {
        while self.state != MirrorState::Lost && self.jobs.started.len() < MAX_STARTED {
            let Some(job) = self.jobs.queue.pop_front() else {
                break;
            };
            match job.work {
                Work::Members(b) => {
                    self.jobs.members_queued.remove(&b);
                }
                Work::Read(o, id) => {
                    self.jobs.reads_queued.remove(&(o, id));
                }
                _ => {}
            }
            match self.begin(conn, job.work, now) {
                Ok(Some((id, started))) => {
                    self.jobs.started.insert(id, (started, job.sync));
                }
                Ok(None) => self.done(job.sync),
                Err(Error::Busy) => {
                    // Put back as it was, the dedup marks with it.
                    match job.work {
                        Work::Members(b) => {
                            self.jobs.members_queued.insert(b);
                        }
                        Work::Read(o, id) => {
                            self.jobs.reads_queued.insert((o, id));
                        }
                        _ => {}
                    }
                    self.jobs.queue.push_front(job);
                    break;
                }
                Err(Error::Closed(_)) => {
                    self.lost();
                    return;
                }
                Err(e) => {
                    self.failed(job.work, e);
                    self.done(job.sync);
                }
            }
        }
        if self.state == MirrorState::Syncing && self.jobs.sync_left == 0 {
            self.set_state(MirrorState::Live);
        }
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
                Started::Unsubscribe,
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
            Work::Role(_) | Work::Members(_) => return Ok(None),
        }))
    }

    /// `work` could not be sent, for `e` (its parameters did not encode).
    fn failed(&mut self, work: Work, e: Error) {
        match work {
            Work::Identity(r) => self.take_identity(r, Err(e)),
            Work::Read(o, id) => self.store(o, id, ValueState::Unreadable(e), None, None),
            Work::Subscribe(o) => {
                self.subscribed.remove(&o);
            }
            _ => {}
        }
    }

    /// The answer to command `id`; false when it is not the mirror's.
    pub(super) fn answer(&mut self, id: CommandId, result: &Result<Answer, Error>) -> bool {
        let Some((started, sync)) = self.jobs.started.remove(&id) else {
            return false;
        };
        // On close every command ends so; `Event::Closed` follows.
        if !matches!(result, Err(Error::Closed(_))) {
            self.answered(started, result);
        }
        self.done(sync);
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
            Started::Subscribe(o) => {
                if result.is_err() {
                    self.subscribed.remove(&o);
                }
            }
            Started::Unsubscribe => {}
            Started::Read(o, _, _) if gone => self.remove_object(o),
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

    fn take_identity(&mut self, r: IdentityRead, result: Result<IdentityAnswer, Error>) {
        self.identity.take(r, result);
        if self.identity.needs_fallback() && !self.jobs.fallback_queued {
            self.jobs.fallback_queued = true;
            self.push(Work::Identity(IdentityRead::ModelDescription));
        } else if self.identity.is_done() {
            self.feed.push(Change::Identity);
        }
    }

    fn take_managers(&mut self, list: Vec<OcaManagerDescriptor>) {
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

    /// Block `b`'s member list as the device gave it. An object the mirror
    /// holds under another owner (or that is `b` itself) is skipped; one
    /// held no longer listed is removed.
    fn take_members(&mut self, b: u32, list: Vec<Member>) {
        let Some(old) = self.objects.get(&b).and_then(|e| e.members.clone()) else {
            return;
        };
        let mut new = Vec::new();
        let mut seen = BTreeSet::new();
        for m in list {
            if !seen.insert(m.ono) {
                continue;
            }
            match self.objects.get(&m.ono) {
                Some(o) if o.owner == Some(b) => new.push(m.ono),
                Some(_) => {}
                None => {
                    if self.adopt(m.ono, m.class_id, Some(b), None) {
                        new.push(m.ono);
                    }
                }
            }
        }
        for o in old {
            if !seen.contains(&o) {
                self.remove_object(o);
            }
        }
        if let Some(e) = self.objects.get_mut(&b) {
            e.members = Some(new);
        }
    }

    /// A notification; only property changes of objects held do anything.
    pub(super) fn notification(&mut self, n: &Notification) {
        if n.event != oca_root::EVENT_PROPERTY_CHANGED || self.state == MirrorState::Lost {
            return;
        }
        let Some(entry) = self.objects.get(&n.emitter) else {
            return;
        };
        let Ok(raw) = PropertyChangedRaw::parse(&n.data) else {
            return;
        };
        let ono = n.emitter;
        let watched = entry.watched;
        if entry.members.is_some() && is_members_property(raw.property) {
            self.push(Work::Members(ono));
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
            Err(Error::TooLarge)
        } else {
            raw.value_with(&info.ty).map_err(Error::Decode)
        };
        let change = raw.change_type;
        match value {
            Ok(v) if change == OcaPropertyChangeType::CurrentChanged as u8 => {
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
