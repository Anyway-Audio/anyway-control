// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(feature = "web", feature = "controller"))]

//! The controller over WebSocket (`connect_ws`, `mirror_ws`) on loopback:
//! against the real server (identity, a property get and set, a
//! subscription, the mirror syncing the tree it syncs over TCP, a
//! reconnection, keep-alives, a close, a path the listener does not
//! serve), and against hostile or odd servers made by hand (what this
//! client sends, a message past 64 KiB, a frame header that claims a
//! gigabyte, an endless response head, refusals as readable errors, a
//! server that never answers, a refused connection). Real time, except
//! the one test of the connect timeout.

use anyway_control_client::generated::events::oca_gain;
use anyway_control_client::generated::{OcaDeviceManagerProxy, OcaGainProxy};
use anyway_control_client::mirror::{Mirror, MirrorState, ValueState};
use anyway_control_client::model::oca_gain::PROP_GAIN;
use anyway_control_client::{CloseReason, Limits};
use anyway_control_device::controls::{Gain, Mute};
use anyway_control_device::{Block, Device, DeviceInfo, Handle};
use anyway_control_net::controller::{
    connect_ws, mirror_tcp, mirror_ws, Client, MirrorHandle, MirrorOptions, WsConnectError,
    WsUrlError, WS_CONNECT_TIMEOUT,
};
use anyway_control_net::device::{DeviceHandle, Server};
use anyway_control_net::web::{File, WebOptions};
use anyway_control_net::ws::{MAX_MESSAGE_BYTES, SUBPROTOCOL};
use futures_util::{SinkExt, StreamExt};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);

