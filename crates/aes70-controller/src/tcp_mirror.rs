//! The live mirror over TCP: [`mirror_tcp`] starts a task that connects,
//! runs a [`Mirror`] on the connection and, if asked, reconnects; a
//! [`MirrorHandle`] reads the copy and asks for work from any thread, async
//! or not.
//!
//! The task runs the connection as [`connect_tcp`](crate::tcp::connect_tcp)'s task
//! does, with the mirror riding on it: each event goes to the mirror first
//! and, when it is not the answer to one of the mirror's own commands, on
//! to [`Client`] callers and subscriptions, so
//! [`MirrorHandle::client`] shares the mirrored connection.
//!
//! The copy sits behind a `std::sync::Mutex`, held only for short sections
//! that never await. A poisoned mutex is taken over as it is: only a
//! panic in a caller's [`MirrorHandle::read`] closure, which sees the mirror
//! read-only and so cannot leave it half-changed, can poison it from
//! outside the task, and the task does not stop for it.

use crate::mirror::{Change, Mirror, MirrorLimits, MirrorState};
use crate::tcp::{runner, Client, Rider};
use crate::{generic, CloseReason, Connection, Error, Event, Limits};
use aes70_model::PropertyId;
use aes70_ocp1::{encode_value, Value};
use core::future::{poll_fn, Future};
use core::pin::pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::collections::{BTreeMap, VecDeque};
use std::string::String;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::vec::Vec;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Notify};

/// Writes [`MirrorHandle::set`] queues for the task at most; past it
/// `set` is `Err(Error::Busy)`.
pub const WRITE_QUEUE: usize = 256;

/// How the task connects, mirrors and reconnects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorOptions {
    /// The connection's limits.
    pub limits: Limits,
    /// The mirror's limits.
    pub mirror: MirrorLimits,
    /// Whether to connect again after a failed attempt or a loss (default
    /// true). Without it the task ends at the first loss, the copy left
    /// `Lost` (or, when the first attempt fails, `Connecting`).
    pub reconnect: bool,
    /// The wait after the first failed attempt or loss, in ms (default
    /// 1000; 0 counts as 1). It doubles after each attempt that does not
    /// reach `Live`, up to `max_retry_ms`, and starts again from here once a
    /// sync reaches `Live`.
    pub first_retry_ms: u64,
    /// The longest wait between attempts, in ms (default 30,000).
    pub max_retry_ms: u64,
}

impl Default for MirrorOptions {
    fn default() -> Self {
        MirrorOptions {
            limits: Limits::default(),
            mirror: MirrorLimits::default(),
            reconnect: true,
            first_retry_ms: 1000,
            max_retry_ms: 30_000,
        }
    }
}

/// What the wake function is.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the handles and the task share.
struct Shared {
    inner: Mutex<Inner>,
    /// Woken after each batch of changes.
    changed: Notify,
    wake: Mutex<Option<Wake>>,
    max_value_bytes: usize,
}

/// What the mutex guards.
struct Inner {
    mirror: Mirror,
    /// The connection's client, while connected.
    client: Option<Client>,
    /// Asked for and not yet given to the mirror: `watch_all`, then each
    /// object's latest watch (true) or unwatch.
    watch_all: bool,
    wishes: BTreeMap<u32, bool>,
    /// Writes not yet given to the mirror, in order.
    writes: VecDeque<(u32, PropertyId, Value)>,
    /// `Mirror::changes_queued` when last told.
    told: u64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the waiters and the wake function, outside the lock, when
    /// changes came since they were last told.
    fn tell(&self) {
        let fresh = {
            let mut inner = self.lock();
            let queued = inner.mirror.changes_queued();
            core::mem::replace(&mut inner.told, queued) != queued
        };
        if fresh {
            self.changed.notify_waiters();
            let wake = self
                .wake
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(wake) = wake {
                wake();
            }
        }
    }
}

impl Inner {
    /// Gives the mirror what the handles asked for while it could not
    /// take it.
    fn hand_over(&mut self, conn: &mut Connection, now: u64) {
        if core::mem::take(&mut self.watch_all) {
            self.mirror.watch_all(conn, now);
        }
        for (ono, watch) in core::mem::take(&mut self.wishes) {
            if watch {
                self.mirror.watch(conn, ono, now);
            } else {
                self.mirror.unwatch(conn, ono, now);
            }
        }
        while let Some((ono, id, value)) = self.writes.pop_front() {
            if let Err(error) = self.mirror.set(conn, ono, id, value, now) {
                self.mirror.write_refused(ono, id, error);
            }
        }
    }
}

/// A live mirror run over TCP by a task of its own; clones share it, and
/// the task ends once every clone is dropped. Every method may be called
/// from any thread, in async code or not; none waits on the network.
#[derive(Clone)]
pub struct MirrorHandle {
    shared: Arc<Shared>,
    /// Rings for the task; once every handle is gone, it ends.
    bell: mpsc::Sender<()>,
}

