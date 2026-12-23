// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(feature = "controller", feature = "device"))]

//! The live mirror over TCP, against an `anyway-control-device` served by its own tokio
//! adapter on 127.0.0.1: a handle read from plain threads, its waker,
//! writes, reconnects with doubling delays, and the task's end.

use anyway_control_client::generated::OcaGainProxy;
use anyway_control_client::mirror::{Change, Mirror, MirrorState, ValueState};
use anyway_control_client::model::oca_gain::PROP_GAIN;
use anyway_control_client::model::oca_root::PROP_ROLE;
use anyway_control_client::model::OcaStatus;
use anyway_control_client::ocp1::Value;
use anyway_control_client::{Error, Limits};
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo, Handle, SessionId};
use anyway_control_net::controller::{mirror_tcp, Client, MirrorHandle, MirrorOptions};
use anyway_control_net::device::{DeviceHandle, Server};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;
use tokio::time::{timeout, Instant};

/// Long enough never to pass on a healthy run; with paused time it costs
/// nothing.
const PATIENCE: Duration = Duration::from_secs(120);

/// Sessions the device is asked about: more than any test opens.
const SESSIONS: u32 = 64;

async fn soon<T>(what: &str, fut: impl Future<Output = T>) -> T {
    timeout(PATIENCE, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: no outcome in time"))
}

/// A device whose root block holds one gain "Gain", -80 to +12 dB, at
/// `db`, served on `addr` of 127.0.0.1 by a task of its own (aborting it
/// stops the server and closes its connections).
async fn serve(addr: &str, db: f32) -> (SocketAddr, DeviceHandle, Handle<Gain>, JoinHandle<()>) {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, db))
        .unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .tcp(addr.parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    let task = tokio::spawn(async move {
        let _ = server.run().await;
    });
    (addr, handle, gain, task)
}

/// The value the mirror holds for the gain.
fn gain_state(m: &Mirror, ono: u32) -> Option<ValueState> {
    Some(m.object(ono)?.property(PROP_GAIN)?.state.clone())
}

/// Waits until `f` holds of the mirror, taking the changes after each
/// batch; returns them.
async fn until(handle: &MirrorHandle, what: &str, f: impl Fn(&Mirror) -> bool) -> Vec<Change> {
    soon(what, until_unbounded(handle, f)).await
}

/// As [`until`], with no timeout: for paused time, where a tokio timeout
/// is the timer the clock jumps to whenever the runtime waits on a socket.
async fn until_unbounded(handle: &MirrorHandle, f: impl Fn(&Mirror) -> bool) -> Vec<Change> {
    let mut seen = Vec::new();
    loop {
        seen.extend(handle.take_changes());
        if handle.read(&f) {
            return seen;
        }
        handle.changed().await;
    }
}

/// Bounds a test with paused time by real time instead: unless dropped
/// within a minute, it aborts the test process, naming `what`.
struct Watchdog(Arc<AtomicBool>);

fn watchdog(what: &'static str) -> Watchdog {
    let done = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&done);
    std::thread::spawn(move || {
        for _ in 0..600 {
            std::thread::sleep(Duration::from_millis(100));
            if seen.load(Ordering::Relaxed) {
                return;
            }
        }
        eprintln!("{what}: no outcome within a minute");
        std::process::abort();
    });
    Watchdog(done)
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Limits with no keep-alives and command timeouts out of reach, so that
/// paused time never closes a connection for silence.
fn untimed() -> Limits {
    let mut limits = Limits::default();
    limits.keep_alive_ms = 0;
    limits.command_timeout_ms = u64::MAX;
    limits
}

/// Starts a mirror of `addr` watching `ono`, and waits until it is live.
async fn live(addr: SocketAddr, ono: u32, options: MirrorOptions) -> MirrorHandle {
    let handle = mirror_tcp(addr.to_string(), options);
    handle.watch(ono);
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    handle
}

async fn set_on_device(handle: &DeviceHandle, gain: Handle<Gain>, value: f32) {
    let set = handle
        .with(move |d| d.with(gain, |g, cx| g.set(cx, value)))
        .await;
    assert_eq!(set, Some(Ok(())));
}

async fn open_sessions(handle: &DeviceHandle) -> usize {
    handle
        .with(|d| (0..SESSIONS).filter(|&s| d.is_open(SessionId(s))).count())
        .await
        .unwrap()
}

/// A token the waker holds: its count drops back to 1 once the task, and
/// with it the waker, is gone.
fn token_in_waker(handle: &MirrorHandle) -> Arc<()> {
    let token = Arc::new(());
    let held = Arc::clone(&token);
    handle.set_waker(move || {
        let _ = &held;
    });
    token
}

