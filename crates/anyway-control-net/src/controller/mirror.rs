// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The live mirror over TCP or any byte stream: [`mirror`] starts a task
//! that asks its connect closure for a stream on every attempt, runs a
//! [`Mirror`] on the connection and, if asked, reconnects;
//! [`mirror_tcp`] is that over TCP. A [`MirrorHandle`] reads the copy and
//! asks for work from any thread, async or not.
//!
//! The task runs the connection as
//! [`connect_stream`](crate::controller::connect_stream)'s task does, with
//! the mirror riding on it: each event goes to the mirror first and, when it
//! is not the answer to one of the mirror's own commands, on to [`Client`]
//! callers and subscriptions, so [`MirrorHandle::client`] shares the
//! mirrored connection.
//!
//! The copy sits behind a `std::sync::Mutex`, held only for short sections
//! that never await. A poisoned mutex is taken over as it is: only a
//! panic in a caller's [`MirrorHandle::read`] closure, which sees the mirror
//! read-only and so cannot leave it half-changed, can poison it from
//! outside the task, and the task does not stop for it.
//!
//! The task ends when every handle is dropped, at a loss without
//! `MirrorOptions::reconnect` (or a first attempt that fails), when it
//! panics, or when it is stopped (its runtime shutting down, say, even
//! before it first ran). Then [`MirrorHandle::is_running`] is false and
//! [`MirrorHandle::client`] `None`; the copy is `Lost` if it had been
//! syncing or `Live` (else it stays as it was, `Connecting` say); each
//! write it still held ends with `Change::WriteFailed`, carrying
//! `Error::TaskEnded` (a loss has already failed its writes with
//! `Closed`); the last change is `Change::Ended`; and
//! [`MirrorHandle::set`] is `Err(Error::TaskEnded)` from then on.

use super::wire::Wire;
use super::Client;
use anyway_control_client::mirror::{Change, Mirror, MirrorLimits, Prepared};
use anyway_control_client::model::PropertyId;
use anyway_control_client::ocp1::Value;
use anyway_control_client::{CloseReason, Connection, Error, Limits};
use core::future::Future;
use core::pin::pin;
use std::collections::BTreeMap;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::string::String;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::vec::Vec;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Notify};

/// How the task connects, mirrors and reconnects.
///
/// Built from [`Default`], fields set one by one: more may come, so it
/// cannot be written as a struct literal outside this crate.
///
/// ```
/// use anyway_control_net::controller::MirrorOptions;
///
/// let mut options = MirrorOptions::default();
/// options.reconnect = false;
/// options.mirror.read_labels = false;
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MirrorOptions {
    /// The connection's limits.
    pub limits: Limits,
    /// The mirror's limits, and whether it reads labels
    /// ([`MirrorLimits::read_labels`]).
    pub mirror: MirrorLimits,
    /// Whether to connect again after a failed attempt or a loss (default
    /// true). Without it the task ends at the first loss, the copy left
    /// `Lost` (or, when the first attempt fails, `Connecting`).
    pub reconnect: bool,
    /// The wait after the first failed attempt or loss, in ms (default
    /// 1000; 0 counts as 1). It doubles after each attempt that does not
    /// stay `Live` for
    /// [`STABLE_LIVE_MS`](anyway_control_client::reconnect::STABLE_LIVE_MS)
    /// (10 s), up to `max_retry_ms`, and starts again from here once a
    /// connection has. Each wait is shortened by a random part of up to a
    /// quarter of it (see `seed`). The schedule is
    /// [`Reconnect`](anyway_control_client::reconnect::Reconnect), the one
    /// the browser's session keeps too.
    pub first_retry_ms: u64,
    /// The longest wait between attempts, in ms (default 30,000).
    pub max_retry_ms: u64,
    /// How long one attempt to connect may take, in ms (default 10,000;
    /// 0 counts as 1); past it the attempt has failed.
    pub connect_timeout_ms: u64,
    /// Seeds the jitter of the waits between attempts, so that controllers
    /// that lost a device at once do not all come back at once. `None`
    /// (the default): drawn when the task starts, from the standard
    /// library's per-process random hash keys and the clock.
    pub seed: Option<u64>,
}

