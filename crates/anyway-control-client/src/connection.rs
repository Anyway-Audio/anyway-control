// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::call::Decoder;
use crate::subscribe::{Key, Outcome, Style, Subscriptions};
use crate::{Call, CloseReason, Error, Limits};
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec;
use alloc::vec::Vec;
use anyway_control_model::{EventId, OcaStatus};
use anyway_control_ocp1::{decode_pdu, encode_pdu, Command, Framer, KeepAlive, Pdu, Response};
use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

/// The ID of the next connection made in this process.
static NEXT_CONNECTION: AtomicU32 = AtomicU32::new(1);

/// Where the handle sits in a PDU of one command: after the 10-byte PDU
/// header and the message's 4-byte size.
const HANDLE_AT: usize = 14;

/// Names one command sent on a connection, from `send` until its answer
/// event. A connection never has two live commands with the same ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommandId(u32);

/// What [`Connection::send`] gives back: the command's ID and how to turn
/// its answer into an `R`.
pub struct Token<R> {
    id: CommandId,
    decode: Decoder<R>,
}

impl<R> Token<R> {
    /// The command's ID, as its [`Event::Answer`] carries it.
    pub fn id(&self) -> CommandId {
        self.id
    }

    /// The command's typed result from the `result` of its
    /// [`Event::Answer`]: an error passes through; parameters that do not
    /// decode are `Error::Decode`.
    pub fn finish(self, answer: Result<Answer, Error>) -> Result<R, Error> {
        let answer = answer?;
        (self.decode)(answer.param_count, &answer.params).map_err(Error::Decode)
    }
}

impl<R> fmt::Debug for Token<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The parameters of an answer with status `OK`, not yet decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub param_count: u8,
    pub params: Vec<u8>,
}

/// What a connection has to tell its user; see [`Connection::poll_event`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// The end of command `id`: its answer with status `OK`, or why
    /// there is none (`Status`, `UnknownStatus`, `Timeout`, `Closed`).
    /// Give it to the command's [`Token::finish`].
    Answer {
        id: CommandId,
        result: Result<Answer, Error>,
    },
    /// A notification from the device, of either style.
    Notification(Notification),
    /// The connection closed; the last event it gives.
    Closed(CloseReason),
}

/// An event the device notified, in either style. An old-style
/// notification's subscriber context is not kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// The object that raised the event.
    pub emitter: u32,
    pub event: EventId,
    /// The event's data, not yet decoded.
    pub data: Vec<u8>,
    /// Whether it is an exception notification (new style only).
    pub exception: bool,
}

/// A command on the wire, waiting for its answer.
struct Outstanding {
    id: CommandId,
    /// Order of sending, to fail commands in that order on close.
    seq: u64,
    /// When it times out; `None` when that would pass `u64::MAX`.
    deadline: Option<u64>,
}

/// A command waiting for a free slot: its whole PDU, handle not yet set.
struct Waiting {
    id: CommandId,
    pdu: Vec<u8>,
}