impl core::fmt::Debug for MirrorHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MirrorHandle")
            .field("state", &self.read(Mirror::state))
            .finish_non_exhaustive()
    }
}

/// Starts a task, on the current tokio runtime, that connects to the
/// device at `addr` (resolved again on every attempt), runs a mirror on
/// the connection and, with `options.reconnect`, connects again after a
/// failed attempt or a loss, the mirror recovering on the new connection
/// (see [`Mirror::start`]). It goes on for as long as a handle lives.
///
/// # Panics
///
/// Outside a tokio runtime, as `tokio::spawn` does.
pub fn mirror_tcp(addr: String, options: MirrorOptions) -> MirrorHandle {
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            mirror: Mirror::new(options.mirror.clone()),
            client: None,
            watch_all: false,
            wishes: BTreeMap::new(),
            writes: VecDeque::new(),
            told: 0,
        }),
        changed: Notify::new(),
        wake: Mutex::new(None),
        max_value_bytes: options.mirror.max_value_bytes,
    });
    let (bell, rings) = mpsc::channel(1);
    tokio::spawn(supervise(Arc::clone(&shared), rings, addr, options));
    MirrorHandle { shared, bell }
}

impl MirrorHandle {
    /// Runs `f` on the mirror, under its lock: the task waits meanwhile,
    /// so `f` must be quick (copy out what is needed) and must not call
    /// this handle.
    pub fn read<T>(&self, f: impl FnOnce(&Mirror) -> T) -> T {
        f(&self.shared.lock().mirror)
    }

    /// Every change waiting, oldest first (see [`Mirror::poll_change`]).
    pub fn take_changes(&self) -> Vec<Change> {
        let mut inner = self.shared.lock();
        core::iter::from_fn(|| inner.mirror.poll_change()).collect()
    }

    /// Watches object `ono` (see [`Mirror::watch`]). Queued for the task,
    /// never lost: asked between connections, it is carried out on the
    /// next.
    pub fn watch(&self, ono: u32) {
        self.wish(|inner| {
            inner.wishes.insert(ono, true);
        });
    }

    /// Stops watching object `ono` (see [`Mirror::unwatch`]); queued as
    /// [`MirrorHandle::watch` is.
    pub fn unwatch(&self, ono: u32) {
        self.wish(|inner| {
            inner.wishes.insert(ono, false);
        });
    }

    /// Watches every object (see [`Mirror::watch_all`]); queued as
    /// [`MirrorHandle::watch` is.
    pub fn watch_all(&self) {
        self.wish(|inner| {
            // It covers every object asked for before it.
            inner.wishes.clear();
            inner.watch_all = true;
        });
    }

    fn wish(&self, f: impl FnOnce(&mut Inner)) {
        f(&mut self.shared.lock());
        self.ring();
    }

    /// Asks the task for a turn; one ring waiting is enough.
    fn ring(&self) {
        let _ = self.bell.try_send(());
    }

    /// Writes `value` to property `id` of object `ono` through the mirror
    /// (see [`Mirror::set`]): checked against the copy, then queued for the
    /// task. Errors, nothing queued: what [`Mirror::set`] would refuse that the
    /// copy shows (`NotLive`, `UnknownObject`, `NoSetter`, `Encode`,
    /// `TooLarge`), and `Busy` when [`WRITE_QUEUE`] writes wait for the task. A
    /// queued write the mirror then refuses, or one still queued when the
    /// connection is lost, ends with `Change::WriteFailed` (carrying
    /// `Closed(Transport)` for a loss).
    pub fn set(&self, ono: u32, id: PropertyId, value: Value) -> Result<(), Error> {
        {
            let mut inner = self.shared.lock();
            let mirror = &inner.mirror;
            if mirror.state() != MirrorState::Live {
                return Err(Error::NotLive);
            }
            let entry = mirror.object(ono).ok_or(Error::UnknownObject)?;
            let p = entry.property(id).ok_or(Error::NoSetter)?;
            generic::setter(entry.class, p.info).ok_or(Error::NoSetter)?;
            let mut bytes = Vec::new();
            encode_value(&p.info.ty, &value, &mut bytes).map_err(Error::Encode)?;
            if bytes.len() > self.shared.max_value_bytes {
                return Err(Error::TooLarge);
            }
            if inner.writes.len() >= WRITE_QUEUE {
                return Err(Error::Busy);
            }
            inner.writes.push_back((ono, id, value));
        }
        self.ring();
        Ok(())
    }

