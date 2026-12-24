// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Take: several changes, on several devices, at one time, with no I/O.
//!
//! A person holds changes (nothing is sent while they are held: a held
//! change lives in the program, never staged on a device), then takes
//! them. Making a [`Take`] is that act. The changes are grouped into one
//! [`Operation`] for each device and side, which sends one bulk request
//! with one TAI time for all; see [`connect`](super::connect) for what
//! each goes through and for the three rules kept here too.
//!
//! The result is a [`Report`]: every change with what happened to it,
//! those not done first. It has no single "done": [`Report::all_done`]
//! is true only when every device's own `/active` shows what was asked
//! of it, and its words begin with how many of how many.
//!
//! There is no default lead time for [`When::At`]: it must exceed the
//! slowest device's answer, which is to be measured on the network in
//! use, and the caller gives it. A change that is not out when its time
//! has come is not sent.
//!
//! At most [`DEVICES_AT_ONCE`] devices are being read or sent to at a
//! time, however many there are; one whose request is answered and that
//! waits for the Take's time gives its place to the next. So does one of
//! which nothing is heard for [`SILENT_AFTER`]: it goes on waiting
//! beside, with at most [`BESIDE`] others, and has a place again when
//! its answer comes. So does one that has nothing out and waits only for
//! the time a busy device (`503`) asked: when many of those wake
//! together, more than [`DEVICES_AT_ONCE`] are called, on the same
//! exception as the silent ones. Devices known not to answer may go last
//! ([`Take::silent_last`]). What is kept
//! of a change that is over is its outcome and what an undo needs, and
//! what may be kept of each is less in a large Take ([`KEPT_BYTES`]).
//!
//! A Receiver or Sender is in a Take once: the same one by two links (a
//! device's Connection API at two versions) is refused.
//!
//! Before the first change to a device it asks who answers at its address,
//! and nothing is sent when that is not the Node the registry names. And a
//! change says which Receiver or Sender the person saw ([`Item::on`],
//! [`connect::Target`](super::connect::Target)) and is not sent when that is
//! another by now: what is held now is asked again while changes are still to
//! go out ([`Now`]).
//!
//! **What it was tried with:** this repository's own Nodes, Anyway Route's
//! engine and devices played by a program, honest and hostile ones. Not yet
//! with a device of another maker: try it on yours before a show.

use core::fmt;
use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use super::connect::{
    Call, CallId, Config, Control, IdentifiedBy, Item, Now, Operation, OperationFault, Outcome,
    Reply, Side, When, FILE_EVERY,
};
use super::link::At;
use super::mirror::Failure;
use crate::id::Uuid;

/// One change of a [`Take`].
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// The device's Connection API.
    pub control: Control,
    /// A Sender or a Receiver.
    pub side: Side,
    /// Which, and its patch; with [`Item::held`], what the person was
    /// looking at when they held it.
    pub item: Item,
}

/// The most devices (and sides) in one [`Take`].
pub const MAX_DEVICES: usize = 1_024;

/// The most devices (and sides) that are being read or sent to at a
/// time.
pub const DEVICES_AT_ONCE: usize = 16;

/// How long a device may say nothing before it gives up its place.
pub const SILENT_AFTER: Duration = Duration::from_millis(500);

/// The most silent devices that wait beside those that have a place. They
/// hold nothing but their questions.
pub const BESIDE: usize = 256;

/// What the changes of a Take share of texts from devices: each may keep
/// its part of this of its `/active`, and carry as large a transport
/// file, at most [`Config::resource_bytes`] and [`Config::sdp_bytes`]
/// and never less than 4 KiB (a real one is 1 to 2 KiB).
pub const KEPT_BYTES: usize = 2 << 20;

/// Why a [`Take`] cannot be made. Nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeFault {
    /// More devices than [`MAX_DEVICES`].
    TooManyDevices,
    /// A Receiver or Sender twice in the Take, by whatever links (a
    /// device may list one Connection API at two versions).
    Duplicate(Uuid),
    /// Too many of one device, or a change that names a Sender without
    /// what the person saw of it.
    Operation(OperationFault),
}

