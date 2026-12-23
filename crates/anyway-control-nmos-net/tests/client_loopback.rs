// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The transport over real sockets, on loopback TCP only: a registry of
//! ours read and followed, and WebSocket peers that send too much, too
//! slowly, or nothing.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyway_control_nmos::controller::mirror::{Closed, Config, Failure, Freshness};
use anyway_control_nmos::controller::sources::{Found, Limits, Standing};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::registry::{self, Registry};
use anyway_control_nmos_net::controller::client::{Network, SMALL};
use anyway_control_nmos_net::controller::reader::Reader;
use anyway_control_nmos_net::controller::transport::{HttpCall, HttpEnd, Socket, Transport};
use anyway_control_nmos_net::peer::PeerFilter;
use anyway_control_nmos_net::registry::{serve, Options};
use anyway_http::client::Client;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn network() -> Network {
    Network::new(Client::new(|to| to.ip().is_loopback()).with_loopback())
}

fn call(addr: SocketAddr, method: &'static str, target: &str, body: Option<&Value>) -> HttpCall {
    HttpCall {
        addr: addr.into(),
        method,
        target: target.into(),
        body: body.map(|b| b.to_string().into_bytes()),
        limit: 1 << 20,
        timeout: ms(5_000),
    }
}

async fn registry_at(addr: &str) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(addr).await.unwrap();
    let at = listener.local_addr().unwrap();
    let mut options = Options::default();
    options.peers = PeerFilter::loopback();
    let registry = Registry::new(registry::Config::new(Uuid::new_v4([7; 16]))).unwrap();
    let (_handle, serving) = serve(listener, registry, options);
    (at, tokio::spawn(serving))
}

fn id(n: u8) -> Uuid {
    Uuid::new_v4([n; 16])
}

async fn register(net: &Network, at: SocketAddr, n: u8) {
    let node = json!({"type": "node", "data": {
        "id": id(n), "version": "1:0", "label": format!("Node {n}"), "description": "",
        "tags": {}, "href": "http://192.0.2.10/", "hostname": "a", "caps": {},
        "api": {"versions": ["v1.3"], "endpoints": []}, "services": [], "clocks": [],
        "interfaces": []}});
    let post = call(
        at,
        "POST",
        "/x-nmos/registration/v1.3/resource",
        Some(&node),
    );
    match net.http(post, Arc::new(|| ())).await {
        HttpEnd::Answer(head, _) => assert_eq!(head.status, 201),
        other => panic!("{other:?}"),
    }
}

async fn wait(what: &str, so: impl Fn() -> bool) {
    let from = Instant::now();
    while !so() {
        assert!(from.elapsed() < ms(30_000), "never: {what}");
        tokio::time::sleep(ms(20)).await;
    }
    println!("{what}: {:?}", from.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registry_is_read_followed_lost_and_read_again() {
    let net = network();
    let (at, serving) = registry_at("127.0.0.1:0").await;
    register(&net, at, 1).await;
    let reader = Reader::start(
        Arc::new(net.clone()),
        Config::default(),
        Limits::default(),
        1,
    );
    let found = Found {
        addr: at.into(),
        priority: 0,
        not_used: None,
        named: true,
        by_dns: false,
    };
    reader.set_registries(&[found]);
    let live = || {
        let standing = reader.with(|s| s.registries().next().map(|(_, s)| s));
        standing == Some(Standing::Read(Freshness::Live))
    };
    let nodes = || reader.with(|s| s.iter(Kind::Node).count());
    wait("live", live).await;
    assert_eq!(nodes(), 1);
    register(&net, at, 2).await;
    wait("the second by its subscription", || nodes() == 2).await;
    // It goes, and another is started at its address: with nothing in it.
    serving.abort();
    let _ = serving.await;
    wait("lost", || !live()).await;
    assert_eq!(nodes(), 2, "still shown");
    let (_, _serving) = registry_at(&at.to_string()).await;
    register(&net, at, 3).await;
    wait("live again", || live() && nodes() == 1).await;
    // Nobody there, and one that this client may not call.
    let end = |net: Network, at: &str| {
        let get = call(at.parse().unwrap(), "GET", "/", None);
        async move { net.http(get, Arc::new(|| ())).await }
    };
    let none = HttpEnd::Failed(Failure::NoConnection);
    assert_eq!(end(net.clone(), "127.0.0.1:1").await, none);
    assert_eq!(end(net.clone(), "192.0.2.1:80").await, none);
    let strict = Network::new(Client::new(|_| true));
    assert_eq!(end(strict, &at.to_string()).await, none, "this machine");
}

/// A WebSocket server that does `what` with each connection.
async fn peer<F>(
    what: impl Fn(WebSocketStream<TcpStream>) -> F + Send + Sync + 'static,
) -> SocketAddr
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let what = Arc::new(what);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let what = Arc::clone(&what);
            tokio::spawn(async move {
                if let Ok(ws) = tokio_tungstenite::accept_async(stream).await {
                    what(ws).await;
                }
            });
        }
    });
    at
}