impl Default for MirrorOptions {
    fn default() -> Self {
        MirrorOptions {
            limits: Limits::default(),
            mirror: MirrorLimits::default(),
            reconnect: true,
            first_retry_ms: 1000,
            max_retry_ms: 30_000,
            connect_timeout_ms: 10_000,
            seed: None,
        }
    }
}

mod task;
use task::{supervise, Ended};

/// What the wake function is.
type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the handles and the task share.
struct Shared {
    inner: Mutex<Inner>,
    /// Woken after each batch of changes.
    changed: Notify,
    wake: Mutex<Option<Wake>>,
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
    /// Writes not yet given to the mirror, checked: per property the
    /// latest value, with the order of the property's first write.
    writes: BTreeMap<(u32, PropertyId), Queued>,
    /// The order the next new property in `writes` gets.
    next_write: u64,
    /// Why the connection was last lost.
    last_loss: Option<CloseReason>,
    /// `Mirror::changes_queued` when last told.
    told: u64,
    /// Attempts that failed since a connection last stayed `Live` long
    /// enough (`Reconnect::failed_attempts`).
    failed_attempts: u32,
    /// The task has ended.
    ended: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the waiters and the wake function, outside the lock, when
    /// changes came since they were last told, or when `anyway` (an
    /// attempt failed).
    fn tell(&self, anyway: bool) {
        let fresh = {
            let mut inner = self.lock();
            let queued = inner.mirror.changes_queued();
            core::mem::replace(&mut inner.told, queued) != queued
        };
        if fresh || anyway {
            self.changed.notify_waiters();
            self.wake();
        }
    }

    /// Calls the wake function. One that panics is dropped, and the task
    /// goes on.
    fn wake(&self) {
        let slot = || self.wake.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(wake) = slot().clone() else {
            return;
        };
        if catch_unwind(AssertUnwindSafe(|| wake())).is_err() {
            let mut slot = slot();
            if slot.as_ref().is_some_and(|w| Arc::ptr_eq(w, &wake)) {
                *slot = None;
            }
        }
    }
}

/// A write queued by [`MirrorHandle::set`]: its order and its check
/// (which holds the value).
struct Queued(u64, Prepared);

impl Inner {
    /// Takes the queued writes, in the order their properties were first
    /// written.
    fn take_writes(&mut self) -> Vec<Prepared> {
        let mut writes: Vec<_> = core::mem::take(&mut self.writes).into_values().collect();
        writes.sort_unstable_by_key(|q| q.0);
        writes
            .into_iter()
            .map(|Queued(_, prepared)| prepared)
            .collect()
    }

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
        for prepared in self.take_writes() {
            let (ono, id) = (prepared.ono(), prepared.id());
            if let Err(error) = self.mirror.set_prepared(conn, prepared, now) {
                self.mirror.write_refused(ono, id, error);
            }
        }
    }
}

/// A live mirror run over a network connection by a task of its own;
/// clones share it, and the task ends once every clone is dropped. Every
/// method may be called from any thread, in async code or not; none waits
/// on the network.
///
/// PROVISIONAL: the wishes, the queued writes, `failed_attempts` and the
/// end of the task follow rules listed in `anyway_control_net::PROVISIONAL`.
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

