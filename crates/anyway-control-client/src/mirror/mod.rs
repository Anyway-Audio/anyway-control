// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The live mirror: a local copy of a device's object tree and of the
//! property values someone is watching, kept up to date from the device's
//! notifications, with a feed of what changed. A graphical controller is
//! built on it.
//!
//! Like [`Connection`], it does no networking and has no clock: every
//! event of its connection is offered to [`Mirror::handle`], which starts
//! the work that answer allows. The device is not trusted: what it can make
//! the mirror hold is bounded by [`MirrorLimits`].

mod answer;
mod apply;
mod feed;
mod quiet;
mod recover;
mod state;
mod sync;
mod write;

use crate::role_path::{self, RolePathError};
use crate::{CloseReason, Connection, DeviceVersion, Error, Event, IdentityReader, VersionReader};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::{ClassInfo, PropertyId, PropertyInfo};
use anyway_control_ocp1::Value;
use feed::Feed;
#[cfg(target_has_atomic = "64")]
pub use quiet::QuietBudget;
use recover::Recovery;
use sync::Jobs;
pub use write::Prepared;
use write::Writes;

pub use crate::identity::Identity;

/// Bounds on what a mirror holds and reads.
///
/// Built from [`Default`], fields set one by one: more may come, so it
/// cannot be written as a struct literal outside this crate.
///
/// ```
/// use anyway_control_client::mirror::MirrorLimits;
///
/// let mut limits = MirrorLimits::default();
/// limits.max_objects = 10_000;
/// limits.read_labels = false;
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MirrorLimits {
    /// Objects held, managers included (default 100,000).
    pub max_objects: usize,
    /// How deep blocks nest below the root block, which is depth 0
    /// (default 64).
    pub max_depth: usize,
    /// The largest property value kept, as its getter's or notification's
    /// bytes (default 64 KiB); a larger one is
    /// `ValueState::Unreadable(Error::TooLarge)`.
    pub max_value_bytes: usize,
    /// Bytes held in all for the objects (default 64 MiB): each object's
    /// entry, class ID, role, label (as the heap block it holds) and place
    /// in a member list, and for a watched object its property entries and what the values (with their limits)
    /// stored in them hold in memory: every heap block, each item of a
    /// list, struct, grid or map as a whole `Value`, which is more than
    /// its wire bytes (a list of one-byte items holds tens of times its
    /// wire size). Past it an object is not added, a role or value not
    /// kept (a label too), or a watch not taken, and the mirror is
    /// truncated.
    pub max_total_bytes: usize,
    /// Changes waiting in the feed before it overflows (default 4096), and
    /// writes not yet ended: `set` is `Busy` while this many
    /// `WriteFailed` changes wait to be taken (the feed never drops those),
    /// and for a property without a write not ended when properties with
    /// one plus those failures reach it.
    pub max_changes: usize,
    /// Whether each object's label is read after `Live` (default true).
    /// Off, the mirror never sends a label getter of its own and every
    /// [`ObjectEntry::label`] stays `None`, label notifications
    /// included; a watched object's label property is still read and
    /// followed as one of its properties.
    pub read_labels: bool,
    /// How often each watched value is read again though nothing said it
    /// changed, in ms (default 600,000; 0: never), so that a device that
    /// stops notifying without saying so is not believed for ever. One read
    /// at a time, at least 5 s apart, and only while nothing else waits:
    /// with N values watched a pass takes `recheck_ms` or N x 5 s,
    /// whichever is longer. What cannot change (a role, a serial number) is
    /// not read again. Only a value that differs is announced.
    pub recheck_ms: u64,
    /// While the device is quiet, in ms (default 30,000; 0: as `recheck_ms`
    /// says): its notifications are off (another controller called
    /// DisableNotifications), or it ended a subscription of an object that is
    /// not made again yet. Each value that is `Stale` for that is read again
    /// within this time, one at a time and at least 1 s apart (so with more
    /// than 30 of them, a pass takes longer), those values only; the other
    /// values stay as `recheck_ms` has it. A value read this way is `Stale`
    /// still, and announced when it differs.
    pub quiet_recheck_ms: u64,
    /// A rate shared with the mirrors of other devices of one controller
    /// (default `None`: none): the quiet re-reads
    /// ([`quiet_recheck_ms`](Self::quiet_recheck_ms)) of all mirrors that
    /// hold the same budget together send at most its rate a second, however
    /// many devices are quiet. Without it each mirror sends up to one a
    /// second, so 500 quiet devices are 500 reads a second. All mirrors that
    /// share a budget must be given the same clock.
    ///
    /// Only on targets with 64-bit atomics (`target_has_atomic = "64"`); a
    /// small device with a mirror of one device has no use for it.
    #[cfg(target_has_atomic = "64")]
    pub quiet_budget: Option<alloc::sync::Arc<QuietBudget>>,
}

