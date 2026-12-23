// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Several sources at once: which registries and Nodes are read, and the
//! one list that comes of them. No I/O and no clock, driven as a
//! [`Mirror`] is.
//!
//! # Which sources are read
//!
//! Anybody on a network can announce a registry, so nothing here weighs
//! what one stranger says against another. The rule is:
//!
//! 1. **Registries that a person named** ([`Found::named`]) are the truth.
//!    All of them are read, side by side (a site with two halves), and
//!    nothing that is found on the network is.
//! 2. **With none named, exactly one that was found is read**: of the best
//!    priority, one at random among equals, for as long as it answers.
//!    When it has been out for [`Limits::failover`] the next is read in
//!    its place, never beside it. That is what AMWA IS-04 v1.3 asks of a
//!    client ("Discovery - Registered Operation", "Query API: Client
//!    Interaction Procedure", steps 3 and 4 and what follows them).
//!    [`Sources::reading`] says which it is, for a screen that offers to
//!    use this one always: that names it.
//! 3. **Nodes are read themselves** when no registry that was found
//!    answers: while there is none, until one has been live, and again
//!    beside one that has been out for [`Limits::failover`].
//!
//! **What a device answers on its own connection counts more than anything
//! that is announced.** An announcement may add a candidate, and never
//! takes away what works: a registry that was found is shown from the
//! moment it is live, and until then what was there stays; one that did
//! not answer is behind all that were not tried yet.
//!
//! A site whose devices are spread over several registries names them,
//! once.
//!
//! # One list
//!
//! - A source that is out keeps its resources in the list, not confirmed
//!   ([`Seen::confirmed`]), and nothing is taken there
//!   ([`Doubt::NotConfirmed`]) until it is back. When another registry has
//!   taken the place of one that was found, what the old one held stays
//!   so until the new one confirms it, and goes when the new one has been
//!   live for [`Limits::lost_after`].
//! - When two registries that a person named, both live, say different
//!   things of one ID (its Node, its Device, where that is controlled, its
//!   transport file, its label or its Device's), nothing is chosen in
//!   silence: [`Seen::conflict`] names both, and nothing is taken there
//!   until they agree or the person removes one. The same holds for two
//!   Nodes that claim one ID.
//!
//! # One budget
//!
//! All mirrors together hold what one alone may ([`Config::max_bytes`],
//! [`Config::max_resources`], [`Config::pinned_bytes`],
//! [`Config::max_events`]): in equal parts for the registries a person
//! named, or for the Nodes; all of it for the one that was found. What a
//! registry that is no longer read had is cut to half of the whole, so
//! that no source can leave the next one without room. One first Grain is
//! asked for at a time, and at most [`Limits::calls`] HTTP calls are out
//! at once.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use core::cmp::Reverse;
use serde::Deserialize;

use super::connect::MAX_CONTROLS;
use super::mirror::{
    Api, Call, CallId, Change, Closed, Config, Entry, Events, Freshness, Mirror, Outcome, SocketId,
    Source, MAX_PINNED,
};
use super::Kind;
use crate::id::Uuid;
use crate::serde_util::First;

/// The most registries listed.
pub const MAX_REGISTRIES: usize = 16;

/// The most registries that a person named and that are read.
pub const MAX_READ: usize = 4;

/// The most Nodes read when there is no registry.
pub const MAX_NODES: usize = 1_024;

/// From this priority on a registry is one for development (IS-04), and
/// is not used unless a person names it.
pub const DEVELOPMENT_PRIORITY: u32 = 100;

/// The bounds of [`Sources`] beside those of its mirrors.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How long the registry that was found may be out before the next is
    /// read in its place (default 30 s).
    pub failover: Duration,
    /// How long that next one must have been live before what only the
    /// old one held is dropped (default 60 s: the Nodes of a registry that
    /// failed register with the next within a few heartbeats).
    pub lost_after: Duration,
    /// The most HTTP calls out at once (default 16).
    pub calls: usize,
    /// The most bytes of one answer of a Node's own API (default
    /// 256 KiB; no more than [`Config::page_bytes`]).
    pub node_page_bytes: usize,
    /// How much time each Node adds to the interval at which all of
    /// them are read (default 50 ms: 1,024 Nodes every 51 s).
    pub each_node: Duration,
    /// How long a registry that was found is tried that has never
    /// answered (default 10 s), before the next is.
    pub try_for: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            failover: Duration::from_secs(30),
            lost_after: Duration::from_secs(60),
            calls: 16,
            node_page_bytes: 256 << 10,
            each_node: Duration::from_millis(50),
            try_for: Duration::from_secs(10),
        }
    }
}

/// Why a registry that was found is not used.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotUsed {
    /// Its priority is [`DEVELOPMENT_PRIORITY`] or more.
    Development,
    /// It asks for a sign-in, which this program has not.
    SignIn,
    /// It speaks HTTPS only, or no v1.3.
    Protocol,
    /// Its announcement lacks what IS-04 asks for (a priority, whether it
    /// asks for a sign-in).
    Announcement,
    /// A person named [`MAX_READ`] others before it.
    TooMany,
    /// A person named others: only those are used.
    OthersNamed,
}

/// A registry that was found, or that a person named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// Its Query API.
    pub addr: SocketAddr,
    /// Its priority: a lower number is better.
    pub priority: u32,
    /// Why it cannot be used, if the caller knows that already.
    pub not_used: Option<NotUsed>,
    /// A person named it: it is read whatever its priority, and no
    /// registry that is only found is.
    pub named: bool,
}

