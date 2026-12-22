// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A copy of what one source holds: a registry's Query API, or one
//! Node's Node API (IS-04 "Behaviour: Querying", "Subscriptions",
//! "WebSocket Messages", "Pagination"; "Node API" for peer-to-peer).
//!
//! It has no I/O and no clock. The caller drives it:
//!
//! ```text
//! loop {
//!     while let Some(call) = mirror.poll(now) { start it }
//!     an HTTP call ended        -> mirror.answer(now, id, outcome)
//!     a WebSocket opened        -> mirror.opened(now, socket)
//!     a WebSocket text message  -> mirror.grain(now, socket, text)
//!     a WebSocket closed        -> mirror.closed(now, socket, why)
//!     for change in mirror.take_events() { show it }
//!     sleep until mirror.wake_at(), or until one of the above
//! }
//! ```
//!
//! # Two ways to stay current
//!
//! **Subscribed** (a registry): one subscription for each kind of
//! resource. The first Grain on each WebSocket holds everything of its
//! kind and replaces what was held; each later Grain is applied as it
//! comes. When every kind has had its first Grain the mirror is
//! [`Freshness::Live`].
//!
//! **Polled** (a Node's Node API, which has no subscriptions; a registry
//! that has none either; and a registry whose Grain is larger than this
//! mirror takes): every resource is read again, page by page, and what
//! was not seen is removed. A walk never overlaps the next: the next
//! begins after the last has ended, by an interval that grows with how
//! long the walk took and how many bytes it read ([`Config::poll_min`]).
//!
//! # Stale
//!
//! When a call fails, a WebSocket closes or a Grain cannot be read, what
//! is held is kept and the mirror says so: [`Freshness::Stale`], with
//! the reason and since when. It then starts again from nothing held as
//! true (a full sync), after a backoff that doubles from
//! [`Config::backoff_first`] to [`Config::backoff_max`]. It is `Live`
//! again only when a whole sync has succeeded.
//!
//! # What the source cannot do
//!
//! Everything a source sends is untrusted. The bounds are in [`Config`]:
//! the bytes of each answer and each Grain (enforced by the caller while
//! reading, from the limit each [`Call`] carries, and checked again
//! here); how many resources and bytes are held, and the bytes of one
//! resource (what is over is left out and counted,
//! [`Mirror::left_out`]); how many pages one walk reads, each of which
//! must move on; where a `ws_href` may point (the source's own address,
//! scheme `ws`, an address literal: no name is ever looked up, and no
//! `Link` header is followed); how many changes are held for the caller
//! (merged for each resource; past the bound the caller is told to read
//! the whole store again). Labels are cut and cleaned of control
//! characters before they are given out.

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::ops::Bound;
use std::time::Duration;

use serde_json::Value;

use super::Kind;
use crate::id::Uuid;
use crate::tai::TaiTime;

/// The bounds of a mirror.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The most resources held (default 65,536, as the registry's own).
    pub max_resources: usize,
    /// The most bytes of JSON text held (default 64 MiB).
    pub max_bytes: usize,
    /// The most bytes of one resource (default 256 KiB).
    pub max_resource_bytes: usize,
    /// How many resources a page asks for (default 100).
    pub page_limit: usize,
    /// The most pages read of one kind in one walk (default 2,048).
    pub max_pages: usize,
    /// The most bytes of one page (default 1 MiB).
    pub page_bytes: usize,
    /// The most bytes of one Grain (default 1 MiB). A registry whose
    /// Grain is larger is polled instead.
    pub grain_bytes: usize,
    /// The most bytes of the answer to a subscription request (default
    /// 16 KiB).
    pub subscription_bytes: usize,
    /// How long one HTTP call may take, and the opening of a WebSocket
    /// (default 5 s).
    pub call_timeout: Duration,
    /// How long after a WebSocket opens its first Grain may take
    /// (default 30 s).
    pub sync_timeout: Duration,
    /// The least time between the end of one walk and the start of the
    /// next (default 5 s). The interval used is the greatest of this,
    /// ten times what the last walk took, and the time the last walk's
    /// bytes take at [`Config::poll_bytes_per_sec`]; at most
    /// [`Config::poll_max`].
    pub poll_min: Duration,
    /// The most time between two walks (default 5 min).
    pub poll_max: Duration,
    /// The rate, in bytes a second, that polling stays under on average
    /// (default 256 KiB/s).
    pub poll_bytes_per_sec: usize,
    /// The first backoff after a failure (default 1 s).
    pub backoff_first: Duration,
    /// The longest backoff (default 64 s).
    pub backoff_max: Duration,
    /// The most changes held for [`Mirror::take_events`] (default
    /// 4,096). Past it they are dropped and [`Events::overflowed`] is
    /// set.
    pub max_events: usize,
    /// `max_update_rate_ms` asked of a subscription (default 100).
    pub max_update_rate_ms: u32,
    /// The most characters of a label given out (default 64).
    pub label_chars: usize,
    /// The most resources looked at for removal in one [`Mirror::poll`]
    /// (default 1,024): the rest at the next.
    pub sweep_budget: usize,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            max_resources: 65_536,
            max_bytes: 64 << 20,
            max_resource_bytes: 256 << 10,
            page_limit: 100,
            max_pages: 2_048,
            page_bytes: 1 << 20,
            grain_bytes: 1 << 20,
            subscription_bytes: 16 << 10,
            call_timeout: Duration::from_secs(5),
            sync_timeout: Duration::from_secs(30),
            poll_min: Duration::from_secs(5),
            poll_max: Duration::from_secs(300),
            poll_bytes_per_sec: 256 << 10,
            backoff_first: Duration::from_secs(1),
            backoff_max: Duration::from_secs(64),
            max_events: 4_096,
            max_update_rate_ms: 100,
            label_chars: 64,
            sweep_budget: 1_024,
        }
    }
}

