// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg(feature = "device")]

//! The peer filter, on loopback only: a connection from outside the
//! filter is closed with nothing read or written, on TCP and web
//! listeners, counted and reported at a bounded rate; 10,000 refusals
//! leave the process's memory where it was; one inside it is served.
//!
//! "Outside" is 127.0.0.1 against a filter of 127.0.0.2/32 only: a second
//! loopback address stands in for a host on another network. Linux answers
//! on all of 127.0.0.0/8; where 127.0.0.2 cannot be bound (macOS by
//! default), the tests that need it print SKIP and pass (UNVERIFIED there).

use aes70_device::model::{oca_device_manager, OcaStatus};
use aes70_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Pdu};
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_net::device::{DeviceHandle, IpPrefix, PeerFilter, Refused, Server, ServerBuilder};
use std::alloc::{GlobalAlloc, Layout, System};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::timeout;

/// Live heap bytes of the process.
static LIVE: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: every call is passed to the system allocator unchanged; only a
// counter is kept beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const PATIENCE: Duration = Duration::from_secs(30);

const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const SECOND: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));

/// The filter the refusing tests use: 127.0.0.2 only.
fn only_second() -> PeerFilter {
    PeerFilter::Prefixes(vec![IpPrefix::new(SECOND, 32).unwrap()])
}

fn device() -> Device {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    Device::new(info, Limits::default())
}

/// Whether this machine lets a socket be bound to 127.0.0.2.
fn second_loopback_works() -> bool {
    let ok = std::net::TcpListener::bind((SECOND, 0)).is_ok();
    if !ok {
        eprintln!("SKIP: 127.0.0.2 cannot be bound on this machine");
    }
    ok
}

/// Reports received, kept for the test to read.
type Reports = Arc<Mutex<Vec<Refused>>>;

/// Starts `builder` with a report collector; its first listener's address.
async fn start(builder: ServerBuilder) -> (SocketAddr, DeviceHandle, Reports) {
    let reports: Reports = Arc::default();
    let into = Arc::clone(&reports);
    let (server, handle) = builder
        .on_refused(move |r| into.lock().unwrap().push(*r))
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    (addr, handle, reports)
}

/// Connects to `to` from address `from` (port chosen by the system).
async fn connect_from(from: IpAddr, to: SocketAddr) -> TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind(SocketAddr::new(from, 0)).unwrap();
    socket.connect(to).await.unwrap()
}

/// A command PDU calling GetDeviceName with handle 1.
fn get_device_name() -> Vec<u8> {
    let mut buf = Vec::new();
    let c = Command::with_params(
        1,
        aes70_device::model::object_numbers::DEVICE_MANAGER,
        oca_device_manager::GET_DEVICE_NAME,
        &(),
        &mut buf,
    )
    .unwrap();
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages: vec![c],
        },
        &mut pdu,
    )
    .unwrap();
    pdu
}

/// Sends GetDeviceName and reads the answer's status; `None` when the
/// connection ends first.
async fn ask_name(stream: &mut TcpStream) -> Option<OcaStatus> {
    stream.write_all(&get_device_name()).await.ok()?;
    let mut framer = Framer::default();
    let mut buf = [0u8; 1024];
    loop {
        if let Some(pdu) = framer.next_pdu().unwrap() {
            if let Pdu::Responses(r) = decode_pdu(&pdu).unwrap().pdu {
                return Some(r[0].oca_status().unwrap());
            }
            continue;
        }
        let n = timeout(PATIENCE, stream.read(&mut buf))
            .await
            .unwrap()
            .ok()?;
        if n == 0 {
            return None;
        }
        framer.push(&buf[..n]);
    }
}

/// Everything the server sends until it closes: what a refused peer gets.
async fn read_to_close(stream: &mut TcpStream) -> Vec<u8> {
    let mut got = Vec::new();
    let _ = timeout(PATIENCE, stream.read_to_end(&mut got))
        .await
        .expect("the refused connection stayed open");
    got
}