/// Waits, a while at most, until only the test holds `token`.
async fn released(token: &Arc<()>) -> bool {
    for _ in 0..500 {
        if Arc::strong_count(token) == 1 {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn handle_reads_without_async() {
    let (addr, _dev, gain, _server) = serve("127.0.0.1:0", 0.0).await;
    let ono = gain.ono();
    let handle = mirror_tcp(addr.to_string(), MirrorOptions::default());
    handle.watch(ono);
    // changed() resolves with changes pending, again and again until taken.
    soon("changed", handle.changed()).await;
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    let reader = handle.clone();
    let (state, value, path) = std::thread::spawn(move || {
        reader.read(|m| (m.state(), gain_state(m, ono), m.find("Gain")))
    })
    .join()
    .unwrap();
    assert_eq!(state, MirrorState::Live);
    assert_eq!(value, Some(ValueState::Current(Value::F32(0.0))));
    assert_eq!(path, Ok(ono));
    // Changes can be taken from a plain thread too; once taken, none wait.
    let taker = handle.clone();
    std::thread::spawn(move || taker.take_changes())
        .join()
        .unwrap();
    assert!(handle.take_changes().is_empty());
}

#[tokio::test]
async fn waker_fires_on_change() {
    let (addr, dev, gain, _server) = serve("127.0.0.1:0", 0.0).await;
    let ono = gain.ono();
    let handle = mirror_tcp(addr.to_string(), MirrorOptions::default());
    let (tx, mut woken) = tokio::sync::mpsc::unbounded_channel();
    handle.set_waker(move || {
        let _ = tx.send(());
    });
    handle.watch(ono);
    // The waker alone tells of the sync's changes.
    soon("live", async {
        loop {
            woken.recv().await.unwrap();
            handle.take_changes();
            if handle.read(|m| m.state() == MirrorState::Live) {
                return;
            }
        }
    })
    .await;
    // Nothing changes while the device is idle (keep-alives go on): no wake.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while woken.try_recv().is_ok() {}
    handle.take_changes();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(woken.try_recv().is_err(), "woken with nothing changed");
    set_on_device(&dev, gain, -4.0).await;
    soon("wake", woken.recv()).await.unwrap();
    assert_eq!(
        handle.take_changes(),
        vec![Change::Property { ono, id: PROP_GAIN }]
    );
    assert_eq!(
        handle.read(|m| gain_state(m, ono)),
        Some(ValueState::Current(Value::F32(-4.0)))
    );
}

#[tokio::test]
async fn set_from_handle_reaches_device() {
    let (addr, dev, gain, _server) = serve("127.0.0.1:0", 0.0).await;
    let ono = gain.ono();
    let handle = mirror_tcp(addr.to_string(), MirrorOptions::default());
    // Not live yet: refused at once.
    assert_eq!(
        handle.set(ono, PROP_GAIN, Value::F32(-1.0)),
        Err(Error::NotLive)
    );
    handle.watch(ono);
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    assert_eq!(handle.set(ono, PROP_GAIN, Value::F32(-6.0)), Ok(()));
    until(&handle, "-6 in the copy", |m| {
        gain_state(m, ono) == Some(ValueState::Current(Value::F32(-6.0)))
    })
    .await;
    let on_device = dev.with(move |d| d.with(gain, |g, _| g.get())).await;
    assert_eq!(on_device, Some(-6.0));
    // What the copy can tell is refused at once, nothing sent.
    assert_eq!(
        handle.set(9999, PROP_GAIN, Value::F32(-1.0)),
        Err(Error::UnknownObject)
    );
    assert_eq!(
        handle.set(ono, PROP_ROLE, Value::String("x".into())),
        Err(Error::NoSetter)
    );
    assert!(matches!(
        handle.set(ono, PROP_GAIN, Value::String("loud".into())),
        Err(Error::Encode(_))
    ));
    // What only the device can tell comes back as a change.
    assert_eq!(handle.set(ono, PROP_GAIN, Value::F32(99.0)), Ok(()));
    let failed = Change::WriteFailed {
        ono,
        id: PROP_GAIN,
        error: Error::Status(OcaStatus::ParameterOutOfRange),
    };
    soon("the refusal", async {
        while !handle.take_changes().contains(&failed) {
            handle.changed().await;
        }
    })
    .await;
    assert_eq!(
        dev.with(move |d| d.with(gain, |g, _| g.get())).await,
        Some(-6.0)
    );
}

/// The mirrored connection is shared: typed calls and subscriptions made
/// through `client()` work beside the mirror, on the one session.
#[tokio::test]
async fn client_shares_the_mirrored_connection() {
    use anyway_control_client::generated::events::oca_gain;
    let (addr, dev, gain, _server) = serve("127.0.0.1:0", 0.0).await;
    let ono = gain.ono();
    let handle = live(addr, ono, MirrorOptions::default()).await;
    let client: Client = handle.client().expect("connected");
    let proxy: OcaGainProxy<Client> = client.object(ono);
    assert_eq!(proxy.get_gain().await.unwrap(), (0.0, -80.0, 12.0));
    let mut sub = client
        .watch_property(ono, oca_gain::gain_changed)
        .await
        .unwrap();
    proxy.set_gain(-2.0).await.unwrap();
    assert_eq!(soon("sub", sub.next()).await, Some(Ok(-2.0)));
    until(&handle, "-2 in the copy", |m| {
        gain_state(m, ono) == Some(ValueState::Current(Value::F32(-2.0)))
    })
    .await;
    assert_eq!(open_sessions(&dev).await, 1);
}

/// With `read_labels` off in the mirror's limits, no label is read over
/// TCP: a command sent after `Live` is answered and every label is still
/// `None`.
#[tokio::test]
async fn labels_off_reads_no_label() {
    let (addr, _dev, gain, _server) = serve("127.0.0.1:0", -4.0).await;
    let mut options = MirrorOptions::default();
    options.mirror.read_labels = false;
    let handle = mirror_tcp(addr.to_string(), options);
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    let proxy: OcaGainProxy<Client> = handle.client().expect("connected").object(gain.ono());
    assert_eq!(soon("get", proxy.get_gain()).await.unwrap().0, -4.0);
    assert!(handle.read(|m| m.objects().all(|e| e.label.is_none())));
    assert!(handle.read(|m| m.object(gain.ono()).is_some()));
}

#[tokio::test(start_paused = true)]
async fn reconnects_and_resyncs() {
    let _watchdog = watchdog("reconnects_and_resyncs");
    let (addr, _dev, gain, server) = serve("127.0.0.1:0", 0.0).await;
    let ono = gain.ono();
    let mut options = MirrorOptions::default();
    options.limits = untimed();
    let handle = mirror_tcp(addr.to_string(), options);
    handle.watch(ono);
    until_unbounded(&handle, |m| m.state() == MirrorState::Live).await;
    assert_eq!(
        handle.read(|m| gain_state(m, ono)),
        Some(ValueState::Current(Value::F32(0.0)))
    );
    let old = handle.client().expect("connected");

    // The device goes away.
    server.abort();
    let _ = server.await;
    let changes = until_unbounded(&handle, |m| m.state() == MirrorState::Lost).await;
    assert!(
        changes.contains(&Change::State(MirrorState::Lost)),
        "{changes:?}"
    );
    assert_eq!(
        handle.read(|m| gain_state(m, ono)),
        Some(ValueState::Stale(Value::F32(0.0)))
    );
    assert!(handle.client().is_none());
    let proxy: OcaGainProxy<Client> = old.object(ono);
    assert!(matches!(proxy.get_gain().await, Err(Error::Closed(_))));
    // A wish made while lost reaches the next connection.
    handle.watch(1);

    // Another device on the same port, its gain at -3.
    let (_, _dev2, _gain2, _server2) = serve(&addr.to_string(), -3.0).await;
    let changes = until_unbounded(&handle, |m| {
        m.state() == MirrorState::Live
            && gain_state(m, ono) == Some(ValueState::Current(Value::F32(-3.0)))
    })
    .await;
    assert!(
        changes.contains(&Change::Property { ono, id: PROP_GAIN }),
        "{changes:?}"
    );
    assert_eq!(
        changes.last(),
        Some(&Change::State(MirrorState::Live)),
        "{changes:?}"
    );
    let manager = handle.read(|m| m.object(1).map(|e| (e.watched, e.followed)));
    assert_eq!(manager, Some((true, true)));
    let client = handle.client().expect("connected again");
    let proxy: OcaGainProxy<Client> = client.object(ono);
    assert_eq!(proxy.get_gain().await.unwrap().0, -3.0);
}

/// A port that accepts and closes at once, on `addr` (port 0: any): never
/// Live. Each accept's time is sent.
async fn closer(addr: &str) -> (SocketAddr, UnboundedReceiver<Instant>, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, accepted) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let _ = tx.send(Instant::now());
            drop(stream);
        }
    });
    (addr, accepted, task)
}

