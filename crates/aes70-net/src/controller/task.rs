// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The connection's task: one per connection, owning the stream (through
//! its [`Wire`]) and the [`Connection`], with an optional [`Rider`] (the
//! live mirror) given every event first.

use super::wire::Wire;
use super::{Buffer, Client, Control, Finish, Key, Request, Subscription, REQUEST_QUEUE};
use aes70_controller::{CloseReason, CommandId, Connection, Error, Event, Limits};
use core::future::{poll_fn, Future};
use core::pin::Pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{sleep_until, Instant, Sleep};

/// Shares a connection's task with the [`Client`]s: given every event
/// first, and a turn whenever the connection may have room for its work.
pub(crate) trait Rider: Send {
    /// A turn: at the start, after events are handled and after bytes are
    /// written.
    fn turn(&mut self, conn: &mut Connection, now: u64);
    /// Offered every event before the clients' routing; true when it was
    /// the rider's own, routed no further.
    fn event(&mut self, conn: &mut Connection, event: &Event, now: u64) -> bool;
    /// `Ready(true)` when the rider asks for a turn, `Ready(false)` when it
    /// is done: the connection is then closed (`CloseReason::Local`).
    fn poll_wake(&mut self, cx: &mut Context<'_>) -> Poll<bool>;
}

/// A connection's task, made with its [`Client`] before it runs.
pub(crate) struct Runner<'r> {
    task: Task<'r>,
    requests: mpsc::Receiver<Request>,
    control: mpsc::UnboundedReceiver<Control>,
    closed: watch::Sender<Option<CloseReason>>,
}

/// A client and the task it talks to, with `limits`; the connection's
/// clock counts milliseconds from here.
pub(crate) fn runner<'r>(limits: Limits) -> (Client, Runner<'r>) {
    let (requests_tx, requests) = mpsc::channel(REQUEST_QUEUE);
    let (control_tx, control) = mpsc::unbounded_channel();
    let (closed_tx, closed) = watch::channel(None);
    let task = Task {
        conn: Connection::new(limits, 0),
        start: Instant::now(),
        calls: HashMap::new(),
        subscribing: HashMap::new(),
        sinks: HashMap::new(),
        next_sink: 0,
        unsubscribing: VecDeque::new(),
        control_tx: control_tx.clone(),
        rider: None,
    };
    let client = Client {
        requests: requests_tx,
        control: control_tx,
        closed,
        close_sent: Arc::new(AtomicBool::new(false)),
    };
    let runner = Runner {
        task,
        requests,
        control,
        closed: closed_tx,
    };
    (client, runner)
}

impl<'r> Runner<'r> {
    /// Runs the connection on `wire` until it closes, with `rider`
    /// given its events first; why it closed. The stream is then shut
    /// down in a task of its own, unless it failed.
    pub(crate) async fn run(mut self, wire: Wire, rider: Option<&'r mut dyn Rider>) -> CloseReason {
        self.task.rider = rider;
        self.task
            .run(wire, self.requests, self.control, self.closed)
            .await
    }
}

/// The connection's task: the connection, and who waits on it.
struct Task<'r> {
    conn: Connection,
    /// Time 0 of the connection's clock.
    start: Instant,
    calls: HashMap<CommandId, Finish>,
    subscribing: HashMap<CommandId, (Key, oneshot::Sender<Result<Subscription, Error>>)>,
    sinks: HashMap<Key, Vec<(u64, Arc<Buffer>)>>,
    next_sink: u64,
    /// Unsubscribes the connection refused (`Busy`: its queue was full;
    /// `OutputFull`: the device is not taking bytes),
    /// retried in order until taken: one per dropped subscription at most.
    unsubscribing: VecDeque<Key>,
    /// For the subscriptions the task makes.
    control_tx: mpsc::UnboundedSender<Control>,
    /// Given every event first (the live mirror, on a mirrored connection).
    rider: Option<&'r mut dyn Rider>,
}

/// What woke the task.
enum Wake {
    Request(Request),
    RequestsEnded,
    Control(Control),
    Timeout,
    /// Bytes were read into the connection.
    Received,
    /// Everything taken from the connection is written and flushed.
    Sent,
    /// The stream ended or failed.
    Failed,
    /// The rider asks for a turn (`true`) or is done.
    Rider(bool),
}

