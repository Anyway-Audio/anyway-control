// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! [`Session`]: one device, over whatever transport the host opens, with
//! no I/O and no clock of its own.

use aes70_controller::generic::{self, Reading};
use aes70_controller::mirror::{Change, Mirror, MirrorLimits, MirrorState};
use aes70_controller::model::{EventId, MethodInfo, PropertyId};
use aes70_controller::ocp1::Value;
use aes70_controller::{
    Answer, Call, CloseReason, CommandId, Connection, Error, Event as ConnEvent, Limits,
    Notification, Token,
};
use std::collections::VecDeque;
use std::fmt;

/// How long a session must stay `Live` before the wait between attempts
/// starts again from `Options::first_retry_ms` (and `failed_attempts`
/// from 0): a device that reaches `Live` and then fails at once still
/// backs off.
pub const STABLE_LIVE_MS: u64 = 10_000;

/// The least time between opening a transport and dropping it for a new
/// keep-alive interval ([`Session::set_keep_alive`]): changes made sooner
/// wait until then, so a page flipping the interval cannot make a
/// reconnect storm.
pub const KEEP_ALIVE_CHANGE_MIN_MS: u64 = 10_000;

/// How a session connects and reconnects, and what it holds.
///
/// Built by [`Options::new`] with a seed, fields then set one by one: more
/// may come, so it cannot be written as a struct literal outside this
/// crate. There is no `Default`: the seed must be given.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Options {
    /// The connection's limits and timing, `keep_alive_ms` among them
    /// (default 1000; see [`Session::set_keep_alive`]).
    pub limits: Limits,
    /// What the live mirror holds. One page holding many engines bounds
    /// each with `max_total_bytes`.
    pub mirror: MirrorLimits,
    /// The wait after the first failed attempt or a loss, in ms (default
    /// 1000). Doubled after each attempt that does not stay `Live` for
    /// [`STABLE_LIVE_MS`], up to `max_retry_ms`.
    pub first_retry_ms: u64,
    /// The longest wait between attempts, in ms (default 30,000).
    pub max_retry_ms: u64,
    /// How long the host has to open a transport the session asked for,
    /// in ms (default 10,000); then the attempt fails.
    pub connect_timeout_ms: u64,
    /// Whether to try again after a loss or a failed attempt (default
    /// true). Off, the first loss closes the session.
    pub reconnect: bool,
    /// Seeds the jitter of the waits between attempts, so that many
    /// sessions lost at once do not all come back at once. Given to
    /// [`Options::new`]: the host draws it from a random source (the wasm
    /// exports use `crypto.getRandomValues`).
    pub seed: u64,
    /// Notification, `State`, `Subscribed` and `Lapse` events held for
    /// [`Session::poll_event`] (default 4096). Past it a notification,
    /// `Subscribed` or `Lapse` is dropped and counted
    /// ([`Session::dropped_notifications`], [`Session::dropped_events`]),
    /// and a `State` replaces the latest one queued, in its place (so the
    /// order between kinds is not kept while full). Answers and `Dropped`
    /// are outside it: reads and calls are `Busy` while the events queued
    /// and the requests open reach it, so at most `2 * max_events + 1`
    /// events wait. The mirror's changes have their own bound,
    /// `MirrorLimits::max_changes`.
    pub max_events: usize,
}

impl Options {
    /// The defaults, with the jitter seeded by `seed`.
    pub fn new(seed: u64) -> Options {
        Options {
            limits: Limits::default(),
            mirror: MirrorLimits::default(),
            first_retry_ms: 1000,
            max_retry_ms: 30_000,
            connect_timeout_ms: 10_000,
            reconnect: true,
            seed,
            max_events: 4096,
        }
    }
}

/// Names one transport the session asked for (see [`Session::transport`]).
/// Each attempt has a new one, so events of an old transport are told
/// apart and ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TransportId(u32);

impl TransportId {
    /// The number, as the host stores it (a JavaScript number).
    pub fn get(self) -> u32 {
        self.0
    }
}

impl From<u32> for TransportId {
    fn from(raw: u32) -> Self {
        TransportId(raw)
    }
}

/// Names one request (a read or a call) until its [`Event::Answer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RequestId(u32);

impl RequestId {
    pub fn get(self) -> u32 {
        self.0
    }
}

