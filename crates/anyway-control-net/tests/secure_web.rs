// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(
    feature = "secure",
    feature = "controller",
    feature = "web",
    feature = "unstable-tungstenite"
))]

//! The secure transport inside a WebSocket, as a page uses it, end to end
//! over 127.0.0.1. A server told not to trust this machine treats the
//! tests' own connections as a stranger's on the network.

use anyway_control_client::model::{oca_gain, OcaStatus};
use anyway_control_client::{Call, Caller, Error, Limits as ClientLimits};
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo, Limits, Role as DeviceRole, Via};
use anyway_control_net::controller::{connect_stream, Client};
use anyway_control_net::device::{DeviceHandle, ListenerKind, Server};
use anyway_control_net::secure::controller::{ask_over, connect_unverified, prove_over};
use anyway_control_net::secure::trust::DeviceKey;
use anyway_control_net::secure::{Book, Memory, Mode, Role, Security};
use anyway_control_net::web::WebOptions;
use anyway_control_net::ws::{WsStream, MAX_SECURE_MESSAGE_BYTES, SECURE_SUBPROTOCOL, SUBPROTOCOL};
use futures_util::{SinkExt, StreamExt};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::Role as Side;
use tokio_tungstenite::tungstenite::{Bytes, Message};
use tokio_tungstenite::WebSocketStream;

const PATIENCE: Duration = Duration::from_secs(20);

fn key() -> DeviceKey {
    struct Sys;
    use anyway_control_net::secure::trust::rand_core::{TryCryptoRng, TryRng};
    impl TryRng for Sys {
        type Error = std::convert::Infallible;
        fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
            Ok(getrandom::u32().unwrap())
        }
        fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
            Ok(getrandom::u64().unwrap())
        }
        fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
            getrandom::fill(dst).unwrap();
            Ok(())
        }
    }
    impl TryCryptoRng for Sys {}
    DeviceKey::generate(&mut Sys)
}

struct Rig {
    web: SocketAddr,
    secure: SocketAddr,
    gain: u32,
    security: Security,
    handle: DeviceHandle,
}

async fn serve(sessions: usize) -> Rig {
    let security = Security::new("Hall rack", key(), Vec::new(), Book::default(), Memory)
        .unwrap()
        .trust_this_machine(false);
    let mut limits = Limits::default();
    limits.max_sessions = sessions;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap()
        .ono();
    let (server, handle) = Server::secured(dev, security.clone())
        .web((Ipv4Addr::LOCALHOST, 0).into(), WebOptions::default())
        .secure_tcp((Ipv4Addr::LOCALHOST, 0).into())
        .start()
        .await
        .unwrap();
    let at = |kind| server.bound().iter().find(|b| b.kind == kind).unwrap().addr;
    let (web, secure) = (at(ListenerKind::WebSocket), at(ListenerKind::Tls));
    tokio::spawn(server.run());
    Rig {
        web,
        secure,
        gain,
        security,
        handle,
    }
}

type Ws = WebSocketStream<TcpStream>;

/// A page's WebSocket: what it offered, and the head it was answered with.
async fn upgrade(at: SocketAddr, protocol: &str, origin: Option<&str>) -> Result<Ws, String> {
    let mut s = TcpStream::connect(at).await.unwrap();
    s.set_nodelay(true).unwrap();
    let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
    let head = format!(
        "GET / HTTP/1.1\r\nHost: {at}\r\n{origin}Upgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {}\r\n\
         Sec-WebSocket-Protocol: {protocol}\r\n\r\n",
        generate_key()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        match timeout(PATIENCE, s.read_u8()).await.unwrap() {
            Ok(b) => head.push(b),
            Err(_) => return Err("closed".into()),
        }
    }
    let head = String::from_utf8(head).unwrap();
    if !head.starts_with("HTTP/1.1 101 ") {
        return Err(head);
    }
    let echoed = format!("sec-websocket-protocol: {protocol}");
    assert!(
        head.to_ascii_lowercase()
            .contains(&echoed.to_ascii_lowercase()),
        "{head}"
    );
    Ok(WebSocketStream::from_raw_socket(s, Side::Client, None).await)
}

