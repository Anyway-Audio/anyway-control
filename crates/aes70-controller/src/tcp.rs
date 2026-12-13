//! Talks to a device over OCP.1 on TCP, with tokio (feature `tokio`).
//!
//! One task, spawned by [`connect_tcp`](crate::tcp::connect_tcp), owns the socket and the
//! [`Connection`]: it reads, writes, sleeps until the connection's next
//! timeout and routes its events, so the connection needs no lock. Local
//! code reaches it through a cloneable [`Client`](crate::tcp::Client), which is a [`Caller`]
//! for the generated proxies. Dropping every `Client` closes the
//! connection and the socket, and ends the task.
//!
//! Each [`Subscription`](crate::tcp::Subscription) buffers up to [`SUBSCRIPTION_BUFFER`](crate::tcp::SUBSCRIPTION_BUFFER)
//! (256) notifications and [`SUBSCRIPTION_BUFFER_BYTES`](crate::tcp::SUBSCRIPTION_BUFFER_BYTES)
//! (1 MiB) of their data. When one more comes in, the oldest are dropped
//! and counted; the reader's next item is then [`Lagged`](crate::tcp::Lagged) with that count,
//! before the notifications kept.
//!
//! [`mirror_tcp`](crate::tcp::mirror_tcp) runs the live mirror on such a task, reconnecting,
//! behind a [`MirrorHandle`](crate::tcp::MirrorHandle) usable from any thread.

use crate::generated::events::oca_root::PROPERTY_CHANGED;
use crate::{
    Answer, Call, Caller, CloseReason, CommandId, Connection, Error, Event, Limits, Notification,
    Proxy,
};
use aes70_model::EventId;
use aes70_ocp1::DecodeError;
use core::fmt;
use core::future::{poll_fn, Future};
use core::pin::Pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::boxed::Box;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::vec;
use std::vec::Vec;
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::time::{sleep_until, Instant, Sleep};

pub use crate::tcp_mirror::{mirror_tcp, MirrorHandle, MirrorOptions, WRITE_QUEUE};

/// Bytes read from the socket at a time.
const READ_CHUNK: usize = 64 * 1024;

/// Requests from [`Client`]s waiting for the connection's task.
const REQUEST_QUEUE: usize = 64;

/// The notifications a [`Subscription`] holds for its reader: 256 at
/// most, and at most [`SUBSCRIPTION_BUFFER_BYTES`] (1 MiB) of their data,
/// whichever comes first; past either the oldest is dropped and counted.
pub const SUBSCRIPTION_BUFFER: usize = 256;

/// The data, in bytes, a [`Subscription`] holds for its reader: 1 MiB (see
/// [`SUBSCRIPTION_BUFFER`]). A notification larger on its own is still
/// kept, alone.
pub const SUBSCRIPTION_BUFFER_BYTES: usize = 1 << 20;

/// An (emitter, event) pair.
type Key = (u32, EventId);

/// Gives a call's answer to its caller.
type Finish = Box<dyn FnOnce(Result<Answer, Error>) + Send>;

/// Sends a call on the connection at the given time: its ID and how to
/// finish it, or `None` when it was not sent (its caller has been told why).
type SendCall = Box<dyn FnOnce(&mut Connection, u64) -> Option<(CommandId, Finish)> + Send>;

/// What a [`Client`] asks of the task, through the bounded queue.
enum Request {
    Call(SendCall),
    Subscribe {
        key: Key,
        reply: oneshot::Sender<Result<Subscription, Error>>,
    },
}

/// What is sent without waiting (from `Drop` and [`Client::close`]):
/// one message per live subscription at most, plus closes.
enum Control {
    /// Subscription `id` of `key` was dropped.
    Unsubscribe {
        key: Key,
        id: u64,
    },
    Close,
}

/// A connection to one device; clones share it. See the [module](self).
#[derive(Clone)]
pub struct Client {
    requests: mpsc::Sender<Request>,
    control: mpsc::UnboundedSender<Control>,
    closed: watch::Receiver<Option<CloseReason>>,
    /// Set by the first [`Client::close`] of any clone.
    close_sent: Arc<AtomicBool>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("closed", &*self.closed.borrow())
            .finish_non_exhaustive()
    }
}