/// When the next `State(Lost)` is seen. The task tells of it before it
/// begins its wait, so no time passes between.
async fn next_loss(handle: &MirrorHandle) -> Instant {
    loop {
        if handle
            .take_changes()
            .contains(&Change::State(MirrorState::Lost))
        {
            return Instant::now();
        }
        handle.changed().await;
    }
}

/// Keeps a timer 1 ms ahead: with paused time the clock jumps to the next
/// timer whenever the runtime waits on a socket, and the attempt's connect
/// timeout is one; with this the jumps are 1 ms.
fn ticker() -> JoinHandle<()> {
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
}

/// The delays are measured from each loss to the next accept. Each wait
/// is its delay less up to a quarter of it (the jitter), so the bound is
/// three quarters of the delay. Only lower bounds are exact: the connect comes between, and under paused
/// time the clock runs on while the connect is in the kernel (by 1 ms
/// steps with [`ticker`], but any number of them), so an upper bound would
/// race. The exact schedule, and its reset once a connection stayed `Live` for 10 s, are checked on the
/// task's own timer in `tcp_mirror::task`'s tests.
#[tokio::test(start_paused = true)]
async fn retry_delay_doubles_to_the_cap() {
    let _watchdog = watchdog("retry_delay_doubles_to_the_cap");
    let _ticker = ticker();
    let (addr, mut accepted, _closer) = closer("127.0.0.1:0").await;
    let mut options = MirrorOptions::default();
    options.limits = untimed();
    options.first_retry_ms = 100;
    options.max_retry_ms = 1000;
    let handle = mirror_tcp(addr.to_string(), options);
    accepted.recv().await.unwrap();
    let mut gaps = Vec::new();
    for _ in 0..7 {
        let lost = next_loss(&handle).await;
        let next = accepted.recv().await.unwrap();
        gaps.push(next - lost);
    }
    let want = [100, 200, 400, 800, 1000, 1000, 1000];
    assert!(
        gaps.iter()
            .zip(want)
            .all(|(&g, w)| g >= Duration::from_millis(w - w / 4)),
        "{gaps:?}"
    );
    assert_ne!(handle.read(|m| m.state()), MirrorState::Live);
}