/// Where a session is, and what the host does in each state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    /// A transport is wanted and not yet open: open one for
    /// [`Session::transport`] (a WebSocket) and call
    /// [`Session::transport_opened`] when it is, or
    /// [`Session::transport_closed`] when it fails.
    Connecting,
    /// The transport is open; the mirror reads the device. Move bytes
    /// both ways.
    Syncing,
    /// The mirror holds the device and follows it. Move bytes both ways.
    Live,
    /// The last transport was lost or an attempt failed
    /// ([`Session::reason`] says why). Close any transport still open; the
    /// session asks for a new one at [`Session::retry_at`]
    /// ([`Session::retry_now`] skips the wait). The mirror shows the
    /// device as last seen, its values `Stale`.
    Waiting,
    /// For good: [`Session::close`] was called, or the transport was lost
    /// with `Options::reconnect` off. Close any transport still open and
    /// drop the session.
    Closed,
}

impl State {
    /// The state's name in lower case, as JavaScript sees it.
    pub fn name(self) -> &'static str {
        match self {
            State::Connecting => "connecting",
            State::Syncing => "syncing",
            State::Live => "live",
            State::Waiting => "waiting",
            State::Closed => "closed",
        }
    }
}

/// Why a session's transport ended.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Reason {
    /// The connection core closed it: bytes that do not decode
    /// (`BadPdu`), nothing heard for three keep-alive intervals
    /// (`KeepAliveLost`), or a limit passed.
    Connection(CloseReason),
    /// The host said the transport closed or failed.
    TransportClosed,
    /// The host did not open the transport within
    /// `Options::connect_timeout_ms`.
    ConnectTimeout,
    /// [`Session::set_keep_alive`] changed the interval: a new connection
    /// declares it.
    KeepAliveChanged,
    /// [`Session::close`].
    Local,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Connection(r) => write!(f, "{r}"),
            Reason::TransportClosed => f.write_str("the transport closed"),
            Reason::ConnectTimeout => f.write_str("the transport did not open in time"),
            Reason::KeepAliveChanged => f.write_str("reconnecting with a new keep-alive interval"),
            Reason::Local => f.write_str("closed locally"),
        }
    }
}

/// A request's result.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Answered {
    /// [`Session::read`]: the value and, when the getter gives them, its
    /// limits.
    Reading(Reading),
    /// [`Session::call`]: the method's outputs, in model order.
    Outputs(Vec<Value>),
    /// [`Session::call_raw`]: the answer's parameters, not decoded.
    Raw(Answer),
}

/// What a session has to tell the host; see [`Session::poll_event`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// The session's state changed, at that moment: for `Waiting` and
    /// `Closed` the reason the transport ended, for `Waiting` when the next
    /// attempt is; both `None` for the other states.
    State {
        state: State,
        reason: Option<Reason>,
        retry_at: Option<u64>,
    },
    /// A change of the live mirror (never `Change::State`: the session's
    /// own `State` covers it). Read the object or value from
    /// [`Session::mirror`].
    Mirror(Change),
    /// A request ended.
    Answer {
        request: RequestId,
        result: Result<Answered, Error>,
    },
    /// The device's answer to a subscription of [`Session::subscribe`],
    /// on each connection it is made on.
    Subscribed {
        emitter: u32,
        event: EventId,
        result: Result<(), Error>,
    },
    /// A notification of a subscribed event.
    Notification(Notification),
    /// The host called the session `due` ms late or later than the
    /// keep-alive interval allows: its timer did not fire in time (a
    /// hidden browser tab throttles timers). At `now` the session ran what
    /// was due. Given once per deadline missed. A device whose keep-alive
    /// interval passed three times with nothing heard drops the session;
    /// the transport then closes and the session reconnects.
    Lapse { due: u64, now: u64 },
    /// Events were dropped because `Options::max_events` were waiting: the
    /// totals so far. At most one waits at a time, its totals kept up to
    /// date.
    Dropped { notifications: u64, events: u64 },
}

enum Pending {
    Read(RequestId, Token<Reading>),
    Call(RequestId, Token<Vec<Value>>),
    Raw(RequestId, Token<Answer>),
    Subscribe(u32, EventId),
    /// An unsubscribe, or a subscribe unsubscribed since: nobody waits
    /// for its answer.
    Unsubscribe,
}

