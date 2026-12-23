// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Several sources at once: the registries of a network by priority,
//! and its Nodes themselves where no registry can be read, joined into
//! one list. No I/O and no clock, driven as a [`Mirror`] is.
//!
//! # Which sources are read
//!
//! - The registries a person named, whatever their priority; then those
//!   found, of the best priority. The others stand by
//!   ([`Standing::StandingBy`]). Two of one priority are both read,
//!   since Nodes choose between them at random; [`Sources::split`] says
//!   so, for one warning.
//! - When none of those has been live for [`Limits::failover`], the next
//!   are read too, and after the last ones the Nodes themselves.
//! - A source once read that is no longer needed is let go only when
//!   **every resource** it holds is held by a better source that is live:
//!   a Node that went to a second registry stays there when the first
//!   comes back, and a registry that has just begun again may have a Node
//!   before it has the Node's Senders. Or when it has itself not been
//!   live for [`Limits::lost_after`].
//! - One that a person named is always needed: nothing that is found on
//!   the network, where anybody can announce a registry, takes its place.
//!
//! What is not in the lists the caller gives ([`Sources::set_registries`],
//! [`Sources::set_nodes`]) is let go at once.
//!
//! # One list
//!
//! Resources are joined by ID. Of several copies the one shown is, in this
//! order: one from a source a person named; one that its source, live,
//! confirms; one of the better priority; the newest `version`; the one of
//! the source found first. So a version counts only between equals: it is
//! a number that whoever announces a registry can write as high as they
//! like. A resource is gone only when it is gone from every source that
//! held it; one that only a source out of reach holds is not confirmed,
//! and goes with that source.
//!
//! **When two copies differ in what a take goes by** (the Device, its
//! Node, the address of its controls, a Sender's transport file), and
//! both are confirmed by a live source, or one is from a source a person
//! named, nothing is chosen in silence: [`Seen::conflict`] names both
//! sources, [`Shown::of`](super::connect::Shown::of) carries that, and no
//! operation takes it until the person has picked one
//! ([`Sources::pick`]).
//!
//! # One budget
//!
//! All mirrors together hold what one alone may ([`Config::max_bytes`],
//! [`Config::max_resources`], [`Config::pinned_bytes`],
//! [`Config::max_events`]). Half of it is in equal parts, one for each
//! registry read, one for all Nodes together, and one at least that is
//! kept free for a registry still to come: no source can take another's.
//! The rest is first come, first served.
//! One first Grain is asked for at a time, and at most
//! [`Limits::calls`] HTTP calls are out at once.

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

/// The most registries read at once.
pub const MAX_READ: usize = 4;

/// The most Nodes read when no registry can be.
pub const MAX_NODES: usize = 1_024;

/// From this priority on a registry is one for development (IS-04), and
/// is not used unless a person names it.
pub const DEVELOPMENT_PRIORITY: u32 = 100;

/// How often a source that is not needed is looked at again.
const REVIEW: Duration = Duration::from_secs(10);

/// The bounds of [`Sources`] beside those of its mirrors.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// How long the registries of one priority may all be out of reach
    /// before the next are read too (default 30 s).
    pub failover: Duration,
    /// How long a source that is no longer needed, and cannot be
    /// reached, is kept for what only it holds (default 60 s).
    pub lost_after: Duration,
    /// The most HTTP calls out at once (default 16).
    pub calls: usize,
    /// The most bytes of one answer of a Node's own API (default
    /// 256 KiB; no more than [`Config::page_bytes`]).
    pub node_page_bytes: usize,
    /// How much time each Node adds to the interval at which all of
    /// them are read (default 50 ms: 1,024 Nodes every 51 s).
    pub each_node: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            failover: Duration::from_secs(30),
            lost_after: Duration::from_secs(60),
            calls: 16,
            node_page_bytes: 256 << 10,
            each_node: Duration::from_millis(50),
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
    /// [`MAX_READ`] others of its priority are read.
    TooMany,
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
    /// A person named it: its priority is no reason not to use it, and
    /// nothing found on the network takes its place.
    pub named: bool,
}

