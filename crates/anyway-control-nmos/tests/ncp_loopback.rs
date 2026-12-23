// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-12 sessions over loopback TCP (feature `is12-net`): the handshake's
//! refusals, the limits, commands and notifications.

use std::net::SocketAddr;
use std::time::Duration;

use anyway_control_nmos::api::Cors;
use anyway_control_nmos::ncp::monitor::{Observation, Reading};
use anyway_control_nmos::ncp::net::{Ncp, Options, Pieces};
use anyway_control_nmos::ncp::{Access, Config, Device, Direction, Monitored, NoLabels, PATH};
use anyway_control_nmos::Uuid;
use anyway_http::io::read_unchecked;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

fn receiver() -> Uuid {
    Uuid::new_v4([1; 16])
}

async fn start(options: Options, access: Access) -> (SocketAddr, Ncp) {
    start_with(options, access, Box::new(NoLabels)).await
}

async fn start_with(
    options: Options,
    access: Access,
    host: Box<dyn anyway_control_nmos::ncp::Host + Send>,
) -> (SocketAddr, Ncp) {
    let mut device = Device::new(Config::default(), "Desk");
    device.set_monitors(&[Monitored {
        id: receiver(),
        direction: Direction::Receiver,
        label: "Out 1-2".into(),
    }]);
    let ncp = Ncp::new(device, host, options);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let serving = ncp.clone();
    tokio::spawn(async move {
        loop {
            let (stream, peer) = listener.accept().await.unwrap();
            let ncp = serving.clone();
            tokio::spawn(async move {
                let mut stream = Pieces::new(stream);
                let request = read_unchecked(&mut stream, &mut Vec::new()).await.unwrap();
                ncp.upgrade(stream, &request, peer.ip(), access).await;
            });
        }
    });
    (at, ncp)
}