/// One device, over one transport at a time that the host opens and
/// closes: bytes in, bytes out, time in as milliseconds, the next deadline
/// out. It holds the [`Connection`], the live [`Mirror`], the host's
/// requests and subscriptions, and the reconnection schedule.
///
/// The host's loop, after every call into the session:
///
/// 1. [`transport`](Session::transport): the transport the session wants
///    open. Close any open transport with another ID (or when it is
///    `None`); open one for the ID when none is open.
/// 2. [`transmit`](Session::transmit): send the bytes on the open
///    transport.
/// 3. [`poll_event`](Session::poll_event) until `None`.
/// 4. [`next_deadline`](Session::next_deadline): set one timer for it,
///    replacing the last, which calls
///    [`handle_timeout`](Session::handle_timeout).
///
/// Events of a transport report to [`transport_opened`](Session::transport_opened),
/// [`receive`](Session::receive) and [`transport_closed`](Session::transport_closed)
/// with its ID; those of a transport the session no longer wants do
/// nothing. Time is a monotonic count of milliseconds
/// (`performance.now()`); a time earlier than one given before counts as
/// the latest one given. Nothing panics in any state.
pub struct Session {
    options: Options,
    /// The connection: the open one, or a closed stand-in while none is
    /// open (the mirror then records what is wanted).
    conn: Connection,
    /// Whether `conn` is on an open transport.
    open: bool,
    /// The keep-alive interval `conn` declared.
    conn_keep_alive_ms: u32,
    mirror: Mirror,
    /// The transport wanted, opened or not.
    transport: Option<TransportId>,
    next_transport: u32,
    /// When the transport wanted was asked for.
    asked_at: u64,
    retry_at: Option<u64>,
    /// The wait after the next failed attempt.
    delay: u64,
    reached_live: bool,
    /// When the mirror reached `Live` on the open transport.
    live_since: u64,
    /// The transport has stayed `Live` for `STABLE_LIVE_MS`.
    stable: bool,
    /// When the open transport was opened.
    opened_at: u64,
    /// A keep-alive change waits for `KEEP_ALIVE_CHANGE_MIN_MS`.
    keep_alive_change_at: Option<u64>,
    failed_attempts: u32,
    reason: Option<Reason>,
    closed: bool,
    clock: u64,
    rng: u64,
    told: State,
    events: VecDeque<Event>,
    dropped_notifications: u64,
    dropped_events: u64,
    /// Commands waiting for their answers. Vectors rather than maps:
    /// they are short, and each map type costs its own code in the module.
    pending: Vec<(CommandId, Pending)>,
    next_request: u32,
    /// In the order made.
    subscriptions: Vec<(u32, EventId)>,
    /// The deadline a lapse was last given for.
    lapse_told: Option<u64>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("state", &self.state())
            .field("transport", &self.transport)
            .field("reason", &self.reason)
            .field("retry_at", &self.retry_at)
            .field("events", &self.events.len())
            .finish_non_exhaustive()
    }
}

/// A closed connection: what the mirror is given while none is open.
fn stand_in(limits: &Limits, now: u64) -> Connection {
    let mut conn = Connection::new(limits.clone(), now);
    conn.close(CloseReason::Local);
    while conn.poll_event().is_some() {}
    conn
}

impl Session {
    /// A session made at `now`, asking at once for its first transport
    /// (state `Connecting`).
    pub fn new(options: Options, now: u64) -> Session {
        let mut s = Session {
            conn: stand_in(&options.limits, now),
            open: false,
            conn_keep_alive_ms: options.limits.keep_alive_ms,
            mirror: Mirror::new(options.mirror.clone()),
            transport: None,
            next_transport: 1,
            asked_at: now,
            retry_at: None,
            delay: options.first_retry_ms.max(1),
            reached_live: false,
            live_since: now,
            stable: false,
            opened_at: now,
            keep_alive_change_at: None,
            failed_attempts: 0,
            reason: None,
            closed: false,
            clock: now,
            rng: options.seed ^ 0x9E37_79B9_7F4A_7C15,
            told: State::Connecting,
            events: VecDeque::new(),
            dropped_notifications: 0,
            dropped_events: 0,
            pending: Vec::new(),
            next_request: 1,
            subscriptions: Vec::new(),
            lapse_told: None,
            options,
        };
        s.ask_transport(now);
        s
    }

    fn advance(&mut self, now: u64) -> u64 {
        self.clock = self.clock.max(now);
        self.clock
    }

    fn ask_transport(&mut self, now: u64) {
        let id = TransportId(self.next_transport);
        self.next_transport = self.next_transport.wrapping_add(1).max(1);
        self.transport = Some(id);
        self.asked_at = now;
        self.retry_at = None;
    }

    /// The transport the session wants open: `Some` while `Connecting`,
    /// `Syncing` or `Live`; `None` while `Waiting` or `Closed`.
    pub fn transport(&self) -> Option<TransportId> {
        self.transport
    }