/// What a listed registry is to this program now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It is read.
    Read(Freshness),
    /// Another that was found is.
    StandingBy,
    /// It is not used.
    NotUsed(NotUsed),
}

/// Two sources that say different things of one resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The source of the copy shown.
    pub shown: SocketAddr,
    /// The other.
    pub other: SocketAddr,
}

/// A resource as the sources hold it together.
#[derive(Clone, Copy, Debug)]
pub struct Seen<'a> {
    /// The copy to show.
    pub entry: &'a Entry,
    /// Where it was read.
    pub source: Source,
    /// Whether that source is live and had it when it was last read whole
    /// (or since).
    pub confirmed: bool,
    /// Two sources differ on it.
    pub conflict: Option<Conflict>,
}

impl Seen<'_> {
    /// Why nothing may be taken there, if so.
    pub fn doubt(&self) -> Option<Doubt> {
        match self.conflict {
            Some(conflict) => Some(Doubt::Conflict(conflict)),
            None => (!self.confirmed).then_some(Doubt::NotConfirmed),
        }
    }
}

/// Why nothing may be taken from or by a resource as it is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doubt {
    /// Its source is out of reach, or does not have it any more.
    NotConfirmed,
    /// Two sources differ on what it is.
    Conflict(Conflict),
}

impl core::fmt::Display for Doubt {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Doubt::NotConfirmed => f.write_str("its registry is out of reach"),
            Doubt::Conflict(Conflict { shown, other }) => {
                write!(f, "{shown} and {other} differ on what it is")
            }
        }
    }
}

/// A copy of a resource, for whoever acts on it.
#[derive(Clone, Copy, Debug)]
pub struct Copied<'a> {
    /// The resource.
    pub entry: &'a Entry,
    /// Where its source was reached.
    pub from: SocketAddr,
    /// Why nothing may be taken there.
    pub doubt: Option<Doubt>,
}

/// Who holds resources: one [`Mirror`], or all [`Sources`].
pub trait Holds {
    /// The copy to show of a resource.
    fn find(&self, kind: Kind, id: Uuid) -> Option<Copied<'_>>;

    /// The copy that the source at `from` holds: what goes with a
    /// resource of that source (a Sender's Device).
    fn find_at(&self, from: SocketAddr, kind: Kind, id: Uuid) -> Option<&Entry>;
}

impl Holds for Mirror {
    fn find(&self, kind: Kind, id: Uuid) -> Option<Copied<'_>> {
        self.get(kind, id).map(|entry| Copied {
            entry,
            from: self.source().addr,
            doubt: (!self.is_current(kind, id)).then_some(Doubt::NotConfirmed),
        })
    }

    fn find_at(&self, from: SocketAddr, kind: Kind, id: Uuid) -> Option<&Entry> {
        self.get(kind, id).filter(|_| self.source().addr == from)
    }
}

impl Holds for Sources {
    fn find(&self, kind: Kind, id: Uuid) -> Option<Copied<'_>> {
        self.get(kind, id).map(|s| Copied {
            entry: s.entry,
            from: s.source.addr,
            doubt: s.doubt(),
        })
    }

    fn find_at(&self, from: SocketAddr, kind: Kind, id: Uuid) -> Option<&Entry> {
        self.shown()
            .chain(self.past.as_ref())
            .filter(|r| r.mirror.source().addr == from)
            .find_map(|r| r.mirror.get(kind, id))
    }
}

/// What one source says of a Device, as far as a person or a take goes by
/// it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DeviceSaid {
    label: Box<str>,
    node: Option<Uuid>,
    /// `controls[].href`, sorted.
    controls: Vec<String>,
}

/// What one source says of any resource, likewise.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Said {
    label: Box<str>,
    device_id: Option<Uuid>,
    /// `None`: that source does not hold the Device (yet), and says
    /// nothing of it.
    device: Option<DeviceSaid>,
    /// `manifest_href` of a Sender, `href` of a Node.
    href: Option<String>,
}

/// The Devices read for one look at the list: a Device with thousands of
/// Senders is read once, not once for each.
type DevicesRead = BTreeMap<(Where, Uuid), Option<DeviceSaid>>;

/// A source, in an order: whether it is a Node, and its address.
type Where = (bool, SocketAddr);

impl DeviceSaid {
    fn read(entry: &Entry) -> DeviceSaid {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            node_id: Option<Uuid>,
            #[serde(default)]
            controls: Option<First<Control, MAX_CONTROLS>>,
        }
        #[derive(Deserialize)]
        struct Control {
            #[serde(default)]
            href: Option<String>,
        }
        let raw = serde_json::from_str::<Raw>(&entry.text).ok();
        let (node, controls) = raw.map_or((None, None), |r| (r.node_id, r.controls));
        let mut controls: Vec<String> = controls
            .into_iter()
            .flat_map(|c| c.0)
            .filter_map(|c| c.href)
            .collect();
        controls.sort_unstable();
        DeviceSaid {
            label: entry.label.clone(),
            node,
            controls,
        }
    }
}