async fn open(rig: &Rig) -> Ws {
    upgrade(rig.web, SECURE_SUBPROTOCOL, None).await.unwrap()
}

async fn session(rig: &Rig, k: &DeviceKey) -> Client {
    let (tls, channel) = prove_over(WsStream::new(open(rig).await), k).await.unwrap();
    assert_eq!(channel.peer, rig.security.fingerprint());
    connect_stream(tls, ClientLimits::default())
}

/// Pairs `k` over a WebSocket, the digits typed on the device's machine.
async fn pair(rig: &Rig, k: &DeviceKey, role: Role) -> Client {
    let (tls, channel) = prove_over(WsStream::new(open(rig).await), k).await.unwrap();
    let asking = ask_over(tls, channel, "Phone", None, ClientLimits::default())
        .await
        .unwrap();
    let typed = asking.code().unwrap().to_string();
    rig.security.approve(&typed.parse().unwrap(), role).unwrap();
    let (pairing, client) = timeout(PATIENCE, asking.answer()).await.unwrap().unwrap();
    assert_eq!(pairing.confirm().0, rig.security.fingerprint());
    client
}

async fn set(c: &Client, gain: u32) -> Result<(), Error> {
    let call = Call::new(gain, oca_gain::SET_GAIN, &(-6.0f32,), |_, _| Ok(()));
    timeout(PATIENCE, c.call(call)).await.expect("no answer")
}

fn denied(r: Result<(), Error>) -> bool {
    matches!(r, Err(Error::Status(OcaStatus::PermissionDenied)))
}