    /// Transport `id` is open, at `now`: a new connection starts on it
    /// (its first keep-alive queued), the mirror syncs or recovers, and
    /// the subscriptions are made again. Nothing for another ID, or one
    /// already open.
    pub fn transport_opened(&mut self, id: TransportId, now: u64) {
        let now = self.advance(now);
        if self.transport != Some(id) || self.open || self.closed {
            return;
        }
        self.conn = Connection::new(self.options.limits.clone(), now);
        self.conn_keep_alive_ms = self.options.limits.keep_alive_ms;
        self.open = true;
        self.reached_live = false;
        self.stable = false;
        self.opened_at = now;
        self.keep_alive_change_at = None;
        self.lapse_told = None;
        self.mirror.start(&mut self.conn, now);
        let wanted = self.subscriptions.clone();
        for (emitter, event) in wanted {
            self.send_subscribe(emitter, event, now);
        }
        self.after(now);
    }

    /// Bytes received on transport `id`, in any chunks. Also runs what is
    /// due at `now`, as [`Session::handle_timeout`] would: the device's own
    /// keep-alives then carry the session's out even when the host's timer
    /// is late. Nothing for a transport not open.
    pub fn receive(&mut self, id: TransportId, bytes: &[u8], now: u64) {
        let now = self.advance(now);
        if self.transport != Some(id) || !self.open {
            return;
        }
        self.check_lapse(now);
        self.conn.receive(bytes, now);
        self.conn.handle_timeout(now);
        self.after(now);
    }

    /// Transport `id` closed or failed, at `now`. Nothing for a transport
    /// the session no longer wants.
    pub fn transport_closed(&mut self, id: TransportId, now: u64) {
        let now = self.advance(now);
        if self.transport != Some(id) {
            return;
        }
        if self.open {
            self.conn.close(CloseReason::Transport);
            self.route(now);
        }
        self.lost(Reason::TransportClosed, now, false);
        self.after(now);
    }

    /// The bytes to send on the open transport; empty when there are none
    /// or no transport is open.
    pub fn transmit(&mut self) -> Vec<u8> {
        if self.open {
            self.conn.transmit()
        } else {
            Vec::new()
        }
    }