#[tokio::test]
async fn task_ends_when_handles_drop() {
    let (addr, dev, gain, _server) = serve("127.0.0.1:0", 0.0).await;
    let handle = live(addr, gain.ono(), MirrorOptions::default()).await;
    let clone = handle.clone();
    let token = token_in_waker(&handle);
    let client = handle.client().expect("connected");
    assert_eq!(open_sessions(&dev).await, 1);
    drop(handle);
    // A clone keeps it going.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(open_sessions(&dev).await, 1);
    assert_eq!(Arc::strong_count(&token), 2);
    drop(clone);
    assert!(released(&token).await, "the task outlived its handles");
    // Its connection is closed, for the Client taken from it too.
    soon("closed", client.closed()).await;
    for _ in 0..100 {
        if open_sessions(&dev).await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(open_sessions(&dev).await, 0);
}

/// An address that nothing listens on, for a test of "unreachable". Keep
/// the first of the pair until the test ends.
///
/// Elsewhere than on macOS: a socket bound there and kept bound, and never
/// listening, for as long as the returned socket lives. A port bound and let
/// go can be given to another test's server before the connect (the test then
/// sees a device); a socket that is bound and does not listen refuses the
/// connect as a free port does.
///
/// On macOS a connect to such a socket is not refused: it waits for 7.8 s and
/// times out, so there the port is one that was free a moment ago (a new one
/// is tried when a connect to it is not refused at once, because another test
/// has taken it meanwhile), and the first of the pair is `None`.
fn nobody_there() -> (Option<tokio::net::TcpSocket>, std::net::SocketAddr) {
    if cfg!(target_os = "macos") {
        for _ in 0..50 {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .expect("a free port")
                .local_addr()
                .expect("a bound address")
                .port();
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            let refused =
                std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500))
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
            if refused {
                return (None, addr);
            }
        }
        panic!("no port that refuses a connect");
    }
    let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .expect("a free port");
    let addr = socket.local_addr().expect("a bound address");
    (Some(socket), addr)
}

#[tokio::test]
async fn task_ends_during_a_retry_delay() {
    // A port nothing listens on, and that no other test is given.
    let (_nobody, nobody) = nobody_there();
    let port = nobody.port();
    let mut options = MirrorOptions::default();
    options.first_retry_ms = 3_600_000;
    let handle = mirror_tcp(format!("127.0.0.1:{port}"), options);
    let token = token_in_waker(&handle);
    // Let the first attempt fail and the delay begin.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(handle.read(|m| m.state()), MirrorState::Connecting);
    drop(handle);
    assert!(released(&token).await, "the task outlived its handles");
}