/// Which API a source is read through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    /// A registry's Query API, v1.3.
    Query,
    /// One Node's Node API, v1.3 (peer-to-peer).
    Node,
}

/// Where a mirror reads from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    /// The API.
    pub api: Api,
    /// Its address: a literal, as found by discovery or given by a
    /// person. Every call goes there, and a WebSocket to the same
    /// address only.
    pub addr: SocketAddr,
}

/// An HTTP call, numbered by the mirror.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CallId(pub u64);

/// A WebSocket, numbered by the mirror.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SocketId(pub u64);

/// Something for the caller to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// Make an HTTP request to the source's address and give the result
    /// to [`Mirror::answer`]. No redirect is followed.
    Http {
        /// Its number.
        id: CallId,
        /// `GET` or `POST`.
        method: &'static str,
        /// The request target, from `/x-nmos/...`.
        target: String,
        /// The JSON body of a `POST`.
        body: Option<Vec<u8>>,
        /// The most bytes of answer body to read: one more is
        /// [`Failure::TooLarge`].
        limit: usize,
        /// The time for the whole call: past it, [`Failure::Timeout`].
        timeout: Duration,
    },
    /// Open a WebSocket and tell [`Mirror::opened`], then give each text
    /// message to [`Mirror::grain`]; when it ends or cannot be opened,
    /// [`Mirror::closed`].
    Open {
        /// Its number.
        socket: SocketId,
        /// Where: the source's own IP address.
        addr: SocketAddr,
        /// The request target.
        target: String,
        /// The most bytes of one message: a larger one closes the
        /// socket with [`Closed::TooLarge`], unread.
        message_limit: usize,
        /// The time to open it.
        timeout: Duration,
    },
    /// Close a WebSocket. Nothing more is to be told about it.
    Close {
        /// Which.
        socket: SocketId,
    },
}

/// Why a call has no answer.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No connection could be made.
    NoConnection,
    /// The call's time ran out.
    Timeout,
    /// The answer was larger than the call's limit.
    TooLarge,
    /// The answer was not HTTP, or was cut short.
    Unreadable,
}

/// The answer to an HTTP call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpAnswer {
    /// The status.
    pub status: u16,
    /// The `X-Paging-Until` header, if any.
    pub paging_until: Option<String>,
    /// The body.
    pub body: Vec<u8>,
}

/// What came of an HTTP call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// An answer, whatever its status.
    Answer(HttpAnswer),
    /// None.
    Failed(Failure),
}

/// Why a WebSocket ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    /// A message was larger than the limit given in [`Call::Open`].
    TooLarge,
    /// Anything else: it could not be opened, the peer closed it, it
    /// went silent, the connection failed.
    Other,
}

/// What is wrong with a `ws_href`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkFault {
    /// Its scheme is not `ws` (this crate has no TLS).
    NotWs,
    /// Its host is not an IP address literal: no name is looked up.
    NotAnAddress,
    /// It points at another address than the source's own.
    Elsewhere,
    /// Its path is empty, too long, or holds a control character.
    BadPath,
}

/// Why a mirror is not live.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaleReason {
    /// A call had no answer.
    Call(Failure),
    /// A call was answered with this status.
    Status(u16),
    /// An answer was not the JSON it should be.
    BadAnswer,
    /// The registry's `ws_href` was not used.
    Link(LinkFault),
    /// A WebSocket closed.
    SocketClosed,
    /// A Grain was not the JSON it should be.
    BadGrain,
    /// A WebSocket opened and its first Grain did not come in time.
    NoFirstGrain,
    /// A page did not move on from the one before.
    PagingStuck,
    /// One kind had more pages than [`Config::max_pages`].
    TooManyPages,
    /// The mirror changed from subscribing to polling, and has not yet
    /// read everything again.
    ChangingToPolling,
}

