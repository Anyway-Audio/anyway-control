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
//!    One that the network's DNS server names comes before those that
//!    announce themselves ([`Found::by_dns`]).
//!    [`Sources::reading`] says which it is, for a screen that offers to
//!    use this one always: that names it.
//! 3. **Nodes are read themselves** when no registry that was found
//!    answers: while there is none, until one has been live for
//!    [`Limits::prove_for`] without a break, and again beside one that has
//!    been out for [`Limits::failover`]. Then what the Nodes had and the
//!    registry has not stays for [`Limits::lost_after`], not confirmed, and
//!    [`Sources::not_in_it`] says how much that is.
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
//! named, or for the Nodes; all of it for the one that was found. A Node
//! keeps what it holds when more are announced, up to an eighth of the
//! whole. What a source that is no longer read had is cut to half of the
//! whole, and yields to Nodes, so that no source can leave the next one
//! without room. One first Grain is
//! asked for at a time, and at most [`Limits::calls`] HTTP calls are out
//! at once.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::net::{IpAddr, SocketAddr};

use super::link::At;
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

/// The most registries kept of those that were found: which of them are
/// listed changes as they are tried.
pub const MAX_FOUND: usize = 1_024;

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
    /// How long a registry that was found must have been live without a
    /// break before it takes the place of Nodes that answer (default 10 s).
    pub prove_for: Duration,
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
            prove_for: Duration::from_secs(10),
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
    /// The network's DNS server names it, at an address that is not one of
    /// a private network: a person has to name it.
    NotPrivate,
    /// It was found before this computer was moved, or may have been, and
    /// not again since: its address may be somebody else's here
    /// ([`registries`](super::registries)).
    AnotherNetwork,
    /// Another one is at that address on another of this computer's network
    /// cards, or the one in use is, and is away: a person has to choose.
    OtherCard,
}

/// A registry that was found, or that a person named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// Its Query API, and the way to it.
    pub addr: At,
    /// Its priority: a lower number is better.
    pub priority: u32,
    /// Why it cannot be used, if the caller knows that already.
    pub not_used: Option<NotUsed>,
    /// A person named it: it is read whatever its priority, and no
    /// registry that is only found is.
    pub named: bool,
    /// The network's own DNS server names it (DNS-SD over unicast DNS). It
    /// is tried before any that only announces itself by multicast,
    /// whatever their priorities (IS-04 v1.3 "Discovery"): somebody runs
    /// that server, and anybody can announce.
    pub by_dns: bool,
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
    /// Where its source was reached, and which way.
    pub from: At,
    /// Why nothing may be taken there.
    pub doubt: Option<Doubt>,
}

/// Who holds resources: one [`Mirror`], or all [`Sources`].
pub trait Holds {
    /// The copy to show of a resource.
    fn find(&self, kind: Kind, id: Uuid) -> Option<Copied<'_>>;

    /// The copy that the source at `from` holds: what goes with a
    /// resource of that source (a Sender's Device).
    fn find_at(&self, from: At, kind: Kind, id: Uuid) -> Option<&Entry>;
}

impl Holds for Mirror {
    fn find(&self, kind: Kind, id: Uuid) -> Option<Copied<'_>> {
        self.get(kind, id).map(|entry| Copied {
            entry,
            from: self.source().addr,
            doubt: (!self.is_current(kind, id)).then_some(Doubt::NotConfirmed),
        })
    }

    fn find_at(&self, from: At, kind: Kind, id: Uuid) -> Option<&Entry> {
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

    fn find_at(&self, from: At, kind: Kind, id: Uuid) -> Option<&Entry> {
        let past = self.past.iter().map(|p| &p.mirror);
        self.shown()
            .map(|r| &r.mirror)
            .chain(past)
            .filter(|m| m.source().addr == from)
            .find_map(|m| m.get(kind, id))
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
type Where = (bool, At);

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
    /// Whether it is live, as far as was looked last; and since when.
    live: bool,
    live_since: Duration,
    /// Since when it has not been live for [`Limits::prove_for`] without a
    /// break: one that answers now and then is out, too.
    out_since: Option<Duration>,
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
        let out = |at| now.saturating_sub(at) >= long;
        !self.is_live() && self.out_since.is_some_and(out)
    }

    /// Whether it has been live for that long without a break.
    fn is_steady(&self, now: Duration, long: Duration) -> bool {
        self.is_live() && now >= self.live_since + long
    }

    fn is_node(&self) -> bool {
        self.mirror.source().api == Api::Node
    }
}