impl Said {
    fn read(mirror: &Mirror, kind: Kind, entry: &Entry, devices: &mut DevicesRead) -> Said {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            device_id: Option<Uuid>,
            #[serde(default)]
            manifest_href: Option<String>,
            #[serde(default)]
            href: Option<String>,
        }
        if kind == Kind::Device {
            return Said {
                device: Some(DeviceSaid::read(entry)),
                ..Said::default()
            };
        }
        let raw = serde_json::from_str::<Raw>(&entry.text).ok();
        let Some(raw) = raw else {
            return Said::default();
        };
        let source = (mirror.source().api == Api::Node, mirror.source().addr);
        let device = raw.device_id.and_then(|id| {
            devices
                .entry((source, id))
                .or_insert_with(|| mirror.get(Kind::Device, id).map(DeviceSaid::read))
                .clone()
        });
        Said {
            label: entry.label.clone(),
            device_id: raw.device_id,
            device,
            href: raw.manifest_href.or(raw.href),
        }
    }

    /// Whether the two differ, but for a Device that one of them does not
    /// hold.
    fn differs(&self, other: &Said) -> bool {
        (&self.label, self.device_id, &self.href) != (&other.label, other.device_id, &other.href)
            || matches!((&self.device, &other.device), (Some(a), Some(b)) if a != b)
    }
}

#[derive(Clone, Debug)]
struct Reader {
    mirror: Mirror,
    /// Its place among those a person named, or among the Nodes.
    place: usize,
    /// Since when it has not been live, or since when it has.
    out_since: Option<Duration>,
    live_since: Duration,
    /// It was live at some time: what it holds was all there was.
    was_live: bool,
    /// It is the one registry that was found, and that no person named.
    found: bool,
    /// What it holds is in the list: of one that was found, from when it
    /// is live for the first time.
    shown: bool,
}

impl Reader {
    fn is_live(&self) -> bool {
        self.mirror.freshness() == Freshness::Live
    }

    fn is_out(&self, now: Duration, long: Duration) -> bool {
        self.out_since
            .is_some_and(|at| now.saturating_sub(at) >= long)
    }
}

/// What is known of a resource that a source let go of, or that may be
/// shown otherwise since a source went or came back.
#[derive(Clone, Copy, Debug, Default)]
struct Touched {
    /// The caller was told that it was there.
    told: bool,
    /// It is in the list since its source is, and nothing was told of it
    /// yet.
    appears: bool,
    /// It was new to the source that is no longer read, and the caller was
    /// not told yet.
    new_in_past: bool,
}

/// All sources of one program.
#[derive(Clone, Debug)]
pub struct Sources {
    config: Config,
    limits: Limits,
    seed: u64,
    registries: Vec<Found>,
    registries_left_out: usize,
    nodes: Vec<SocketAddr>,
    nodes_left_out: usize,
    /// The sources read, by a number that is never used again.
    readers: BTreeMap<u64, Reader>,
    next_reader: u64,
    turn: u64,
    /// Of the registries found, when each was last given up.
    given_up: BTreeMap<SocketAddr, Duration>,
    /// What the registry that was found before this one held. Nothing is
    /// asked of it any more.
    past: Option<Reader>,
    /// The numbers given out for the mirrors' own.
    calls: BTreeMap<CallId, (u64, CallId)>,
    sockets: BTreeMap<SocketId, (u64, SocketId)>,
    next_id: u64,
    closing: Vec<SocketId>,
    pinned: Vec<(Kind, Uuid)>,
    /// What was held and may be gone, or may be shown otherwise: of a
    /// source that was let go, or that is no longer live, or is again.
    touched: BTreeMap<(Kind, Uuid), Touched>,
    overflowed: bool,
    chosen_at: Duration,
}

impl Sources {
    /// No source yet. `config` bounds all mirrors together.
    pub fn new(config: Config, limits: Limits, seed: u64) -> Sources {
        Sources {
            config,
            limits,
            seed,
            registries: Vec::new(),
            registries_left_out: 0,
            nodes: Vec::new(),
            nodes_left_out: 0,
            readers: BTreeMap::new(),
            next_reader: 0,
            turn: 0,
            given_up: BTreeMap::new(),
            past: None,
            calls: BTreeMap::new(),
            sockets: BTreeMap::new(),
            next_id: 1,
            closing: Vec::new(),
            pinned: Vec::new(),
            touched: BTreeMap::new(),
            overflowed: false,
            chosen_at: Duration::ZERO,
        }
    }

    /// The registries there are now, one for each address: the first
    /// [`MAX_REGISTRIES`] are taken, those a person named before the
    /// others, and then by priority. One that is in the list no more is
    /// not read any longer, so a caller that browses keeps one whose
    /// announcement ended for as long as it is still live.
    pub fn set_registries(&mut self, now: Duration, found: &[Found]) {
        let mut seen = BTreeSet::new();
        // In that order before any is left out, or sixteen announced
        // first would hide the right one. (One that is both named and
        // found is named.)
        let mut sorted: Vec<Found> = found.to_vec();
        let order = |f: &Found| (!f.named, Self::barred(f).is_some(), f.priority);
        sorted.sort_by_key(order);
        let mut one_each: Vec<Found> = sorted.into_iter().filter(|f| seen.insert(f.addr)).collect();
        // Nor may they push out the one that is read, whatever they
        // announce.
        // And one that did not answer is behind those not tried yet, or
        // sixteen dead ones would keep the right one out for good.
        self.given_up
            .retain(|addr, _| one_each.iter().any(|f| f.addr == *addr));
        one_each.sort_by_key(|f| {
            let usable = Self::barred(f).is_none();
            let read = usable && self.is_read(f.addr);
            (
                !f.named,
                !read,
                !usable,
                self.given_up.get(&f.addr).copied(),
            )
        });
        self.registries_left_out = one_each.len().saturating_sub(MAX_REGISTRIES);
        self.registries = one_each;
        self.registries.truncate(MAX_REGISTRIES);
        self.registries.sort_by_key(order);
        self.choose(now);
    }

