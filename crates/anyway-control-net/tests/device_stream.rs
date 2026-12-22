// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(feature = "device")]

//! The device server over any byte stream, with several listeners, and its
//! full session table. Real time throughout.

use anyway_control_device::model::{MethodId, OcaStatus};
use anyway_control_device::ocp1::{
    decode_pdu, encode_pdu, Command, Framer, KeepAlive, Params, Pdu,
};
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::{Bound, ListenerKind, Server};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;

/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);

/// `fut`, or a panic after [`PATIENCE`].
async fn soon<F: Future>(fut: F) -> F::Output {
    tokio::time::timeout(PATIENCE, fut)
        .await
        .expect("no outcome within 30 s")
}

fn m(level: u16, index: u16) -> MethodId {
    MethodId { level, index }
}

fn device(limits: Limits) -> Device {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Anyway Audio".into();
    info.serial = "0001".into();
    info.name = "Amp 1".into();
    info.version = "0.1".into();
    Device::new(info, limits)
}

/// The bytes of one command PDU, response required, calling `method` on
/// object `ono` with `params` once for each handle in `handles`.
fn command_pdu<P: Params>(
    handles: std::ops::Range<u32>,
    ono: u32,
    method: MethodId,
    params: &P,
) -> Vec<u8> {
    let mut buf = Vec::new();
    let template = Command::with_params(0, ono, method, params, &mut buf).unwrap();
    let messages = handles
        .map(|handle| Command {
            handle,
            ..template.clone()
        })
        .collect();
    let mut out = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages,
        },
        &mut out,
    )
    .unwrap();
    out
}

fn keep_alive(k: KeepAlive) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(&Pdu::KeepAlive(k), &mut out).unwrap();
    out
}

/// A controller speaking raw bytes over one byte stream.
struct Client<S> {
    stream: S,
    framer: Framer,
    next_handle: u32,
    /// Bytes read at a time.
    read_size: usize,
}

impl Client<TcpStream> {
    async fn connect(addr: SocketAddr) -> Client<TcpStream> {
        Client::over(TcpStream::connect(addr).await.unwrap())
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    fn over(stream: S) -> Client<S> {
        Client {
            stream,
            framer: Framer::default(),
            next_handle: 1,
            read_size: 4096,
        }
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).await.unwrap();
    }

    /// The next whole PDU from the device; `None` once the stream is
    /// closed (end of stream or reset).
    async fn next_pdu(&mut self) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; self.read_size];
        loop {
            if let Some(pdu) = self.framer.next_pdu().expect("the device's output frames") {
                return Some(pdu);
            }
            let n = tokio::time::timeout(PATIENCE, self.stream.read(&mut buf))
                .await
                .expect("the device neither answered nor closed")
                .unwrap_or(0);
            if n == 0 {
                return None;
            }
            self.framer.push(&buf[..n]);
        }
    }

    /// Calls `method` on `ono`: `Ok(outputs)` when the status is OK,
    /// `Err(Some(status))` otherwise, `Err(None)` when the stream closed
    /// first.
    async fn call<P: Params, R: Params>(
        &mut self,
        ono: u32,
        method: MethodId,
        params: &P,
    ) -> Result<R, Option<OcaStatus>> {
        let handle = self.next_handle;
        self.next_handle += 1;
        let pdu = command_pdu(handle..handle + 1, ono, method, params);
        if self.stream.write_all(&pdu).await.is_err() {
            return Err(None);
        }
        while let Some(pdu) = self.next_pdu().await {
            let Pdu::Responses(responses) = decode_pdu(&pdu).unwrap().pdu else {
                continue;
            };
            if let Some(r) = responses.iter().find(|r| r.handle == handle) {
                let status = r.oca_status().unwrap();
                if status != OcaStatus::OK {
                    return Err(Some(status));
                }
                return Ok(r.params::<R>().unwrap());
            }
        }
        Err(None)
    }

    /// Whether the device closes the stream, reading and dropping whatever
    /// it sends before that.
    async fn closed(&mut self) -> bool {
        while self.next_pdu().await.is_some() {}
        true
    }
}

