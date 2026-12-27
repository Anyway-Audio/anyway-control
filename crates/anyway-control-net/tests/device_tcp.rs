// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(feature = "device")]

//! The tokio TCP adapter, driven by raw sockets on 127.0.0.1.

use anyway_control_device::generated::OcaDeviceManager;
use anyway_control_device::model::{
    MethodId, OcaClassID, OcaClassIdentification, OcaEvent, OcaEventID,
    OcaNotificationDeliveryMode, OcaStatus,
};
use anyway_control_device::ocp1::{
    decode_pdu, encode_pdu, Command, Framer, KeepAlive, Params, Pdu,
};
use anyway_control_device::{Authorizer, AuthzRequest, Decision, Device, DeviceInfo, Limits};
use anyway_control_net::device::{DeviceHandle, Server};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{timeout, Instant};

/// Long enough never to pass on a healthy run; with paused time it costs
/// nothing.
const PATIENCE: Duration = Duration::from_secs(30);

fn m(level: u16, index: u16) -> MethodId {
    MethodId { level, index }
}

fn device(limits: Limits) -> Device {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Anyway Audio".into();
    info.serial = "0001".into();
    info.name = "Amp 1".into();
    info.version = "0.1".into();
    Device::new(info, limits)
}

/// Starts a server on an ephemeral port of 127.0.0.1, running in its own
/// task.
async fn start(limits: Limits) -> (SocketAddr, DeviceHandle) {
    let (server, handle) = Server::open_to_everyone(device(limits))
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    (addr, handle)
}

/// The bytes of one command PDU, response required, calling `method` on
/// object `ono` with `params` once for each handle in `handles`.
fn command_pdu<P: Params>(
    handles: std::ops::Range<u32>,
    ono: u32,
    method: MethodId,
    params: &P,
) -> Vec<u8> {
    let mut buf = Vec::new();
    let template = Command::with_params(0, ono, method, params, &mut buf).unwrap();
    let messages = handles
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

/// A controller speaking raw bytes over one TCP connection.
struct Client {
    stream: TcpStream,
    framer: Framer,
    next_handle: u32,
}

impl Client {
    async fn connect(addr: SocketAddr) -> Client {
        Client {
            stream: TcpStream::connect(addr).await.unwrap(),
            framer: Framer::default(),
            next_handle: 1,
        }
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).await.unwrap();
    }

    /// The next whole PDU from the device; `None` once the connection is
    /// closed (end of stream or reset).
    async fn next_pdu(&mut self) -> Option<Vec<u8>> {
        let mut buf = [0u8; 4096];
        loop {
            if let Some(pdu) = self.framer.next_pdu().expect("the device's output frames") {
                return Some(pdu);
            }
            let n = timeout(PATIENCE, self.stream.read(&mut buf))
                .await
                .expect("the device neither answered nor closed")
                .unwrap_or(0);
            if n == 0 {
                return None;
            }
            self.framer.push(&buf[..n]);
        }
    }

    /// Calls `method` on `ono`: `Ok(outputs)` when the status is OK,
    /// `Err(Some(status))` otherwise, `Err(None)` when the connection
    /// closed first.
    async fn call<P: Params, R: Params>(
        &mut self,
        ono: u32,
        method: MethodId,
        params: &P,
    ) -> Result<R, Option<OcaStatus>> {
        let handle = self.next_handle;
        self.next_handle += 1;
        let pdu = command_pdu(handle..handle + 1, ono, method, params);
        if self.stream.write_all(&pdu).await.is_err() {
            return Err(None);
        }
        while let Some(pdu) = self.next_pdu().await {
            let Pdu::Responses(responses) = decode_pdu(&pdu).unwrap().pdu else {
                continue;
            };
            if let Some(r) = responses.iter().find(|r| r.handle == handle) {
                let status = r.oca_status().unwrap();
                if status != OcaStatus::OK {
                    return Err(Some(status));
                }
                return Ok(r.params::<R>().unwrap());
            }
        }
        Err(None)
    }

    /// Whether the device closes the connection, reading and dropping
    /// whatever it sends before that.
    async fn closed(&mut self) -> bool {
        while self.next_pdu().await.is_some() {}
        true
    }
}