/// Starts a task, on the current tokio runtime, that calls `connect` for
/// every attempt, runs a mirror on the stream it gives and, with
/// `options.reconnect`, tries again after a failed attempt or a loss, the
/// mirror recovering on the new connection (see [`Mirror::start`]). It goes
/// on for as long as a handle lives.
///
/// `connect` is where the address is resolved, so a closure may give
/// another address each time; it is also where a TLS handshake (or any
/// other wrapping) goes. The closure itself is called in the mirror's
/// task and must not block: only the future it returns is cut at
/// `connect_timeout_ms`, so blocking work (a blocking DNS lookup, say)
/// belongs in that future, through `tokio::task::spawn_blocking` or an
/// asynchronous resolver. An attempt fails when the future it returns is
/// `Err`, takes longer than `options.connect_timeout_ms` (it is then
/// dropped), or when the connection is lost before it has stayed `Live`
/// for 10 s: [`MirrorHandle::failed_attempts`] counts them. The stream is
/// used as [`connect_stream`](crate::controller::connect_stream) uses it:
/// read and written through `poll_read` / `poll_write` / `poll_flush`
/// only, a read of 0 bytes ending the connection, and shut down (in a task
/// of its own, up to 5 s, never holding the next attempt) when the
/// connection closes, unless it failed.
///
/// # Panics
///
/// Outside a tokio runtime, as `tokio::spawn` does.
pub fn mirror<C, F, S>(connect: C, options: MirrorOptions) -> MirrorHandle
where
    C: Fn() -> F + Send + 'static,
    F: Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (handle, _task) = start(
        move || {
            let stream = connect();
            async move { stream.await.map(Wire::stream) }
        },
        options,
    );
    handle
}

/// Starts a task, on the current tokio runtime, that connects to the
/// device at `addr` (resolved again on every attempt, `TCP_NODELAY` on),
/// runs a mirror on the connection and, with `options.reconnect`, connects
/// again after a failed attempt or a loss: [`mirror`] over TCP.
///
/// # Panics
///
/// Outside a tokio runtime, as `tokio::spawn` does.
pub fn mirror_tcp(addr: String, options: MirrorOptions) -> MirrorHandle {
    mirror(
        move || {
            let addr = addr.clone();
            async move {
                let stream = TcpStream::connect(addr).await?;
                // Without it the connection still works, only slower.
                let _ = stream.set_nodelay(true);
                Ok(stream)
            }
        },
        options,
    )
}