impl Default for MirrorLimits {
    fn default() -> Self {
        MirrorLimits {
            max_objects: 100_000,
            max_depth: 64,
            max_value_bytes: 64 << 10,
            max_total_bytes: 64 << 20,
            max_changes: 4096,
            read_labels: true,
            recheck_ms: 600_000,
            quiet_recheck_ms: 30_000,
            #[cfg(target_has_atomic = "64")]
            quiet_budget: None,
        }
    }
}

/// Where a mirror is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MirrorState {
    /// Made, not yet started.
    Connecting,
    /// Reading the identity, the managers and the tree.
    Syncing,
    /// The tree is read; changes are followed. The reads of objects
    /// watched before `Live` (asked before or during the sync) are part of
    /// the sync: `Live` comes after their answers.
    Live,
    /// The connection is gone: every `Current` value is now `Stale`,
    /// nothing is `followed`, and writes have failed. [`Mirror::start`]
    /// with a new connection recovers.
    Lost,
}

/// What the mirror knows of a property's value.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ValueState {
    /// Not read: the read has not been answered.
    NotRead,
    /// The value the device last gave.
    Current(Value),
    /// A value that may no longer be the device's: the connection was
    /// lost, notifications are off ([`Mirror::notifications_on`]), or the
    /// device ended the object's subscription with an exception.
    Stale(Value),
    /// The read failed this way. It is not retried by itself; a
    /// [`Mirror::watch`] of the watched object reads again those that
    /// failed by `Timeout` or `Closed`.
    Unreadable(Error),
}

/// One property of a watched object.
#[derive(Clone, Debug)]
pub struct PropertyEntry {
    pub info: &'static PropertyInfo,
    pub state: ValueState,
    pub min: Option<Value>,
    pub max: Option<Value>,
    /// The bytes counted for the value and its limits.
    bytes: usize,
}

/// One mirrored object.
#[derive(Clone, Debug)]
pub struct ObjectEntry {
    pub ono: u32,
    /// The class ID the device gave.
    pub class_id: Vec<u16>,
    /// The class of `class_id`, or its nearest ancestor the model knows.
    pub class: &'static ClassInfo,
    /// True when `class` has exactly `class_id`.
    pub exact_class: bool,
    /// The object's role; `None` while unread or when `GetRole` was
    /// refused, which an empty role is not.
    pub role: Option<String>,
    /// The object's label (see [`crate::generic::label_property`]). A
    /// label never fails and never delays the tree: it is read once
    /// `Live`, after all other work, and each one read arrives as
    /// `Change::Object`; after a label read times out, no more are asked
    /// on that connection (what was known is kept). Kept up to date by the
    /// label's `PropertyChanged` while the object is `followed` (watched,
    /// or a block). `None` while unread, when the device refused it,
    /// past `max_value_bytes` or the byte budget, or for a class without
    /// a label (the managers), which an empty label is not. Never part of
    /// a role path.
    pub label: Option<String>,
    /// The block holding it; `None` for the root block and the managers.
    pub owner: Option<u32>,
    /// The members, in the device's order: `Some` for blocks.
    pub members: Option<Vec<u32>>,
    /// True when `members` came from a successful read of the block's
    /// member list on the mirror's current connection. False for a block
    /// not yet read, one whose last read failed (refused, timed out twice,
    /// or not decoding: `members` is then what was read before, or empty,
    /// and the mirror is truncated), every block while `Lost`, and every
    /// object that is not a block.
    pub members_read: bool,
    /// Whether its values are read (see `followed` for whether they are
    /// kept up to date).
    pub watched: bool,
    /// True only while a subscription the device has confirmed delivers
    /// this object's changes: for a block its member changes, for a watched
    /// object its property changes. False when the device refused the
    /// subscribe (the values of a watched object were then read once and
    /// do not update; [`Mirror::watch`] tries again) or the connection's
    /// subscription limit left none.
    pub followed: bool,
    /// While watched, every property of its class and ancestors, ancestors
    /// first; empty while not watched (`class` lists what could be
    /// watched). Built when the object is watched, dropped when it is
    /// unwatched.
    pub properties: Vec<PropertyEntry>,
}