fn one_session(min_idle_evict_ms: u64) -> Limits {
    let mut limits = Limits::default();
    limits.max_sessions = 1;
    limits.min_idle_evict_ms = min_idle_evict_ms;
    limits
}

/// A stream that moves one byte at a time (short reads, short writes,
/// `Pending` between them) is served end to end.
#[tokio::test]
async fn a_one_byte_pipe_is_served() {
    let (server, handle) = Server::open_to_everyone(device(Limits::default()))
        .streams_only()
        .start()
        .await
        .unwrap();
    assert_eq!(server.bound(), &[]);
    tokio::spawn(server.run());
    let (ours, theirs) = tokio::io::duplex(1);
    assert!(handle.accept_stream(theirs).await);
    let mut c = Client::over(ours);
    c.read_size = 1;
    let (name,): (String,) = soon(c.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");

    // 200 calls in one write; the answers read back one byte at a time.
    let pdu = command_pdu(2..202, 1, m(3, 4), &());
    soon(c.send(&pdu)).await;
    let mut handles = Vec::new();
    while handles.len() < 200 {
        let pdu = soon(c.next_pdu()).await.expect("the device answers");
        let Pdu::Responses(responses) = decode_pdu(&pdu).unwrap().pdu else {
            continue;
        };
        for r in responses.iter() {
            assert_eq!(r.oca_status().unwrap(), OcaStatus::OK);
            let (name,): (String,) = r.params().unwrap();
            assert_eq!(name, "Amp 1");
            handles.push(r.handle);
        }
    }
    assert_eq!(handles, (2..202).collect::<Vec<u32>>());
}

/// A stream given to a server that has stopped is refused, not lost
/// silently.
#[tokio::test]
async fn accept_stream_after_the_server_stopped_is_false() {
    let (server, handle) = Server::open_to_everyone(device(Limits::default()))
        .streams_only()
        .start()
        .await
        .unwrap();
    let run = tokio::spawn(server.run());
    run.abort();
    let _ = run.await;
    let (_ours, theirs) = tokio::io::duplex(64);
    assert!(!handle.accept_stream(theirs).await);
    assert_eq!(handle.with(|_| ()).await, None);
}

/// Every listener feeds the one session table: a seat taken on one port
/// is taken on all.
#[tokio::test]
async fn two_listeners_share_one_session_table() {
    let local: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (server, _handle) = Server::open_to_everyone(device(one_session(30_000)))
        .tcp(local)
        .tcp(local)
        .start()
        .await
        .unwrap();
    let bound = server.bound().to_vec();
    assert_eq!(bound.len(), 2);
    assert!(bound.iter().all(|b| b.kind == ListenerKind::Tcp));
    assert!(bound.iter().all(|b| b.addr.port() != 0));
    assert_ne!(bound[0].addr.port(), bound[1].addr.port());
    assert_eq!(server.local_addr(), bound[0].addr);
    tokio::spawn(server.run());

    let mut a = Client::connect(bound[0].addr).await;
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
    let mut b = Client::connect(bound[1].addr).await;
    assert!(soon(b.closed()).await);
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
}

/// A bind failure fails `start` with the system's error and leaves
/// nothing bound.
#[tokio::test]
async fn a_listener_that_cannot_bind_fails_start_and_leaves_nothing_bound() {
    let held = in_range();
    let taken = held.local_addr().unwrap();
    let free = in_range().local_addr().unwrap();
    let e = Server::open_to_everyone(device(Limits::default()))
        .tcp(free)
        .tcp(taken)
        .start()
        .await
        .expect_err("binding a port in use fails");
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
    std::net::TcpListener::bind(free).expect("the first listener was let go");
    drop(held);
}

/// With the table full, a newcomer is refused while the session is fresh
/// (a window far longer than the test). No timing is relied on.
#[tokio::test]
async fn a_full_table_refuses_a_newcomer_while_the_session_is_fresh() {
    let (server, _handle) = Server::open_to_everyone(device(one_session(3_600_000)))
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    let mut a = Client::connect(addr).await;
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
    let mut b = Client::connect(addr).await;
    assert!(soon(b.closed()).await);
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
}

/// Once the session has been silent `min_idle_evict_ms` it is evicted for
/// a newcomer: its socket sees end-of-file and the newcomer is answered.
/// Only more time passing than the window is relied on.
#[tokio::test]
async fn eviction_closes_the_evicted_socket_and_serves_the_newcomer() {
    let (server, _handle) = Server::open_to_everyone(device(one_session(50)))
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    let mut a = Client::connect(addr).await;
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");

    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut c = Client::connect(addr).await;
    let (name,): (String,) = soon(c.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
    assert_eq!(soon(a.next_pdu()).await, None, "A's socket was not closed");
}

/// Runs `body` on a current-thread runtime in a thread of its own and
/// fails unless it ends within [`PATIENCE`] of real time: a server task
/// that never yields stops that runtime's timers too, so the bound cannot
/// be one of tokio's.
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

/// A handed-over stream that is always ready (endless valid keep-alives,
/// a writer that takes everything) does not starve the runtime: a TCP
/// client beside it and a `with` call are still served.
#[test]
fn an_always_ready_stream_does_not_starve_the_runtime() {
    within_real_time(|| async {
        let (server, handle) = Server::open_to_everyone(device(Limits::default()))
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap();
        let addr = server.local_addr();
        tokio::spawn(server.run());
        let endless = Endless {
            pattern: keep_alive(KeepAlive::Seconds(5)),
            at: 0,
        };
        assert!(
            handle
                .accept_stream(tokio::io::join(endless, tokio::io::sink()))
                .await
        );
        let mut c = Client::connect(addr).await;
        let (name,): (String,) = c.call(1, m(3, 4), &()).await.unwrap();
        assert_eq!(name, "Amp 1");
        assert_eq!(handle.with(|_| 7).await, Some(7));
    });
}

/// A stream that hands over one command and then fails every read and
/// every write with `Interrupted`, for good; it counts the polls that
/// gave `Interrupted` and says when it is dropped.
struct Interrupting {
    first: Option<Vec<u8>>,
    polls: Arc<std::sync::atomic::AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl Interrupting {
    fn new(first: Vec<u8>) -> Interrupting {
        Interrupting {
            first: Some(first),
            polls: Arc::default(),
            dropped: Arc::default(),
        }
    }

    fn interrupted(&self) -> std::io::Error {
        self.polls.fetch_add(1, Ordering::SeqCst);
        interrupted()
    }
}

impl Drop for Interrupting {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

fn interrupted() -> std::io::Error {
    std::io::ErrorKind::Interrupted.into()
}

impl AsyncRead for Interrupting {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.first.take() {
            Some(bytes) => {
                buf.put_slice(&bytes);
                Poll::Ready(Ok(()))
            }
            None => Poll::Ready(Err(self.interrupted())),
        }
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

/// A stream that is `Interrupted` for ever, reading and writing, does
/// not hang the server: a TCP client beside it is still answered.
#[test]
fn a_stream_interrupted_for_ever_does_not_hang_the_server() {
    within_real_time(|| async {
        let (server, handle) = Server::open_to_everyone(device(Limits::default()))
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap();
        let addr = server.local_addr();
        tokio::spawn(server.run());
        let stream = Interrupting::new(command_pdu(1..2, 1, m(3, 4), &()));
        assert!(handle.accept_stream(stream).await);
        let mut c = Client::connect(addr).await;
        let (name,): (String,) = c.call(1, m(3, 4), &()).await.unwrap();
        assert_eq!(name, "Amp 1");
        assert_eq!(handle.with(|_| 7).await, Some(7));
    });
}

/// A stream that is `Interrupted` for ever is not retried for ever, which
/// would keep the server's task busy for good: after 1024 `Interrupted`
/// in a row with nothing read or written it is taken as failed, its
/// session ended and the stream dropped.
#[test]
fn a_stream_interrupted_for_ever_is_given_up() {
    within_real_time(|| async {
        let (server, handle) = Server::open_to_everyone(device(Limits::default()))
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap();
        tokio::spawn(server.run());
        let stream = Interrupting::new(command_pdu(1..2, 1, m(3, 4), &()));
        let (polls, dropped) = (stream.polls.clone(), stream.dropped.clone());
        assert!(handle.accept_stream(stream).await);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !dropped.load(Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "still served after {} interrupted polls",
                polls.load(Ordering::SeqCst)
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(handle.with(|d| d.sessions_open()).await, Some(0));
        let polls = polls.load(Ordering::SeqCst);
        assert!(polls <= 1024 + 2, "{polls} interrupted polls");
    });
}

/// A duplex end that records whether `poll_shutdown` was called, and the
/// longest write it was offered.
struct Recording {
    inner: tokio::io::DuplexStream,
    shut_down: Arc<AtomicBool>,
    longest: Arc<AtomicUsize>,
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
        self.longest.fetch_max(buf.len(), Ordering::SeqCst);
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.shut_down.store(true, Ordering::SeqCst);
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// When the device closes a session, the server shuts its stream down
/// (so a TLS stream can send its close) before dropping it.
#[tokio::test]
async fn a_closed_session_s_stream_is_shut_down() {
    let (server, handle) = Server::open_to_everyone(device(Limits::default()))
        .streams_only()
        .start()
        .await
        .unwrap();
    tokio::spawn(server.run());
    let (ours, theirs) = tokio::io::duplex(4096);
    let shut_down = Arc::new(AtomicBool::new(false));
    let stream = Recording {
        inner: theirs,
        shut_down: shut_down.clone(),
        longest: Arc::default(),
    };
    assert!(handle.accept_stream(stream).await);
    let mut c = Client::over(ours);
    // Bytes that do not frame: the device closes the session.
    c.send(&[0x3B, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF, 1, 2, 3]).await;
    assert!(soon(c.closed()).await);
    assert!(
        shut_down.load(Ordering::SeqCst),
        "poll_shutdown was never called"
    );
}

/// A large answer is offered to a stream 64 KiB at a time: Windows takes a
/// write whole whatever its size, and would hold what a peer that never
/// reads leaves, outside every bound of the device.
#[tokio::test]
async fn a_large_answer_is_offered_in_pieces() {
    let (server, handle) = Server::open_to_everyone(device(Limits::default()))
        .streams_only()
        .start()
        .await
        .unwrap();
    tokio::spawn(server.run());
    let (mut ours, theirs) = tokio::io::duplex(1 << 20);
    let longest = Arc::new(AtomicUsize::new(0));
    let stream = Recording {
        inner: theirs,
        shut_down: Arc::default(),
        longest: longest.clone(),
    };
    assert!(handle.accept_stream(stream).await);
    // 10,000 answers of 17 bytes and more, in one PDU.
    let pdu = command_pdu(0..10_000, 1, m(3, 4), &());
    soon(ours.write_all(&pdu)).await.unwrap();
    let mut answer = vec![0; 170_000];
    soon(ours.read_exact(&mut answer)).await.unwrap();
    assert_eq!(longest.load(Ordering::SeqCst), 64 << 10);
}

/// A session with a heartbeat is never the one evicted.
#[tokio::test]
async fn a_peer_with_a_heartbeat_keeps_its_seat() {
    let (server, _handle) = Server::open_to_everyone(device(one_session(50)))
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    let mut a = Client::connect(addr).await;
    a.send(&keep_alive(KeepAlive::Seconds(5))).await;
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");

    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut c = Client::connect(addr).await;
    assert!(soon(c.closed()).await);
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
}

#[tokio::test]
async fn one_tcp_listener_is_bound() {
    let (server, _handle) = Server::open_to_everyone(device(Limits::default()))
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    assert_ne!(addr.port(), 0);
    let bound: &[Bound] = server.bound();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].kind, ListenerKind::Tcp);
    assert_eq!(bound[0].addr, addr);
}

/// A listener on 127.0.0.1 at a port an OCP.1 TCP listener may use
/// (AES70-3-2024 8.4.3.1.1).
fn in_range() -> std::net::TcpListener {
    anyway_control_net::device::DYNAMIC_PORTS
        .rev()
        .find_map(|port| std::net::TcpListener::bind(("127.0.0.1", port)).ok())
        .expect("a free port in 49152 to 65535")
}

/// AES70-3-2024 8.4.3.1.1: an OCP.1 TCP listener uses 49152 to 65535.
/// A port outside fails `start` with InvalidInput, given as an address or
/// as a listener; port 0 binds one inside, every time.
#[tokio::test]
async fn tcp_ports_are_held_to_the_dynamic_range() {
    use anyway_control_net::device::{port_allowed, DYNAMIC_PORTS};
    assert!(port_allowed(ListenerKind::Tcp, 49152));
    assert!(port_allowed(ListenerKind::Tcp, 65535));
    assert!(!port_allowed(ListenerKind::Tcp, 49151));
    assert!(!port_allowed(ListenerKind::Tcp, 80));
    for port in [1u16, 8080, 49151] {
        let e = Server::open_to_everyone(device(Limits::default()))
            .tcp(SocketAddr::from(([127, 0, 0, 1], port)))
            .start()
            .await
            .expect_err("a port outside the range");
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{port}");
    }
    let outside = (1024u16..49152).rev().find_map(|p| {
        tokio::net::TcpListener::from_std({
            let l = std::net::TcpListener::bind(("127.0.0.1", p)).ok()?;
            l.set_nonblocking(true).ok()?;
            l
        })
        .ok()
    });
    if let Some(listener) = outside {
        let e = Server::open_to_everyone(device(Limits::default()))
            .tcp_listener(listener)
            .start()
            .await
            .expect_err("a listener outside the range");
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    }
    for _ in 0..16 {
        let (server, _) = Server::open_to_everyone(device(Limits::default()))
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap();
        assert!(DYNAMIC_PORTS.contains(&server.local_addr().port()));
        let (server, _) =
            anyway_control_net::device::Server::open_to_everyone(device(Limits::default()))
                .tcp("127.0.0.1:0".parse().unwrap())
                .start()
                .await
                .unwrap();
        assert!(DYNAMIC_PORTS.contains(&server.local_addr().port()));
    }
}

/// R74 (AES70-3-2024 8.4.2): a device opens at least one port on which it
/// listens for commands. A server with no listener is refused by `start`
/// with InvalidInput, unless the builder says it serves only the streams
/// it is given (`streams_only`: the embedder then does the listening).
#[tokio::test]
async fn r74_a_server_with_no_listener_is_refused() {
    let e = Server::open_to_everyone(device(Limits::default()))
        .start()
        .await
        .expect_err("a server with no listener");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert!(e.to_string().contains("8.4.2"), "{e}");

    let (server, _handle) = Server::open_to_everyone(device(Limits::default()))
        .streams_only()
        .start()
        .await
        .expect("the embedder listens");
    assert!(server.bound().is_empty());

    // With a listener, saying so changes nothing.
    let (server, _handle) = Server::open_to_everyone(device(Limits::default()))
        .tcp(SocketAddr::from(([127, 0, 0, 1], 0)))
        .start()
        .await
        .unwrap();
    assert_eq!(server.bound().len(), 1);
}

/// The names before the choice had to be said still work until 1.0, and
/// serve as `Server::open_to_everyone` does.
#[allow(deprecated)]
#[tokio::test]
async fn the_old_names_still_serve() {
    let old = anyway_control_net::device::serve_tcp(device(Limits::default()), "127.0.0.1:0");
    let (server, _handle) = old.await.unwrap();
    assert_eq!(server.bound().len(), 1);
    let (server, _handle) = Server::builder(device(Limits::default()))
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    assert_eq!(server.bound()[0].kind, ListenerKind::Tcp);
}