#[tokio::test]
async fn tcp_outside_the_filter_is_closed_unread_inside_is_served() {
    if !second_loopback_works() {
        return;
    }
    let builder = Server::builder(device())
        .tcp((LOCALHOST, 0).into())
        .peer_filter(only_second());
    let (addr, handle, reports) = start(builder).await;
    let mut refused = connect_from(LOCALHOST, addr).await;
    // Sent before the refusal or after: never answered.
    let _ = refused.write_all(&get_device_name()).await;
    assert!(read_to_close(&mut refused).await.is_empty());
    let mut served = connect_from(SECOND, addr).await;
    assert_eq!(ask_name(&mut served).await, Some(OcaStatus::OK));
    assert_eq!(handle.refused_connections(), 1);
    let reports = reports.lock().unwrap().clone();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].peer.ip(), LOCALHOST);
    assert_eq!(reports[0].listener.addr, addr);
    assert_eq!(reports[0].unreported, 0);
    // Nobody refused got a session.
    assert_eq!(handle.with(|d| d.sessions_open()).await, Some(1));
}

#[cfg(feature = "web")]
#[tokio::test]
async fn web_outside_the_filter_is_closed_unanswered() {
    use aes70_net::web::WebOptions;
    if !second_loopback_works() {
        return;
    }
    let builder = Server::builder(device())
        .web((LOCALHOST, 0).into(), WebOptions::default())
        .peer_filter(only_second());
    let (addr, handle, reports) = start(builder).await;
    let mut refused = connect_from(LOCALHOST, addr).await;
    let _ = refused
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await;
    assert!(read_to_close(&mut refused).await.is_empty());
    assert_eq!(handle.refused_connections(), 1);
    assert_eq!(reports.lock().unwrap().len(), 1);
    // From inside: answered (a 404 or a page, whatever the files are).
    let mut served = connect_from(SECOND, addr).await;
    served
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .unwrap();
    let got = read_to_close(&mut served).await;
    assert!(
        got.starts_with(b"HTTP/1.1 "),
        "{:?}",
        String::from_utf8_lossy(&got)
    );
}

/// The default filter (loopback and local subnets) and the loopback one
/// serve this machine; `Any` serves everybody.
#[tokio::test]
async fn loopback_is_served_by_default() {
    for filter in [None, Some(PeerFilter::Loopback), Some(PeerFilter::Any)] {
        let mut builder = Server::builder(device()).tcp((LOCALHOST, 0).into());
        if let Some(f) = filter.clone() {
            builder = builder.peer_filter(f);
        }
        let (addr, handle, reports) = start(builder).await;
        let mut s = TcpStream::connect(addr).await.unwrap();
        assert_eq!(ask_name(&mut s).await, Some(OcaStatus::OK), "{filter:?}");
        assert_eq!(handle.refused_connections(), 0);
        assert!(reports.lock().unwrap().is_empty());
    }
}