impl fmt::Display for TakeFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TakeFault::TooManyDevices => write!(f, "more than {MAX_DEVICES} devices"),
            TakeFault::Duplicate(id) => write!(f, "{id} is in it twice"),
            TakeFault::Operation(fault) => fault.fmt(f),
        }
    }
}

/// What happened to one change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// The Receiver or Sender.
    pub id: Uuid,
    /// Which it is.
    pub side: Side,
    /// Its device's Connection API.
    pub addr: At,
    /// What happened.
    pub outcome: Outcome,
}

/// What happened to every change of a [`Take`], so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Final, and the device does not show what was asked: refused, no
    /// answer, accepted and not done, changed meanwhile. In the order
    /// given.
    pub not_done: Vec<Line>,
    /// Not final yet.
    pub waiting: Vec<Line>,
    /// The device's own `/active` (or `/staged`) shows what was asked.
    pub done: Vec<Line>,
    /// How old the list was that the person decided on, when that is
    /// [`SHOW_AGE_AFTER`](super::connect::SHOW_AGE_AFTER) or more
    /// (`Duration::MAX`: it was never read whole).
    pub list_age: Option<Duration>,
    /// The devices that could not be asked who they are, and were taken
    /// for the right ones because they list the very Receiver or Sender
    /// ([`IdentifiedBy::ListAlone`]).
    pub by_list_alone: Vec<At>,
}

impl Report {
    /// How many changes.
    pub fn len(&self) -> usize {
        self.not_done.len() + self.waiting.len() + self.done.len()
    }

    /// Whether there were none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether every change is shown by its device. `false` while any
    /// waits, and for ever once one was not done.
    pub fn all_done(&self) -> bool {
        self.not_done.is_empty() && self.waiting.is_empty()
    }
}

impl fmt::Display for Report {
    /// For a person: how many of how many, then what was not done with
    /// its reason, then what waits, then what was done.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of {} done", self.done.len(), self.len())?;
        if !self.not_done.is_empty() {
            write!(f, ", {} not done", self.not_done.len())?;
        }
        if !self.waiting.is_empty() {
            write!(f, ", {} waiting", self.waiting.len())?;
        }
        match self.list_age {
            Some(Duration::MAX) => f.write_str("; decided on a list that was never read whole")?,
            Some(age) => write!(f, "; decided on a list {} s old", age.as_secs())?,
            None => {}
        }
        for (title, lines) in [
            ("not done", &self.not_done),
            ("waiting", &self.waiting),
            ("done", &self.done),
        ] {
            for l in lines {
                let side = match l.side {
                    Side::Sender => "sender",
                    Side::Receiver => "receiver",
                };
                write!(f, "\n{title}: {side} {} at {}: {}", l.id, l.addr, l.outcome)?;
            }
        }
        for addr in &self.by_list_alone {
            write!(
                f,
                "\nnote: {addr} has no Node API to say who it is; it lists what was asked for"
            )?;
        }
        Ok(())
    }
}

/// Several changes taken at once: a state machine with no I/O, driven
/// as an [`Operation`] is.
#[derive(Clone, Debug)]
pub struct Take {
    operations: Vec<Operation>,
    /// For each entry, in the order given: its operation and its ID.
    order: Vec<(usize, Uuid)>,
    list_age: Option<Duration>,
    files: Files,
    /// The operations in the order they are begun, and whose turn it is.
    turns: Vec<usize>,
    next: usize,
    /// The calls that are out, and to which address: at most
    /// `per_address` to each, of every kind and of every device together.
    out: BTreeMap<CallId, IpAddr>,
    per_address: usize,
}

/// The call numbers of one operation start at its place times this.
const CALLS_EACH: u64 = 1 << 32;