impl ObjectEntry {
    /// The property with ID `id`; `None` while the object is not watched.
    pub fn property(&self, id: PropertyId) -> Option<&PropertyEntry> {
        self.properties.iter().find(|p| p.info.id == id)
    }
}

/// One change, from [`Mirror::poll_change`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Change {
    /// The mirror's state changed. `Lost` says every `Current` value is
    /// now `Stale` and nothing is followed (no change is given per object
    /// or property for it); `Live` after a recovery says every watched
    /// value is `Current` again.
    State(MirrorState),
    /// The identity has been read; after a recovery, only when it differs.
    Identity,
    /// Added after the mirror went live, or found by a recovery (objects
    /// found during the first sync are not announced one by one: read them
    /// once `Live` comes).
    ObjectAdded(u32),
    /// Removed after the mirror went live, or gone when a recovery looked
    /// (an object whose class ID changed is removed and added).
    ObjectRemoved(u32),
    /// Something about the entry itself changed: whether it is
    /// `followed` or `watched` (a watch the subscription limit or the
    /// byte budget turned back), whether its `members` were read, its owner (it moved between
    /// blocks), its label (read after `Live`, by a notification or a
    /// watched read), or, in a recovery, its role. Given once
    /// `Live` (a device's refusal of a subscribe, a watch turned back and a failed members
    /// read always, even when nothing shown changed); none during a sync:
    /// read `objects()` when the first `Live` comes, and a recovery gives,
    /// before its `Live`, one for each object whose `followed` or
    /// `members_read` ended different from before the loss (for an object
    /// it found, `followed` different from false) or whose role or owner
    /// changed. A move
    /// is seen this way when the block it moves to lists it first; in the
    /// other order the reader sees `ObjectRemoved` then `ObjectAdded`.
    /// Read the entry from the mirror: a change for an object whose change
    /// waits unread is not queued again, and these changes wait apart from
    /// `max_changes` (up to `max_objects` of them), so a burst of them
    /// never overflows the feed by itself.
    Object(u32),
    /// A watched property's value or limits changed, or its read ended.
    /// Read the value from the mirror: a change already waiting is not
    /// queued again. During a recovery only for a value or limits that
    /// differ from the stale ones, or that became unreadable or readable
    /// again.
    Property { ono: u32, id: PropertyId },
    /// A write ended without the device taking it: refused (the device's
    /// status), its object removed (`UnknownObject`), not sent because
    /// the connection's output was full (`OutputFull`) or its PDU alone
    /// was past `Limits::max_output_bytes` (`PduTooLarge`), refused at
    /// hand-over by a mirror task that could no longer take it
    /// (`NotLive`, `Busy`), or the connection lost (`Closed`) or the mirror
    /// task ended (`TaskEnded`). The copy is as
    /// the device last reported. After a loss or an end, a write that was
    /// already on the connection may have been applied: its outcome is
    /// unknown, and the device's value shows once a connection reads it.
    /// Never dropped, even when the feed overflows.
    WriteFailed {
        ono: u32,
        id: PropertyId,
        error: Error,
    },
    /// The device sent an exception notification (Notification2 with the
    /// exception flag) of PropertyChanged for this object: its data is
    /// exception data, not a change, so no value, limit or label held
    /// changes (the property it concerns cannot be known). Given once
    /// while one for the object waits unread, in any state but `Lost`.
    /// It ends the object's subscription (AES70-3-2024 6.2.4.7): an object
    /// that was `followed` no longer is, and its values are `Stale` (a
    /// `Property` change each), until the mirror has subscribed again, which
    /// it tries after 1 s, then after waits doubling to 60 s, unless the
    /// device says not to try (a [`Mirror::watch`] still does).
    Exception(u32),
    /// The device's notifications went off for every controller (its
    /// `NotificationsDisabled`) or came back (its `SynchronizeState`): `on`
    /// only after an "off" on the same connection.
    /// Off: every `Current` value is now `Stale`, with no change per
    /// property, as for `State(Lost)`. On: every value is `Current` again
    /// but those of the objects the device listed as changed, which are
    /// read again, each giving `Property`. See
    /// [`Mirror::notifications_on`].
    Notifications { on: bool },
    /// The feed passed `MirrorLimits::max_changes` and lost changes:
    /// re-read every object shown.
    Overflow,
    /// The device has more than the limits let the mirror hold, or a list
    /// could not be read (the managers, or a block's members): some of it is
    /// missing. Given once; a recovery works `truncated` out afresh and
    /// gives it again only if it was not given before the loss.
    Truncated,
    /// The task running the mirror (`anyway_control_net::controller::MirrorHandle`
    /// or another adapter's, through [`Mirror::task_ended`]) has ended: the
    /// last change, given once, after the writes it held have failed.
    /// Nothing more comes; stop reading. A [`Mirror`] driven by hand never
    /// gives it.
    Ended,
    /// Object `ono` is, or is no longer, under another controller's
    /// `LockNoReadWrite`, its own or the device manager's (AES70-1-2024
    /// clause 26 rules 5 and 10): the device sends this controller none of
    /// its values and refuses its reads, so what the mirror holds of it is
    /// `Stale` (a value never read is `Unreadable(Status(Locked))`) until
    /// the lock ends, when every value is read again. See
    /// [`Mirror::locked_by_another`].
    Locked { ono: u32, locked: bool },
}

