// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg(feature = "device")]

//! The device server over any byte stream, with several listeners, and its
//! full session table. Real time throughout.

use aes70_device::model::{MethodId, OcaStatus};
use aes70_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, KeepAlive, Params, Pdu};
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_net::device::{serve_tcp, Bound, ListenerKind, Server};
use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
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
    info.manufacturer = "Primo Mobile".into();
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
    let (server, handle) = Server::builder(device(Limits::default()))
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
    let (server, handle) = Server::builder(device(Limits::default()))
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
    let (server, _handle) = Server::builder(device(one_session(30_000)))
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
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = held.local_addr().unwrap();
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let e = Server::builder(device(Limits::default()))
        .tcp(free)
        .tcp(taken)
        .start()
        .await
        .expect_err("binding a port in use fails");
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
    std::net::TcpListener::bind(free).expect("the first listener was let go");
    drop(held);
}

/// With the table full, a newcomer is refused while the session is fresh;
/// once it has been silent `min_idle_evict_ms` it is evicted: its socket
/// sees end-of-file and the newcomer is answered.
#[tokio::test]
async fn eviction_closes_the_evicted_socket_and_serves_the_newcomer() {
    let (server, _handle) = serve_tcp(device(one_session(50)), "127.0.0.1:0")
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    let mut a = Client::connect(addr).await;
    let (name,): (String,) = soon(a.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
    let mut b = Client::connect(addr).await;
    assert!(soon(b.closed()).await);

    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut c = Client::connect(addr).await;
    let (name,): (String,) = soon(c.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
    assert_eq!(soon(a.next_pdu()).await, None, "A's socket was not closed");
}

/// A session with a heartbeat is never the one evicted.
#[tokio::test]
async fn a_peer_with_a_heartbeat_keeps_its_seat() {
    let (server, _handle) = serve_tcp(device(one_session(50)), "127.0.0.1:0")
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
async fn serve_tcp_is_the_builder_with_one_listener() {
    let (server, _handle) = serve_tcp(device(Limits::default()), "127.0.0.1:0")
        .await
        .unwrap();
    let addr = server.local_addr();
    assert_ne!(addr.port(), 0);
    let bound: &[Bound] = server.bound();
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].kind, ListenerKind::Tcp);
    assert_eq!(bound[0].addr, addr);
}
