// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(feature = "controller", feature = "device"))]

//! The live mirror over any transport, through its connect closure: one
//! call per attempt (each may give another address), a one-byte pipe, and
//! closures that fail, never finish, or give a stream that dies before
//! `Live`. Real time throughout.

use anyway_control_client::mirror::{Change, Mirror, MirrorState, ValueState};
use anyway_control_client::model::oca_gain::PROP_GAIN;
use anyway_control_client::ocp1::{encode_pdu, KeepAlive, Pdu, Value};
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo, Handle};
use anyway_control_net::controller::{mirror, mirror_tcp, MirrorHandle, MirrorOptions};
use anyway_control_net::device::{DeviceHandle, Server};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(30);

async fn soon<T>(what: &str, fut: impl Future<Output = T>) -> T {
    timeout(PATIENCE, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: no outcome in time"))
}

/// A device whose root block holds one gain "Gain" at `db`, served on a
/// TCP port of 127.0.0.1 chosen by the system, by a task of its own
/// (aborting it stops the server and closes its connections).
async fn serve(db: f32) -> (SocketAddr, DeviceHandle, Handle<Gain>, JoinHandle<()>) {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, db))
        .unwrap();
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .tcp(any)
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    let task = tokio::spawn(async move {
        let _ = server.run().await;
    });
    (addr, handle, gain, task)
}

/// Options for a test that reconnects: short waits between attempts.
fn quick() -> MirrorOptions {
    let mut options = MirrorOptions::default();
    options.first_retry_ms = 50;
    options.max_retry_ms = 200;
    options
}

fn gain_state(m: &Mirror, ono: u32) -> Option<ValueState> {
    Some(m.object(ono)?.property(PROP_GAIN)?.state.clone())
}

/// Waits until `f` holds of the mirror, taking the changes after each
/// batch; returns them.
async fn until(handle: &MirrorHandle, what: &str, f: impl Fn(&Mirror) -> bool) -> Vec<Change> {
    soon(what, async {
        let mut seen = Vec::new();
        loop {
            seen.extend(handle.take_changes());
            if handle.read(&f) {
                return seen;
            }
            handle.changed().await;
        }
    })
    .await
}

/// A closure handing out, on each call, our end of a fresh
/// `tokio::io::duplex(size)` whose other end the server is given.
fn piped(
    device: &DeviceHandle,
    size: usize,
) -> impl Fn() -> std::pin::Pin<Box<dyn Future<Output = io::Result<DuplexStream>> + Send>> + Send + 'static
{
    let device = device.clone();
    move || {
        let device = device.clone();
        Box::pin(async move {
            let (ours, theirs) = tokio::io::duplex(size);
            if device.accept_stream(theirs).await {
                Ok(ours)
            } else {
                Err(io::Error::other("the server has stopped"))
            }
        })
    }
}