/// Milliseconds since `start`, the connection's clock.
fn millis_since(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Every source that is ready, or `Pending` with a waker registered on
/// each of them. Reads what the stream has into `conn` (at the
/// connection's time, `start` being its 0), and goes on writing what
/// `wire` holds when it is `writing`.
#[allow(clippy::too_many_arguments)]
fn poll_wakes<'r>(
    cx: &mut Context<'_>,
    start: Instant,
    wire: &mut Wire,
    conn: &mut Connection,
    writing: bool,
    requests: &mut mpsc::Receiver<Request>,
    control: &mut mpsc::UnboundedReceiver<Control>,
    timer: Option<Pin<&mut Sleep>>,
    rider: Option<&mut (dyn Rider + 'r)>,
) -> Poll<Vec<Wake>> {
    let mut wakes = Vec::new();
    // Controls first: an unsubscribe goes out before calls made after it.
    // The task holds a sender, so the control queue never ends.
    if let Poll::Ready(Some(c)) = control.poll_recv(cx) {
        wakes.push(Wake::Control(c));
    }
    match requests.poll_recv(cx) {
        Poll::Ready(Some(r)) => wakes.push(Wake::Request(r)),
        Poll::Ready(None) => wakes.push(Wake::RequestsEnded),
        Poll::Pending => {}
    }
    if let Some(Poll::Ready(asked)) = rider.map(|r| r.poll_wake(cx)) {
        wakes.push(Wake::Rider(asked));
    }
    if let Some(timer) = timer {
        if timer.poll(cx).is_ready() {
            wakes.push(Wake::Timeout);
        }
    }
    // The events the bytes make are routed before any wake is handled.
    match wire.poll_recv(cx, conn, millis_since(start)) {
        Poll::Ready(Ok(())) => wakes.push(Wake::Received),
        Poll::Ready(Err(_)) => wakes.push(Wake::Failed),
        Poll::Pending => {}
    }
    if writing {
        match wire.poll_send(cx, conn) {
            Poll::Ready(Ok(())) => wakes.push(Wake::Sent),
            Poll::Ready(Err(_)) => wakes.push(Wake::Failed),
            Poll::Pending => {}
        }
    }
    if wakes.is_empty() {
        Poll::Pending
    } else {
        Poll::Ready(wakes)
    }
}

impl Task<'_> {
    /// Milliseconds since `start`, the connection's clock.
    fn now(&self) -> u64 {
        millis_since(self.start)
    }

    /// Writes what the stream takes now, without waiting; a failed stream
    /// closes the connection (`CloseReason::Transport`).
    async fn send(&mut self, wire: &mut Wire) {
        let conn = &mut self.conn;
        let sent = poll_fn(|cx| Poll::Ready(wire.poll_send(cx, conn))).await;
        if let Poll::Ready(Err(_)) = sent {
            self.conn.close(CloseReason::Transport);
        }
    }

    async fn run(
        mut self,
        mut wire: Wire,
        mut requests: mpsc::Receiver<Request>,
        mut control: mpsc::UnboundedReceiver<Control>,
        closed: watch::Sender<Option<CloseReason>>,
    ) -> CloseReason {
        let mut timer = Box::pin(sleep_until(self.start));
        loop {
            if let Some(reason) = self.conn.closed().cloned() {
                // Whatever the close left for the rider and the waiters.
                self.route();
                for buffer in self.sinks.values().flatten() {
                    buffer.1.close();
                }
                // Sent before the request queue is dropped, so a caller
                // that finds the task gone finds the reason too.
                closed.send_replace(Some(reason.clone()));
                wire.close(&reason);
                return reason;
            }
            // A turn that did something comes round at once; a stream that
            // is always ready (one that takes no part in tokio's work
            // budget, as a user's stream need not) would keep the task in
            // the loop for good. One unit of budget per turn makes the task
            // yield to the runtime once the budget is spent.
            tokio::task::coop::consume_budget().await;
            self.retry_unsubscribes();
            self.ride();
            self.send(&mut wire).await;
            self.route();
            if self.conn.closed().is_some() {
                continue;
            }
            if self.rider.is_some() {
                // The bytes are out: the rider may have room again, and
                // the events just routed are its batch.
                self.ride();
                if self.conn.closed().is_some() {
                    continue;
                }
                if !wire.sending() {
                    let taken = wire.batches();
                    self.send(&mut wire).await;
                    if wire.batches() != taken {
                        continue;
                    }
                }
            }

            let deadline = self
                .conn
                .next_timeout()
                .and_then(|ms| self.start.checked_add(Duration::from_millis(ms)));
            if let Some(deadline) = deadline {
                timer.as_mut().reset(deadline);
            }
            let writing = wire.sending();
            let start = self.start;
            let wakes = poll_fn(|cx| {
                poll_wakes(
                    cx,
                    start,
                    &mut wire,
                    &mut self.conn,
                    writing,
                    &mut requests,
                    &mut control,
                    deadline.map(|_| timer.as_mut()),
                    self.rider.as_deref_mut(),
                )
            })
            .await;
            // What the bytes read made goes to its waiters first, before a
            // request can give a new command the ID of one that has ended.
            self.route();

            let now = self.now();
            for wake in wakes {
                match wake {
                    Wake::Request(r) => self.request(r, now),
                    // Every client is gone.
                    Wake::RequestsEnded | Wake::Control(Control::Close) => {
                        self.conn.close(CloseReason::Local)
                    }
                    Wake::Control(Control::Unsubscribe { key, id }) => {
                        self.unsubscribe(key, id, now)
                    }
                    Wake::Timeout => self.conn.handle_timeout(now),
                    Wake::Failed => self.conn.close(CloseReason::Transport),
                    // Read and routed already; the top of the loop writes.
                    Wake::Received | Wake::Sent => {}
                    // The top of the loop gives the rider its turn.
                    Wake::Rider(true) => {}
                    Wake::Rider(false) => self.conn.close(CloseReason::Local),
                }
                // Each event goes to its waiter before another command can
                // be given the ID of one that has ended.
                self.route();
            }
        }
    }

    fn request(&mut self, request: Request, now: u64) {
        match request {
            Request::Call(send) => {
                if let Some((id, finish)) = send(&mut self.conn, now) {
                    self.calls.insert(id, finish);
                }
            }
            Request::Subscribe { key, reply } => match self.conn.subscribe(key.0, key.1, now) {
                Ok(id) => {
                    self.subscribing.insert(id, (key, reply));
                }
                Err(e) => {
                    let _ = reply.send(Err(e));
                }
            },
        }
    }

    /// Forgets subscription `id` of `key` and takes its user off the
    /// connection, which unsubscribes on the device when it was the last.
    fn unsubscribe(&mut self, key: Key, id: u64, now: u64) {
        let Some(sinks) = self.sinks.get_mut(&key) else {
            return;
        };
        sinks.retain(|(sink, _)| *sink != id);
        if sinks.is_empty() {
            self.sinks.remove(&key);
        }
        // Earlier refused ones go first, so the pair's requests stay in
        // order.
        self.unsubscribing.push_back(key);
        self.retry_unsubscribes_at(now);
    }

    fn retry_unsubscribes(&mut self) {
        if !self.unsubscribing.is_empty() {
            self.retry_unsubscribes_at(self.now());
        }
    }

    /// Hands the refused unsubscribes to the connection, oldest first,
    /// until it refuses one again (`Busy` or `OutputFull`: kept for the
    /// next try). Once
    /// closed there is nothing to unsubscribe from.
    fn retry_unsubscribes_at(&mut self, now: u64) {
        while let Some(&key) = self.unsubscribing.front() {
            match self.conn.unsubscribe(key.0, key.1, now) {
                Err(Error::Busy | Error::OutputFull) => return,
                // Ok, Closed or PduTooLarge: done with it either way.
                _ => {
                    self.unsubscribing.pop_front();
                }
            }
            // Its answer, when given at once, has no waiter.
            self.route();
        }
    }

    /// The rider's turn, and what it made happen at once.
    fn ride(&mut self) {
        if self.rider.is_some() {
            let now = self.now();
            if let Some(rider) = self.rider.as_deref_mut() {
                rider.turn(&mut self.conn, now);
            }
            self.route();
        }
    }

    /// Hands every pending event of the connection to whoever waits for
    /// it, the rider first.
    fn route(&mut self) {
        while let Some(event) = self.conn.poll_event() {
            if let Some(rider) = self.rider.as_deref_mut() {
                let now = millis_since(self.start);
                if rider.event(&mut self.conn, &event, now) {
                    continue;
                }
            }
            match event {
                Event::Answer { id, result } => {
                    if let Some(finish) = self.calls.remove(&id) {
                        finish(result);
                    } else if let Some((key, reply)) = self.subscribing.remove(&id) {
                        let _ = reply.send(result.map(|_| self.sink(key)));
                    }
                    // Else an unsubscribe's answer: nobody waits for it.
                }
                Event::Notification(n) => {
                    if let Some(sinks) = self.sinks.get(&(n.emitter, n.event)) {
                        for (_, buffer) in sinks {
                            buffer.push(n.clone());
                        }
                    }
                }
                // The loop sees the connection closed; an event added to
                // the core later has no waiter here.
                _ => {}
            }
        }
    }

    /// A new subscription to `key`, registered for its notifications. One
    /// that no caller takes is dropped, which unsubscribes it.
    fn sink(&mut self, key: Key) -> Subscription {
        let id = self.next_sink;
        self.next_sink += 1;
        let buffer = Arc::new(Buffer::default());
        self.sinks
            .entry(key)
            .or_default()
            .push((id, Arc::clone(&buffer)));
        Subscription {
            key,
            id,
            buffer,
            control: self.control_tx.clone(),
        }
    }
}