    /// Sets the function called after each batch of changes, outside the
    /// lock and never when nothing changed (a graphical program asks its
    /// event loop to redraw, say), in place of any set before. It runs in
    /// the task: it must be quick and must not panic. It may call this
    /// handle.
    pub fn set_waker(&self, wake: impl Fn() + Send + Sync + 'static) {
        *self
            .shared
            .wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(wake));
    }

    /// A client of the mirrored connection, for typed calls and
    /// subscriptions beside the mirror; `None` while not connected. A client
    /// from before a loss fails its calls with `Error::Closed`. Its
    /// `close` closes the mirrored connection, which counts as a loss.
    pub fn client(&self) -> Option<Client> {
        self.shared.lock().client.clone()
    }

    /// Resolves when changes wait to be taken (at once if some already
    /// do). Cancellation-safe: dropping it loses nothing.
    pub async fn changed(&self) {
        loop {
            let notified = self.shared.changed.notified();
            let mut notified = pin!(notified);
            notified.as_mut().enable();
            if self.shared.lock().mirror.has_changes() {
                return;
            }
            notified.await;
        }
    }
}

/// The mirror on one connection.
struct MirrorRider<'a> {
    shared: &'a Shared,
    rings: &'a mut mpsc::Receiver<()>,
    started: bool,
    reached_live: bool,
    /// Every handle is gone.
    gone: bool,
}

impl MirrorRider<'_> {
    fn note(&mut self, inner: &Inner) {
        self.reached_live |= inner.mirror.state() == MirrorState::Live;
    }
}

impl Rider for MirrorRider<'_> {
    fn turn(&mut self, conn: &mut Connection, now: u64) {
        {
            let mut inner = self.shared.lock();
            if !core::mem::replace(&mut self.started, true) {
                inner.mirror.start(conn, now);
            }
            inner.hand_over(conn, now);
            inner.mirror.turn(conn, now);
            self.note(&inner);
        }
        self.shared.tell();
    }

    fn event(&mut self, conn: &mut Connection, event: &Event, now: u64) -> bool {
        let mut inner = self.shared.lock();
        let mine = inner.mirror.handle(conn, event, now);
        self.note(&inner);
        mine
    }

    fn poll_wake(&mut self, cx: &mut Context<'_>) -> Poll<bool> {
        match self.rings.poll_recv(cx) {
            Poll::Ready(Some(())) => Poll::Ready(true),
            Poll::Ready(None) => {
                self.gone = true;
                Poll::Ready(false)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// `fut`'s output, or `None` once every handle is gone (rings meanwhile
/// are dropped: the next connection hands everything over anyway).
async fn unless_gone<F: Future>(rings: &mut mpsc::Receiver<()>, fut: F) -> Option<F::Output> {
    let mut fut = pin!(fut);
    poll_fn(|cx| {
        if let Poll::Ready(out) = fut.as_mut().poll(cx) {
            return Poll::Ready(Some(out));
        }
        loop {
            match rings.poll_recv(cx) {
                Poll::Ready(Some(())) => {}
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    })
    .await
}

/// The task: connects, rides the connection, waits, again.
async fn supervise(
    shared: Arc<Shared>,
    mut rings: mpsc::Receiver<()>,
    addr: String,
    options: MirrorOptions,
) {
    let first = options.first_retry_ms.max(1);
    let mut delay = first;
    loop {
        let Some(attempt) = unless_gone(&mut rings, TcpStream::connect(addr.as_str())).await else {
            return;
        };
        if let Ok(stream) = attempt {
            // Without it the connection still works, only slower.
            let _ = stream.set_nodelay(true);
            let (client, runner) = runner(options.limits.clone());
            shared.lock().client = Some(client);
            let mut rider = MirrorRider {
                shared: &shared,
                rings: &mut rings,
                started: false,
                reached_live: false,
                gone: false,
            };
            runner.run(stream, Some(&mut rider as &mut dyn Rider)).await;
            let (reached_live, gone) = (rider.reached_live, rider.gone);
            lost(&shared);
            if gone {
                return;
            }
            if reached_live {
                delay = first;
            }
        }
        if !options.reconnect {
            return;
        }
        let wait = tokio::time::sleep(Duration::from_millis(delay));
        if unless_gone(&mut rings, wait).await.is_none() {
            return;
        }
        delay = delay.saturating_mul(2).min(options.max_retry_ms.max(first));
    }
}

/// The connection is gone: the copy is `Lost` (if it was not already) and
/// the writes still queued fail.
fn lost(shared: &Shared) {
    {
        let mut inner = shared.lock();
        inner.client = None;
        inner.mirror.connection_lost();
        let writes = core::mem::take(&mut inner.writes);
        for (ono, id, _) in writes {
            let error = Error::Closed(CloseReason::Transport);
            inner.mirror.write_refused(ono, id, error);
        }
    }
    shared.tell();
}

/// Statically: a handle can go to any thread.
#[allow(dead_code)]
fn thread_safety() {
    fn send_sync_clone<T: Send + Sync + Clone>() {}
    send_sync_clone::<MirrorHandle>();
}