/// One controller connection to one device, with no networking of its own:
/// bytes and a millisecond clock in, bytes and events out.
///
/// Each command goes in a PDU of its own, response required. Handles count
/// up from 1, skipping any still outstanding; at most
/// `Limits::max_outstanding` commands are on the wire, and the rest wait in
/// order. A command times out `Limits::command_timeout_ms` after it goes on
/// the wire. The connection sends a keep-alive when it is made and again
/// after an interval with nothing sent, and closes after three intervals
/// with nothing received. Time is a monotonic count of milliseconds given by
/// the caller; a time earlier than one given before counts as the latest
/// one given (no time passed).
pub struct Connection {
    /// Unique among the connections of this process (see [`Connection::id`]).
    id: u32,
    limits: Limits,
    /// What `keep_alive_ms` is sent as; `None` when it is 0.
    keep_alive: Option<KeepAlive>,
    framer: Framer,
    out: Vec<u8>,
    /// The latest time given by the caller, in ms.
    clock: u64,
    last_sent: u64,
    last_received: u64,
    next_handle: u32,
    next_id: u32,
    next_seq: u64,
    /// By handle.
    outstanding: BTreeMap<u32, Outstanding>,
    waiting: VecDeque<Waiting>,
    waiting_bytes: usize,
    /// IDs of every command outstanding or waiting.
    live: BTreeSet<CommandId>,
    events: VecDeque<Event>,
    /// Since when `out` has been over `Limits::max_output_bytes`.
    over_since: Option<u64>,
    /// The bytes the pending events hold (see [`event_bytes`]).
    event_bytes: usize,
    closed: Option<CloseReason>,
    dropped_answers: u64,
    subscriptions: Subscriptions,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("limits", &self.limits)
            .field("outstanding", &self.outstanding.len())
            .field("waiting", &self.waiting.len())
            .field("events", &self.events.len())
            .field("subscriptions", &self.subscriptions.count())
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

/// The bytes an event holds that count towards
/// `Limits::max_pending_event_bytes`: an answer's parameters, a
/// notification's data.
fn event_bytes(event: &Event) -> usize {
    match event {
        Event::Answer { result: Ok(a), .. } => a.params.len(),
        Event::Notification(n) => n.data.len(),
        _ => 0,
    }
}

/// What a subscribe or unsubscribe answers on success.
fn empty_answer() -> Answer {
    Answer {
        param_count: 0,
        params: Vec::new(),
    }
}

/// The keep-alive form of `ms`: seconds when it is a whole number of them
/// that fits, else milliseconds; `None` for 0.
fn keep_alive_form(ms: u32) -> Option<KeepAlive> {
    if ms == 0 {
        return None;
    }
    if ms % 1000 == 0 {
        if let Ok(s) = u16::try_from(ms / 1000) {
            return Some(KeepAlive::Seconds(s));
        }
    }
    Some(KeepAlive::Millis(ms))
}

impl Connection {
    /// A connection opened at `now`; its first keep-alive is queued.
    pub fn new(limits: Limits, now: u64) -> Connection {
        let mut c = Connection {
            id: NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed),
            keep_alive: keep_alive_form(limits.keep_alive_ms),
            framer: Framer::new(limits.max_pdu_len),
            limits,
            out: Vec::new(),
            clock: now,
            last_sent: now,
            last_received: now,
            next_handle: 1,
            next_id: 0,
            next_seq: 0,
            outstanding: BTreeMap::new(),
            waiting: VecDeque::new(),
            waiting_bytes: 0,
            live: BTreeSet::new(),
            events: VecDeque::new(),
            over_since: None,
            event_bytes: 0,
            closed: None,
            dropped_answers: 0,
            subscriptions: Subscriptions::default(),
        };
        c.queue_keep_alive();
        c
    }

    /// This connection's ID, taken from a process-wide counter when it was
    /// made: no two connections of the process share one (until 2^32 have
    /// been made). The live mirror uses it to tell its connection from an
    /// old one.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Sends `call`, or queues it until a slot is free. `Err`, nothing
    /// queued: its parameters do not encode (`Encode`), its PDU alone is
    /// larger than `Limits::max_output_bytes` (`PduTooLarge`, for good),
    /// its PDU would take the bytes not yet transmitted past it
    /// (`OutputFull`, until they are transmitted), too much is waiting (`Busy`), or the connection is
    /// closed (`Closed`).
    pub fn send<R>(&mut self, call: Call<R>, now: u64) -> Result<Token<R>, Error> {
        self.advance(now);
        if let Some(reason) = &self.closed {
            return Err(Error::Closed(reason.clone()));
        }
        let (target, method, param_count) = (call.target, call.method, call.param_count);
        let (params, decode) = call.into_parts();
        let params = params.map_err(Error::Encode)?;
        let mut pdu = Vec::new();
        encode_pdu(
            &Pdu::Commands {
                response_required: true,
                messages: vec![Command {
                    handle: 0,
                    target,
                    method,
                    param_count,
                    params: &params,
                }],
            },
            &mut pdu,
        )
        .map_err(Error::Encode)?;
        if pdu.len() > self.limits.max_output_bytes {
            return Err(Error::PduTooLarge);
        }
        if self.out.len().saturating_add(pdu.len()) > self.limits.max_output_bytes {
            return Err(Error::OutputFull);
        }
        let must_wait =
            !self.waiting.is_empty() || self.outstanding.len() >= self.limits.max_outstanding;
        if must_wait
            && (self.waiting.len() >= self.limits.max_queued_commands
                || self.waiting_bytes.saturating_add(pdu.len()) > self.limits.max_queued_bytes)
        {
            return Err(Error::Busy);
        }
        let id = self.new_id();
        if must_wait {
            self.waiting_bytes += pdu.len();
            self.waiting.push_back(Waiting { id, pdu });
        } else {
            self.put_on_wire(id, pdu);
        }
        Ok(Token { id, decode })
    }