    /// When [`Session::handle_timeout`] is next due; `None` when nothing
    /// ever is (`Closed`).
    pub fn next_deadline(&self) -> Option<u64> {
        if self.closed {
            return None;
        }
        if self.open {
            return match (self.conn.next_timeout(), self.keep_alive_change_at) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        match (self.transport, self.retry_at) {
            (Some(_), _) => Some(
                self.asked_at
                    .saturating_add(self.options.connect_timeout_ms.max(1)),
            ),
            (None, Some(t)) => Some(t),
            (None, None) => None,
        }
    }

    /// Does what is due at `now`: the connection's keep-alives and command
    /// timeouts, a transport not opened in time, the next attempt after a
    /// wait. A call later than the deadline by the keep-alive interval or
    /// more gives [`Event::Lapse`].
    pub fn handle_timeout(&mut self, now: u64) {
        let now = self.advance(now);
        if self.closed {
            return;
        }
        if self.open {
            self.check_lapse(now);
            self.conn.handle_timeout(now);
            if self.keep_alive_change_at.is_some_and(|t| now >= t) {
                self.keep_alive_change_at = None;
                if self.conn_keep_alive_ms != self.options.limits.keep_alive_ms {
                    self.change_keep_alive(now);
                }
            }
        } else if self.transport.is_some() {
            let due = self
                .asked_at
                .saturating_add(self.options.connect_timeout_ms.max(1));
            if now >= due {
                self.lost(Reason::ConnectTimeout, now, false);
            }
        } else if self.retry_at.is_some_and(|t| now >= t) {
            self.ask_transport(now);
        }
        self.after(now);
    }

    /// Asks for a transport now instead of at [`Session::retry_at`]: for a
    /// page that becomes visible again, or a network that comes back.
    /// Nothing unless `Waiting`.
    pub fn retry_now(&mut self, now: u64) {
        let now = self.advance(now);
        if !self.closed && self.transport.is_none() {
            self.ask_transport(now);
            self.after(now);
        }
    }

    /// The keep-alive interval to declare to the device, in ms (0: none;
    /// the device then never times the session out and the session never
    /// notices a silent device). A device closes a session that sends
    /// nothing for three intervals, so a page whose timers may be held back
    /// (a hidden tab) asks for a longer one. The interval is declared when
    /// a connection starts: with a transport open and a different interval
    /// declared, the session drops it ([`Reason::KeepAliveChanged`]) and
    /// asks at once for a new one, with no wait and no failed attempt
    /// counted; the mirror recovers on it. That happens no sooner than
    /// [`KEEP_ALIVE_CHANGE_MIN_MS`] after the transport opened: a change
    /// made earlier waits until then (its time is in
    /// [`Session::next_deadline`]), and a change back to the interval
    /// declared cancels it. Otherwise it applies to the next connection.
    pub fn set_keep_alive(&mut self, ms: u32, now: u64) {
        let now = self.advance(now);
        self.options.limits.keep_alive_ms = ms;
        if !self.open || self.closed {
            return;
        }
        if self.conn_keep_alive_ms == ms {
            self.keep_alive_change_at = None;
            return;
        }
        let at = self.opened_at.saturating_add(KEEP_ALIVE_CHANGE_MIN_MS);
        if now >= at {
            self.keep_alive_change_at = None;
            self.change_keep_alive(now);
        } else {
            self.keep_alive_change_at = Some(at);
        }
    }

    /// Drops the open transport for a new keep-alive interval.
    fn change_keep_alive(&mut self, now: u64) {
        self.conn.close(CloseReason::Local);
        self.route(now);
        self.lost(Reason::KeepAliveChanged, now, true);
        self.after(now);
    }

    /// The keep-alive interval the next connection declares, in ms.
    pub fn keep_alive_ms(&self) -> u32 {
        self.options.limits.keep_alive_ms
    }

    /// Ends the session for good (`Closed`, [`Reason::Local`]): requests
    /// still open fail, the mirror's writes fail and its last change is
    /// `Change::Ended`.
    pub fn close(&mut self, now: u64) {
        let now = self.advance(now);
        if self.closed {
            return;
        }
        if self.open {
            self.conn.close(CloseReason::Local);
            self.route(now);
        }
        self.open = false;
        self.transport = None;
        self.retry_at = None;
        self.closed = true;
        self.reason = Some(Reason::Local);
        self.mirror
            .connection_ended(Error::Closed(CloseReason::Local));
        self.mirror.task_ended();
        self.after(now);
    }

    /// The session's state.
    pub fn state(&self) -> State {
        if self.closed {
            State::Closed
        } else if self.open {
            if self.mirror.state() == MirrorState::Live {
                State::Live
            } else {
                State::Syncing
            }
        } else if self.transport.is_some() {
            State::Connecting
        } else {
            State::Waiting
        }
    }

    /// Why the last transport ended; `None` before any did.
    pub fn reason(&self) -> Option<&Reason> {
        self.reason.as_ref()
    }

    /// When the next transport is asked for, while `Waiting`.
    pub fn retry_at(&self) -> Option<u64> {
        self.retry_at
    }

    /// Attempts that failed since the session last stayed `Live` for
    /// [`STABLE_LIVE_MS`]: a transport that did not open, or was lost
    /// before that.
    pub fn failed_attempts(&self) -> u32 {
        self.failed_attempts
    }

    /// Notifications dropped because `Options::max_events` were waiting.
    pub fn dropped_notifications(&self) -> u64 {
        self.dropped_notifications
    }

    /// Other events dropped because `Options::max_events` were waiting
    /// (`Subscribed`, `Lapse`, and `State`s replaced by a later one).
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    /// The live mirror: the device's tree, identity and watched values.
    pub fn mirror(&self) -> &Mirror {
        &self.mirror
    }

    /// The next event: the session's own first, then the mirror's changes.
    pub fn poll_event(&mut self) -> Option<Event> {
        if let Some(e) = self.events.pop_front() {
            return Some(e);
        }
        loop {
            match self.mirror.poll_change()? {
                Change::State(_) => continue,
                c => return Some(Event::Mirror(c)),
            }
        }
    }

    /// Reads and follows object `ono`'s properties in the mirror
    /// ([`Mirror::watch`]); recorded while no transport is open.
    pub fn watch(&mut self, ono: u32, now: u64) {
        let now = self.advance(now);
        self.mirror.watch(&mut self.conn, ono, now);
        self.after(now);
    }

    /// Stops following object `ono` ([`Mirror::unwatch`]).
    pub fn unwatch(&mut self, ono: u32, now: u64) {
        let now = self.advance(now);
        self.mirror.unwatch(&mut self.conn, ono, now);
        self.after(now);
    }

    /// Watches every object, those added later included.
    pub fn watch_all(&mut self, now: u64) {
        let now = self.advance(now);
        self.mirror.watch_all(&mut self.conn, now);
        self.after(now);
    }

    /// Writes property `id` of object `ono` through the mirror
    /// ([`Mirror::set`]: checked against the copy; `NotLive` unless
    /// `Live`). A refusal by the device comes as `Change::WriteFailed`.
    pub fn set(&mut self, ono: u32, id: PropertyId, value: Value, now: u64) -> Result<(), Error> {
        let now = self.advance(now);
        let r = self.mirror.set(&mut self.conn, ono, id, value, now);
        self.after(now);
        r
    }

    fn request_id(&mut self) -> RequestId {
        let id = RequestId(self.next_request);
        self.next_request = self.next_request.wrapping_add(1).max(1);
        id
    }

    /// `Busy` when the answers of the requests open, with the events
    /// waiting, would fill `Options::max_events`: every answer then has
    /// room.
    fn room_for_request(&self) -> Result<(), Error> {
        let requests = self
            .pending
            .iter()
            .filter(|(_, p)| matches!(p, Pending::Read(..) | Pending::Call(..) | Pending::Raw(..)))
            .count();
        if self.events.len() + requests >= self.options.max_events {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }

    fn class_of(&self, ono: u32) -> Result<&'static aes70_controller::model::ClassInfo, Error> {
        if !self.open {
            return Err(Error::NotLive);
        }
        self.mirror
            .object(ono)
            .map(|o| o.class)
            .ok_or(Error::UnknownObject)
    }

    /// Reads property `id` of object `ono` once, by its getter, whether
    /// or not it is watched; the answer comes as [`Event::Answer`] with
    /// [`Answered::Reading`]. Errors: `NotLive` with no transport open,
    /// `UnknownObject` for an object the mirror does not hold,
    /// `UnknownProperty` for a property its class lacks or cannot get,
    /// and those of `Connection::send`.
    pub fn read(&mut self, ono: u32, id: PropertyId, now: u64) -> Result<RequestId, Error> {
        let now = self.advance(now);
        let class = self.class_of(ono)?;
        self.room_for_request()?;
        let call = generic::property_by_id(class, id)
            .and_then(|p| generic::read(ono, class, p))
            .ok_or(Error::UnknownProperty(id))?;
        let token = self.conn.send(call, now)?;
        let request = self.request_id();
        self.pending
            .push((token.id(), Pending::Read(request, token)));
        self.after(now);
        Ok(request)
    }

    /// Calls method `m` of object `ono` with `inputs` (one `Value` per
    /// input, in model order); the outputs come as [`Event::Answer`] with
    /// [`Answered::Outputs`]. `m` should be a method of the object's class
    /// (`generic::method_by_name` finds it). Errors: `NotLive` with no
    /// transport open, `Encode` for inputs that do not fit, and those of
    /// `Connection::send`.
    pub fn call(
        &mut self,
        ono: u32,
        m: &'static MethodInfo,
        inputs: &[Value],
        now: u64,
    ) -> Result<RequestId, Error> {
        let now = self.advance(now);
        if !self.open {
            return Err(Error::NotLive);
        }
        self.room_for_request()?;
        let token = self.conn.send(generic::invoke(ono, m, inputs), now)?;
        let request = self.request_id();
        self.pending
            .push((token.id(), Pending::Call(request, token)));
        self.after(now);
        Ok(request)
    }

    /// Calls method `method` of object `ono` with parameters already
    /// encoded: for a method the model does not know (a maker's own
    /// class). The answer's parameters come undecoded, as
    /// [`Answered::Raw`]. Errors as for [`Session::call`].
    pub fn call_raw(
        &mut self,
        ono: u32,
        method: aes70_controller::model::MethodId,
        param_count: u8,
        params: Vec<u8>,
        now: u64,
    ) -> Result<RequestId, Error> {
        let now = self.advance(now);
        if !self.open {
            return Err(Error::NotLive);
        }
        self.room_for_request()?;
        let call = Call::raw(ono, method, param_count, params, |count, bytes| {
            Ok(Answer {
                param_count: count,
                params: bytes.to_vec(),
            })
        });
        let token = self.conn.send(call, now)?;
        let request = self.request_id();
        self.pending
            .push((token.id(), Pending::Raw(request, token)));
        self.after(now);
        Ok(request)
    }

    /// Subscribes to `event` of object `emitter`, now and on every
    /// connection after: each subscription made gives
    /// [`Event::Subscribed`], and each notification [`Event::Notification`].
    /// A second subscribe of the same pair does nothing. `Busy` past
    /// `Limits::max_subscriptions` pairs. A subscription the device or the
    /// connection refuses (any error but `Closed`) is removed after its
    /// `Subscribed`, so it can be made again; one lost with its connection
    /// stays and is made on the next.
    pub fn subscribe(&mut self, emitter: u32, event: EventId, now: u64) -> Result<(), Error> {
        let now = self.advance(now);
        if self.subscriptions.contains(&(emitter, event)) {
            return Ok(());
        }
        if self.subscriptions.len() >= self.options.limits.max_subscriptions {
            return Err(Error::Busy);
        }
        self.subscriptions.push((emitter, event));
        if self.open {
            self.send_subscribe(emitter, event, now);
        }
        self.after(now);
        Ok(())
    }

    /// Ends a [`Session::subscribe`]; notifications already queued stay.
    pub fn unsubscribe(&mut self, emitter: u32, event: EventId, now: u64) {
        let now = self.advance(now);
        let Some(at) = self
            .subscriptions
            .iter()
            .position(|&p| p == (emitter, event))
        else {
            return;
        };
        self.subscriptions.remove(at);
        // A subscribe of this pair still waiting for its answer: that
        // answer is no longer anyone's, even if the pair is subscribed
        // again before it comes.
        for (_, p) in &mut self.pending {
            if matches!(p, Pending::Subscribe(e, ev) if (*e, *ev) == (emitter, event)) {
                *p = Pending::Unsubscribe;
            }
        }
        if self.open {
            if let Ok(id) = self.conn.unsubscribe(emitter, event, now) {
                self.pending.push((id, Pending::Unsubscribe));
            }
        }
        self.after(now);
    }

    /// The pairs [`Session::subscribe`] holds.
    pub fn subscriptions(&self) -> impl Iterator<Item = (u32, EventId)> + '_ {
        self.subscriptions.iter().copied()
    }

