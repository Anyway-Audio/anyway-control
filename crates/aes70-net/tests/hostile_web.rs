// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The browser's side here is a WsStream in the client role, which only
// the unstable WsStream::new makes.
#![cfg(all(
    feature = "web",
    feature = "controller",
    feature = "unstable-tungstenite"
))]

//! Hostile peers of the web listener beside a good WebSocket client,
//! through the device server, with a counting allocator over the whole
//! binary (this file holds only this test), in turn:
//!
//! 1. 1,000 TCP connections from one address at once that send nothing:
//!    at most 16 are held (the pool; past 4 without a head, a newcomer
//!    closes the address's oldest such once its 100 ms grace is over),
//!    the rest closed; those held get 408 after 5 s.
//! 2. A request head sent a byte every 100 ms: 408 at 5 s from accept,
//!    the bound being on the whole head, not on each read.
//! 3. An upgrade, then the header of a binary message of 64 KiB + 1:
//!    closed with 1009, every time.
//! 4. An upgrade, then fragments of 1 KiB with no final one, past 64 KiB:
//!    closed with 1009, every time.
//! 5. An upgrade, then 10,000 empty fragments and an empty final one:
//!    nothing grows, nothing closes, a command after them is answered.
//! 6. An upgrade, then commands with long answers, never read: the device
//!    closes the session past `Limits::max_queued_bytes`, as over TCP.
//!
//! After each: the server task runs, the good client is answered, the
//! device's sessions return to the good one alone, and the peak of live
//! bytes above the baseline is under the bound stated for that case.

use aes70_controller::generated::OcaGainProxy;
use aes70_device::controls::Gain;
use aes70_device::model::{oca_block, oca_device_manager, MethodId};
use aes70_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Params, Pdu};
use aes70_device::{Block, Device, DeviceInfo, Limits};
use aes70_net::controller::{connect_stream, Client};
use aes70_net::device::{DeviceHandle, Server};
use aes70_net::web::{File, WebOptions, HEAD_TIMEOUT, MAX_HANDSHAKES, MAX_HEAD_BYTES};
use aes70_net::ws::{WsStream, MAX_MESSAGE_BYTES};
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Read as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Bytes allocated and not yet freed, by every thread of the binary.
static LIVE: AtomicIsize = AtomicIsize::new(0);
/// The highest `LIVE` reached since it was last reset.
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn record(delta: isize) {
    let live = LIVE.fetch_add(delta, Ordering::Relaxed) + delta;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

/// The system allocator, counting.
struct Counting;

// SAFETY: every call is passed on to `System` unchanged; the counters are
// atomics that never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize);
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize);
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(-(layout.size() as isize));
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size as isize - layout.size() as isize);
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);

/// What one connection may hold between accept and session, as this test
/// bounds it: its head buffer (8 KiB) and the rest of its handshake's
/// state (tungstenite's 4 KiB read buffer, the parsed head, the answer,
/// the future itself) in 24 KiB more.
const PRE_SESSION_BYTES: isize = (MAX_HEAD_BYTES + 24 * 1024) as isize;

/// What a WebSocket adds to a session beside what a TCP connection holds
/// (see `ws`): four messages of 64 KiB, a 4 KiB read buffer, headers and
/// control frames.
const WS_EXTRA_BYTES: isize = (4 * MAX_MESSAGE_BYTES + 5 * 1024) as isize;

static PAGE: &[u8] = b"<!doctype html><title>Amp</title>";
static FILES: &[File] = &[File::new("/index.html", "text/html", PAGE)];

/// The amp: two channel blocks with a gain each.
fn amp() -> (Device, u32, u32) {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let mut dev = Device::new(info, Limits::default());
    let root = dev.root();
    let mut gain = 0;
    for role in ["Ch 1", "Ch 2"] {
        let block = dev.add(root, role, Block::new()).unwrap();
        gain = dev
            .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
            .unwrap()
            .ono();
    }
    let root = root.ono();
    (dev, root, gain)
}