    /// Takes bytes received from the device. Each whole PDU is handled in
    /// turn and counts as hearing from the device; bytes that do not frame,
    /// or a PDU that does not decode, close the connection.
    pub fn receive(&mut self, bytes: &[u8], now: u64) {
        self.advance(now);
        if self.closed.is_some() {
            return;
        }
        self.framer.push(bytes);
        while self.closed.is_none() {
            match self.framer.next_pdu() {
                Ok(Some(pdu)) => {
                    self.last_received = self.clock;
                    self.handle_pdu(&pdu);
                }
                Ok(None) => break,
                Err(e) => self.close(CloseReason::BadPdu(e)),
            }
        }
        self.fill();
    }

    /// The bytes queued for the device, which are then forgotten; empty
    /// when there are none, and always once closed.
    pub fn transmit(&mut self) -> Vec<u8> {
        self.over_since = None;
        core::mem::take(&mut self.out)
    }

    /// The earliest time at which [`Connection::handle_timeout`] has
    /// something to do; `None` when closed or when nothing is due ever.
    pub fn next_timeout(&self) -> Option<u64> {
        if self.closed.is_some() {
            return None;
        }
        let (send, lost) = self.keep_alive_deadlines();
        self.outstanding
            .values()
            .filter_map(|o| o.deadline)
            .chain(send)
            .chain(lost)
            .chain(self.output_deadline())
            .min()
    }

    /// Does what is due at `now`: closes after three silent intervals,
    /// or after three intervals over `Limits::max_output_bytes`
    /// (`CloseReason::Limit("output bytes")`), times out commands, and
    /// queues a keep-alive after an interval with nothing sent. What falls
    /// due at the same time is done in that order, the first close winning:
    /// silence before the output limit, and either before a command's
    /// deadline (the command then ends with `Error::Closed` of that reason,
    /// not `Error::Timeout`).
    pub fn handle_timeout(&mut self, now: u64) {
        self.advance(now);
        if self.closed.is_some() {
            return;
        }
        let now = self.clock;
        let (_, lost) = self.keep_alive_deadlines();
        if lost.is_some_and(|t| now >= t) {
            self.close(CloseReason::KeepAliveLost);
            return;
        }
        if self.output_deadline().is_some_and(|t| now >= t) {
            self.close(CloseReason::Limit("output bytes"));
            return;
        }
        let mut expired: Vec<(u64, u32)> = self
            .outstanding
            .iter()
            .filter(|(_, o)| o.deadline.is_some_and(|t| now >= t))
            .map(|(&h, o)| (o.seq, h))
            .collect();
        expired.sort_unstable();
        for (_, handle) in expired {
            if !self.room(0) {
                return;
            }
            if let Some(o) = self.outstanding.remove(&handle) {
                self.end(o.id, Err(Error::Timeout));
            }
        }
        self.fill();
        let (send, _) = self.keep_alive_deadlines();
        if send.is_some_and(|t| now >= t) {
            self.queue_keep_alive();
        }
    }