/// What a listed registry is to this program now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It is read.
    Read(Freshness),
    /// A better one is.
    StandingBy,
    /// It is not used.
    NotUsed(NotUsed),
}

/// A resource as the sources hold it together.
#[derive(Clone, Copy, Debug)]
pub struct Seen<'a> {
    /// The copy to show.
    pub entry: &'a Entry,
    /// Where it was read.
    pub source: Source,
    /// Whether that source is live and has it now, as shown.
    pub confirmed: bool,
    /// Two sources differ in what a take goes by: which they are, the one
    /// shown first. `None` too when the person has picked one.
    pub conflict: Option<Conflict>,
}

/// Two sources that say different things of one resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The source of the copy shown.
    pub shown: SocketAddr,
    /// The other.
    pub other: SocketAddr,
}

/// A copy of a resource, for whoever acts on it.
#[derive(Clone, Copy, Debug)]
pub struct Copied<'a> {
    /// The resource.
    pub entry: &'a Entry,
    /// Where its source was reached.
    pub from: SocketAddr,
    /// See [`Seen::conflict`].
    pub conflict: Option<Conflict>,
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
            conflict: None,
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
            conflict: s.conflict,
        })
    }

    fn find_at(&self, from: SocketAddr, kind: Kind, id: Uuid) -> Option<&Entry> {
        self.readers
            .values()
            .filter(|r| r.mirror.source().addr == from)
            .find_map(|r| r.mirror.get(kind, id))
    }
}

/// What a take goes by, of one source's copy: the Device, its Node, where
/// it is controlled and where its transport file is. What the copy or its
/// source does not say is `None`, and differs from nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Identity {
    device: Option<Uuid>,
    node: Option<Uuid>,
    /// `controls[].href` of the Device, sorted.
    controls: Option<Vec<String>>,
    /// `manifest_href` of a Sender, `href` of a Node.
    href: Option<String>,
}

impl Identity {
    fn read(mirror: &Mirror, kind: Kind, entry: &Entry) -> Identity {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            device_id: Option<Uuid>,
            #[serde(default)]
            node_id: Option<Uuid>,
            #[serde(default)]
            manifest_href: Option<String>,
            #[serde(default)]
            href: Option<String>,
            #[serde(default)]
            controls: Option<First<Control, MAX_CONTROLS>>,
        }
        #[derive(Deserialize)]
        struct Control {
            #[serde(default)]
            href: Option<String>,
        }
        let read = |e: &Entry| serde_json::from_str::<Raw>(&e.text).ok();
        let Some(own) = read(entry) else {
            return Identity::default();
        };
        let (device, of_device) = match kind {
            Kind::Device => (None, Some(own)),
            Kind::Node => {
                return Identity {
                    href: own.href,
                    ..Identity::default()
                };
            }
            _ => {
                let device = own.device_id;
                let mut of_device = device
                    .and_then(|id| mirror.get(Kind::Device, id))
                    .and_then(read)
                    .unwrap_or(Raw {
                        device_id: None,
                        node_id: None,
                        manifest_href: None,
                        href: None,
                        controls: None,
                    });
                of_device.manifest_href = own.manifest_href;
                (device, Some(of_device))
            }
        };
        let Some(d) = of_device else {
            return Identity::default();
        };
        let controls = d.controls.map(|c| {
            let mut all: Vec<String> = c.0.into_iter().filter_map(|c| c.href).collect();
            all.sort_unstable();
            all
        });
        Identity {
            device,
            node: d.node_id,
            controls,
            href: d.manifest_href,
        }
    }

    /// Whether both say something of the same thing, and not the same.
    fn differs(&self, other: &Identity) -> bool {
        fn two<T: PartialEq>(a: &Option<T>, b: &Option<T>) -> bool {
            matches!((a, b), (Some(a), Some(b)) if a != b)
        }
        two(&self.device, &other.device)
            || two(&self.node, &other.node)
            || two(&self.controls, &other.controls)
            || two(&self.href, &other.href)
    }
}