fn keep_alive(k: KeepAlive) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(&Pdu::KeepAlive(k), &mut out).unwrap();
    out
}

#[tokio::test]
async fn answers_closes_garbage_and_runs_local_code() {
    let (addr, handle) = start(Limits::default()).await;
    let mut a = Client::connect(addr).await;
    let (id,): (OcaClassIdentification,) = a.call(100, m(1, 1), &()).await.unwrap();
    assert_eq!(id.class_id, OcaClassID(vec![1, 1, 3]));

    let mut b = Client::connect(addr).await;
    b.send(&[0x3B, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF, 1, 2, 3]).await;
    assert!(b.closed().await);
    let (id,): (OcaClassIdentification,) = a.call(100, m(1, 1), &()).await.unwrap();
    assert_eq!(id.class_id, OcaClassID(vec![1, 1, 3]));

    let renamed = handle
        .with(|d| {
            let dm = d.device_manager();
            d.with(dm, |dm, cx| dm.set_device_name(cx, "Renamed".into()))
        })
        .await;
    assert_eq!(renamed, Some(Ok(())));
    let (name,): (String,) = a.call(1, m(3, 4), &()).await.unwrap();
    assert_eq!(name, "Renamed");
}

/// Time is driven by the server: a peer that sent a keep-alive and then
/// says nothing gets the device's keep-alives, then is closed after three
/// intervals.
///
/// Real time, not paused: with paused time tokio moves the clock to the
/// next timer whenever the runtime is idle, which includes the moment the
/// device's keep-alive or its close is still on its way through the
/// kernel, so the client's own time-outs could fire first. The interval is
/// 500 ms so that a loaded machine has half an interval of slack: closing
/// after four intervals, or never, still fails.
#[tokio::test]
async fn silent_peer_after_keepalive_is_closed() {
    const INTERVAL: Duration = Duration::from_millis(500);
    let (addr, _handle) = start(Limits::default()).await;
    let mut c = Client::connect(addr).await;
    let started = Instant::now();
    c.send(&keep_alive(KeepAlive::Millis(500))).await;
    let mut keep_alives = 0;
    // A server that kept sending keep-alives and never closed would loop
    // here for good: fail instead.
    timeout(Duration::from_secs(10), async {
        while let Some(pdu) = c.next_pdu().await {
            assert_eq!(
                decode_pdu(&pdu).unwrap().pdu,
                Pdu::KeepAlive(KeepAlive::Millis(500))
            );
            keep_alives += 1;
        }
    })
    .await
    .expect("the silent peer was not closed within 10 s");
    let waited = started.elapsed();
    assert!(keep_alives >= 2, "{keep_alives} keep-alives");
    assert!(
        waited >= INTERVAL * 3 && waited < INTERVAL * 4,
        "closed after {waited:?}"
    );
}

/// Without a keep-alive from the peer, no time-out applies.
#[tokio::test(start_paused = true)]
async fn quiet_peer_without_keepalive_stays_open() {
    let (addr, _handle) = start(Limits::default()).await;
    let mut c = Client::connect(addr).await;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    // Back to real time for the call: paused time would jump to the
    // client's patience whenever the runtime is idle, even while the answer
    // is still on its way through the kernel.
    tokio::time::resume();
    let (name,): (String,) = c.call(1, m(3, 4), &()).await.unwrap();
    assert_eq!(name, "Amp 1");
}