/// Connects to the device at `addr` (`TCP_NODELAY` on) and spawns the task
/// that runs the connection, with `limits`, on the current tokio runtime.
/// The connection's clock counts milliseconds from here.
pub async fn connect_tcp(addr: impl ToSocketAddrs, limits: Limits) -> io::Result<Client> {
    let stream = TcpStream::connect(addr).await?;
    // Without it the connection still works, only slower.
    let _ = stream.set_nodelay(true);
    let (client, runner) = runner(limits);
    tokio::spawn(runner.run(stream, None));
    Ok(client)
}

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
    /// Runs the connection on `stream` until it closes, with `rider`
    /// given its events first.
    pub(crate) async fn run(mut self, stream: TcpStream, rider: Option<&'r mut dyn Rider>) {
        self.task.rider = rider;
        self.task
            .run(stream, self.requests, self.control, self.closed)
            .await;
    }
}

impl Client {
    /// A proxy of type `P` for object `ono`, calling through this client.
    pub fn object<P: Proxy<Client>>(&self, ono: u32) -> P {
        P::new(self.clone(), ono)
    }

    /// Subscribes to `event` of object `emitter`, once the device has
    /// answered. Each `Subscription` gets every notification for its pair,
    /// however many there are; dropping it unsubscribes.
    pub async fn subscribe(&self, emitter: u32, event: EventId) -> Result<Subscription, Error> {
        let (reply, answer) = oneshot::channel();
        let request = Request::Subscribe {
            key: (emitter, event),
            reply,
        };
        if self.requests.send(request).await.is_err() {
            return Err(Error::Closed(self.reason()));
        }
        answer
            .await
            .unwrap_or_else(|_| Err(Error::Closed(self.reason())))
    }

    /// Typed changes of one property:
    /// `client.watch_property(ono, events::oca_gain::gain_changed)`. It
    /// subscribes to the object's property-changed event (1.1).
    pub async fn watch_property<T: Send + 'static>(
        &self,
        ono: u32,
        decode: fn(&Notification) -> Option<Result<T, DecodeError>>,
    ) -> Result<TypedSubscription<T>, Error> {
        Ok(TypedSubscription {
            inner: self.subscribe(ono, PROPERTY_CHANGED).await?,
            decode,
        })
    }

    /// Resolves when the connection ends, with why.
    pub async fn closed(&self) -> CloseReason {
        let mut closed = self.closed.clone();
        let reason = match closed.wait_for(Option::is_some).await {
            Ok(reason) => reason.clone().unwrap_or(CloseReason::Transport),
            Err(_) => self.reason(),
        };
        reason
    }

    /// Closes the connection (`CloseReason::Local`): calls waiting end with
    /// `Error::Closed`, subscriptions end, the socket is closed. Returns at
    /// once; [`Client::closed`] tells when it is done.
    pub fn close(&self) {
        // One close is queued, however often it is called.
        if !self.close_sent.swap(true, Ordering::Relaxed) {
            let _ = self.control.send(Control::Close);
        }
    }

    /// Why the connection closed, once the task is gone; a task that ended
    /// without saying (it panicked, or its runtime stopped) counts as a
    /// failed transport.
    fn reason(&self) -> CloseReason {
        self.closed
            .borrow()
            .clone()
            .unwrap_or(CloseReason::Transport)
    }
}

impl Caller for Client {
    /// Sends `call` and waits for its answer; `Err(Error::Closed(_))` when
    /// the connection is closed, or closes first.
    fn call<R: Send + 'static>(
        &self,
        call: Call<R>,
    ) -> impl Future<Output = Result<R, Error>> + Send {
        let client = self.clone();
        async move {
            let (tx, rx) = oneshot::channel();
            let send: SendCall = Box::new(move |conn, now| match conn.send(call, now) {
                Ok(token) => {
                    let id = token.id();
                    let finish: Finish = Box::new(move |answer| {
                        // The caller may have stopped waiting.
                        let _ = tx.send(token.finish(answer));
                    });
                    Some((id, finish))
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                    None
                }
            });
            if client.requests.send(Request::Call(send)).await.is_err() {
                return Err(Error::Closed(client.reason()));
            }
            rx.await
                .unwrap_or_else(|_| Err(Error::Closed(client.reason())))
        }
    }
}