/// A local copy of one device, kept up to date through one connection.
///
/// # Driving the mirror from your own task
///
/// An adapter that runs the mirror in a task of its own, with handles in
/// other tasks (as `anyway_control_net::controller::MirrorHandle` does), drives it so:
///
/// 1. [`Mirror::start`] on each new connection; then every event of the
///    connection to [`Mirror::handle`], and [`Mirror::turn`] whenever
///    the connection has room again and when [`Mirror::next_timeout`] is
///    due. Every call that takes a connection
///    does nothing (or is `Err(NotLive)`) unless it is the connection the
///    mirror was last started on.
/// 2. A write taken by a handle: [`Mirror::check_write`] at once (the
///    handle gets its error), the [`Prepared`] it gives queued, then
///    [`Mirror::set_prepared`] in the task; one the task cannot spend,
///    [`Mirror::write_refused`].
/// 3. Wake the readers when [`Mirror::changes_queued`] has moved;
///    [`Mirror::has_changes`] tells whether some wait.
/// 4. A connection lost with another to come: [`Mirror::connection_lost_with`].
///    At the task's end, on every path: [`Mirror::connection_ended`],
///    then `write_refused` for each write still queued, then
///    [`Mirror::task_ended`] (once; a second call adds nothing).
///
/// None of these panics in any state; a call in the wrong state is a
/// no-op or an error, as each says.
pub struct Mirror {
    limits: MirrorLimits,
    state: MirrorState,
    identity: IdentityReader,
    /// The version reads of this connection's sync.
    version: VersionReader,
    /// The device's version as last read whole.
    device_version: Option<DeviceVersion>,
    objects: BTreeMap<u32, ObjectEntry>,
    managers: Vec<u32>,
    feed: Feed,
    truncated: bool,
    /// Bytes counted against `MirrorLimits::max_total_bytes`.
    total_bytes: usize,
    /// Work to start and commands started.
    jobs: Jobs,
    /// Objects asked to be watched before they are known.
    want_watch: BTreeSet<u32>,
    watch_all: bool,
    /// Objects the mirror holds a subscription to (event 1.1) for.
    subscribed: BTreeSet<u32>,
    /// Blocks whose last members read failed while `Live`: the next read
    /// that works is announced.
    members_failed: BTreeSet<u32>,
    /// The mirror's commands still on the connection when it closed: their
    /// answers are the mirror's, and do nothing, until `Event::Closed` or
    /// the next `start`.
    orphans: BTreeSet<crate::CommandId>,
    /// Writes not yet ended.
    writes: Writes,
    /// From a loss until a recovery is `Live`.
    recovery: Option<Recovery>,
    /// The identity last given with `Change::Identity`.
    told_identity: Option<Identity>,
    /// The ID of the connection the mirror was last started on.
    conn: Option<u32>,
    /// Whether the notifications come, and the timed work about it.
    quiet: quiet::Quiet,
    /// A slow re-read's answer is being stored.
    checking_quietly: bool,
    /// Moves when an object is added or removed, a role changes or a
    /// block's member list changes; see [`Mirror::tree_generation`].
    tree_generation: u64,
}