/// What a page does: it reads, asks, is approved, and changes things; its
/// key brings it back; removed, it is out at once. A plain page only reads,
/// and so does one whose key nobody approved.
#[tokio::test]
async fn a_page_is_approved_and_controls() {
    let rig = serve(8).await;
    let phone = key();
    let c = pair(&rig, &phone, Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    set(&c, rig.gain).await.unwrap();
    // How it came is known to the history, and to what never tells a secure
    // session anything in clear.
    let ways = |d: &mut Device| d.grants().map(|(_, g)| (g.via, g.role)).collect::<Vec<_>>();
    let ways = rig.handle.with(ways).await.unwrap();
    assert_eq!(ways, [(Via::WebSocketTls, DeviceRole::Admin)]);

    let ws = upgrade(rig.web, SUBPROTOCOL, None).await.unwrap();
    let plain = connect_stream(WsStream::new(ws), ClientLimits::default());
    assert!(denied(set(&plain, rig.gain).await));
    assert!(denied(set(&session(&rig, &key()).await, rig.gain).await));

    let back = session(&rig, &phone).await;
    set(&back, rig.gain).await.unwrap();
    // The same key is the same controller on the secure port.
    let (tls, _) = connect_unverified(rig.secure, &phone).await.unwrap();
    let port = connect_stream(tls, ClientLimits::default());
    set(&port, rig.gain).await.unwrap();

    // Another admin, so that the first may go.
    let _other = pair(&rig, &key(), Role::Admin).await;
    rig.security.remove(&phone.fingerprint()).unwrap();
    for c in [&c, &back, &port] {
        timeout(PATIENCE, c.closed()).await.expect("still open");
    }
    assert!(denied(set(&session(&rig, &phone).await, rig.gain).await));
}

/// The origin rule stands before all of it, and an approved key is what
/// counts, not whose page it is in.
#[tokio::test]
async fn whose_page_it_is() {
    let rig = serve(8).await;
    let refused = upgrade(rig.web, SECURE_SUBPROTOCOL, Some("http://evil.example")).await;
    assert!(refused.unwrap_err().starts_with("HTTP/1.1 403 "));

    let own = format!("http://{}", rig.web);
    let ws = upgrade(rig.web, SECURE_SUBPROTOCOL, Some(&own))
        .await
        .unwrap();
    let phone = key();
    drop(pair(&rig, &phone, Role::Admin).await);
    rig.security.set_mode(Mode::Secure).unwrap();
    // Opened before the mode was changed: held to it all the same.
    let (tls, _) = prove_over(WsStream::new(ws), &key()).await.unwrap();
    let c = connect_stream(tls, ClientLimits::default());
    assert!(denied(set(&c, rig.gain).await));
    let ws = upgrade(rig.web, SECURE_SUBPROTOCOL, Some(&own))
        .await
        .unwrap();
    let (tls, _) = prove_over(WsStream::new(ws), &phone).await.unwrap();
    let c = connect_stream(tls, ClientLimits::default());
    set(&c, rig.gain).await.unwrap();
}

/// The strict mode closes the web port to the network, page and all, as
/// before: whoever is approved has the secure port.
#[tokio::test]
async fn the_strict_mode_has_no_page() {
    let rig = serve(8).await;
    let phone = key();
    let c = pair(&rig, &phone, Role::Admin).await;
    rig.security.set_mode(Mode::SecureStrict).unwrap();
    // A session that is open and approved goes on.
    set(&c, rig.gain).await.unwrap();
    assert!(upgrade(rig.web, SECURE_SUBPROTOCOL, None).await.is_err());
    let (tls, _) = connect_unverified(rig.secure, &phone).await.unwrap();
    let c = connect_stream(tls, ClientLimits::default());
    set(&c, rig.gain).await.unwrap();
}

/// Relays between a TLS client's bytes and a WebSocket, each message at
/// most so long: how the bytes are cut into messages means nothing.
#[tokio::test]
async fn messages_are_cut_anywhere() {
    let rig = serve(8).await;
    for cut in [1, 7, 4096, MAX_SECURE_MESSAGE_BYTES] {
        let ws = open(&rig).await;
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let (mut out, mut inn) = ws.split();
            let (mut from, mut to) = tokio::io::split(theirs);
            let up = async {
                let mut buf = vec![0; 65_536];
                while let Ok(n @ 1..) = from.read(&mut buf).await {
                    for part in buf[..n].chunks(cut) {
                        let part = Bytes::copy_from_slice(part);
                        if out.send(Message::Binary(part)).await.is_err() {
                            return;
                        }
                    }
                    // An empty one and a ping between mean nothing.
                    let _ = out.send(Message::Binary(Bytes::new())).await;
                    let _ = out.send(Message::Ping(Bytes::new())).await;
                }
            };
            let down = async {
                while let Some(Ok(m)) = inn.next().await {
                    if let Message::Binary(b) = m {
                        if to.write_all(&b).await.is_err() {
                            return;
                        }
                    }
                }
            };
            tokio::join!(up, down);
        });
        let (tls, _) = prove_over(ours, &key()).await.unwrap();
        let c = connect_stream(tls, ClientLimits::default());
        set(&c, rig.gain).await.unwrap();
    }
}

/// How a WebSocket ends: nothing but the end of the stream, or a close
/// frame's code.
async fn end(ws: &mut Ws) -> Option<CloseCode> {
    loop {
        match timeout(PATIENCE, ws.next()).await.expect("still open") {
            Some(Ok(Message::Close(frame))) => return frame.map(|f| f.code),
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return None,
        }
    }
}

/// What is not a handshake is closed at once, and what is not whole after a
/// second; a session is never made of either.
#[tokio::test]
async fn what_is_no_handshake_is_closed() {
    let rig = serve(8).await;
    let mut long = vec![0x16, 3, 1, 0x10, 1];
    long.resize(6000, 0);
    let mut nonsense = vec![0x16, 3, 1, 1, 0];
    nonsense.resize(5 + 256, 7);
    for (what, message) in [
        (
            "plain OCP.1",
            Message::Binary(b"\x3b\x00\x01\x00\x00\x00\x09\x04"[..].into()),
        ),
        ("too long a first record", Message::Binary(long.into())),
        ("a record of nonsense", Message::Binary(nonsense.into())),
        ("text", Message::Text("hello".into())),
        ("a close", Message::Close(None)),
    ] {
        let mut ws = open(&rig).await;
        let from = Instant::now();
        let _ = ws.send(message).await;
        end(&mut ws).await;
        assert!(from.elapsed() < Duration::from_millis(700), "{what}");
    }
    for start in [&[][..], &[0x16], &[0x16, 3, 1, 1, 0, 1, 2]] {
        let mut ws = open(&rig).await;
        let from = Instant::now();
        // Bytes that go on coming do not help it.
        for b in start {
            ws.send(Message::Binary(vec![*b].into())).await.unwrap();
            sleep(Duration::from_millis(20)).await;
        }
        end(&mut ws).await;
        let took = from.elapsed();
        assert!(took > Duration::from_millis(900), "{took:?}");
        assert!(took < Duration::from_millis(2500), "{took:?}");
    }
    set(&session(&rig, &key()).await, rig.gain).await.unwrap();
}