    /// The next event, oldest first.
    pub fn poll_event(&mut self) -> Option<Event> {
        let event = self.events.pop_front()?;
        self.event_bytes -= event_bytes(&event);
        Some(event)
    }

    /// Closes the connection for `reason`: every command outstanding or
    /// waiting gets an `Event::Answer` with `Err(Error::Closed(reason))`,
    /// in the order sent, then one `Event::Closed` follows. Bytes not yet
    /// transmitted are dropped. No effect once closed.
    pub fn close(&mut self, reason: CloseReason) {
        if self.closed.is_some() {
            return;
        }
        self.closed = Some(reason.clone());
        let mut outstanding: Vec<Outstanding> = core::mem::take(&mut self.outstanding)
            .into_values()
            .collect();
        outstanding.sort_unstable_by_key(|o| o.seq);
        let ids: Vec<CommandId> = outstanding
            .into_iter()
            .map(|o| o.id)
            .chain(core::mem::take(&mut self.waiting).into_iter().map(|w| w.id))
            .collect();
        for wire in ids {
            // A subscription command ends for the users waiting on it.
            let users = self.subscriptions.users_of(wire);
            for id in users.unwrap_or_else(|| vec![wire]) {
                self.events.push_back(Event::Answer {
                    id,
                    result: Err(Error::Closed(reason.clone())),
                });
            }
        }
        self.subscriptions.clear();
        self.events.push_back(Event::Closed(reason));
        self.live.clear();
        self.waiting_bytes = 0;
        self.out = Vec::new();
        self.over_since = None;
        self.framer = Framer::new(self.limits.max_pdu_len);
    }

    /// Why the connection closed; `None` while open.
    pub fn closed(&self) -> Option<&CloseReason> {
        self.closed.as_ref()
    }

    /// Answers dropped so far: late ones (after a timeout), second ones for
    /// a handle, and ones for a handle never sent.
    pub fn dropped_answers(&self) -> u64 {
        self.dropped_answers
    }

    /// Subscribes to `event` of object `emitter`, counting users per
    /// (emitter, event): the first user sends the subscribe command, and a
    /// later one completes at once without bytes on the wire, or, while the
    /// first user's command is on the wire, with its outcome. The first
    /// subscribe uses `AddSubscription2`; if the device refuses it with
    /// `NotImplemented` or `BadMethod`, the connection switches to the old
    /// style (`AddSubscription`) for good and repeats the command. The
    /// returned ID gets one `Event::Answer`: `Ok` with an empty answer, or
    /// the final error, which every user waiting on that command gets too,
    /// the pair then having no users.
    ///
    /// A pair has at most one command on the wire: subscribes and
    /// unsubscribes made meanwhile wait for it, then are applied together,
    /// sending one command for their net effect (none when they cancel out),
    /// and are answered in the order made. Those requests got `Ok(id)`
    /// when made, so when that later command cannot be sent (`Busy`,
    /// `OutputFull` or `PduTooLarge`) they end with the error in their
    /// `Event::Answer`, as the repeat in the old style after
    /// `NotImplemented` does.
    ///
    /// `Err`: `Busy` past `Limits::max_subscriptions` pairs, when the events
    /// pending and the requests waiting reach `max_pending_events`, or when the
    /// command cannot be queued; `Closed` once closed.
    pub fn subscribe(
        &mut self,
        emitter: u32,
        event: EventId,
        now: u64,
    ) -> Result<CommandId, Error> {
        self.request((emitter, event), true, now)
    }

