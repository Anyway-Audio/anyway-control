// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The task: connecting, riding each connection with the mirror, waiting
//! between attempts.

use super::{Inner, MirrorOptions, Shared};
use crate::controller::task::{runner, Rider};
use crate::controller::wire::Wire;
use anyway_control_client::mirror::MirrorState;
use anyway_control_client::reconnect::{Backoff, Reconnect};
use anyway_control_client::{CloseReason, Connection, Error, Event};
use core::future::{poll_fn, Future};
use core::pin::{pin, Pin};
use core::task::{Context, Poll};
use core::time::Duration;
use std::io;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, Instant, Sleep};

/// Milliseconds since `start`: the schedule's clock.
fn millis_since(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A seed for the jitter when the options give none: the standard
/// library's per-process random hash keys, mixed with the clock.
fn draw_seed() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now())
}

/// The mirror on one connection.
struct MirrorRider<'a> {
    shared: &'a Shared,
    rings: &'a mut mpsc::Receiver<()>,
    started: bool,
    /// The task's schedule, told when the mirror is `Live`.
    reconnect: &'a mut Reconnect,
    /// The schedule's clock.
    start: Instant,
    /// Fires when the connection will have stayed `Live` long enough
    /// (`Reconnect::stable_at`), so that `failed_attempts` goes back to 0
    /// then, and the waiters are told, even on a quiet connection.
    stable_timer: Option<Pin<Box<Sleep>>>,
    /// When the mirror has timed work (`Mirror::next_timeout`): a turn
    /// then does it.
    mirror_due: Option<Instant>,
    mirror_timer: Option<Pin<Box<Sleep>>>,
    /// `failed_attempts` changed since the waiters were last told.
    fresh_count: bool,
    /// Every handle is gone.
    gone: bool,
}

