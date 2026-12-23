// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the IS-12 sessions hold at their limits, measured by an allocator
//! that counts: every session open, none reading, each with as much waiting
//! as it may have, and each sending the longest messages. One test in this
//! file, since the count is of the whole program.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

use anyway_control_nmos::ncp::net::{Ncp, Options, Pieces};
use anyway_control_nmos::ncp::{Access, Config, Device, NoLabels, PATH};
use anyway_http::io::read_unchecked;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is handed to the system's allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = LIVE.fetch_add(layout.size(), SeqCst) + layout.size();
        PEAK.fetch_max(now, SeqCst);
        // SAFETY: as the caller promises.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), SeqCst);
        // SAFETY: as the caller promises.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// A text message as a client frames it, its mask zero (RFC 6455 section
/// 5.2).
fn frame(text: &[u8]) -> Vec<u8> {
    let mut f = vec![0x81, 0x80 | 127];
    f.extend((text.len() as u64).to_be_bytes());
    f.extend([0; 4]);
    f.extend(text);
    f
}

/// Opens every place with clients that read nothing, fills all there is to
/// fill, and gives the most bytes held meanwhile beyond what the model held
/// before, and the most that waited.
async fn filled(options: Options) -> (usize, usize) {
    let sessions = options.max_sessions;
    let total = options.max_waiting_total;
    let ncp = Ncp::new(
        Device::new(Config::default(), "Desk"),
        Box::new(NoLabels),
        options,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let serving = ncp.clone();
    let accept = tokio::spawn(async move {
        while let Ok((stream, peer)) = listener.accept().await {
            let ncp = serving.clone();
            tokio::spawn(async move {
                let mut stream = Pieces::new(stream);
                if let Ok(r) = read_unchecked(&mut stream, &mut Vec::new()).await {
                    ncp.upgrade(stream, &r, peer.ip(), Access::Read).await;
                }
            });
        }
    });
    let subscribe = frame(br#"{"messageType":3,"subscriptions":[2]}"#);
    let mut long = br#"{"messageType":0,"commands":["#.to_vec();
    let one = br#"{"handle":1,"oid":3,"methodId":{"level":1,"index":1},"arguments":{"id":{"level":3,"index":2}}},"#;
    while long.len() < 24_000 {
        long.extend(one);
    }
    long.pop();
    long.extend(b"]}");
    let long = frame(&long);

    let before = LIVE.load(SeqCst);
    PEAK.store(before, SeqCst);
    let mut clients: Vec<TcpStream> = Vec::new();
    for _ in 0..sessions {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        let mut c = socket.connect(at).await.unwrap();
        let ask = format!("GET {PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n");
        c.write_all(ask.as_bytes()).await.unwrap();
        let mut head = [0u8; 12];
        c.read_exact(&mut head).await.unwrap();
        assert_eq!(&head[9..], b"101");
        c.write_all(&subscribe).await.unwrap();
        clients.push(c);
    }
    let mut most = 0;
    // Under the 5 s after which one that takes nothing is closed.
    for round in 0..300usize {
        for c in &mut clients {
            let _ = c.try_write(&long);
        }
        let name = format!("{round}{}", "x".repeat(20_000));
        ncp.with_device(|d, _| d.set_name(&name));
        most = most.max(ncp.waiting_bytes());
        assert!(most <= total, "{most} of {total}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let peak = PEAK.load(SeqCst) - before;
    accept.abort();
    (peak, most)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_session_at_its_limits_stays_in_the_budget() {
    let mut small = Options::default();
    small.max_sessions = 4;
    small.max_per_peer = 4;
    small.max_waiting_bytes = 256 * 1024;
    small.max_waiting_total = 1024 * 1024;
    small.max_response_bytes = 64 * 1024;
    let (peak, waited) = filled(small).await;
    println!("small: {peak} bytes at most, {waited} waiting");
    assert!(waited > 256 * 1024, "filled: {waited}");
    assert!(peak < 3 * 1024 * 1024, "{peak}");

    let mut ordinary = Options::default();
    ordinary.max_per_peer = ordinary.max_sessions;
    let (peak, waited) = filled(ordinary).await;
    println!("ordinary: {peak} bytes at most, {waited} waiting");
    assert!(waited > 6 * 1024 * 1024, "filled: {waited}");
    assert!(peak < 32 * 1024 * 1024, "{peak}");
}