impl Take {
    /// Takes `entries`, each to take effect by `when` (for
    /// [`When::At`]: one time for all). `list_age`: how old the list
    /// was that the person decided on, as for
    /// [`Operation::decided_on`]; `None` when they decided on no list
    /// (an undo). `is`: what is held now, as for [`Operation::new`].
    pub fn new(
        entries: Vec<Entry>,
        when: When,
        list_age: Option<Duration>,
        config: &Config,
        is: &dyn Now,
    ) -> Result<Take, TakeFault> {
        let mut config = config.clone();
        let part = (KEPT_BYTES / entries.len().max(1)).max(4 << 10);
        config.resource_bytes = config.resource_bytes.min(part);
        config.sdp_bytes = config.sdp_bytes.min(part);
        let mut groups: Vec<(Control, Side, Vec<Item>)> = Vec::new();
        let mut order = Vec::with_capacity(entries.len());
        let mut ids = BTreeSet::new();
        for e in entries {
            if !ids.insert((e.side, e.item.id)) {
                return Err(TakeFault::Duplicate(e.item.id));
            }
            let at = groups
                .iter()
                .position(|(c, s, _)| *c == e.control && *s == e.side);
            let at = match at {
                Some(at) => at,
                None => {
                    if groups.len() >= MAX_DEVICES {
                        return Err(TakeFault::TooManyDevices);
                    }
                    groups.push((e.control, e.side, Vec::new()));
                    groups.len() - 1
                }
            };
            order.push((at, e.item.id));
            groups[at].2.push(e.item);
        }
        let mut operations = Vec::with_capacity(groups.len());
        for (n, (control, side, items)) in groups.into_iter().enumerate() {
            let first = CallId(n as u64 * CALLS_EACH);
            let mut op = Operation::new(control, side, items, when, first, config.clone(), is)
                .map_err(TakeFault::Operation)?;
            if let Some(age) = list_age {
                op = op.decided_on(age);
            }
            operations.push(op);
        }
        let list_age = operations.first().and_then(Operation::list_age_to_show);
        Ok(Take {
            files: Files::default(),
            turns: (0..operations.len()).collect(),
            operations,
            order,
            list_age,
            next: 0,
            out: BTreeMap::new(),
            per_address: config.per_address.max(1),
        })
    }

    /// Compares every change not yet sent with what is so now, as
    /// [`Operation::compare`] does for each device. [`new`](Self::new)
    /// does it once; call it again when the list changes, for a change to
    /// end as soon as that is known. What must hold when a request goes
    /// out is [`poll_compared`](Self::poll_compared)'s.
    pub fn compare(&mut self, is: &dyn Now) {
        for op in &mut self.operations {
            op.compare(is);
        }
    }

    /// Sends nothing more ([`Operation::stop_unsent`]): for a person who
    /// changes their mind. What is out goes on; what is scheduled on its
    /// device already is cancelled with what [`undo`](Self::undo) gives as
    /// pending.
    pub fn stop_unsent(&mut self) {
        for op in &mut self.operations {
            op.stop_unsent();
        }
    }

    /// Whether a request to change is out, and not answered.
    pub fn is_sending(&self) -> bool {
        self.operations.iter().any(Operation::is_sending)
    }

    /// Puts the devices last that are known not to answer (a mirror of
    /// their own Node API that is not live, or an earlier Take): said by
    /// their address, before the first [`poll`](Self::poll).
    pub fn silent_last(mut self, silent: &dyn Fn(IpAddr) -> bool) -> Take {
        let ops = &self.operations;
        self.turns
            .sort_by_key(|n| silent(ops[*n].control().addr.ip()));
        self
    }

    /// The next call to make, if any is due at `now`. Call it until it
    /// gives `None`.
    ///
    /// It compares nothing: for a caller that has called
    /// [`compare`](Self::compare) since the list changed.
    pub fn poll(&mut self, now: Duration) -> Option<Call> {
        self.next_call(now, None)
    }