/// Whether what is held is what the source holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// The first sync has not finished: what is held is part of it.
    Syncing,
    /// Everything was read, and every change since has been applied (or,
    /// when polled, the last walk succeeded).
    Live,
    /// What is held is old.
    Stale {
        /// When it was last live (the monotonic time given to the
        /// mirror); `None` if it never was.
        since: Option<Duration>,
        /// What went wrong last.
        reason: StaleReason,
    },
}

/// Why a mirror polls.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolledWhy {
    /// The source is a Node API: it has no subscriptions.
    NodeApi,
    /// The registry has no subscriptions (404, 405 or 501 to the
    /// request for one).
    NoSubscriptions,
    /// A Grain was larger than [`Config::grain_bytes`].
    GrainTooLarge,
}

/// How a mirror stays current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// By subscriptions.
    Subscribed,
    /// By reading everything again.
    Polled(PolledWhy),
}

/// One resource held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The resource as compact JSON text, as the source gave it.
    pub text: String,
    /// Its `label`, cut to [`Config::label_chars`], control characters
    /// replaced by spaces: fit to show.
    pub label: String,
    /// Its `version`, if it has one that reads.
    pub version: Option<TaiTime>,
    seen: u64,
}

/// What happened to a resource since the caller last asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// It is new.
    Added,
    /// Its JSON changed.
    Changed,
    /// It is gone.
    Removed,
}

/// The changes since the caller last asked, merged for each resource.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Events {
    /// One for each resource that changed, in the order of kind and ID.
    pub changes: Vec<(Kind, Uuid, Change)>,
    /// More changed than [`Config::max_events`]: `changes` is empty and
    /// the caller reads the whole store again.
    pub overflowed: bool,
}

/// The last finished walk of a polled mirror.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkStats {
    /// How long it took.
    pub took: Duration,
    /// The bytes of its answers.
    pub bytes: usize,
    /// How many calls it made.
    pub calls: usize,
    /// How long after its end the next begins.
    pub next_in: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sub {
    Idle,
    Posting(CallId),
    Opening(SocketId),
    /// Open; the first Grain is due by the deadline.
    Syncing(SocketId, Duration),
    Live(SocketId),
}