    fn send_subscribe(&mut self, emitter: u32, event: EventId, now: u64) {
        match self.conn.subscribe(emitter, event, now) {
            Ok(id) => {
                self.pending.push((id, Pending::Subscribe(emitter, event)));
            }
            Err(e) => self.subscribed(emitter, event, Err(e)),
        }
    }

    /// Tells a subscription's answer: nothing for one unsubscribed since,
    /// and a refusal removes it.
    fn subscribed(&mut self, emitter: u32, event: EventId, result: Result<(), Error>) {
        let Some(at) = self
            .subscriptions
            .iter()
            .position(|&p| p == (emitter, event))
        else {
            return;
        };
        if matches!(result, Err(ref e) if !matches!(e, Error::Closed(_))) {
            self.subscriptions.remove(at);
        }
        self.push(Event::Subscribed {
            emitter,
            event,
            result,
        });
    }

    /// Queues an event within `Options::max_events`. Answers always have
    /// room (see `room_for_request`); a `State` past it replaces the latest
    /// one queued; anything else is dropped and counted, the counts given
    /// in one `Dropped` that is kept up to date while it waits.
    fn push(&mut self, event: Event) {
        if self.events.len() < self.options.max_events.max(1)
            || matches!(event, Event::Answer { .. } | Event::Dropped { .. })
        {
            self.events.push_back(event);
            return;
        }
        if let Event::State { .. } = event {
            if let Some(last) = self
                .events
                .iter_mut()
                .rev()
                .find(|e| matches!(e, Event::State { .. }))
            {
                *last = event;
                self.dropped_events += 1;
            } else {
                self.events.push_back(event);
                return;
            }
        } else if let Event::Notification(_) = event {
            self.dropped_notifications += 1;
        } else {
            self.dropped_events += 1;
        }
        let totals = Event::Dropped {
            notifications: self.dropped_notifications,
            events: self.dropped_events,
        };
        match self
            .events
            .iter_mut()
            .rev()
            .find(|e| matches!(e, Event::Dropped { .. }))
        {
            Some(waiting) => *waiting = totals,
            None => self.events.push_back(totals),
        }
    }