/// Asks for the upgrade; the answer's status, and the stream after its
/// head.
async fn ask(at: SocketAddr, path: &str, headers: &str) -> (u16, TcpStream) {
    let mut s = TcpStream::connect(at).await.unwrap();
    let head = format!("GET {path} HTTP/1.1\r\n{headers}\r\n");
    s.write_all(head.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    while !got.ends_with(b"\r\n\r\n") {
        got.push(s.read_u8().await.unwrap());
    }
    let text = String::from_utf8(got).unwrap();
    let status = text.split(' ').nth(1).unwrap().parse().unwrap();
    if status == 101 {
        // RFC 6455 section 1.3's example.
        assert!(text.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{text}");
    }
    (status, s)
}

const UPGRADE: &str = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

fn local(more: &str) -> String {
    format!("Host: 127.0.0.1\r\n{UPGRADE}{more}")
}

type Client = WebSocketStream<TcpStream>;

async fn open(at: SocketAddr, more: &str) -> Client {
    let (status, s) = ask(at, PATH, &local(more)).await;
    assert_eq!(status, 101);
    WebSocketStream::from_raw_socket(s, Role::Client, None).await
}

async fn next(ws: &mut Client) -> Value {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("an answer")
            .unwrap()
            .unwrap();
        if let Message::Text(t) = m {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

async fn say(ws: &mut Client, v: Value) -> Value {
    ws.send(Message::text(v.to_string())).await.unwrap();
    next(ws).await
}

fn set_delay(oid: u64) -> Value {
    json!({"messageType": 0, "commands": [{
        "handle": 1, "oid": oid, "methodId": {"level": 1, "index": 2},
        "arguments": {"id": {"level": 3, "index": 3}, "value": 5},
    }]})
}

const MONITOR: u64 = 100;

#[tokio::test]
async fn requests_that_are_refused() {
    let (at, ncp) = start(Options::default(), Access::Operate).await;
    for (path, headers, want) in [
        ("/x-nmos/ncp/v2.0", local(""), 404),
        ("/", local(""), 404),
        (PATH, format!("Host: evil.example\r\n{UPGRADE}"), 403),
        (PATH, local("Origin: http://evil.example\r\n"), 403),
        (PATH, local("Origin: null\r\n"), 403),
        (PATH, "Host: 127.0.0.1\r\n".to_string(), 426),
    ] {
        assert_eq!(ask(at, path, &headers).await.0, want, "{path} {headers}");
    }
    assert_eq!(ncp.sessions(), 0);
}

#[tokio::test]
async fn a_page_that_may_only_read_changes_nothing() {
    let mut options = Options::default();
    options.cors = Cors::AnyRead(vec!["http://desk.example".into()]);
    let (at, _ncp) = start(options, Access::Operate).await;
    for (origin, want) in [
        ("Origin: http://other.example\r\n", 401),
        ("Origin: http://desk.example\r\n", 200),
        ("", 200),
    ] {
        let mut ws = open(at, origin).await;
        let r = say(&mut ws, set_delay(MONITOR)).await;
        assert_eq!(r["responses"][0]["result"]["status"], want, "{origin}");
    }
}

#[tokio::test]
async fn a_status_that_moves_is_told_and_an_error_keeps_the_socket() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let mut ws = open(at, "").await;
    let r = say(&mut ws, json!({"messageType": 9})).await;
    assert_eq!((&r["messageType"], &r["status"]), (&json!(5), &json!(400)));
    ws.send(Message::Binary(vec![1, 2].into())).await.unwrap();
    assert_eq!(next(&mut ws).await["messageType"], 5);
    let r = say(
        &mut ws,
        json!({"messageType": 3, "subscriptions": [MONITOR]}),
    )
    .await;
    assert_eq!(r["subscriptions"], json!([MONITOR]));
    let o = Observation {
        active: true,
        activation: 1,
        taken: 0,
        alive: 0,
        link: Reading::Healthy,
        connection: Reading::Healthy,
        synchronization: Reading::NotUsed,
        source: Some("internal".into()),
        stream: Reading::Healthy,
        lost: vec![],
        late: vec![],
    };
    assert!(ncp.with_device(|d, now| d.observe(Direction::Receiver, receiver(), &o, now)));
    let n = next(&mut ws).await;
    let overall = &n["notifications"][0]["eventData"];
    assert_eq!(overall["propertyId"], json!({"level": 3, "index": 1}));
    assert_eq!(overall["value"], 1);
}

#[tokio::test]
async fn sessions_are_limited_and_their_places_given_back() {
    let mut options = Options::default();
    options.max_per_peer = 2;
    let (at, ncp) = start(options, Access::Read).await;
    let one = open(at, "").await;
    let _two = open(at, "").await;
    assert_eq!(ask(at, PATH, &local("")).await.0, 503);
    assert_eq!(ncp.sessions(), 2);
    drop(one);
    for _ in 0..100 {
        if ncp.sessions() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _three = open(at, "").await;
}

#[tokio::test]
async fn a_controller_that_does_not_read_is_dropped() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let mut ws = open(at, "").await;
    say(&mut ws, json!({"messageType": 3, "subscriptions": [2]})).await;
    // It never reads again, while the device's name goes on changing.
    let long = "x".repeat(200_000);
    let mut ended = false;
    for i in 0..2_000 {
        ncp.with_device(|d, _| d.set_name(&format!("{i}{long}")));
        tokio::task::yield_now().await;
        if ncp.sessions() == 0 {
            ended = true;
            break;
        }
        if i > 200 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert!(ended, "still held");
}

#[tokio::test]
async fn a_peer_that_has_gone_is_found_by_the_ping() {
    let mut options = Options::default();
    options.ping_interval = Duration::from_millis(100);
    let (at, ncp) = start(options, Access::Read).await;
    // A socket that stays open and answers no ping.
    let (status, _silent) = ask(at, PATH, &local("")).await;
    assert_eq!(status, 101);
    for _ in 0..100 {
        if ncp.sessions() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("still held");
}

/// Waits until the server holds this many sessions.
async fn until_sessions(ncp: &Ncp, n: usize) {
    for _ in 0..500 {
        if ncp.sessions() == n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{} sessions, not {n}", ncp.sessions());
}

/// An answer queued for each ping took 1.79 GB in 25 s, outside every
/// count: the connection must end once it takes no bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_that_pings_and_never_reads_is_closed() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let mut raw = socket.connect(at).await.unwrap();
    raw.write_all(format!("GET {PATH} HTTP/1.1\r\n{}\r\n", local("")).as_bytes())
        .await
        .unwrap();
    // A ping of 125 bytes, its mask zero (RFC 6455 section 5.2).
    let mut ping = vec![0x89, 0x80 | 125, 0, 0, 0, 0];
    ping.extend([b'p'; 125]);
    let pings = ping.repeat(512);
    let flood = async { while raw.write_all(&pings).await.is_ok() {} };
    assert!(
        tokio::time::timeout(Duration::from_secs(25), flood)
            .await
            .is_ok(),
        "still open"
    );
    until_sessions(&ncp, 0).await;
}

#[tokio::test]
async fn a_program_that_stops_ends_its_sessions_and_takes_no_more() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let mut ws = open(at, "").await;
    assert_eq!(ncp.sessions(), 1);
    ncp.close();
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(m)) = ws.next().await {
            assert!(!m.is_text(), "{m}");
        }
    });
    ended.await.expect("closed");
    until_sessions(&ncp, 0).await;
    assert_eq!(ask(at, PATH, &local("")).await.0, 503);
}

#[tokio::test]
async fn a_program_that_stops_telling_is_not_shown_as_it_was() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let mut ws = open(at, "").await;
    let o = Observation {
        active: false,
        activation: 1,
        taken: 0,
        alive: 0,
        link: Reading::Healthy,
        connection: Reading::Healthy,
        synchronization: Reading::NotUsed,
        source: None,
        stream: Reading::Healthy,
        lost: vec![],
        late: vec![],
    };
    ncp.with_device(|d, now| d.observe(Direction::Receiver, receiver(), &o, now));
    say(
        &mut ws,
        json!({"messageType": 3, "subscriptions": [MONITOR]}),
    )
    .await;
    // Nothing more is told, and nothing is asked: it is told by itself.
    let n = next(&mut ws).await;
    let link = &n["notifications"][0]["eventData"];
    assert_eq!(link["propertyId"], json!({"level": 4, "index": 1}));
    assert_eq!(link["value"], 2);
}

