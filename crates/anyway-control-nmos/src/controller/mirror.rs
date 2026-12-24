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
//! resource, and no page walk beside it. The first Grain on each
//! WebSocket holds everything of its kind and replaces what was held;
//! each later Grain is applied as it comes. When every kind has had its
//! first Grain the mirror is [`Freshness::Live`]. The first Grain is as
//! large as the registry is full, so it has a bound of its own
//! ([`Config::sync_grain_bytes`]); a later Grain is a change
//! ([`Config::grain_bytes`]).
//!
//! **Polled** (a Node's Node API, which has no subscriptions; a registry
//! that has none either; a registry whose Grains are larger than this
//! mirror takes). A registry is read by two walks:
//!
//! - *what changed*: every [`Config::poll_min`], each kind is asked for
//!   what was updated since the last answer (`paging.order=update`,
//!   `paging.since`). It costs what changed, and cannot show a deletion.
//! - *what is gone*: a full walk in order of creation, after which what
//!   was not met is removed. A walk never overlaps the next: the next
//!   begins after the last has ended, by an interval that grows with
//!   how long the walk took and how many bytes it read
//!   ([`Config::full_min`], [`WalkStats::next_in`]). Until a full walk,
//!   a deletion is not seen.
//!
//! A registry that does not page (its answers have no `X-Paging-Until`)
//! gives each list whole; there is then nowhere to go on from, and it is
//! read by full walks only. A whole list over the page's bytes is not
//! read: counted ([`Mirror::too_large`]), with the other kinds read.
//!
//! A Node API has no paging: each kind is one read, as a full walk, on
//! the same growing interval from [`Config::poll_min`].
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
//! # A registry that restarts
//!
//! A registry that has just started holds nothing until its Nodes come
//! back, a heartbeat later. Every Grain carries the `source_id` of the
//! Query API instance that made it, and the mirror keeps the one of its
//! last whole sync. After a loss, a first Grain with the same
//! `source_id` is the same instance: what it does not hold is removed at
//! once, as in any sync. A first Grain with another `source_id` or none
//! (and any full walk of a polled source, which has no identity) may be
//! a registry that has just started: what it does not hold is kept, not
//! confirmed ([`Mirror::unconfirmed`]), for [`Config::grace`] counted
//! from the end of that sync. What comes back in that time was never
//! gone, and gives no event unless it changed. What has not come back
//! when the time ends is removed then, whether the mirror is live or
//! stale at that moment. The time never starts again for a resource that
//! already waits: each sync after a loss has a deadline of its own, for
//! what it was the first not to hold, so a link that flaps cannot keep a
//! ghost for ever.
//!
//! # A small device
//!
//! [`Config::small`] holds far less than a large registry does, so such
//! a mirror is often full and says so. What its owner uses itself is
//! pinned ([`Mirror::set_pinned`]): not left out because the mirror is
//! full (up to [`Config::pinned_bytes`] of its own), read by ID at once
//! when a live mirror does not hold it, and first in every full walk. The six first
//! Grains are asked for one at a time, so only one is ever in memory.
//!
//! # What the source cannot do
//!
//! Everything a source sends is untrusted. The bounds are in [`Config`]:
//!
//! - the bytes of each answer and each Grain: enforced by the caller
//!   while reading, from the limits each [`Call`] carries, and checked
//!   again here;
//! - how many resources are held, and how much memory they take, for
//!   all the mirrors of a program together when their owner says so
//!   ([`Mirror::set_budget`]); what is over is left out and counted
//!   ([`Mirror::left_out`]), and nothing held is ever put out for it;
//! - the memory of a mirror in all, whatever a source sends:
//!   [`Config::most_memory`], the sum of these bounds, held against an
//!   allocator that counts in `tests/mirror_memory.rs`. A Grain or a
//!   page that would take much more memory to read than its text (deep
//!   nesting, long keys with escapes) is taken as one too large;
//! - the bytes of one resource: a larger one is passed over and counted
//!   ([`Mirror::too_large`]), in a Grain and in a page, and everything
//!   else is still read. A page over its limit is asked for again with
//!   half as many resources, down to one; a page of one that is still
//!   too large is passed over by the `X-Paging-Until` of its head;
//! - how many pages one walk reads, each of which must move on;
//! - where a `ws_href` may point ([`super::link`]); no `Link` header is
//!   followed;
//! - how many changes are held for the caller (merged for each resource;
//!   past the bound the caller is told to read the whole store again).
//!
//! A resource is kept as the text it came in, once, with its ID, label
//! and version read out of it; it is never built as a tree of values, so
//! what is held costs little more than its text, and what it does cost
//! beside it ([`RESOURCE_COST`]) is counted. Labels are cut and
//! cleaned of control characters before they are given out.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Bound;
use std::time::Duration;

use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;

use super::link::At;
pub use super::link::LinkFault;
use super::link::{self, Link};
use super::{clean, Kind};
use crate::id::Uuid;
use crate::tai::TaiTime;

/// The bounds of a mirror.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The most resources held (default 65,536, as the registry's own;
    /// 4,096 small). See [`Mirror::set_budget`].
    pub max_resources: usize,
    /// The most bytes of memory the resources held may take (default
    /// 48 MiB; 2 MiB small): the text and the label of each, and
    /// [`RESOURCE_COST`]. See [`Config::most_memory`] for the whole.
    pub max_bytes: usize,
    /// The most bytes of one resource (default 256 KiB; 64 KiB small).
    pub max_resource_bytes: usize,
    /// How many resources a page asks for (default 100; a registry
    /// gives as many as it will, and says so). A page that is too large
    /// is asked for again with half as many.
    pub page_limit: usize,
    /// The most pages read of one kind in one walk (default 8,192).
    pub max_pages: usize,
    /// The most bytes of one page (default 1 MiB; 128 KiB small).
    pub page_bytes: usize,
    /// The most bytes of the first Grain of a subscription, which holds
    /// everything of its kind (default 16 MiB; 512 KiB small). A registry
    /// whose first Grain is larger is polled instead.
    pub sync_grain_bytes: usize,
    /// The most bytes of a later Grain (default 2 MiB; 128 KiB small).
    /// One over it closes the connection and syncs again; a second
    /// within twice [`Config::poll_max`], and the registry is polled
    /// instead.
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
    /// How long after a sync that followed a loss what it did not hold
    /// is kept (default 30 s: two of IS-04's 12 s expiry and a margin).
    pub grace: Duration,
    /// When polled: the time between two asks for what changed, and the
    /// least time between two reads of a Node API (default 5 s).
    pub poll_min: Duration,
    /// When a registry is polled: the least time between the end of one
    /// full walk and the start of the next (default 30 s). The interval
    /// used is the greatest of this, ten times what the last walk took,
    /// and the time the last walk's bytes take at
    /// [`Config::poll_bytes_per_sec`]; at most [`Config::poll_max`].
    pub full_min: Duration,
    /// The most time between two full walks (default 5 min).
    pub poll_max: Duration,
    /// The rate, in bytes a second, that full walks stay under on
    /// average (default 256 KiB/s).
    pub poll_bytes_per_sec: usize,
    /// The first backoff after a failure (default 1 s).
    pub backoff_first: Duration,
    /// The longest backoff (default 64 s).
    pub backoff_max: Duration,
    /// How long a mirror must have been live for the backoff to begin
    /// at the first again (default 60 s). A source that drops right
    /// after every whole sync is asked no more often than one that
    /// never answers.
    pub backoff_reset: Duration,
    /// How long after a registry was first polled a subscription is
    /// tried again (default 1 h): it may have been one large Grain, or a
    /// registry that has been replaced since. Each time that ends in
    /// polling again within this time, the next waits twice as long, up
    /// to a day.
    pub resubscribe_after: Duration,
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
    /// The most bytes of memory of pinned resources taken over the
    /// budget (default 4 MiB; 512 KiB small). A pinned resource past it is left
    /// out and counted ([`Mirror::pinned_left_out`]).
    pub pinned_bytes: usize,
    /// The time for one whole walk of a polled source (default 5 min):
    /// past it the walk has failed, and the mirror is stale. The kinds
    /// it had read whole by then have been acted on. What a walk reads
    /// has no bound of its own in bytes: what is held has
    /// ([`Config::max_bytes`]), and what is not held is counted
    /// ([`Mirror::left_out`]).
    pub walk_timeout: Duration,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            max_resources: 65_536,
            max_bytes: 48 << 20,
            max_resource_bytes: 256 << 10,
            page_limit: 100,
            max_pages: 8_192,
            page_bytes: 1 << 20,
            sync_grain_bytes: 16 << 20,
            grain_bytes: 2 << 20,
            subscription_bytes: 16 << 10,
            call_timeout: Duration::from_secs(5),
            sync_timeout: Duration::from_secs(30),
            grace: Duration::from_secs(30),
            poll_min: Duration::from_secs(5),
            full_min: Duration::from_secs(30),
            poll_max: Duration::from_secs(300),
            poll_bytes_per_sec: 256 << 10,
            backoff_first: Duration::from_secs(1),
            backoff_max: Duration::from_secs(64),
            backoff_reset: Duration::from_secs(60),
            resubscribe_after: Duration::from_secs(3_600),
            max_events: 4_096,
            max_update_rate_ms: 100,
            label_chars: 64,
            sweep_budget: 1_024,
            pinned_bytes: 4 << 20,
            walk_timeout: Duration::from_secs(300),
        }
    }
}