    /// Gives a lapse when `now` is past the connection's next deadline by
    /// the keep-alive interval or more.
    fn check_lapse(&mut self, now: u64) {
        let late = u64::from(self.conn_keep_alive_ms);
        if late == 0 {
            return;
        }
        if let Some(due) = self.conn.next_timeout() {
            if now >= due.saturating_add(late) && self.lapse_told != Some(due) {
                self.lapse_told = Some(due);
                self.push(Event::Lapse { due, now });
            }
        }
    }

    fn take_pending(&mut self, id: CommandId) -> Option<Pending> {
        let at = self.pending.iter().position(|(c, _)| *c == id)?;
        Some(self.pending.swap_remove(at).1)
    }

    /// Hands every event of the connection to the mirror, then to the
    /// requests and subscriptions.
    fn route(&mut self, now: u64) {
        while let Some(event) = self.conn.poll_event() {
            if self.mirror.handle(&mut self.conn, &event, now) {
                continue;
            }
            match event {
                ConnEvent::Answer { id, result } => match self.take_pending(id) {
                    Some(Pending::Read(request, token)) => self.push(Event::Answer {
                        request,
                        result: token.finish(result).map(Answered::Reading),
                    }),
                    Some(Pending::Call(request, token)) => self.push(Event::Answer {
                        request,
                        result: token.finish(result).map(Answered::Outputs),
                    }),
                    Some(Pending::Raw(request, token)) => self.push(Event::Answer {
                        request,
                        result: token.finish(result).map(Answered::Raw),
                    }),
                    Some(Pending::Subscribe(emitter, event)) => {
                        self.subscribed(emitter, event, result.map(|_| ()))
                    }
                    Some(Pending::Unsubscribe) | None => {}
                },
                ConnEvent::Notification(n)
                    if self.subscriptions.contains(&(n.emitter, n.event)) =>
                {
                    self.push(Event::Notification(n))
                }
                _ => {}
            }
        }
    }

