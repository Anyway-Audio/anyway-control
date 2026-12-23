// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The registry over real sockets, on loopback TCP only (no multicast DNS
//! is started): registration, a query, a WebSocket subscription and its
//! Grains, persistent connections, and the refusals.

use std::net::SocketAddr;
use std::time::Duration;

use anyway_control_nmos::api::Cors;
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::registry::{Config, Registry};
use anyway_control_nmos_net::peer::PeerFilter;
use anyway_control_nmos_net::registry::{serve, Options};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;

const NODE: &str = "3b8be755-08ff-452b-b217-c9151eb21193";

fn node(label: &str, version: &str) -> Value {
    json!({
        "type": "node",
        "data": {
            "id": NODE, "version": version, "label": label, "description": "", "tags": {},
            "href": "http://192.0.2.10:3212/", "hostname": "studio-a", "caps": {},
            "api": {"versions": ["v1.3"], "endpoints": [{"host": "192.0.2.10", "port": 3212, "protocol": "http"}]},
            "services": [], "clocks": [{"name": "clk0", "ref_type": "internal"}],
            "interfaces": [{"name": "en0", "chassis_id": null, "port_id": "02-00-00-00-00-01"}],
        }
    })
}

async fn start(cors: Cors) -> SocketAddr {
    start_with(cors, Duration::from_secs(20)).await
}

async fn start_with(cors: Cors, ping: Duration) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let mut config = Config::new(Uuid::new_v4([7; 16]));
    config.cors = cors;
    let mut options = Options::default();
    options.peers = PeerFilter::loopback();
    options.ping_interval = ping;
    let (_handle, serving) = serve(listener, Registry::new(config).unwrap(), options);
    tokio::spawn(serving);
    at
}

/// One answer read from a persistent connection: status, head, body.
async fn answer(stream: &mut TcpStream) -> (u16, String, Vec<u8>) {
    let mut buf = Vec::new();
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let mut b = [0u8; 4096];
        let n = stream.read(&mut b).await.unwrap();
        assert!(
            n > 0,
            "closed before an answer: {}",
            String::from_utf8_lossy(&buf)
        );
        buf.extend_from_slice(&b[..n]);
    };
    let head = String::from_utf8(buf[..end].to_vec()).unwrap();
    let status: u16 = head[9..12].parse().unwrap();
    let length: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .map_or(0, |v| v.parse().unwrap());
    let mut body = buf[end..].to_vec();
    while body.len() < length {
        let mut b = [0u8; 4096];
        let n = stream.read(&mut b).await.unwrap();
        assert!(n > 0);
        body.extend_from_slice(&b[..n]);
    }
    (status, head, body)
}