impl Mirror {
    /// A mirror holding nothing, in state `Connecting`.
    pub fn new(limits: MirrorLimits) -> Mirror {
        Mirror {
            feed: Feed::new(limits.max_changes, limits.max_objects),
            limits,
            state: MirrorState::Connecting,
            identity: IdentityReader::default(),
            version: VersionReader::default(),
            device_version: None,
            objects: BTreeMap::new(),
            managers: Vec::new(),
            truncated: false,
            total_bytes: 0,
            jobs: Jobs::default(),
            want_watch: BTreeSet::new(),
            watch_all: false,
            subscribed: BTreeSet::new(),
            members_failed: BTreeSet::new(),
            orphans: BTreeSet::new(),
            writes: Writes::default(),
            recovery: None,
            told_identity: None,
            conn: None,
            quiet: quiet::Quiet::default(),
            checking_quietly: false,
            tree_generation: 0,
        }
    }

    /// Begins a sync on `conn`, a fresh connection: the device's version
    /// (see [`Mirror::device_version`]), then the identity, the managers
    /// and the tree from the root block.
    ///
    /// On a `Lost` mirror it begins a recovery on `conn`, a new
    /// connection (give the mirror only its events from then on): the tree
    /// is walked again, objects no longer there are removed and new ones
    /// added (an object whose class ID changed is both), entries of the
    /// others kept; blocks are subscribed again and every watched object
    /// (all, after `watch_all`) watched again. The reader is told only what
    /// differs (see [`Change`]); `truncated` is worked out afresh. A loss
    /// during the recovery leaves the mirror `Lost`, to be started again.
    ///
    /// No effect on a mirror syncing or `Live`.
    pub fn start(&mut self, conn: &mut Connection, now: u64) {
        if matches!(self.state, MirrorState::Connecting | MirrorState::Lost) {
            self.conn = Some(conn.id());
        }
        match self.state {
            MirrorState::Connecting => {
                self.set_state(MirrorState::Syncing);
                self.begin_sync();
            }
            MirrorState::Lost => {
                self.set_state(MirrorState::Syncing);
                self.begin_recovery();
            }
            MirrorState::Syncing | MirrorState::Live => return,
        }
        self.pump(conn, now);
    }

