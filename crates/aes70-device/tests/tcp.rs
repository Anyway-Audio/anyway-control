// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The tokio TCP adapter, driven by raw sockets on 127.0.0.1.

use aes70_device::generated::OcaDeviceManager;
use aes70_device::tcp::{serve_tcp, DeviceHandle};
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_model::{MethodId, OcaClassID, OcaClassIdentification, OcaStatus};
use aes70_ocp1::{decode_pdu, encode_pdu, Command, Framer, KeepAlive, Params, Pdu};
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
    let info = DeviceInfo {
        model: "Virtual Amp".into(),
        manufacturer: "Primo Mobile".into(),
        serial: "0001".into(),
        name: "Amp 1".into(),
        version: "0.1".into(),
    };
    Device::new(info, limits)
}

/// Starts a server on an ephemeral port of 127.0.0.1, running in its own
/// task.
async fn start(limits: Limits) -> (SocketAddr, DeviceHandle) {
    let (server, handle) = serve_tcp(device(limits), "127.0.0.1:0").await.unwrap();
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
/// intervals. It runs in a runtime of its own with paused time, watched
/// in real time: a timer regression that never closes the peer, or that
/// keeps the server busy so that paused time never moves, fails the test
/// after 60 s instead of hanging it.
#[test]
fn silent_peer_after_keepalive_is_closed() {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        // Sends the outcome, a panic included, so the watcher sees it.
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rt.block_on(silent_peer())));
        let _ = done.send(outcome);
    });
    match finished.recv_timeout(Duration::from_secs(60)) {
        Ok(Ok(())) => {}
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(_) => panic!("the silent peer was not closed within 60 s of real time"),
    }
}

async fn silent_peer() {
    let (addr, _handle) = start(Limits::default()).await;
    let mut c = Client::connect(addr).await;
    let started = Instant::now();
    c.send(&keep_alive(KeepAlive::Seconds(1))).await;
    let mut keep_alives = 0;
    // A server that kept sending keep-alives and never closed would loop
    // here for good: fail instead.
    timeout(Duration::from_secs(10), async {
        while let Some(pdu) = c.next_pdu().await {
            assert_eq!(
                decode_pdu(&pdu).unwrap().pdu,
                Pdu::KeepAlive(KeepAlive::Seconds(1))
            );
            keep_alives += 1;
        }
    })
    .await
    .expect("the silent peer was not closed within 10 s");
    let waited = started.elapsed();
    assert!(keep_alives >= 2, "{keep_alives} keep-alives");
    assert!(
        waited >= Duration::from_secs(3) && waited < Duration::from_secs(4),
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
    let (addr, _handle) = start(Limits {
        max_sessions: 1,
        ..Limits::default()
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
    let (addr, _handle) = start(Limits {
        // More than the answers to one 64 KiB read of commands.
        max_queued_bytes: 256 << 10,
        ..Limits::default()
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
    use aes70_device::controls::Mute;
    use aes70_model::{
        oca_subscription_manager as sm, OcaEvent, OcaEventID, OcaNotificationDeliveryMode,
    };
    let (addr, handle) = start(Limits {
        max_queued_bytes: 4096,
        ..Limits::default()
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
            aes70_model::object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .await
        .unwrap();
    handle
        .with(|d| {
            let root = d.root();
            for _ in 0..1000 {
                d.add(root, "m", Mute::new("", false)).unwrap();
            }
        })
        .await
        .unwrap();
    assert!(c.closed().await);
}