#[tokio::test]
async fn without_reconnect_the_task_ends_at_the_first_loss() {
    let (addr, _dev, gain, server) = serve("127.0.0.1:0", 0.0).await;
    let mut options = MirrorOptions::default();
    options.reconnect = false;
    options.first_retry_ms = 10;
    let handle = live(addr, gain.ono(), options).await;
    server.abort();
    let _ = server.await;
    until(&handle, "lost", |m| m.state() == MirrorState::Lost).await;
    // A device back on the port is not connected to again.
    let (_, dev2, _, _server2) = serve(&addr.to_string(), 0.0).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(open_sessions(&dev2).await, 0);
    assert_eq!(handle.read(|m| m.state()), MirrorState::Lost);
    assert!(handle.client().is_none());
}

/// Another controller turns the device's notifications off for everyone,
/// and stays (AES70-2-2024 Annex A, OcaSubscriptionManager 3.3): the
/// connection lives on, and the value held is `Stale`, not shown as
/// current; when that controller goes, the device turns them on and the
/// value is read again.
#[tokio::test]
async fn a_live_connection_without_notifications_shows_no_old_value_as_current() {
    use anyway_control_client::generated::calls::oca_subscription_manager as sm;
    use anyway_control_client::Caller;
    use anyway_control_net::controller::connect_tcp;
    let (addr, device, gain, _task) = serve("127.0.0.1:0", 0.0).await;
    let ono = gain.ono();
    let handle = live(addr, ono, MirrorOptions::default()).await;
    let state = |m: &Mirror| gain_state(m, ono);
    let current = |db| Some(ValueState::Current(Value::F32(db)));
    until(&handle, "read", |m| state(m) == current(0.0)).await;

    let other = connect_tcp(addr, Limits::default()).await.unwrap();
    soon("off", other.call(sm::disable_notifications(4)))
        .await
        .unwrap();
    until(&handle, "told", |m| !m.notifications_on()).await;
    set_on_device(&device, gain, -20.0).await;
    assert_eq!(handle.read(Mirror::state), MirrorState::Live);
    assert!(matches!(handle.read(state), Some(ValueState::Stale(_))));

    drop(other);
    until(&handle, "back", |m| state(m) == current(-20.0)).await;
    assert!(handle.read(Mirror::notifications_on));
}

/// The mirror's own timed work is done by its task with no traffic to wake
/// it (no keep-alives): a change that raised no event is found.
///
/// Over in-memory pipes, not TCP: a paused clock jumps to the next timer
/// whenever the runtime waits on a socket, however far that timer is
/// ([`untimed`]'s command timeout: tokio's longest, 2^36 ms), and a loopback
/// that delivers late (macOS) lets it. A pipe is never waited on with
/// bytes in it, so the clock moves only when nothing but a timer is left.
#[tokio::test(start_paused = true)]
async fn the_task_does_the_slow_re_reads_when_due() {
    use anyway_control_client::Caller;
    use anyway_control_net::controller::{connect_stream, mirror};
    let _watchdog = watchdog("the slow re-reads");
    let (_, device, gain, _task) = serve("127.0.0.1:0", 0.0).await;
    let ono = gain.ono();
    let mut options = MirrorOptions::default();
    options.limits = untimed();
    options.mirror.recheck_ms = 60_000;
    let pipe = {
        let device = device.clone();
        move || {
            let device = device.clone();
            async move {
                let (ours, theirs) = tokio::io::duplex(64 << 10);
                assert!(device.accept_stream(theirs).await, "the server runs");
                std::io::Result::Ok(ours)
            }
        }
    };
    // Turned off before the mirror comes, so nothing tells it.
    let other = connect_stream(pipe().await.unwrap(), untimed());
    let off =
        anyway_control_client::generated::calls::oca_subscription_manager::disable_notifications(4);
    other.call(off).await.unwrap();
    let handle = mirror(pipe, options);
    handle.watch(ono);
    let is = |m: &Mirror, db| gain_state(m, ono) == Some(ValueState::Current(Value::F32(db)));
    until_unbounded(&handle, |m| m.state() == MirrorState::Live && is(m, 0.0)).await;
    let start = Instant::now();
    set_on_device(&device, gain, -20.0).await;
    until_unbounded(&handle, |m| is(m, -20.0)).await;
    let taken = start.elapsed();
    // Within a pass, and by a timer: no byte came to wake the task.
    let pass = Duration::from_secs(1)..=Duration::from_secs(121);
    assert!(pass.contains(&taken), "{taken:?}");
    drop(other);
}
