//! The live mirror: a local copy of a device's object tree and of the
//! property values someone is watching, kept up to date from the device's
//! notifications, with a feed of what changed. A graphical controller is
//! built on it.
//!
//! Like [`Connection`], it does no networking and has no clock: every
//! event of its connection is offered to [`Mirror::handle`], which starts
//! the work that answer allows. The device is not trusted: what it can make
//! the mirror hold is bounded by [`MirrorLimits`].

mod apply;
mod feed;
mod state;
mod sync;

use crate::{Connection, Error, Event, IdentityReader};
use aes70_model::{ClassInfo, PropertyId, PropertyInfo};
use aes70_ocp1::Value;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use feed::Feed;
use sync::Jobs;

pub use crate::identity::Identity;

/// Bounds on what a mirror holds.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// Bytes held in all by stored values (with their limits), roles and
    /// class IDs (default 64 MiB).
    pub max_total_bytes: usize,
    /// Changes waiting in the feed before it overflows (default 4096).
    pub max_changes: usize,
}

impl Default for MirrorLimits {
    fn default() -> Self {
        MirrorLimits {
            max_objects: 100_000,
            max_depth: 64,
            max_value_bytes: 64 << 10,
            max_total_bytes: 64 << 20,
            max_changes: 4096,
        }
    }
}

/// Where a mirror is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorState {
    /// Made, not yet started.
    Connecting,
    /// Reading the identity, the managers and the tree.
    Syncing,
    /// The tree is read; changes are followed. The reads of objects
    /// watched before `Live` (asked before or during the sync) are part of
    /// the sync: `Live` comes after their answers.
    Live,
    /// The connection closed.
    Lost,
}

/// What the mirror knows of a property's value.
#[derive(Clone, Debug, PartialEq)]
pub enum ValueState {
    /// Not read: the object is not watched, or the read has not been
    /// answered.
    NotRead,
    /// The value the device last gave.
    Current(Value),
    /// A value that may no longer be the device's.
    Stale(Value),
    /// The read failed this way; it is not retried.
    Unreadable(Error),
}

/// One property of a mirrored object.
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
    /// The block holding it; `None` for the root block and the managers.
    pub owner: Option<u32>,
    /// The members, in the device's order: `Some` for blocks.
    pub members: Option<Vec<u32>>,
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
    /// Every property of its class and ancestors, ancestors first.
    pub properties: Vec<PropertyEntry>,
}

impl ObjectEntry {
    /// The property with ID `id`.
    pub fn property(&self, id: PropertyId) -> Option<&PropertyEntry> {
        self.properties.iter().find(|p| p.info.id == id)
    }
}

/// One change, from [`Mirror::poll_change`].
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    State(MirrorState),
    /// The identity has been read.
    Identity,
    /// Added after the mirror went live (objects found during the sync
    /// are not announced one by one: read them once `Live` comes).
    ObjectAdded(u32),
    /// Removed after the mirror went live.
    ObjectRemoved(u32),
    /// Something about the entry itself changed: whether it is
    /// `followed`, or its owner (it moved between blocks). Given once
    /// `Live`, except a device's refusal of a subscribe, which is always
    /// given. A move is seen this way when the block it moves to lists it
    /// first; in the other order the reader sees `ObjectRemoved` then
    /// `ObjectAdded`.
    Object(u32),
    /// A watched property's value or limits changed, or its read ended.
    /// Read the value from the mirror: a change already waiting is not
    /// queued again.
    Property {
        ono: u32,
        id: PropertyId,
    },
    /// A write failed (not produced yet).
    WriteFailed {
        ono: u32,
        id: PropertyId,
        error: Error,
    },
    /// The feed passed `MirrorLimits::max_changes` and lost changes:
    /// re-read every object shown.
    Overflow,
    /// The device has more than the limits let the mirror hold; some of it
    /// is missing. Given once.
    Truncated,
}

/// A local copy of one device, kept up to date through one connection.
pub struct Mirror {
    limits: MirrorLimits,
    state: MirrorState,
    identity: IdentityReader,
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
    /// The mirror's commands still on the connection when it closed: their
    /// answers are the mirror's, and do nothing, until `Event::Closed`.
    orphans: BTreeSet<crate::CommandId>,
}

impl Mirror {
    /// A mirror holding nothing, in state `Connecting`.
    pub fn new(limits: MirrorLimits) -> Mirror {
        Mirror {
            feed: Feed::new(limits.max_changes),
            limits,
            state: MirrorState::Connecting,
            identity: IdentityReader::default(),
            objects: BTreeMap::new(),
            managers: Vec::new(),
            truncated: false,
            total_bytes: 0,
            jobs: Jobs::default(),
            want_watch: BTreeSet::new(),
            watch_all: false,
            subscribed: BTreeSet::new(),
            orphans: BTreeSet::new(),
        }
    }

    /// Begins a sync on `conn`, a fresh connection: the identity, the
    /// managers, then the tree from the root block. No effect unless the
    /// mirror is `Connecting`.
    pub fn start(&mut self, conn: &mut Connection, now: u64) {
        if self.state != MirrorState::Connecting {
            return;
        }
        self.set_state(MirrorState::Syncing);
        self.begin_sync();
        self.pump(conn, now);
    }

    /// Every event of that connection is offered here. True when it was the
    /// answer to one of the mirror's own commands (the caller need not route
    /// it further); notifications are always left for other users too.
    pub fn handle(&mut self, conn: &mut Connection, event: &Event, now: u64) -> bool {
        let mine = match event {
            Event::Answer { id, result } => self.answer(*id, result),
            Event::Notification(n) => {
                self.notification(n);
                false
            }
            Event::Closed(_) => {
                self.lost();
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
    /// answered.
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

    pub fn state(&self) -> MirrorState {
        self.state
    }

    /// The identity, as far as it has been read.
    pub fn identity(&self) -> &Identity {
        self.identity.identity()
    }

    /// The root block (object 100).
    pub fn root(&self) -> Option<&ObjectEntry> {
        self.objects.get(&aes70_model::ROOT_BLOCK_ONO)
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
    /// `/` (`"Ch 1/Gain"`), the root's own role left out. An empty
    /// segment matches an empty role; an object whose role is not known
    /// is never matched. Where several objects have the path, the lowest
    /// object number.
    pub fn find(&self, role_path: &str) -> Option<u32> {
        self.find_all(role_path).into_iter().min()
    }

    /// Every object at `role_path` (see [`Mirror::find`]), in ascending
    /// object number.
    pub fn find_all(&self, role_path: &str) -> Vec<u32> {
        let Some(root) = self.root() else {
            return Vec::new();
        };
        let mut at = alloc::vec![root.ono];
        for segment in role_path.split('/') {
            let mut next = Vec::new();
            for block in at {
                let members = self.objects.get(&block).and_then(|b| b.members.as_ref());
                for m in members.into_iter().flatten() {
                    let role = self.objects.get(m).and_then(|o| o.role.as_deref());
                    if role == Some(segment) {
                        next.push(*m);
                    }
                }
            }
            at = next;
        }
        at.sort_unstable();
        at.dedup();
        at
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

    /// Marks the mirror truncated; `Truncated` the first time.
    fn truncate(&mut self) {
        if !self.truncated {
            self.truncated = true;
            self.feed.push(Change::Truncated);
        }
    }

    /// The connection closed: `Lost`, and nothing more to do.
    fn lost(&mut self) {
        if self.state == MirrorState::Lost {
            return;
        }
        self.orphans = self.jobs.started_ids().collect();
        self.jobs = Jobs::default();
        self.subscribed.clear();
        self.set_state(MirrorState::Lost);
    }
}
