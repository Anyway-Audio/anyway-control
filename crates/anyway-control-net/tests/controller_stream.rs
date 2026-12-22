// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(feature = "controller", feature = "device"))]

//! The controller client over any byte stream, against the device server
//! of `anyway_control_net::device`. Real time throughout.

use anyway_control_client::generated::events::{oca_counter_notifier, oca_gain};
use anyway_control_client::generated::{OcaCounterNotifierProxy, OcaGainProxy};
use anyway_control_client::model::{OcaCounterUpdate, OcaCounterUpdateEventData};
use anyway_control_client::ocp1::{encode_pdu, KeepAlive, Pdu};
use anyway_control_client::{CloseReason, Error, Limits};
use anyway_control_device::controls::Gain;
use anyway_control_device::testing::Echo;
use anyway_control_device::{Device, DeviceInfo, Handle};
use anyway_control_net::controller::{connect_stream, Client};
use anyway_control_net::device::{DeviceHandle, Server};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::time::timeout;

/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);

/// `fut`'s output, or a panic naming `what` when it takes too long.
async fn soon<T>(what: &str, fut: impl Future<Output = T>) -> T {
    timeout(PATIENCE, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: no outcome in time"))
}

/// A device whose root block holds one gain, -80 to +12 dB, at 0 dB,
/// served by a running server with no listener.
async fn amp() -> (DeviceHandle, Handle<Gain>) {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .streams_only()
        .start()
        .await
        .unwrap();
    tokio::spawn(server.run());
    (handle, gain)
}

/// A client connected to the server behind `handle` over a duplex pipe
/// of `size` bytes.
async fn over_pipe(handle: &DeviceHandle, size: usize) -> Client {
    let (a, b) = tokio::io::duplex(size);
    assert!(handle.accept_stream(a).await);
    connect_stream(b, Limits::default())
}

/// A stream that moves one byte at a time (short reads, short writes,
/// `Pending` between) carries calls and notifications both ways.
#[tokio::test]
async fn both_adapters_talk_through_a_one_byte_pipe() {
    let (handle, gain) = amp().await;
    let client = over_pipe(&handle, 1).await;
    let proxy: OcaGainProxy<Client> = client.object(gain.ono());
    assert_eq!(soon("get", proxy.get_gain()).await.unwrap().0, 0.0);
    soon("set", proxy.set_gain(-6.0)).await.unwrap();
    assert_eq!(soon("get", proxy.get_gain()).await.unwrap().0, -6.0);

    let mut watch = soon(
        "watch",
        client.watch_property(gain.ono(), oca_gain::gain_changed),
    )
    .await
    .unwrap();
    let value = |i: usize| -70.0 + i as f32 * 0.5;
    let sets = handle
        .with(move |d| {
            (0..100)
                .map(|i| d.with(gain, |g, cx| g.set(cx, value(i))))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap();
    assert!(sets.iter().all(Result::is_ok));
    for i in 0..100 {
        assert_eq!(soon("change", watch.next()).await, Some(Ok(value(i))));
    }
}

/// The other end of the stream going away closes the client as a failed
/// transport; a call made then fails at once.
#[tokio::test]
async fn the_other_end_going_away_closes_the_client_with_transport() {
    let (ours, theirs) = tokio::io::duplex(4096);
    let client = connect_stream(theirs, Limits::default());
    drop(ours);
    assert_eq!(
        soon("closed", client.closed()).await,
        CloseReason::Transport
    );
    let proxy: OcaGainProxy<Client> = client.object(4096);
    assert_eq!(
        soon("call", proxy.get_gain()).await,
        Err(Error::Closed(CloseReason::Transport))
    );
}

/// A generated proxy's `subscribe_<event>` works over the net client (it
/// is a `Subscriber`).
#[tokio::test]
async fn a_generated_proxy_subscribes_through_the_net_client() {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let root = device.root();
    let notifier = device
        .add(
            root,
            "Counters",
            Echo::new(&anyway_control_client::model::OCA_COUNTER_NOTIFIER, 1),
        )
        .unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .streams_only()
        .start()
        .await
        .unwrap();
    tokio::spawn(server.run());
    let client = over_pipe(&handle, 4096).await;
    let proxy: OcaCounterNotifierProxy<Client> = client.object(notifier.ono());
    let mut updates = soon("subscribe", proxy.subscribe_counter_update())
        .await
        .unwrap();
    let data = OcaCounterUpdateEventData {
        updates: vec![OcaCounterUpdate {
            counter_set_id: vec![1, 2],
            counter_id: 7,
            value: 42,
        }],
    };
    let raised = handle
        .with({
            let data = data.clone();
            move |d| {
                d.with(notifier, |_, cx| {
                    cx.event(oca_counter_notifier::COUNTER_UPDATE, &data)
                })
            }
        })
        .await;
    assert_eq!(raised, Some(()));
    assert_eq!(soon("update", updates.next()).await, Some(Ok(data)));
}

/// A stream that takes the bytes and never answers: a call ends with
/// `Error::Timeout` after the command timeout, and the client can still
/// be closed.
#[tokio::test]
async fn a_stream_that_never_answers_ends_calls_by_timeout() {
    let (_held, theirs) = tokio::io::duplex(64 << 10);
    let mut limits = Limits::default();
    limits.command_timeout_ms = 200;
    let client = connect_stream(theirs, limits);
    let proxy: OcaGainProxy<Client> = client.object(4096);
    let got = timeout(Duration::from_secs(2), proxy.get_gain())
        .await
        .expect("no outcome within 2 s");
    assert_eq!(got, Err(Error::Timeout));
    client.close();
    assert_eq!(soon("closed", client.closed()).await, CloseReason::Local);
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
    std::thread::spawn(move || {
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
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("the body panicked"),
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
    ) -> Poll<std::io::Result<()>> {
        while buf.remaining() > 0 {
            let at = self.at;
            let n = buf.remaining().min(self.pattern.len() - at);
            buf.put_slice(&self.pattern[at..at + n]);
            self.at = (at + n) % self.pattern.len();
        }
        Poll::Ready(Ok(()))
    }
}

fn keep_alive(k: KeepAlive) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(&Pdu::KeepAlive(k), &mut out).unwrap();
    out
}

/// A client over a stream that is always ready (endless valid
/// keep-alives, a writer that takes everything) does not starve the
/// runtime: another client and the device server beside it are still
/// served, and the timers still fire.
#[test]
fn an_always_ready_stream_does_not_starve_the_runtime() {
    within_real_time(|| async {
        let endless = Endless {
            pattern: keep_alive(KeepAlive::Seconds(5)),
            at: 0,
        };
        let busy = connect_stream(
            tokio::io::join(endless, tokio::io::sink()),
            Limits::default(),
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        let (handle, gain) = amp().await;
        let client = over_pipe(&handle, 4096).await;
        let proxy: OcaGainProxy<Client> = client.object(gain.ono());
        assert_eq!(proxy.get_gain().await.unwrap().0, 0.0);
        // The busy one is still open: keep-alives are valid input.
        assert!(timeout(Duration::from_millis(50), busy.closed())
            .await
            .is_err());
        busy.close();
        assert_eq!(busy.closed().await, CloseReason::Local);
    });
}

/// A stream that fails every read, write, flush and shutdown with
/// `Interrupted`, for good; it counts those polls and says when it is
/// dropped.
#[derive(Default)]
struct Interrupting {
    polls: Arc<std::sync::atomic::AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl Interrupting {
    fn interrupted(&self) -> std::io::Error {
        self.polls.fetch_add(1, Ordering::SeqCst);
        std::io::ErrorKind::Interrupted.into()
    }
}

impl Drop for Interrupting {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

impl AsyncRead for Interrupting {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(self.interrupted()))
    }
}

impl AsyncWrite for Interrupting {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Poll::Ready(Err(self.interrupted()))
    }
    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(self.interrupted()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Err(self.interrupted()))
    }
}

/// A stream that is `Interrupted` for ever, reading, writing and shutting
/// down, does not hang the runtime and is not retried for ever:
/// `Interrupted` is retried on later polls, not in a loop, and after 1024
/// in a row with nothing read or written the stream has failed
/// (`CloseReason::Transport`) and is dropped without a shutdown. A client
/// beside it is answered throughout.
#[test]
fn a_stream_interrupted_for_ever_does_not_hang_the_runtime() {
    within_real_time(|| async {
        let stream = Interrupting::default();
        let (polls, dropped) = (stream.polls.clone(), stream.dropped.clone());
        let stuck = connect_stream(stream, Limits::default());
        let (handle, gain) = amp().await;
        let client = over_pipe(&handle, 4096).await;
        let proxy: OcaGainProxy<Client> = client.object(gain.ono());
        assert_eq!(proxy.get_gain().await.unwrap().0, 0.0);
        assert_eq!(
            timeout(Duration::from_secs(2), stuck.closed())
                .await
                .unwrap_or_else(|_| panic!(
                    "still open after {} interrupted polls",
                    polls.load(Ordering::SeqCst)
                )),
            CloseReason::Transport
        );
        let stuck_proxy: OcaGainProxy<Client> = stuck.object(gain.ono());
        assert!(stuck_proxy.get_gain().await.is_err());
        soon("dropped", async {
            while !dropped.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let polls = polls.load(Ordering::SeqCst);
        assert!(polls <= 1024 + 2, "{polls} interrupted polls");
        assert_eq!(proxy.get_gain().await.unwrap().0, 0.0);
    });
}

/// A duplex end that records whether `poll_shutdown` was called, and
/// can be made to never finish shutting down.
struct Recording {
    inner: tokio::io::DuplexStream,
    shut_down: Arc<AtomicBool>,
    never_done: bool,
}

impl AsyncRead for Recording {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for Recording {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.shut_down.store(true, Ordering::SeqCst);
        if self.never_done {
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Closing the client shuts its stream down (so a TLS stream can send its
/// close): the other end reads end-of-file.
#[tokio::test]
async fn closing_shuts_the_stream_down() {
    let (mut ours, theirs) = tokio::io::duplex(4096);
    let shut_down = Arc::new(AtomicBool::new(false));
    let client = connect_stream(
        Recording {
            inner: theirs,
            shut_down: shut_down.clone(),
            never_done: false,
        },
        Limits::default(),
    );
    client.close();
    assert_eq!(soon("closed", client.closed()).await, CloseReason::Local);
    let mut buf = [0u8; 64];
    loop {
        // Whatever the connection sent before (a keep-alive), then the end.
        if soon("eof", ours.read(&mut buf)).await.unwrap() == 0 {
            break;
        }
    }
    assert!(
        shut_down.load(Ordering::SeqCst),
        "poll_shutdown was never called"
    );
}

/// A stream whose shutdown never finishes does not hold the close: the
/// client is closed at once, and the stream is dropped after its 5 s.
#[tokio::test]
async fn a_shutdown_that_never_ends_does_not_hold_the_close() {
    let (mut ours, theirs) = tokio::io::duplex(4096);
    let shut_down = Arc::new(AtomicBool::new(false));
    let client = connect_stream(
        Recording {
            inner: theirs,
            shut_down: shut_down.clone(),
            never_done: true,
        },
        Limits::default(),
    );
    client.close();
    assert_eq!(
        timeout(Duration::from_secs(1), client.closed())
            .await
            .expect("the close waited on the shutdown"),
        CloseReason::Local
    );
    let started = std::time::Instant::now();
    let mut buf = [0u8; 64];
    loop {
        if soon("dropped", ours.read(&mut buf)).await.unwrap() == 0 {
            break;
        }
    }
    let waited = started.elapsed();
    assert!(shut_down.load(Ordering::SeqCst));
    assert!(
        waited >= Duration::from_secs(4) && waited < Duration::from_secs(10),
        "dropped after {waited:?}"
    );
}