/// Several addresses that hold every place do not keep another out.
#[cfg(target_os = "linux")] // the whole of 127.0.0.0/8 is there
#[tokio::test]
async fn an_address_with_no_session_gets_the_place_of_the_one_with_most() {
    let mut options = Options::default();
    options.max_sessions = 6;
    options.max_per_peer = 3;
    let (at, ncp) = start(options, Access::Read).await;
    let from = |last: u8| async move {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(([127, 0, 0, last], 0).into()).unwrap();
        let mut s = socket.connect(at).await.unwrap();
        s.write_all(format!("GET {PATH} HTTP/1.1\r\n{}\r\n", local("")).as_bytes())
            .await
            .unwrap();
        let mut head = [0u8; 12];
        s.read_exact(&mut head).await.unwrap();
        (String::from_utf8_lossy(&head[9..]).into_owned(), s)
    };
    let mut held = Vec::new();
    for last in [11, 11, 11, 12, 12, 12] {
        let (status, s) = from(last).await;
        assert_eq!(status, "101");
        held.push(s);
    }
    until_sessions(&ncp, 6).await;
    // A new address is let in; one that has its share is not.
    let (status, _third) = from(13).await;
    assert_eq!(status, "101");
    until_sessions(&ncp, 6).await;
    assert_eq!(from(11).await.0, "503");
    assert_eq!(from(12).await.0, "503");
}

#[tokio::test]
async fn a_flood_of_pongs_ends_the_session() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let (status, mut raw) = ask(at, PATH, &local("")).await;
    assert_eq!(status, 101);
    // An empty pong, its mask zero. A few are nothing.
    let pong = [0x8a, 0x80, 0, 0, 0, 0];
    raw.write_all(&pong.repeat(10)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(ncp.sessions(), 1);
    let _ = raw.write_all(&pong.repeat(3_000)).await;
    until_sessions(&ncp, 0).await;
}

/// Keeps what the program is told.
#[derive(Clone, Default)]
struct Said(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl anyway_control_nmos::ncp::Host for Said {
    fn keep_label(&mut self, _: &[String], _: Option<&str>) -> Result<(), String> {
        Err("none".into())
    }
    fn note(&mut self, _: std::net::IpAddr, what: &str) {
        self.0.lock().unwrap().push(what.into());
    }
}

/// The close code and the reason a server gives.
async fn closed(ws: &mut Client) -> (u16, String) {
    let end = async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(Some(f)))) => return (f.code.into(), f.reason.to_string()),
                Some(Ok(_)) => {}
                other => panic!("no reason: {other:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), end)
        .await
        .expect("closed")
}