#[tokio::test]
async fn the_closure_is_called_once_per_attempt_and_may_change_address() {
    let (a, _dev_a, gain, server_a) = serve(0.0).await;
    let (b, _dev_b, _, _server_b) = serve(-3.0).await;
    let ono = gain.ono();
    let target = Arc::new(Mutex::new(a));
    let calls = Arc::new(AtomicUsize::new(0));
    let refused = Arc::new(AtomicUsize::new(0));
    let connect = {
        let (target, calls, refused) = (target.clone(), calls.clone(), refused.clone());
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            let addr = *target.lock().unwrap();
            let refused = refused.clone();
            async move {
                let stream = TcpStream::connect(addr).await;
                if stream.is_err() {
                    refused.fetch_add(1, Ordering::SeqCst);
                }
                stream
            }
        }
    };
    let handle = mirror(connect, quick());
    handle.watch(ono);
    until(&handle, "live on A", |m| m.state() == MirrorState::Live).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        handle.read(|m| gain_state(m, ono)),
        Some(ValueState::Current(Value::F32(0.0)))
    );

    *target.lock().unwrap() = b;
    server_a.abort();
    let seen = until(&handle, "live on B", |m| {
        m.state() == MirrorState::Live
            && gain_state(m, ono) == Some(ValueState::Current(Value::F32(-3.0)))
    })
    .await;
    assert!(seen.contains(&Change::State(MirrorState::Lost)), "{seen:?}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2 + refused.load(Ordering::SeqCst)
    );
    // Live on A for less than STABLE_LIVE_MS: its loss is a failed attempt
    // too, as each refused one is, until B has stayed Live for 10 s.
    assert_eq!(
        handle.failed_attempts() as usize,
        1 + refused.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn a_mirror_over_a_one_byte_pipe() {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let ono = gain.ono();
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (server, dev) = Server::open_to_everyone(device)
        .tcp(any)
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());

    let mut options = MirrorOptions::default();
    options.mirror.read_labels = false;
    // Each watches before its task first runs, so that both are Live with
    // the same work done.
    let piped_mirror = mirror(piped(&dev, 1), options.clone());
    piped_mirror.watch(ono);
    let over_tcp = mirror_tcp(addr.to_string(), options);
    over_tcp.watch(ono);
    for h in [&piped_mirror, &over_tcp] {
        until(h, "live", |m| m.state() == MirrorState::Live).await;
    }
    let objects = |h: &MirrorHandle| {
        h.read(|m| {
            m.objects()
                .map(|e| {
                    let values: Vec<_> = e
                        .properties
                        .iter()
                        .map(|p| format!("{:?} {:?}", p.info.id, p.state))
                        .collect();
                    format!(
                        "{} {:?} {:?} {:?} {:?} {} {} {} {values:?}",
                        e.ono,
                        e.class_id,
                        e.role,
                        e.owner,
                        e.members,
                        e.members_read,
                        e.watched,
                        e.followed
                    )
                })
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(objects(&piped_mirror), objects(&over_tcp));

    // A change made on the device arrives as a property change.
    let set = dev
        .with(move |d| d.with(gain, |g, cx| g.set(cx, -7.0)))
        .await;
    assert_eq!(set, Some(Ok(())));
    let seen = until(&piped_mirror, "-7 in the copy", |m| {
        gain_state(m, ono) == Some(ValueState::Current(Value::F32(-7.0)))
    })
    .await;
    assert!(
        seen.contains(&Change::Property { ono, id: PROP_GAIN }),
        "{seen:?}"
    );

    // A write through the handle reaches the device.
    assert_eq!(piped_mirror.set(ono, PROP_GAIN, Value::F32(-5.0)), Ok(()));
    soon("-5 on the device", async {
        loop {
            let now = dev.with(move |d| d.with(gain, |g, _| g.get())).await;
            if now == Some(-5.0) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_closure_that_fails_is_a_failed_attempt() {
    let mut options = quick();
    options.reconnect = false;
    let handle = mirror(
        || async { Err::<DuplexStream, _>(io::Error::from(io::ErrorKind::NotFound)) },
        options,
    );
    let seen = soon("the end", async {
        let mut seen = Vec::new();
        while !seen.contains(&Change::Ended) {
            handle.changed().await;
            seen.extend(handle.take_changes());
        }
        seen
    })
    .await;
    assert_eq!(seen, [Change::Ended]);
    assert_eq!(handle.failed_attempts(), 1);
    assert!(!handle.is_running());
}

#[tokio::test]
async fn a_closure_that_never_finishes_is_cut_at_connect_timeout() {
    let mut options = quick();
    options.connect_timeout_ms = 100;
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let handle = mirror(
        move || {
            c.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<io::Result<DuplexStream>>()
        },
        options,
    );
    timeout(Duration::from_secs(5), async {
        while handle.failed_attempts() < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("three attempts cut within 5 s");
    assert!(calls.load(Ordering::SeqCst) >= 3);
    assert_eq!(handle.read(Mirror::state), MirrorState::Connecting);
    assert!(handle.is_running());
}

#[tokio::test]
async fn a_stream_that_dies_before_live_is_a_failed_attempt_then_the_next_one_works() {
    let (_addr, dev, gain, _server) = serve(0.0).await;
    let ono = gain.ono();
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let real = piped(&dev, 4096);
    let connect = move || {
        if c.fetch_add(1, Ordering::SeqCst) == 0 {
            Box::pin(async {
                let (ours, theirs) = tokio::io::duplex(4096);
                drop(theirs);
                Ok(ours)
            })
        } else {
            real()
        }
    };
    let handle = mirror(connect, quick());
    handle.watch(ono);
    let mut most = 0;
    soon("live after a failed attempt", async {
        loop {
            handle.take_changes();
            most = most.max(handle.failed_attempts());
            if handle.read(Mirror::state) == MirrorState::Live {
                return;
            }
            handle.changed().await;
        }
    })
    .await;
    assert_eq!(most, 1);
    // Back to 0 only once the connection has stayed Live for
    // STABLE_LIVE_MS.
    assert_eq!(handle.failed_attempts(), 1);
    assert!(calls.load(Ordering::SeqCst) >= 2);
}

/// Runs `body` on a current-thread runtime in a thread of its own and
/// fails unless it ends within [`PATIENCE`] of real time: a task that
/// never yields stops that runtime's timers too, so the bound cannot be
/// one of tokio's.
fn within_real_time<F>(body: impl FnOnce() -> F + Send + 'static)
where
    F: Future<Output = ()>,
{
    let (done, finished) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(body());
        let _ = done.send(());
    });
    match finished.recv_timeout(PATIENCE) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("not done within 30 s of real time: the runtime was starved")
        }
        // The body panicked: pass its message on.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => match thread.join() {
            Err(payload) => std::panic::resume_unwind(payload),
            Ok(()) => panic!("the body ended without finishing"),
        },
    }
}

/// A reader that is always ready and never ends: `pattern` over and over,
/// with no tokio resource behind it (so no work budget is taken).
struct Endless {
    pattern: Vec<u8>,
    at: usize,
}

impl AsyncRead for Endless {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        while buf.remaining() > 0 {
            let at = self.at;
            let n = buf.remaining().min(self.pattern.len() - at);
            buf.put_slice(&self.pattern[at..at + n]);
            self.at = (at + n) % self.pattern.len();
        }
        Poll::Ready(Ok(()))
    }
}

/// A mirror on a stream that is always ready (endless valid keep-alives,
/// a writer that takes everything) does not starve the runtime: a mirror
/// beside it, on the same runtime, still reaches `Live`.
#[test]
fn a_mirror_on_an_always_ready_stream_does_not_starve_the_runtime() {
    within_real_time(|| async {
        let mut keep_alive = Vec::new();
        encode_pdu(&Pdu::KeepAlive(KeepAlive::Seconds(5)), &mut keep_alive).unwrap();
        let busy = mirror(
            move || {
                let endless = Endless {
                    pattern: keep_alive.clone(),
                    at: 0,
                };
                async move { Ok(tokio::io::join(endless, tokio::io::sink())) }
            },
            MirrorOptions::default(),
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        let (_addr, dev, gain, _server) = serve(0.0).await;
        let beside = mirror(piped(&dev, 4096), MirrorOptions::default());
        beside.watch(gain.ono());
        until(&beside, "live beside", |m| m.state() == MirrorState::Live).await;
        assert!(busy.is_running());
        drop(busy);
    });
}

/// A stream at its end (a read gives 0 bytes, so the connection is lost
/// at once, the stream not failed) that takes every write and whose
/// `poll_shutdown` never ends.
struct NeverShutsDown;

impl AsyncRead for NeverShutsDown {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for NeverShutsDown {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Pending
    }
}

/// A stream whose shutdown never ends does not hold the next attempt: the
/// mirror is `Live` on the next stream well before the 5 s the shutdown
/// is given.
#[tokio::test]
async fn a_shutdown_that_never_ends_does_not_hold_the_reconnect() {
    let (_addr, dev, gain, _server) = serve(0.0).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let real = piped(&dev, 4096);
    let connect = move || {
        if c.fetch_add(1, Ordering::SeqCst) == 0 {
            let stuck: Box<dyn Future<Output = io::Result<Piped>> + Send + Unpin> =
                Box::new(Box::pin(async { Ok(Piped::Stuck(NeverShutsDown)) }));
            stuck
        } else {
            let next = real();
            Box::new(Box::pin(async move { next.await.map(Piped::Plain) }))
        }
    };
    let started = tokio::time::Instant::now();
    let handle = mirror(connect, quick());
    handle.watch(gain.ono());
    timeout(Duration::from_secs(2), async {
        while handle.read(Mirror::state) != MirrorState::Live {
            handle.take_changes();
            handle.changed().await;
        }
    })
    .await
    .expect("live within 2 s, the stuck shutdown still pending");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(calls.load(Ordering::SeqCst) >= 2);
}

/// One stream type for the closure: the stuck one or a plain pipe.
enum Piped {
    Stuck(NeverShutsDown),
    Plain(DuplexStream),
}

impl AsyncRead for Piped {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Piped::Stuck(s) => Pin::new(s).poll_read(cx, buf),
            Piped::Plain(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Piped {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Piped::Stuck(s) => Pin::new(s).poll_write(cx, buf),
            Piped::Plain(s) => Pin::new(s).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Piped::Stuck(s) => Pin::new(s).poll_flush(cx),
            Piped::Plain(s) => Pin::new(s).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Piped::Stuck(s) => Pin::new(s).poll_shutdown(cx),
            Piped::Plain(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}