    /// The Nodes that announce themselves now: the first [`MAX_NODES`].
    pub fn set_nodes(&mut self, now: Duration, found: &[SocketAddr]) {
        let mut seen = BTreeSet::new();
        let one_each: Vec<SocketAddr> =
            found.iter().filter(|a| seen.insert(**a)).copied().collect();
        self.nodes_left_out = one_each.len().saturating_sub(MAX_NODES);
        self.nodes = one_each;
        self.nodes.truncate(MAX_NODES);
        self.choose(now);
    }

    /// How many registries and Nodes were found and are not listed.
    pub fn not_listed(&self) -> (usize, usize) {
        (self.registries_left_out, self.nodes_left_out)
    }

    /// Every registry listed, and what it is to this program.
    pub fn registries(&self) -> impl Iterator<Item = (Found, Standing)> + '_ {
        self.registries.iter().map(|f| {
            let read = self.reader_of(Source {
                api: Api::Query,
                addr: f.addr,
            });
            let standing = match (read, self.not_used(f)) {
                (Some(r), _) => Standing::Read(r.mirror.freshness()),
                (None, Some(why)) => Standing::NotUsed(why),
                (None, None) => Standing::StandingBy,
            };
            (*f, standing)
        })
    }

    /// The registry that is read of those that were found, with none
    /// named: for a screen that says which it is, and offers to use this
    /// one always.
    pub fn reading(&self) -> Option<Found> {
        self.registries()
            .find(|(f, standing)| !f.named && matches!(standing, Standing::Read(_)))
            .map(|(f, _)| f)
    }

    /// Others that were found with the priority of the one that is read:
    /// the devices may be split between them, since Nodes choose among
    /// equals at random. For one warning.
    pub fn others_like_it(&self) -> Vec<SocketAddr> {
        let Some(reading) = self.reading() else {
            return Vec::new();
        };
        self.registries()
            .filter(|(f, s)| *s == Standing::StandingBy && f.priority == reading.priority)
            .map(|(f, _)| f.addr)
            .collect()
    }

    fn is_read(&self, addr: SocketAddr) -> bool {
        self.reader_of(Source {
            api: Api::Query,
            addr,
        })
        .is_some()
    }

    /// The registry that was found and is tried now: it has not been live
    /// yet, and nothing of it is in the list.
    pub fn trying(&self) -> Option<SocketAddr> {
        let mut readers = self.readers.values();
        let r = readers.find(|r| !r.shown)?;
        Some(r.mirror.source().addr)
    }

    /// Whether Nodes are to be read themselves at `now`, if any announce
    /// themselves: for whoever browses for them.
    pub fn wants_nodes(&self, now: Duration) -> bool {
        self.named().next().is_none() && !self.found_answers(now)
    }

    /// Whether the registry that was found has been live, and is not out
    /// for long.
    fn found_answers(&self, now: Duration) -> bool {
        self.readers
            .values()
            .any(|r| r.found && r.was_live && !r.is_out(now, self.limits.failover))
    }

    /// Whether a registry or a Node at this address is read and answers:
    /// for [`Announced::review`](super::announced::Announced::review).
    pub fn is_live(&self, addr: SocketAddr) -> bool {
        self.readers
            .values()
            .any(|r| r.is_live() && r.mirror.source().addr == addr)
    }

    /// The mirrors read now, in their order.
    pub fn mirrors(&self) -> impl Iterator<Item = &Mirror> {
        let mut readers: Vec<&Reader> = self.readers.values().collect();
        readers.sort_by_key(|r| r.place);
        readers.into_iter().map(|r| &r.mirror)
    }

    /// One resource, as the sources hold it together.
    pub fn get(&self, kind: Kind, id: Uuid) -> Option<Seen<'_>> {
        let copies = self
            .shown()
            .filter_map(|r| r.mirror.get(kind, id).map(|e| (r, e)))
            .collect();
        self.join(kind, id, copies, &mut DevicesRead::new())
    }

    /// Those whose resources are in the list.
    fn shown(&self) -> impl Iterator<Item = &Reader> {
        self.readers.values().filter(|r| r.shown)
    }

    /// What is shown of the copies that the sources read hold of a
    /// resource; with none, what the registry before them had.
    fn join<'a>(
        &'a self,
        kind: Kind,
        id: Uuid,
        copies: Vec<(&'a Reader, &'a Entry)>,
        devices: &mut DevicesRead,
    ) -> Option<Seen<'a>> {
        // One a live source confirms before one that waits for its
        // source; then the newest, and the first in their order. (Which
        // of two confirmed ones is shown is no choice between them: when
        // they differ in anything that counts, that is a conflict.)
        let best = copies.iter().max_by_key(|(r, e)| {
            let confirmed = r.mirror.is_current(kind, id);
            (confirmed, e.version, Reverse(r.place))
        });
        let Some((r, entry)) = best else {
            let past = self.past.as_ref()?;
            return Some(Seen {
                entry: past.mirror.get(kind, id)?,
                source: past.mirror.source(),
                confirmed: false,
                conflict: None,
            });
        };
        let mut current = copies
            .iter()
            .filter(|(r, _)| r.mirror.is_current(kind, id))
            .peekable();
        let confirmed = current.peek().is_some();
        let mut conflict = None;
        if confirmed && copies.len() > 1 {
            let own = Said::read(&r.mirror, kind, entry, devices);
            conflict = current
                .filter(|(other, _)| other.mirror.source() != r.mirror.source())
                .find(|(other, e)| own.differs(&Said::read(&other.mirror, kind, e, devices)))
                .map(|(other, _)| Conflict {
                    shown: r.mirror.source().addr,
                    other: other.mirror.source().addr,
                });
        }
        Some(Seen {
            entry,
            source: r.mirror.source(),
            confirmed,
            conflict,
        })
    }

    /// The resources of one kind, by ID.
    pub fn iter(&self, kind: Kind) -> impl Iterator<Item = (Uuid, Seen<'_>)> {
        let mut heads = BinaryHeap::new();
        let mut devices = DevicesRead::new();
        // (What the registry before had comes last, and is no copy beside
        // the others'.)
        let read = self.shown().map(|r| (r, true));
        let mut rest: Vec<_> = read
            .chain(self.past.as_ref().map(|r| (r, false)))
            .map(|(r, read)| (r, read, r.mirror.iter(kind).peekable()))
            .collect();
        for (n, (_, _, it)) in rest.iter_mut().enumerate() {
            if let Some((id, _)) = it.peek() {
                heads.push(Reverse((*id, n)));
            }
        }
        core::iter::from_fn(move || {
            let Reverse((id, _)) = *heads.peek()?;
            let mut copies = Vec::with_capacity(1);
            while let Some(Reverse((next, n))) = heads.peek().copied() {
                if next != id {
                    break;
                }
                heads.pop();
                let (r, read, it) = &mut rest[n];
                if let Some((_, e)) = it.next().filter(|_| *read) {
                    copies.push((*r, e));
                }
                if let Some((after, _)) = it.peek() {
                    heads.push(Reverse((*after, n)));
                }
            }
            Some((id, self.join(kind, id, copies, &mut devices)?))
        })
    }

    fn all_readers(&self) -> impl Iterator<Item = &Reader> {
        self.readers.values().chain(self.past.as_ref())
    }

    /// The memory all that is held takes ([`Mirror::memory`]), and how
    /// many copies of resources that is.
    pub fn held(&self) -> (usize, usize) {
        self.all_readers().fold((0, 0), |(memory, count), r| {
            (memory + r.mirror.memory(), count + r.mirror.len())
        })
    }

    /// Whether a Node at this address is read by itself and did not
    /// answer last: for [`Take::silent_last`]. A device known from a
    /// registry alone is never said to be silent; nothing here has asked
    /// it.
    ///
    /// [`Take::silent_last`]: super::take::Take::silent_last
    pub fn is_silent(&self, ip: IpAddr) -> bool {
        self.readers.values().any(|r| {
            let source = r.mirror.source();
            source.api == Api::Node
                && source.addr.ip() == ip
                && matches!(r.mirror.freshness(), Freshness::Stale { .. })
        })
    }

    /// Which resources this program uses itself, as
    /// [`Mirror::set_pinned`].
    pub fn set_pinned(&mut self, pinned: &[(Kind, Uuid)]) {
        self.pinned = pinned.iter().copied().take(MAX_PINNED).collect();
        for r in self.readers.values_mut() {
            r.mirror.set_pinned(&self.pinned);
        }
    }

    /// The changes since this was last called, of all sources together: a
    /// resource that one source lost and another still holds has changed,
    /// and is not gone; and one whose source is no longer live, or is
    /// again, has changed too, since it may be taken no more or again.
    pub fn take_events(&mut self) -> Events {
        // For each resource: how many sources said something, and
        // whether one of them held it before.
        let mut said: BTreeMap<(Kind, Uuid), (usize, bool)> = BTreeMap::new();
        let in_past = |kind, id| {
            let past = self.past.as_ref();
            past.is_some_and(|r| r.mirror.get(kind, id).is_some())
        };
        for ((kind, id), t) in std::mem::take(&mut self.touched) {
            let new = t.new_in_past && in_past(kind, id);
            let saying = usize::from(new) + usize::from(t.appears);
            said.insert((kind, id), (saying, t.told));
        }
        let mut overflowed = std::mem::take(&mut self.overflowed);
        for r in self.readers.values_mut() {
            let events = r.mirror.take_events();
            if !r.shown {
                continue;
            }
            overflowed |= events.overflowed;
            for (kind, id, change) in events.changes {
                let holds = r.mirror.get(kind, id).is_some();
                let e = said.entry((kind, id)).or_default();
                e.0 += usize::from(holds);
                e.1 |= change != Change::Added;
            }
        }
        if overflowed {
            return Events {
                changes: Vec::new(),
                overflowed,
            };
        }
        let changes = said
            .into_iter()
            .filter_map(|((kind, id), (saying, before))| {
                let holding = self
                    .shown()
                    .chain(self.past.as_ref())
                    .filter(|r| r.mirror.get(kind, id).is_some())
                    .count();
                // One that holds it and said nothing held it before.
                let before = before || holding > saying;
                let change = match (before, holding > 0) {
                    (true, true) => Change::Changed,
                    (true, false) => Change::Removed,
                    (false, true) => Change::Added,
                    (false, false) => return None,
                };
                Some((kind, id, change))
            })
            .collect();
        Events {
            changes,
            overflowed,
        }
    }

    // ---- Which are read. ----

    fn reader_of(&self, source: Source) -> Option<&Reader> {
        self.readers.values().find(|r| r.mirror.source() == source)
    }

    fn barred(f: &Found) -> Option<NotUsed> {
        let development = f.priority >= DEVELOPMENT_PRIORITY && !f.named;
        f.not_used.or(development.then_some(NotUsed::Development))
    }

    /// The registries a person named that can be used.
    fn named(&self) -> impl Iterator<Item = &Found> {
        self.registries
            .iter()
            .filter(|f| f.named && Self::barred(f).is_none())
    }

    fn not_used(&self, f: &Found) -> Option<NotUsed> {
        Self::barred(f).or_else(|| {
            if !f.named {
                return self.named().next().map(|_| NotUsed::OthersNamed);
            }
            let before = self.named().take_while(|g| g.addr != f.addr).count();
            (before >= MAX_READ).then_some(NotUsed::TooMany)
        })
    }

    /// The one registry to read of those that were found: the one that is
    /// read, for as long as it answers or there is no other.
    fn one_found(&self, now: Duration) -> Option<SocketAddr> {
        let usable = || {
            self.registries
                .iter()
                .filter(|f| self.not_used(f).is_none())
        };
        let read = usable().find_map(|f| {
            self.reader_of(Source {
                api: Api::Query,
                addr: f.addr,
            })
            .map(|r| (f.addr, r))
        });
        if let Some((addr, r)) = read {
            let silent = matches!(r.mirror.freshness(), Freshness::Stale { .. });
            let long = if silent && !r.was_live {
                self.limits.try_for
            } else {
                self.limits.failover
            };
            if !r.is_out(now, long) {
                return Some(addr);
            }
        }
        // The next: one that was not given up, or was longest ago; the
        // best priority; and by chance among equals.
        let chance = |addr: &SocketAddr| {
            use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
            BuildHasherDefault::<DefaultHasher>::default().hash_one((self.seed, addr))
        };
        let current = read.map(|(addr, _)| addr);
        usable()
            .filter(|f| Some(f.addr) != current)
            .min_by_key(|f| (self.given_up.get(&f.addr), f.priority, chance(&f.addr)))
            .map(|f| f.addr)
            .or(current)
    }

    /// What is to be read now.
    fn wanted(&self, now: Duration) -> Vec<Source> {
        let query = |addr: SocketAddr| Source {
            api: Api::Query,
            addr,
        };
        let named: Vec<Source> = self.named().take(MAX_READ).map(|f| query(f.addr)).collect();
        if !named.is_empty() {
            return named;
        }
        let mut wanted: Vec<Source> = self.one_found(now).map(query).into_iter().collect();
        if !self.found_answers(now) {
            wanted.extend(self.nodes.iter().map(|addr| Source {
                api: Api::Node,
                addr: *addr,
            }));
        }
        wanted
    }

    /// Reads what is to be read, and nothing else.
    fn choose(&mut self, now: Duration) {
        self.chosen_at = now;
        let wanted = self.wanted(now);
        let key = |s: Source| (s.api == Api::Node, s.addr);
        let places: BTreeMap<_, usize> = wanted
            .iter()
            .enumerate()
            .map(|(place, s)| (key(*s), place))
            .collect();
        let one_found =
            self.named().next().is_none() && wanted.first().is_some_and(|s| s.api == Api::Query);
        let stopped: Vec<u64> = self
            .readers
            .iter()
            .filter(|(_, r)| !places.contains_key(&key(r.mirror.source())))
            .map(|(k, _)| *k)
            .collect();
        for k in stopped {
            // The one that was found and is replaced by the next: what it
            // held is shown until that one has it. Of any other nothing
            // stays.
            let replaced = one_found && self.readers.get(&k).is_some_and(|r| r.found);
            self.stop(now, k, replaced);
        }
        if !one_found {
            self.forget_past();
        }
        let read: BTreeMap<_, u64> = self
            .readers
            .iter()
            .map(|(k, r)| (key(r.mirror.source()), *k))
            .collect();
        let mut appear = Vec::new();
        for (place, source) in wanted.into_iter().enumerate() {
            let k = match read.get(&key(source)) {
                Some(k) => *k,
                None => self.take(now, source),
            };
            if let Some(r) = self.readers.get_mut(&k) {
                r.place = place;
                r.found = one_found && source.api == Api::Query;
                // (Only what was found is tried first. One that a person
                // took back is still shown.)
                if !r.found && !r.shown {
                    r.shown = true;
                    appear.push(k);
                }
            }
        }
        for k in appear {
            self.appears(k);
        }
        // The new one has been there long enough: what it does not have is
        // gone.
        let settled = self
            .readers
            .values()
            .filter(|r| r.found)
            .any(|r| r.is_live() && now >= r.live_since + self.limits.lost_after);
        if settled {
            self.forget_past();
        }
        self.share();
    }

    fn take(&mut self, now: Duration, source: Source) -> u64 {
        let key = self.next_reader;
        self.next_reader += 1;
        let mut config = self.config.clone();
        if source.api == Api::Node {
            config.page_bytes = config.page_bytes.min(self.limits.node_page_bytes);
        } else {
            // Asked often enough that one that is back is seen to be
            // before the next takes its place.
            config.backoff_max = config.backoff_max.min(self.limits.failover / 4);
        }
        let seed = self.seed ^ key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut mirror = Mirror::new(source, config, seed);
        mirror.set_pinned(&self.pinned);
        let reader = Reader {
            mirror,
            place: 0,
            out_since: Some(now),
            live_since: now,
            was_live: false,
            found: false,
            shown: false,
        };
        self.readers.insert(key, reader);
        key
    }

    /// Reads a source no more. `keep`: what it held stays to be shown.
    fn stop(&mut self, now: Duration, key: u64, keep: bool) {
        let Some(mut r) = self.readers.remove(&key) else {
            return;
        };
        self.calls.retain(|_, (k, _)| *k != key);
        let closing = &mut self.closing;
        self.sockets.retain(|socket, (k, _)| {
            if *k == key {
                closing.push(*socket);
            }
            *k != key
        });
        if !r.shown {
            // Nothing of it was ever there.
            if keep {
                self.given_up.insert(r.mirror.source().addr, now);
            }
            return;
        }
        // What it held was there, but for what it had only just said.
        let waiting = r.mirror.take_events();
        self.overflowed |= waiting.overflowed;
        let mut new = BTreeSet::new();
        for (kind, id, change) in waiting.changes {
            if change == Change::Added {
                new.insert((kind, id));
                self.touch(kind, id, |t| t.new_in_past = true);
            } else {
                self.touch(kind, id, |t| t.told = true);
            }
        }
        for at in Self::ids(&r.mirror, self.config.max_events) {
            if !new.contains(&at) {
                self.touch(at.0, at.1, |t| t.told = true);
            }
        }
        if keep {
            self.given_up.insert(r.mirror.source().addr, now);
            if !r.was_live {
                // It never had a whole list: what was there before it
                // stays.
                return;
            }
            self.forget_past();
            r.mirror
                .cut(self.config.max_bytes / 2, self.config.max_resources / 2);
            self.past = Some(r);
        }
    }

    fn forget_past(&mut self) {
        if let Some(past) = self.past.take() {
            for (kind, id) in Self::ids(&past.mirror, self.config.max_events) {
                self.touch(kind, id, |t| t.told |= !t.new_in_past);
            }
        }
    }

    /// What a source holds is in the list from now on.
    fn appears(&mut self, key: u64) {
        let Some(r) = self.readers.get_mut(&key) else {
            return;
        };
        r.mirror.take_events();
        for (kind, id) in Self::ids(&r.mirror, self.config.max_events) {
            self.touch(kind, id, |t| t.appears = true);
        }
    }

    /// What a mirror holds: one more than may be told, so that too many
    /// are seen to be.
    fn ids(mirror: &Mirror, most: usize) -> Vec<(Kind, Uuid)> {
        Kind::ALL
            .into_iter()
            .flat_map(|kind| mirror.iter(kind).map(move |(id, _)| (kind, id)))
            .take(most + 1)
            .collect()
    }

    fn touch(&mut self, kind: Kind, id: Uuid, how: impl FnOnce(&mut Touched)) {
        if self.overflowed {
            return;
        }
        if self.touched.len() >= self.config.max_events && !self.touched.contains_key(&(kind, id)) {
            self.touched.clear();
            self.overflowed = true;
            return;
        }
        how(self.touched.entry((kind, id)).or_default());
    }

    /// Gives each mirror its part: an even one of all but what the
    /// registry before still holds. A registry with Nodes read beside it
    /// takes nothing from them: it has what they leave.
    fn share(&mut self) {
        let is_node = |r: &Reader| r.mirror.source().api == Api::Node;
        let nodes_read = self.readers.values().filter(|r| is_node(r));
        let (read, theirs, their_count) = nodes_read.fold((0, 0, 0), |(n, bytes, count), r| {
            (n + 1, bytes + r.mirror.memory(), count + r.mirror.len())
        });
        let n = if read > 0 { read } else { self.readers.len() };
        if n == 0 {
            return;
        }
        let past = self
            .past
            .as_ref()
            .map_or((0, 0), |r| (r.mirror.memory(), r.mirror.len()));
        let bytes = self.config.max_bytes.saturating_sub(past.0) / n;
        let resources = self.config.max_resources.saturating_sub(past.1) / n;
        let pinned = self.config.pinned_bytes / n;
        let events = (self.config.max_events / n).max(16);
        let nodes = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        let node_poll = self
            .config
            .poll_min
            .max(self.limits.each_node.saturating_mul(nodes));
        // One first Grain at a time, over all of them.
        let syncing = self
            .readers
            .iter()
            .find(|(_, r)| r.mirror.is_opening())
            .map(|(k, _)| *k);
        for (key, r) in &mut self.readers {
            let m = &mut r.mirror;
            let poll_min = match m.source().api {
                Api::Node => node_poll,
                Api::Query => self.config.poll_min,
            };
            if read > 0 && m.source().api == Api::Query {
                let left = |all: usize, past: usize, theirs: usize| {
                    all.saturating_sub(past).saturating_sub(theirs)
                };
                m.set_budget(
                    left(self.config.max_resources, past.1, their_count),
                    left(self.config.max_bytes, past.0, theirs),
                );
            } else {
                m.set_budget(resources, bytes);
            }
            m.set_part(pinned, events, poll_min);
            m.hold_sync(syncing.is_some_and(|s| s != *key));
        }
    }

    // ---- The mirrors' work. ----

    /// After anything that may have changed a mirror's freshness.
    fn after(&mut self, now: Duration, key: u64) {
        let Some(r) = self.readers.get_mut(&key) else {
            return self.share();
        };
        let live = r.is_live();
        let turned = live == r.out_since.is_some();
        let first = live && !r.shown;
        if turned {
            r.out_since = (!live).then_some(now);
            if live {
                r.live_since = now;
            }
            r.was_live |= live;
            let found = r.found;
            if first {
                r.shown = true;
                self.appears(key);
            } else if r.shown {
                // All it holds may be taken no more, or again.
                for (kind, id) in Self::ids(&r.mirror, self.config.max_events) {
                    self.touch(kind, id, |_| ());
                }
            }
            if found {
                // The Nodes beside it are not needed any more, or are
                // before long.
                return self.choose(now);
            }
        }
        self.share();
    }

    /// When the choice of sources is next to be looked at again: when the
    /// one that was found has been out for long enough, and when what the
    /// one before it held is to go.
    fn review_at(&self) -> Option<Duration> {
        let out = self
            .readers
            .values()
            .filter(|r| r.mirror.source().api == Api::Query)
            .filter_map(|r| {
                let tried = r.out_since? + self.limits.try_for;
                let out = r.out_since? + self.limits.failover;
                Some(if r.was_live || tried <= self.chosen_at {
                    out
                } else {
                    tried
                })
            });
        let settled = self
            .readers
            .values()
            .filter(|r| self.past.is_some() && r.is_live())
            .map(|r| r.live_since + self.limits.lost_after);
        out.chain(settled).filter(|at| *at > self.chosen_at).min()
    }

    /// The next thing to do at `now`, if any, as [`Mirror::poll`]. Call
    /// it until it gives `None`.
    pub fn poll(&mut self, now: Duration) -> Option<Call> {
        if let Some(socket) = self.closing.pop() {
            return Some(Call::Close { socket });
        }
        if self.review_at().is_some_and(|at| now >= at) {
            self.choose(now);
            if let Some(socket) = self.closing.pop() {
                return Some(Call::Close { socket });
            }
        }
        if self.calls.len() >= self.limits.calls.max(1) {
            return None;
        }
        // Each in its turn, from the one after the last.
        let turn = self.turn;
        let keys: Vec<u64> = self
            .readers
            .range(turn..)
            .chain(self.readers.range(..turn))
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            let Some(call) = self.readers.get_mut(&key).and_then(|r| r.mirror.poll(now)) else {
                continue;
            };
            self.turn = key + 1;
            let call = self.renumber(key, call);
            self.after(now, key);
            match call {
                Some(call) => return Some(call),
                // To close one that has ended by itself: nothing to do.
                None => return self.poll(now),
            }
        }
        None
    }

    fn renumber(&mut self, key: u64, call: Call) -> Option<Call> {
        let new = self.next_id;
        Some(match call {
            Call::Http {
                id,
                method,
                target,
                body,
                limit,
                timeout,
            } => {
                self.next_id += 1;
                self.calls.insert(CallId(new), (key, id));
                Call::Http {
                    id: CallId(new),
                    method,
                    target,
                    body,
                    limit,
                    timeout,
                }
            }
            Call::Open {
                socket,
                addr,
                target,
                first_message_limit,
                message_limit,
                timeout,
            } => {
                self.next_id += 1;
                self.sockets.insert(SocketId(new), (key, socket));
                Call::Open {
                    socket: SocketId(new),
                    addr,
                    target,
                    first_message_limit,
                    message_limit,
                    timeout,
                }
            }
            Call::Close { socket } => {
                let of = self
                    .sockets
                    .iter()
                    .find(|(_, v)| **v == (key, socket))
                    .map(|(s, _)| *s)?;
                self.sockets.remove(&of);
                Call::Close { socket: of }
            }
        })
    }

    /// The address a call is to be made to: that of its source.
    pub fn addr_of(&self, id: CallId) -> Option<SocketAddr> {
        let (key, _) = self.calls.get(&id)?;
        self.readers.get(key).map(|r| r.mirror.source().addr)
    }

    /// When to [`poll`](Self::poll) next, as [`Mirror::wake_at`].
    pub fn wake_at(&self, now: Duration) -> Option<Duration> {
        if !self.closing.is_empty() {
            return Some(now);
        }
        let review = self.review_at().map(|at| at.max(now));
        if self.calls.len() >= self.limits.calls.max(1) {
            return review;
        }
        self.readers
            .values()
            .filter_map(|r| r.mirror.wake_at(now))
            .chain(review)
            .min()
    }

    /// An HTTP call ended. One for a source that was let go is dropped.
    pub fn answer(&mut self, now: Duration, id: CallId, outcome: Outcome) {
        if let Some((key, id)) = self.calls.remove(&id) {
            if let Some(r) = self.readers.get_mut(&key) {
                r.mirror.answer(now, id, outcome);
            }
            self.after(now, key);
        }
    }

    /// A WebSocket opened.
    pub fn opened(&mut self, now: Duration, socket: SocketId) {
        if let Some((key, s)) = self.sockets.get(&socket).copied() {
            if let Some(r) = self.readers.get_mut(&key) {
                r.mirror.opened(now, s);
            }
        }
    }

    /// A text message on a WebSocket.
    pub fn grain(&mut self, now: Duration, socket: SocketId, text: &str) {
        if let Some((key, s)) = self.sockets.get(&socket).copied() {
            if let Some(r) = self.readers.get_mut(&key) {
                r.mirror.grain(now, s, text);
            }
            self.after(now, key);
        }
    }

    /// A WebSocket ended.
    pub fn closed(&mut self, now: Duration, socket: SocketId, why: Closed) {
        if let Some((key, s)) = self.sockets.remove(&socket) {
            if let Some(r) = self.readers.get_mut(&key) {
                r.mirror.closed(now, s, why);
            }
            self.after(now, key);
        }
    }
}
