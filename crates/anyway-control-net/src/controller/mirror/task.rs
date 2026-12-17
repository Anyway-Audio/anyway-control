// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The task: connecting, riding each connection with the mirror, waiting
//! between attempts.

use super::{Inner, MirrorOptions, Shared};
use crate::controller::task::{runner, Rider};
use crate::controller::wire::Wire;
use anyway_control_client::mirror::MirrorState;
use anyway_control_client::{CloseReason, Connection, Error, Event};
use core::future::{poll_fn, Future};
use core::pin::pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::io;
use std::sync::Arc;
use tokio::sync::mpsc;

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
    fn note(&mut self, inner: &mut Inner) {
        if inner.mirror.state() == MirrorState::Live {
            self.reached_live = true;
            inner.failed_attempts = 0;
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
            self.note(&mut inner);
        }
        self.shared.tell(false);
    }

    fn event(&mut self, conn: &mut Connection, event: &Event, now: u64) -> bool {
        let mut inner = self.shared.lock();
        let mine = inner.mirror.handle(conn, event, now);
        self.note(&mut inner);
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
    let first = options.first_retry_ms.max(1);
    let connect_timeout = Duration::from_millis(options.connect_timeout_ms.max(1));
    let mut delay = first;
    loop {
        let attempt = tokio::time::timeout(connect_timeout, connect());
        let Some(attempt) = unless_gone(&mut rings, attempt).await else {
            return;
        };
        match attempt {
            Ok(Ok(wire)) => {
                let (client, runner) = runner(options.limits.clone());
                shared.lock().client = Some(client);
                let mut rider = MirrorRider {
                    shared: &shared,
                    rings: &mut rings,
                    started: false,
                    reached_live: false,
                    gone: false,
                };
                let reason = runner.run(wire, Some(&mut rider as &mut dyn Rider)).await;
                let (reached_live, gone) = (rider.reached_live, rider.gone);
                lost(&shared, reason, !reached_live && !gone);
                if gone {
                    return;
                }
                if reached_live {
                    delay = first;
                }
            }
            // Refused, or no answer in time. PROVISIONAL
            // (anyway_control_net::PROVISIONAL): this counts as a failed attempt.
            Ok(Err(_)) | Err(_) => {
                {
                    let mut inner = shared.lock();
                    inner.failed_attempts = inner.failed_attempts.saturating_add(1);
                }
                shared.tell(true);
            }
        }
        if !options.reconnect {
            return;
        }
        // PROVISIONAL (anyway_control_net::PROVISIONAL): the retry delay starts at
        // first_retry_ms, doubles to max_retry_ms and starts over after a
        // sync that reached Live.
        let wait = tokio::time::sleep(Duration::from_millis(delay));
        if unless_gone(&mut rings, wait).await.is_none() {
            return;
        }
        delay = delay.saturating_mul(2).min(options.max_retry_ms.max(first));
    }
}

/// The connection is gone, for `reason`: the copy is `Lost` (if it was
/// not already) and the writes still queued fail; `failed` when it never
/// reached `Live`.
fn lost(shared: &Shared, reason: CloseReason, failed: bool) {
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
        if failed {
            inner.failed_attempts = inner.failed_attempts.saturating_add(1);
        }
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

    /// Each attempt ends at the connect timeout, counted as failed, and
    /// wakes; the waits between are the retry delays.
    #[tokio::test(start_paused = true)]
    async fn each_attempt_is_bounded_by_the_connect_timeout() {
        let options = MirrorOptions {
            connect_timeout_ms: 100,
            first_retry_ms: 10,
            max_retry_ms: 10,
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
        assert_eq!(ends, [(1, 100), (2, 210), (3, 320)]);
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
        let (server, handle) = crate::device::serve_tcp(dev, "127.0.0.1:0").await.unwrap();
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
        Arc<std::sync::Mutex<Option<TcpStream>>>,
        Arc<Notify>,
        impl Fn() -> core::future::Ready<io::Result<Wire>> + Send + 'static,
    ) {
        let times = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ready = Arc::new(std::sync::Mutex::new(None::<TcpStream>));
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
                stream
                    .map(Wire::stream)
                    .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionRefused)),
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

    /// Failed attempts are spaced by the retry delay, doubling from the
    /// first to the cap, exactly. (tests/tcp_mirror.rs checks the same
    /// over real sockets, where only lower bounds can be exact.)
    #[tokio::test(start_paused = true)]
    async fn retry_delay_doubles_to_the_cap() {
        let (times, _ready, attempted, connect) = recorder(0);
        let options = MirrorOptions {
            first_retry_ms: 100,
            max_retry_ms: 1000,
            ..MirrorOptions::default()
        };
        let (_handle, _task) = start(connect, options);
        while times.lock().unwrap().len() < 8 {
            attempted.notified().await;
        }
        let times = times.lock().unwrap().clone();
        assert_eq!(gaps(&times), [100, 200, 400, 800, 1000, 1000, 1000]);
    }

    /// Once a connection reached `Live`, the delay after its loss is the
    /// first one again, not the doubled one.
    #[cfg(feature = "device")]
    #[tokio::test(start_paused = true)]
    async fn retry_delay_resets_once_live() {
        use anyway_control_client::mirror::Change;
        let (times, ready, attempted, connect) = recorder(4);
        // A device, its server stopped by aborting the task.
        let info = anyway_control_device::DeviceInfo::default();
        let dev =
            anyway_control_device::Device::new(info, anyway_control_device::Limits::default());
        let (server, _dev) = crate::device::serve_tcp(dev, "127.0.0.1:0").await.unwrap();
        let addr = server.local_addr();
        let server = tokio::spawn(async move {
            let _ = server.run().await;
        });
        // Limits is non_exhaustive outside its crate: set field by field.
        let mut limits = anyway_control_client::Limits::default();
        limits.keep_alive_ms = 0;
        limits.command_timeout_ms = u64::MAX;
        let options = MirrorOptions {
            limits,
            first_retry_ms: 100,
            max_retry_ms: 10_000,
            ..MirrorOptions::default()
        };
        // Made before the task starts, so that no attempt waits on it.
        *ready.lock().unwrap() = Some(tcp(addr.to_string()).await.unwrap());
        // Three failed attempts: the delay goes 100, 200, then 400 before
        // the fourth, which is handed the connection.
        let (handle, _task) = start(connect, options);
        // Changes left untaken keep `changed` ready: take them each time.
        while handle.read(Mirror::state) != MirrorState::Live {
            handle.take_changes();
            handle.changed().await;
        }
        handle.take_changes();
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
        while times.lock().unwrap().len() < 5 {
            attempted.notified().await;
        }
        let times = times.lock().unwrap().clone();
        assert_eq!(gaps(&times[..4]), [100, 200, 400]);
        assert_eq!((times[4] - lost).as_millis(), 100);
    }
}
