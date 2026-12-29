// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

// The browser's side here is a WsStream in the client role, which only
// the unstable WsStream::new makes.
#![cfg(all(
    feature = "web",
    feature = "controller",
    feature = "unstable-tungstenite"
))]

//! The device server's web listener on loopback: the page's files, a
//! tokio-tungstenite client upgrading to OCP.1 and run by the controller
//! client of this crate (identity, a subscription), the session table
//! shared with TCP, the bound on handshakes, the port reported and the
//! fallback port. Real time throughout.

use anyway_control_client::generated::events::oca_gain;
use anyway_control_client::generated::{OcaDeviceManagerProxy, OcaGainProxy};
use anyway_control_client::Limits;
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo, Handle};
use anyway_control_net::controller::{connect_stream, Client};
use anyway_control_net::device::{Bound, DeviceHandle, ListenerKind, Server};
use anyway_control_net::web::{File, OriginList, StreamSource, Streamed, WebOptions};
use anyway_control_net::ws::{WsStream, SUBPROTOCOL};
use futures_util::StreamExt;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{client_async, WebSocketStream};

/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);

async fn soon<T>(what: &str, fut: impl Future<Output = T>) -> T {
    timeout(PATIENCE, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: no outcome in time"))
}

static PAGE: &[u8] = b"<!doctype html><title>Amp 1</title><script src=app.js></script>";
static FILES: &[File] = &[File::new("/index.html", "text/html; charset=utf-8", PAGE)];

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

/// "Amp 1", one gain, with a TCP and a web listener, running.
async fn amp(
    limits: anyway_control_device::Limits,
) -> (DeviceHandle, Handle<Gain>, SocketAddr, SocketAddr) {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let mut device = Device::new(info, limits);
    let gain = device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .tcp(loopback())
        .web(loopback(), WebOptions::new(FILES))
        .start()
        .await
        .unwrap();
    let bound = server.bound().to_vec();
    assert_eq!(bound.len(), 2);
    assert_eq!(bound[0].kind, ListenerKind::Tcp);
    assert_eq!(bound[1].kind, ListenerKind::WebSocket);
    assert_ne!(bound[1].addr.port(), 0);
    tokio::spawn(server.run());
    (handle, gain, bound[0].addr, bound[1].addr)
}

/// A WebSocket to `addr`, as a browser page from `origin` opens it.
async fn websocket(addr: SocketAddr, origin: &str) -> WebSocketStream<TcpStream> {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut request = format!("ws://{addr}/").into_client_request().unwrap();
    let h = request.headers_mut();
    h.insert("origin", HeaderValue::from_str(origin).unwrap());
    h.insert(
        "sec-websocket-protocol",
        HeaderValue::from_static(SUBPROTOCOL),
    );
    let (ws, response) = soon("handshake", client_async(request, tcp)).await.unwrap();
    assert_eq!(response.status(), 101);
    assert_eq!(response.headers()["sec-websocket-protocol"], SUBPROTOCOL);
    ws
}

async fn sessions_open(handle: &DeviceHandle) -> usize {
    handle.with(|d| d.sessions_open()).await.unwrap()
}

/// Waits until the device has `n` sessions open.
async fn until_sessions(handle: &DeviceHandle, n: usize) {
    soon("sessions", async {
        while sessions_open(handle).await != n {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// One raw HTTP exchange: the whole answer, to the server's close.
async fn http(addr: SocketAddr, request: &str) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    soon("answer", s.read_to_end(&mut out)).await.unwrap();
    String::from_utf8(out).unwrap()
}

/// The page, then OCP.1 over WebSocket from it: the device's identity, a
/// gain set, a subscription's notifications.
#[tokio::test]
async fn a_page_then_its_websocket() {
    let (handle, gain, _, web) = amp(anyway_control_device::Limits::default()).await;

    let answer = http(web, &format!("GET / HTTP/1.1\r\nHost: {web}\r\n\r\n")).await;
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    assert!(answer.ends_with(std::str::from_utf8(PAGE).unwrap()));
    assert!(answer.contains("\r\nConnection: close\r\n"));
    let answer = http(web, "GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");

    let ws = websocket(web, &format!("http://{web}")).await;
    let client: Client = connect_stream(WsStream::new(ws), Limits::default());
    let manager: OcaDeviceManagerProxy<Client> = client.object(1);
    assert_eq!(
        soon("name", manager.get_device_name()).await.unwrap(),
        "Amp 1"
    );
    let proxy: OcaGainProxy<Client> = client.object(gain.ono());
    soon("set", proxy.set_gain(-6.0)).await.unwrap();
    assert_eq!(soon("get", proxy.get_gain()).await.unwrap().0, -6.0);
    assert_eq!(sessions_open(&handle).await, 1);

    let mut watch = soon(
        "watch",
        client.watch_property(gain.ono(), oca_gain::gain_changed),
    )
    .await
    .unwrap();
    let value = |i: usize| -70.0 + i as f32 * 0.5;
    handle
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
    client.close();
    until_sessions(&handle, 0).await;
}

/// WebSocket and TCP sessions share the one table: with room for one, a
/// TCP session keeps a WebSocket out and the other way round.
#[tokio::test]
async fn one_session_table_for_tcp_and_websocket() {
    let mut limits = anyway_control_device::Limits::default();
    limits.max_sessions = 1;
    limits.min_idle_evict_ms = 3_600_000;
    let (handle, _, tcp, web) = amp(limits).await;

    let held = TcpStream::connect(tcp).await.unwrap();
    until_sessions(&handle, 1).await;
    // The handshake succeeds; then the device has no seat: closed with
    // 1013, try again later.
    let mut ws = websocket(web, &format!("http://{web}")).await;
    match soon("close", ws.next()).await {
        Some(Ok(Message::Close(Some(f)))) => assert_eq!(u16::from(f.code), 1013),
        other => panic!("{other:?}"),
    }
    assert_eq!(sessions_open(&handle).await, 1);
    drop(held);
    until_sessions(&handle, 0).await;

    let ws = websocket(web, &format!("http://{web}")).await;
    until_sessions(&handle, 1).await;
    let mut refused = TcpStream::connect(tcp).await.unwrap();
    let mut buf = [0u8; 16];
    assert_eq!(
        soon("refused", refused.read(&mut buf)).await.unwrap_or(0),
        0
    );
    assert_eq!(sessions_open(&handle).await, 1);
    drop(ws);
    until_sessions(&handle, 0).await;
}

/// A TCP connection to `addr` from the loopback address `from` (always
/// `Some`; see [`second_address`] before using one other than 127.0.0.1).
async fn connect_from(from: [u8; 4], addr: SocketAddr) -> Option<TcpStream> {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(SocketAddr::from((from, 0))).unwrap();
    Some(socket.connect(addr).await.unwrap())
}

/// 127.0.0.2, when this system can bind a socket to it and connect from it
/// to 127.0.0.1 (Linux has all of 127/8 on loopback; macOS has only
/// 127.0.0.1 unless aliased). Probed once per test.
/// `AES70_TEST_ONE_LOOPBACK=1` acts as if there were none, to run here the
/// path macOS takes.
async fn second_address() -> Option<[u8; 4]> {
    if std::env::var_os("AES70_TEST_ONE_LOOPBACK").is_some() {
        return None;
    }
    let listener = tokio::net::TcpListener::bind(loopback()).await.unwrap();
    let to = listener.local_addr().unwrap();
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(SocketAddr::from(([127, 0, 0, 2], 0))).ok()?;
    let (connected, accepted) = tokio::join!(
        timeout(Duration::from_secs(5), socket.connect(to)),
        timeout(Duration::from_secs(5), listener.accept()),
    );
    let ok = matches!(connected, Ok(Ok(_)))
        && matches!(&accepted, Ok(Ok((_, from))) if from.ip() == Ipv4Addr::new(127, 0, 0, 2));
    ok.then_some([127, 0, 0, 2])
}

/// Says, on the test's output, what this system could not test.
fn not_tested(what: &str) {
    println!("NOT TESTED here (no second loopback address, 127.0.0.2): {what}");
}

/// A GET of the page from `from`: the time to the whole answer, `None`
/// when closed unanswered or reset.
async fn timed_get(from: [u8; 4], addr: SocketAddr) -> Option<Duration> {
    let started = tokio::time::Instant::now();
    let mut s = connect_from(from, addr).await?;
    s.write_all(format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .await
        .ok()?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.ok()?;
    out.starts_with(b"HTTP/1.1 200 ").then(|| started.elapsed())
}

/// Opens a silent connection from `from` every 20 ms, keeping them, until
/// `stop`.
fn silent_flood(
    from: [u8; 4],
    addr: SocketAddr,
    stop: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<usize> {
    tokio::spawn(async move {
        let mut held = Vec::new();
        while !*stop.borrow() {
            if let Some(s) = connect_from(from, addr).await {
                held.push(s);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        held.len()
    })
}

/// 20 GETs from `from`, one every 100 ms, while a silent flood comes from
/// 127.0.0.1: how many were answered within 1 s, and the slowest.
async fn gets_under_flood(from: [u8; 4]) -> (usize, Duration) {
    let (_, _, _, web) = amp(anyway_control_device::Limits::default()).await;
    let (stop_tx, stop) = tokio::sync::watch::channel(false);
    let flood = silent_flood([127, 0, 0, 1], web, stop);
    // Let the flood fill what it can first.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut answered = 0;
    let mut slowest = Duration::ZERO;
    for _ in 0..20 {
        if let Ok(Some(t)) = timeout(Duration::from_secs(1), timed_get(from, web)).await {
            answered += 1;
            slowest = slowest.max(t);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stop_tx.send(true).unwrap();
    let opened = flood.await.unwrap();
    println!("from {from:?}: {answered} of 20 answered within 1 s (slowest {slowest:?}); {opened} silent connections opened");
    (answered, slowest)
}

/// The reviewer's attack: a silent connection every 20 ms from one
/// address. GETs from another address are answered.
#[tokio::test]
async fn a_silent_flood_does_not_starve_another_address() {
    let from = match second_address().await {
        Some(a) => a,
        None => {
            not_tested("GETs from another address than the flood's (they come from its own)");
            [127, 0, 0, 1]
        }
    };
    let (answered, _) = gets_under_flood(from).await;
    assert!(answered >= 19, "{answered} of 20");
}

/// The same attack, the GETs from the attacker's own address: each new
/// connection from it evicts its oldest that has sent no whole head, and
/// a GET sends its head at once, so it is not the one evicted.
#[tokio::test]
async fn a_silent_flood_from_the_same_address() {
    let (answered, _) = gets_under_flood([127, 0, 0, 1]).await;
    assert!(answered >= 19, "{answered} of 20");
}

/// Past `max_headless_per_address` connections from one address that have
/// sent no whole head, its oldest such (past its grace) is closed for the
/// newcomer.
#[tokio::test]
async fn one_address_holds_at_most_4_silent() {
    let (_, _, _, web) = amp(anyway_control_device::Limits::default()).await;
    let mut held = Vec::new();
    for _ in 0..anyway_control_net::web::MAX_HEADLESS_PER_ADDRESS + 1 {
        held.push(TcpStream::connect(web).await.unwrap());
        tokio::time::sleep(anyway_control_net::web::HEADLESS_GRACE + Duration::from_millis(20))
            .await;
    }
    let mut buf = [0u8; 1];
    // The first is closed, unanswered.
    assert_eq!(
        soon("evicted", held[0].read(&mut buf)).await.unwrap_or(0),
        0
    );
    // The others are still open.
    for s in &mut held[1..] {
        assert!(timeout(Duration::from_millis(200), s.read(&mut buf))
            .await
            .is_err());
    }
}

/// A big file, leaked to be 'static: 8 MiB, more than the system's socket
/// buffers hold, so a client that never reads holds its answer open.
fn big_files() -> &'static [File] {
    let bytes: &'static [u8] = Box::leak(vec![b'x'; 8 << 20].into_boxed_slice());
    Box::leak(Box::new([
        File::new("/index.html", "text/html; charset=utf-8", PAGE),
        File::new("/big.bin", "application/octet-stream", bytes),
    ]))
}

/// A web server on loopback with `options`.
async fn web_with(options: WebOptions) -> SocketAddr {
    let device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let (server, _) = Server::open_to_everyone(device)
        .web(loopback(), options)
        .start()
        .await
        .unwrap();
    let addr = server.bound()[0].addr;
    tokio::spawn(server.run());
    addr
}

/// A GET of the big file from `from`, never read.
async fn never_reading(from: [u8; 4], addr: SocketAddr) -> Option<TcpStream> {
    let mut s = connect_from(from, addr).await?;
    s.write_all(format!("GET /big.bin HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    Some(s)
}

/// 8 clients that never read a big file do not block a GET from another
/// address: they hold 8 of the 16 places. (Without a second address: 7,
/// and the GET from their own, under its bound of 8 being answered.)
#[tokio::test]
async fn never_reading_file_clients_do_not_block_a_get() {
    let web = web_with(WebOptions::new(big_files())).await;
    let (readers, from) = match second_address().await {
        Some(a) => (8, a),
        None => {
            not_tested("a GET from another address beside 8 never-reading clients (7, and a GET from their own)");
            (7, [127, 0, 0, 1])
        }
    };
    let mut held = Vec::new();
    for _ in 0..readers {
        held.push(never_reading([127, 0, 0, 1], web).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = timeout(Duration::from_secs(1), timed_get(from, web))
        .await
        .expect("the GET waited past 1 s")
        .expect("the GET was not answered");
    println!("{readers} never-reading file clients: a GET answered in {t:?}");
}

/// When every place is taken by a connection being answered, a new one is
/// not accepted and dropped: it waits in the system's backlog and is
/// served when a place frees (here: an answer's time is up).
#[tokio::test]
async fn a_full_pool_waits_instead_of_dropping() {
    let mut options = WebOptions::new(big_files());
    options.max_handshakes = 2;
    options.response_timeout = Duration::from_secs(1);
    let web = web_with(options).await;
    // One address throughout: it needs none other.
    let mut held = Vec::new();
    for _ in 0..2 {
        held.push(never_reading([127, 0, 0, 1], web).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = soon("waiting GET", timed_get([127, 0, 0, 1], web))
        .await
        .expect("the waiting GET was dropped");
    println!("pool of 2 held by never-reading clients: a GET answered after {t:?}");
    assert!(t >= Duration::from_millis(500), "{t:?}: it did not wait");
    assert!(t < Duration::from_secs(3), "{t:?}");
}

/// Reads `s` to its end slowly (64 KiB, then 5 ms), as a slow link: the
/// status line and whether it was all of `want` bytes of body or more.
async fn slow_read(mut s: TcpStream) -> (String, usize) {
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        match s.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let line = out
        .split(|&b| b == b'\r')
        .next()
        .map(|l| String::from_utf8_lossy(l).into_owned())
        .unwrap_or_default();
    (line, out.len())
}

/// The whole answer to `request` from `from`, as text up to its body.
async fn ask_from(from: [u8; 4], addr: SocketAddr, request: &str) -> Option<String> {
    let mut s = connect_from(from, addr).await?;
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out).await;
    let end = out
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(out.len());
    Some(String::from_utf8_lossy(&out[..end]).into_owned())
}

/// A browser's page load from one address: 2 idle preconnects, then 6
/// GETs at once, two of them for a big file read slowly. Every GET is
/// answered 200: a newcomer is never closed for its address's connections
/// being answered.
#[tokio::test]
async fn a_page_load_from_one_browser() {
    let web = web_with(WebOptions::new(big_files())).await;
    let _preconnects = [
        TcpStream::connect(web).await.unwrap(),
        TcpStream::connect(web).await.unwrap(),
    ];
    let mut gets = Vec::new();
    for i in 0..6 {
        let path = if i < 2 { "/big.bin" } else { "/index.html" };
        gets.push(tokio::spawn(async move {
            let mut s = TcpStream::connect(web).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {web}\r\n\r\n").as_bytes())
                .await
                .unwrap();
            (path, slow_read(s).await)
        }));
    }
    for g in gets {
        let (path, (line, len)) = soon("a GET of the page load", g).await.unwrap();
        println!("page load: {path}: {line:?}, {len} B");
        assert_eq!(line, "HTTP/1.1 200 OK", "{path}");
        if path == "/big.bin" {
            assert!(len > 8 << 20, "{path}: {len} B");
        }
    }
}

/// Past 8 connections of one address being answered, one more whose head
/// has come is answered 503 with Retry-After at once, a GET or an upgrade;
/// another address is served meanwhile.
#[tokio::test]
async fn the_ninth_answer_of_one_address_is_503() {
    let web = web_with(WebOptions::new(big_files())).await;
    let mut held = Vec::new();
    for _ in 0..anyway_control_net::web::MAX_ANSWERING_PER_ADDRESS {
        held.push(never_reading([127, 0, 0, 1], web).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let get = format!("GET / HTTP/1.1\r\nHost: {web}\r\n\r\n");
    let head = soon("the ninth", ask_from([127, 0, 0, 1], web, &get))
        .await
        .unwrap();
    println!("ninth GET from the same address: {head:?}");
    assert!(
        head.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "{head}"
    );
    let lower = head.to_ascii_lowercase();
    for h in [
        "retry-after: 1",
        "connection: close",
        "x-content-type-options: nosniff",
        "referrer-policy: no-referrer",
        "cross-origin-resource-policy: same-origin",
    ] {
        assert!(lower.contains(h), "{h}: {head}");
    }
    let upgrade = format!(
        "GET / HTTP/1.1\r\nHost: {web}\r\nOrigin: http://{web}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    let head = soon("an upgrade", ask_from([127, 0, 0, 1], web, &upgrade))
        .await
        .unwrap();
    assert!(head.starts_with("HTTP/1.1 503 "), "upgrade: {head}");
    match second_address().await {
        None => not_tested("a GET from another address beside 8 downloads from one"),
        Some(other) => match timeout(Duration::from_secs(1), timed_get(other, web)).await {
            Ok(Some(t)) => println!("another address beside 8 downloads: 200 in {t:?}"),
            Ok(None) => panic!("another address was not answered"),
            Err(_) => panic!("another address waited past 1 s"),
        },
    }
    drop(held);
}

/// A burst of 200 silent connections from one address at once (all
/// within their grace): another address's GET is still answered, a
/// silent connection of the burst's address closed for it.
#[tokio::test]
async fn a_silent_burst_does_not_starve_another_address() {
    let (_, _, _, web) = amp(anyway_control_device::Limits::default()).await;
    let from = match second_address().await {
        Some(a) => a,
        None => {
            not_tested("a GET from another address than the burst's (it comes from its own)");
            [127, 0, 0, 1]
        }
    };
    let mut burst = Vec::new();
    for _ in 0..200 {
        burst.push(TcpStream::connect(web).await.unwrap());
    }
    let t = timeout(Duration::from_secs(1), timed_get(from, web))
        .await
        .expect("waited past 1 s")
        .expect("not answered");
    println!("200 silent at once from one address: another's GET in {t:?}");
    drop(burst);
}

/// The whole answer a plain client gets to a GET of `/` from `from`: its
/// status line, its head, whether its body was all there.
async fn whole_answer(from: [u8; 4], addr: SocketAddr) -> (String, String, bool) {
    let mut s = connect_from(from, addr).await.unwrap();
    s.write_all(format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out).await;
    let end = out.windows(4).position(|w| w == b"\r\n\r\n");
    let Some(end) = end else {
        return (
            String::new(),
            String::from_utf8_lossy(&out).into_owned(),
            false,
        );
    };
    let head = String::from_utf8_lossy(&out[..end]).into_owned();
    let length = head.lines().find_map(|l| {
        l.to_ascii_lowercase()
            .strip_prefix("content-length: ")
            .map(|v| v.trim().parse::<usize>().unwrap())
    });
    let whole = length == Some(out.len() - end - 4);
    (head.lines().next().unwrap_or("").to_string(), head, whole)
}

/// A flood of refusals from one address: 8 never-reading downloads hold its
/// 8 answers, then a new connection every 20 ms sends a GET head and 100
/// bytes more, and neither reads nor closes. Each gets its 503 at once and
/// gives its place back: another address's GETs are each answered within
/// 1 s (connect and answer), and a plain client of the flooding address
/// still gets a whole 503.
#[tokio::test]
async fn a_flood_of_refusals_displaces_only_itself() {
    let web = web_with(WebOptions::new(big_files())).await;
    let mut downloads = Vec::new();
    for _ in 0..anyway_control_net::web::MAX_ANSWERING_PER_ADDRESS {
        downloads.push(never_reading([127, 0, 0, 1], web).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (stop_tx, stop) = tokio::sync::watch::channel(false);
    let flood = tokio::spawn(async move {
        let mut held = Vec::new();
        let mut request = format!("GET / HTTP/1.1\r\nHost: {web}\r\n\r\n").into_bytes();
        request.extend_from_slice(&[b'x'; 100]);
        while !*stop.borrow() {
            let mut s = TcpStream::connect(web).await.unwrap();
            let _ = s.write_all(&request).await;
            held.push(s);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        held.len()
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    match second_address().await {
        None => {
            not_tested("GETs from another address during a flood of refusals");
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Some(other) => {
            let mut answered = 0;
            let mut slowest = Duration::ZERO;
            for _ in 0..20 {
                if let Ok(Some(t)) = timeout(Duration::from_secs(1), timed_get(other, web)).await {
                    answered += 1;
                    slowest = slowest.max(t);
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            println!("flood of refusals: {answered} of 20 GETs from another address within 1 s (slowest {slowest:?})");
            assert_eq!(answered, 20, "slowest {slowest:?}");
        }
    }
    let (line, head, whole) = soon("a plain 503", whole_answer([127, 0, 0, 1], web)).await;
    assert_eq!(line, "HTTP/1.1 503 Service Unavailable", "{head}");
    assert!(
        head.to_ascii_lowercase().contains("retry-after: 1"),
        "{head}"
    );
    assert!(whole, "{head}");
    stop_tx.send(true).unwrap();
    let opened = flood.await.unwrap();
    println!("flood of refusals: {opened} connections opened by the flood");
    drop(downloads);
}

/// A listener on 127.0.0.1 at a port an OCP.1 WebSocket listener may use
/// (AES70-3-2024 8.4.3.4.1).
fn in_range() -> std::net::TcpListener {
    anyway_control_net::device::DYNAMIC_PORTS
        .rev()
        .find_map(|port| std::net::TcpListener::bind(("127.0.0.1", port)).ok())
        .expect("a free port in 49152 to 65535")
}

/// AES70-3-2024 8.4.3.4.1: an OCP.1 WebSocket listener uses 80 or 49152
/// to 65535; port 0 binds one of the range. A private listener (a page's
/// own, never announced) may use any port, and says so in `bound`.
#[tokio::test]
async fn web_ports_are_held_to_the_rule_unless_private() {
    use anyway_control_net::device::{port_allowed, DYNAMIC_PORTS};
    assert!(port_allowed(ListenerKind::WebSocket, 80));
    assert!(port_allowed(ListenerKind::WebSocket, 49152));
    assert!(!port_allowed(ListenerKind::WebSocket, 8080));
    assert!(!port_allowed(ListenerKind::WebSocket, 443));
    let dev = || Device::new(DeviceInfo::default(), Default::default());
    let at = |port| SocketAddr::from(([127, 0, 0, 1], port));
    let outside = (1024u16..49152)
        .rev()
        .find(|&p| std::net::TcpListener::bind(("127.0.0.1", p)).is_ok())
        .expect("a free port below 49152");
    let e = Server::open_to_everyone(dev())
        .web(at(outside), WebOptions::default())
        .start()
        .await
        .unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    // A refused port is not a reason to fall back.
    let e = Server::open_to_everyone(dev())
        .web_or(at(outside), loopback(), WebOptions::default())
        .streams_only()
        .start()
        .await
        .unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    let (server, _) = Server::open_to_everyone(dev())
        .web(loopback(), WebOptions::default())
        .start()
        .await
        .unwrap();
    assert!(DYNAMIC_PORTS.contains(&server.bound()[0].addr.port()));
    assert!(!server.bound()[0].private);
    let (server, _) = Server::open_to_everyone(dev())
        .web(at(outside), WebOptions::default().private())
        .start()
        .await
        .unwrap();
    assert_eq!(server.bound()[0].addr.port(), outside);
    assert!(server.bound()[0].private);
}

/// `web_or`: the first address when it can be bound, else the fallback.
#[tokio::test]
async fn web_or_falls_back_when_the_port_is_taken() {
    let taken = in_range();
    let taken_addr = taken.local_addr().unwrap();
    let (server, _) =
        Server::open_to_everyone(Device::new(DeviceInfo::default(), Default::default()))
            .web_or(taken_addr, loopback(), WebOptions::default())
            .streams_only()
            .start()
            .await
            .unwrap();
    let [Bound { kind, addr, .. }] = server.bound() else {
        panic!("{:?}", server.bound());
    };
    assert_eq!(*kind, ListenerKind::WebSocket);
    assert_ne!(addr.port(), taken_addr.port());
    assert_ne!(addr.port(), 0);

    // Free: the first address is used.
    let free = in_range().local_addr().unwrap();
    let (server, _) =
        Server::open_to_everyone(Device::new(DeviceInfo::default(), Default::default()))
            .web_or(free, taken_addr, WebOptions::default())
            .streams_only()
            .start()
            .await
            .unwrap();
    assert_eq!(server.bound()[0].addr, free);

    // Both taken: start fails; web (no fallback) on a taken port fails.
    let err = Server::open_to_everyone(Device::new(DeviceInfo::default(), Default::default()))
        .web_or(taken_addr, taken_addr, WebOptions::default())
        .streams_only()
        .start()
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    assert!(
        Server::open_to_everyone(Device::new(DeviceInfo::default(), Default::default()))
            .web(taken_addr, WebOptions::default())
            .start()
            .await
            .is_err()
    );
    drop(taken);
}

/// The status of a WebSocket upgrade to `addr` from a page of `origin`
/// (the head only: an accepted upgrade stays open, and is dropped here).
async fn upgrade_status(addr: SocketAddr, origin: &str) -> u16 {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET / HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: {SUBPROTOCOL}\r\nOrigin: {origin}\r\n\r\n"
    );
    s.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    soon("answer head", async {
        while !head.ends_with(b"\r\n\r\n") {
            if s.read(&mut byte).await.unwrap() == 0 {
                break;
            }
            head.push(byte[0]);
        }
    })
    .await;
    let head = String::from_utf8(head).unwrap();
    head.split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

/// An origin list changed while the server runs: an origin listed gets
/// 101, is refused once removed, one added is accepted; null, https and
/// look-alike hosts are refused; the engine's own page needs no entry;
/// a session opened before its origin was removed stays open.
#[tokio::test]
async fn an_origin_list_changed_while_serving() {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let list = OriginList::new();
    list.insert("http://10.0.0.7:65080").unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .web(loopback(), WebOptions::new(FILES).listed(list.clone()))
        .start()
        .await
        .unwrap();
    let web = server.bound()[0].addr;
    tokio::spawn(server.run());

    let a = "http://10.0.0.7:65080";
    let b = "http://engine-2.local:65080";
    assert_eq!(upgrade_status(web, &format!("http://{web}")).await, 101);
    assert_eq!(upgrade_status(web, b).await, 403);
    // A session from a, kept open across its removal.
    let ws = websocket(web, a).await;
    let client: Client = connect_stream(WsStream::new(ws), Limits::default());
    let manager: OcaDeviceManagerProxy<Client> = client.object(1);
    soon("name", manager.get_device_name()).await.unwrap();

    assert!(list.remove(a));
    assert_eq!(upgrade_status(web, a).await, 403);
    soon("name after removal", manager.get_device_name())
        .await
        .unwrap();
    // The upgrades dropped after their 101 end; the session from a stays.
    until_sessions(&handle, 1).await;

    list.insert(b).unwrap();
    assert_eq!(upgrade_status(web, b).await, 101);
    for refused in [
        "null",
        "https://engine-2.local:65080",
        "http://engine-2.local:65081",
        "http://engine-2.local.evil.example:65080",
        "http://evil-engine-2.local:65080",
        "http://engine-2.local.:65080",
        "http://engine-2.local:65080@evil.example",
    ] {
        assert_eq!(upgrade_status(web, refused).await, 403, "{refused}");
    }
    list.set([a]).unwrap();
    assert_eq!(upgrade_status(web, a).await, 101);
    assert_eq!(upgrade_status(web, b).await, 403);
    // As from DNS-SD: an SRV target with its dot, and a bad record that
    // neither blocks the update nor keeps a stale entry.
    let refused = list.set_lossy(["engine-2.local.:65080", "https://x.local"]);
    assert_eq!(refused.len(), 1);
    assert_eq!(upgrade_status(web, b).await, 101);
    assert_eq!(upgrade_status(web, a).await, 403);
}

/// The access policy is asked, as a page's WebSocket opens, with the peer,
/// the web listener, the page's `Origin` as sent and no key; the grant it
/// answers is the session's (here a viewer).
#[tokio::test]
async fn the_admission_policy_sees_the_origin() {
    use anyway_control_device::{Grant, Principal, PrincipalKind, Role, Via};
    use anyway_control_net::device::Admission;
    let device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let (server, handle) = Server::open_to_everyone(device)
        .web(loopback(), WebOptions::new(FILES))
        .admission_policy(move |a: &Admission<'_>| {
            let seen = (
                a.listener(),
                a.peer_addr(),
                a.origin.map(str::to_string),
                a.peer_key,
            );
            let _ = tx.lock().unwrap().send(seen);
            let principal = Principal::new(PrincipalKind::Anonymous).with_name("page");
            Grant::new(principal, Role::Viewer, Via::WebSocket).with_peer(a.peer_addr())
        })
        .start()
        .await
        .unwrap();
    let web = server.bound()[0].addr;
    tokio::spawn(server.run());
    let origin = format!("http://{web}");
    let ws = websocket(web, &origin).await;
    until_sessions(&handle, 1).await;
    let (kind, peer, seen_origin, key) = rx.try_recv().unwrap();
    assert_eq!(kind, ListenerKind::WebSocket);
    assert_eq!(peer.ip(), Ipv4Addr::LOCALHOST);
    assert_ne!(peer.port(), 0);
    assert_eq!(seen_origin.as_deref(), Some(origin.as_str()));
    assert_eq!(key, None);
    assert_eq!(handle.with(|d| d.read_only_sessions_open()).await, Some(1));
    drop(ws);
}

/// The value of header `name` in a whole answer.
fn header<'a>(answer: &'a str, name: &str) -> Option<&'a str> {
    let head = answer.split("\r\n\r\n").next()?;
    head.lines()
        .filter_map(|l| l.split_once(": "))
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

/// A file has an ETag of its bytes, and a request that names it in
/// `If-None-Match` is answered 304 with no body: a browser that holds the
/// file does not fetch it again (every answer is `Cache-Control: no-cache`,
/// so it asks each time).
#[tokio::test]
async fn a_file_held_is_not_sent_again() {
    static FILES: [File; 3] = [
        File::new("/index.html", "text/html; charset=utf-8", PAGE),
        File::new("/app.js", "text/javascript; charset=utf-8", b"plain"),
        File::gzip("/app.js", "text/javascript; charset=utf-8", b"gzipped"),
    ];
    let web = web_with(WebOptions::new(&FILES)).await;
    let get =
        |path: &str, extra: &str| format!("GET {path} HTTP/1.1\r\nHost: {web}\r\n{extra}\r\n");

    let first = http(web, &get("/", "")).await;
    assert!(first.starts_with("HTTP/1.1 200 OK\r\n"), "{first}");
    let tag = header(&first, "ETag").expect("an ETag").to_string();
    assert!(
        tag.len() > 10 && tag.starts_with('"') && tag.ends_with('"') && !tag.starts_with("W/"),
        "a strong tag: {tag}"
    );
    assert_eq!(header(&first, "Cache-Control"), Some("no-cache"));
    // The same bytes, the same tag: on every request, and under the index's own path.
    assert_eq!(
        header(&http(web, &get("/index.html", "")).await, "ETag"),
        Some(&tag[..])
    );

    // Held: 304, no body, the tag and the rest of a file's head again.
    for held in [
        format!("If-None-Match: {tag}\r\n"),
        format!("If-None-Match: W/{tag}\r\n"),
        format!("If-None-Match: \"other\", {tag}\r\n"),
        format!("If-None-Match: \"other\"\r\nIf-None-Match: {tag}\r\n"),
        "If-None-Match: *\r\n".to_string(),
    ] {
        let again = http(web, &get("/", &held)).await;
        assert!(
            again.starts_with("HTTP/1.1 304 Not Modified\r\n"),
            "{held}: {again}"
        );
        assert!(again.ends_with("\r\n\r\n"), "no body: {again}");
        assert_eq!(header(&again, "ETag"), Some(&tag[..]));
        assert_eq!(header(&again, "Content-Length"), None, "{again}");
        assert_eq!(header(&again, "Cache-Control"), Some("no-cache"));
        assert_eq!(header(&again, "Connection"), Some("close"));
        assert!(header(&again, "Content-Security-Policy").is_some());
    }
    let head = format!("HEAD / HTTP/1.1\r\nHost: {web}\r\nIf-None-Match: {tag}\r\n\r\n");
    assert!(http(web, &head).await.starts_with("HTTP/1.1 304 "));

    // Another tag (an older copy), or none that parses: the file, whole.
    for other in [
        "If-None-Match: \"0-0\"\r\n",
        "If-None-Match: \r\n",
        "If-None-Match: nonsense\r\n",
    ] {
        let whole = http(web, &get("/", other)).await;
        assert!(whole.starts_with("HTTP/1.1 200 OK\r\n"), "{other}: {whole}");
        assert!(whole.ends_with(std::str::from_utf8(PAGE).unwrap()));
    }

    // Each form of a path has its own tag: the tag is of the bytes sent.
    let plain = http(web, &get("/app.js", "")).await;
    let gzipped = http(web, &get("/app.js", "Accept-Encoding: gzip\r\n")).await;
    let (plain_tag, gzip_tag) = (
        header(&plain, "ETag").unwrap().to_string(),
        header(&gzipped, "ETag").unwrap().to_string(),
    );
    assert_ne!(plain_tag, gzip_tag);
    assert_ne!(plain_tag, tag);
    let held = format!("Accept-Encoding: gzip\r\nIf-None-Match: {gzip_tag}\r\n");
    let again = http(web, &get("/app.js", &held)).await;
    assert!(again.starts_with("HTTP/1.1 304 "), "{again}");
    assert_eq!(header(&again, "Vary"), Some("Accept-Encoding"));
    // The plain form's tag does not stand for the gzipped form.
    let crossed = format!("Accept-Encoding: gzip\r\nIf-None-Match: {plain_tag}\r\n");
    let whole = http(web, &get("/app.js", &crossed)).await;
    assert!(whole.starts_with("HTTP/1.1 200 OK\r\n"), "{whole}");
    assert!(whole.ends_with("gzipped"));

    // A path that is no file has no tag, and is 404 whatever the request holds.
    let missing = http(web, &get("/missing", "If-None-Match: *\r\n")).await;
    assert!(missing.starts_with("HTTP/1.1 404 "), "{missing}");
    assert_eq!(header(&missing, "ETag"), None);
}

/// How `n` WebSockets end that send each of `what` as soon as they are
/// open, `gap` apart: how many are told `code`, and what the others see.
/// `reads`: all the time, as a browser does; else only after the last.
async fn ends(
    web: SocketAddr,
    n: usize,
    what: &[Message],
    gap: u64,
    reads: bool,
    code: u16,
) -> (usize, std::collections::BTreeMap<String, usize>) {
    use futures_util::SinkExt;
    let mut told = 0;
    let mut others = std::collections::BTreeMap::new();
    for _ in 0..n {
        let ws = websocket(web, &format!("http://{web}")).await;
        let (mut tx, mut rx) = ws.split();
        let (done, sent) = tokio::sync::oneshot::channel::<()>();
        let what = what.to_vec();
        let sending = tokio::spawn(async move {
            for m in what {
                if tx.send(m).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(gap)).await;
            }
            let _ = done.send(());
            tx
        });
        if !reads {
            let _ = sent.await;
        }
        loop {
            match soon("end", rx.next()).await {
                Some(Ok(Message::Close(Some(f)))) if u16::from(f.code) == code => told += 1,
                Some(Ok(Message::Binary(_))) => continue,
                other => *others.entry(format!("{other:?}")).or_insert(0) += 1,
            }
            break;
        }
        let _ = sending.await;
    }
    (told, others)
}

/// A connection closed with bytes unread is reset, and Windows then takes
/// from the page what it had not read yet: the reason. Of a page that sent
/// all before it read, no such reason arrived there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_that_still_sends_reads_why_it_is_closed() {
    let mut limits = anyway_control_device::Limits::default();
    limits.max_sessions = 1;
    limits.min_idle_evict_ms = 3_600_000;
    let (handle, _, tcp, web) = amp(limits).await;
    let binary = |n: usize, b: u8| Message::Binary(vec![b; n].into());
    let none = std::collections::BTreeMap::new();
    for reads in [false, true] {
        for gap in [0, 10] {
            // No seat, and the page's first commands on their way.
            let held = TcpStream::connect(tcp).await.unwrap();
            until_sessions(&handle, 1).await;
            let small = vec![binary(200, 0x3b); 5];
            let got = ends(web, 10, &small, gap, reads, 1013).await;
            assert_eq!(got, (10, none.clone()), "no seat, {reads} {gap}");
            drop(held);
            until_sessions(&handle, 0).await;
            for (what, all, code) in [
                ("too long", vec![binary(200_000, 0x3b); 3], 1009),
                ("not OCP.1", vec![binary(60_000, 0xff); 5], 1007),
            ] {
                let got = ends(web, 10, &all, gap, reads, code).await;
                assert_eq!(got, (10, none.clone()), "{what}, {reads} {gap}");
            }
        }
    }
}

/// The same on any system: what the page sends after its session has ended
/// is taken, not answered with a reset, and its place is free meanwhile.
#[tokio::test]
async fn a_session_that_ended_is_not_reset_and_holds_no_place() {
    let mut limits = anyway_control_device::Limits::default();
    limits.max_sessions = 1;
    let (handle, _, tcp, web) = amp(limits).await;
    use futures_util::SinkExt;
    let mut ws = websocket(web, &format!("http://{web}")).await;
    ws.send(Message::Binary(vec![0; 70_000].into()))
        .await
        .unwrap();
    until_sessions(&handle, 0).await;
    let since = std::time::Instant::now();
    let held = TcpStream::connect(tcp).await.unwrap();
    until_sessions(&handle, 1).await;
    let raw = ws.get_mut();
    for _ in 0..10 {
        raw.write_all(&[0; 1000]).await.expect("no reset");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(since.elapsed() < Duration::from_secs(1), "a slow machine");
    match soon("close", ws.next()).await {
        Some(Ok(Message::Close(Some(f)))) => assert_eq!(u16::from(f.code), 1009),
        other => panic!("{other:?}"),
    }
    // One that never closes is let go after a second.
    let mut raw = ws.into_inner();
    soon("the end", async {
        while raw.write_all(&[0; 10]).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    drop(held);
}

/// Twenty streams from one address, more than the listener's places (16)
/// and than one address may have answered (8): each is sent to its client,
/// and the page is still served beside them; each body is dropped when its
/// client goes.
#[tokio::test]
async fn streams_are_out_of_the_places_and_end_with_their_clients() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    struct Live(Arc<AtomicUsize>);
    impl Drop for Live {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let live = Arc::new(AtomicUsize::new(0));
    let counted = live.clone();
    let source = StreamSource::new("/listen/", move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        let held = Live(counted.clone());
        Ok(Streamed::new(
            "audio/wav",
            Duration::from_millis(5),
            move |out| {
                let _ = &held;
                out.extend_from_slice(b"sound");
                true
            },
        ))
    });
    let addr = web_with(WebOptions::new(FILES).with_stream(source)).await;
    let mut clients = Vec::new();
    for _ in 0..20 {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET /listen/x HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 2048];
        while !got.windows(5).any(|w| w == b"sound") {
            let n = soon("a piece of the stream", s.read(&mut buf))
                .await
                .unwrap();
            assert_ne!(n, 0, "the stream goes on");
            got.extend_from_slice(&buf[..n]);
        }
        assert!(got.starts_with(b"HTTP/1.1 200 OK\r\n"));
        clients.push(s);
    }
    assert_eq!(live.load(Ordering::SeqCst), 20);
    let page = http(addr, &format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n")).await;
    assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
    drop(clients);
    soon("every body dropped", async {
        while live.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}