async fn soon<T>(what: &str, fut: impl Future<Output = T>) -> T {
    timeout(PATIENCE, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: no outcome in time"))
}

static PAGE: &[u8] = b"<!doctype html><title>Amp 1</title>";
static FILES: &[File] = &[File::new("/index.html", "text/html; charset=utf-8", PAGE)];

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

struct Amp {
    handle: DeviceHandle,
    gain: Handle<Gain>,
    tcp: SocketAddr,
    web: SocketAddr,
}

impl Amp {
    fn url(&self) -> String {
        format!("ws://{}/", self.web)
    }
}

/// "Amp 1": a block "Ch 1" holding a gain and a mute, with a TCP and a
/// web listener, running.
async fn amp() -> Amp {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let mut device = Device::new(info, anyway_control_device::Limits::default());
    let root = device.root();
    let ch = device.add(root, "Ch 1", Block::new()).unwrap();
    let gain = device
        .add(ch, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    device.add(ch, "Mute", Mute::new("Mute", false)).unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .tcp(loopback())
        .web(loopback(), WebOptions::new(FILES))
        .start()
        .await
        .unwrap();
    let bound = server.bound().to_vec();
    tokio::spawn(server.run());
    Amp {
        handle,
        gain,
        tcp: bound[0].addr,
        web: bound[1].addr,
    }
}

async fn sessions_open(handle: &DeviceHandle) -> usize {
    handle.with(|d| d.sessions_open()).await.unwrap()
}

async fn until_sessions(handle: &DeviceHandle, n: usize) {
    soon("sessions", async {
        while sessions_open(handle).await != n {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

fn connect_error(e: Result<Client, WsConnectError>) -> WsConnectError {
    match e {
        Ok(_) => panic!("connected"),
        Err(e) => e,
    }
}

/// Identity, then a property set and read back, over the real server's
/// web listener.
#[tokio::test]
async fn identity_and_a_property() {
    let amp = amp().await;
    let client = soon("connect", connect_ws(&amp.url(), Limits::default()))
        .await
        .unwrap();
    let manager: OcaDeviceManagerProxy<Client> = client.object(1);
    assert_eq!(
        soon("name", manager.get_device_name()).await.unwrap(),
        "Amp 1"
    );
    let gain: OcaGainProxy<Client> = client.object(amp.gain.ono());
    soon("set", gain.set_gain(-6.0)).await.unwrap();
    assert_eq!(soon("get", gain.get_gain()).await.unwrap().0, -6.0);
    assert_eq!(sessions_open(&amp.handle).await, 1);
    client.close();
    assert_eq!(soon("closed", client.closed()).await, CloseReason::Local);
    until_sessions(&amp.handle, 0).await;
}

/// URL forms the web listener takes: no path, upper-case scheme, a name,
/// a query.
#[tokio::test]
async fn url_forms_reach_the_listener() {
    let amp = amp().await;
    let port = amp.web.port();
    for url in [
        format!("ws://127.0.0.1:{port}"),
        format!("WS://127.0.0.1:{port}/"),
        format!("ws://localhost:{port}/?x=1"),
    ] {
        // localhost may resolve to ::1 first, where nothing listens: the
        // connect tries each address in turn.
        let client = soon("connect", connect_ws(&url, Limits::default()))
            .await
            .unwrap_or_else(|e| panic!("{url}: {e}"));
        let manager: OcaDeviceManagerProxy<Client> = client.object(1);
        assert_eq!(
            soon("name", manager.get_device_name()).await.unwrap(),
            "Amp 1"
        );
        client.close();
    }
    until_sessions(&amp.handle, 0).await;
}

/// A subscription over WebSocket gets each notification, in order.
#[tokio::test]
async fn a_subscription_and_its_notifications() {
    let amp = amp().await;
    let client = soon("connect", connect_ws(&amp.url(), Limits::default()))
        .await
        .unwrap();
    let mut watch = soon(
        "watch",
        client.watch_property(amp.gain.ono(), oca_gain::gain_changed),
    )
    .await
    .unwrap();
    let gain = amp.gain;
    let value = |i: usize| -70.0 + i as f32 * 0.5;
    amp.handle
        .with(move |d| {
            for i in 0..50 {
                d.with(gain, |g, cx| g.set(cx, value(i))).unwrap();
            }
        })
        .await
        .unwrap();
    for i in 0..50 {
        assert_eq!(soon("change", watch.next()).await, Some(Ok(value(i))));
    }
    // A second connection (TCP) writes: the first is told.
    let other = anyway_control_net::controller::connect_tcp(amp.tcp, Limits::default())
        .await
        .unwrap();
    let proxy: OcaGainProxy<Client> = other.object(amp.gain.ono());
    soon("set", proxy.set_gain(3.0)).await.unwrap();
    assert_eq!(soon("change", watch.next()).await, Some(Ok(3.0)));
    client.close();
    other.close();
    until_sessions(&amp.handle, 0).await;
}

/// Keep-alives run over WebSocket as over TCP: a short interval, a second
/// of silence from the caller, and the session is still there.
#[tokio::test]
async fn keep_alives_hold_the_session() {
    let amp = amp().await;
    let mut limits = Limits::default();
    limits.keep_alive_ms = 100;
    let client = soon("connect", connect_ws(&amp.url(), limits))
        .await
        .unwrap();
    let manager: OcaDeviceManagerProxy<Client> = client.object(1);
    assert!(soon("name", manager.get_device_name()).await.is_ok());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(sessions_open(&amp.handle).await, 1);
    assert_eq!(
        soon("name", manager.get_device_name()).await.unwrap(),
        "Amp 1"
    );
    client.close();
}

/// What the mirror holds, to compare two: the identity, the managers and
/// every object's number, class, role, owner and members (labels are read
/// after `Live` and may not be in yet).
fn snapshot(m: &Mirror) -> String {
    let mut text = format!("{:?}\n{:?}\n", m.identity(), m.managers());
    for o in m.objects() {
        text += &format!(
            "{} {:?} {:?} {:?} {:?}\n",
            o.ono, o.class_id, o.role, o.owner, o.members
        );
    }
    text += &format!("{:?}\n", m.role_paths());
    text
}

async fn until_live(handle: &MirrorHandle) {
    soon("live", async {
        while handle.read(|m| m.state()) != MirrorState::Live {
            handle.take_changes();
            handle.changed().await;
        }
    })
    .await;
}

fn gain_state(m: &Mirror, ono: u32) -> Option<ValueState> {
    Some(m.object(ono)?.property(PROP_GAIN)?.state.clone())
}

/// The mirror over WebSocket syncs the same tree as over TCP, sees a
/// change, writes through, and reconnects after a loss.
#[tokio::test]
async fn the_mirror_matches_tcp() {
    let amp = amp().await;
    let ono = amp.gain.ono();
    let by_tcp = mirror_tcp(amp.tcp.to_string(), MirrorOptions::default());
    let mut options = MirrorOptions::default();
    options.first_retry_ms = 50;
    let by_ws = mirror_ws(&amp.url(), options).unwrap();
    for m in [&by_tcp, &by_ws] {
        m.watch(ono);
        until_live(m).await;
    }
    soon("watched", async {
        while !(by_tcp.read(|m| gain_state(m, ono)) == by_ws.read(|m| gain_state(m, ono))
            && by_ws.read(|m| gain_state(m, ono)).is_some())
        {
            by_tcp.take_changes();
            by_ws.take_changes();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let tcp = by_tcp.read(snapshot);
    let ws = by_ws.read(snapshot);
    assert_eq!(tcp, ws);
    // The tree is not trivial: the root, the block and its two members.
    assert!(ws.contains("\"Ch 1\"") && ws.contains("Ch 1/Gain"), "{ws}");

    // A write through the WebSocket mirror reaches the device, and both
    // mirrors see it.
    by_ws
        .set(
            ono,
            PROP_GAIN,
            anyway_control_client::ocp1::Value::F32(-9.0),
        )
        .unwrap();
    soon("the write is seen", async {
        loop {
            by_tcp.take_changes();
            by_ws.take_changes();
            let seen = |h: &MirrorHandle| {
                matches!(
                    h.read(|m| gain_state(m, ono)),
                    Some(ValueState::Current(anyway_control_client::ocp1::Value::F32(v))) if v == -9.0
                )
            };
            if seen(&by_tcp) && seen(&by_ws) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;

    // A loss: the mirror is not live for a moment, then reconnects by
    // itself over a new WebSocket, with the watch kept.
    by_ws.client().unwrap().close();
    soon("lost and back", async {
        let mut lost = false;
        loop {
            by_ws.take_changes();
            let state = by_ws.read(|m| m.state());
            lost |= state != MirrorState::Live;
            if lost && state == MirrorState::Live {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(by_ws.read(snapshot), tcp);
    assert!(by_ws.is_running());
}

/// A path the listener does not serve: its 404, as a readable error.
#[tokio::test]
async fn a_path_the_listener_does_not_serve() {
    let amp = amp().await;
    let e = connect_error(
        soon(
            "connect",
            connect_ws(&format!("ws://{}/nope", amp.web), Limits::default()),
        )
        .await,
    );
    assert!(matches!(e, WsConnectError::Refused { status: 404 }), "{e}");
    assert!(e.to_string().contains("404"), "{e}");
    // The page itself is no WebSocket: the upgrade is only at the
    // listener's WebSocket path.
    assert_eq!(sessions_open(&amp.handle).await, 0);
}

/// One TCP connection accepted by a server made by hand: `serve` gets it.
async fn hand_made<F, Fut>(serve: F) -> SocketAddr
where
    F: FnOnce(TcpStream) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind(loopback()).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        serve(stream).await;
    });
    addr
}

/// Reads a request head to its blank line; the head, as text.
async fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
            break;
        }
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

fn ws_url(addr: SocketAddr) -> String {
    format!("ws://{addr}/")
}

/// What this client sends: `Host` as the URL's authority, the subprotocol
/// offered, and NO `Origin`; the server's `Sec-WebSocket-Protocol` echoed
/// is accepted.
#[tokio::test]
async fn what_the_client_sends() {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let addr = hand_made(move |stream| async move {
        let mut seen = None;
        let callback = |request: &Request, mut response: Response| {
            seen = Some(format!("{:?}", request.headers()).to_ascii_lowercase());
            let uri = request.uri().to_string();
            seen = seen.take().map(|h| format!("{uri} {h}"));
            response.headers_mut().insert(
                "sec-websocket-protocol",
                HeaderValue::from_static(SUBPROTOCOL),
            );
            Ok(response)
        };
        let ws = tokio_tungstenite::accept_hdr_async(stream, callback)
            .await
            .unwrap();
        let _ = tx.send(seen.unwrap());
        // Hold it until the client goes.
        let (_sink, mut stream) = ws.split();
        while stream.next().await.is_some() {}
    })
    .await;
    let client = soon("connect", connect_ws(&ws_url(addr), Limits::default()))
        .await
        .unwrap();
    let seen = soon("request", rx).await.unwrap();
    assert!(seen.starts_with("/ "), "{seen}");
    assert!(
        seen.contains(&format!("\"host\": \"{addr}\"")),
        "Host as in the URL: {seen}"
    );
    assert!(
        seen.contains("\"sec-websocket-protocol\": \"aes70-ocp.1\"")
            || seen.contains("\"sec-websocket-protocol\": \"AES70-OCP.1\""),
        "{seen}"
    );
    assert!(!seen.contains("origin"), "no Origin: {seen}");
    client.close();
}

/// A binary message of 64 KiB + 1, and a frame header claiming a
/// gigabyte: the client answers 1009 and closes, whatever the server
/// does next; nothing is read without bound.
#[tokio::test]
async fn a_hostile_server_sends_too_much() {
    for claim_gigabyte in [false, true] {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let addr = hand_made(move |stream| async move {
            let mut ws =
                tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut r: Response| {
                    r.headers_mut().insert(
                        "sec-websocket-protocol",
                        HeaderValue::from_static(SUBPROTOCOL),
                    );
                    Ok(r)
                })
                .await
                .unwrap();
            if claim_gigabyte {
                // The header of a binary frame of 1 GiB, and no payload.
                let mut header = vec![0x82, 127];
                header.extend_from_slice(&(1u64 << 30).to_be_bytes());
                ws.get_mut().write_all(&header).await.unwrap();
            } else {
                let big = vec![0u8; MAX_MESSAGE_BYTES + 1];
                let _ = ws.send(Message::Binary(big.into())).await;
            }
            // What the client says back: a close with 1009.
            let mut code = None;
            while let Some(Ok(message)) = ws.next().await {
                if let Message::Close(frame) = message {
                    code = frame.map(|f| u16::from(f.code));
                    break;
                }
            }
            let _ = tx.send(code);
        })
        .await;
        let client = soon("connect", connect_ws(&ws_url(addr), Limits::default()))
            .await
            .unwrap();
        let reason = soon("closed", client.closed()).await;
        assert_eq!(reason, CloseReason::Transport, "gigabyte: {claim_gigabyte}");
        assert_eq!(
            soon("the close", rx).await.unwrap(),
            Some(1009),
            "gigabyte: {claim_gigabyte}"
        );
        // A call after the close fails at once, no panic.
        let manager: OcaDeviceManagerProxy<Client> = client.object(1);
        assert!(manager.get_device_name().await.is_err());
    }
}

/// A server that sends bytes that are not OCP.1: the client closes the
/// connection with 1007 (AES70-3-2024 8.4.3.4.4).
#[tokio::test]
async fn a_malformed_pdu_from_the_server_closes_with_1007() {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let addr = hand_made(move |stream| async move {
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut r: Response| {
            r.headers_mut().insert(
                "sec-websocket-protocol",
                HeaderValue::from_static(SUBPROTOCOL),
            );
            Ok(r)
        })
        .await
        .unwrap();
        let _ = ws.send(Message::Binary(vec![0u8; 16].into())).await;
        let mut code = None;
        while let Some(Ok(message)) = ws.next().await {
            if let Message::Close(frame) = message {
                code = frame.map(|f| u16::from(f.code));
                break;
            }
        }
        let _ = tx.send(code);
    })
    .await;
    let client = soon("connect", connect_ws(&ws_url(addr), Limits::default()))
        .await
        .unwrap();
    let reason = soon("closed", client.closed()).await;
    assert!(matches!(reason, CloseReason::BadPdu(_)), "{reason:?}");
    assert_eq!(soon("the close", rx).await.unwrap(), Some(1007));
}

/// A response head that never ends: the connect fails at 16 KiB, with a
/// readable error, and the socket is dropped.
#[tokio::test]
async fn an_endless_response_head() {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let addr = hand_made(move |mut stream| async move {
        read_head(&mut stream).await;
        let mut sent = 0usize;
        if stream
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nX-Pad: ")
            .await
            .is_ok()
        {
            let chunk = [b'a'; 1024];
            // Until the client drops the socket (or 64 MiB).
            while sent < 64 << 20 && stream.write_all(&chunk).await.is_ok() {
                sent += chunk.len();
            }
        }
        let _ = tx.send(sent);
    })
    .await;
    let e = connect_error(soon("connect", connect_ws(&ws_url(addr), Limits::default())).await);
    assert!(matches!(e, WsConnectError::Handshake(_)), "{e}");
    assert!(e.to_string().contains("too large"), "{e}");
    let sent = soon("the server's writes end", rx).await.unwrap();
    assert!(sent < 64 << 20, "{sent} bytes were taken");
}

fn assert_refused(e: &WsConnectError, status: u16, says: &str) {
    match e {
        WsConnectError::Refused { status: s } => assert_eq!(*s, status, "{e}"),
        other => panic!("not a refusal: {other}"),
    }
    assert!(e.to_string().contains(says), "{e}");
    assert!(e.to_string().contains(&status.to_string()), "{e}");
}

/// Refusals, and servers that are no WebSocket server, as readable errors
/// (one hand-made server each).
#[tokio::test]
async fn refusals_are_readable() {
    // (what the server sends, then the check on the error)
    type Check = Box<dyn Fn(&WsConnectError)>;
    let cases: [(&[u8], Check); 8] = [
        (
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            Box::new(|e| assert_refused(e, 403, "Host")),
        ),
        (
            b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\n\r\n",
            Box::new(|e| assert_refused(e, 503, "busy")),
        ),
        (
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
            Box::new(|e| assert_refused(e, 404, "path")),
        ),
        (
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
            Box::new(|e| assert_refused(e, 400, "rejected")),
        ),
        (
            b"HTTP/1.1 426 Upgrade Required\r\nSec-WebSocket-Version: 13\r\nContent-Length: 0\r\n\r\n",
            Box::new(|e| assert_refused(e, 426, "refused")),
        ),
        // A web server that does not know the upgrade: a page, 200.
        (
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5\r\n\r\nhello",
            Box::new(|e| assert_refused(e, 200, "not a WebSocket")),
        ),
        // Not HTTP at all.
        (
            b"SSH-2.0-OpenSSH_9.0\r\n",
            Box::new(|e| {
                assert!(matches!(e, WsConnectError::Handshake(_)), "{e}");
                assert!(e.to_string().contains("WebSocket"), "{e}");
            }),
        ),
        // A 101 that is not a WebSocket's (no accept key).
        (
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            Box::new(|e| assert!(matches!(e, WsConnectError::Handshake(_)), "{e}")),
        ),
    ];
    for (reply, check) in cases {
        let addr = hand_made(move |mut stream| async move {
            read_head(&mut stream).await;
            let _ = stream.write_all(reply).await;
            let _ = stream.shutdown().await;
        })
        .await;
        let e = connect_error(soon("connect", connect_ws(&ws_url(addr), Limits::default())).await);
        check(&e);
        // Every one reads as io::Error too, with the same words.
        let text = e.to_string();
        let io: io::Error = e.into();
        assert!(io.to_string().contains(&text), "{io}");
    }
}

/// A server that accepts the TCP connection and closes it at once.
#[tokio::test]
async fn closed_during_the_handshake() {
    let addr = hand_made(|stream| async move { drop(stream) }).await;
    let e = connect_error(soon("connect", connect_ws(&ws_url(addr), Limits::default())).await);
    assert!(matches!(e, WsConnectError::Handshake(_)), "{e}");
}

/// A server that does not echo the subprotocol offered is refused.
#[tokio::test]
async fn a_server_that_drops_the_subprotocol() {
    let addr = hand_made(|stream| async move {
        // Accepts without echoing the protocol.
        let _ = tokio_tungstenite::accept_async(stream).await;
    })
    .await;
    let e = connect_error(soon("connect", connect_ws(&ws_url(addr), Limits::default())).await);
    assert!(matches!(e, WsConnectError::Handshake(_)), "{e}");
    assert!(e.to_string().contains("subprotocol"), "{e}");
}

/// An address that nothing listens on, for a test of "unreachable". Keep
/// the first of the pair until the test ends.
///
/// Elsewhere than on macOS: a socket bound there and kept bound, and never
/// listening, for as long as the returned socket lives. A port bound and let
/// go can be given to another test's server before the connect (the test then
/// sees a device); a socket that is bound and does not listen refuses the
/// connect as a free port does.
///
/// On macOS a connect to such a socket is not refused: it waits for 7.8 s and
/// times out, so there the port is one that was free a moment ago (a new one
/// is tried when a connect to it is not refused at once, because another test
/// has taken it meanwhile), and the first of the pair is `None`.
fn nobody_there() -> (Option<tokio::net::TcpSocket>, std::net::SocketAddr) {
    if cfg!(target_os = "macos") {
        for _ in 0..50 {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .expect("a free port")
                .local_addr()
                .expect("a bound address")
                .port();
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let refused =
                std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500))
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
            if refused {
                return (None, addr);
            }
        }
        panic!("no port that refuses a connect");
    }
    let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .expect("a free port");
    let addr = socket.local_addr().expect("a bound address");
    (Some(socket), addr)
}

/// Nothing listens: refused, with the OS's error kept.
#[tokio::test]
async fn connection_refused() {
    let (_nobody, addr) = nobody_there();
    let e = connect_error(soon("connect", connect_ws(&ws_url(addr), Limits::default())).await);
    match &e {
        WsConnectError::Connect(io) => assert_eq!(io.kind(), io::ErrorKind::ConnectionRefused),
        other => panic!("{other}"),
    }
    let io: io::Error = e.into();
    assert_eq!(io.kind(), io::ErrorKind::ConnectionRefused);
}

/// A server that accepts the connection and never answers: the connect
/// fails at `WS_CONNECT_TIMEOUT` (10 s), counted on the paused clock.
#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers() {
    assert_eq!(WS_CONNECT_TIMEOUT, Duration::from_secs(10));
    let addr = hand_made(|stream| async move {
        let _held = stream;
        std::future::pending::<()>().await;
    })
    .await;
    let start = tokio::time::Instant::now();
    let e = connect_error(connect_ws(&ws_url(addr), Limits::default()).await);
    assert!(matches!(e, WsConnectError::Timeout), "{e}");
    assert_eq!(start.elapsed(), WS_CONNECT_TIMEOUT);
    let io: io::Error = e.into();
    assert_eq!(io.kind(), io::ErrorKind::TimedOut);
}

/// A URL that is refused before anything is sent: `wss://` says TLS is
/// not supported; the error is the same through `mirror_ws`.
#[tokio::test]
async fn bad_urls_are_refused_at_once() {
    let e = connect_error(connect_ws("wss://127.0.0.1:1/", Limits::default()).await);
    assert!(matches!(e, WsConnectError::Url(WsUrlError::Tls)), "{e}");
    assert!(e.to_string().contains("TLS is not supported"), "{e}");
    assert!(e.to_string().contains("wss://"), "{e}");
    let e = mirror_ws("wss://127.0.0.1:1/", MirrorOptions::default()).unwrap_err();
    assert_eq!(e, WsUrlError::Tls);
    let e = connect_error(connect_ws("ws://user:pw@127.0.0.1:1/", Limits::default()).await);
    assert!(
        matches!(e, WsConnectError::Url(WsUrlError::UserInfo)),
        "{e}"
    );
}

/// A 101 that is right in every way but one, from a hand-made server that
/// completes the key exchange itself.
async fn odd_101(extra: &'static str) -> SocketAddr {
    hand_made(move |mut stream| async move {
        let head = read_head(&mut stream).await;
        let key = head
            .lines()
            .find_map(|l| {
                let (n, v) = l.split_once(':')?;
                n.eq_ignore_ascii_case("sec-websocket-key").then(|| v.trim().to_string())
            })
            .unwrap();
        let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(key.as_bytes());
        let reply = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n{extra}\r\n"
        );
        let _ = stream.write_all(reply.as_bytes()).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0u8; 64])).await;
    })
    .await
}

/// The control: the same hand-made 101 with exactly our subprotocol
/// connects, so the refusals below are for their one difference.
#[tokio::test]
async fn the_hand_made_101_is_good_with_one_protocol() {
    let addr = odd_101("Sec-WebSocket-Protocol: AES70-OCP.1\r\n").await;
    let client = soon("connect", connect_ws(&ws_url(addr), Limits::default()))
        .await
        .unwrap();
    client.close();
}

/// An extension the client never offered, a second or a wrong
/// subprotocol: RFC 6455 says the client fails the connection.
#[tokio::test]
async fn an_unoffered_extension_or_odd_protocols_are_refused() {
    for (extra, says) in [
        (
            "Sec-WebSocket-Protocol: AES70-OCP.1\r\nSec-WebSocket-Extensions: permessage-deflate\r\n",
            "permessage-deflate",
        ),
        (
            "Sec-WebSocket-Protocol: AES70-OCP.1\r\nsec-websocket-extensions: x-evil\r\n",
            "x-evil",
        ),
        (
            "Sec-WebSocket-Protocol: AES70-OCP.1\r\nSec-WebSocket-Protocol: AES70-OCP.1\r\n",
            "more than one",
        ),
        (
            "Sec-WebSocket-Protocol: AES70-OCP.1\r\nSec-WebSocket-Protocol: other\r\n",
            "more than one",
        ),
        ("Sec-WebSocket-Protocol: AES70-OCP.1, other\r\n", "subprotocol"),
    ] {
        let addr = odd_101(extra).await;
        let e = connect_error(soon("connect", connect_ws(&ws_url(addr), Limits::default())).await);
        assert!(matches!(e, WsConnectError::Handshake(_)), "{extra}: {e}");
        assert!(e.to_string().contains(says), "{extra}: {e}");
    }
}

/// Nothing a hostile server sends reaches an error as a control byte.
#[tokio::test]
async fn server_text_in_errors_is_safe() {
    for reply in [
        &b"\x1b[2J\x1b]0;pwned\x07 not http\r\n\r\n"[..],
        b"HTTP/1.1 101 \x1b[2JSwitching\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nX\x1b[31m: y\r\n\r\n",
        b"HTTP/1.1 403 \x1b[2JForbidden\r\n\r\n",
    ] {
        let addr = hand_made(move |mut stream| async move {
            read_head(&mut stream).await;
            let _ = stream.write_all(reply).await;
            let _ = stream.shutdown().await;
        })
        .await;
        let e = connect_error(soon("connect", connect_ws(&ws_url(addr), Limits::default())).await);
        for text in [e.to_string(), io::Error::from(e).to_string()] {
            assert!(
                text.chars().all(|c| (' '..='~').contains(&c)),
                "{text:?}"
            );
        }
    }
}

/// The error text does not say "cannot connect" twice.
#[tokio::test]
async fn connect_error_text_is_not_doubled() {
    let (_nobody, addr) = nobody_there();
    let e = connect_error(connect_ws(&ws_url(addr), Limits::default()).await);
    assert!(!e.to_string().contains("cannot connect"), "{e}");
}
