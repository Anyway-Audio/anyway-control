// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg(all(feature = "web", feature = "controller"))]

//! The device server's web listener on loopback: the page's files, a
//! tokio-tungstenite client upgrading to OCP.1 and run by the controller
//! client of this crate (identity, a subscription), the session table
//! shared with TCP, the bound on handshakes, the port reported and the
//! fallback port. Real time throughout.

use aes70_controller::generated::events::oca_gain;
use aes70_controller::generated::{OcaDeviceManagerProxy, OcaGainProxy};
use aes70_controller::Limits;
use aes70_device::controls::Gain;
use aes70_device::{Device, DeviceInfo, Handle};
use aes70_net::controller::{connect_stream, Client};
use aes70_net::device::{Bound, DeviceHandle, ListenerKind, Server};
use aes70_net::web::{File, WebOptions};
use aes70_net::ws::tokio_tungstenite::tungstenite::client::IntoClientRequest;
use aes70_net::ws::tokio_tungstenite::tungstenite::http::HeaderValue;
use aes70_net::ws::tokio_tungstenite::tungstenite::Message;
use aes70_net::ws::tokio_tungstenite::{client_async, WebSocketStream};
use aes70_net::ws::{WsStream, SUBPROTOCOL};
use futures_util::StreamExt;
use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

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
async fn amp(limits: aes70_device::Limits) -> (DeviceHandle, Handle<Gain>, SocketAddr, SocketAddr) {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let mut device = Device::new(info, limits);
    let gain = device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let (server, handle) = Server::builder(device)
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
    let (handle, gain, _, web) = amp(aes70_device::Limits::default()).await;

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
    let mut limits = aes70_device::Limits::default();
    limits.max_sessions = 1;
    limits.min_idle_evict_ms = 3_600_000;
    let (handle, _, tcp, web) = amp(limits).await;

    let held = TcpStream::connect(tcp).await.unwrap();
    until_sessions(&handle, 1).await;
    // The handshake succeeds; then the device has no seat: closed.
    let mut ws = websocket(web, &format!("http://{web}")).await;
    match soon("close", ws.next()).await {
        Some(Ok(Message::Close(Some(f)))) => assert_eq!(u16::from(f.code), 1000),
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

/// Past 8 connections between accept and session, one more is closed at
/// once, unanswered; once they go, connections are served again.
#[tokio::test]
async fn at_most_8_handshakes_at_once() {
    let (_handle, _, _, web) = amp(aes70_device::Limits::default()).await;
    let mut idle = Vec::new();
    for _ in 0..aes70_net::web::MAX_HANDSHAKES {
        idle.push(TcpStream::connect(web).await.unwrap());
    }
    // Accepted in order: the eight are handshaking when the ninth comes.
    let mut ninth = TcpStream::connect(web).await.unwrap();
    let _ = ninth
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await;
    let mut out = Vec::new();
    let _ = soon("ninth", ninth.read_to_end(&mut out)).await;
    assert!(
        out.is_empty(),
        "the ninth was answered: {:?}",
        String::from_utf8_lossy(&out)
    );
    drop(idle);
    // Once they are gone (the server sees their end), a page is served.
    let answer = soon("again", async {
        loop {
            // Closed unanswered (maybe reset) while the eight still count.
            let mut s = TcpStream::connect(web).await.unwrap();
            let _ = s
                .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .await;
            let mut out = Vec::new();
            if s.read_to_end(&mut out).await.is_ok() && !out.is_empty() {
                return String::from_utf8(out).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
}

/// `web_or`: the first address when it can be bound, else the fallback.
#[tokio::test]
async fn web_or_falls_back_when_the_port_is_taken() {
    let taken = std::net::TcpListener::bind(loopback()).unwrap();
    let taken_addr = taken.local_addr().unwrap();
    let (server, _) = Server::builder(Device::new(DeviceInfo::default(), Default::default()))
        .web_or(taken_addr, loopback(), WebOptions::default())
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
    let free = {
        let l = std::net::TcpListener::bind(loopback()).unwrap();
        l.local_addr().unwrap()
    };
    let (server, _) = Server::builder(Device::new(DeviceInfo::default(), Default::default()))
        .web_or(free, taken_addr, WebOptions::default())
        .start()
        .await
        .unwrap();
    assert_eq!(server.bound()[0].addr, free);

    // Both taken: start fails; web (no fallback) on a taken port fails.
    let err = Server::builder(Device::new(DeviceInfo::default(), Default::default()))
        .web_or(taken_addr, taken_addr, WebOptions::default())
        .start()
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
    assert!(
        Server::builder(Device::new(DeviceInfo::default(), Default::default()))
            .web(taken_addr, WebOptions::default())
            .start()
            .await
            .is_err()
    );
    drop(taken);
}