impl Config {
    /// The bounds for a small device: 4,096 resources in 2 MiB, 64 KiB
    /// a resource, 128 KiB a page and a later Grain, 512 KiB a first
    /// Grain; under 4 MiB in all ([`Config::most_memory`]). A registry
    /// too large for these is read by polling, and what does not fit is
    /// left out and counted.
    pub fn small() -> Config {
        Config {
            max_resources: 4_096,
            max_bytes: 2 << 20,
            max_resource_bytes: 64 << 10,
            page_bytes: 128 << 10,
            sync_grain_bytes: 512 << 10,
            grain_bytes: 128 << 10,
            max_events: 1_024,
            pinned_bytes: 512 << 10,
            ..Config::default()
        }
    }

    /// The most memory a mirror with these bounds takes, whatever its
    /// source sends: what it holds, the changes that wait for its owner,
    /// and the one answer or Grain being read (which its caller holds,
    /// once). What a caller's own buffers take beside that is the
    /// caller's to count.
    pub const fn most_memory(&self) -> usize {
        let mut reading = self.sync_grain_bytes;
        if self.page_bytes > reading {
            reading = self.page_bytes;
        }
        if self.grain_bytes > reading {
            reading = self.grain_bytes;
        }
        self.max_bytes
            + self.pinned_bytes
            + self.max_events * EVENT_COST
            + reading
            // The JSON reader's own buffer (twice, as it grows), and
            // the new copy of a resource while the old one is there.
            + 4 * self.max_resource_bytes
            // The mirror itself, its calls, pins and sweeps.
            + self.sweep_budget * 2 * core::mem::size_of::<Uuid>()
            + (64 << 10)
    }
}

/// What a resource takes in memory beside its text and its label: its
/// place in the store, at the emptiest that a tree of them gets, and
/// what the allocator adds to each block. Many tiny resources cost
/// this, not their text.
pub const RESOURCE_COST: usize = 3 * (core::mem::size_of::<Uuid>() + core::mem::size_of::<Entry>());

/// The same for a change that waits: in the merged map, and in the list
/// given out.
const EVENT_COST: usize = 4 * core::mem::size_of::<(Kind, Uuid, Change)>();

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
    pub addr: At,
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
        addr: At,
        /// The request target.
        target: String,
        /// The most bytes of the first message: a larger one closes the
        /// socket with [`Closed::TooLarge`], unread.
        first_message_limit: usize,
        /// The most bytes of each later message, likewise.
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
    /// The answer was larger than the call's limit. Told with
    /// [`Outcome::TooLarge`], which keeps what the head said.
    TooLarge,
    /// The answer was not HTTP, or was cut short.
    Unreadable,
    /// The device was busy: it answered `503 Service Unavailable` to a
    /// read, and asked to be asked again after this long (its
    /// `Retry-After`; a second when it said none). A device that is full
    /// at its own bound of connections from one address says this.
    Busy(Duration),
}

impl core::fmt::Display for Failure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Failure::NoConnection => "no connection",
            Failure::Timeout => "timed out",
            Failure::TooLarge => "the answer was too large",
            Failure::Unreadable => "the answer could not be read",
            Failure::Busy(_) => "busy (503)",
        })
    }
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
    /// The answer's body was larger than the call's limit and was not
    /// read. The head was: a page of one resource that is too large is
    /// passed over by it.
    TooLarge {
        /// The `X-Paging-Until` header, if any.
        paging_until: Option<String>,
    },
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
    /// A Grain after the first was larger than [`Config::grain_bytes`].
    GrainTooLarge,
    /// A WebSocket opened and its first Grain did not come in time.
    NoFirstGrain,
    /// A page did not move on from the one before.
    PagingStuck,
    /// One kind had more pages than [`Config::max_pages`].
    TooManyPages,
    /// A walk took longer than [`Config::walk_timeout`].
    WalkTooLong,
    /// Nothing failed: the mirror was full, has room again, and is
    /// reading everything once more to take what it had left out.
    FillingUp,
    /// The mirror changed from subscribing to polling, and has not yet
    /// read everything again.
    ChangingToPolling,
    /// The mirror was polling a registry that now takes subscriptions,
    /// and has not yet had every first Grain.
    ChangingToSubscribing,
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
    /// A first Grain was larger than [`Config::sync_grain_bytes`], or
    /// later Grains were larger than [`Config::grain_bytes`] twice.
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
    /// The resource as JSON text, as the source gave it.
    pub text: Box<str>,
    /// Its `label`, cut to [`Config::label_chars`], control characters
    /// replaced by spaces: fit to show.
    pub label: Box<str>,
    /// Its `version`, if it has one that reads.
    pub version: Option<TaiTime>,
    /// The source holds a newer copy that was not taken: it is larger
    /// than [`Config::max_resource_bytes`], or the mirror is full. What
    /// is here is old, and must not be shown as current.
    pub outdated: bool,
    seen: u64,
}

impl Entry {
    /// The memory it takes.
    fn cost(&self) -> usize {
        cost(self.text.len(), self.label.len())
    }
}

/// The memory a resource takes with a text and a label of these lengths.
const fn cost(text: usize, label: usize) -> usize {
    text + label + RESOURCE_COST
}

/// How old what a mirror holds may be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AsOf {
    /// Every change the source made before this time is held (but for
    /// what is left out, or outdated). `None`: never read whole.
    pub changes: Option<Duration>,
    /// Everything the source removed before this time is gone here (or
    /// waits, not confirmed). A polled mirror sees a removal only in a
    /// full walk, so this is the older of the two.
    pub deletions: Option<Duration>,
}

impl AsOf {
    /// How old what is held may be at `now`: by the older of the two
    /// times. `None`: never read whole.
    pub fn age(&self, now: Duration) -> Option<Duration> {
        let oldest = self.changes?.min(self.deletions?);
        Some(now.saturating_sub(oldest))
    }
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

/// The last finished full walk of a polled mirror.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkStats {
    /// How long it took.
    pub took: Duration,
    /// The bytes of its answers.
    pub bytes: usize,
    /// How many calls it made.
    pub calls: usize,
    /// How long after its end the next begins: a deletion is seen at
    /// most this much, and one walk, late.
    pub next_in: Duration,
}

/// What a sync after a loss did not hold, and is kept for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unconfirmed {
    /// How many resources.
    pub count: usize,
    /// When the source was lost (the monotonic time given to the
    /// mirror).
    pub since: Duration,
    /// When those that have not come back are removed.
    pub until: Duration,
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

/// What one call of a walk asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The newest update time of a kind, before a full walk of it: from
    /// there the asks for what changed go on.
    Cursor,
    /// A page.
    Page,
}