    /// [`poll`](Self::poll), with a comparison of the changes of one
    /// device right before its request goes out
    /// ([`Operation::poll_compared`]): each is looked up once then, and not
    /// before every call.
    pub fn poll_compared(&mut self, now: Duration, is: &dyn Now) -> Option<Call> {
        self.next_call(now, Some(is))
    }

    fn next_call(&mut self, now: Duration, is: Option<&dyn Now>) -> Option<Call> {
        let n = self.operations.len();
        let full = self.places(now) >= DEVICES_AT_ONCE;
        for step in 0..n {
            let turn = (self.next + step) % n;
            let at = self.turns[turn];
            if full && !self.operations[at].is_busy() {
                continue;
            }
            loop {
                self.hold_off();
                let op = &mut self.operations[at];
                let Some(call) = (match is {
                    Some(is) => op.poll_compared(now, is),
                    None => op.poll(now),
                }) else {
                    break;
                };
                if op.is_file(call.id) {
                    match self.files.read(now, at, &call) {
                        // It goes out.
                        Shared::Out => {}
                        // It is out already, for another device.
                        Shared::Waits(asked) => {
                            op.file_asked(call.id, asked);
                            continue;
                        }
                        // It was read just now.
                        Shared::Read(asked, reply) => {
                            op.file_asked(call.id, asked);
                            op.answer(now, call.id, reply);
                            continue;
                        }
                    }
                }
                self.out.insert(call.id, call.addr.addr.ip());
                self.hold_off();
                // The next poll begins at the device after: no device
                // waits for another's calls.
                self.next = (turn + 1) % n;
                return Some(call);
            }
        }
        self.hold_off();
        None
    }

    /// Tells every device which addresses have all the calls out that
    /// they may have, so that it asks nothing of them.
    fn hold_off(&mut self) {
        let mut each: BTreeMap<IpAddr, usize> = BTreeMap::new();
        for ip in self.out.values() {
            *each.entry(*ip).or_default() += 1;
        }
        let from = |most: usize| -> BTreeSet<IpAddr> {
            each.iter()
                .filter(|(_, n)| **n >= most)
                .map(|(ip, _)| *ip)
                .collect()
        };
        let (reads, requests) = (from(self.per_address), from(self.per_address + 1));
        for op in &mut self.operations {
            op.hold_off(reads.clone(), requests.clone());
        }
    }

    /// How many devices have a place at `now`: those being read or sent
    /// to, but for the silent ones that wait beside.
    fn places(&self, now: Duration) -> usize {
        let busy = self.operations.iter().filter(|o| o.is_busy());
        let (mut all, mut silent) = (0, 0);
        for op in busy {
            all += 1;
            silent += usize::from(op.quiet_since().is_some_and(|at| now >= at + SILENT_AFTER));
            // One that only waits for what a busy device asked is beside
            // too: it has no call out, and the others need the place.
            silent += usize::from(op.resting(now));
        }
        all - silent.min(BESIDE)
    }

    /// An answer to this call has begun (its first byte came, or the
    /// connection stands): its device keeps its place, or has one again.
    /// Optional: without it an answer counts when it is whole.
    pub fn heard(&mut self, now: Duration, id: CallId) {
        let at = usize::try_from(id.0 / CALLS_EACH).unwrap_or(usize::MAX);
        if let Some(op) = self.operations.get_mut(at) {
            op.heard(now, id);
        }
    }

    /// Takes what came of a call.
    pub fn answer(&mut self, now: Duration, id: CallId, reply: Reply) {
        self.out.remove(&id);
        self.hold_off();
        for (at, id) in self.files.answered(id, &reply) {
            if let Some(op) = self.operations.get_mut(at) {
                op.answer(now, id, reply.clone());
            }
        }
        let at = usize::try_from(id.0 / CALLS_EACH).unwrap_or(usize::MAX);
        if let Some(op) = self.operations.get_mut(at) {
            op.answer(now, id, reply);
        }
    }