/// Pings, which the server would have to answer, and empty messages: a few
/// while it is no session, then it is closed. A session may send them as it
/// likes.
#[tokio::test]
async fn frames_with_nothing_in_them_do_not_wait() {
    let rig = serve(8).await;
    for message in [
        Message::Ping(Bytes::new()),
        Message::Pong(Bytes::new()),
        Message::Binary(Bytes::new()),
    ] {
        for (many, stays) in [(8, true), (9, false)] {
            let mut ws = open(&rig).await;
            let from = Instant::now();
            for _ in 0..many {
                let _ = ws.send(message.clone()).await;
            }
            if stays {
                // Its first message is waited for as before.
                prove_over(WsStream::new(ws), &key()).await.unwrap();
            } else {
                end(&mut ws).await;
                assert!(from.elapsed() < Duration::from_millis(700), "{message:?}");
            }
        }
    }
    // In the handshake too: the first message and then pings.
    let mut ws = open(&rig).await;
    let from = Instant::now();
    let mut lent = Lent(&mut ws);
    // Only begun: what answers it is not read.
    let _ = timeout(Duration::ZERO, prove_over(&mut lent, &key())).await;
    for _ in 0..20 {
        let _ = ws.send(Message::Ping(Bytes::new())).await;
    }
    end(&mut ws).await;
    assert!(
        from.elapsed() < Duration::from_secs(2),
        "{:?}",
        from.elapsed()
    );

    // A session has what any WebSocket has.
    let ws = open(&rig).await;
    let (mut out, inn) = ws.split();
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (mut from, mut to) = tokio::io::split(theirs);
    tokio::spawn(async move {
        let mut inn = inn;
        while let Some(Ok(m)) = inn.next().await {
            if let Message::Binary(b) = m {
                let _ = to.write_all(&b).await;
            }
        }
    });
    let (tell, mut told) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        let mut buf = vec![0; 4096];
        loop {
            tokio::select! {
                n = from.read(&mut buf) => match n {
                    Ok(n @ 1..) => {
                        let part = Bytes::copy_from_slice(&buf[..n]);
                        let _ = out.send(Message::Binary(part)).await;
                    }
                    _ => return,
                },
                Some(pings) = told.recv() => for _ in 0..pings {
                    let _ = out.send(Message::Ping(Bytes::new())).await;
                },
            }
        }
    });
    let (tls, _) = prove_over(ours, &key()).await.unwrap();
    let c = connect_stream(tls, ClientLimits::default());
    set(&c, rig.gain).await.unwrap();
    tell.send(50).await.unwrap();
    sleep(Duration::from_millis(100)).await;
    set(&c, rig.gain).await.unwrap();
    tell.send(100).await.unwrap();
    timeout(PATIENCE, c.closed()).await.expect("still open");
}

/// What a WebSocket may hold before anybody knows who it is: a message of
/// 20 KiB, where a plain one may have 64.
#[tokio::test]
async fn a_message_has_room_for_a_record() {
    let rig = serve(8).await;
    let mut ws = open(&rig).await;
    let long = vec![0x16; MAX_SECURE_MESSAGE_BYTES + 1];
    ws.send(Message::Binary(long.into())).await.unwrap();
    assert_eq!(end(&mut ws).await, None, "closed with no session");
    // The frame's head is enough: its bytes are not waited for.
    let mut s = open(&rig).await;
    let head = [0x82, 0xff, 0, 0, 0, 0, 0, 0, 0x80, 0, 0, 0, 0, 0];
    let from = Instant::now();
    s.get_mut().write_all(&head).await.unwrap();
    end(&mut s).await;
    assert!(from.elapsed() < Duration::from_millis(700));
}