    /// Unsubscribes one user from `event` of object `emitter`. The last
    /// user sends the removal in the style the subscription was made in and
    /// gets its result (the pair is forgotten even when it fails); any other
    /// user, or one of a pair nobody holds, completes with `Ok` and no bytes
    /// on the wire, at once when nothing is on the wire for the pair. The
    /// returned ID gets one `Event::Answer`; see [`Connection::subscribe`] for
    /// requests made while a command is on the wire.
    ///
    /// `Err`: `Busy` when the events pending and the requests waiting reach
    /// `max_pending_events`, or when the command cannot be queued; `Closed`
    /// once closed.
    pub fn unsubscribe(
        &mut self,
        emitter: u32,
        event: EventId,
        now: u64,
    ) -> Result<CommandId, Error> {
        self.request((emitter, event), false, now)
    }

    fn request(&mut self, key: Key, subscribe: bool, now: u64) -> Result<CommandId, Error> {
        self.advance(now);
        self.check_open()?;
        self.subscriptions
            .admit(key, subscribe, self.limits.max_subscriptions)?;
        if self
            .events
            .len()
            .saturating_add(self.subscriptions.waiting())
            >= self.limits.max_pending_events
        {
            return Err(Error::Busy);
        }
        let wire = match self.subscriptions.wire_for(key, subscribe) {
            Some(w) => Some(self.send(w.call(key), now)?.id()),
            None => None,
        };
        let id = self.new_id();
        if self.subscriptions.request(key, id, subscribe, wire) {
            self.end(id, Ok(empty_answer()));
        }
        Ok(id)
    }

    /// Whether a subscribe to `event` of `emitter` fits under
    /// `Limits::max_subscriptions`: the pair is in the table already, or
    /// there is room for one more. A `Busy` subscribe when this is true
    /// comes from a queue that drains.
    pub fn can_subscribe(&self, emitter: u32, event: EventId) -> bool {
        self.subscriptions
            .admit((emitter, event), true, self.limits.max_subscriptions)
            .is_ok()
    }

    /// The subscription style the device takes; `None` until a subscribe
    /// has been answered `OK`, or refused in the new style.
    pub fn style(&self) -> Option<Style> {
        self.subscriptions.style()
    }

    /// The (emitter, event) pairs with at least one user, the ones whose
    /// subscribe is still on the wire included.
    pub fn subscriptions(&self) -> usize {
        self.subscriptions.count()
    }

    /// Notifications dropped so far because no user is subscribed to their
    /// (emitter, event).
    pub fn dropped_notifications(&self) -> u64 {
        self.subscriptions.dropped()
    }

    /// `Closed` once closed.
    fn check_open(&self) -> Result<(), Error> {
        match &self.closed {
            Some(reason) => Err(Error::Closed(reason.clone())),
            None => Ok(()),
        }
    }

    /// Takes the caller's time; one earlier than the latest given counts as
    /// the latest (no time passed).
    fn advance(&mut self, now: u64) {
        self.clock = self.clock.max(now);
    }

    /// When the next keep-alive is due (an interval after the last thing
    /// sent) and when silence closes the connection (three intervals after
    /// the last PDU received); `None` without keep-alives or past
    /// `u64::MAX`.
    fn keep_alive_deadlines(&self) -> (Option<u64>, Option<u64>) {
        if self.keep_alive.is_none() {
            return (None, None);
        }
        let interval = u64::from(self.limits.keep_alive_ms);
        (
            self.last_sent.checked_add(interval),
            self.last_received.checked_add(interval * 3),
        )
    }

    /// When being over `Limits::max_output_bytes` closes the connection:
    /// three keep-alive intervals after it went over; `None` when not
    /// over, without keep-alives, or past `u64::MAX`.
    fn output_deadline(&self) -> Option<u64> {
        self.keep_alive?;
        let interval = u64::from(self.limits.keep_alive_ms);
        self.over_since?.checked_add(interval * 3)
    }

    /// Notes when the bytes not yet transmitted went over
    /// `Limits::max_output_bytes`; called after each addition to them.
    fn note_output(&mut self) {
        if self.out.len() > self.limits.max_output_bytes {
            self.over_since.get_or_insert(self.clock);
        }
    }