/// Past `max_sessions` a new connection is closed at once; the listener
/// keeps accepting, and a session freed by a peer that leaves is reused.
#[tokio::test]
async fn session_limit_closes_new_connections() {
    let (addr, _handle) = start({
        let mut limits = Limits::default();
        limits.max_sessions = 1;
        limits
    })
    .await;
    let mut a = Client::connect(addr).await;
    let _: (String,) = a.call(1, m(3, 4), &()).await.unwrap();
    let mut b = Client::connect(addr).await;
    assert!(b.closed().await);
    let _: (String,) = a.call(1, m(3, 4), &()).await.unwrap();
    drop(a);
    // The server sees A leave on its own schedule: retry for a while.
    for _ in 0..100 {
        let mut c = Client::connect(addr).await;
        if let Ok((name,)) = c.call::<(), (String,)>(1, m(3, 4), &()).await {
            assert_eq!(name, "Amp 1");
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no session after the first peer left");
}

/// A peer that sends commands and never reads: the adapter holds no more
/// than the device's own queue allows, so the device's queue fills, the
/// device closes the session and the server closes the socket. An adapter
/// that drained the device into a buffer of its own would never close it.
#[tokio::test]
async fn peer_that_does_not_read_is_closed() {
    let (addr, _handle) = start({
        let mut limits = Limits::default();
        // More than the answers to one 64 KiB read of commands.
        limits.max_queued_bytes = 256 << 10;
        limits
    })
    .await;
    let mut c = Client::connect(addr).await;
    // One batch's answers fit the queue (about 1 KiB), so only answers
    // left unread can fill it.
    let batch = 50u32;
    let mut sent_commands = 0u64;
    let mut next = 1u32;
    // At most 64 MiB of commands, far more than socket buffers hold.
    let mut sent_bytes = 0usize;
    while sent_bytes < 64 << 20 {
        let pdu = command_pdu(next..next + batch, 100, m(1, 1), &());
        if c.stream.write_all(&pdu).await.is_err() {
            break;
        }
        sent_bytes += pdu.len();
        sent_commands += u64::from(batch);
        next += batch;
    }
    let mut answered = 0u64;
    while let Some(pdu) = c.next_pdu().await {
        if let Pdu::Responses(r) = decode_pdu(&pdu).unwrap().pdu {
            answered += r.len() as u64;
        }
    }
    assert!(
        answered < sent_commands,
        "{answered} of {sent_commands} answered: the session was never closed"
    );
}

/// Adds from local code that overflow a subscriber's queue when their
/// member list is announced close the session, and the server closes the
/// socket even though the peer only listens.
///
/// Real time, not paused: with paused time tokio moves the clock to the
/// next timer whenever the runtime is idle, which includes the moment a
/// socket's bytes or end are still on their way through the kernel, so the
/// client's 30 s patience would run out at once.
#[tokio::test]
async fn member_announcement_past_the_queue_closes_the_socket() {
    use anyway_control_device::controls::Mute;
    use anyway_control_device::model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
    };
    let (addr, handle) = start({
        let mut limits = Limits::default();
        limits.max_queued_bytes = 4096;
        limits
    })
    .await;
    let mut c = Client::connect(addr).await;
    let event = OcaEvent {
        emitter_o_no: 100,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = c
        .call(
            anyway_control_device::model::object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .await
        .unwrap();
    handle
        .with(|d| {
            let root = d.root();
            for i in 0..1000 {
                d.add(root, &format!("m{i}"), Mute::new("", false)).unwrap();
            }
        })
        .await
        .unwrap();
    assert!(c.closed().await);
}

/// Adds made through many separate `DeviceHandle::with` calls queued
/// together are announced together: the server runs every job already
/// queued (up to its per-turn bound) before it writes, so 1,000 adds from
/// 1,000 calls give a handful of member notifications, not 1,000.
///
/// Real time, not paused (see above).
#[tokio::test]
async fn adds_from_queued_with_calls_coalesce_per_output() {
    use anyway_control_device::controls::Mute;
    use anyway_control_device::model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
    };
    let (addr, handle) = start(Limits::default()).await;
    let mut c = Client::connect(addr).await;
    let event = OcaEvent {
        emitter_o_no: 100,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = c
        .call(
            anyway_control_device::model::object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .await
        .unwrap();
    let adds: Vec<_> = (0..1000)
        .map(|i| {
            let handle = handle.clone();
            tokio::spawn(async move {
                handle
                    .with(move |d| {
                        let root = d.root();
                        d.add(root, &format!("m{i}"), Mute::new("", false)).unwrap();
                    })
                    .await
                    .unwrap();
            })
        })
        .collect();
    for add in adds {
        add.await.unwrap();
    }
    // A command after the adds: its response comes after every
    // notification they caused.
    let pdu = command_pdu(9000..9001, 100, m(1, 1), &());
    c.send(&pdu).await;
    let mut notifications = 0;
    loop {
        let pdu = c.next_pdu().await.expect("the device answers");
        match decode_pdu(&pdu).unwrap().pdu {
            Pdu::Notifications1(n) => notifications += n.len(),
            Pdu::Notifications2(n) => notifications += n.len(),
            Pdu::Responses(r) if r.iter().any(|r| r.handle == 9000) => break,
            _ => {}
        }
    }
    assert!(notifications >= 1);
    assert!(notifications <= 16, "{notifications} member notifications");
}

/// 3.8 (`AddSubscription2`) on event 1.1 (`PropertyChanged`) of the root
/// block, Normal delivery.
async fn subscribe_to_root(c: &mut Client) {
    let event = OcaEvent {
        emitter_o_no: 100,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = c
        .call(
            4,
            m(3, 8),
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .await
        .unwrap();
}

/// Whether `pdu` is one Exception notification for event 1.1 of the root
/// block.
fn is_root_exception(pdu: &[u8]) -> bool {
    let Pdu::Notifications2(ns) = decode_pdu(pdu).unwrap().pdu else {
        return false;
    };
    ns.len() == 1 && ns[0].exception && ns[0].emitter == 100 && ns[0].data == [1, 1, 0, 0]
}

/// R26 (AES70-3-2024 6.2.4.7), over a real connection: a controller whose
/// session the device ends for a newcomer reads the Exception notification
/// of its subscription, and then the close.
#[tokio::test]
async fn r26_an_evicted_controller_reads_the_exception_then_the_close() {
    let mut limits = Limits::default();
    limits.max_sessions = 1;
    limits.min_idle_evict_ms = 0;
    let (addr, _handle) = start(limits).await;
    let mut a = Client::connect(addr).await;
    subscribe_to_root(&mut a).await;

    // The newcomer takes the only seat.
    let mut b = Client::connect(addr).await;
    let _: (u16,) = b.call(1, m(3, 1), &()).await.unwrap();

    let pdu = a.next_pdu().await.expect("closed with no Exception");
    assert!(is_root_exception(&pdu), "{pdu:02x?}");
    assert!(a.next_pdu().await.is_none(), "not closed after it");
}

/// R26: so does a controller closed for silence past its heartbeat, after
/// the keep-alives it was sent, should it still be reading.
#[tokio::test]
async fn r26_a_silent_controller_reads_the_exception_then_the_close() {
    let (addr, _handle) = start(Limits::default()).await;
    let mut c = Client::connect(addr).await;
    subscribe_to_root(&mut c).await;
    c.send(&keep_alive(KeepAlive::Millis(200))).await;
    let mut last = None;
    timeout(Duration::from_secs(10), async {
        while let Some(pdu) = c.next_pdu().await {
            last = Some(pdu);
        }
    })
    .await
    .expect("the silent peer was not closed within 10 s");
    let last = last.expect("closed with nothing sent");
    assert!(is_root_exception(&last), "{last:02x?}");
}

/// R26: a controller sent the Exception notification and not reading it
/// does not keep the device waiting: nothing but its own connection is
/// held up, and the next controller is served.
#[tokio::test]
async fn r26_last_words_nobody_reads_hold_nobody_up() {
    let mut limits = Limits::default();
    limits.max_sessions = 1;
    limits.min_idle_evict_ms = 0;
    let (addr, _handle) = start(limits).await;
    let mut held = Vec::new();
    for _ in 0..20 {
        let mut c = Client::connect(addr).await;
        subscribe_to_root(&mut c).await;
        // Never read again.
        held.push(c);
    }
    let mut last = Client::connect(addr).await;
    let (version,): (u16,) = last.call(1, m(3, 1), &()).await.unwrap();
    assert_eq!(version, anyway_control_device::model::OCA_VERSION);
}

/// The review of #82: what the closing streams hold is a limit a small
/// device can lower. With no last bytes allowed
/// (`ServerBuilder::closing_limits`), an evicted controller is closed at
/// once, without the Exception notification; the default gives it (the
/// tests above).
#[tokio::test]
async fn r26_a_small_device_may_keep_no_last_bytes() {
    let mut limits = Limits::default();
    limits.max_sessions = 1;
    limits.min_idle_evict_ms = 0;
    let (server, _handle) = Server::open_to_everyone(device(limits))
        .tcp("127.0.0.1:0".parse().unwrap())
        .closing_limits(2, 0)
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    let mut a = Client::connect(addr).await;
    subscribe_to_root(&mut a).await;
    let mut b = Client::connect(addr).await;
    let _: (u16,) = b.call(1, m(3, 1), &()).await.unwrap();
    assert!(a.next_pdu().await.is_none(), "last bytes were sent");
}

/// An authorizer that takes its time on one method: a turn of the server
/// that takes long (a flood answered, a busy machine), without the flood.
struct Slow {
    inner: Box<dyn Authorizer>,
    method: MethodId,
    took: Duration,
}

impl Authorizer for Slow {
    fn decide(&self, req: &AuthzRequest<'_>) -> Decision {
        if req.method == self.method {
            std::thread::sleep(self.took);
        }
        self.inner.decide(req)
    }
}

/// The silence of a session is judged by the time its bytes were read, not
/// by a clock that moved on while the turn went on. A controller G whose
/// keep-alive was read in a turn must not be closed for silence because
/// another connection's command, read later in the same turn, took the
/// server 3.5 s to answer: the clock of the turn's end is not the time G was
/// read. (A flood of commands does the same on a busy server.) The turn is
/// made to hold both: the thread is held for a while with both G's keep-alive
/// and the slow command waiting, and the server's own timer due.
#[tokio::test]
async fn a_long_turn_does_not_close_the_controller_it_has_just_read() {
    let (server, _handle) = {
        let mut d = device(Limits::default());
        d.wrap_authorizer(|inner| {
            Box::new(Slow {
                inner,
                method: m(3, 4),
                took: Duration::from_millis(3500),
            })
        });
        Server::open_to_everyone(d)
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap()
    };
    let addr = server.local_addr();
    tokio::spawn(server.run());

    // G first, so that it comes first in the server's turn. It keeps the
    // heartbeat it promised from a thread of its own (a keep-alive every
    // 250 ms), as a real controller does while it waits.
    let g_std = std::net::TcpStream::connect(addr).unwrap();
    g_std.set_nonblocking(true).unwrap();
    let beat_socket = g_std.try_clone().unwrap();
    let mut g = Client {
        stream: TcpStream::from_std(g_std).unwrap(),
        framer: Framer::default(),
        next_handle: 1,
    };
    g.send(&keep_alive(KeepAlive::Seconds(1))).await;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let beat = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut socket = beat_socket;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                let _ = std::io::Write::write_all(&mut socket, &keep_alive(KeepAlive::Seconds(1)));
            }
        })
    };
    let mut slow = Client::connect(addr).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Both write, and the thread is held past the server's keep-alive
    // timer (1 s): when it runs again, G's keep-alive, the slow command and
    // the elapsed timer are all ready in one turn.
    let command = command_pdu(1..2, 1, m(3, 4), &());
    assert_eq!(slow.stream.try_write(&command).unwrap(), command.len());
    std::thread::sleep(Duration::from_millis(1300));

    // The slow command is answered, 3.5 s into the turn.
    let started = Instant::now();
    let pdu = slow.next_pdu().await.expect("the slow command is answered");
    assert!(matches!(decode_pdu(&pdu).unwrap().pdu, Pdu::Responses(_)));
    assert!(started.elapsed() >= Duration::from_millis(2000));
    // G was read in that turn, in time: still its session.
    let (id,): (OcaClassIdentification,) = g.call(100, m(1, 1), &()).await.unwrap();
    assert_eq!(id.class_id, OcaClassID(vec![1, 1, 3]));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    beat.join().unwrap();
}

/// The other half: a session that is really silent is still closed after a
/// long turn, one turn later at most. Its keep-alive was the last it sent,
/// the same 3.5 s turn goes by, and the device closes it on the turn that
/// follows (the one that reads first, then judges), not never.
#[tokio::test]
async fn a_really_silent_controller_is_closed_one_turn_after_a_long_one() {
    let (server, _handle) = {
        let mut d = device(Limits::default());
        d.wrap_authorizer(|inner| {
            Box::new(Slow {
                inner,
                method: m(3, 4),
                took: Duration::from_millis(3500),
            })
        });
        Server::open_to_everyone(d)
            .tcp("127.0.0.1:0".parse().unwrap())
            .start()
            .await
            .unwrap()
    };
    let addr = server.local_addr();
    tokio::spawn(server.run());

    let mut silent = Client::connect(addr).await;
    silent.send(&keep_alive(KeepAlive::Seconds(1))).await;
    let mut slow = Client::connect(addr).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let command = command_pdu(1..2, 1, m(3, 4), &());
    slow.send(&command).await;

    // The slow command is answered after its 3.5 s turn.
    let pdu = slow.next_pdu().await.expect("the slow command is answered");
    assert!(matches!(decode_pdu(&pdu).unwrap().pdu, Pdu::Responses(_)));

    // Silent for over three intervals by then: closed within the next turns
    // (its time is up at 3 s; a turn or two later at most, well inside 3 s).
    let started = Instant::now();
    timeout(Duration::from_secs(3), silent.closed())
        .await
        .expect("the silent controller was not closed one turn after the long one");
    assert!(started.elapsed() < Duration::from_secs(3));
}

/// Long turns again and again (a command that takes `took` ms every 4 s, on
/// a connection that comes before G in the server's list or after it), a
/// controller G that keeps its 1 s heartbeat from a thread of its own, and
/// one that promised a keep-alive and never sent another. Silence is judged
/// by a read of the session's own connection that found nothing: G is kept
/// whichever side of the slow connection it is on, and the silent one is
/// closed within a read or two of its deadline, though no turn is short.
/// Returns whether G was kept and when the silent one went.
fn long_turns_all_the_time(workers: usize, g_first: bool, took: u64) -> (bool, Option<Duration>) {
    use std::io::{Read, Write};
    let rt = if workers == 0 {
        tokio::runtime::Builder::new_current_thread()
    } else {
        let mut b = tokio::runtime::Builder::new_multi_thread();
        b.worker_threads(workers);
        b
    }
    .enable_all()
    .build()
    .unwrap();
    let out = rt.block_on(async move {
        let (tell, told) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let mut d = device(Limits::default());
            d.wrap_authorizer(move |inner| {
                Box::new(Slow {
                    inner,
                    method: m(3, 4),
                    took: Duration::from_millis(took),
                })
            });
            let (server, handle) = Server::open_to_everyone(d)
                .tcp("127.0.0.1:0".parse().unwrap())
                .start()
                .await
                .unwrap();
            let _ = tell.send((server.local_addr(), handle));
            let _ = server.run().await;
        });
        let (addr, _handle) = told.await.ok().unwrap();
        tokio::task::spawn_blocking(move || {
            let connect = || {
                let s = std::net::TcpStream::connect(addr).unwrap();
                s.set_nodelay(true).unwrap();
                s
            };
            let (g, slow);
            if g_first {
                g = connect();
                std::thread::sleep(Duration::from_millis(50));
                slow = connect();
            } else {
                slow = connect();
                std::thread::sleep(Duration::from_millis(50));
                g = connect();
            }
            let mut mute = connect();
            mute.write_all(&keep_alive(KeepAlive::Seconds(1))).unwrap();
            let begun = std::time::Instant::now();
            let went = std::thread::spawn(move || {
                let mut b = [0; 512];
                while let Ok(1..) = mute.read(&mut b) {}
                begun.elapsed()
            });
            let mut g_reads = g.try_clone().unwrap();
            let gone = std::thread::spawn(move || {
                let mut b = [0; 512];
                while let Ok(1..) = g_reads.read(&mut b) {}
                begun.elapsed()
            });
            let mut slow_reads = slow.try_clone().unwrap();
            std::thread::spawn(move || {
                let mut b = [0; 512];
                while let Ok(1..) = slow_reads.read(&mut b) {}
            });
            let (mut g, mut slow) = (g, slow);
            while begun.elapsed() < Duration::from_secs(14) {
                if g.write_all(&keep_alive(KeepAlive::Seconds(1))).is_err() {
                    break;
                }
                let t = begun.elapsed().as_millis() / 250;
                if t.is_multiple_of(16) {
                    let _ = slow.write_all(&command_pdu(1..2, 1, m(3, 4), &()));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            let kept = !gone.is_finished();
            (kept, went.is_finished().then(|| went.join().unwrap()))
        })
        .await
        .unwrap()
    });
    rt.shutdown_timeout(Duration::from_millis(100));
    out
}

#[test]
fn long_turns_all_the_time_keep_the_heard_and_close_the_silent() {
    std::thread::scope(|s| {
        let runs: Vec<_> = [0, 2]
            .into_iter()
            .flat_map(|workers| [true, false].map(|g_first| (workers, g_first)))
            .flat_map(|c| [c, c])
            .map(|(workers, g_first)| {
                (
                    workers,
                    g_first,
                    s.spawn(move || long_turns_all_the_time(workers, g_first, 3500)),
                )
            })
            .collect();
        for (workers, g_first, run) in runs {
            let (kept, went) = run.join().unwrap();
            assert!(kept, "G closed (workers {workers}, G first {g_first})");
            // Due at 3 s; read again within two long turns after that.
            let went = went.unwrap_or_else(|| {
                panic!("the silent one was not closed (workers {workers}, G first {g_first})")
            });
            assert!(
                went < Duration::from_secs(3 + 2 * 4),
                "the silent one went after {went:?} (workers {workers}, G first {g_first})"
            );
        }
    });
}

/// B-2026-12-23-i: with one thread, a controller G that kept its time could be
/// closed after a very slow command of another connection (6 of 60 runs of 6
/// such turns each, before the mend, on a machine with the load of 60 runs at
/// once; none after). G beats every 0.9 s of the 1 s it promised from a
/// thread of its own. The server's thread is held 300 ms by another task, and
/// in that time the slow command (3.5 s) is sent: the turn that reads it holds
/// the thread, and G's beats of those 3.5 s are in the system when G's
/// connection is read after it, but the runtime has not looked at the sockets
/// since: that read found nothing, and was taken for silence past G's
/// deadline. Statistical: it fails in nearly every run with the fault in
/// (0.9^60 not to), and never without.
#[test]
fn a_controller_that_kept_its_time_is_not_closed_after_a_very_slow_command() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let (lost, turns) = (AtomicU32::new(0), AtomicU32::new(0));
    std::thread::scope(|s| {
        for copy in 0..60u64 {
            let (lost, turns) = (&lost, &turns);
            s.spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let mut d = device(Limits::default());
                    d.wrap_authorizer(|inner| {
                        Box::new(Slow {
                            inner,
                            method: m(3, 4),
                            took: Duration::from_millis(3500),
                        })
                    });
                    let (server, _handle) = Server::open_to_everyone(d)
                        .tcp("127.0.0.1:0".parse().unwrap())
                        .start()
                        .await
                        .unwrap();
                    let addr = server.local_addr();
                    tokio::spawn(server.run());
                    let (ask, asked) = std::sync::mpsc::channel::<()>();
                    let peers = std::thread::spawn(move || {
                        use std::io::{Read, Write};
                        let mut slow = std::net::TcpStream::connect(addr).unwrap();
                        std::thread::sleep(Duration::from_millis(50));
                        let g = std::net::TcpStream::connect(addr).unwrap();
                        let drain = |mut s: std::net::TcpStream| {
                            std::thread::spawn(move || {
                                let mut b = [0; 512];
                                while let Ok(1..) = s.read(&mut b) {}
                            })
                        };
                        drain(slow.try_clone().unwrap());
                        let gone = drain(g.try_clone().unwrap());
                        std::thread::spawn(move || {
                            while asked.recv().is_ok() {
                                let _ = slow.write_all(&command_pdu(1..2, 1, m(3, 4), &()));
                            }
                        });
                        let begun = std::time::Instant::now();
                        let mut g = g;
                        while begun.elapsed() < Duration::from_secs(12) {
                            if g.write_all(&keep_alive(KeepAlive::Seconds(1))).is_err() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(900));
                        }
                        gone.is_finished()
                    });
                    for n in 0..6u64 {
                        tokio::time::sleep(Duration::from_millis(
                            400 + (copy * 131 + n * 77) % 900,
                        ))
                        .await;
                        let _ = ask.send(());
                        std::thread::sleep(Duration::from_millis(300));
                        turns.fetch_add(1, Ordering::Relaxed);
                    }
                    while !peers.is_finished() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    if peers.join().unwrap() {
                        lost.fetch_add(1, Ordering::Relaxed);
                    }
                });
                rt.shutdown_timeout(Duration::from_millis(100));
            });
        }
    });
    let (lost, turns) = (lost.into_inner(), turns.into_inner());
    assert_eq!(
        lost, 0,
        "G, which kept its time, was closed in {lost} of 60 runs ({turns} turns)"
    );
}