    /// When to poll next if nothing is answered first.
    pub fn wake_at(&self, now: Duration) -> Option<Duration> {
        let full = self.places(now) >= DEVICES_AT_ONCE;
        let own = self
            .operations
            .iter()
            .filter(|o| !full || o.is_busy())
            .filter_map(|o| o.wake_at(now))
            .min();
        // One that waits for a place gets it when another has said
        // nothing for long enough.
        let waits = |o: &Operation| !o.is_busy() && o.wake_at(now).is_some_and(|at| at <= now);
        let place = (full && self.operations.iter().any(waits))
            .then(|| {
                self.operations
                    .iter()
                    .filter_map(|o| Some(o.quiet_since()? + SILENT_AFTER))
                    .filter(|at| *at > now)
                    .min()
            })
            .flatten();
        own.into_iter().chain(place).min()
    }

    /// Whether every change has a final outcome.
    pub fn is_done(&self) -> bool {
        self.operations.iter().all(Operation::is_done)
    }

    /// The operations, one for each device and side.
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// What happened to every change, so far.
    pub fn report(&self) -> Report {
        let mut report = Report {
            not_done: Vec::new(),
            waiting: Vec::new(),
            done: Vec::new(),
            list_age: self.list_age,
            by_list_alone: self
                .operations
                .iter()
                .filter(|op| op.identified_by() == Some(IdentifiedBy::ListAlone))
                .map(|op| op.control().addr)
                .collect(),
        };
        for (at, id) in &self.order {
            let op = &self.operations[*at];
            let Some(outcome) = op.outcome(*id) else {
                continue;
            };
            let line = Line {
                id: *id,
                side: op.side(),
                addr: op.control().addr,
                outcome: outcome.clone(),
            };
            if outcome.is_shown() {
                report.done.push(line);
            } else if outcome.is_final() {
                report.not_done.push(line);
            } else {
                report.waiting.push(line);
            }
        }
        report
    }

    /// What puts back the changes of this Take, as
    /// [`Operation::undo`] gives it for each device, for when a person
    /// asks. Nothing is put back blind, and nothing that another has
    /// changed since.
    pub fn undo(&self) -> TakeUndo {
        let mut undo = TakeUndo::default();
        for op in &self.operations {
            let entry = |item| Entry {
                control: op.control().clone(),
                side: op.side(),
                item,
            };
            let u = op.undo();
            undo.entries.extend(u.items.into_iter().map(entry));
            undo.pending.extend(u.pending.into_iter().map(entry));
            undo.left.extend(
                u.left
                    .into_iter()
                    .map(|id| (op.control().clone(), op.side(), id)),
            );
            undo.unread.extend(
                u.unread
                    .into_iter()
                    .map(|id| (op.control().clone(), op.side(), id)),
            );
        }
        undo
    }

    /// The change that puts back one of [`TakeUndo::unread`], held to
    /// its `/active` as just read and shown to the person
    /// ([`Operation::undo_as_read`]).
    pub fn undo_as_read(&self, side: Side, id: Uuid, active: &str) -> Option<Entry> {
        self.operations
            .iter()
            .filter(|op| op.side() == side)
            .find_map(|op| {
                op.undo_as_read(id, active).map(|item| Entry {
                    control: op.control().clone(),
                    side,
                    item,
                })
            })
    }
}

/// The Senders' transport files as the devices of one Take read them: a
/// file that many Receivers need is read once for all of them, and at most
/// once in [`FILE_EVERY`].
#[derive(Clone, Debug, Default)]
struct Files(BTreeMap<(At, String), File>);

#[derive(Clone, Debug)]
struct File {
    asked: Duration,
    /// While it is out: its call, and those of the others that wait.
    call: Option<CallId>,
    waiting: Vec<(usize, CallId)>,
    reply: Option<Reply>,
}

enum Shared {
    Out,
    Waits(Duration),
    Read(Duration, Reply),
}