/// 10,000 refused connections: every one counted, one report (they come
/// within the report interval), memory back where it was, and a session
/// from inside still served.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ten_thousand_refusals_leave_memory_at_baseline() {
    if !second_loopback_works() {
        return;
    }
    let builder = Server::builder(device())
        .tcp((LOCALHOST, 0).into())
        .peer_filter(only_second());
    let (addr, handle, reports) = start(builder).await;
    async fn refuse(addr: SocketAddr, n: usize) {
        let mut tasks = Vec::new();
        for t in 0..8 {
            tasks.push(tokio::spawn(async move {
                for _ in (t..n).step_by(8) {
                    let mut s = connect_from(LOCALHOST, addr).await;
                    let mut b = [0u8; 16];
                    // The server closes first: end of stream or reset.
                    let n = timeout(PATIENCE, s.read(&mut b))
                        .await
                        .unwrap()
                        .unwrap_or(0);
                    assert_eq!(n, 0);
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
    }
    // Warm up the runtime's and the system's tables, then measure.
    refuse(addr, 1_000).await;
    let baseline = LIVE.load(Ordering::Relaxed);
    refuse(addr, 10_000).await;
    let after = LIVE.load(Ordering::Relaxed);
    assert_eq!(handle.refused_connections(), 11_000);
    let reports = reports.lock().unwrap().clone();
    assert!(
        (1..=2).contains(&reports.len()),
        "{} reports for 11,000 refusals",
        reports.len()
    );
    let grown = after.saturating_sub(baseline);
    eprintln!("live heap after 10,000 refusals: {after} B, baseline {baseline} B");
    assert!(
        grown < 64 * 1024,
        "{grown} B more live after 10,000 refusals"
    );
    let mut served = connect_from(SECOND, addr).await;
    assert_eq!(ask_name(&mut served).await, Some(OcaStatus::OK));
}

/// Set in the environment of this test binary when it runs inside the
/// network namespace that `default_filter_in_a_user_network_namespace`
/// makes.
const NETNS_INNER: &str = "AES70_NET_PEER_FILTER_NETNS";

/// The default filter (`LocalSubnets`) end to end, on real interface
/// prefixes read by `if-addrs`, without root: the test binary runs itself
/// again in an unprivileged user and network namespace (`unshare -rn`)
/// holding a dummy interface with 192.0.2.1/24 and 192.0.2.2/24,
/// 198.51.100.1/24 and 203.0.113.5/32 (documentation ranges; nothing
/// outside the namespace is touched). There, on an IPv4 and a dual-stack
/// listener:
///
/// - 192.0.2.2 to 192.0.2.1 (one subnet) is served;
/// - 198.51.100.1 to 192.0.2.1 (a local subnet, but not the one the
///   connection arrived on) is closed with nothing read or written;
/// - 203.0.113.5 to 192.0.2.1 (in no prefix holding 192.0.2.1) likewise;
/// - loopback is served.
///
/// Linux only. SKIP (and pass) where user namespaces, `unshare`, `ip` or
/// the dummy interface type are not available; the line says which.
#[test]
fn default_filter_in_a_user_network_namespace() {
    if std::env::var_os(NETNS_INNER).is_some() {
        inside_the_namespace();
        println!("NETNS-INNER-PASSED");
        return;
    }
    if !cfg!(target_os = "linux") {
        eprintln!("SKIP: network namespaces are Linux only");
        return;
    }
    let script = "ip link set lo up \
        && ip link add d0 type dummy \
        && ip link set d0 up \
        && ip addr add 192.0.2.1/24 dev d0 \
        && ip addr add 192.0.2.2/24 dev d0 \
        && ip addr add 198.51.100.1/24 dev d0 \
        && ip addr add 203.0.113.5/32 dev d0 \
        && echo NETNS-SETUP-OK \
        && exec \"$0\" --exact default_filter_in_a_user_network_namespace \
           --nocapture --test-threads=1";
    let exe = std::env::current_exe().unwrap();
    let out = match std::process::Command::new("unshare")
        .args(["-rn", "sh", "-c", script])
        .arg(&exe)
        .env(NETNS_INNER, "1")
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            eprintln!("SKIP: unshare could not be run: {e}");
            return;
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stdout.contains("NETNS-SETUP-OK") {
        eprintln!(
            "SKIP: no unprivileged network namespace with a dummy interface here: {}",
            stderr.trim()
        );
        return;
    }
    assert!(
        out.status.success() && stdout.contains("NETNS-INNER-PASSED"),
        "inside the namespace:\n{stdout}\n{stderr}"
    );
}

/// The part of `default_filter_in_a_user_network_namespace` run inside
/// the namespace.
fn inside_the_namespace() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let ip = |s: &str| -> IpAddr { s.parse().unwrap() };
        for listen in [ip("0.0.0.0"), ip("::")] {
            // No peer_filter call: the default, LocalSubnets.
            let builder = Server::builder(device()).tcp(SocketAddr::new(listen, 0));
            let (addr, handle, reports) = start(builder).await;
            let at = |s: &str| SocketAddr::new(ip(s), addr.port());
            let mut same = connect_from(ip("192.0.2.2"), at("192.0.2.1")).await;
            assert_eq!(ask_name(&mut same).await, Some(OcaStatus::OK), "{listen}");
            for from in ["198.51.100.1", "203.0.113.5"] {
                let mut other = connect_from(ip(from), at("192.0.2.1")).await;
                let _ = other.write_all(&get_device_name()).await;
                assert!(
                    read_to_close(&mut other).await.is_empty(),
                    "{listen} {from}"
                );
            }
            let mut lo = connect_from(LOCALHOST, at("127.0.0.1")).await;
            assert_eq!(ask_name(&mut lo).await, Some(OcaStatus::OK), "{listen}");
            assert_eq!(handle.refused_connections(), 2, "{listen}");
            let reports = reports.lock().unwrap().clone();
            assert_eq!(reports.len(), 1, "{listen}");
            assert_eq!(reports[0].peer.ip().to_canonical(), ip("198.51.100.1"));
            assert_eq!(handle.with(|d| d.sessions_open()).await, Some(2));
        }
    });
}