/// The mode is turned strict while a WebSocket waits, or runs its
/// handshake: it is closed, as the plain ones are and as one that comes now.
#[tokio::test]
async fn who_waits_when_the_mode_turns_strict_is_closed() {
    let rig = serve(8).await;
    let _admin = pair(&rig, &key(), Role::Admin).await;
    let mut waits = open(&rig).await;
    let mut runs = open(&rig).await;
    // Its first message only: what answers that is left.
    let mut lent = Lent(&mut runs);
    let _ = timeout(Duration::ZERO, prove_over(&mut lent, &key())).await;
    sleep(Duration::from_millis(50)).await;
    let port = TcpStream::connect(rig.secure).await.unwrap();
    rig.security.set_mode(Mode::SecureStrict).unwrap();
    let from = Instant::now();
    end(&mut waits).await;
    end(&mut runs).await;
    assert!(
        from.elapsed() < Duration::from_millis(500),
        "{:?}",
        from.elapsed()
    );
    // The secure port's are not touched.
    let (tls, _) = prove_over(port, &key()).await.unwrap();
    drop(tls);
}

/// What a host's policy calls the way a secure session came changes nothing:
/// it can ask to pair, and is known for what it is.
#[tokio::test]
async fn a_policy_does_not_say_which_way_it_came() {
    for named in [Via::WebSocket, Via::Tcp, Via::Other] {
        let security = Security::new("Rack", key(), Vec::new(), Book::default(), Memory);
        let security = security.unwrap().trust_this_machine(false);
        let dev = Device::new(DeviceInfo::default(), Limits::default());
        let (server, handle) = Server::secured(dev, security)
            .web((Ipv4Addr::LOCALHOST, 0).into(), WebOptions::default())
            .secure_tcp((Ipv4Addr::LOCALHOST, 0).into())
            .admission_policy(move |a| {
                let mut grant = a.grant(anyway_control_device::Access::Full);
                grant.via = named;
                grant
            })
            .start()
            .await
            .unwrap();
        let at = |kind| server.bound().iter().find(|b| b.kind == kind).unwrap().addr;
        let (web, secure) = (at(ListenerKind::WebSocket), at(ListenerKind::Tls));
        tokio::spawn(server.run());
        let ws = upgrade(web, SECURE_SUBPROTOCOL, None).await.unwrap();
        let (tls, channel) = prove_over(WsStream::new(ws), &key()).await.unwrap();
        let page = ask_over(tls, channel, "Phone", None, ClientLimits::default()).await;
        let (tls, channel) = connect_unverified(secure, &key()).await.unwrap();
        let port = ask_over(tls, channel, "Laptop", None, ClientLimits::default()).await;
        assert!(page.is_ok() && port.is_ok(), "{named:?}");
        let ways = |d: &mut Device| d.grants().map(|(_, g)| g.via).collect::<Vec<_>>();
        let ways = handle.with(ways).await.unwrap();
        assert_eq!(ways, [Via::WebSocketTls, Via::Tls], "{named:?}");
    }
}

/// WebSockets and the secure port's connections share the places: one
/// address has 40 to wait in, however it comes, and who says nothing keeps
/// nobody out on either.
#[tokio::test]
async fn both_ways_in_share_the_places() {
    let rig = serve(8).await;
    let mut tcp = Vec::new();
    for _ in 0..40 {
        tcp.push(TcpStream::connect(rig.secure).await.unwrap());
    }
    sleep(Duration::from_millis(100)).await;
    let from = Instant::now();
    let mut idle = Vec::new();
    for _ in 0..30 {
        idle.push(open(&rig).await);
    }
    sleep(Duration::from_millis(50)).await;
    let mut gone = 0;
    for s in &mut tcp {
        let mut byte = [0];
        let closed = timeout(Duration::from_millis(1), s.read(&mut byte)).await;
        gone += usize::from(closed.is_ok());
    }
    // Before their second was up.
    assert!(
        from.elapsed() < Duration::from_millis(850),
        "too slow to say"
    );
    assert_eq!(gone, 30);
    prove_over(WsStream::new(open(&rig).await), &key())
        .await
        .unwrap();
    connect_unverified(rig.secure, &key()).await.unwrap();
}