/// What a [`Subscription`] yields after its buffer overflowed: how many
/// notifications were dropped, the oldest first, since the last item read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lagged(pub u64);

/// What the task fills and a [`Subscription`] reads.
#[derive(Default)]
struct Buffer {
    state: Mutex<BufferState>,
    ready: Notify,
}

#[derive(Default)]
struct BufferState {
    queue: VecDeque<Notification>,
    /// The data the queue holds, in bytes.
    bytes: usize,
    /// Dropped since the reader last heard of it.
    lagged: u64,
    /// The connection is closed: nothing more is coming.
    closed: bool,
}

impl Buffer {
    fn lock(&self) -> MutexGuard<'_, BufferState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, n: Notification) {
        {
            let mut state = self.lock();
            while state.queue.len() >= SUBSCRIPTION_BUFFER
                || (!state.queue.is_empty()
                    && state.bytes.saturating_add(n.data.len()) > SUBSCRIPTION_BUFFER_BYTES)
            {
                let Some(old) = state.queue.pop_front() else {
                    break;
                };
                state.bytes -= old.data.len();
                state.lagged = state.lagged.saturating_add(1);
            }
            state.bytes += n.data.len();
            state.queue.push_back(n);
        }
        self.ready.notify_one();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_one();
    }
}

/// Notifications for one (emitter, event). Dropping it unsubscribes.
pub struct Subscription {
    key: Key,
    id: u64,
    buffer: Arc<Buffer>,
    control: mpsc::UnboundedSender<Control>,
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscription")
            .field("emitter", &self.key.0)
            .field("event", &self.key.1)
            .finish_non_exhaustive()
    }
}