impl MirrorRider<'_> {
    fn note(&mut self, inner: &mut Inner, conn_now: u64) {
        // `conn_now` is the connection's clock, which the mirror is given.
        self.mirror_due = inner.mirror.next_timeout().and_then(|at| {
            Instant::now().checked_add(Duration::from_millis(at - at.min(conn_now)))
        });
        let now = millis_since(self.start);
        if inner.mirror.state() == MirrorState::Live {
            self.reconnect.live(now);
        } else {
            self.reconnect.check(now);
        }
        let failed = self.reconnect.failed_attempts();
        if inner.failed_attempts != failed {
            inner.failed_attempts = failed;
            self.fresh_count = true;
        }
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
            self.note(&mut inner, now);
        }
        // A count changed with no change of the copy still wakes.
        self.shared.tell(core::mem::take(&mut self.fresh_count));
    }

    fn event(&mut self, conn: &mut Connection, event: &Event, now: u64) -> bool {
        let mut inner = self.shared.lock();
        let mine = inner.mirror.handle(conn, event, now);
        self.note(&mut inner, now);
        mine
    }

    fn poll_wake(&mut self, cx: &mut Context<'_>) -> Poll<bool> {
        match self.rings.poll_recv(cx) {
            Poll::Ready(Some(())) => return Poll::Ready(true),
            Poll::Ready(None) => {
                self.gone = true;
                return Poll::Ready(false);
            }
            Poll::Pending => {}
        }
        match self.mirror_due {
            None => self.mirror_timer = None,
            Some(due) => {
                let timer = self
                    .mirror_timer
                    .get_or_insert_with(|| Box::pin(sleep_until(due)));
                if timer.deadline() != due {
                    timer.as_mut().reset(due);
                }
                if timer.as_mut().poll(cx).is_ready() {
                    self.mirror_timer = None;
                    return Poll::Ready(true);
                }
            }
        }
        match self.reconnect.stable_at() {
            None => self.stable_timer = None,
            Some(at) => {
                let deadline = self.start + Duration::from_millis(at);
                let timer = self
                    .stable_timer
                    .get_or_insert_with(|| Box::pin(sleep_until(deadline)));
                if timer.deadline() != deadline {
                    timer.as_mut().reset(deadline);
                }
                if timer.as_mut().poll(cx).is_ready() {
                    // A turn: note() then finds the connection stable.
                    self.stable_timer = None;
                    return Poll::Ready(true);
                }
            }
        }
        Poll::Pending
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
pub(super) async fn supervise<C, F>(
    // Moved in, so it is dropped with the future even if never polled.
    _ended: Ended,
    shared: Arc<Shared>,
    mut rings: mpsc::Receiver<()>,
    options: MirrorOptions,
    connect: C,
) where
    C: Fn() -> F,
    F: Future<Output = io::Result<Wire>>,
{
    let connect_timeout = Duration::from_millis(options.connect_timeout_ms.max(1));
    let start = Instant::now();
    // PROVISIONAL (anyway_control_net::PROVISIONAL): the schedule is the
    // browser session's: waits from first_retry_ms doubling to
    // max_retry_ms, each less up to a quarter of it, starting over only
    // once a connection stayed Live for STABLE_LIVE_MS.
    let mut reconnect = Reconnect::new(Backoff::new(
        options.first_retry_ms,
        options.max_retry_ms,
        options.seed.unwrap_or_else(draw_seed),
    ));
    loop {
        let attempt = tokio::time::timeout(connect_timeout, connect());
        let Some(attempt) = unless_gone(&mut rings, attempt).await else {
            return;
        };
        let wait = match attempt {
            Ok(Ok(wire)) => {
                let (client, runner) = runner(options.limits.clone());
                shared.lock().client = Some(client);
                reconnect.opened();
                let mut rider = MirrorRider {
                    shared: &shared,
                    rings: &mut rings,
                    started: false,
                    reconnect: &mut reconnect,
                    start,
                    stable_timer: None,
                    mirror_due: None,
                    mirror_timer: None,
                    fresh_count: false,
                    gone: false,
                };
                let reason = runner.run(wire, Some(&mut rider as &mut dyn Rider)).await;
                let gone = rider.gone;
                let failed_before = reconnect.failed_attempts();
                let wait = reconnect.ended(millis_since(start));
                let failed = reconnect.failed_attempts() != failed_before && !gone;
                lost(&shared, reason, reconnect.failed_attempts(), failed);
                if gone {
                    return;
                }
                wait
            }
            // Refused, or no answer in time. PROVISIONAL
            // (anyway_control_net::PROVISIONAL): this counts as a failed attempt.
            Ok(Err(_)) | Err(_) => {
                let wait = reconnect.ended(millis_since(start));
                shared.lock().failed_attempts = reconnect.failed_attempts();
                shared.tell(true);
                wait
            }
        };
        if !options.reconnect {
            return;
        }
        let wait = tokio::time::sleep(Duration::from_millis(wait));
        if unless_gone(&mut rings, wait).await.is_none() {
            return;
        }
    }
}

/// The connection is gone, for `reason`: the copy is `Lost` (if it was
/// not already) and the writes still queued fail; `failed_attempts` as
/// the schedule now counts them, `failed` when this one counted.
fn lost(shared: &Shared, reason: CloseReason, failed_attempts: u32, failed: bool) {
    {
        let mut inner = shared.lock();
        inner.client = None;
        inner.mirror.connection_lost_with(reason.clone());
        inner.last_loss = Some(reason.clone());
        for prepared in inner.take_writes() {
            let error = Error::Closed(reason.clone());
            inner
                .mirror
                .write_refused(prepared.ono(), prepared.id(), error);
        }
        inner.failed_attempts = failed_attempts;
    }
    shared.tell(failed);
}

/// Dropped when the task ends, however it ends (returning, panicking,
/// stopped): the task has ended, the copy is `Lost`, there is no client,
/// and every write the mirror or the handles' queue still holds ends with
/// `WriteFailed` carrying `TaskEnded`. (After a loss the copy is already
/// `Lost`, its writes failed.) Then the waiters and the wake function are
/// told.
pub(super) struct Ended(pub(super) Arc<Shared>);

impl Drop for Ended {
    fn drop(&mut self) {
        {
            let mut inner = self.0.lock();
            inner.ended = true;
            inner.client = None;
            inner.watch_all = false;
            inner.wishes.clear();
            inner.mirror.connection_ended(Error::TaskEnded);
            for prepared in inner.take_writes() {
                inner
                    .mirror
                    .write_refused(prepared.ono(), prepared.id(), Error::TaskEnded);
            }
            inner.mirror.task_ended();
        }
        self.0.tell(true);
    }
}

#[cfg(test)]
mod tests {
    use super::super::start;
    use super::*;
    use anyway_control_client::mirror::Mirror;
    use std::vec::Vec;
    use tokio::net::TcpStream;
    use tokio::sync::Notify;
    use tokio::time::Instant;

    /// A TCP connection to `addr` with `TCP_NODELAY` on, as `mirror_tcp`
    /// makes it: without it each small write waits for the peer's
    /// acknowledgement (some 40 ms on Linux).
    async fn tcp(addr: std::string::String) -> io::Result<TcpStream> {
        let stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        Ok(stream)
    }

    /// The waits a schedule seeded `seed` draws, `n` of them, with no
    /// connection staying `Live` long enough between.
    fn draws(first: u64, max: u64, seed: u64, n: usize) -> Vec<u64> {
        let mut b = Backoff::new(first, max, seed);
        (0..n).map(|_| b.next_wait()).collect()
    }

    /// Each attempt ends at the connect timeout, counted as failed, and
    /// wakes; the waits between are the schedule's.
    #[tokio::test(start_paused = true)]
    async fn each_attempt_is_bounded_by_the_connect_timeout() {
        let options = MirrorOptions {
            connect_timeout_ms: 100,
            first_retry_ms: 10,
            max_retry_ms: 10,
            seed: Some(5),
            ..MirrorOptions::default()
        };
        let started = Instant::now();
        let (handle, _task) = start(core::future::pending::<io::Result<Wire>>, options);
        let woken = Arc::new(Notify::new());
        let w = Arc::clone(&woken);
        handle.set_waker(move || w.notify_one());
        let mut ends = Vec::new();
        while ends.len() < 3 {
            woken.notified().await;
            ends.push((handle.failed_attempts(), started.elapsed().as_millis()));
        }
        let w = draws(10, 10, 5, 2);
        let want = [
            (1, 100),
            (2, 200 + u128::from(w[0])),
            (3, 300 + u128::from(w[0] + w[1])),
        ];
        assert_eq!(ends, want);
        assert!(w.iter().all(|&w| (8..=10).contains(&w)), "{w:?}");
        assert_eq!(handle.read(Mirror::state), MirrorState::Connecting);
    }

    /// A device of `n` gains, served on loopback; their object numbers.
    #[cfg(feature = "device")]
    async fn gains(n: usize) -> (String, Vec<u32>, crate::device::DeviceHandle) {
        use anyway_control_device::controls::Gain;
        use anyway_control_device::{Device, DeviceInfo, Limits};
        let mut info = DeviceInfo::default();
        info.model = "Test".into();
        info.manufacturer = "Test".into();
        info.serial = "1".into();
        info.name = "Test".into();
        info.version = "1".into();
        let mut dev = Device::new(info, Limits::default());
        let root = dev.root();
        let onos = (0..n)
            .map(|i| {
                let g = Gain::new("Gain", -80.0..=12.0, 0.0);
                dev.add(root, &std::format!("G{i}"), g).unwrap().ono()
            })
            .collect();
        let (server, handle) = crate::device::Server::open_to_everyone(dev)
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap();
        let addr = std::format!("{}", server.local_addr());
        tokio::spawn(async move {
            let _ = server.run().await;
        });
        (addr, onos, handle)
    }

    /// Stopping the task with writes queued fails each of them, through
    /// the feed, with `TaskEnded`; a write after that is refused at once.
    #[cfg(feature = "device")]
    #[tokio::test]
    async fn writes_queued_when_the_task_is_stopped_fail() {
        use anyway_control_client::mirror::Change;
        use anyway_control_client::model::oca_gain::PROP_GAIN;
        use anyway_control_client::ocp1::Value;
        let (addr, onos, _dev) = gains(3).await;
        let (handle, task) = start(
            move || {
                let addr = addr.clone();
                async move { tcp(addr).await.map(Wire::stream) }
            },
            MirrorOptions::default(),
        );
        tokio::time::timeout(Duration::from_secs(30), async {
            while handle.read(Mirror::state) != MirrorState::Live {
                handle.changed().await;
                handle.take_changes();
            }
        })
        .await
        .expect("live in time");
        assert!(handle.is_running());
        handle.take_changes();
        // No await between the sets and the abort: on this one-thread
        // runtime the task cannot take them, so they fail from the handles'
        // queue (on a multi-thread runtime a worker could hand them to the
        // mirror first, and they would fail from its slots instead).
        for &ono in &onos {
            assert_eq!(handle.set(ono, PROP_GAIN, Value::F32(-3.0)), Ok(()));
        }
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!handle.is_running());
        let failed: Vec<_> = handle
            .take_changes()
            .into_iter()
            .filter_map(|c| match c {
                Change::WriteFailed { ono, id, error } => Some((ono, id, error)),
                _ => None,
            })
            .collect();
        let want: Vec<_> = onos
            .iter()
            .map(|&ono| (ono, PROP_GAIN, Error::TaskEnded))
            .collect();
        assert_eq!(failed, want);
        assert_eq!(handle.read(Mirror::state), MirrorState::Lost);
        assert!(handle.client().is_none());
        let late = handle.set(onos[0], PROP_GAIN, Value::F32(-4.0));
        assert_eq!(late, Err(Error::TaskEnded));
        assert!(handle.take_changes().is_empty());
    }

    /// A task stopped before it ever ran has ended too.
    #[tokio::test]
    async fn a_task_stopped_before_its_first_poll_has_ended() {
        let (handle, task) = start(
            core::future::pending::<io::Result<Wire>>,
            MirrorOptions::default(),
        );
        // No await before the abort: the task has not been polled.
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(!handle.is_running());
        assert_eq!(
            handle.take_changes(),
            [anyway_control_client::mirror::Change::Ended]
        );
    }

    /// A reader waiting in `changed()` when the task ends wakes and takes
    /// `Change::Ended`; after that `changed()` resolves at once.
    #[tokio::test]
    async fn a_reader_waiting_in_changed_sees_the_end() {
        use anyway_control_client::mirror::Change;
        let options = MirrorOptions {
            reconnect: false,
            ..MirrorOptions::default()
        };
        let (handle, _task) = start(
            || async { Err::<Wire, _>(io::Error::other("refused")) },
            options,
        );
        let mut seen = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !seen.contains(&Change::Ended) {
                handle.changed().await;
                seen.extend(handle.take_changes());
            }
        })
        .await
        .expect("the end is seen");
        assert_eq!(seen, [Change::Ended]);
        assert!(!handle.is_running());
        tokio::time::timeout(Duration::from_secs(5), handle.changed())
            .await
            .expect("changed() resolves at once once the task has ended");
        assert!(handle.take_changes().is_empty());
    }

    /// Dropping the runtime under a live mirror with writes queued fails
    /// each write, then gives `Ended`.
    #[cfg(feature = "device")]
    #[test]
    fn writes_queued_when_the_runtime_stops_fail() {
        use anyway_control_client::mirror::Change;
        use anyway_control_client::model::oca_gain::PROP_GAIN;
        use anyway_control_client::ocp1::Value;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (handle, onos) = rt.block_on(async {
            let (addr, onos, dev) = gains(2).await;
            core::mem::forget(dev);
            let (handle, _task) = start(
                move || {
                    let addr = addr.clone();
                    async move { tcp(addr).await.map(Wire::stream) }
                },
                MirrorOptions::default(),
            );
            tokio::time::timeout(Duration::from_secs(30), async {
                while handle.read(Mirror::state) != MirrorState::Live {
                    handle.changed().await;
                    handle.take_changes();
                }
            })
            .await
            .expect("live in time");
            handle.take_changes();
            for &ono in &onos {
                assert_eq!(handle.set(ono, PROP_GAIN, Value::F32(-3.0)), Ok(()));
            }
            (handle, onos)
        });
        drop(rt);
        assert!(!handle.is_running());
        let mut want: Vec<Change> = onos
            .iter()
            .map(|&ono| Change::WriteFailed {
                ono,
                id: PROP_GAIN,
                error: Error::TaskEnded,
            })
            .collect();
        want.insert(0, Change::State(MirrorState::Lost));
        want.push(Change::Ended);
        assert_eq!(handle.take_changes(), want);
    }

    /// A task that panics has ended: a write is refused at once.
    #[tokio::test]
    async fn a_task_that_panics_has_ended() {
        use anyway_control_client::model::oca_gain::PROP_GAIN;
        use anyway_control_client::ocp1::Value;
        let (handle, task) = start(
            || -> core::future::Ready<io::Result<Wire>> {
                // Without the panic message (resume_unwind skips the hook).
                std::panic::resume_unwind(std::boxed::Box::new("connect"))
            },
            MirrorOptions::default(),
        );
        assert!(task.await.unwrap_err().is_panic());
        assert!(!handle.is_running());
        assert_eq!(
            handle.set(1, PROP_GAIN, Value::F32(0.0)),
            Err(Error::TaskEnded)
        );
    }

    /// Attempts made through [`start`]: each one's time is recorded and
    /// `attempted` notified; attempt number `handed` (from 1) is handed the
    /// stream put in `ready` beforehand, every other one fails at once. No attempt waits on a
    /// socket, so under paused time the gaps between them are the task's
    /// own waits exactly.
    #[allow(clippy::type_complexity)]
    fn recorder(
        handed: usize,
    ) -> (
        Arc<std::sync::Mutex<Vec<Instant>>>,
        Arc<std::sync::Mutex<Option<Wire>>>,
        Arc<Notify>,
        impl Fn() -> core::future::Ready<io::Result<Wire>> + Send + 'static,
    ) {
        let times = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ready = Arc::new(std::sync::Mutex::new(None::<Wire>));
        let attempted = Arc::new(Notify::new());
        let (t, r, a) = (
            Arc::clone(&times),
            Arc::clone(&ready),
            Arc::clone(&attempted),
        );
        let connect = move || {
            let mut times = t.lock().unwrap();
            times.push(Instant::now());
            let stream = if times.len() == handed {
                r.lock().unwrap().take()
            } else {
                None
            };
            a.notify_one();
            core::future::ready(
                stream.ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionRefused)),
            )
        };
        (times, ready, attempted, connect)
    }

    /// Gaps between successive times.
    fn gaps(times: &[Instant]) -> Vec<u128> {
        times
            .windows(2)
            .map(|w| (w[1] - w[0]).as_millis())
            .collect()
    }

    /// Failed attempts are spaced by the schedule's waits exactly: the
    /// delay doubling from the first to the cap, each wait less up to a
    /// quarter of it. (tests/tcp_mirror.rs checks the same over real
    /// sockets, where only bounds can be exact.)
    #[tokio::test(start_paused = true)]
    async fn retry_delay_doubles_to_the_cap() {
        let (times, _ready, attempted, connect) = recorder(0);
        let options = MirrorOptions {
            first_retry_ms: 100,
            max_retry_ms: 1000,
            seed: Some(9),
            ..MirrorOptions::default()
        };
        let (_handle, _task) = start(connect, options);
        while times.lock().unwrap().len() < 8 {
            attempted.notified().await;
        }
        let times = times.lock().unwrap().clone();
        let want: Vec<u128> = draws(100, 1000, 9, 7).into_iter().map(u128::from).collect();
        assert_eq!(gaps(&times), want);
        for (gap, delay) in want.iter().zip([100, 200, 400, 800, 1000, 1000, 1000]) {
            assert!(
                *gap <= delay && *gap >= delay - delay / 4,
                "{gap} of {delay}"
            );
        }
    }

    /// Mirrors of one device whose attempts all fail at the same moments,
    /// seeded apart (as `seed: None` draws them): their attempts spread
    /// out instead of coming back together.
    #[tokio::test(start_paused = true)]
    async fn mirrors_of_a_failing_device_do_not_retry_in_lockstep() {
        const MIRRORS: usize = 8;
        let mut all = Vec::new();
        for i in 0..MIRRORS {
            let (times, _ready, attempted, connect) = recorder(0);
            let options = MirrorOptions {
                first_retry_ms: 1000,
                max_retry_ms: 30_000,
                seed: Some(0x5EED_0000 + i as u64),
                ..MirrorOptions::default()
            };
            let (handle, task) = start(connect, options);
            all.push((times, attempted, handle, task));
        }
        for (times, attempted, _, _) in &all {
            while times.lock().unwrap().len() < 5 {
                attempted.notified().await;
            }
        }
        // The fifth attempt of each: after four waits drawn from 1, 2, 4
        // and 8 s.
        let mut fifth: Vec<Instant> = all
            .iter()
            .map(|(times, ..)| times.lock().unwrap()[4])
            .collect();
        fifth.sort_unstable();
        fifth.dedup();
        assert!(fifth.len() >= MIRRORS / 2, "{fifth:?}");
    }

    /// A device of no objects and the controller's end of a connection to
    /// it, stopped by aborting the task returned.
    ///
    /// Over an in-memory pipe, not TCP: a paused clock jumps to the next
    /// timer whenever the runtime waits on a socket, so a loopback that
    /// delivers late would let it pass `STABLE_LIVE_MS`. A pipe is never
    /// waited on with something in it.
    #[cfg(feature = "device")]
    async fn empty_device() -> (Wire, tokio::task::JoinHandle<()>) {
        let info = anyway_control_device::DeviceInfo::default();
        let dev =
            anyway_control_device::Device::new(info, anyway_control_device::Limits::default());
        let (server, dev) = crate::device::Server::open_to_everyone(dev)
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap();
        let server = tokio::spawn(async move {
            let _ = server.run().await;
        });
        let (ours, theirs) = tokio::io::duplex(64 << 10);
        assert!(dev.accept_stream(theirs).await, "the server runs");
        core::mem::forget(dev);
        (Wire::stream(ours), server)
    }

    /// Three attempts fail, the fourth reaches `Live`, stays `Live` for
    /// `live_for`, and the device then goes away: the wait from that loss
    /// to the next attempt, and the failed attempts counted at the loss.
    #[cfg(feature = "device")]
    async fn wait_after_a_loss(live_for: Duration, seed: u64) -> (Vec<u128>, u128, u32) {
        use anyway_control_client::mirror::Change;
        let (times, ready, attempted, connect) = recorder(4);
        let (stream, server) = empty_device().await;
        // Limits is non_exhaustive outside its crate: set field by field.
        let mut limits = anyway_control_client::Limits::default();
        limits.keep_alive_ms = 0;
        limits.command_timeout_ms = u64::MAX;
        let options = MirrorOptions {
            limits,
            first_retry_ms: 100,
            max_retry_ms: 10_000,
            seed: Some(seed),
            ..MirrorOptions::default()
        };
        // Made before the task starts, so that no attempt waits on it.
        *ready.lock().unwrap() = Some(stream);
        let (handle, _task) = start(connect, options);
        // Changes left untaken keep `changed` ready: take them each time.
        while handle.read(Mirror::state) != MirrorState::Live {
            handle.take_changes();
            handle.changed().await;
        }
        handle.take_changes();
        tokio::time::sleep(live_for).await;
        server.abort();
        let _ = server.await;
        // The task tells of the loss before it begins its wait.
        let lost = loop {
            if handle
                .take_changes()
                .contains(&Change::State(MirrorState::Lost))
            {
                break Instant::now();
            }
            handle.changed().await;
        };
        let failed = handle.failed_attempts();
        while times.lock().unwrap().len() < 5 {
            attempted.notified().await;
        }
        let times = times.lock().unwrap().clone();
        (gaps(&times[..4]), (times[4] - lost).as_millis(), failed)
    }

    /// Once a connection stayed `Live` for `STABLE_LIVE_MS`, the wait
    /// after its loss is drawn from the first delay again, and the failed
    /// attempts are 0.
    #[cfg(feature = "device")]
    #[tokio::test(start_paused = true)]
    async fn retry_delay_resets_after_staying_live() {
        use anyway_control_client::reconnect::STABLE_LIVE_MS;
        let (before, after, failed) =
            wait_after_a_loss(Duration::from_millis(STABLE_LIVE_MS), 11).await;
        let mut b = Backoff::new(100, 10_000, 11);
        let want: Vec<u128> = (0..3).map(|_| u128::from(b.next_wait())).collect();
        assert_eq!(before, want);
        b.reset();
        assert_eq!(after, u128::from(b.next_wait()));
        assert!((75..=100).contains(&after), "{after}");
        assert_eq!(failed, 0);
    }

    /// D1 of the one-base audit: a device that reaches `Live` and drops
    /// soon after is backed off. The wait after the loss keeps doubling
    /// (800 ms here, not the first 100 ms again), and the loss is a failed
    /// attempt, as the browser's session counts it.
    #[cfg(feature = "device")]
    #[tokio::test(start_paused = true)]
    async fn a_device_that_drops_soon_after_live_is_backed_off() {
        let (before, after, failed) = wait_after_a_loss(Duration::from_millis(500), 12).await;
        let want: Vec<u128> = draws(100, 10_000, 12, 4)
            .into_iter()
            .map(u128::from)
            .collect();
        assert_eq!(before, want[..3]);
        assert_eq!(after, want[3]);
        assert!((600..=800).contains(&after), "{after}");
        assert_eq!(failed, 4);
    }

    /// Without a seed, each task draws its own: two draws differ, and the
    /// waits keep their bounds.
    #[tokio::test(start_paused = true)]
    async fn without_a_seed_the_waits_are_still_jittered_within_bounds() {
        assert_ne!(draw_seed(), draw_seed());
        let (times, _ready, attempted, connect) = recorder(0);
        let options = MirrorOptions {
            first_retry_ms: 1000,
            max_retry_ms: 8000,
            seed: None,
            ..MirrorOptions::default()
        };
        let (_handle, _task) = start(connect, options);
        while times.lock().unwrap().len() < 6 {
            attempted.notified().await;
        }
        let times = times.lock().unwrap().clone();
        for (gap, delay) in gaps(&times).into_iter().zip([1000, 2000, 4000, 8000, 8000]) {
            assert!(gap <= delay && gap >= delay - delay / 4, "{gap} of {delay}");
        }
    }

    /// On a quiet connection (no keep-alives, nothing changing), the
    /// failed attempts still go back to 0 when it has stayed `Live` for
    /// `STABLE_LIVE_MS`, and the waker is told.
    #[cfg(feature = "device")]
    #[tokio::test(start_paused = true)]
    async fn failed_attempts_clear_on_time_on_a_quiet_connection() {
        use anyway_control_client::reconnect::STABLE_LIVE_MS;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (times, ready, _attempted, connect) = recorder(2);
        let (stream, _server) = empty_device().await;
        let mut limits = anyway_control_client::Limits::default();
        limits.keep_alive_ms = 0;
        limits.command_timeout_ms = u64::MAX;
        let options = MirrorOptions {
            limits,
            first_retry_ms: 100,
            seed: Some(3),
            ..MirrorOptions::default()
        };
        *ready.lock().unwrap() = Some(stream);
        let (handle, _task) = start(connect, options);
        while handle.read(Mirror::state) != MirrorState::Live {
            handle.take_changes();
            handle.changed().await;
        }
        handle.take_changes();
        assert_eq!(handle.failed_attempts(), 1);
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = Arc::clone(&wakes);
        handle.set_waker(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        tokio::time::sleep(Duration::from_millis(STABLE_LIVE_MS - 50)).await;
        assert_eq!(handle.failed_attempts(), 1);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(handle.failed_attempts(), 0);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert_eq!(times.lock().unwrap().len(), 2, "no other attempt");
    }
}