/// A review's: beside one that floods the server with keep-alives, one that
/// promised as much and says nothing, and one that sent half a PDU, are
/// closed for their silence in time; the flood itself is not, and goes when
/// it stops.
#[test]
fn a_flood_hides_no_silence_and_half_a_pdu_is_no_sign_of_life() {
    use std::io::{Read, Write};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (mute, half, stopped, flood) = rt.block_on(async {
        let (addr, _handle) = start(Limits::default()).await;
        tokio::task::spawn_blocking(move || {
            let begun = std::time::Instant::now();
            let connect = || {
                let mut s = std::net::TcpStream::connect(addr).unwrap();
                s.write_all(&keep_alive(KeepAlive::Seconds(1))).unwrap();
                s
            };
            let end_of = |mut s: std::net::TcpStream| {
                std::thread::spawn(move || {
                    let mut b = [0; 65_536];
                    while let Ok(1..) = s.read(&mut b) {}
                    begun.elapsed()
                })
            };
            let mut flood = connect();
            let flood_ends = end_of(flood.try_clone().unwrap());
            let mute_ends = end_of(connect());
            let mut half = connect();
            half.write_all(&keep_alive(KeepAlive::Seconds(1))[..3])
                .unwrap();
            let half_ends = end_of(half);
            let burst = keep_alive(KeepAlive::Seconds(1)).repeat(2_000);
            while begun.elapsed() < Duration::from_secs(8) {
                flood.write_all(&burst).expect("the flood was cut off");
            }
            let stopped = begun.elapsed();
            assert!(!flood_ends.is_finished());
            std::thread::sleep(Duration::from_secs(6));
            let at =
                |t: std::thread::JoinHandle<Duration>| t.is_finished().then(|| t.join().unwrap());
            (at(mute_ends), at(half_ends), stopped, at(flood_ends))
        })
        .await
        .unwrap()
    });
    rt.shutdown_timeout(Duration::from_millis(100));
    // Due 3 s after their last word.
    let in_time = Duration::from_millis(2_900)..Duration::from_secs(7);
    for (who, went) in [("the mute one", mute), ("half a PDU", half)] {
        let went = went.unwrap_or_else(|| panic!("{who} was not closed"));
        assert!(in_time.contains(&went), "{who} went after {went:?}");
    }
    let went = flood.expect("the flood that stopped was not closed");
    assert!(went > stopped, "{went:?}, stopped {stopped:?}");
}