/// A command PDU calling `method` on `ono`, `n` times.
fn commands<P: Params>(n: u32, ono: u32, method: MethodId, params: &P) -> Vec<u8> {
    let mut buf = Vec::new();
    let template = Command::with_params(0, ono, method, params, &mut buf).unwrap();
    let messages = (1..=n)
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

/// A masked client frame (mask 1, 2, 3, 4).
fn frame(opcode: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
    match payload.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n < 65536 => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    let mask = [1u8, 2, 3, 4];
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// A raw TCP connection upgraded to a WebSocket (the 101 read).
async fn raw_upgrade(addr: SocketAddr) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET / HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: AES70-OCP.1\r\n\r\n"
    );
    s.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut b = [0u8; 1];
        s.read_exact(&mut b).await.unwrap();
        head.push(b[0]);
    }
    assert!(
        head.starts_with(b"HTTP/1.1 101 "),
        "{}",
        String::from_utf8_lossy(&head)
    );
    s
}

/// How a hostile WebSocket ended, as the client saw it.
#[derive(Debug, PartialEq, Eq)]
enum End {
    /// A close frame with this code.
    Close(u16),
    /// The end of the stream, or a reset, without a close frame read.
    Gone,
}

/// Reads server frames until a close frame or the end; other frames are
/// skipped. Panics past [`PATIENCE`].
async fn read_end<R: AsyncReadExt + Unpin>(r: &mut R) -> End {
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        // Whole frames in `buf`: server frames are not masked.
        while buf.len() >= 2 {
            let len7 = (buf[1] & 0x7f) as usize;
            let (len, at) = match len7 {
                126 if buf.len() >= 4 => (u16::from_be_bytes([buf[2], buf[3]]) as usize, 4),
                127 if buf.len() >= 10 => (
                    u64::from_be_bytes(buf[2..10].try_into().unwrap()) as usize,
                    10,
                ),
                126 | 127 => break,
                n => (n, 2),
            };
            if buf.len() < at + len {
                break;
            }
            if buf[0] & 0x0f == 0x8 {
                return match len {
                    0 => End::Close(1005),
                    _ => End::Close(u16::from_be_bytes([buf[at], buf[at + 1]])),
                };
            }
            buf.drain(..at + len);
        }
        let n = tokio::time::timeout(PATIENCE, r.read(&mut chunk))
            .await
            .expect("the server neither sent nor closed")
            .unwrap_or(0);
        if n == 0 {
            return End::Gone;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// The good client: the controller client of this crate over a WebSocket.
async fn good_client(addr: SocketAddr) -> Client {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut request = format!("ws://{addr}/").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("sec-websocket-protocol", "AES70-OCP.1".parse().unwrap());
    let (ws, _) = client_async(request, tcp).await.unwrap();
    connect_stream(WsStream::new(ws), aes70_controller::Limits::default())
}

/// The good client's check: a gain set and read back.
async fn check(client: &Client, gain: u32) {
    let proxy: OcaGainProxy<Client> = client.object(gain);
    tokio::time::timeout(PATIENCE, async {
        proxy.set_gain(-3.0).await.unwrap();
        assert_eq!(proxy.get_gain().await.unwrap().0, -3.0);
    })
    .await
    .expect("the good client was not answered");
}

async fn sessions_open(handle: &DeviceHandle) -> usize {
    handle.with(|d| d.sessions_open()).await.unwrap()
}

/// Waits until only the good session is open.
async fn only_the_good_one(handle: &DeviceHandle, what: &str) {
    let deadline = Instant::now() + PATIENCE;
    while sessions_open(handle).await != 1 {
        assert!(
            Instant::now() < deadline,
            "{what}: hostile sessions still open after 30 s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The peak above `baseline` since `PEAK` was last reset, checked against
/// `bound` and printed.
fn peak(what: &str, baseline: isize, bound: isize) -> isize {
    let p = PEAK.load(Ordering::Relaxed) - baseline;
    let left = LIVE.load(Ordering::Relaxed) - baseline;
    println!("{what}: peak {p} B above the baseline (bound {bound} B), {left} B left");
    assert!(
        p <= bound,
        "{what}: peak {p} B above the baseline, past {bound} B"
    );
    p
}

fn reset_peak() {
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
}

#[tokio::test(flavor = "current_thread")]
async fn hostile_web_peers_beside_a_good_one() {
    let (dev, root, gain) = amp();
    let (server, handle) = Server::builder(dev)
        .web("127.0.0.1:0".parse().unwrap(), WebOptions::new(FILES))
        .start()
        .await
        .unwrap();
    let addr = server.bound()[0].addr;
    let run = tokio::spawn(server.run());
    let good = good_client(addr).await;
    check(&good, gain).await;
    assert_eq!(sessions_open(&handle).await, 1);
    let baseline = LIVE.load(Ordering::Relaxed);

    let limits = Limits::default();
    // tests/hostile_device.rs's bound for one hostile TCP session: the
    // core's (crates/aes70-device/tests/hostile.rs), one queue held by the
    // adapter, and 1 MiB (its read chunk and the rest).
    let b_core = 2 * (limits.max_pdu_len + limits.max_queued_bytes);
    let tcp_bound = (b_core + limits.max_queued_bytes + (1 << 20)) as isize;
    let session_bound = tcp_bound + WS_EXTRA_BYTES;
    // Every place taken, one more waiting, and slack.
    let idle_bound = (MAX_HANDSHAKES as isize + 1) * PRE_SESSION_BYTES + (64 << 10);

    // 1. 1,000 connections that send nothing. std sockets: no allocation
    // of their own in this process beyond the Vec.
    reset_peak();
    let started = Instant::now();
    let mut idle = tokio::task::spawn_blocking(move || {
        (0..1000)
            .map(|_| std::net::TcpStream::connect(addr).unwrap())
            .collect::<Vec<_>>()
    })
    .await
    .unwrap();
    let open = |idle: &mut Vec<std::net::TcpStream>| {
        idle.iter_mut()
            .map(|s| {
                s.set_nonblocking(true).unwrap();
                let mut b = [0u8; 1];
                matches!(s.read(&mut b), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
            })
            .filter(|&open| open)
            .count()
    };
    let deadline = Instant::now() + PATIENCE;
    while open(&mut idle) > MAX_HANDSHAKES {
        assert!(
            Instant::now() < deadline,
            "more than 16 idle connections kept"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let kept = open(&mut idle);
    println!("1,000 idle: {kept} kept after {:?}", started.elapsed());
    // A burst from one address: at most its 4 without a head, and those
    // still in their grace (100 ms), under the pool's 16.
    assert!(kept <= MAX_HANDSHAKES);
    check(&good, gain).await;
    // The ones kept get 408 once their 5 s have passed.
    let answers = tokio::task::spawn_blocking(move || {
        idle.into_iter()
            .filter_map(|mut s| {
                s.set_nonblocking(false).unwrap();
                s.set_read_timeout(Some(PATIENCE)).unwrap();
                let mut out = Vec::new();
                let _ = s.read_to_end(&mut out);
                (!out.is_empty()).then(|| String::from_utf8_lossy(&out).into_owned())
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap();
    assert_eq!(answers.len(), kept);
    assert!(
        answers.iter().all(|a| a.starts_with("HTTP/1.1 408 ")),
        "{answers:?}"
    );
    assert!(started.elapsed() >= HEAD_TIMEOUT);
    peak("1,000 idle connections", baseline, idle_bound);
    check(&good, gain).await;

    // 2. A head a byte at a time, every 100 ms.
    reset_peak();
    let mut slow = TcpStream::connect(addr).await.unwrap();
    let started = Instant::now();
    let head = b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Slow: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n\r\n";
    let (mut slow_read, mut slow_write) = slow.split();
    let write = async {
        for b in head {
            if slow_write.write_all(&[*b]).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let read = async {
        let mut out = Vec::new();
        let _ = tokio::time::timeout(PATIENCE, slow_read.read_to_end(&mut out)).await;
        (out, started.elapsed())
    };
    let ((out, at), ()) = tokio::join!(read, write);
    let answer = String::from_utf8_lossy(&out);
    println!(
        "a byte every 100 ms: {:?} after {at:?}",
        answer.lines().next()
    );
    assert!(answer.starts_with("HTTP/1.1 408 "), "{answer}");
    assert!(
        at >= HEAD_TIMEOUT && at < HEAD_TIMEOUT + Duration::from_secs(3),
        "{at:?}"
    );
    peak("a slow head", baseline, idle_bound);
    check(&good, gain).await;

    // 3. The header of one message of 64 KiB + 1, its payload never sent:
    // every byte sent is read, so the close is never raced by a reset.
    reset_peak();
    let mut s = raw_upgrade(addr).await;
    let mut header = vec![0x82, 0x80 | 127];
    header.extend_from_slice(&(MAX_MESSAGE_BYTES as u64 + 1).to_be_bytes());
    header.extend_from_slice(&[1, 2, 3, 4]);
    s.write_all(&header).await.unwrap();
    let end = read_end(&mut s).await;
    println!("64 KiB + 1: {end:?}");
    assert_eq!(end, End::Close(1009));
    drop(s);
    only_the_good_one(&handle, "64 KiB + 1").await;
    peak("64 KiB + 1", baseline, session_bound);
    check(&good, gain).await;

    // 4. Fragments of 1 KiB with no final one, until they pass 64 KiB (65
    // of them); then nothing more is sent, so every byte sent is read.
    reset_peak();
    let mut s = raw_upgrade(addr).await;
    let mut fragments = frame(0x2, false, &[1u8; 1024]);
    for _ in 0..64 {
        fragments.extend_from_slice(&frame(0x0, false, &[1u8; 1024]));
    }
    s.write_all(&fragments).await.unwrap();
    drop(fragments);
    let end = read_end(&mut s).await;
    println!("fragments past 64 KiB: {end:?}");
    assert_eq!(end, End::Close(1009));
    drop(s);
    only_the_good_one(&handle, "fragments past 64 KiB").await;
    peak("fragments past 64 KiB", baseline, session_bound);
    check(&good, gain).await;

    // 5. Empty fragments: nothing grows, nothing closes.
    reset_peak();
    let mut s = raw_upgrade(addr).await;
    let mut empties = frame(0x2, false, &[]);
    for _ in 0..10_000 {
        empties.extend_from_slice(&frame(0x0, false, &[]));
    }
    empties.extend_from_slice(&frame(0x0, true, &[]));
    s.write_all(&empties).await.unwrap();
    drop(empties);
    let pdu = commands(1, 1, oca_device_manager::GET_DEVICE_NAME, &());
    s.write_all(&frame(0x2, true, &pdu)).await.unwrap();
    let mut framer = Framer::default();
    let mut buf = vec![0u8; 4096];
    let answered = tokio::time::timeout(PATIENCE, async {
        loop {
            let n = s.read(&mut buf).await.unwrap();
            assert_ne!(n, 0, "closed after empty fragments");
            // A binary frame of a short answer: header of 2 bytes.
            let mut at = 0;
            while at + 2 <= n {
                let len = (buf[at + 1] & 0x7f) as usize;
                if buf[at] & 0x0f == 0x2 && len < 126 {
                    framer.push(&buf[at + 2..(at + 2 + len).min(n)]);
                }
                at += 2 + len;
            }
            while let Some(pdu) = framer.next_pdu().unwrap() {
                if let Pdu::Responses(r) = decode_pdu(&pdu).unwrap().pdu {
                    return r[0].params::<(String,)>().unwrap().0;
                }
            }
        }
    })
    .await
    .expect("no answer after empty fragments");
    assert_eq!(answered, "Amp 1");
    drop((buf, framer, pdu));
    assert_eq!(sessions_open(&handle).await, 2);
    drop(s);
    only_the_good_one(&handle, "empty fragments").await;
    peak("10,000 empty fragments", baseline, session_bound);
    check(&good, gain).await;

    // 6. Commands with long answers, never read.
    reset_peak();
    let mut s = raw_upgrade(addr).await;
    let flood = frame(
        0x2,
        true,
        &commands(64, root, oca_block::GET_ACTION_OBJECTS_RECURSIVE, &()),
    );
    let mut written = 0usize;
    while s.write_all(&flood).await.is_ok() {
        written += flood.len();
        assert!(
            written < 1 << 30,
            "1 GiB of commands never read and still open"
        );
    }
    println!("never read: {written} B of commands written before the write failed");
    drop(flood);
    drop(s);
    only_the_good_one(&handle, "never read").await;
    peak("a peer that never reads", baseline, session_bound);
    check(&good, gain).await;

    assert!(!run.is_finished(), "the server task ended");
    let left = LIVE.load(Ordering::Relaxed) - baseline;
    println!("{left} B left above the baseline at the end");
    assert!(
        left.abs() <= 64 << 10,
        "live bytes {left} B away from the baseline"
    );
}