#[tokio::test]
async fn a_session_ended_or_refused_for_a_limit_says_so() {
    let said = Said::default();
    let mut options = Options::default();
    options.max_per_peer = 1;
    let (at, ncp) = start_with(options, Access::Read, Box::new(said.clone())).await;
    let mut ws = open(at, "").await;
    assert_eq!(ask(at, PATH, &local("")).await.0, 503);
    let long = "x".repeat(200_000);
    ws.send(Message::text(long)).await.unwrap();
    let (code, reason) = closed(&mut ws).await;
    assert_eq!((code, reason.as_str()), (1009, "the message is too long"));
    until_sessions(&ncp, 0).await;
    // The refusal is told; the close, of the same address within 10 s, is
    // counted for the next.
    let lines = said.0.lock().unwrap().clone();
    assert_eq!(
        lines,
        ["a status session was refused: 1 are open, of 16, 1 from one address"]
    );
    let mut ws = open(at, "").await;
    ncp.close();
    assert_eq!(closed(&mut ws).await, (1001, "the device stops".into()));
}

/// A connection closed with bytes unread is reset, and Windows then takes
/// from the peer what it had not read yet.
#[tokio::test]
async fn one_that_still_sends_when_it_is_closed_reads_why() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let (_, mut s) = ask(at, PATH, &local("")).await;
    // The head of a message that is too long, and then all of it.
    let len = 900_000u64;
    let mut head = vec![0x81, 0x80 | 127];
    head.extend(len.to_be_bytes());
    head.extend([0; 4]);
    s.write_all(&head).await.unwrap();
    for _ in 0..len / 100_000 {
        s.write_all(&[b' '; 100_000]).await.expect("no reset");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut got = Vec::new();
    s.read_to_end(&mut got).await.expect("no reset");
    // One close frame: 1009 and the reason.
    assert_eq!(got[..4], [0x88, got.len() as u8 - 2, 0x03, 0xf1]);
    assert_eq!(&got[4..], b"the message is too long");
    drop(s);
    until_sessions(&ncp, 0).await;
}

/// One that never closes and goes on sending has its place for a second.
#[tokio::test]
async fn one_that_goes_on_sending_after_it_is_closed_is_let_go() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let mut ws = open(at, "").await;
    ws.send(Message::text("x".repeat(200_000))).await.unwrap();
    assert_eq!(closed(&mut ws).await.0, 1009);
    let since = std::time::Instant::now();
    let mut s = ws.into_inner();
    let mut sent = 0;
    while s.write_all(&[0; 500]).await.is_ok() {
        sent += 500;
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(since.elapsed() < Duration::from_secs(10), "{sent} sent");
    }
    assert!(since.elapsed() >= Duration::from_millis(500), "{sent} sent");
    until_sessions(&ncp, 0).await;
}

/// RFC 6455 section 5.5.1: a close is answered with one.
#[tokio::test]
async fn a_close_is_answered() {
    let (at, ncp) = start(Options::default(), Access::Read).await;
    let mut ws = open(at, "").await;
    let close = CloseFrame {
        code: 1000.into(),
        reason: "done".into(),
    };
    ws.send(Message::Close(Some(close))).await.unwrap();
    assert_eq!(closed(&mut ws).await.0, 1000);
    drop(ws);
    until_sessions(&ncp, 0).await;
}

#[tokio::test]
async fn one_that_does_not_read_is_closed_and_told_of() {
    let said = Said::default();
    let mut options = Options::default();
    options.max_waiting_bytes = 300_000;
    let (at, ncp) = start_with(options, Access::Read, Box::new(said.clone())).await;
    let mut ws = open(at, "").await;
    say(&mut ws, json!({"messageType": 3, "subscriptions": [2]})).await;
    let long = "x".repeat(200_000);
    for i in 0..200 {
        ncp.with_device(|d, _| d.set_name(&format!("{i}{long}")));
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(ncp.waiting_bytes() <= 600_000);
    }
    until_sessions(&ncp, 0).await;
    let lines = said.0.lock().unwrap().clone();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("a status session was closed: it does not read what it is sent ("),
        "{lines:?}"
    );
}