async fn open(net: &Network, at: SocketAddr) -> Box<dyn Socket> {
    let opened = net.open(at.into(), "/ws".into(), ms(5_000)).await;
    opened.expect("it opens")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_is_read_up_to_its_limit() {
    let net = network();
    let at = peer(|mut ws| async move {
        for n in [100_000, 10, 1_000, 200_000] {
            let _ = ws.send(Message::Ping(vec![1].into())).await;
            let _ = ws.send(Message::text("x".repeat(n))).await;
        }
        while ws.next().await.is_some() {}
    })
    .await;
    // The first may be larger than those after it.
    let mut s = open(&net, at).await;
    assert_eq!(s.next(100_000).await.unwrap().len(), 100_000);
    assert_eq!(s.next(1_000).await.unwrap().len(), 10);
    assert_eq!(s.next(1_000).await.unwrap().len(), 1_000);
    assert_eq!(s.next(1_000).await, Err(Closed::TooLarge));
    assert_eq!(s.next(1_000).await, Err(Closed::Other), "it is over");
    let mut s = open(&net, at).await;
    assert_eq!(s.next(99_999).await, Err(Closed::TooLarge));
    // A peer that ends.
    let at = peer(|mut ws| async move {
        let _ = ws.close(None).await;
    })
    .await;
    assert_eq!(open(&net, at).await.next(10).await, Err(Closed::Other));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_large_message_is_read_at_a_time() {
    // Every peer sends 8 MB as fast as it is taken, and notes how much was.
    const SIZE: usize = 8_000_000;
    let taken: Arc<Mutex<Vec<usize>>> = Arc::default();
    let hold = Arc::new(tokio::sync::Semaphore::new(0));
    let (log, held) = (Arc::clone(&taken), Arc::clone(&hold));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (log, held) = (Arc::clone(&log), Arc::clone(&held));
            tokio::spawn(async move {
                let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let mut raw = ws.into_inner();
                let n = {
                    let mut log = log.lock().unwrap();
                    log.push(0);
                    log.len() - 1
                };
                // A text frame of that length, by hand; the last byte waits.
                let mut head = vec![0x81, 127];
                head.extend_from_slice(&(SIZE as u64).to_be_bytes());
                raw.write_all(&head).await.unwrap();
                let chunk = [b'x'; 10_000];
                for k in 0..SIZE / chunk.len() {
                    if k == SIZE / chunk.len() - 1 {
                        let _ = held.acquire().await;
                    }
                    raw.write_all(&chunk).await.unwrap();
                    log.lock().unwrap()[n] += chunk.len();
                }
                let _ = raw.read(&mut [0; 100]).await;
            });
        }
    });
    let net = network();
    let mut reads = Vec::new();
    for _ in 0..4 {
        let mut s = open(&net, at).await;
        reads.push(tokio::spawn(
            async move { s.next(SIZE).await.map(|t| t.len()) },
        ));
    }
    // One goes on to its last piece. Of the others is taken what their
    // sockets hold (some MB at most, in the system), and little by us.
    let whole = SIZE - 10_000;
    wait("one is nearly in", || {
        taken.lock().unwrap().contains(&whole)
    })
    .await;
    tokio::time::sleep(ms(500)).await;
    let now = taken.lock().unwrap().clone();
    println!("taken by each peer's socket: {now:?}; read by us at least {SMALL} each");
    assert_eq!(now.iter().filter(|n| **n == whole).count(), 1, "{now:?}");
    hold.add_permits(100);
    for read in reads {
        assert_eq!(read.await.unwrap(), Ok(SIZE));
    }
}