impl Subscription {
    /// The next notification, oldest first; `Err(Lagged(n))` when `n` were
    /// dropped for want of room since the last item read; `None` once the
    /// connection is closed and every notification kept has been read.
    pub async fn next(&mut self) -> Option<Result<Notification, Lagged>> {
        loop {
            {
                let mut state = self.buffer.lock();
                if state.lagged > 0 {
                    return Some(Err(Lagged(core::mem::take(&mut state.lagged))));
                }
                if let Some(n) = state.queue.pop_front() {
                    state.bytes -= n.data.len();
                    return Some(Ok(n));
                }
                if state.closed {
                    return None;
                }
            }
            // One reader: a wake-up given while it was not waiting is kept.
            self.buffer.ready.notified().await;
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // Once the task is gone there is nothing to unsubscribe from.
        let _ = self.control.send(Control::Unsubscribe {
            key: self.key,
            id: self.id,
        });
    }
}

/// Typed changes of one property; skips notifications the decoder answers
/// `None` for. See [`Client::watch_property`].
pub struct TypedSubscription<T> {
    inner: Subscription,
    decode: fn(&Notification) -> Option<Result<T, DecodeError>>,
}

impl<T> fmt::Debug for TypedSubscription<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypedSubscription")
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

impl<T> TypedSubscription<T> {
    /// The next value; `Err(Error::Lagged(n))` when `n` notifications were
    /// dropped for want of room (counted before decoding),
    /// `Err(Error::Decode(_))` when the value does not decode; `None` once
    /// the connection is closed.
    pub async fn next(&mut self) -> Option<Result<T, Error>> {
        loop {
            match self.inner.next().await? {
                Err(Lagged(n)) => return Some(Err(Error::Lagged(n))),
                Ok(n) => match (self.decode)(&n) {
                    None => {}
                    Some(value) => return Some(value.map_err(Error::Decode)),
                },
            }
        }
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
    /// Unsubscribes the connection refused (`Busy`: its queue was full),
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
    Readable,
    Writable,
    /// The rider asks for a turn (`true`) or is done.
    Rider(bool),
}

/// Every source that is ready, or `Pending` with a waker registered on
/// each of them.
fn poll_wakes<'r>(
    cx: &mut Context<'_>,
    stream: &TcpStream,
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
    // An error shows as ready; the read or write that follows meets it.
    if stream.poll_read_ready(cx).is_ready() {
        wakes.push(Wake::Readable);
    }
    if writing && stream.poll_write_ready(cx).is_ready() {
        wakes.push(Wake::Writable);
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
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    async fn run(
        mut self,
        stream: TcpStream,
        mut requests: mpsc::Receiver<Request>,
        mut control: mpsc::UnboundedReceiver<Control>,
        closed: watch::Sender<Option<CloseReason>>,
    ) {
        let mut buf = vec![0u8; READ_CHUNK];
        // Bytes taken from the connection; `out[sent..]` is still to write.
        let mut out = Vec::new();
        let mut sent = 0;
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
                closed.send_replace(Some(reason));
                return;
            }
            self.retry_unsubscribes();
            self.ride();
            if sent == out.len() {
                out = self.conn.transmit();
                sent = 0;
            }
            while sent < out.len() {
                match stream.try_write(&out[sent..]) {
                    Ok(0) => {
                        self.conn.close(CloseReason::Transport);
                        break;
                    }
                    Ok(n) => sent += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        self.conn.close(CloseReason::Transport);
                        break;
                    }
                }
            }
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
                if sent == out.len() {
                    let more = self.conn.transmit();
                    if !more.is_empty() {
                        out = more;
                        sent = 0;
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
            let writing = sent < out.len();
            let wakes = poll_fn(|cx| {
                poll_wakes(
                    cx,
                    &stream,
                    writing,
                    &mut requests,
                    &mut control,
                    deadline.map(|_| timer.as_mut()),
                    self.rider.as_deref_mut(),
                )
            })
            .await;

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
                    Wake::Readable => match stream.try_read(&mut buf) {
                        Ok(0) => self.conn.close(CloseReason::Transport),
                        Ok(n) => self.conn.receive(buf.get(..n).unwrap_or_default(), now),
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ) => {}
                        Err(_) => self.conn.close(CloseReason::Transport),
                    },
                    // The top of the loop writes.
                    Wake::Writable => {}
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
    /// until it refuses one again (`Busy`: kept for the next try). Once
    /// closed there is nothing to unsubscribe from.
    fn retry_unsubscribes_at(&mut self, now: u64) {
        while let Some(&key) = self.unsubscribing.front() {
            match self.conn.unsubscribe(key.0, key.1, now) {
                Err(Error::Busy) => return,
                // Ok, or Closed: done with it either way.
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
                let now = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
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
                // The loop sees the connection closed.
                Event::Closed(_) => {}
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

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(len: usize) -> Notification {
        Notification {
            emitter: 4096,
            event: PROPERTY_CHANGED,
            data: vec![0; len],
            exception: false,
        }
    }

    /// The buffer keeps no more than `SUBSCRIPTION_BUFFER_BYTES` of data:
    /// past it the oldest go, counted, as past the count.
    #[tokio::test]
    async fn buffer_is_capped_by_bytes() {
        let (control, _rx) = mpsc::unbounded_channel();
        let buffer = Arc::new(Buffer::default());
        let mut sub = Subscription {
            key: (4096, PROPERTY_CHANGED),
            id: 0,
            buffer: Arc::clone(&buffer),
            control,
        };
        let size = 100 << 10;
        let kept = SUBSCRIPTION_BUFFER_BYTES / size;
        assert!(kept < SUBSCRIPTION_BUFFER);
        let total = kept + 7;
        for i in 0..total {
            let mut n = notification(size);
            n.emitter = i as u32;
            buffer.push(n);
        }
        assert_eq!(sub.next().await, Some(Err(Lagged(7))));
        for i in 7..total {
            assert_eq!(sub.next().await.unwrap().unwrap().emitter, i as u32);
        }
        // One larger than the cap on its own is still delivered.
        buffer.push(notification(SUBSCRIPTION_BUFFER_BYTES + 1));
        buffer.push(notification(1));
        assert_eq!(sub.next().await, Some(Err(Lagged(1))));
        assert_eq!(sub.next().await.unwrap().unwrap().data.len(), 1);
        buffer.push(notification(SUBSCRIPTION_BUFFER_BYTES + 1));
        assert_eq!(
            sub.next().await.unwrap().unwrap().data.len(),
            SUBSCRIPTION_BUFFER_BYTES + 1
        );
    }
}