impl Sub {
    fn socket(self) -> Option<SocketId> {
        match self {
            Sub::Opening(s) | Sub::Syncing(s, _) | Sub::Live(s) => Some(s),
            Sub::Idle | Sub::Posting(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
struct Walk {
    started: Duration,
    /// Index into [`Kind::ALL`].
    kind: usize,
    since: TaiTime,
    /// Pages read of this kind.
    pages: usize,
    bytes: usize,
    calls: usize,
    call: Option<CallId>,
}

#[derive(Clone, Debug)]
struct Sweep {
    kind: Kind,
    /// Entries seen before this generation go.
    generation: u64,
    after: Option<Uuid>,
}

/// The mirror of one source.
#[derive(Clone, Debug)]
pub struct Mirror {
    source: Source,
    config: Config,
    store: [BTreeMap<Uuid, Entry>; 6],
    bytes: usize,
    count: usize,
    left_out: usize,
    malformed: usize,
    /// The generation each kind's entries are marked with now.
    generation: [u64; 6],
    next_generation: u64,
    mode: Mode,
    freshness: Freshness,
    subs: [Sub; 6],
    walk: Option<Walk>,
    next_walk: Duration,
    last_walk: Option<WalkStats>,
    sweeps: VecDeque<Sweep>,
    queue: VecDeque<Call>,
    next_id: u64,
    backoff: Duration,
    retry_at: Option<Duration>,
    rng: u64,
    events: BTreeMap<(Kind, Uuid), Change>,
    overflowed: bool,
}

fn clean_label(value: &Value, chars: usize) -> String {
    value
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(chars)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Whether two addresses are the same host (an IPv4 address and its
/// IPv4-mapped IPv6 form are).
fn same_host(a: IpAddr, b: IpAddr) -> bool {
    let plain = |ip: IpAddr| match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    };
    plain(a) == plain(b)
}

/// Reads a `ws_href` and lets it through only if it is `ws://` at an IP
/// address literal that is `own`'s. Gives the address to connect to (the
/// literal's port, 80 if none) and the request target.
pub fn check_ws_href(href: &str, own: IpAddr) -> Result<(SocketAddr, String), LinkFault> {
    let rest = href
        .get(..5)
        .filter(|scheme| scheme.eq_ignore_ascii_case("ws://"))
        .map(|_| &href[5..])
        .ok_or(LinkFault::NotWs)?;
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    // An address literal with an optional port, and nothing else: no
    // user, no name.
    let addr: SocketAddr = match authority.parse::<SocketAddr>() {
        Ok(addr) => addr,
        Err(_) => {
            let host = authority
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .filter(|h| h.contains(':'))
                .unwrap_or(authority);
            let ip: IpAddr = host.parse().map_err(|_| LinkFault::NotAnAddress)?;
            if ip.is_ipv6() != authority.starts_with('[') {
                return Err(LinkFault::NotAnAddress);
            }
            SocketAddr::new(ip, 80)
        }
    };
    if !same_host(addr.ip(), own) {
        return Err(LinkFault::Elsewhere);
    }
    if path.is_empty()
        || path.len() > 1_024
        || path.chars().any(|c| c.is_control() || c == ' ' || c == '#')
    {
        return Err(LinkFault::BadPath);
    }
    Ok((addr, path.to_string()))
}

impl Mirror {
    /// A mirror of `source`, holding nothing. `seed` varies the backoff
    /// between mirrors (any number; zero is taken as one).
    pub fn new(source: Source, config: Config, seed: u64) -> Mirror {
        let mode = match source.api {
            Api::Query => Mode::Subscribed,
            Api::Node => Mode::Polled(PolledWhy::NodeApi),
        };
        Mirror {
            source,
            backoff: config.backoff_first,
            config,
            store: Default::default(),
            bytes: 0,
            count: 0,
            left_out: 0,
            malformed: 0,
            generation: [0; 6],
            next_generation: 1,
            mode,
            freshness: Freshness::Syncing,
            subs: [Sub::Idle; 6],
            walk: None,
            next_walk: Duration::ZERO,
            last_walk: None,
            sweeps: VecDeque::new(),
            queue: VecDeque::new(),
            next_id: 1,
            retry_at: None,
            rng: seed | 1,
            events: BTreeMap::new(),
            overflowed: false,
        }
    }

    /// The source.
    pub fn source(&self) -> Source {
        self.source
    }

    /// The bounds.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Whether what is held is what the source holds.
    pub fn freshness(&self) -> Freshness {
        self.freshness
    }

    /// How the mirror stays current.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// One resource.
    pub fn get(&self, kind: Kind, id: Uuid) -> Option<&Entry> {
        self.store[kind.index()].get(&id)
    }

    /// The resources of one kind, by ID.
    pub fn iter(&self, kind: Kind) -> impl Iterator<Item = (Uuid, &Entry)> {
        self.store[kind.index()].iter().map(|(id, e)| (*id, e))
    }

    /// How many resources are held.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether nothing is held.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The bytes of JSON text held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many times a resource was left out because the mirror was
    /// full or the resource too large, since the last sync began. Not
    /// zero means: the source holds more than is shown.
    pub fn left_out(&self) -> usize {
        self.left_out
    }

    /// How many items were skipped because they had no readable ID,
    /// since the last sync began.
    pub fn malformed(&self) -> usize {
        self.malformed
    }

    /// The last finished walk, when polled.
    pub fn last_walk(&self) -> Option<WalkStats> {
        self.last_walk
    }

    /// The changes since this was last called.
    pub fn take_events(&mut self) -> Events {
        let overflowed = std::mem::take(&mut self.overflowed);
        let changes = std::mem::take(&mut self.events)
            .into_iter()
            .map(|((kind, id), change)| (kind, id, change))
            .collect();
        Events {
            changes,
            overflowed,
        }
    }

    fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn note(&mut self, kind: Kind, id: Uuid, change: Change) {
        if self.overflowed {
            return;
        }
        let key = (kind, id);
        let merged = match (self.events.get(&key), change) {
            (None, c) => Some(c),
            (Some(Change::Added), Change::Removed) => None,
            (Some(Change::Added), _) => Some(Change::Added),
            (Some(Change::Removed), Change::Added) => Some(Change::Changed),
            (Some(Change::Removed), c) => Some(c),
            (Some(Change::Changed), Change::Removed) => Some(Change::Removed),
            (Some(Change::Changed), _) => Some(Change::Changed),
        };
        match merged {
            Some(c) => {
                if !self.events.contains_key(&key) && self.events.len() >= self.config.max_events {
                    self.events.clear();
                    self.overflowed = true;
                    return;
                }
                self.events.insert(key, c);
            }
            None => {
                self.events.remove(&key);
            }
        }
    }

    /// Takes one resource as the source gave it.
    fn upsert(&mut self, kind: Kind, value: &Value) {
        let Some(id) = value
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<Uuid>().ok())
        else {
            self.malformed += 1;
            return;
        };
        if !value.is_object() {
            self.malformed += 1;
            return;
        }
        let text = value.to_string();
        let generation = self.generation[kind.index()];
        let held = self.store[kind.index()].get_mut(&id);
        let old = held.as_ref().map_or(0, |e| e.text.len());
        let fits = text.len() <= self.config.max_resource_bytes
            && self.bytes - old + text.len() <= self.config.max_bytes
            && (old > 0 || self.count < self.config.max_resources);
        if !fits {
            // What was held of it stays, marked as seen: it is still
            // there, and an old copy is better than none.
            if let Some(e) = held {
                e.seen = generation;
            }
            self.left_out += 1;
            return;
        }
        match held {
            Some(e) => {
                e.seen = generation;
                if e.text != text {
                    e.label = clean_label(value, self.config.label_chars);
                    e.version = version_of(value);
                    e.text = text;
                    self.bytes = self.bytes - old + e.text.len();
                    self.note(kind, id, Change::Changed);
                }
            }
            None => {
                self.bytes += text.len();
                self.count += 1;
                let entry = Entry {
                    label: clean_label(value, self.config.label_chars),
                    version: version_of(value),
                    text,
                    seen: generation,
                };
                self.store[kind.index()].insert(id, entry);
                self.note(kind, id, Change::Added);
            }
        }
    }

    fn remove(&mut self, kind: Kind, id: Uuid) {
        if let Some(e) = self.store[kind.index()].remove(&id) {
            self.bytes -= e.text.len();
            self.count -= 1;
            self.note(kind, id, Change::Removed);
        }
    }

    /// A new generation for `kind`: what is taken from now on is marked
    /// with it.
    fn begin(&mut self, kind: Kind) {
        self.generation[kind.index()] = self.next_generation;
        self.next_generation += 1;
    }

    /// Everything of `kind` not seen in its current generation goes, a
    /// budget's worth at each poll.
    fn sweep(&mut self, kind: Kind) {
        self.sweeps.retain(|s| s.kind != kind);
        self.sweeps.push_back(Sweep {
            kind,
            generation: self.generation[kind.index()],
            after: None,
        });
    }

    fn run_sweeps(&mut self) {
        let mut budget = self.config.sweep_budget.max(1);
        while budget > 0 {
            let Some(sweep) = self.sweeps.front().cloned() else {
                return;
            };
            let from = match sweep.after {
                Some(id) => Bound::Excluded(id),
                None => Bound::Unbounded,
            };
            let mut gone = Vec::new();
            let mut last = None;
            let mut ended = true;
            for (id, e) in self.store[sweep.kind.index()].range((from, Bound::Unbounded)) {
                if budget == 0 {
                    ended = false;
                    break;
                }
                budget -= 1;
                last = Some(*id);
                if e.seen < sweep.generation {
                    gone.push(*id);
                }
            }
            for id in gone {
                self.remove(sweep.kind, id);
            }
            if ended {
                self.sweeps.pop_front();
            } else if let Some(s) = self.sweeps.front_mut() {
                s.after = last;
            }
        }
    }

    fn jitter(&mut self, d: Duration) -> Duration {
        // xorshift64: half of `d`, and up to the other half.
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let half = d / 2;
        let extra = u64::try_from(half.as_millis()).unwrap_or(u64::MAX);
        half + Duration::from_millis(self.rng % (extra + 1))
    }

    /// Closes every WebSocket and forgets every call in flight.
    fn drop_connections(&mut self) {
        for sub in &mut self.subs {
            if let Some(socket) = sub.socket() {
                self.queue.push_back(Call::Close { socket });
            }
            *sub = Sub::Idle;
        }
        self.walk = None;
    }

    fn stale(&mut self, now: Duration, reason: StaleReason) {
        let since = match self.freshness {
            Freshness::Live => Some(now),
            Freshness::Stale { since, .. } => since,
            Freshness::Syncing => None,
        };
        self.freshness = Freshness::Stale { since, reason };
    }

    /// Something failed: what is held is stale, and everything starts
    /// again after the backoff.
    fn fail(&mut self, now: Duration, reason: StaleReason) {
        self.stale(now, reason);
        self.drop_connections();
        let wait = self.jitter(self.backoff);
        self.retry_at = Some(now + wait);
        self.backoff = (self.backoff * 2).min(self.config.backoff_max);
    }

    fn live(&mut self) {
        self.freshness = Freshness::Live;
        self.backoff = self.config.backoff_first;
    }

    fn turn_to_polling(&mut self, now: Duration, why: PolledWhy) {
        self.drop_connections();
        self.mode = Mode::Polled(why);
        self.next_walk = now;
        self.retry_at = None;
        self.stale(now, StaleReason::ChangingToPolling);
    }

    /// When [`poll`](Self::poll) next has something to do if nothing
    /// else happens, by the monotonic clock.
    pub fn wake_at(&self, now: Duration) -> Option<Duration> {
        if !self.queue.is_empty() || !self.sweeps.is_empty() {
            return Some(now);
        }
        let mut at: Option<Duration> = None;
        let mut sooner = |d: Duration| at = Some(at.map_or(d, |a| a.min(d)));
        for sub in &self.subs {
            if let Sub::Syncing(_, deadline) = sub {
                sooner(*deadline);
            }
        }
        match self.retry_at {
            Some(retry) => sooner(retry),
            None => match self.mode {
                Mode::Subscribed => {
                    if self.subs.contains(&Sub::Idle) {
                        sooner(now);
                    }
                }
                Mode::Polled(_) => match &self.walk {
                    None => sooner(self.next_walk),
                    Some(walk) if walk.call.is_none() => sooner(now),
                    Some(_) => {}
                },
            },
        }
        at
    }

    /// The next thing to do at `now`, if any. Call it until it gives
    /// `None`.
    pub fn poll(&mut self, now: Duration) -> Option<Call> {
        if let Some(call) = self.queue.pop_front() {
            return Some(call);
        }
        self.run_sweeps();
        let late = self
            .subs
            .iter()
            .any(|s| matches!(s, Sub::Syncing(_, deadline) if *deadline <= now));
        if late {
            self.fail(now, StaleReason::NoFirstGrain);
            return self.queue.pop_front();
        }
        if let Some(retry) = self.retry_at {
            if retry > now {
                return None;
            }
            self.retry_at = None;
        }
        match self.mode {
            Mode::Subscribed => self.poll_subscribed(),
            Mode::Polled(_) => self.poll_walk(now),
        }
    }

    fn poll_subscribed(&mut self) -> Option<Call> {
        let i = self.subs.iter().position(|s| *s == Sub::Idle)?;
        if self.subs.iter().all(|s| *s == Sub::Idle) {
            // A sync of everything begins.
            self.left_out = 0;
            self.malformed = 0;
        }
        let kind = Kind::ALL[i];
        let id = CallId(self.id());
        self.subs[i] = Sub::Posting(id);
        let body = serde_json::json!({
            "max_update_rate_ms": self.config.max_update_rate_ms,
            "resource_path": format!("/{}", kind.plural()),
            "params": {},
            "persist": false,
            "secure": false,
        });
        Some(Call::Http {
            id,
            method: "POST",
            target: "/x-nmos/query/v1.3/subscriptions".into(),
            body: Some(body.to_string().into_bytes()),
            limit: self.config.subscription_bytes,
            timeout: self.config.call_timeout,
        })
    }

    fn poll_walk(&mut self, now: Duration) -> Option<Call> {
        if self.walk.is_none() {
            if now < self.next_walk {
                return None;
            }
            self.left_out = 0;
            self.malformed = 0;
            self.begin(Kind::ALL[0]);
            self.walk = Some(Walk {
                started: now,
                kind: 0,
                since: TaiTime::ZERO,
                pages: 0,
                bytes: 0,
                calls: 0,
                call: None,
            });
        }
        let id = CallId(self.id());
        let walk = self.walk.as_mut()?;
        if walk.call.is_some() {
            return None;
        }
        walk.call = Some(id);
        walk.calls += 1;
        let kind = Kind::ALL[walk.kind];
        let target = match (self.source.api, kind) {
            (Api::Node, Kind::Node) => "/x-nmos/node/v1.3/self".to_string(),
            (Api::Node, _) => format!("/x-nmos/node/v1.3/{}", kind.plural()),
            (Api::Query, _) => format!(
                "/x-nmos/query/v1.3/{}?paging.limit={}&paging.since={}",
                kind.plural(),
                self.config.page_limit,
                walk.since
            ),
        };
        Some(Call::Http {
            id,
            method: "GET",
            target,
            body: None,
            limit: self.config.page_bytes,
            timeout: self.config.call_timeout,
        })
    }

    /// An HTTP call ended. An answer for a call the mirror no longer
    /// waits for is dropped.
    pub fn answer(&mut self, now: Duration, id: CallId, outcome: Outcome) {
        if let Some(i) = self.subs.iter().position(|s| *s == Sub::Posting(id)) {
            self.subscribed(now, i, outcome);
        } else if self.walk.as_ref().is_some_and(|w| w.call == Some(id)) {
            self.page(now, outcome);
        }
    }

    fn subscribed(&mut self, now: Duration, i: usize, outcome: Outcome) {
        let answer = match outcome {
            Outcome::Failed(failure) => return self.fail(now, StaleReason::Call(failure)),
            Outcome::Answer(answer) => answer,
        };
        match answer.status {
            200 | 201 => {}
            // No subscriptions here: read it by pages.
            404 | 405 | 501 => return self.turn_to_polling(now, PolledWhy::NoSubscriptions),
            status => return self.fail(now, StaleReason::Status(status)),
        }
        if answer.body.len() > self.config.subscription_bytes {
            return self.fail(now, StaleReason::Call(Failure::TooLarge));
        }
        let href = serde_json::from_slice::<Value>(&answer.body)
            .ok()
            .and_then(|v| v.get("ws_href").and_then(Value::as_str).map(str::to_string));
        let Some(href) = href else {
            return self.fail(now, StaleReason::BadAnswer);
        };
        match check_ws_href(&href, self.source.addr.ip()) {
            Err(fault) => self.fail(now, StaleReason::Link(fault)),
            Ok((addr, target)) => {
                let socket = SocketId(self.id());
                self.subs[i] = Sub::Opening(socket);
                self.queue.push_back(Call::Open {
                    socket,
                    addr,
                    target,
                    message_limit: self.config.grain_bytes,
                    timeout: self.config.call_timeout,
                });
            }
        }
    }

    fn page(&mut self, now: Duration, outcome: Outcome) {
        let answer = match outcome {
            Outcome::Failed(failure) => return self.fail(now, StaleReason::Call(failure)),
            Outcome::Answer(answer) => answer,
        };
        if answer.status != 200 {
            return self.fail(now, StaleReason::Status(answer.status));
        }
        if answer.body.len() > self.config.page_bytes {
            return self.fail(now, StaleReason::Call(Failure::TooLarge));
        }
        let Some(walk) = self.walk.as_mut() else {
            return;
        };
        walk.call = None;
        walk.bytes += answer.body.len();
        walk.pages += 1;
        let kind = Kind::ALL[walk.kind];
        let since = walk.since;
        let pages = walk.pages;
        let single = self.source.api == Api::Node && kind == Kind::Node;
        let items = match serde_json::from_slice::<Value>(&answer.body) {
            Ok(Value::Array(items)) if !single => items,
            Ok(one @ Value::Object(_)) if single => vec![one],
            _ => return self.fail(now, StaleReason::BadAnswer),
        };
        for item in &items {
            self.upsert(kind, item);
        }
        // More of this kind? Only a Query API pages, and only by its
        // `X-Paging-Until`: no `Link` is followed.
        let paged = self.source.api == Api::Query && !items.is_empty();
        if let Some(until) = answer.paging_until.filter(|_| paged) {
            let Ok(until) = until.parse::<TaiTime>() else {
                return self.fail(now, StaleReason::BadAnswer);
            };
            if until <= since {
                return self.fail(now, StaleReason::PagingStuck);
            }
            if pages >= self.config.max_pages {
                return self.fail(now, StaleReason::TooManyPages);
            }
            if let Some(walk) = self.walk.as_mut() {
                walk.since = until;
            }
            return;
        }
        // This kind is read: what was not seen goes.
        self.sweep(kind);
        let Some(walk) = self.walk.as_mut() else {
            return;
        };
        walk.kind += 1;
        walk.since = TaiTime::ZERO;
        walk.pages = 0;
        if let Some(next) = Kind::ALL.get(walk.kind).copied() {
            self.begin(next);
            return;
        }
        // The walk is over. The next begins after an interval that grows
        // with what this one cost, counted from now: they never overlap.
        let took = now.saturating_sub(walk.started);
        let (bytes, calls) = (walk.bytes, walk.calls);
        let by_size =
            Duration::from_secs_f64(bytes as f64 / self.config.poll_bytes_per_sec.max(1) as f64);
        let next_in = self
            .config
            .poll_min
            .max(took.saturating_mul(10))
            .max(by_size)
            .min(self.config.poll_max.max(self.config.poll_min));
        self.walk = None;
        self.next_walk = now + next_in;
        self.last_walk = Some(WalkStats {
            took,
            bytes,
            calls,
            next_in,
        });
        self.live();
    }

    /// A WebSocket opened: its first Grain is now due.
    pub fn opened(&mut self, now: Duration, socket: SocketId) {
        if let Some(sub) = self.subs.iter_mut().find(|s| **s == Sub::Opening(socket)) {
            *sub = Sub::Syncing(socket, now + self.config.sync_timeout);
        }
    }

    /// A WebSocket ended. One the mirror has already closed is ignored.
    pub fn closed(&mut self, now: Duration, socket: SocketId, why: Closed) {
        if !self.subs.iter().any(|s| s.socket() == Some(socket)) {
            return;
        }
        // It is gone: nothing to close.
        if let Some(sub) = self.subs.iter_mut().find(|s| s.socket() == Some(socket)) {
            *sub = Sub::Idle;
        }
        match why {
            Closed::TooLarge => self.turn_to_polling(now, PolledWhy::GrainTooLarge),
            Closed::Other => self.fail(now, StaleReason::SocketClosed),
        }
    }

    /// A text message on a WebSocket: one data Grain.
    pub fn grain(&mut self, now: Duration, socket: SocketId, text: &str) {
        let Some(i) = self.subs.iter().position(|s| s.socket() == Some(socket)) else {
            return;
        };
        if text.len() > self.config.grain_bytes {
            return self.turn_to_polling(now, PolledWhy::GrainTooLarge);
        }
        let kind = Kind::ALL[i];
        let grain: Option<Value> = serde_json::from_str(text).ok();
        let data = grain
            .as_ref()
            .and_then(|g| g.get("grain"))
            .and_then(|g| g.get("data"))
            .and_then(Value::as_array);
        let Some(data) = data else {
            return self.fail(now, StaleReason::BadGrain);
        };
        let first = !matches!(self.subs[i], Sub::Live(_));
        if first {
            // The first Grain holds everything of its kind.
            self.begin(kind);
        }
        for item in data {
            let id = item
                .get("path")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<Uuid>().ok());
            let Some(id) = id else {
                self.malformed += 1;
                continue;
            };
            match item.get("post") {
                Some(post) if !post.is_null() => {
                    // A resource filed under another's ID is not taken.
                    let own = post.get("id").and_then(Value::as_str);
                    if own.and_then(|s| s.parse::<Uuid>().ok()) == Some(id) {
                        self.upsert(kind, post);
                    } else {
                        self.malformed += 1;
                    }
                }
                _ => self.remove(kind, id),
            }
        }
        if first {
            self.sweep(kind);
            self.subs[i] = Sub::Live(socket);
            if self.subs.iter().all(|s| matches!(s, Sub::Live(_))) {
                self.live();
            }
        }
    }
}

fn version_of(value: &Value) -> Option<TaiTime> {
    value.get("version")?.as_str()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> IpAddr {
        "192.0.2.5".parse().unwrap()
    }

    #[test]
    fn a_ws_href_is_used_only_at_the_sources_own_address() {
        let ok = |href: &str| check_ws_href(href, own());
        assert_eq!(
            ok("ws://192.0.2.5:8010/x-nmos/query/v1.3/subscriptions/a/ws"),
            Ok((
                "192.0.2.5:8010".parse().unwrap(),
                "/x-nmos/query/v1.3/subscriptions/a/ws".into()
            ))
        );
        // Another port of the same host, no port, any case of scheme.
        assert_eq!(ok("WS://192.0.2.5/ws").unwrap().0.port(), 80);
        assert_eq!(ok("ws://192.0.2.5:9/ws").unwrap().0.port(), 9);
        for (href, fault) in [
            ("wss://192.0.2.5/ws", LinkFault::NotWs),
            ("http://192.0.2.5/ws", LinkFault::NotWs),
            ("ws:/192.0.2.5/ws", LinkFault::NotWs),
            ("", LinkFault::NotWs),
            ("ws://registry.example/ws", LinkFault::NotAnAddress),
            ("ws://192.0.2.5@198.51.100.7/ws", LinkFault::NotAnAddress),
            ("ws://user:pw@192.0.2.5/ws", LinkFault::NotAnAddress),
            ("ws://192.0.2.5:99999/ws", LinkFault::NotAnAddress),
            ("ws://0xc0.0.2.5/ws", LinkFault::NotAnAddress),
            ("ws://3221225989/ws", LinkFault::NotAnAddress),
            ("ws://2001:db8::1/ws", LinkFault::NotAnAddress),
            ("ws://[192.0.2.5]/ws", LinkFault::NotAnAddress),
            ("ws://198.51.100.7/ws", LinkFault::Elsewhere),
            ("ws://127.0.0.1/ws", LinkFault::Elsewhere),
            ("ws://[2001:db8::1]:80/ws", LinkFault::Elsewhere),
            ("ws://192.0.2.5", LinkFault::BadPath),
            ("ws://192.0.2.5/a b", LinkFault::BadPath),
            ("ws://192.0.2.5/a\r\nX: y", LinkFault::BadPath),
            ("ws://192.0.2.5/a#b", LinkFault::BadPath),
        ] {
            assert_eq!(ok(href), Err(fault), "{href:?}");
        }
        let long = format!("ws://192.0.2.5/{}", "a".repeat(1_024));
        assert_eq!(ok(&long), Err(LinkFault::BadPath));
        // An IPv6 source, and an IPv4 source seen as mapped.
        let v6: IpAddr = "2001:db8::1".parse().unwrap();
        assert!(check_ws_href("ws://[2001:db8::1]:8010/ws", v6).is_ok());
        let mapped: IpAddr = "::ffff:192.0.2.5".parse().unwrap();
        assert!(check_ws_href("ws://192.0.2.5/ws", mapped).is_ok());
    }

    #[test]
    fn a_label_is_cut_and_cleaned() {
        let v = serde_json::json!({"label": "a\u{1b}[31mb\nc\u{85}d"});
        assert_eq!(clean_label(&v, 64), "a [31mb c d");
        assert_eq!(clean_label(&v, 3), "a [");
        assert_eq!(clean_label(&serde_json::json!({"label": 5}), 64), "");
    }
}