    /// Queued whatever the bytes waiting: it is small, and the device's
    /// side may need it to keep the connection.
    fn queue_keep_alive(&mut self) {
        if let Some(k) = self.keep_alive {
            // Never fails: the interval is not zero.
            if encode_pdu(&Pdu::KeepAlive(k), &mut self.out).is_ok() {
                self.last_sent = self.clock;
            }
            self.note_output();
        }
    }

    /// An ID no live command has.
    fn new_id(&mut self) -> CommandId {
        loop {
            let id = CommandId(self.next_id);
            self.next_id = self.next_id.wrapping_add(1);
            if self.live.insert(id) {
                return id;
            }
        }
    }

    /// A handle from 1 up that no outstanding command has.
    fn new_handle(&mut self) -> u32 {
        loop {
            let h = self.next_handle;
            self.next_handle = h.checked_add(1).unwrap_or(1);
            if h != 0 && !self.outstanding.contains_key(&h) {
                return h;
            }
        }
    }

    /// Sets the handle in `pdu` (a one-command PDU) and queues it.
    fn put_on_wire(&mut self, id: CommandId, mut pdu: Vec<u8>) {
        let handle = self.new_handle();
        pdu[HANDLE_AT..HANDLE_AT + 4].copy_from_slice(&handle.to_be_bytes());
        self.out.extend_from_slice(&pdu);
        self.note_output();
        self.last_sent = self.clock;
        let seq = self.next_seq;
        self.next_seq += 1;
        let deadline = self.clock.checked_add(self.limits.command_timeout_ms);
        self.outstanding
            .insert(handle, Outstanding { id, seq, deadline });
    }

    /// Sends waiting commands while slots are free.
    fn fill(&mut self) {
        while self.closed.is_none() && self.outstanding.len() < self.limits.max_outstanding {
            let Some(w) = self.waiting.pop_front() else {
                return;
            };
            self.waiting_bytes -= w.pdu.len();
            self.put_on_wire(w.id, w.pdu);
        }
    }

    /// Whether one more event holding `bytes` fits under
    /// `max_pending_events` and `max_pending_event_bytes`; closes the
    /// connection when not.
    fn room(&mut self, bytes: usize) -> bool {
        if self.events.len() >= self.limits.max_pending_events {
            self.close(CloseReason::Limit("events"));
            return false;
        }
        if self.event_bytes.saturating_add(bytes) > self.limits.max_pending_event_bytes {
            self.close(CloseReason::Limit("event bytes"));
            return false;
        }
        true
    }

    /// Queues `event`; the caller has checked [`Connection::room`], except
    /// for the events of a close, which hold no bytes.
    fn push_event(&mut self, event: Event) {
        self.event_bytes += event_bytes(&event);
        self.events.push_back(event);
    }

    /// Ends live command `id` with `result`. A subscription command ends
    /// for the requests it serves instead, and may send the next command
    /// for its pair; their answers hold no bytes, and their number was
    /// checked against `max_pending_events` when they were made.
    fn end(&mut self, id: CommandId, result: Result<Answer, Error>) {
        self.live.remove(&id);
        match self.subscriptions.finished(id, &result) {
            None => self.push_event(Event::Answer { id, result }),
            Some(outcome) => self.carry_out(outcome),
        }
    }

    /// Gives the answers of `outcome` and sends its next command; one that
    /// cannot be sent ends its requests with the error.
    fn carry_out(&mut self, mut outcome: Outcome) {
        loop {
            for (id, result) in core::mem::take(&mut outcome.answers) {
                self.live.remove(&id);
                self.push_event(Event::Answer {
                    id,
                    result: result.map(|()| empty_answer()),
                });
            }
            let Some((key, wire)) = outcome.next.take() else {
                return;
            };
            match self.send(wire.call(key), self.clock) {
                Ok(token) => {
                    self.subscriptions.started(key, token.id());
                    return;
                }
                Err(e) => outcome = self.subscriptions.not_sent(key, e),
            }
        }
    }