/// What a source held that is read no more: shown until the one in its
/// place has it, or for [`Limits::lost_after`].
#[derive(Clone, Debug)]
struct Past {
    mirror: Mirror,
    since: Duration,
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

/// The parts of `all` for Nodes that hold this much each: even ones; but
/// one that holds more than that keeps it, up to an eighth of all, and the
/// others share what is left. Never more than `all` together.
fn parts(all: usize, held: Vec<usize>) -> Vec<usize> {
    let most = all / 8;
    let keeps: Vec<usize> = held.iter().map(|h| (*h).min(most)).collect();
    let mut order: Vec<usize> = keeps.clone();
    order.sort_unstable_by_key(|h| Reverse(*h));
    // From the one that holds most: whoever has more than an even part of
    // what is left keeps that.
    let (mut left, mut n) = (all, order.len());
    let mut even = left.checked_div(n).unwrap_or(0).min(most);
    for keep in order {
        if keep <= even {
            break;
        }
        left = left.saturating_sub(keep);
        n -= 1;
        even = left.checked_div(n).unwrap_or(0).min(most);
    }
    keeps
        .into_iter()
        .map(|keep| if keep > even { keep } else { even })
        .collect()
}

/// All sources of one program.
#[derive(Clone, Debug)]
pub struct Sources {
    config: Config,
    limits: Limits,
    seed: u64,
    /// All that were found, and those of them that are listed.
    found: Vec<Found>,
    registries: Vec<Found>,
    registries_left_out: usize,
    nodes: Vec<At>,
    nodes_left_out: usize,
    /// The sources read, by a number that is never used again.
    readers: BTreeMap<u64, Reader>,
    next_reader: u64,
    turn: u64,
    /// Of the registries found, when each was last given up.
    given_up: BTreeMap<At, Duration>,
    /// What the registry that was found before this one held. Nothing is
    /// asked of it any more.
    past: Vec<Past>,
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
            found: Vec::new(),
            registries_left_out: 0,
            nodes: Vec::new(),
            nodes_left_out: 0,
            readers: BTreeMap::new(),
            next_reader: 0,
            turn: 0,
            given_up: BTreeMap::new(),
            past: Vec::new(),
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
        let mut sorted: Vec<Found> = found.to_vec();
        sorted.sort_by_key(Self::order);
        sorted.retain(|f| seen.insert(f.addr));
        self.found = sorted;
        self.list();
        self.choose(now);
    }

    /// (One that is both named and found is named.)
    fn order(f: &Found) -> (bool, bool, (bool, u32)) {
        (!f.named, Self::barred(f).is_some(), Self::rank(f))
    }

    /// Which of two that are not tried yet comes first.
    fn rank(f: &Found) -> (bool, u32) {
        (!f.by_dns, f.priority)
    }

    /// Which of those found are listed: named ones; the one that is read,
    /// whatever the others announce; and those not tried yet before those
    /// that did not answer, or sixteen dead ones would keep the right one
    /// out for good. Done again whenever a choice is made, since what was
    /// tried changes and what was found may not.
    fn list(&mut self) {
        let found = &self.found;
        self.given_up
            .retain(|addr, _| found.iter().any(|f| f.addr == *addr));
        let mut all = self.found.clone();
        all.sort_by_key(|f| {
            let usable = Self::barred(f).is_none();
            let read = usable && self.is_read(f.addr);
            let tried = self.given_up.get(&f.addr).copied();
            (!f.named, !read, !usable, tried, Self::rank(f))
        });
        self.registries_left_out = all.len().saturating_sub(MAX_REGISTRIES);
        self.registries.clone_from(&all);
        self.registries.truncate(MAX_REGISTRIES);
        self.registries.sort_by_key(Self::order);
        // (What a network can announce is bounded; a caller's list, too.)
        all.truncate(MAX_FOUND);
        self.found = all;
    }