    /// After every call: route what the connection gave, let the mirror
    /// start what has room, notice a connection the core closed, and tell
    /// a new state.
    fn after(&mut self, now: u64) {
        if self.open {
            self.route(now);
            self.mirror.turn(&mut self.conn, now);
            self.route(now);
            if self.mirror.state() == MirrorState::Live && !self.reached_live {
                self.reached_live = true;
                self.live_since = now;
                self.stable = false;
            }
            self.check_stable(now);
            if let Some(reason) = self.conn.closed().cloned() {
                self.lost(Reason::Connection(reason), now, false);
            }
        }
        let state = self.state();
        if state != self.told {
            self.told = state;
            let ended = matches!(state, State::Waiting | State::Closed);
            self.push(Event::State {
                state,
                reason: self.reason.clone().filter(|_| ended),
                retry_at: self.retry_at.filter(|_| state == State::Waiting),
            });
        }
    }

    /// Once `Live` has lasted `STABLE_LIVE_MS`, the waits start again from
    /// the first and the failed attempts from 0.
    fn check_stable(&mut self, now: u64) {
        if self.reached_live
            && !self.stable
            && now >= self.live_since.saturating_add(STABLE_LIVE_MS)
        {
            self.stable = true;
            self.failed_attempts = 0;
            self.delay = self.options.first_retry_ms.max(1);
        }
    }

    /// The transport is gone for `reason`: the mirror is `Lost` (its
    /// connection closed, through `route`), and the next attempt is
    /// scheduled, at once when `now_again`.
    fn lost(&mut self, reason: Reason, now: u64, now_again: bool) {
        if self.open {
            // The close reached the mirror through route; make sure.
            self.mirror.connection_lost_with(match &reason {
                Reason::Connection(r) => r.clone(),
                Reason::KeepAliveChanged => CloseReason::Local,
                _ => CloseReason::Transport,
            });
        }
        self.check_stable(now);
        let stable = self.open && self.stable;
        self.open = false;
        self.conn = stand_in(&self.options.limits, now);
        self.transport = None;
        self.reason = Some(reason);
        self.keep_alive_change_at = None;
        if now_again {
            self.ask_transport(now);
            return;
        }
        // PROVISIONAL: an attempt that did not stay Live for STABLE_LIVE_MS
        // counts as failed, and the wait keeps doubling.
        if !stable {
            self.failed_attempts = self.failed_attempts.saturating_add(1);
        }
        self.reached_live = false;
        self.stable = false;
        if !self.options.reconnect {
            self.closed = true;
            self.mirror.task_ended();
            return;
        }
        // PROVISIONAL: the wait is `delay` less up to a quarter of it.
        let delay = self.delay;
        let wait = delay - self.random() % (delay / 4 + 1);
        self.retry_at = Some(now.saturating_add(wait));
        self.delay = delay.saturating_mul(2).min(
            self.options
                .max_retry_ms
                .max(self.options.first_retry_ms.max(1)),
        );
    }

    /// xorshift64*: jitter only.
    fn random(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}