    /// Queues notification `n` when a user is subscribed to its (emitter,
    /// event); else drops and counts it.
    ///
    /// An exception notification ends its subscription on the device, so
    /// it ends the pair here too, after being queued.
    fn notify(&mut self, n: Notification) {
        let ended = n.exception.then_some((n.emitter, n.event));
        if self.subscriptions.take(&n) && self.room(n.data.len()) {
            self.push_event(Event::Notification(n));
        }
        if let Some(key) = ended {
            self.subscriptions.ended(key);
        }
    }

    fn handle_pdu(&mut self, pdu: &[u8]) {
        let decoded = match decode_pdu(pdu) {
            Ok(d) => d,
            Err(e) => return self.close(CloseReason::BadPdu(e)),
        };
        match decoded.pdu {
            Pdu::Responses(responses) => {
                for r in responses {
                    self.answer(&r);
                }
            }
            Pdu::Notifications1(ns) => {
                for n in ns {
                    self.notify(Notification {
                        emitter: n.emitter,
                        event: n.event,
                        data: n.data.to_vec(),
                        exception: false,
                    });
                }
            }
            Pdu::Notifications2(ns) => {
                for n in ns {
                    self.notify(Notification {
                        emitter: n.emitter,
                        event: n.event,
                        data: n.data.to_vec(),
                        exception: n.exception,
                    });
                }
            }
            // Provisional: commands from a device are ignored.
            Pdu::Commands { .. } | Pdu::KeepAlive(_) => {}
        }
    }

    fn answer(&mut self, r: &Response<'_>) {
        if self.closed.is_some() {
            return;
        }
        let Some(o) = self.outstanding.get(&r.handle) else {
            self.dropped_answers = self.dropped_answers.saturating_add(1);
            return;
        };
        // A subscription command's parameters are not kept.
        let keeps = r.status == OcaStatus::OK as u8 && !self.subscriptions.is_wire(o.id);
        if !self.room(if keeps { r.params.len() } else { 0 }) {
            return;
        }
        let Some(o) = self.outstanding.remove(&r.handle) else {
            return;
        };
        let result = match OcaStatus::try_from(r.status) {
            Ok(OcaStatus::OK) => Ok(Answer {
                param_count: r.param_count,
                params: r.params.to_vec(),
            }),
            Ok(status) => Err(Error::Status(status)),
            Err(_) => Err(Error::UnknownStatus(r.status)),
        };
        self.end(o.id, result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyway_control_model::MethodId;
    use anyway_control_ocp1::Params;

    /// The handles of the commands `c` has queued.
    fn handles(c: &mut Connection) -> Vec<u32> {
        let bytes = c.transmit();
        let mut framer = Framer::default();
        framer.push(&bytes);
        let mut out = Vec::new();
        while let Some(pdu) = framer.next_pdu().unwrap() {
            if let Pdu::Commands { messages, .. } = decode_pdu(&pdu).unwrap().pdu {
                out.extend(messages.iter().map(|m| m.handle));
            }
        }
        out
    }

    fn call() -> Call<()> {
        Call::new(
            4096,
            MethodId { level: 1, index: 1 },
            &(),
            <()>::decode_params,
        )
    }

    #[test]
    fn handles_skip_outstanding_ones_and_zero() {
        let mut c = Connection::new(Limits::default(), 0);
        c.send(call(), 0).unwrap();
        assert_eq!(handles(&mut c), [1]);
        // The count comes round to 1 while 1 is still outstanding.
        c.next_handle = 1;
        c.send(call(), 0).unwrap();
        assert_eq!(handles(&mut c), [2]);
        // Past u32::MAX the count starts again at 1, never 0; 1 and 2 are
        // outstanding.
        c.next_handle = u32::MAX;
        c.send(call(), 0).unwrap();
        c.send(call(), 0).unwrap();
        assert_eq!(handles(&mut c), [u32::MAX, 3]);
    }
}