async fn send(
    stream: &mut TcpStream,
    at: SocketAddr,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> (u16, String, Value) {
    let text = format!(
        "{method} {path} HTTP/1.1\r\nHost: {at}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(text.as_bytes()).await.unwrap();
    let (status, head, body) = answer(stream).await;
    (
        status,
        head,
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    )
}

const JSON: &str = "Content-Type: application/json\r\n";

async fn next_grain<S>(ws: &mut tokio_tungstenite::WebSocketStream<S>) -> Value
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a Grain within 5 s")
            .expect("the connection stays open")
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_registers_and_a_subscriber_hears_of_it() {
    let at = start(Cors::default()).await;
    let mut c = TcpStream::connect(at).await.unwrap();
    let resource = "/x-nmos/registration/v1.3/resource";

    // Several requests on one connection.
    let (status, head, _) = send(
        &mut c,
        at,
        "POST",
        resource,
        JSON,
        &node("one", "1:0").to_string(),
    )
    .await;
    assert_eq!(status, 201, "{head}");
    assert!(head.contains("Connection: keep-alive\r\n"));
    assert!(head.contains(&format!(
        "Location: /x-nmos/registration/v1.3/resource/nodes/{NODE}\r\n"
    )));
    let (status, _, nodes) = send(&mut c, at, "GET", "/x-nmos/query/v1.3/nodes", "", "").await;
    assert_eq!((status, nodes[0]["label"].clone()), (200, json!("one")));
    let (status, _, health) = send(
        &mut c,
        at,
        "POST",
        &format!("/x-nmos/registration/v1.3/health/nodes/{NODE}"),
        "",
        "",
    )
    .await;
    assert_eq!(status, 200);
    assert!(health["health"].is_string());

    // A subscription and its WebSocket.
    let ask = json!({"max_update_rate_ms": 10, "persist": false, "resource_path": "/nodes", "params": {}});
    let (status, _, sub) = send(
        &mut c,
        at,
        "POST",
        "/x-nmos/query/v1.3/subscriptions",
        JSON,
        &ask.to_string(),
    )
    .await;
    assert_eq!(status, 201);
    let href = sub["ws_href"].as_str().unwrap().to_string();
    assert!(
        href.starts_with(&format!("ws://{at}/x-nmos/query/v1.3/subscriptions/")),
        "{href}"
    );
    let (mut ws, _) =
        tokio_tungstenite::client_async(href.as_str(), TcpStream::connect(at).await.unwrap())
            .await
            .unwrap();
    let g = next_grain(&mut ws).await;
    assert_eq!(g["flow_id"], sub["id"]);
    assert_eq!(g["grain"]["topic"], json!("/nodes/"));
    let data = g["grain"]["data"].as_array().unwrap();
    assert_eq!(data.len(), 1);
    assert_eq!(
        (
            data[0]["pre"]["label"].clone(),
            data[0]["post"]["label"].clone()
        ),
        (json!("one"), json!("one"))
    );

    // A change is heard without asking.
    let (status, _, _) = send(
        &mut c,
        at,
        "POST",
        resource,
        JSON,
        &node("two", "2:0").to_string(),
    )
    .await;
    assert_eq!(status, 200);
    let g = next_grain(&mut ws).await;
    let data = &g["grain"]["data"][0];
    assert_eq!(
        (data["pre"]["label"].clone(), data["post"]["label"].clone()),
        (json!("one"), json!("two"))
    );
    let (status, _, _) = send(
        &mut c,
        at,
        "DELETE",
        &format!("{resource}/nodes/{NODE}"),
        "",
        "",
    )
    .await;
    assert_eq!(status, 204);
    let g = next_grain(&mut ws).await;
    assert!(g["grain"]["data"][0].get("post").is_none());

    // The subscription goes when its connection closes.
    let path = format!(
        "/x-nmos/query/v1.3/subscriptions/{}",
        sub["id"].as_str().unwrap()
    );
    assert_eq!(send(&mut c, at, "GET", &path, "", "").await.0, 200);
    ws.close(None).await.unwrap();
    drop(ws);
    let mut gone = false;
    for _ in 0..50 {
        if send(&mut c, at, "GET", &path, "", "").await.0 == 404 {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_refused_over_the_wire() {
    let at = start(Cors::default()).await;
    let resource = "/x-nmos/registration/v1.3/resource";
    let body = node("one", "1:0").to_string();
    // The no-preflight POST of a page of another site.
    let mut c = TcpStream::connect(at).await.unwrap();
    let evil = "Origin: http://evil.example\r\nContent-Type: text/plain\r\n";
    assert_eq!(send(&mut c, at, "POST", resource, evil, &body).await.0, 403);
    assert_eq!(
        send(
            &mut c,
            at,
            "POST",
            resource,
            "Content-Type: text/plain\r\n",
            &body
        )
        .await
        .0,
        415
    );
    assert_eq!(send(&mut c, at, "POST", resource, "", &body).await.0, 415);
    let (status, _, nodes) = send(&mut c, at, "GET", "/x-nmos/query/v1.3/nodes", "", "").await;
    assert_eq!((status, nodes), (200, json!([])));
    // A name that is not ours.
    c.write_all(b"GET /x-nmos/query/v1.3/nodes HTTP/1.1\r\nHost: evil.example\r\n\r\n")
        .await
        .unwrap();
    assert_eq!(answer(&mut c).await.0, 403);
    // No Host, a chunked body, too large a body: refused and closed.
    for (text, want) in [
        ("GET / HTTP/1.1\r\n\r\n".to_string(), 400),
        (
            "POST /x HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n".to_string(),
            411,
        ),
        (
            "POST /x HTTP/1.1\r\nHost: a\r\nContent-Length: 999999999\r\n\r\n".to_string(),
            413,
        ),
    ] {
        let mut c = TcpStream::connect(at).await.unwrap();
        c.write_all(text.as_bytes()).await.unwrap();
        let (status, head, _) = answer(&mut c).await;
        assert_eq!(status, want);
        assert!(head.contains("Connection: close\r\n"));
        let mut rest = Vec::new();
        assert_eq!(c.read_to_end(&mut rest).await.unwrap(), 0);
    }

    // A WebSocket: no such subscription; then a page that may not read.
    let (mut c2, ask) = (
        TcpStream::connect(at).await.unwrap(),
        json!({"max_update_rate_ms": 10, "persist": true, "resource_path": "/nodes", "params": {}}),
    );
    let (_, _, sub) = send(
        &mut c2,
        at,
        "POST",
        "/x-nmos/query/v1.3/subscriptions",
        JSON,
        &ask.to_string(),
    )
    .await;
    let href = sub["ws_href"].as_str().unwrap().to_string();
    let missing = format!("ws://{at}/x-nmos/query/v1.3/subscriptions/{NODE}/ws");
    let refused = |e: tokio_tungstenite::tungstenite::Error| match e {
        tokio_tungstenite::tungstenite::Error::Http(r) => r.status().as_u16(),
        other => panic!("{other}"),
    };
    let e =
        tokio_tungstenite::client_async(missing.as_str(), TcpStream::connect(at).await.unwrap())
            .await
            .unwrap_err();
    assert_eq!(refused(e), 404);
    let mut request = href.as_str().into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Origin", "http://evil.example".parse().unwrap());
    let e = tokio_tungstenite::client_async(request, TcpStream::connect(at).await.unwrap())
        .await
        .unwrap_err();
    assert_eq!(refused(e), 403);
    // With no Origin (a controller) it connects.
    let (mut ws, _) =
        tokio_tungstenite::client_async(href.as_str(), TcpStream::connect(at).await.unwrap())
            .await
            .unwrap();
    assert_eq!(next_grain(&mut ws).await["grain"]["data"], json!([]));
    // Deleting the subscription closes its connection.
    let path = format!(
        "/x-nmos/query/v1.3/subscriptions/{}",
        sub["id"].as_str().unwrap()
    );
    assert_eq!(send(&mut c2, at, "DELETE", &path, "", "").await.0, 204);
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the connection was not closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subscriber_that_never_answers_a_ping_is_closed() {
    let at = start_with(Cors::default(), Duration::from_millis(100)).await;
    let mut c = TcpStream::connect(at).await.unwrap();
    let ask =
        json!({"max_update_rate_ms": 10, "persist": true, "resource_path": "/nodes", "params": {}});
    let (_, _, sub) = send(
        &mut c,
        at,
        "POST",
        "/x-nmos/query/v1.3/subscriptions",
        JSON,
        &ask.to_string(),
    )
    .await;
    let path = sub["ws_href"]
        .as_str()
        .unwrap()
        .split_once(&at.to_string())
        .unwrap()
        .1
        .to_string();
    // The handshake by hand, and then silence: no pong is ever sent.
    let mut raw = TcpStream::connect(at).await.unwrap();
    raw.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {at}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    let started = std::time::Instant::now();
    let mut seen = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), raw.read_to_end(&mut seen)).await;
    assert!(end.is_ok(), "the connection was left open");
    assert!(String::from_utf8_lossy(&seen).starts_with("HTTP/1.1 101 "));
    // Two intervals of grace, not for ever and not at once.
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(200), "{took:?}");

    // One that does answer (the client library pongs) stays.
    let href = sub["ws_href"].as_str().unwrap().to_string();
    let (mut ws, _) =
        tokio_tungstenite::client_async(href.as_str(), TcpStream::connect(at).await.unwrap())
            .await
            .unwrap();
    next_grain(&mut ws).await;
    let quiet = tokio::time::timeout(Duration::from_millis(600), async {
        loop {
            match ws.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(quiet.is_err(), "a live subscriber was closed");
}

#[tokio::test(flavor = "current_thread")]
async fn a_large_node_expiring_does_not_take_the_others_with_it() {
    // 10,000 Sources under a Node that stops; a second Node that keeps
    // its heartbeat. On one thread, so that a long removal would hold
    // every request back.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let mut config = Config::new(Uuid::new_v4([7; 16]));
    config.expiry = Duration::from_secs(1);
    let mut registry = Registry::new(config).unwrap();
    let clock = anyway_control_nmos_net::Clock::start();
    let id = |n: u32| format!("5a5a5a5a-0000-4000-8000-{n:012x}");
    let mut put = |kind: &str, data: Value| {
        let body = json!({"type": kind, "data": data}).to_string();
        let a = registry.handle(
            &anyway_control_nmos::api::Request::new("POST", "/x-nmos/registration/v1.3/resource")
                .with_host("127.0.0.1")
                .with_json(body.as_bytes()),
            clock.now(),
        );
        assert_eq!(a.status, 201, "{}", String::from_utf8_lossy(&a.body));
    };
    let mut big = node("big", "1:0")["data"].clone();
    big["id"] = json!(id(1));
    put("node", big);
    put(
        "device",
        json!({"id": id(2), "version": "1:0", "label": "", "description": "", "tags": {},
            "type": "urn:x-nmos:device:generic", "node_id": id(1), "senders": [], "receivers": [], "controls": []}),
    );
    for n in 0..10_000 {
        put(
            "source",
            json!({"id": id(100 + n), "version": "1:0", "label": "", "description": "", "tags": {},
                "format": "urn:x-nmos:format:audio", "caps": {}, "device_id": id(2), "parents": [],
                "clock_name": null, "channels": [{"label": "L"}]}),
        );
    }
    put("node", node("small", "1:0")["data"].clone());
    let mut options = Options::default();
    options.peers = PeerFilter::loopback();
    let (_handle, serving) = serve(listener, registry, options);
    tokio::spawn(serving);

    let mut c = TcpStream::connect(at).await.unwrap();
    let beat = format!("/x-nmos/registration/v1.3/health/nodes/{NODE}");
    let started = std::time::Instant::now();
    let mut slowest = Duration::ZERO;
    while started.elapsed() < Duration::from_secs(3) {
        let asked = std::time::Instant::now();
        let (status, _, _) = send(&mut c, at, "POST", &beat, JSON, "").await;
        assert_eq!(status, 200, "the live Node was removed");
        slowest = slowest.max(asked.elapsed());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        slowest < Duration::from_millis(500),
        "a heartbeat waited {slowest:?}"
    );
    let (status, _, sources) = send(&mut c, at, "GET", "/x-nmos/query/v1.3/sources", "", "").await;
    assert_eq!((status, sources.as_array().map(Vec::len)), (200, Some(0)));
    let (_, _, nodes) = send(&mut c, at, "GET", "/x-nmos/query/v1.3/nodes", "", "").await;
    assert_eq!(nodes.as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grain_being_written_to_a_client_that_does_not_read_is_still_counted() {
    // About 6 MB of Sources, and a subscriber that asks for them and
    // never reads: the Grain cannot leave, and it is held in memory. The
    // count of held bytes must say so until it is written or given up.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let mut registry = Registry::new(Config::new(Uuid::new_v4([7; 16]))).unwrap();
    let clock = anyway_control_nmos_net::Clock::start();
    let id = |n: u32| format!("5a5a5a5a-0000-4000-8000-{n:012x}");
    let mut put = |kind: &str, data: Value| {
        let body = json!({"type": kind, "data": data}).to_string();
        let a = registry.handle(
            &anyway_control_nmos::api::Request::new("POST", "/x-nmos/registration/v1.3/resource")
                .with_host("127.0.0.1")
                .with_json(body.as_bytes()),
            clock.now(),
        );
        assert_eq!(a.status, 201, "{}", String::from_utf8_lossy(&a.body));
    };
    put("node", node("big", "1:0")["data"].clone());
    put(
        "device",
        json!({"id": id(2), "version": "1:0", "label": "", "description": "", "tags": {},
            "type": "urn:x-nmos:device:generic", "node_id": NODE, "senders": [], "receivers": [], "controls": []}),
    );
    let filler = "x".repeat(3000);
    for n in 0..1000 {
        put(
            "source",
            json!({"id": id(100 + n), "version": "1:0", "label": "", "description": filler, "tags": {},
                "format": "urn:x-nmos:format:audio", "caps": {}, "device_id": id(2), "parents": [],
                "clock_name": null, "channels": [{"label": "L"}]}),
        );
    }
    let mut options = Options::default();
    options.peers = PeerFilter::loopback();
    let (handle, serving) = serve(listener, registry, options);
    tokio::spawn(serving);

    let mut c = TcpStream::connect(at).await.unwrap();
    let ask = json!({"max_update_rate_ms": 100, "persist": true, "resource_path": "/sources", "params": {}});
    let (_, _, sub) = send(
        &mut c,
        at,
        "POST",
        "/x-nmos/query/v1.3/subscriptions",
        JSON,
        &ask.to_string(),
    )
    .await;
    let path = sub["ws_href"]
        .as_str()
        .unwrap()
        .split_once(&at.to_string())
        .unwrap()
        .1
        .to_string();
    let mut raw = TcpStream::connect(at).await.unwrap();
    raw.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {at}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    // Nothing is read from `raw`. While the registry tries to write:
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert!(
        handle.waiting_bytes() > 5_000_000,
        "a Grain being written is not counted: {}",
        handle.waiting_bytes()
    );
    // Given up after the write timeout, and no longer counted.
    tokio::time::sleep(Duration::from_millis(5500)).await;
    assert_eq!(handle.waiting_bytes(), 0);
    drop(raw);
}

/// Sends pings and reads nothing: an answer queued for each would take the
/// registry's memory (measured on the same loop in another listener: 1.79 GB
/// in 25 s). The connection must end once it takes no bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_pings_and_never_reads_is_closed() {
    let at = start(Cors::default()).await;
    let mut c = TcpStream::connect(at).await.unwrap();
    let ask = json!({"max_update_rate_ms": 100, "persist": true, "resource_path": "/nodes", "params": {}});
    let path = "/x-nmos/query/v1.3/subscriptions";
    let (_, _, sub) = send(&mut c, at, "POST", path, JSON, &ask.to_string()).await;
    let href = sub["ws_href"].as_str().unwrap();
    let path = href.split_once(&at.to_string()).unwrap().1;
    // Small buffers, so that few answers fill them.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let mut raw = socket.connect(at).await.unwrap();
    raw.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {at}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    // A ping of 125 bytes, its mask zero (RFC 6455 section 5.2).
    let mut ping = vec![0x89, 0x80 | 125, 0, 0, 0, 0];
    ping.extend([b'p'; 125]);
    let pings = ping.repeat(512);
    let started = std::time::Instant::now();
    let flood = async { while raw.write_all(&pings).await.is_ok() {} };
    assert!(
        tokio::time::timeout(Duration::from_secs(25), flood)
            .await
            .is_ok(),
        "still open after {:?}",
        started.elapsed()
    );
}

/// Every place taken, then all let go while nobody new comes: the next one
/// is answered, not refused for connections that are gone.
#[tokio::test]
async fn places_let_go_while_nobody_comes_are_free() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let config = Config::new(Uuid::new_v4([7; 16]));
    let mut options = Options::default();
    options.peers = PeerFilter::loopback();
    options.max_connections = 2;
    let (_handle, serving) = serve(listener, Registry::new(config).unwrap(), options);
    tokio::spawn(serving);
    let path = "/x-nmos/registration/";
    let mut open = Vec::new();
    for _ in 0..2 {
        let mut c = TcpStream::connect(at).await.unwrap();
        assert_eq!(send(&mut c, at, "GET", path, "", "").await.0, 200);
        open.push(c);
    }
    let mut third = TcpStream::connect(at).await.unwrap();
    assert_eq!(answer(&mut third).await.0, 503, "both places are taken");
    drop((open, third));
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let mut c = TcpStream::connect(at).await.unwrap();
    assert_eq!(send(&mut c, at, "GET", path, "", "").await.0, 200);
}

/// What was said last arrives, with the client's bytes unread or on their
/// way: a connection closed with bytes unread is reset, and Windows then
/// takes from the client what it had not read yet.
#[tokio::test]
async fn the_last_words_of_a_connection_arrive() {
    use futures_util::SinkExt;
    let at = start(Cors::default()).await;
    let connect = || async { TcpStream::connect(at).await.unwrap() };
    let ask =
        json!({"max_update_rate_ms": 0, "persist": true, "resource_path": "/nodes", "params": {}});
    let mut c = connect().await;
    let sub = "/x-nmos/query/v1.3/subscriptions";
    let (_, _, sub) = send(&mut c, at, "POST", sub, JSON, &ask.to_string()).await;
    let href = sub["ws_href"].as_str().unwrap().to_string();
    // The subscription is deleted while its client sends.
    let (mut ws, _) = tokio_tungstenite::client_async(href.as_str(), connect().await)
        .await
        .unwrap();
    next_grain(&mut ws).await;
    let path = format!(
        "/x-nmos/query/v1.3/subscriptions/{}",
        sub["id"].as_str().unwrap()
    );
    assert_eq!(send(&mut c, at, "DELETE", &path, "", "").await.0, 204);
    for _ in 0..10 {
        let raw = ws.get_mut();
        raw.write_all(&[0; 5000]).await.expect("no reset");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let last = ws.next().await;
    assert!(matches!(last, Some(Ok(Message::Close(_)))), "{last:?}");
    // A client's own close is answered (RFC 6455 section 5.5.1).
    let ask =
        json!({"max_update_rate_ms": 1, "persist": true, "resource_path": "/nodes", "params": {}});
    let subs = "/x-nmos/query/v1.3/subscriptions";
    let (_, _, sub) = send(&mut c, at, "POST", subs, JSON, &ask.to_string()).await;
    let href = sub["ws_href"].as_str().unwrap().to_string();
    let (mut ws, _) = tokio_tungstenite::client_async(href.as_str(), connect().await)
        .await
        .unwrap();
    next_grain(&mut ws).await;
    ws.send(Message::Close(None)).await.unwrap();
    let last = ws.next().await;
    assert!(matches!(last, Some(Ok(Message::Close(_)))), "{last:?}");
    // A body that is too long is refused before it is read.
    let mut c = connect().await;
    let head = format!(
        "POST /x-nmos/registration/v1.3/resource HTTP/1.1\r\nHost: {at}\r\n{JSON}Content-Length: 900000\r\n\r\n"
    );
    c.write_all(head.as_bytes()).await.unwrap();
    for _ in 0..9 {
        c.write_all(&[b' '; 100_000]).await.expect("no reset");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(answer(&mut c).await.0, 413);
}
