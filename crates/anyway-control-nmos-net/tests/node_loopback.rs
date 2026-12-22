// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The node listener over loopback TCP: a handler is given each request
//! whole, connections persist, and the caps and bounds refuse and count.

use std::net::SocketAddr;
use std::sync::Arc;

use anyway_control_nmos::api::HttpResponse;
use anyway_control_nmos_net::listener::Refused;
use anyway_control_nmos_net::node::{serve, Handler, Options};
use anyway_control_nmos_net::peer::PeerFilter;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn start(per_peer: usize) -> (SocketAddr, Refused) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let mut options = Options::default();
    options.peers = PeerFilter::loopback();
    options.max_per_peer = per_peer;
    // Says back what it was given.
    let handler: Handler = Arc::new(|request, peer| {
        let api = request.as_api();
        let text = format!(
            "{} {} host={:?} origin={:?} type={:?} body={} loopback={}",
            api.method,
            api.target,
            api.host,
            api.origin,
            api.content_type,
            api.body.len(),
            peer.ip().is_loopback()
        );
        HttpResponse {
            status: 200,
            headers: vec![("Content-Type", "text/plain".into())],
            body: text.into_bytes(),
            send_body: true,
        }
    });
    let (refused, serving) = serve(listener, options, handler);
    tokio::spawn(serving);
    (at, refused)
}

async fn answer(stream: &mut TcpStream) -> (u16, String) {
    let mut buf = Vec::new();
    loop {
        let mut b = [0u8; 2048];
        let n = stream.read(&mut b).await.unwrap();
        assert!(n > 0, "closed early: {}", String::from_utf8_lossy(&buf));
        buf.extend_from_slice(&b[..n]);
        let text = String::from_utf8_lossy(&buf).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            if body.len() >= length {
                return (head[9..12].parse().unwrap(), body.to_string());
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handler_is_given_each_request_whole() {
    let (at, refused) = start(4).await;
    let mut c = TcpStream::connect(at).await.unwrap();
    // Two requests on one connection.
    let first = format!(
        "PATCH /x HTTP/1.1\r\nHost: {at}\r\nOrigin: http://a.example\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    c.write_all(first.as_bytes()).await.unwrap();
    let (status, body) = answer(&mut c).await;
    assert_eq!(status, 200);
    assert_eq!(
        body,
        format!(
            "PATCH /x host=Some(\"{at}\") origin=Some(\"http://a.example\") type=Some(\"application/json\") body=2 loopback=true"
        )
    );
    c.write_all(format!("GET /y HTTP/1.1\r\nHost: {at}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let (status, body) = answer(&mut c).await;
    assert_eq!(status, 200);
    assert!(body.starts_with("GET /y host="), "{body}");
    assert_eq!(refused.count(), 0);

    // A request that cannot be read is refused, counted, and closed.
    let mut bad = TcpStream::connect(at).await.unwrap();
    bad.write_all(b"POST /x HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n")
        .await
        .unwrap();
    assert_eq!(answer(&mut bad).await.0, 411);
    let mut rest = Vec::new();
    assert_eq!(bad.read_to_end(&mut rest).await.unwrap(), 0);
    assert_eq!(refused.count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_address_holds_only_its_share_of_connections() {
    let (at, refused) = start(1).await;
    let mut first = TcpStream::connect(at).await.unwrap();
    first
        .write_all(format!("GET / HTTP/1.1\r\nHost: {at}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    assert_eq!(answer(&mut first).await.0, 200);
    // The first is still open: a second from the same address is 503.
    let mut second = TcpStream::connect(at).await.unwrap();
    assert_eq!(answer(&mut second).await.0, 503);
    assert_eq!(refused.count(), 1);
    // Once the first has gone there is room again.
    drop(first);
    let mut ok = false;
    for _ in 0..100 {
        let mut third = TcpStream::connect(at).await.unwrap();
        let _ = third
            .write_all(format!("GET / HTTP/1.1\r\nHost: {at}\r\n\r\n").as_bytes())
            .await;
        if answer(&mut third).await.0 == 200 {
            ok = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(ok);
}

/// A connection from `from` (an address of the loopback network), with one
/// request answered: it is kept alive, and idle from here on.
#[cfg(any(target_os = "linux", target_os = "windows"))]
async fn kept_alive(from: &str, at: SocketAddr) -> TcpStream {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind(format!("{from}:0").parse().unwrap()).unwrap();
    let mut c = socket.connect(at).await.unwrap();
    let get = format!("GET /x HTTP/1.1\r\nHost: {at}\r\n\r\n");
    c.write_all(get.as_bytes()).await.unwrap();
    assert_eq!(answer(&mut c).await.0, 200, "from {from}");
    c
}

// Review of 12-22, finding 4: two addresses with four kept-alive
// connections each held all eight places, and a third address was answered
// 503 until one of them timed out. (macOS has one loopback address only.)
#[cfg(any(target_os = "linux", target_os = "windows"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_addresses_cannot_hold_every_place() {
    let (at, refused) = start(4).await;
    let mut held = Vec::new();
    for from in ["127.0.0.2", "127.0.0.3"] {
        for _ in 0..4 {
            held.push(kept_alive(from, at).await);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
    // A third address is served at once: the longest idle connection of
    // an address that holds the most gives up its place.
    let third = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        kept_alive("127.0.0.4", at),
    )
    .await
    .expect("served at once");
    assert_eq!(refused.count(), 0);
    let mut first = held.remove(0);
    let mut b = [0u8; 8];
    let closed = tokio::time::timeout(std::time::Duration::from_secs(2), first.read(&mut b)).await;
    assert!(
        matches!(closed, Ok(Ok(0))),
        "the longest idle one is closed: {closed:?}"
    );
    // The others are still served.
    for c in &mut held {
        let get = format!("GET /y HTTP/1.1\r\nHost: {at}\r\n\r\n");
        c.write_all(get.as_bytes()).await.unwrap();
        assert_eq!(answer(c).await.0, 200);
    }
    // An address at its own share is refused as before, and takes
    // nobody's place.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.3:0".parse().unwrap()).unwrap();
    let mut over = socket.connect(at).await.unwrap();
    let mut buf = Vec::new();
    over.read_to_end(&mut buf).await.unwrap();
    assert!(buf.starts_with(b"HTTP/1.1 503"));
    assert_eq!(refused.count(), 1);
    drop(third);
    drop(held);
}