/// With no session free a page is told so: 1013, try again later.
#[tokio::test]
async fn no_session_free_is_said() {
    let rig = serve(1).await;
    // An approved admin's is not taken from it.
    let _admin = pair(&rig, &key(), Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let mut ws = open(&rig).await;
    // The WebSocket is wanted after the TLS session: a stream that lends it.
    {
        let (tls, _) = prove_over(Lent(&mut ws), &key()).await.unwrap();
        drop(tls);
    }
    let code = end(&mut ws).await;
    assert_eq!(code, Some(CloseCode::Again));
}

/// A client's WebSocket as bytes, lent.
struct Lent<'a>(&'a mut Ws);

impl tokio::io::AsyncRead for Lent<'_> {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use std::task::Poll;
        match self.get_mut().0.poll_next_unpin(cx) {
            Poll::Ready(Some(Ok(Message::Binary(b)))) => {
                buf.put_slice(&b);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Some(Ok(_))) => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Poll::Ready(_) => Poll::Ready(Ok(())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl tokio::io::AsyncWrite for Lent<'_> {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let ws = &mut *self.get_mut().0;
        std::task::ready!(ws.poll_ready_unpin(cx)).map_err(std::io::Error::other)?;
        ws.start_send_unpin(Message::Binary(Bytes::copy_from_slice(buf)))
            .map_err(std::io::Error::other)?;
        std::task::Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.get_mut()
            .0
            .poll_flush_unpin(cx)
            .map_err(std::io::Error::other)
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

/// Pages from ever new addresses that ask for a secure session and never
/// finish: a controller approved before has places of its own, by the web
/// port and by the secure one, and the sessions open are served.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_flood_of_pages_leaves_the_approved_their_places() {
    let rig = serve(8).await;
    let phone = key();
    let c = pair(&rig, &phone, Role::Admin).await;
    let to = rig.web;
    let mut floods = Vec::new();
    for from in 1..=8u8 {
        floods.push(tokio::spawn(async move {
            let mut held = std::collections::VecDeque::new();
            for n in 0..=u32::MAX {
                let s = tokio::net::TcpSocket::new_v4().unwrap();
                let address = Ipv4Addr::new(127, from, (n >> 8) as u8, n as u8);
                s.bind((address, 0).into()).unwrap();
                let Ok(mut s) = s.connect(to).await else {
                    continue;
                };
                let head = format!(
                    "GET / HTTP/1.1\r\nHost: {to}\r\nUpgrade: websocket\r\n\
                     Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
                     Sec-WebSocket-Key: {}\r\nSec-WebSocket-Protocol: {SECURE_SUBPROTOCOL}\r\n\r\n",
                    generate_key()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.read(&mut [0; 512]).await;
                let mut ws = WebSocketStream::from_raw_socket(s, Side::Client, None).await;
                if n % 2 == 0 {
                    let start = Message::Binary(vec![0x16, 3, 1, 1, 0].into());
                    let _ = ws.send(start).await;
                }
                held.push_back(ws);
                if held.len() > 50 {
                    held.pop_front();
                }
            }
        }));
    }
    sleep(Duration::from_millis(500)).await;
    for _ in 0..20 {
        connect_unverified(rig.secure, &phone).await.unwrap();
        prove_over(WsStream::new(open(&rig).await), &phone)
            .await
            .unwrap();
        set(&c, rig.gain).await.unwrap();
    }
    assert!(!floods.iter().any(|f| f.is_finished()));
    floods.iter().for_each(|f| f.abort());
}