/// As [`mirror`], each attempt's wire made by `connect`; with the task.
pub(super) fn start<C, F>(
    connect: C,
    options: MirrorOptions,
) -> (MirrorHandle, tokio::task::JoinHandle<()>)
where
    C: Fn() -> F + Send + 'static,
    F: Future<Output = io::Result<Wire>> + Send + 'static,
{
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            mirror: Mirror::new(options.mirror.clone()),
            client: None,
            watch_all: false,
            wishes: BTreeMap::new(),
            writes: BTreeMap::new(),
            next_write: 0,
            last_loss: None,
            told: 0,
            failed_attempts: 0,
            ended: false,
        }),
        changed: Notify::new(),
        wake: Mutex::new(None),
    });
    let (bell, rings) = mpsc::channel(1);
    let task = tokio::spawn(supervise(
        Ended(Arc::clone(&shared)),
        Arc::clone(&shared),
        rings,
        options,
        connect,
    ));
    (MirrorHandle { shared, bell }, task)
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
        {
            let mut inner = self.shared.lock();
            if inner.ended {
                return;
            }
            f(&mut inner);
        }
        self.ring();
    }

    /// Asks the task for a turn; one ring waiting is enough.
    fn ring(&self) {
        let _ = self.bell.try_send(());
    }

    /// Writes `value` to property `id` of object `ono` through the mirror
    /// (see [`Mirror::set`]): checked against the copy, then queued for the
    /// task. Errors, nothing queued: `TaskEnded` once the task has ended
    /// (see [`MirrorHandle::is_running`]), else what [`Mirror::set`]
    /// refuses before sending, by the same checks on the copy (`NotLive`,
    /// `UnknownObject`, `NoSetter`, `Encode`, `TooLarge`, and `Busy` past
    /// `MirrorLimits::max_changes` properties, the writes queued here
    /// counted). The queue holds one value per property: a newer value
    /// replaces the one queued, keeping its place, so a fader dragged
    /// faster than the task turns is never `Busy`. A queued write the
    /// mirror then refuses (`OutputFull` when the device is not taking
    /// bytes), or one still queued when the connection is lost or the task
    /// ends, ends with `Change::WriteFailed` (carrying `Closed` with the
    /// connection's reason for a loss, `TaskEnded` when the task ends
    /// first). So no write `set` accepts vanishes: it is sent, or it ends
    /// with `WriteFailed` (never dropped from the feed; while
    /// `max_changes` failures wait to be taken, `set` is `Busy`). A write already on the
    /// connection at a loss or an end may have been applied all the same.
    pub fn set(&self, ono: u32, id: PropertyId, value: Value) -> Result<(), Error> {
        {
            let mut guard = self.shared.lock();
            let inner = &mut *guard;
            if inner.ended {
                return Err(Error::TaskEnded);
            }
            let prepared = inner.mirror.check_write(ono, id, value, &inner.writes)?;
            match inner.writes.get_mut(&(ono, id)) {
                Some(queued) => queued.1 = prepared,
                None => {
                    let order = inner.next_write;
                    inner.next_write += 1;
                    inner.writes.insert((ono, id), Queued(order, prepared));
                }
            }
        }
        self.ring();
        Ok(())
    }

    /// True until the task has ended: it ends when every handle is
    /// dropped, at a loss without `MirrorOptions::reconnect` (or when the
    /// first attempt fails), or when it panics or its runtime stops it.
    /// Once it has ended, the feed's last change is `Change::Ended`,
    /// `set` is `Err(Error::TaskEnded)`, `watch`, `unwatch` and
    /// `watch_all` do nothing, and [`MirrorHandle::changed`] resolves at
    /// once.
    pub fn is_running(&self) -> bool {
        !self.shared.lock().ended
    }

    /// Why the connection was last lost (`None` before the first loss):
    /// the connection's own reason, `Local` after [`MirrorHandle::client`]'s
    /// `close`.
    pub fn last_loss(&self) -> Option<CloseReason> {
        self.shared.lock().last_loss.clone()
    }

    /// Attempts to connect that failed since a connection last stayed
    /// `Live` for
    /// [`STABLE_LIVE_MS`](anyway_control_client::reconnect::STABLE_LIVE_MS)
    /// (0 from that moment, quiet connection or not, the waker then
    /// called): a refused or timed-out connect, or a connection lost
    /// before that, as
    /// [`Session::failed_attempts`](anyway_control_client::session::Session::failed_attempts)
    /// counts them.
    pub fn failed_attempts(&self) -> u32 {
        self.shared.lock().failed_attempts
    }

    /// Sets the function called after each batch of changes, after each
    /// failed attempt to connect and once when the task ends, outside the
    /// lock, and never when nothing changed (a graphical program asks its
    /// event loop to redraw, say), in place of any set before. It runs in
    /// the task, so it must be quick; one that panics is dropped. It may
    /// call this handle. The call at the end comes however the task ends,
    /// also after the last handle is dropped, and on the thread that drops
    /// the task (the one shutting its runtime down, say).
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
    /// do), and at once for good after the task has ended, so it never
    /// waits forever: a loop of `changed().await` then `take_changes()`
    /// must stop at `Change::Ended` (or when `is_running()` is false), or
    /// it spins; so must a loop waiting for a state, such as
    /// `while h.read(Mirror::state) != Live { h.changed().await }`, which
    /// after the end never sees `Live`. Cancellation-safe: dropping it loses nothing.
    pub async fn changed(&self) {
        loop {
            let notified = self.shared.changed.notified();
            let mut notified = pin!(notified);
            notified.as_mut().enable();
            {
                let inner = self.shared.lock();
                if inner.ended || inner.mirror.has_changes() {
                    return;
                }
            }
            notified.await;
        }
    }
}

/// Statically: a handle can go to any thread.
#[allow(dead_code)]
fn thread_safety() {
    fn send_sync_clone<T: Send + Sync + Clone>() {}
    send_sync_clone::<MirrorHandle>();
}
