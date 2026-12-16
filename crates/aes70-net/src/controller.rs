// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Talks to a device over OCP.1 on TCP or any connected byte stream, with
//! tokio (feature `controller`).
//!
//! One task, spawned by [`connect_tcp`](crate::controller::connect_tcp) or
//! [`connect_stream`](crate::controller::connect_stream), owns the stream and the
//! [`Connection`](aes70_controller::Connection): it reads, writes, sleeps until the connection's next
//! timeout and routes its events, so the connection needs no lock. Local
//! code reaches it through a cloneable [`Client`](crate::controller::Client), which is a [`Caller`](aes70_controller::Caller)
//! for the generated proxies. Dropping every `Client` closes the
//! connection and the stream, and ends the task.
//!
//! The stream is read and written through `AsyncRead::poll_read` and
//! `AsyncWrite::poll_write` only (a batch fully written is followed by
//! `poll_flush`), so a stream that moves one byte at a time, with
//! `Pending` between, works like a socket. When the connection closes,
//! the stream is shut down (`poll_shutdown`, given up to 5 s, in a task of
//! its own) unless it failed; at most 256 such shutdowns run at once in the
//! process, and a stream closed past that is dropped without one.
//!
//! With feature `websocket` too, `connect_ws` and `mirror_ws` do the same
//! over a WebSocket to a device's web listener (`ws://host[:port][/path]`).
//!
//! [`mirror_tcp`](crate::controller::mirror_tcp) and
//! [`mirror`](crate::controller::mirror()) run the live mirror on such a
//! task, over TCP or any stream a connect closure gives, reconnecting.
//!
//! Each [`Subscription`](crate::controller::Subscription) buffers up to [`SUBSCRIPTION_BUFFER`](crate::controller::SUBSCRIPTION_BUFFER)
//! (256) notifications and [`SUBSCRIPTION_BUFFER_BYTES`](crate::controller::SUBSCRIPTION_BUFFER_BYTES)
//! (1 MiB) of their data. When one more comes in, the oldest are dropped
//! and counted; the reader's next item is then [`Lagged`](crate::controller::Lagged) with that count,
//! before the notifications kept.

use aes70_controller::generated::events::oca_root::PROPERTY_CHANGED;
use aes70_controller::model::EventId;
use aes70_controller::ocp1::DecodeError;
use aes70_controller::{
    Answer, Call, Caller, CloseReason, CommandId, Connection, Error, Limits, Notification, Proxy,
    Subscriber, TypedEvent,
};
use core::fmt;
use core::future::Future;
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio::sync::{mpsc, oneshot, watch, Notify};

mod mirror;
mod task;
#[cfg(feature = "websocket")]
mod websocket;
mod wire;
pub use mirror::{mirror, mirror_tcp, MirrorHandle, MirrorOptions};
use task::runner;
#[cfg(feature = "websocket")]
pub use websocket::{
    check_ws_url, connect_ws, mirror_ws, WsConnectError, WsUrlError, MAX_URL_BYTES,
    WS_CONNECT_TIMEOUT, WS_MAX_RESPONSE_HEAD_BYTES,
};
use wire::Wire;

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
    Ok(connect_stream(stream, limits))
}

/// Spawns the task that runs a connection with `limits` over `stream`, on
/// the current tokio runtime (it panics outside one, as `tokio::spawn`
/// does). The stream is used as it is: for a `TcpStream` turn
/// `TCP_NODELAY` on first, as [`connect_tcp`] does. It is read and written
/// through `poll_read` / `poll_write` / `poll_flush` only; a read of 0
/// bytes is the end of the stream and closes the connection
/// (`CloseReason::Transport`), so a stream with no data for now must return
/// `Pending`. The connection's clock counts milliseconds from here.
pub fn connect_stream<S>(stream: S, limits: Limits) -> Client
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    connect_wire(Wire::stream(stream), limits)
}