    /// The Nodes that announce themselves now: the first [`MAX_NODES`].
    pub fn set_nodes(&mut self, now: Duration, found: &[At]) {
        let mut seen = BTreeSet::new();
        let one_each: Vec<At> = found.iter().filter(|a| seen.insert(**a)).copied().collect();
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

    /// What the registry at this address is to this program now.
    pub fn standing(&self, addr: SocketAddr) -> Option<Standing> {
        self.registries()
            .find(|(f, _)| f.addr == addr)
            .map(|(_, standing)| standing)
    }

    /// The registry that is read of those that were found, with none
    /// named: for a screen that says which it is, and offers to use this
    /// one always.
    pub fn reading(&self) -> Option<Found> {
        self.registries()
            .find(|(f, standing)| !f.named && matches!(standing, Standing::Read(_)))
            .map(|(f, _)| f)
    }

    /// Others that were found in the same way as the one that is read, with
    /// its priority:
    /// the devices may be split between them, since Nodes choose among
    /// equals at random. For one warning.
    pub fn others_like_it(&self) -> Vec<At> {
        let Some(reading) = self.reading() else {
            return Vec::new();
        };
        self.registries()
            .filter(|(f, s)| *s == Standing::StandingBy && Self::rank(f) == Self::rank(&reading))
            .map(|(f, _)| f.addr)
            .collect()
    }

    fn is_read(&self, addr: At) -> bool {
        self.reader_of(Source {
            api: Api::Query,
            addr,
        })
        .is_some()
    }

    /// The registry that was found and is tried now: it has not been live
    /// yet, and nothing of it is in the list.
    pub fn trying(&self) -> Option<At> {
        let mut readers = self.readers.values();
        let r = readers.find(|r| !r.shown)?;
        Some(r.mirror.source().addr)
    }

    /// Whether Nodes are to be read themselves at `now`, if any announce
    /// themselves: for whoever browses for them.
    pub fn wants_nodes(&self, now: Duration) -> bool {
        self.named().next().is_none() && !self.found_answers(now)
    }

    /// Whether the registry that was found answers, so that no Nodes are
    /// needed: against Nodes that answer it must have proved itself.
    fn found_answers(&self, now: Duration) -> bool {
        let nodes = self.has_live_nodes();
        self.readers.values().any(|r| {
            let answers = if nodes {
                r.is_steady(now, self.limits.prove_for)
            } else {
                !r.is_out(now, self.limits.failover)
            };
            r.found && r.shown && r.was_live && answers
        })
    }

    fn has_live_nodes(&self) -> bool {
        self.readers.values().any(|r| r.is_node() && r.is_live())
    }

    /// How many Devices were there before the registry that is read now
    /// took over, and are not in it: for a screen that says "Now reading
    /// ..., N devices seen before are not in it", and offers to name a
    /// registry instead. They are in the list for
    /// [`Limits::lost_after`], not confirmed.
    pub fn not_in_it(&self) -> usize {
        let before: BTreeSet<Uuid> = self
            .past
            .iter()
            .flat_map(|p| p.mirror.iter(Kind::Device).map(|(id, _)| id))
            .collect();
        let is_in = |id: &Uuid| {
            self.shown()
                .any(|r| r.mirror.get(Kind::Device, *id).is_some())
        };
        before.iter().filter(|id| !is_in(id)).count()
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
        // source; a device's own word before a registry's; then the
        // newest, and the first in their order. (Which
        // of two confirmed ones is shown is no choice between them: when
        // they differ in anything that counts, that is a conflict.)
        let best = copies.iter().max_by_key(|(r, e)| {
            let confirmed = r.mirror.is_current(kind, id);
            (confirmed, r.is_node(), e.version, Reverse(r.place))
        });
        let Some((r, entry)) = best else {
            let had = self.past.iter().map(|p| &p.mirror);
            let had = had.filter_map(|m| Some((m, m.get(kind, id)?)));
            let (mirror, entry) = had.max_by_key(|(_, e)| e.version)?;
            return Some(Seen {
                entry,
                source: mirror.source(),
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
                // (A registry beside Nodes is behind them, or new.)
                .filter(|(other, _)| other.is_node() == r.is_node())
                .find(|(other, e)| own.differs(&Said::read(&other.mirror, kind, e, devices)))
                .map(|(other, _)| Conflict {
                    shown: r.mirror.source().addr.addr,
                    other: other.mirror.source().addr.addr,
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
        let past = self.past.iter().map(|p| (None, &p.mirror));
        let mut rest: Vec<_> = self
            .shown()
            .map(|r| (Some(r), &r.mirror))
            .chain(past)
            .map(|(r, m)| (r, m.iter(kind).peekable()))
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
                if let (Some((_, e)), Some(r)) = (it.next(), *r) {
                    copies.push((r, e));
                }
                if let Some((after, _)) = it.peek() {
                    heads.push(Reverse((*after, n)));
                }
            }
            Some((id, self.join(kind, id, copies, &mut devices)?))
        })
    }

    /// All that is held: of the sources read, and of those before.
    fn holding(&self) -> impl Iterator<Item = &Mirror> {
        let past = self.past.iter().map(|p| &p.mirror);
        self.readers.values().map(|r| &r.mirror).chain(past)
    }

    /// The memory all that is held takes ([`Mirror::memory`]), and how
    /// many copies of resources that is.
    pub fn held(&self) -> (usize, usize) {
        self.holding().fold((0, 0), |(memory, count), m| {
            (memory + m.memory(), count + m.len())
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
            let mut past = self.past.iter();
            past.any(|p| p.mirror.get(kind, id).is_some())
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
                let past = self.past.iter().map(|p| &p.mirror);
                let holding = self
                    .shown()
                    .map(|r| &r.mirror)
                    .chain(past)
                    .filter(|m| m.get(kind, id).is_some())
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
    fn one_found(&self, now: Duration) -> Option<At> {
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
        let chance = |addr: &At| {
            use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
            BuildHasherDefault::<DefaultHasher>::default().hash_one((self.seed, addr))
        };
        let current = read.map(|(addr, _)| addr);
        usable()
            .filter(|f| Some(f.addr) != current)
            .min_by_key(|f| (self.given_up.get(&f.addr), Self::rank(f), chance(&f.addr)))
            .map(|f| f.addr)
            .or(current)
    }

    /// What is to be read now.
    fn wanted(&self, now: Duration) -> Vec<Source> {
        let query = |addr: At| Source {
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
        self.list();
        // One that was found is in the list from when it is live; where
        // Nodes answer, from when it has proved itself.
        let nodes = self.has_live_nodes();
        let prove_for = self.limits.prove_for;
        let mut appear = Vec::new();
        for (k, r) in &mut self.readers {
            let steady = r.is_steady(now, prove_for);
            if steady {
                r.out_since = None;
            }
            if !r.shown && r.is_live() && (steady || !nodes) {
                r.shown = true;
                appear.push(*k);
            }
        }
        for k in appear {
            self.appears(k);
        }
        let answers = self.found_answers(now);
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
            // What is replaced by a registry that was found (the one before
            // it, or the Nodes) is shown until that one has it. Of any
            // other nothing stays.
            let replaced = one_found
                && self
                    .readers
                    .get(&k)
                    .is_some_and(|r| r.found || (answers && r.is_node()));
            self.stop(now, k, replaced);
        }
        if !one_found {
            self.forget(|_| true);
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
        // The one in their place has been there long enough: what it does
        // not have is gone. What Nodes had goes in that time in any case:
        // if they are read again, they are there themselves.
        let lost_after = self.limits.lost_after;
        let live_since = self
            .readers
            .values()
            .filter(|r| r.found && r.shown && r.is_live())
            .map(|r| r.live_since)
            .max();
        self.forget(|p| {
            let settled = live_since.is_some_and(|at| now >= at.max(p.since) + lost_after);
            settled || (p.mirror.source().api == Api::Node && now >= p.since + lost_after)
        });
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
            live: false,
            live_since: now,
            out_since: Some(now),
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
            if !r.is_node() {
                self.given_up.insert(r.mirror.source().addr, now);
            }
            if !r.was_live {
                // It never had a whole list: what was there before it
                // stays.
                return;
            }
            // (What the same source had longer ago is no more than this.)
            let source = r.mirror.source();
            self.forget(|p| p.mirror.source() == source);
            self.past.push(Past {
                mirror: r.mirror,
                since: now,
            });
        }
    }

    /// Lets go of what sources before held.
    fn forget(&mut self, which: impl Fn(&Past) -> bool) {
        let (gone, stays) = std::mem::take(&mut self.past).into_iter().partition(&which);
        self.past = stays;
        let gone: Vec<Past> = gone;
        for p in gone {
            self.touch_past(&p.mirror);
        }
    }

    /// What is held of a source before may be gone.
    fn touch_past(&mut self, mirror: &Mirror) {
        for (kind, id) in Self::ids(mirror, self.config.max_events) {
            self.touch(kind, id, |t| t.told |= !t.new_in_past);
        }
    }

    /// No more than this is of sources before.
    fn trim_past(&mut self, bytes: usize, count: usize) {
        let (b, c) = Self::sum(self.past.iter().map(|p| &p.mirror));
        if b <= bytes && c <= count {
            return;
        }
        let n = self.past.len();
        let mut past = std::mem::take(&mut self.past);
        for p in &mut past {
            self.touch_past(&p.mirror);
            p.mirror.cut(bytes / n, count / n);
        }
        self.past = past;
    }

    /// The memory and the number of resources that these hold.
    fn sum<'a>(mirrors: impl Iterator<Item = &'a Mirror>) -> (usize, usize) {
        mirrors.fold((0, 0), |(bytes, count), m| {
            (bytes + m.memory(), count + m.len())
        })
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

    /// Gives each mirror its part of what all together may hold.
    ///
    /// Registries: an even one of all but what sources before still hold;
    /// what one holds beyond that is put out, and counted. Nodes: an even
    /// one, too, but none loses what it holds because more are announced:
    /// one with more than its part keeps it, up to an eighth of the whole,
    /// and the others share the rest. A registry beside Nodes, and what
    /// sources before held, have what the Nodes leave.
    fn share(&mut self) {
        let n = self.readers.len();
        if n == 0 {
            return;
        }
        let (all_bytes, all_count) = (self.config.max_bytes, self.config.max_resources);
        let nodes: Vec<u64> = self
            .readers
            .iter()
            .filter(|(_, r)| r.is_node())
            .map(|(k, _)| *k)
            .collect();
        let of_nodes = self.readers.values().filter(|r| r.is_node());
        let held: Vec<(usize, usize)> = of_nodes
            .map(|r| (r.mirror.memory(), r.mirror.len()))
            .collect();
        let bytes = parts(all_bytes, held.iter().map(|h| h.0).collect());
        let counts = parts(all_count, held.iter().map(|h| h.1).collect());
        let theirs = held.iter().zip(bytes.iter().zip(&counts));
        // (What each will hold when it is held to its part.)
        let theirs = theirs.fold((0, 0), |(b, c), (h, part)| {
            (b + h.0.min(*part.0), c + h.1.min(*part.1))
        });
        let mut budgets: BTreeMap<u64, (usize, usize)> = nodes
            .into_iter()
            .zip(bytes.into_iter().zip(counts))
            .collect();
        let left = (
            all_bytes.saturating_sub(theirs.0),
            all_count.saturating_sub(theirs.1),
        );
        self.trim_past(left.0.min(all_bytes / 2), left.1.min(all_count / 2));
        let past = Self::sum(self.past.iter().map(|p| &p.mirror));
        let registries = n - budgets.len();
        for (key, _) in self.readers.iter().filter(|(_, r)| !r.is_node()) {
            let part = |left: usize, past: usize| left.saturating_sub(past) / registries;
            budgets.insert(*key, (part(left.0, past.0), part(left.1, past.1)));
        }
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
            let (bytes, count) = budgets.get(key).copied().unwrap_or_default();
            m.set_budget(count, bytes);
            m.cut(bytes, count);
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
        if live != r.live {
            r.live = live;
            if live {
                r.live_since = now;
            } else {
                r.out_since.get_or_insert(now);
            }
            r.was_live |= live;
            let found = r.found;
            if r.shown {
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
        let limits = &self.limits;
        let of_registries = self.readers.values().filter(|r| !r.is_node());
        let turns = of_registries.filter_map(|r| {
            let out = r.out_since?;
            if r.is_live() {
                return Some(r.live_since + limits.prove_for);
            }
            let tried = out + limits.try_for;
            let first = !r.was_live && tried > self.chosen_at;
            Some(if first { tried } else { out + limits.failover })
        });
        let live = self.readers.values().filter(|r| r.found && r.is_live());
        let live_since = live.map(|r| r.live_since).max();
        let settled = self.past.iter().filter_map(|p| {
            let node = p.mirror.source().api == Api::Node;
            let from = live_since.map(|at| at.max(p.since));
            Some(from.or(node.then_some(p.since))? + limits.lost_after)
        });
        turns.chain(settled).filter(|at| *at > self.chosen_at).min()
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

    /// The address a call is to be made to, and the way: its source's.
    pub fn addr_of(&self, id: CallId) -> Option<At> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_of_nodes_are_never_more_than_all_and_take_nothing_away() {
        assert_eq!(parts(800, vec![]), Vec::<usize>::new());
        assert_eq!(parts(800, vec![0]), [100], "an eighth, and no more");
        assert_eq!(parts(800, vec![0; 16]), [50; 16]);
        assert_eq!(parts(800, vec![500, 0]), [100, 100]);
        let mut x = 1u64;
        let mut below = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for _ in 0..20_000 {
            let all = 1 + below(5_000);
            // What was held within the bound: each took from what was left.
            let mut left = all;
            let held: Vec<usize> = (0..below(40))
                .map(|_| {
                    let one = below(left + 1).min(all / 8);
                    left -= one;
                    one
                })
                .collect();
            let got = parts(all, held.clone());
            assert!(got.iter().sum::<usize>() <= all, "{all} {held:?} {got:?}");
            for (part, had) in got.iter().zip(&held) {
                assert!(part >= had && *part <= all / 8, "{all} {held:?} {got:?}");
            }
        }
    }
}