impl Files {
    /// The operation at `at` wants to make this call for a file.
    fn read(&mut self, now: Duration, at: usize, call: &Call) -> Shared {
        self.0
            .retain(|_, f| f.call.is_some() || now < f.asked + FILE_EVERY);
        let key = (call.addr, call.target.clone());
        if let Some(file) = self.0.get_mut(&key) {
            if file.call.is_some() {
                file.waiting.push((at, call.id));
                return Shared::Waits(file.asked);
            }
            if let Some(reply) = &file.reply {
                return Shared::Read(file.asked, reply.clone());
            }
        }
        let file = File {
            asked: now,
            call: Some(call.id),
            waiting: Vec::new(),
            reply: None,
        };
        self.0.insert(key, file);
        Shared::Out
    }

    /// A call was answered: who else waits for it.
    fn answered(&mut self, id: CallId, reply: &Reply) -> Vec<(usize, CallId)> {
        let Some(file) = self.0.values_mut().find(|f| f.call == Some(id)) else {
            return Vec::new();
        };
        file.call = None;
        // A busy device's answer is not what the others are told: they ask
        // again themselves, when it said they may.
        let busy = matches!(reply, Reply::Failed(Failure::Busy(_)))
            || matches!(reply, Reply::Answer { status: 503, .. });
        file.reply = (!busy).then(|| reply.clone());
        core::mem::take(&mut file.waiting)
    }
}

/// How long a device that did not answer is remembered as [`Silent`].
pub const SILENT_FOR: Duration = Duration::from_secs(300);

/// The devices that did not answer in the Takes so far, for as long as
/// whoever makes them keeps this (a page's session): the next Take puts
/// them last. One is forgotten when anything is heard from its address,
/// by whatever ([`heard`](Self::heard)), and after [`SILENT_FOR`].
///
/// ```text
/// let take = Take::new(..)?.silent_last(&|ip| silent.contains(now, ip));
/// ... it runs ...
/// silent.learn(now, &take);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Silent(BTreeMap<IpAddr, Duration>);

impl Silent {
    /// None yet.
    pub fn new() -> Silent {
        Silent::default()
    }

    /// Whether the device there did not answer when it was last asked.
    pub fn contains(&self, now: Duration, ip: IpAddr) -> bool {
        self.0.get(&ip).is_some_and(|at| now < *at + SILENT_FOR)
    }

    /// Something was heard from this address: an answer to anything, a
    /// mirror's read of a Node included.
    pub fn heard(&mut self, ip: IpAddr) {
        self.0.remove(&ip);
    }

    /// Takes in how the devices of a Take did. One that answered anything
    /// is no longer silent; one that was not asked stays as it was. At
    /// most [`MAX_DEVICES`] are kept.
    pub fn learn(&mut self, now: Duration, take: &Take) {
        self.0.retain(|_, at| now < *at + SILENT_FOR);
        for op in &take.operations {
            let ip = op.control().addr.ip();
            match op.device_answers() {
                Some(true) => self.heard(ip),
                Some(false) if self.0.len() < MAX_DEVICES => {
                    self.0.insert(ip, now);
                }
                _ => {}
            }
        }
    }
}

/// What puts back the changes of a [`Take`]: [`Take::undo`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TakeUndo {
    /// To be taken with [`When::Now`]: each is held to what its device
    /// last showed, and is left alone if that has changed since.
    pub entries: Vec<Entry>,
    /// Changed, perhaps, and never read afterwards: read each
    /// ([`read`](super::connect::read)), show it to the person, and
    /// make its entry with [`Take::undo_as_read`].
    pub unread: Vec<(Control, Side, Uuid)>,
    /// Scheduled changes that may still be pending: to be taken with
    /// [`When::Cancel`].
    pub pending: Vec<Entry>,
    /// Last shown as neither what was before nor what was asked:
    /// left as they are.
    pub left: Vec<(Control, Side, Uuid)>,
}