/// What a person picked where sources differ: whose copy, and what each
/// said then. It counts only as long as all still say that.
#[derive(Clone, Debug)]
struct Pick {
    source: SocketAddr,
    said: Vec<(SocketAddr, Identity)>,
}

/// The most picks kept.
const MAX_PICKS: usize = 1_024;

/// How good a source is, the lowest the best.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// No person named it.
    found: bool,
    /// Its priority; Nodes themselves come after every registry.
    priority: u64,
    /// Its place among those found.
    place: usize,
}

impl Rank {
    const LAST: Rank = Rank {
        found: true,
        priority: u64::MAX,
        place: usize::MAX,
    };
}

#[derive(Clone, Debug)]
struct Reader {
    mirror: Mirror,
    rank: Rank,
    /// Since when it has not been live.
    out_since: Option<Duration>,
}

impl Reader {
    fn is_live(&self) -> bool {
        self.mirror.freshness() == Freshness::Live
    }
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
    /// The numbers given out for the mirrors' own.
    calls: BTreeMap<CallId, (u64, CallId)>,
    sockets: BTreeMap<SocketId, (u64, SocketId)>,
    next_id: u64,
    closing: Vec<SocketId>,
    pinned: Vec<(Kind, Uuid)>,
    picks: BTreeMap<(Kind, Uuid), Pick>,
    /// What went with a source that was let go.
    gone: BTreeSet<(Kind, Uuid)>,
    /// When the sources were last chosen, and whether one is read that
    /// is not needed.
    chosen_at: Duration,
    spare: bool,
    overflowed: bool,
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
            calls: BTreeMap::new(),
            sockets: BTreeMap::new(),
            next_id: 1,
            closing: Vec::new(),
            pinned: Vec::new(),
            picks: BTreeMap::new(),
            gone: BTreeSet::new(),
            chosen_at: Duration::ZERO,
            spare: false,
            overflowed: false,
        }
    }

    /// The registries there are now, in the order found, one for each
    /// address: the first [`MAX_REGISTRIES`] are taken, those a person
    /// named before the others, and then by priority. One that is
    /// in the list no more is let go at once, so a caller that browses
    /// keeps one whose announcement ended for as long as it is still
    /// live.
    pub fn set_registries(&mut self, now: Duration, found: &[Found]) {
        let mut seen = BTreeSet::new();
        // Those a person named, then the best, before any is left out:
        // or sixteen announced first would hide the right one. (One that
        // is both named and found is named.)
        let mut sorted: Vec<Found> = found.to_vec();
        sorted.sort_by_key(|f| (!f.named, Self::barred(f).is_some(), f.priority));
        let one_each: Vec<Found> = sorted.into_iter().filter(|f| seen.insert(f.addr)).collect();
        self.registries_left_out = one_each.len().saturating_sub(MAX_REGISTRIES);
        self.registries = one_each;
        self.registries.truncate(MAX_REGISTRIES);
        self.choose(now);
    }

    /// The Nodes that announce themselves now, likewise: the first
    /// [`MAX_NODES`].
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
            let read = self.reader_of(Api::Query, f.addr);
            let standing = match (read, self.not_used(f)) {
                (Some(r), _) => Standing::Read(r.mirror.freshness()),
                (None, Some(why)) => Standing::NotUsed(why),
                (None, None) => Standing::StandingBy,
            };
            (*f, standing)
        })
    }

    /// The registries read that share one priority, when there are two
    /// or more: the devices may be split between them.
    pub fn split(&self) -> Option<(u32, Vec<SocketAddr>)> {
        let mut by: BTreeMap<u32, Vec<SocketAddr>> = BTreeMap::new();
        for (f, standing) in self.registries() {
            if matches!(standing, Standing::Read(_)) {
                by.entry(f.priority).or_default().push(f.addr);
            }
        }
        by.into_iter().find(|(_, addrs)| addrs.len() > 1)
    }

    /// The mirrors read now, the best first.
    pub fn mirrors(&self) -> impl Iterator<Item = &Mirror> {
        self.by_rank().into_iter().map(|r| &r.mirror)
    }

    /// One resource, as the sources hold it together.
    pub fn get(&self, kind: Kind, id: Uuid) -> Option<Seen<'_>> {
        self.best(
            kind,
            id,
            self.readers
                .values()
                .filter_map(|r| r.mirror.get(kind, id).map(|e| (r, e))),
        )
    }

    fn best<'a>(
        &self,
        kind: Kind,
        id: Uuid,
        copies: impl Iterator<Item = (&'a Reader, &'a Entry)>,
    ) -> Option<Seen<'a>> {
        let copies: Vec<(&Reader, &Entry, bool)> = copies
            .map(|(r, e)| (r, e, r.is_live() && r.mirror.is_confirmed(kind, id)))
            .collect();
        let (mut r, mut entry, mut confirmed) =
            copies.iter().copied().min_by_key(|(r, e, confirmed)| {
                let Rank {
                    found,
                    priority,
                    place,
                } = r.rank;
                (found, !confirmed, priority, Reverse(e.version), place)
            })?;
        let mut conflict = None;
        // Whose word counts: a live source's, and a named one's.
        let counts = |(r, _, confirmed): &&(&Reader, &Entry, bool)| *confirmed || !r.rank.found;
        if copies.iter().filter(counts).count() > 1 {
            let said: Vec<(SocketAddr, Identity)> = copies
                .iter()
                .filter(counts)
                .map(|(r, e, _)| {
                    let said = Identity::read(&r.mirror, kind, e);
                    (r.mirror.source().addr, said)
                })
                .collect();
            let shown = r.mirror.source().addr;
            let own = said.iter().find(|(at, _)| *at == shown).map(|(_, i)| i);
            let other = said
                .iter()
                .find(|(_, i)| own.is_some_and(|own| own.differs(i)))
                .map(|(at, _)| *at);
            let pick = self.picks.get(&(kind, id)).filter(|p| p.said == said);
            match (other, pick) {
                (Some(_), Some(pick)) => {
                    let of = |(r, _, _): &&(&Reader, &Entry, bool)| {
                        r.mirror.source().addr == pick.source
                    };
                    (r, entry, confirmed) = copies.iter().find(of).copied()?;
                }
                (Some(other), None) => conflict = Some(Conflict { shown, other }),
                (None, _) => {}
            }
        }
        Some(Seen {
            entry,
            source: r.mirror.source(),
            confirmed,
            conflict,
        })
    }

    /// The person's word on a [`Seen::conflict`]: the copy of the source
    /// at `from` is the right one, for as long as every source goes on
    /// saying what it says now. `false` when that source does not hold
    /// the resource, or there is no conflict to settle.
    pub fn pick(&mut self, kind: Kind, id: Uuid, from: SocketAddr) -> bool {
        self.picks.remove(&(kind, id));
        if self.get(kind, id).is_none_or(|s| s.conflict.is_none()) {
            return false;
        }
        let said: Vec<(SocketAddr, Identity)> = self
            .readers
            .values()
            .filter_map(|r| {
                let entry = r.mirror.get(kind, id)?;
                let confirmed = r.is_live() && r.mirror.is_confirmed(kind, id);
                (confirmed || !r.rank.found).then(|| {
                    let said = Identity::read(&r.mirror, kind, entry);
                    (r.mirror.source().addr, said)
                })
            })
            .collect();
        if !said.iter().any(|(at, _)| *at == from) || self.picks.len() >= MAX_PICKS {
            return false;
        }
        self.picks.insert((kind, id), Pick { source: from, said });
        true
    }

    /// The resources of one kind, by ID.
    pub fn iter(&self, kind: Kind) -> impl Iterator<Item = (Uuid, Seen<'_>)> {
        let mut heads = BinaryHeap::new();
        let mut rest: Vec<_> = self
            .readers
            .values()
            .map(|r| (r, r.mirror.iter(kind).peekable()))
            .collect();
        for (n, (_, it)) in rest.iter_mut().enumerate() {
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
                let (r, it) = &mut rest[n];
                if let Some((_, e)) = it.next() {
                    copies.push((*r, e));
                }
                if let Some((after, _)) = it.peek() {
                    heads.push(Reverse((*after, n)));
                }
            }
            Some((id, self.best(kind, id, copies.into_iter())?))
        })
    }

    /// The memory all that is held takes ([`Mirror::memory`]), and how
    /// many copies of resources that is.
    pub fn held(&self) -> (usize, usize) {
        self.readers.values().fold((0, 0), |(memory, count), r| {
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

    /// The changes since this was last called, of all sources together:
    /// a resource that one source lost and another still holds has
    /// changed, and is not gone.
    pub fn take_events(&mut self) -> Events {
        // For each resource: how many sources said something, and
        // whether one of them held it before.
        let mut said: BTreeMap<(Kind, Uuid), (usize, bool)> = BTreeMap::new();
        for at in std::mem::take(&mut self.gone) {
            said.insert(at, (0, true));
        }
        let mut overflowed = std::mem::take(&mut self.overflowed);
        for r in self.readers.values_mut() {
            let events = r.mirror.take_events();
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
                    .readers
                    .values()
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

    fn reader_of(&self, api: Api, addr: SocketAddr) -> Option<&Reader> {
        let source = Source { api, addr };
        self.readers.values().find(|r| r.mirror.source() == source)
    }

    fn by_rank(&self) -> Vec<&Reader> {
        let mut readers: Vec<&Reader> = self.readers.values().collect();
        readers.sort_by_key(|r| r.rank);
        readers
    }

    fn barred(f: &Found) -> Option<NotUsed> {
        let development = f.priority >= DEVELOPMENT_PRIORITY && !f.named;
        f.not_used.or(development.then_some(NotUsed::Development))
    }

    fn not_used(&self, f: &Found) -> Option<NotUsed> {
        Self::barred(f).or_else(|| {
            let same = |g: &&Found| {
                Self::barred(g).is_none()
                    && g.named == f.named
                    && (f.named || g.priority == f.priority)
            };
            let before = self
                .registries
                .iter()
                .filter(same)
                .take_while(|g| g.addr != f.addr)
                .count();
            (before >= MAX_READ).then_some(NotUsed::TooMany)
        })
    }

    /// The sources in groups, the best first: the registries of each
    /// priority, then the Nodes.
    fn levels(&self) -> Vec<Vec<(Source, Rank)>> {
        // (All that a person named are one group, the first.)
        let mut by: BTreeMap<(bool, u32), Vec<(Source, Rank)>> = BTreeMap::new();
        for (place, f) in self.registries.iter().enumerate() {
            if self.not_used(f).is_none() {
                let source = Source {
                    api: Api::Query,
                    addr: f.addr,
                };
                let rank = Rank {
                    found: !f.named,
                    priority: u64::from(f.priority),
                    place,
                };
                let group = (!f.named, if f.named { 0 } else { f.priority });
                by.entry(group).or_default().push((source, rank));
            }
        }
        let mut levels: Vec<_> = by.into_values().collect();
        let nodes = self.nodes.iter().enumerate();
        levels.push(
            nodes
                .map(|(place, addr)| {
                    let source = Source {
                        api: Api::Node,
                        addr: *addr,
                    };
                    (
                        source,
                        Rank {
                            place,
                            ..Rank::LAST
                        },
                    )
                })
                .collect(),
        );
        levels
    }

    /// Whether a reader has been out of reach for `long`.
    fn is_out(r: &Reader, now: Duration, long: Duration) -> bool {
        r.out_since.is_some_and(|at| now.saturating_sub(at) >= long)
    }

    /// Takes the sources that are needed, and lets go of those that are
    /// not.
    fn choose(&mut self, now: Duration) {
        self.chosen_at = now;
        let levels = self.levels();
        // What is listed, with its place in the order.
        let place = |s: Source| (s.api == Api::Node, s.addr);
        let listed: BTreeSet<_> = levels.iter().flatten().map(|(s, _)| place(*s)).collect();
        let mut needed: BTreeSet<u64> = BTreeSet::new();
        // Off the list: let go.
        let off: Vec<u64> = self
            .readers
            .iter()
            .filter(|(_, r)| !listed.contains(&place(r.mirror.source())))
            .map(|(k, _)| *k)
            .collect();
        for key in off {
            self.let_go(key);
        }
        let read: BTreeMap<_, u64> = self
            .readers
            .iter()
            .map(|(k, r)| (place(r.mirror.source()), *k))
            .collect();
        for level in &levels {
            let mut reach = false;
            for (source, rank) in level {
                let key = match read.get(&place(*source)) {
                    Some(key) => *key,
                    None if self.registries_read() >= MAX_READ && source.api == Api::Query => {
                        continue;
                    }
                    None => self.take(now, *source),
                };
                needed.insert(key);
                if let Some(r) = self.readers.get_mut(&key) {
                    r.rank = *rank;
                    reach |= !Self::is_out(r, now, self.limits.failover);
                }
            }
            if reach {
                break;
            }
        }
        // Not needed any more: let go when nothing is lost by it.
        let mut rest: Vec<(Rank, u64)> = self
            .readers
            .iter()
            .filter(|(k, _)| !needed.contains(k))
            .map(|(k, r)| (r.rank, *k))
            .collect();
        rest.sort_unstable_by_key(|r| Reverse(*r));
        for (rank, key) in rest {
            let Some(r) = self.readers.get(&key) else {
                continue;
            };
            let better: Vec<&Reader> = self
                .readers
                .values()
                .filter(|b| b.rank < rank && b.is_live())
                .collect();
            // All it holds, not its Nodes alone.
            let covered = !better.is_empty()
                && Kind::ALL.into_iter().all(|kind| {
                    r.mirror
                        .iter(kind)
                        .all(|(id, _)| better.iter().any(|b| b.mirror.is_confirmed(kind, id)))
                });
            let covered = covered || r.mirror.is_empty();
            if covered || Self::is_out(r, now, self.limits.lost_after) {
                self.let_go(key);
            }
        }
        self.spare = self.readers.keys().any(|k| !needed.contains(k));
        self.share();
    }

    fn registries_read(&self) -> usize {
        let query = |r: &&Reader| r.mirror.source().api == Api::Query;
        self.readers.values().filter(query).count()
    }

    fn take(&mut self, now: Duration, source: Source) -> u64 {
        let key = self.next_reader;
        self.next_reader += 1;
        let mut config = self.config.clone();
        if source.api == Api::Node {
            config.page_bytes = config.page_bytes.min(self.limits.node_page_bytes);
        }
        let seed = self.seed ^ key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut mirror = Mirror::new(source, config, seed);
        mirror.set_pinned(&self.pinned);
        let reader = Reader {
            mirror,
            rank: Rank::LAST,
            out_since: Some(now),
        };
        self.readers.insert(key, reader);
        key
    }

    fn let_go(&mut self, key: u64) {
        let Some(r) = self.readers.remove(&key) else {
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
        let mut mirror = r.mirror;
        let waiting = mirror.take_events();
        self.overflowed |= waiting.overflowed;
        // What only it had said was there and is not, and what it held.
        let was = waiting
            .changes
            .iter()
            .filter(|(.., c)| *c == Change::Removed)
            .map(|(kind, id, _)| (*kind, *id));
        let new: BTreeSet<(Kind, Uuid)> = waiting
            .changes
            .iter()
            .filter(|(.., c)| *c == Change::Added)
            .map(|(kind, id, _)| (*kind, *id))
            .collect();
        let held = Kind::ALL
            .into_iter()
            .flat_map(|kind| mirror.iter(kind).map(move |(id, _)| (kind, id)))
            .filter(|at| !new.contains(at));
        for at in was.chain(held) {
            if self.gone.len() >= self.config.max_events {
                self.gone.clear();
                self.overflowed = true;
            }
            if self.overflowed {
                break;
            }
            self.gone.insert(at);
        }
    }

    /// Gives each mirror what it may hold from now on: all that is free but
    /// for the others' own parts. Only one is fed at a time, and this is
    /// done after each, so together they never hold more than there is.
    fn share(&mut self) {
        let n = self.readers.len();
        if n == 0 {
            return;
        }
        // The parts: one for each registry read, one for the Nodes
        // together, and one for a registry still to come.
        let registries = self.registries_read();
        let nodes_read = n - registries;
        let slots = (registries + usize::from(nodes_read > 0)).max(1) + 1;
        let part = |whole: usize| whole / 2 / slots;
        let own = |r: &Reader, whole: usize| match r.mirror.source().api {
            Api::Query => part(whole),
            Api::Node => part(whole) / nodes_read.max(1),
        };
        let (max_bytes, max_resources) = (self.config.max_bytes, self.config.max_resources);
        // What nobody else may touch: what each holds, or its part if
        // that is more; and the free part.
        let (mut bytes, mut resources) = (part(max_bytes), part(max_resources));
        for r in self.readers.values() {
            bytes += r.mirror.memory().max(own(r, max_bytes));
            resources += r.mirror.len().max(own(r, max_resources));
        }
        let budgets: Vec<(usize, usize)> = self
            .readers
            .values()
            .map(|r| {
                let of = |held: usize, own: usize, whole: usize, taken: usize| {
                    // Never more than is free, whatever was promised.
                    whole.saturating_sub(taken - held.max(own)).max(held)
                };
                (
                    of(
                        r.mirror.len(),
                        own(r, max_resources),
                        max_resources,
                        resources,
                    ),
                    of(r.mirror.memory(), own(r, max_bytes), max_bytes, bytes),
                )
            })
            .collect();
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
        for ((key, r), (resources, bytes)) in self.readers.iter_mut().zip(budgets) {
            let m = &mut r.mirror;
            let poll_min = match m.source().api {
                Api::Node => node_poll,
                Api::Query => self.config.poll_min,
            };
            m.set_budget(resources, bytes);
            m.set_part(pinned, events, poll_min);
            m.hold_sync(syncing.is_some_and(|s| s != *key));
        }
    }

    // ---- The mirrors' work. ----

    /// After anything that may have changed a mirror's freshness.
    fn after(&mut self, now: Duration, key: u64) {
        let mut turned = false;
        if let Some(r) = self.readers.get_mut(&key) {
            let out = match (r.is_live(), r.out_since) {
                (true, _) => None,
                (false, Some(at)) => Some(at),
                (false, None) => Some(now),
            };
            // (A Node is of the last resort: whether it answers changes
            // nothing for another source.)
            turned = out.is_some() != r.out_since.is_some() && r.mirror.source().api == Api::Query;
            r.out_since = out;
        }
        if turned {
            // Another copy of many resources may be the one shown now.
            self.overflowed |= self.readers.len() > 1;
            self.choose(now);
        } else {
            self.share();
        }
    }

    /// When the choice of sources is next to be looked at again: when
    /// one has been out for as long as matters, and every ten seconds
    /// while one is read that is not needed.
    fn review_at(&self) -> Option<Duration> {
        self.readers
            .values()
            .filter_map(|r| r.out_since)
            .flat_map(|at| [at + self.limits.failover, at + self.limits.lost_after])
            .chain(self.spare.then(|| self.chosen_at + REVIEW))
            .filter(|at| *at > self.chosen_at)
            .min()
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