#[derive(Clone, Debug)]
struct Walk {
    /// A full walk (what is gone), or an ask for what changed.
    full: bool,
    started: Duration,
    /// Index into [`Kind::ALL`].
    kind: usize,
    step: Step,
    since: TaiTime,
    /// Pages asked of this kind.
    pages: usize,
    /// How many resources the next page asks for.
    limit: usize,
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

/// A sweep that waits: of a sync that followed a loss.
#[derive(Clone, Debug)]
struct Held {
    sweep: Sweep,
    /// When the source was lost.
    since: Duration,
    /// When it runs; `None` until its sync is whole.
    until: Option<Duration>,
}

/// The most sweeps of one kind that wait at once. One more takes the
/// place of the newest: what that one waited for goes with the new one,
/// at the new one's deadline, a little later than its own and never
/// earlier (nothing goes before its grace time has passed). The older
/// ones keep their deadlines, so the place is free again within one
/// grace time: a link that flaps cannot keep a ghost for ever.
const MAX_HELD: usize = 4;

/// The most resources pinned.
pub const MAX_PINNED: usize = 256;

/// The mirror of one source.
#[derive(Clone, Debug)]
pub struct Mirror {
    source: Source,
    config: Config,
    store: [BTreeMap<Uuid, Entry>; 6],
    /// The bytes of text held, and what all that is held takes.
    bytes: usize,
    memory: usize,
    count: usize,
    left_out: usize,
    too_large: usize,
    malformed: usize,
    /// The generation each kind's entries are marked with now, and how
    /// many of its entries have been seen in it.
    generation: [u64; 6],
    /// The generation of the last reading of each kind that was whole.
    whole: [u64; 6],
    confirmed: [usize; 6],
    next_generation: u64,
    mode: Mode,
    freshness: Freshness,
    subs: [Sub; 6],
    walk: Option<Walk>,
    next_full: Duration,
    next_changes: Duration,
    /// Where the asks for what changed go on from, for each kind.
    cursors: [Option<TaiTime>; 6],
    last_walk: Option<WalkStats>,
    sweeps: VecDeque<Sweep>,
    /// Sweeps of syncs that followed a loss: each runs at its deadline.
    held: Vec<Held>,
    /// A loss since the last whole sync, and when.
    lost: Option<Duration>,
    /// The `source_id` of the Grains of the sync under way or done, and
    /// the one of the last whole sync before the loss.
    instance: Option<Box<str>>,
    instance_before: Option<Box<str>>,
    /// What its owner uses: never left out for fullness, read first.
    pinned: Vec<(Kind, Uuid)>,
    /// The memory of what is pinned and held: a running sum, since a
    /// Grain may name pinned resources a hundred thousand times.
    pinned_memory: usize,
    /// Pinned resources to read by ID, the one being read, and when
    /// the next may be asked for after one failed.
    pin_queue: VecDeque<(Kind, Uuid)>,
    pin_call: Option<(CallId, Kind, Uuid)>,
    /// A subscribed mirror was told of a pin it does not hold: it syncs
    /// again for it (see `set_pinned`).
    pin_sync: bool,
    pin_retry: Duration,
    /// Something was removed while something was left out: there may be
    /// room for it now. And when a sync to fill up may next begin, and
    /// how long to wait after that one.
    refill: bool,
    refill_at: Duration,
    refill_wait: Duration,
    pinned_left_out: usize,
    /// When the last finished walk began: any, and a full one.
    as_of_changes: Option<Duration>,
    as_of_full: Option<Duration>,
    /// When a later Grain was last too large.
    grain_over: Option<Duration>,
    /// When polling: a subscription being tried, when the next is, how
    /// long after this one, and when one last took the place of polling.
    probe: Option<CallId>,
    /// The budget there was when something was last left out.
    full_at: (usize, usize),
    /// See `hold_sync`.
    held_back: bool,
    probe_at: Option<Duration>,
    probe_wait: Duration,
    resubscribed: Option<Duration>,
    queue: VecDeque<Call>,
    next_id: u64,
    backoff: Duration,
    /// Since when it has been live without a failure.
    up_since: Option<Duration>,
    /// Whether a registry is asked for what is registered at v1.0 to
    /// v1.2 too (`query.downgrade`); off once it has refused that.
    downgrade: bool,
    retry_at: Option<Duration>,
    rng: u64,
    events: BTreeMap<(Kind, Uuid), Change>,
    overflowed: bool,
}

fn clean_label(label: &str, chars: usize) -> Box<str> {
    clean(label, chars).into()
}

/// The most items without a readable ID that are looked at in one Grain
/// or page: a source that sends more is not one to go on with (16 MB of
/// `1,1,1` took seconds).
const MAX_MALFORMED: usize = 4_096;

/// The most memory the JSON reader takes for itself to read `text`: a
/// byte for each level it is in, and a copy of a key that has escapes
/// (no other string of a source is copied unless it is short). Of a
/// text that is no JSON it may say too little; the reader stops there.
fn scratch(text: &str) -> usize {
    let bytes = text.as_bytes();
    let (mut depth, mut deepest, mut longest) = (0usize, 0, 0);
    let mut at = 0;
    while let Some(b) = bytes.get(at) {
        at += 1;
        match b {
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b'"' => {
                let from = at;
                let mut escapes = false;
                while let Some(b) = bytes.get(at) {
                    match b {
                        b'"' => break,
                        b'\\' => {
                            escapes = true;
                            at += 1;
                        }
                        _ => {}
                    }
                    at += 1;
                }
                let len = at.min(bytes.len()) - from;
                at += 1;
                if escapes && len > longest {
                    let next = bytes.get(at..).unwrap_or_default();
                    let key = next.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b':');
                    // One that does not end is copied up to there.
                    if key || at > bytes.len() {
                        longest = len;
                    }
                }
            }
            _ => {}
        }
    }
    deepest.max(longest)
}

/// What the mirror reads out of a resource: nothing else of it is ever
/// parsed into values.
struct Head {
    id: Uuid,
    label: Option<String>,
    version: Option<TaiTime>,
}

impl Head {
    fn read(raw: &str) -> Option<Head> {
        #[derive(Deserialize)]
        struct Fields<'a> {
            #[serde(borrow)]
            id: Option<&'a RawValue>,
            #[serde(borrow)]
            label: Option<&'a RawValue>,
            #[serde(borrow)]
            version: Option<&'a RawValue>,
        }
        // An object only: the derive would take an array by position.
        if !raw.starts_with('{') {
            return None;
        }
        let fields: Fields = serde_json::from_str(raw).ok()?;
        let text = |v: Option<&RawValue>| -> Option<String> {
            let raw = v?.get();
            // Only a string, and never a long one parsed for nothing.
            (raw.starts_with('"') && raw.len() <= 4_096)
                .then(|| serde_json::from_str::<String>(raw).ok())
                .flatten()
        };
        Some(Head {
            id: text(fields.id)?.parse().ok()?,
            label: text(fields.label),
            version: text(fields.version).and_then(|v| v.parse().ok()),
        })
    }
}

/// One change of a Grain's `data`.
#[derive(Deserialize)]
struct Item<'a> {
    #[serde(borrow)]
    path: Option<&'a RawValue>,
    #[serde(borrow, default)]
    post: Option<&'a RawValue>,
}

/// Reads an array, giving each element to the mirror as it is read: the
/// array is never held whole.
struct Elements<'m> {
    mirror: &'m mut Mirror,
    kind: Kind,
    /// The elements are a Grain's changes; otherwise resources.
    changes: bool,
}

impl<'de> DeserializeSeed<'de> for Elements<'_> {
    type Value = usize;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<usize, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Elements<'_> {
    type Value = usize;
    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("an array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let mut n = 0;
        let most = self.mirror.malformed.saturating_add(MAX_MALFORMED);
        let check = |m: &Mirror| {
            if m.malformed > most {
                return Err(serde::de::Error::custom("nothing in it can be read"));
            }
            Ok(())
        };
        if self.changes {
            while let Some(raw) = seq.next_element::<&'de RawValue>()? {
                // One change that is not one is passed over, counted.
                match serde_json::from_str::<Item<'de>>(raw.get()) {
                    Ok(item) if raw.get().starts_with('{') => self.mirror.change(self.kind, &item),
                    _ => self.mirror.malformed += 1,
                }
                check(self.mirror)?;
                n += 1;
            }
        } else {
            while let Some(raw) = seq.next_element::<&'de RawValue>()? {
                self.mirror.upsert(self.kind, raw.get(), None);
                check(self.mirror)?;
                n += 1;
            }
        }
        Ok(n)
    }
}