    /// Every event of the mirror's connection is offered here, with `conn`
    /// the connection that produced it. True when it was the answer to one
    /// of the mirror's own commands (the caller need not route it further);
    /// notifications are always left for other users too. An event of any
    /// other connection (an old one, after `start` on a new one) does
    /// nothing and is not the mirror's.
    pub fn handle(&mut self, conn: &mut Connection, event: &Event, now: u64) -> bool {
        if !self.is_on(conn) {
            return false;
        }
        self.advance(now);
        let mine = match event {
            Event::Answer { id, result } => self.answer(*id, result),
            Event::Notification(n) => {
                self.notification(n);
                false
            }
            Event::Closed(reason) => {
                self.lost(Error::Closed(reason.clone()));
                self.orphans.clear();
                false
            }
        };
        self.pump(conn, now);
        mine
    }

    /// Reads every property of object `ono` that has a getter and follows
    /// its changes; for an object not yet known, once it is. For an object
    /// watched but not `followed` (the device refused its subscribe), the
    /// subscribe is tried again, and the values read again once it is
    /// answered; for a watched object otherwise, the properties left
    /// `Unreadable` by a `Timeout` or `Closed` are read again.
    ///
    /// `watch`, `unwatch` and `watch_all` do no work on a connection
    /// while the mirror is not started, while it is `Lost`, or when `conn`
    /// is not the connection it was started on: they record what is wanted,
    /// and the next sync or recovery, or the next call with its connection,
    /// carries it out.
    pub fn watch(&mut self, conn: &mut Connection, ono: u32, now: u64) {
        if self.objects.contains_key(&ono) {
            self.watch_known(ono);
        } else if self.want_watch.len() < self.limits.max_objects {
            self.want_watch.insert(ono);
        }
        self.pump(conn, now);
    }

    /// Stops following object `ono` and forgets its values (`NotRead`); a
    /// block keeps its subscription, which follows its members.
    pub fn unwatch(&mut self, conn: &mut Connection, ono: u32, now: u64) {
        self.want_watch.remove(&ono);
        self.unwatch_known(ono);
        self.pump(conn, now);
    }

    /// Watches every object, those added later included.
    pub fn watch_all(&mut self, conn: &mut Connection, now: u64) {
        self.watch_all = true;
        let known: Vec<u32> = self.objects.keys().copied().collect();
        for ono in known {
            self.watch_known(ono);
        }
        self.pump(conn, now);
    }

    /// The connection is gone, as the caller has seen: the mirror becomes
    /// `Lost` as when the connection closes by itself (an answer of
    /// `Error::Closed` or `Event::Closed`): every `Current` value becomes
    /// `Stale`, nothing is followed, and every write in flight or waiting
    /// ends with `WriteFailed` carrying `Error::Closed(CloseReason::Transport)`
    /// (the connection's own reason when it closed by itself). Called again,
    /// or on a mirror never started, it does nothing.
    pub fn connection_lost(&mut self) {
        self.connection_lost_with(CloseReason::Transport);
    }

    /// As [`Mirror::connection_lost`], the writes failing with
    /// `Error::Closed(reason)`.
    pub fn connection_lost_with(&mut self, reason: CloseReason) {
        self.lost(Error::Closed(reason));
    }

    pub fn state(&self) -> MirrorState {
        self.state
    }

    /// The identity, as far as it has been read; during a recovery, the
    /// one read before until the re-read is complete.
    pub fn identity(&self) -> &Identity {
        self.told_identity
            .as_ref()
            .unwrap_or_else(|| self.identity.identity())
    }

    /// What the device says its version is: `None` until the first sync
    /// has read it (each part the device did not give is `None` inside);
    /// during a recovery, the one read before until the re-read is
    /// complete. The mirror reads it before anything else on each
    /// connection and acts at that version: it tells the connection
    /// ([`Connection::assume_version`]) and reads the identity as that
    /// version has it.
    pub fn device_version(&self) -> Option<DeviceVersion> {
        self.device_version
    }

    /// Whether `conn` is the connection the mirror was last started on.
    fn is_on(&self, conn: &Connection) -> bool {
        self.conn == Some(conn.id())
    }

    /// The root block (object 100).
    pub fn root(&self) -> Option<&ObjectEntry> {
        self.objects.get(&anyway_control_model::ROOT_BLOCK_ONO)
    }