/// [`connect_stream`] over a wire made by the caller.
fn connect_wire(wire: Wire, limits: Limits) -> Client {
    let (client, runner) = runner(limits);
    tokio::spawn(runner.run(wire, None));
    client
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
    /// subscribes to the object's property-changed event (1.1). Fails as
    /// [`Client::subscribe`] does (`Error::OutputFull` among others).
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

    /// Typed notifications of any generated event:
    /// `client.subscribe_event(ono, events::oca_counter_notifier::COUNTER_UPDATE_EVENT)`
    /// yields each notification's data as the event's type, and an
    /// exception notification as `Error::Exception`. It subscribes as
    /// [`Client::subscribe`] does, with the same errors: among them
    /// `Error::OutputFull` when the device is not taking the bytes already
    /// queued, `Error::Busy` past the subscription limits.
    ///
    /// `emitter` must be an object of the event's class
    /// ([`TypedEvent::class`]) or a subclass; it is not checked. An event
    /// ID names different events in different classes, so on another
    /// class's object the reader misreads that class's event: usually
    /// `Error::Decode`, a silent `Ok` for events with no data. The
    /// generated proxies' `subscribe_<event>` methods
    /// (`proxy.subscribe_counter_update()`) cannot make that mistake.
    pub async fn subscribe_event<T: Send + 'static>(
        &self,
        emitter: u32,
        event: TypedEvent<T>,
    ) -> Result<TypedSubscription<T>, Error> {
        Ok(TypedSubscription {
            inner: self.subscribe(emitter, event.id()).await?,
            decode: event.reader(),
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
    /// `Error::Closed`, subscriptions end, the stream is shut down. Returns at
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

impl Subscriber for Client {
    type Typed<T: Send + 'static> = TypedSubscription<T>;

    /// [`Client::subscribe_event`].
    fn subscribe_event<T: Send + 'static>(
        &self,
        emitter: u32,
        event: TypedEvent<T>,
    ) -> impl Future<Output = Result<TypedSubscription<T>, Error>> + Send {
        Client::subscribe_event(self, emitter, event)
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

/// Typed changes of one property, or typed notifications of one event;
/// skips notifications the decoder answers `None` for. See
/// [`Client::watch_property`] and [`Client::subscribe_event`].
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
    /// `Err(Error::Decode(_))` when the value does not decode,
    /// `Err(Error::Exception(data))` for an exception notification of the
    /// event (its exception data, never decoded as the value); `None` once
    /// the connection is closed. The subscription goes on after an error.
    pub async fn next(&mut self) -> Option<Result<T, Error>> {
        loop {
            match self.inner.next().await? {
                Err(Lagged(n)) => return Some(Err(Error::Lagged(n))),
                // Its data is exception data, never the event's.
                Ok(n) if n.exception => return Some(Err(Error::Exception(n.data))),
                Ok(n) => match (self.decode)(&n) {
                    None => {}
                    Some(value) => return Some(value.map_err(Error::Decode)),
                },
            }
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

    /// A typed subscription and the buffer its task would fill.
    fn typed<T>(
        decode: fn(&Notification) -> Option<Result<T, DecodeError>>,
    ) -> (TypedSubscription<T>, Arc<Buffer>) {
        let (control, _rx) = mpsc::unbounded_channel();
        let buffer = Arc::new(Buffer::default());
        let inner = Subscription {
            key: (4096, PROPERTY_CHANGED),
            id: 0,
            buffer: Arc::clone(&buffer),
            control,
        };
        (TypedSubscription { inner, decode }, buffer)
    }

    /// Exception data (kind 1, try again false, empty blob) that would
    /// also read as an empty event's data or a short value.
    const EXCEPTION: [u8; 4] = [1, 0, 0, 0];

    /// An exception notification of a typed event is its own error,
    /// carrying the exception data, never decoded as the event's data;
    /// the subscription goes on.
    #[tokio::test]
    async fn typed_event_exception_is_not_event_data() {
        use aes70_controller::generated::events::oca_subscription_manager as sm;
        let (mut sub, buffer) = typed(sm::NOTIFICATIONS_DISABLED_EVENT.reader());
        // An empty payload would decode as the event's (empty) data; a
        // real exception payload would not.
        for data in [vec![], EXCEPTION.to_vec()] {
            buffer.push(Notification {
                emitter: 4096,
                event: sm::NOTIFICATIONS_DISABLED,
                data: data.clone(),
                exception: true,
            });
            assert_eq!(sub.next().await, Some(Err(Error::Exception(data))));
        }
        buffer.push(Notification {
            emitter: 4096,
            event: sm::NOTIFICATIONS_DISABLED,
            data: vec![],
            exception: false,
        });
        assert!(matches!(sub.next().await, Some(Ok(_))));
    }

    /// The same for a watched property: an exception notification of
    /// PropertyChanged is not read as a change.
    #[tokio::test]
    async fn watched_property_exception_is_not_a_value() {
        use aes70_controller::generated::events::oca_gain;
        let (mut sub, buffer) = typed(oca_gain::gain_changed);
        // A change of gain (4.1) to 0.0 dB, flagged as an exception.
        let mut data = vec![0, 4, 0, 1];
        data.extend_from_slice(&0f32.to_be_bytes());
        data.push(1);
        buffer.push(Notification {
            emitter: 4096,
            event: PROPERTY_CHANGED,
            data: data.clone(),
            exception: true,
        });
        assert_eq!(sub.next().await, Some(Err(Error::Exception(data.clone()))));
        buffer.push(Notification {
            emitter: 4096,
            event: PROPERTY_CHANGED,
            data,
            exception: false,
        });
        assert_eq!(sub.next().await, Some(Ok(0.0)));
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
