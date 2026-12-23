// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Several sources at once: the registries of a network by priority,
//! and its Nodes themselves where no registry can be read, joined into
//! one list. No I/O and no clock, driven as a [`Mirror`] is.
//!
//! # Which sources are read
//!
//! - The registries of the best priority. The others stand by
//!   ([`Standing::StandingBy`]). Two of one priority are both read,
//!   since Nodes choose between them at random; [`Sources::split`] says
//!   so, for one warning.
//! - When none of those has been live for [`Limits::failover`], the next
//!   priority is read too, and after the last one the Nodes themselves.
//! - A source once read, of a priority that is no longer needed, is let
//!   go only when every Node it holds is held by a better source that is
//!   live. A Node that went to a second registry when the first failed
//!   stays there when the first comes back, and must not vanish here.
//!
//! What is not in the lists the caller gives ([`Sources::set_registries`],
//! [`Sources::set_nodes`]) is let go at once.
//!
//! # One list
//!
//! Resources are joined by ID. The copy with the newest `version` is the
//! one shown; at a tie, the one of the better source. A resource is gone
//! only when it is gone from every source that held it.
//!
//! # One budget
//!
//! All mirrors together hold what one alone may ([`Config::max_bytes`],
//! [`Config::max_resources`], [`Config::pinned_bytes`],
//! [`Config::max_events`]): each may grow into all that is free, first
//! come first served.
//! One first Grain is asked for at a time, and at most
//! [`Limits::calls`] HTTP calls are out at once.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use core::cmp::Reverse;

use super::mirror::{
    Api, Call, CallId, Change, Closed, Config, Entry, Events, Freshness, Mirror, Outcome, SocketId,
    Source, MAX_PINNED,
};
use super::Kind;
use crate::id::Uuid;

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
    /// A person named it: its priority is no reason not to use it.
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
}

/// Who holds resources: one [`Mirror`], or all [`Sources`].
pub trait Holds {
    /// The copy to show of a resource, and where its source was reached.
    fn find(&self, kind: Kind, id: Uuid) -> Option<(&Entry, SocketAddr)>;
}

impl Holds for Mirror {
    fn find(&self, kind: Kind, id: Uuid) -> Option<(&Entry, SocketAddr)> {
        self.get(kind, id).map(|e| (e, self.source().addr))
    }
}

impl Holds for Sources {
    fn find(&self, kind: Kind, id: Uuid) -> Option<(&Entry, SocketAddr)> {
        self.get(kind, id).map(|s| (s.entry, s.source.addr))
    }
}

/// How good a source is: registries by priority, then Nodes; the first
/// found first.
type Rank = (u64, usize);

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
            gone: BTreeSet::new(),
            chosen_at: Duration::ZERO,
            spare: false,
            overflowed: false,
        }
    }

    /// The registries there are now, in the order found: the first
    /// [`MAX_REGISTRIES`] are taken, one for each address. One that is
    /// in the list no more is let go at once, so a caller that browses
    /// keeps one whose announcement ended for as long as it is still
    /// live.
    pub fn set_registries(&mut self, now: Duration, found: &[Found]) {
        let mut seen = BTreeSet::new();
        let one_each: Vec<Found> = found
            .iter()
            .filter(|f| seen.insert(f.addr))
            .copied()
            .collect();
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
        // The newest version, then the better source.
        let (r, entry) = copies.max_by_key(|(r, e)| (e.version, Reverse(r.rank)))?;
        Some(Seen {
            entry,
            source: r.mirror.source(),
            confirmed: r.is_live() && r.mirror.is_confirmed(kind, id),
        })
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
            let same = |g: &&Found| Self::barred(g).is_none() && g.priority == f.priority;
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
        let mut by: BTreeMap<u32, Vec<(Source, Rank)>> = BTreeMap::new();
        for (n, f) in self.registries.iter().enumerate() {
            if self.not_used(f).is_none() {
                let source = Source {
                    api: Api::Query,
                    addr: f.addr,
                };
                let rank = (u64::from(f.priority), n);
                by.entry(f.priority).or_default().push((source, rank));
            }
        }
        let mut levels: Vec<_> = by.into_values().collect();
        let nodes = self.nodes.iter().enumerate();
        levels.push(
            nodes
                .map(|(n, addr)| {
                    let source = Source {
                        api: Api::Node,
                        addr: *addr,
                    };
                    (source, (u64::MAX, n))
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
            let better = |id: Uuid| {
                self.readers
                    .values()
                    .any(|b| b.rank < rank && b.is_live() && b.mirror.is_confirmed(Kind::Node, id))
            };
            let covered = r.mirror.iter(Kind::Node).all(|(id, _)| better(id));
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
            rank: (u64::MAX, usize::MAX),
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

    /// Gives each mirror what it holds and all that is free. Only one is
    /// fed at a time, and this is done after each, so together they
    /// never hold more than there is.
    fn share(&mut self) {
        let n = self.readers.len();
        if n == 0 {
            return;
        }
        let (memory, count) = self.held();
        let bytes = self.config.max_bytes.saturating_sub(memory);
        let resources = self.config.max_resources.saturating_sub(count);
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
            m.set_budget(m.len() + resources, m.memory() + bytes);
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