/// Reads `{"<key>": <inner>}`, passing over every other key. Gives
/// whether the key was there.
struct Keyed<S> {
    key: &'static str,
    inner: S,
}

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for Keyed<S> {
    type Value = Option<S::Value>;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de, S: DeserializeSeed<'de>> Visitor<'de> for Keyed<S> {
    type Value = Option<S::Value>;
    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("an object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut inner = Some(self.inner);
        let mut found = None;
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            match inner.take() {
                Some(seed) if key == self.key => found = Some(map.next_value_seed(seed)?),
                other => {
                    // A second key of the name is a fault of the sender.
                    if key == self.key {
                        return Err(serde::de::Error::duplicate_field(self.key));
                    }
                    inner = other;
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(found)
    }
}

/// Reads a Grain: its `grain` (with the seed for `data`) and its
/// `source_id`, whichever comes first; every other key is passed over.
struct GrainSeed<'m> {
    data: Keyed<Elements<'m>>,
}

impl<'de> DeserializeSeed<'de> for GrainSeed<'_> {
    type Value = (Option<usize>, Option<Box<str>>);
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for GrainSeed<'_> {
    type Value = (Option<usize>, Option<Box<str>>);
    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("a Grain")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut data = Some(self.data);
        let mut found = None;
        let mut instance = None;
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            if key == "grain" {
                let Some(seed) = data.take() else {
                    return Err(serde::de::Error::duplicate_field("grain"));
                };
                found = map.next_value_seed(seed)?;
                continue;
            }
            let raw = map.next_value::<&'de RawValue>()?.get();
            // A string of an ID's length: nothing else is kept.
            if key == "source_id" && raw.starts_with('"') && raw.len() <= 66 {
                instance = serde_json::from_str::<String>(raw)
                    .ok()
                    .filter(|id| !id.is_empty())
                    .map(String::into_boxed_str);
            }
        }
        Ok((found, instance))
    }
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
            store: Default::default(),
            bytes: 0,
            memory: 0,
            count: 0,
            left_out: 0,
            too_large: 0,
            malformed: 0,
            generation: [0; 6],
            whole: [0; 6],
            confirmed: [0; 6],
            next_generation: 1,
            mode,
            freshness: Freshness::Syncing,
            subs: [Sub::Idle; 6],
            walk: None,
            next_full: Duration::ZERO,
            next_changes: Duration::ZERO,
            cursors: [None; 6],
            last_walk: None,
            sweeps: VecDeque::new(),
            held: Vec::new(),
            lost: None,
            instance: None,
            instance_before: None,
            pinned: Vec::new(),
            pinned_memory: 0,
            pin_queue: VecDeque::new(),
            pin_call: None,
            pin_sync: false,
            pin_retry: Duration::ZERO,
            refill: false,
            refill_at: Duration::ZERO,
            refill_wait: Duration::ZERO,
            pinned_left_out: 0,
            as_of_changes: None,
            as_of_full: None,
            grain_over: None,
            probe: None,
            full_at: (0, 0),
            held_back: false,
            probe_at: None,
            probe_wait: config.resubscribe_after,
            resubscribed: None,
            queue: VecDeque::new(),
            next_id: 1,
            up_since: None,
            downgrade: true,
            retry_at: None,
            rng: seed | 1,
            events: BTreeMap::new(),
            overflowed: false,
            config,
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

    /// Sets the most resources this mirror may hold, and the most memory
    /// they may take ([`Config::max_bytes`]), from now
    /// on: its share of what all the mirrors of a program may hold
    /// together, as their owner divides it. A share under what is held
    /// puts nothing out; the mirror takes nothing new until it is under
    /// it again.
    ///
    /// A subscribed mirror that had left something out and is given more
    /// syncs again to take it, as after a removal.
    pub fn set_budget(&mut self, max_resources: usize, max_bytes: usize) {
        // (An eighth more, or it would sync for ever little gains.)
        let more = |new: usize, was: usize| new > was.saturating_add(was / 8);
        if self.left_out > 0
            && (more(max_resources, self.full_at.0) || more(max_bytes, self.full_at.1))
        {
            self.refill = true;
        }
        self.config.max_resources = max_resources;
        self.config.max_bytes = max_bytes;
    }

    /// Its part of what all mirrors of a program share beside that.
    pub(super) fn set_part(&mut self, pinned_bytes: usize, events: usize, poll_min: Duration) {
        self.config.pinned_bytes = pinned_bytes;
        self.config.max_events = events;
        self.config.poll_min = poll_min;
    }

    /// While `hold`, no subscription is asked for: another mirror's
    /// first Grain is on its way.
    pub(super) fn hold_sync(&mut self, hold: bool) {
        self.held_back = hold;
    }

    /// Whether a first Grain is on its way, or was asked for.
    pub(super) fn is_opening(&self) -> bool {
        let under_way = |s: &Sub| !matches!(s, Sub::Idle | Sub::Live(_));
        self.subs.iter().any(under_way)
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

    /// The memory that what is held takes, as counted against
    /// [`Config::max_bytes`]: never less than it does take.
    pub fn memory(&self) -> usize {
        self.memory
    }

    /// How many times a resource was left out because the mirror was
    /// full, since the last sync or full walk began. Not zero means:
    /// the source holds more than is shown.
    pub fn left_out(&self) -> usize {
        self.left_out
    }

    /// How many times a resource was passed over because it was larger
    /// than [`Config::max_resource_bytes`] (or a Node API's whole list
    /// larger than a page), since the last sync or full walk began.
    pub fn too_large(&self) -> usize {
        self.too_large
    }

    /// How many items were skipped because they had no readable ID,
    /// since the last sync or full walk began.
    pub fn malformed(&self) -> usize {
        self.malformed
    }

    /// The last finished full walk, when polled.
    pub fn last_walk(&self) -> Option<WalkStats> {
        self.last_walk
    }

    /// Says which resources this mirror's owner uses itself (the Senders
    /// a device receives from, and what they hang on): at most
    /// [`MAX_PINNED`], the rest of the list is dropped. A pinned resource
    /// is not left out because the mirror is full: it is taken over the
    /// budget, up to [`Config::pinned_bytes`] for all of them together
    /// (one past that is left out and counted:
    /// [`Mirror::pinned_left_out`]).
    ///
    /// One that a live mirror does not hold when it is first pinned (or
    /// holds outdated) is fetched. A polled mirror reads it by ID at
    /// once, and reads all of them by ID before any page of a full
    /// walk. A subscribed mirror syncs again instead, no sooner than
    /// [`Config::full_min`] after its last whole sync: an answer to a
    /// read by ID cannot be put in order with the Grains (a registry
    /// sends none for a resource added and removed within one update
    /// interval, and the answer would bring back what is gone), and a
    /// first Grain can.
    pub fn set_pinned(&mut self, pinned: &[(Kind, Uuid)]) {
        let before = std::mem::take(&mut self.pinned);
        self.pinned = pinned.iter().copied().take(MAX_PINNED).collect();
        self.pinned.sort_unstable();
        self.pinned.dedup();
        self.pinned_memory = self
            .pinned
            .iter()
            .filter_map(|(kind, id)| self.store[kind.index()].get(id))
            .map(Entry::cost)
            .sum();
        let pinned = &self.pinned;
        self.pin_queue.retain(|p| pinned.binary_search(p).is_ok());
        // Before the first whole sync, and while stale, the sync to come
        // brings them (a pinned resource is taken as it is met).
        if self.source.api != Api::Query || self.freshness != Freshness::Live {
            return;
        }
        for at in 0..self.pinned.len() {
            let (kind, id) = self.pinned[at];
            let held = self.store[kind.index()]
                .get(&id)
                .is_some_and(|e| !e.outdated);
            if held || before.binary_search(&(kind, id)).is_ok() {
                continue;
            }
            match self.mode {
                Mode::Subscribed => self.pin_sync = true,
                Mode::Polled(_) => self.queue_pin(kind, id),
            }
        }
    }

    fn queue_pin(&mut self, kind: Kind, id: Uuid) {
        let asked = self.pin_call.is_some_and(|(_, k, i)| (k, i) == (kind, id));
        if !asked && !self.pin_queue.contains(&(kind, id)) {
            self.pin_queue.push_back((kind, id));
        }
    }

    /// How many times a pinned resource was not taken (the pinned are
    /// over [`Config::pinned_bytes`] together, or it is larger than
    /// [`Config::max_resource_bytes`]), since the last sync or full walk
    /// began. Not zero means: something its owner uses is not held, or
    /// is held outdated.
    pub fn pinned_left_out(&self) -> usize {
        self.pinned_left_out
    }

    /// How old what is held may be, at `now`. A subscribed mirror that
    /// is live holds what the source has sent: `now`, less
    /// [`Config::max_update_rate_ms`] (and what is on its way). A polled mirror holds what its last finished walks read:
    /// the times they began.
    pub fn as_of(&self, now: Duration) -> AsOf {
        match (self.mode, self.freshness) {
            (Mode::Subscribed, Freshness::Live) => {
                // The registry may hold a change back for as long as the
                // rate asked of the subscription.
                let rate = Duration::from_millis(self.config.max_update_rate_ms.into());
                let at = Some(now.saturating_sub(rate));
                AsOf {
                    changes: at,
                    deletions: at,
                }
            }
            (Mode::Subscribed, Freshness::Stale { since, .. }) => AsOf {
                changes: since,
                deletions: since,
            },
            (Mode::Subscribed, Freshness::Syncing) => AsOf {
                changes: None,
                deletions: None,
            },
            (Mode::Polled(_), _) => AsOf {
                changes: self.as_of_changes,
                deletions: self.as_of_full,
            },
        }
    }

    /// Whether what is registered at IS-04 v1.0 to v1.2 is read too. A
    /// mirror asks a registry for it (`query.downgrade=v1.0`: a v1.3
    /// Query API otherwise leaves such devices out without a word);
    /// `false` once the registry has refused that (400 or 501), or for a
    /// Node API. Then older devices are missing, and a screen says so.
    /// Which versions a device speaks: [`super::node_versions`].
    pub fn reads_older_versions(&self) -> bool {
        self.downgrade && self.source.api == Api::Query
    }

    /// The `source_id` of the Query API instance whose Grains the mirror
    /// last read (cut to 64 characters); `None` when polled.
    pub fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    /// What a sync after a loss did not hold and is kept for now (see
    /// the module, "A registry that restarts"); `None` when nothing is.
    /// `since` is the earliest loss of those that wait, and `until` the
    /// next deadline.
    pub fn unconfirmed(&self) -> Option<Unconfirmed> {
        let since = self.held.iter().map(|h| h.since).min()?;
        let until = self.held.iter().filter_map(|h| h.until).min()?;
        // What the latest sweep of each kind would remove.
        let mut count = 0;
        for kind in Kind::ALL {
            let i = kind.index();
            if self.held.iter().any(|h| h.sweep.kind == kind) {
                count += self.store[i].len() - self.confirmed[i];
            }
        }
        (count > 0).then_some(Unconfirmed {
            count,
            since,
            until,
        })
    }

    /// Whether a resource held is one the source's last sync or full
    /// walk held (or one that changed since), as the source has it. Not
    /// so while a sync is under way, for what [`Mirror::unconfirmed`]
    /// counts, and for a copy that is [`Entry::outdated`].
    pub fn is_confirmed(&self, kind: Kind, id: Uuid) -> bool {
        let i = kind.index();
        self.store[i]
            .get(&id)
            .is_some_and(|e| e.seen == self.generation[i] && !e.outdated)
    }

    /// Whether a resource held is what the source has, as far as it can be
    /// known now: the mirror is live, and the last reading that was whole
    /// had it (or it came since). Unlike
    /// [`is_confirmed`](Self::is_confirmed) this stays so while a polled
    /// source is being read once more.
    pub fn is_current(&self, kind: Kind, id: Uuid) -> bool {
        let i = kind.index();
        self.freshness == Freshness::Live
            && self.store[i]
                .get(&id)
                .is_some_and(|e| e.seen >= self.whole[i] && !e.outdated)
    }

    /// Puts out what is over these bounds, the kinds first that are only
    /// looked at, and nothing that is pinned; it is counted as left out
    /// ([`left_out`](Self::left_out)), and read again when there is room.
    pub(super) fn cut(&mut self, max_bytes: usize, max_resources: usize) {
        for kind in [
            Kind::Flow,
            Kind::Source,
            Kind::Receiver,
            Kind::Sender,
            Kind::Device,
            Kind::Node,
        ] {
            if self.memory <= max_bytes && self.count <= max_resources {
                return;
            }
            let ids = self.store[kind.index()].keys().rev();
            let ids = ids.filter(|id| self.pinned.binary_search(&(kind, **id)).is_err());
            for id in ids.copied().collect::<Vec<Uuid>>() {
                if self.memory <= max_bytes && self.count <= max_resources {
                    return;
                }
                self.remove(kind, id);
                self.left_out += 1;
                self.full_at = (self.config.max_resources, self.config.max_bytes);
            }
        }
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

    /// Takes one resource as the source gave it. `filed` is the ID a
    /// Grain filed it under: a resource filed under another's ID is not
    /// taken.
    fn upsert(&mut self, kind: Kind, raw: &str, filed: Option<Uuid>) {
        let Some(head) = Head::read(raw) else {
            self.malformed += 1;
            return;
        };
        let id = head.id;
        if filed.is_some_and(|filed| filed != id) {
            self.malformed += 1;
            return;
        }
        let i = kind.index();
        let generation = self.generation[i];
        // What the owner uses itself is not left out for fullness, up
        // to a bound of its own for all of it together.
        let pinned = self.pinned.binary_search(&(kind, id)).is_ok();
        let held = self.store[i].get_mut(&id);
        let label = clean_label(head.label.as_deref().unwrap_or(""), self.config.label_chars);
        let old = held.as_ref().map_or(0, |e| e.text.len());
        let old_cost = held.as_ref().map_or(0, |e| e.cost());
        let new_cost = cost(raw.len(), label.len());
        let same = held.as_ref().is_some_and(|e| *e.text == *raw);
        let too_large = raw.len() > self.config.max_resource_bytes;
        // An update that takes no more than its old copy always has room:
        // a share made smaller puts nothing out, and nothing out of date.
        let room = (old > 0 && new_cost <= old_cost)
            || (self.memory - old_cost + new_cost <= self.config.max_bytes
                && (old > 0 || self.count < self.config.max_resources));
        let over = pinned && self.pinned_memory - old_cost + new_cost > self.config.pinned_bytes;
        let fits = same || (!too_large && (room || (pinned && !over)));
        if !fits {
            // What was held of it stays, marked as seen (it is still
            // there) and as outdated: an old copy is better than none,
            // and it is not the source's.
            let mut newly = false;
            if let Some(e) = held {
                if e.seen != generation {
                    e.seen = generation;
                    self.confirmed[i] += 1;
                }
                newly = !e.outdated;
                e.outdated = true;
            }
            if newly {
                self.note(kind, id, Change::Changed);
            }
            if too_large {
                self.too_large += 1;
            } else {
                self.left_out += 1;
                self.full_at = (self.config.max_resources, self.config.max_bytes);
            }
            if pinned {
                self.pinned_left_out += 1;
            }
            return;
        }
        match held {
            Some(e) => {
                if e.seen != generation {
                    e.seen = generation;
                    self.confirmed[i] += 1;
                }
                let was_outdated = std::mem::take(&mut e.outdated);
                if !same {
                    e.label = label;
                    e.version = head.version;
                    e.text = raw.into();
                    self.bytes = self.bytes - old + raw.len();
                    self.memory = self.memory - old_cost + new_cost;
                    if pinned {
                        self.pinned_memory = self.pinned_memory - old_cost + new_cost;
                    }
                }
                if !same || was_outdated {
                    self.note(kind, id, Change::Changed);
                }
            }
            None => {
                self.bytes += raw.len();
                self.memory += new_cost;
                if pinned {
                    self.pinned_memory += new_cost;
                }
                self.count += 1;
                self.confirmed[i] += 1;
                let entry = Entry {
                    label,
                    version: head.version,
                    text: raw.into(),
                    outdated: false,
                    seen: generation,
                };
                self.store[i].insert(id, entry);
                self.note(kind, id, Change::Added);
            }
        }
    }

    fn remove(&mut self, kind: Kind, id: Uuid) {
        let i = kind.index();
        if let Some(e) = self.store[i].remove(&id) {
            if self.left_out > 0 {
                self.refill = true;
            }
            self.bytes -= e.text.len();
            self.memory -= e.cost();
            if self.pinned.binary_search(&(kind, id)).is_ok() {
                self.pinned_memory -= e.cost();
            }
            self.count -= 1;
            if e.seen == self.generation[i] {
                self.confirmed[i] -= 1;
            }
            self.note(kind, id, Change::Removed);
        }
    }

    /// One change of a Grain.
    fn change(&mut self, kind: Kind, item: &Item<'_>) {
        let id = item
            .path
            .map(RawValue::get)
            .filter(|raw| raw.starts_with('"') && raw.len() <= 64)
            .and_then(|raw| serde_json::from_str::<String>(raw).ok())
            .and_then(|path| path.parse::<Uuid>().ok());
        let Some(id) = id else {
            self.malformed += 1;
            return;
        };
        match item.post {
            Some(post) => self.upsert(kind, post.get(), Some(id)),
            None => self.remove(kind, id),
        }
    }

    /// A new generation for `kind`: what is taken from now on is marked
    /// with it.
    fn begin(&mut self, kind: Kind) {
        self.generation[kind.index()] = self.next_generation;
        self.confirmed[kind.index()] = 0;
        self.next_generation += 1;
    }

    /// Everything of `kind` not seen in its current generation goes, a
    /// budget's worth at each poll. `wait`: if this reading followed a
    /// loss it may be of a source that has just started, so it goes when
    /// the grace time ends.
    fn sweep(&mut self, kind: Kind, wait: bool) {
        self.whole[kind.index()] = self.generation[kind.index()];
        let sweep = Sweep {
            kind,
            generation: self.generation[kind.index()],
            after: None,
        };
        // A reading of a kind whose removals wait is no proof either
        // (the Nodes may not be back yet): it waits with them, till the
        // latest deadline there is for the kind, and no longer.
        let latest = self
            .held
            .iter()
            .filter(|h| h.sweep.kind == kind)
            .map(|h| (h.since, h.until))
            .max_by_key(|(_, until)| *until);
        // And so it is for a reading of the same instance while some
        // still wait: what waits keeps its deadline.
        let held = match (self.lost, latest) {
            (Some(since), _) if wait => Some(Held {
                sweep: sweep.clone(),
                since,
                until: None,
            }),
            (_, Some((since, until))) => Some(Held {
                sweep: sweep.clone(),
                since,
                until,
            }),
            _ => None,
        };
        match held {
            Some(mut held) => {
                let of_kind = self.held.iter().filter(|h| h.sweep.kind == kind).count();
                let newest = self.held.iter().rposition(|h| h.sweep.kind == kind);
                if let (true, Some(at)) = (of_kind >= MAX_HELD, newest) {
                    let gone = self.held.remove(at);
                    held.since = held.since.min(gone.since);
                }
                self.held.push(held);
            }
            None => {
                // Proof that what is absent is gone: nothing of the
                // kind waits any longer.
                self.held.retain(|h| h.sweep.kind != kind);
                self.sweeps.retain(|s| s.kind != kind);
                self.sweeps.push_back(sweep);
            }
        }
    }

    fn run_sweeps(&mut self, now: Duration) {
        let mut i = 0;
        while i < self.held.len() {
            if self.held[i].until.is_some_and(|until| until <= now) {
                let due = self.held.remove(i);
                self.sweeps.push_back(due.sweep);
            } else {
                i += 1;
            }
        }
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
        if let Some((_, kind, id)) = self.pin_call.take() {
            self.pin_queue.push_front((kind, id));
        }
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
        // What the next sync does not hold may be kept for the grace
        // time. The sweeps of the sync that just failed never got a
        // deadline: it was not whole. Those of earlier syncs keep
        // theirs.
        if reason == StaleReason::WalkTooLong {
            // But a walk that ran out of time read some kinds whole,
            // and a registry too large to walk in time would otherwise
            // never lose anything here: what those kinds no longer hold
            // goes after the grace time, as after a whole walk.
            for held in &mut self.held {
                held.until.get_or_insert(now + self.config.grace);
            }
        }
        self.held.retain(|h| h.until.is_some());
        self.lost.get_or_insert(now);
        if self.instance_before.is_none() {
            self.instance_before = self.instance.take();
        }
        self.instance = None;
        // Only a source that stayed up for a while starts from the first
        // backoff again.
        let up = self.up_since.take();
        if up.is_some_and(|since| now.saturating_sub(since) >= self.config.backoff_reset) {
            self.backoff = self.config.backoff_first;
        }
        let wait = self.jitter(self.backoff);
        self.retry_at = Some(now + wait);
        self.next_full = now + wait;
        self.backoff = (self.backoff * 2).min(self.config.backoff_max);
    }

    /// A whole sync, or a full walk, has succeeded.
    fn live(&mut self, now: Duration) {
        self.freshness = Freshness::Live;
        self.up_since.get_or_insert(now);
        if self.left_out == 0 {
            self.refill = false;
            self.refill_wait = Duration::ZERO;
        }
        self.refill_at = self.refill_at.max(now + self.config.full_min);
        self.lost = None;
        self.instance_before = None;
        // The grace time starts now, at the whole sync, for what this
        // sync was the first not to hold.
        for held in &mut self.held {
            held.until.get_or_insert(now + self.config.grace);
        }
    }

    fn turn_to_polling(&mut self, now: Duration, why: PolledWhy) {
        self.drop_connections();
        self.mode = Mode::Polled(why);
        self.next_full = now;
        self.retry_at = None;
        self.stale(now, StaleReason::ChangingToPolling);
        let after = self.config.resubscribe_after;
        let soon = self
            .resubscribed
            .take()
            .is_some_and(|at| now.saturating_sub(at) < after);
        self.probe_wait = if soon {
            (self.probe_wait * 2).min(after.max(Duration::from_secs(86_400)))
        } else {
            after
        };
        self.probe = None;
        self.probe_at = Some(now + self.probe_wait);
    }

    /// Whether a polled registry is to be asked for a subscription once
    /// it is live: when.
    fn next_probe(&self) -> Option<Duration> {
        let polled = self.source.api == Api::Query
            && matches!(self.mode, Mode::Polled(_))
            && !self.held_back;
        (polled && self.probe.is_none() && self.freshness == Freshness::Live)
            .then_some(self.probe_at)?
    }

    /// The answer to the subscription tried while polling. Only one that
    /// gives a socket changes anything: until then the pages go on.
    fn probed(&mut self, now: Duration, outcome: Outcome) {
        let Outcome::Answer(answer) = outcome else {
            return;
        };
        if self.freshness != Freshness::Live || !matches!(answer.status, 200 | 201) {
            return;
        }
        let Ok(link) = self.socket_of(&answer.body) else {
            return;
        };
        self.drop_connections();
        self.mode = Mode::Subscribed;
        self.resubscribed = Some(now);
        self.stale(now, StaleReason::ChangingToSubscribing);
        // What a poll read has no identity: what the first Grains do not
        // hold waits out the grace time.
        self.lost.get_or_insert(now);
        self.instance_before = None;
        self.count_again();
        self.open(0, link);
    }

    /// When [`poll`](Self::poll) next has something to do if nothing
    /// else happens, by the monotonic clock.
    pub fn wake_at(&self, now: Duration) -> Option<Duration> {
        if !self.queue.is_empty() || !self.sweeps.is_empty() {
            return Some(now);
        }
        let mut at: Option<Duration> = None;
        let mut sooner = |d: Duration| at = Some(at.map_or(d, |a| a.min(d)));
        for held in &self.held {
            if let Some(until) = held.until {
                sooner(until);
            }
        }
        for sub in &self.subs {
            if let Sub::Syncing(_, deadline) = sub {
                sooner(*deadline);
            }
        }
        if let Some(walk) = &self.walk {
            sooner(walk.started + self.config.walk_timeout);
        }
        if self.pin_call.is_none() && !self.pin_queue.is_empty() {
            sooner(self.pin_retry.max(self.retry_at.unwrap_or(now)).max(now));
        }
        if self.refill_wanted() {
            sooner(self.refill_at.max(now));
        }
        if let Some(at) = self.next_probe() {
            sooner(at.max(now));
        }
        match self.retry_at {
            Some(retry) => sooner(retry),
            None => match self.mode {
                Mode::Subscribed => {
                    if self.next_subscription().is_some() {
                        sooner(now);
                    }
                }
                Mode::Polled(_) => match &self.walk {
                    // (A walk waits for a read by ID that is out.)
                    None if self.pin_call.is_some() => {}
                    None => {
                        sooner(self.next_full);
                        if self.asks_changes() {
                            sooner(self.next_changes);
                        }
                    }
                    Some(walk) if walk.call.is_none() && self.pin_call.is_none() => {
                        sooner(now);
                    }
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
        self.run_sweeps(now);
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
        // One deadline for a whole walk, however each call does.
        if self
            .walk
            .as_ref()
            .is_some_and(|w| now >= w.started + self.config.walk_timeout)
        {
            self.fail(now, StaleReason::WalkTooLong);
            return self.queue.pop_front();
        }
        if let Some(call) = self.poll_pin(now) {
            return Some(call);
        }
        if self.next_probe().is_some_and(|at| now >= at) {
            let id = CallId(self.id());
            self.probe = Some(id);
            self.probe_at = Some(now + self.probe_wait);
            return Some(self.subscribe(id, 0));
        }
        if self.refill_due(now) {
            // There is room, and something was left out (or something
            // newly pinned is not held): one sync to fill up, of the
            // same registry (nothing is lost, so what it
            // does not hold goes at once).
            self.refill = false;
            self.pin_sync = false;
            self.refill_wait = (self.refill_wait * 2)
                .max(self.config.full_min)
                .min(self.config.poll_max.max(self.config.full_min));
            self.refill_at = now + self.refill_wait;
            // Until that sync is whole, a change may be missed: not
            // live.
            self.stale(now, StaleReason::FillingUp);
            self.drop_connections();
            if let Some(call) = self.queue.pop_front() {
                return Some(call);
            }
        }
        match self.mode {
            Mode::Subscribed => self.poll_subscribed(),
            Mode::Polled(_) => self.poll_walk(now),
        }
    }

    /// Whether a sync to fill up is due: subscribed and live (a polled
    /// mirror meets what it left out again at every full walk), room,
    /// something left out, and not too soon after the last such sync.
    fn refill_due(&self, now: Duration) -> bool {
        self.refill_wanted() && now >= self.refill_at
    }

    /// Whether a sync to fill up, or for a pin, waits for its time.
    fn refill_wanted(&self) -> bool {
        let room = self.count < self.config.max_resources && self.memory < self.config.max_bytes;
        ((self.refill && room) || self.pin_sync)
            && self.mode == Mode::Subscribed
            && self.freshness == Freshness::Live
    }

    /// The next pinned resource to read by ID, one at a time.
    fn poll_pin(&mut self, now: Duration) -> Option<Call> {
        if self.pin_call.is_some() || now < self.pin_retry {
            return None;
        }
        let (kind, id) = self.pin_queue.pop_front()?;
        let call = CallId(self.id());
        self.pin_call = Some((call, kind, id));
        Some(Call::Http {
            id: call,
            method: "GET",
            target: format!("/x-nmos/query/v1.3/{}/{id}{}", kind.plural(), {
                if self.downgrade {
                    "?query.downgrade=v1.0"
                } else {
                    ""
                }
            }),
            body: None,
            limit: self.config.max_resource_bytes,
            timeout: self.config.call_timeout,
        })
    }

    /// A pinned resource was read by ID, or was not.
    fn pin_answer(&mut self, now: Duration, kind: Kind, id: Uuid, outcome: Outcome) {
        match outcome {
            Outcome::Answer(a) if a.status == 200 => {
                if a.body.len() > self.config.max_resource_bytes {
                    self.too_large += 1;
                    self.pinned_left_out += 1;
                } else if let Ok(text) = core::str::from_utf8(&a.body) {
                    // Never an older version over a newer one.
                    let held = self.store[kind.index()].get(&id).and_then(|e| e.version);
                    let read = Head::read(text.trim()).and_then(|h| h.version);
                    if held.is_some_and(|held| read.is_none_or(|read| read < held)) {
                        return;
                    }
                    // Under the ID asked for, and no other.
                    self.upsert(kind, text.trim(), Some(id));
                } else {
                    self.malformed += 1;
                }
            }
            // Not there (404), not to be had at this version (409), or
            // any other no: its page or its Grain says what there is.
            Outcome::Answer(_) => {}
            Outcome::TooLarge { .. } | Outcome::Failed(Failure::TooLarge) => {
                self.too_large += 1;
                self.pinned_left_out += 1;
            }
            // No answer: asked again, later, after the others.
            Outcome::Failed(_) => {
                if self.pinned.binary_search(&(kind, id)).is_ok() {
                    self.pin_queue.push_back((kind, id));
                }
                self.pin_retry = now + self.config.poll_min;
            }
        }
    }

    /// The kind to subscribe to next: one at a time, so that only one
    /// first Grain is ever in memory.
    fn next_subscription(&self) -> Option<usize> {
        if self.held_back || self.is_opening() {
            return None;
        }
        self.subs.iter().position(|s| *s == Sub::Idle)
    }

    fn poll_subscribed(&mut self) -> Option<Call> {
        let i = self.next_subscription()?;
        if self.subs.iter().all(|s| *s == Sub::Idle) {
            // A sync of everything begins.
            self.count_again();
        }
        let id = CallId(self.id());
        self.subs[i] = Sub::Posting(id);
        Some(self.subscribe(id, i))
    }

    /// What was passed over is counted from here on.
    fn count_again(&mut self) {
        self.left_out = 0;
        self.too_large = 0;
        self.malformed = 0;
        self.pinned_left_out = 0;
    }

    /// The request for a subscription to one kind.
    fn subscribe(&self, id: CallId, i: usize) -> Call {
        let kind = Kind::ALL[i];
        let params = if self.downgrade {
            serde_json::json!({"query.downgrade": "v1.0"})
        } else {
            serde_json::json!({})
        };
        let body = serde_json::json!({
            "max_update_rate_ms": self.config.max_update_rate_ms,
            "resource_path": format!("/{}", kind.plural()),
            "params": params,
            "persist": false,
            "secure": false,
        });
        Call::Http {
            id,
            method: "POST",
            target: "/x-nmos/query/v1.3/subscriptions".into(),
            body: Some(body.to_string().into_bytes()),
            limit: self.config.subscription_bytes,
            timeout: self.config.call_timeout,
        }
    }

    /// Whether this mirror asks for what changed between full walks: a
    /// polled registry that has had a full walk.
    fn asks_changes(&self) -> bool {
        self.source.api == Api::Query
            && self.freshness == Freshness::Live
            && self.cursors.iter().all(Option::is_some)
    }

    fn first_step(&self, full: bool) -> Step {
        if full && self.source.api == Api::Query {
            Step::Cursor
        } else {
            Step::Page
        }
    }

    fn poll_walk(&mut self, now: Duration) -> Option<Call> {
        // One pinned resource is being read by ID: the pages wait.
        if self.pin_call.is_some() {
            return None;
        }
        if self.walk.is_none() {
            let full = if now >= self.next_full {
                true
            } else if self.asks_changes() && now >= self.next_changes {
                false
            } else {
                return None;
            };
            if full {
                self.count_again();
                self.begin(Kind::ALL[0]);
            }
            self.walk = Some(Walk {
                full,
                started: now,
                kind: 0,
                step: self.first_step(full),
                since: if full {
                    TaiTime::ZERO
                } else {
                    self.cursors[0].unwrap_or(TaiTime::ZERO)
                },
                pages: 0,
                limit: self.config.page_limit.max(1),
                bytes: 0,
                calls: 0,
                call: None,
            });
            if full && self.source.api == Api::Query {
                // What is pinned is read first, by ID, before any page.
                for at in 0..self.pinned.len() {
                    let (kind, id) = self.pinned[at];
                    self.queue_pin(kind, id);
                }
                if let Some(call) = self.poll_pin(now) {
                    return Some(call);
                }
            }
        }
        let id = CallId(self.id());
        let walk = self.walk.as_mut()?;
        if walk.call.is_some() {
            return None;
        }
        walk.call = Some(id);
        walk.calls += 1;
        let kind = Kind::ALL[walk.kind];
        let order = if walk.full { "create" } else { "update" };
        let down = if self.downgrade {
            "query.downgrade=v1.0&"
        } else {
            ""
        };
        let target = match (self.source.api, kind, walk.step) {
            (Api::Node, Kind::Node, _) => "/x-nmos/node/v1.3/self".to_string(),
            (Api::Node, _, _) => format!("/x-nmos/node/v1.3/{}", kind.plural()),
            (Api::Query, _, Step::Cursor) => format!(
                "/x-nmos/query/v1.3/{}?{down}paging.order=update&paging.limit=1",
                kind.plural()
            ),
            (Api::Query, _, Step::Page) => format!(
                "/x-nmos/query/v1.3/{}?{down}paging.order={order}&paging.limit={}&paging.since={}",
                kind.plural(),
                walk.limit,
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
        } else if self.probe == Some(id) {
            self.probe = None;
            self.probed(now, outcome);
        } else if let Some((_, kind, pin)) = self.pin_call.filter(|(c, ..)| *c == id) {
            self.pin_call = None;
            self.pin_answer(now, kind, pin, outcome);
        } else if self.walk.as_ref().is_some_and(|w| w.call == Some(id)) {
            self.page(now, outcome);
        }
    }

    fn subscribed(&mut self, now: Duration, i: usize, outcome: Outcome) {
        let answer = match outcome {
            Outcome::Failed(failure) => return self.fail(now, StaleReason::Call(failure)),
            Outcome::TooLarge { .. } => {
                return self.fail(now, StaleReason::Call(Failure::TooLarge));
            }
            Outcome::Answer(answer) => answer,
        };
        match answer.status {
            200 | 201 => {}
            // It may be the downgrade it does not take: once without.
            400 | 501 if self.downgrade => {
                self.downgrade = false;
                self.subs[i] = Sub::Idle;
                return;
            }
            // No subscriptions here: read it by pages.
            404 | 405 | 501 => return self.turn_to_polling(now, PolledWhy::NoSubscriptions),
            status => return self.fail(now, StaleReason::Status(status)),
        }
        match self.socket_of(&answer.body) {
            Ok(link) => self.open(i, link),
            Err(reason) => self.fail(now, reason),
        }
    }

    /// The WebSocket an answer to a subscription request names.
    fn socket_of(&self, body: &[u8]) -> Result<Link, StaleReason> {
        #[derive(Deserialize)]
        struct Subscription {
            ws_href: String,
        }
        if body.len() > self.config.subscription_bytes {
            return Err(StaleReason::Call(Failure::TooLarge));
        }
        let Subscription { ws_href } =
            serde_json::from_slice(body).map_err(|_| StaleReason::BadAnswer)?;
        link::check_ws(&ws_href, self.source.addr).map_err(StaleReason::Link)
    }

    fn open(&mut self, i: usize, link: Link) {
        let socket = SocketId(self.id());
        self.subs[i] = Sub::Opening(socket);
        self.queue.push_back(Call::Open {
            socket,
            addr: link.addr,
            target: link.target,
            first_message_limit: self.config.sync_grain_bytes,
            message_limit: self.config.grain_bytes,
            timeout: self.config.call_timeout,
        });
    }

    /// A page was too large to read.
    fn page_too_large(&mut self, now: Duration, paging_until: Option<String>) {
        let api = self.source.api;
        let Some(walk) = self.walk.as_mut() else {
            return;
        };
        walk.call = None;
        if api == Api::Node {
            // No paging: this kind of this Node is not read, what is
            // held of it stays, and the other kinds are read.
            self.too_large += 1;
            return self.next_kind(now, false);
        }
        if walk.step == Step::Cursor {
            // One resource was asked for, for the head only. No head, no
            // paging: see `page`.
            walk.step = Step::Page;
            let at = walk.kind;
            let newest = paging_until.and_then(|u| u.parse::<TaiTime>().ok());
            return self.cursor(now, at, newest);
        }
        walk.pages += 1;
        if walk.pages >= self.config.max_pages {
            return self.fail(now, StaleReason::TooManyPages);
        }
        if walk.limit > 1 {
            walk.limit /= 2;
            return;
        }
        // One resource, too large: passed over by what the head said.
        let since = walk.since;
        match paging_until.and_then(|u| u.parse::<TaiTime>().ok()) {
            Some(until) if until > since => {
                walk.since = until;
                if !walk.full {
                    self.cursors[walk.kind] = Some(until);
                }
                self.too_large += 1;
            }
            Some(_) => self.fail(now, StaleReason::PagingStuck),
            // No way past it (a registry that does not page, and a list
            // too large whole): this kind is not read, what is held of
            // it stays, and the other kinds are read.
            None => {
                self.too_large += 1;
                self.next_kind(now, false);
            }
        }
    }

    fn page(&mut self, now: Duration, outcome: Outcome) {
        let answer = match outcome {
            Outcome::Failed(Failure::TooLarge) => return self.page_too_large(now, None),
            Outcome::TooLarge { paging_until } => return self.page_too_large(now, paging_until),
            Outcome::Failed(failure) => return self.fail(now, StaleReason::Call(failure)),
            Outcome::Answer(answer) => answer,
        };
        if matches!(answer.status, 400 | 501) && self.downgrade && self.source.api == Api::Query {
            // It may be the downgrade it does not take: the same call
            // once more without, and none with it from now on.
            self.downgrade = false;
            if let Some(walk) = self.walk.as_mut() {
                walk.call = None;
                walk.calls = walk.calls.saturating_sub(1);
            }
            return;
        }
        if answer.status != 200 {
            return self.fail(now, StaleReason::Status(answer.status));
        }
        if answer.body.len() > self.config.page_bytes {
            return self.page_too_large(now, answer.paging_until);
        }
        let Some(walk) = self.walk.as_mut() else {
            return;
        };
        walk.call = None;
        walk.bytes += answer.body.len();
        let kind = Kind::ALL[walk.kind];
        let until = answer.paging_until.as_ref().map(|u| u.parse::<TaiTime>());
        if walk.step == Step::Cursor {
            // Only the head is wanted: the newest update there is. With
            // no such head the registry does not page: there is nowhere
            // to go on from, and no ask for what changed.
            let newest = match until {
                Some(Ok(until)) => Some(until),
                Some(Err(_)) => return self.fail(now, StaleReason::BadAnswer),
                None => None,
            };
            walk.step = Step::Page;
            let at = walk.kind;
            return self.cursor(now, at, newest);
        }
        walk.pages += 1;
        let (since, pages, full, at) = (walk.since, walk.pages, walk.full, walk.kind);
        let asked = walk.limit;
        walk.limit = (walk.limit * 2).min(self.config.page_limit.max(1));
        let Ok(text) = core::str::from_utf8(&answer.body) else {
            return self.fail(now, StaleReason::BadAnswer);
        };
        if scratch(text) > self.config.max_resource_bytes {
            // Its text is within its bound, and reading it would not be.
            if let Some(walk) = self.walk.as_mut() {
                walk.pages -= 1;
                walk.limit = asked;
            }
            return self.page_too_large(now, answer.paging_until);
        }
        let single = self.source.api == Api::Node && kind == Kind::Node;
        let read = if single {
            self.upsert(kind, text.trim(), None);
            Ok(1)
        } else {
            let seed = Elements {
                mirror: self,
                kind,
                changes: false,
            };
            let mut de = serde_json::Deserializer::from_str(text);
            seed.deserialize(&mut de).and_then(|n| de.end().map(|()| n))
        };
        let Ok(items) = read else {
            return self.fail(now, StaleReason::BadAnswer);
        };
        // More of this kind? Only a Query API pages, and only by its
        // `X-Paging-Until`: no `Link` is followed.
        // No `X-Paging-Until`: the registry does not page, and this was
        // the whole list.
        if self.source.api == Api::Query && items > 0 && until.is_some() {
            let Some(Ok(until)) = until else {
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
            if !full {
                self.cursors[at] = Some(until);
            }
            return;
        }
        self.next_kind(now, true);
    }

    /// The newest update time of a kind, read before a full walk of it:
    /// where the asks for what changed go on from.
    fn cursor(&mut self, _now: Duration, kind: usize, newest: Option<TaiTime>) {
        self.cursors[kind] = newest;
    }

    /// The walk has done with a kind. `read`: all of it was read, so
    /// what a full walk did not meet goes.
    fn next_kind(&mut self, now: Duration, read: bool) {
        let Some(walk) = self.walk.as_ref() else {
            return;
        };
        let (full, at) = (walk.full, walk.kind);
        if full && read {
            // A polled registry has no identity, and a restart of it
            // between two walks shows in no failed call: what a walk
            // does not hold always waits out the grace time. A Node's
            // own lists are the Node's word: what is not in them is
            // gone.
            if self.source.api == Api::Query {
                self.lost.get_or_insert(now);
            }
            self.sweep(Kind::ALL[at], true);
        }
        let step = self.first_step(full);
        let next = at + 1;
        let since = match Kind::ALL.get(next) {
            Some(_) if !full => self.cursors[next].unwrap_or(TaiTime::ZERO),
            _ => TaiTime::ZERO,
        };
        let limit = self.config.page_limit.max(1);
        let Some(walk) = self.walk.as_mut() else {
            return;
        };
        walk.kind = next;
        walk.step = step;
        walk.since = since;
        walk.pages = 0;
        walk.limit = limit;
        if let Some(next) = Kind::ALL.get(next).copied() {
            if full {
                self.begin(next);
            }
            return;
        }
        // The walk is over.
        let took = now.saturating_sub(walk.started);
        let (bytes, calls, started) = (walk.bytes, walk.calls, walk.started);
        self.walk = None;
        self.next_changes = now + self.config.poll_min;
        self.as_of_changes = Some(started);
        if !full {
            return;
        }
        self.as_of_full = Some(started);
        // The next full walk begins after an interval that grows with
        // what this one cost, counted from now: they never overlap.
        let least = match self.source.api {
            Api::Query => self.config.full_min,
            Api::Node => self.config.poll_min,
        };
        let by_size =
            Duration::from_secs_f64(bytes as f64 / self.config.poll_bytes_per_sec.max(1) as f64);
        let next_in = least
            .max(took.saturating_mul(10))
            .max(by_size)
            .min(self.config.poll_max.max(least));
        self.next_full = now + next_in;
        self.last_walk = Some(WalkStats {
            took,
            bytes,
            calls,
            next_in,
        });
        self.live(now);
    }

    /// A WebSocket opened: its first Grain is now due.
    pub fn opened(&mut self, now: Duration, socket: SocketId) {
        if let Some(sub) = self.subs.iter_mut().find(|s| **s == Sub::Opening(socket)) {
            *sub = Sub::Syncing(socket, now + self.config.sync_timeout);
        }
    }

    /// A Grain was over its bound: the first of a subscription, or a
    /// later one.
    fn grain_too_large(&mut self, now: Duration, first: bool) {
        // The next first Grain would be as large: no loop of syncs.
        let again = self
            .grain_over
            .is_some_and(|at| now.saturating_sub(at) <= self.config.poll_max * 2);
        if first || again {
            return self.turn_to_polling(now, PolledWhy::GrainTooLarge);
        }
        self.grain_over = Some(now);
        self.fail(now, StaleReason::GrainTooLarge);
    }

    /// A WebSocket ended. One the mirror has already closed is ignored.
    pub fn closed(&mut self, now: Duration, socket: SocketId, why: Closed) {
        let Some(sub) = self.subs.iter_mut().find(|s| s.socket() == Some(socket)) else {
            return;
        };
        let first = !matches!(sub, Sub::Live(_));
        // It is gone: nothing to close.
        *sub = Sub::Idle;
        match why {
            Closed::TooLarge => self.grain_too_large(now, first),
            Closed::Other => self.fail(now, StaleReason::SocketClosed),
        }
    }

    /// A text message on a WebSocket: one data Grain.
    pub fn grain(&mut self, now: Duration, socket: SocketId, text: &str) {
        let Some(i) = self.subs.iter().position(|s| s.socket() == Some(socket)) else {
            return;
        };
        let first = !matches!(self.subs[i], Sub::Live(_));
        let limit = if first {
            self.config.sync_grain_bytes
        } else {
            self.config.grain_bytes
        };
        if text.len() > limit || scratch(text) > self.config.max_resource_bytes {
            return self.grain_too_large(now, first);
        }
        let kind = Kind::ALL[i];
        if first {
            // The first Grain holds everything of its kind.
            self.begin(kind);
        }
        // `{"grain": {"data": [...]}, "source_id": "..."}`, each change
        // taken as it is read.
        let seed = GrainSeed {
            data: Keyed {
                key: "data",
                inner: Elements {
                    mirror: self,
                    kind,
                    changes: true,
                },
            },
        };
        let mut de = serde_json::Deserializer::from_str(text);
        let read = seed.deserialize(&mut de).and_then(|found| {
            de.end()?;
            Ok(found)
        });
        let Ok((Some(_), instance)) = read else {
            return self.fail(now, StaleReason::BadGrain);
        };
        if first {
            // The same instance as before the loss lost nothing: what
            // it does not hold is gone. Another, or one that does not
            // say, may have just started.
            let same = instance.is_some() && instance == self.instance_before;
            self.instance = instance;
            self.sweep(kind, !same);
            self.subs[i] = Sub::Live(socket);
            if self.subs.iter().all(|s| matches!(s, Sub::Live(_))) {
                self.live(now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_cut_and_cleaned() {
        let label = "a\u{1b}[31mb\nc\u{85}d";
        assert_eq!(&*clean_label(label, 64), "a [31mb c d");
        assert_eq!(&*clean_label(label, 3), "a [");
    }

    #[test]
    fn a_resources_head_is_read_without_its_body() {
        let head = Head::read(r#"{"label":"L","x":[1,{"id":"no"}],"id":"5a5a5a5a-0000-4000-8000-000000000001","version":"7:5"}"#).unwrap();
        assert_eq!(head.id.to_string(), "5a5a5a5a-0000-4000-8000-000000000001");
        assert_eq!(
            (head.label.as_deref(), head.version),
            (Some("L"), "7:5".parse().ok())
        );
        // A label or a version of another type is no label, not a fault.
        let head =
            Head::read(r#"{"id":"5a5a5a5a-0000-4000-8000-000000000001","label":5,"version":[]}"#)
                .unwrap();
        assert_eq!((head.label, head.version), (None, None));
        for bad in [
            "[]",
            r#"["5a5a5a5a-0000-4000-8000-000000000001"]"#,
            "{}",
            r#"{"id":5}"#,
            r#"{"id":"x"}"#,
            r#"{"id":"5a5a5a5a-0000-4000-8000-000000000001","id":"5a5a5a5a-0000-4000-8000-000000000002"}"#,
            r#"{"id":"5a5a5a5a-0000-4000-8000-000000000001""#,
            "null",
        ] {
            assert!(Head::read(bad).is_none(), "{bad}");
        }
    }
}