    pub fn object(&self, ono: u32) -> Option<&ObjectEntry> {
        self.objects.get(&ono)
    }

    /// Every object held, in ascending object number.
    pub fn objects(&self) -> impl Iterator<Item = &ObjectEntry> {
        self.objects.values()
    }

    /// The managers' object numbers, as the device manager listed them.
    pub fn managers(&self) -> &[u32] {
        &self.managers
    }

    /// The object at `role_path`: roles from the root block down, joined by
    /// `/` (`"Ch 1/Gain"`), the root's own role left out, matched by the
    /// rule of [`crate::role_path`]: per segment exactly, else in any case
    /// when only one member matches so; two candidates at any step is
    /// [`RolePathError::Ambiguous`] with their object numbers. An empty
    /// segment matches an empty role; an object whose role is not known is
    /// never matched. Before the root block is read, `NotFound`.
    pub fn find(&self, role_path: &str) -> Result<u32, RolePathError> {
        let root = self.root().ok_or(RolePathError::NotFound)?.ono;
        role_path::resolve(
            root,
            role_path,
            |ono| {
                self.objects
                    .get(&ono)
                    .and_then(|o| o.members.as_deref())
                    .unwrap_or_default()
                    .iter()
                    .copied()
            },
            |ono| ono,
            |ono| self.objects.get(&ono).and_then(|o| o.role.as_deref()),
        )
    }

    /// The role path (roles from the root block down, joined by `/`) of
    /// every object that [`Mirror::find`] gives that path back as, by
    /// object number; built in one pass over the tree ([`role_path::index`]),
    /// so build it once and look objects up in it. Left out, to be named by
    /// number: the root block, the managers, an object with a role on the
    /// way not known, a same-role sibling and everything under one, and an
    /// object whose role, or an owner's, holds `/`. It describes the tree
    /// as it is now: keep it with the [`Mirror::tree_generation`] it was
    /// built at, and build it again only when that has moved. A
    /// `Change::Object` alone says too little: most are labels, which take
    /// no part in a path, and rebuilding on each would cost the size of the
    /// tree per label.
    pub fn role_paths(&self) -> BTreeMap<u32, String> {
        let Some(root) = self.root() else {
            return BTreeMap::new();
        };
        role_path::index(
            root.ono,
            |ono| {
                self.objects
                    .get(&ono)
                    .and_then(|o| o.members.as_deref())
                    .unwrap_or_default()
                    .iter()
                    .copied()
            },
            |ono| ono,
            |ono| self.objects.get(&ono).and_then(|o| o.role.as_deref()),
        )
    }

    /// A number that moves whenever something a role path depends on
    /// does: an object added or removed, a role changed, or a block's member
    /// list changed (an object moved to another block included). It never
    /// moves for a label or a value, nor for a member list read again the
    /// same. Compare it with the one a [`Mirror::role_paths`] index was
    /// built at to know whether that index is still right. Only its
    /// changes mean anything (it wraps).
    pub fn tree_generation(&self) -> u64 {
        self.tree_generation
    }

    /// Records that the tree (an object, a role, a member list) changed.
    fn tree_changed(&mut self) {
        self.tree_generation = self.tree_generation.wrapping_add(1);
    }

    /// The next change, oldest first.
    pub fn poll_change(&mut self) -> Option<Change> {
        self.feed.pop()
    }

    /// True once the device has had more than the limits let the mirror
    /// hold.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    fn set_state(&mut self, state: MirrorState) {
        self.state = state;
        self.feed.push(Change::State(state));
    }

    /// Marks the mirror truncated; `Truncated` the first time, and in a
    /// recovery only if not given before the loss.
    fn truncate(&mut self) {
        if !self.truncated {
            self.truncated = true;
            let told = match &mut self.recovery {
                Some(r) => core::mem::replace(&mut r.truncated, true),
                None => false,
            };
            if !told {
                self.feed.push(Change::Truncated);
            }
        }
    }
}
