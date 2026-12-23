// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(feature = "controller", feature = "device"))]

//! The controller client over TCP, against an `anyway-control-device` served by
//! `anyway_control_net::device` on 127.0.0.1. A copy of `anyway-control-client`'s
//! `tests/tcp.rs`: same tests, same assertions, only the imports changed.

use anyway_control_client::generated::events::{oca_counter_notifier, oca_gain, oca_root};
use anyway_control_client::generated::{OcaCounterNotifierProxy, OcaGainProxy};
use anyway_control_client::model::EventId;
use anyway_control_client::model::{OcaCounterUpdate, OcaCounterUpdateEventData, OcaStatus};
use anyway_control_client::ocp1::Encode;
use anyway_control_client::{Call, Caller, CloseReason, Error, Limits, Notification};
use anyway_control_device::controls::Gain;
use anyway_control_device::testing::Echo;
use anyway_control_device::{Device, DeviceInfo, Handle, SessionId};
use anyway_control_net::controller::{
    connect_tcp, Client, Lagged, Subscription, TypedSubscription, SUBSCRIPTION_BUFFER,
};
use anyway_control_net::device::{DeviceHandle, Server};
use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;

/// Long enough never to pass on a healthy run; with paused time it costs
/// nothing.
const PATIENCE: Duration = Duration::from_secs(30);

/// Sessions the device is asked about: more than any test opens.
const SESSIONS: u32 = 64;

/// `fut`'s output, or a panic naming `what` when it takes too long.
async fn soon<T>(what: &str, fut: impl Future<Output = T>) -> T {
    timeout(PATIENCE, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: no outcome in time"))
}

/// A device whose root block holds one gain, -80 to +12 dB, at 0 dB,
/// bound to an ephemeral port of 127.0.0.1 and not yet running.
async fn amp() -> (Server, DeviceHandle, Handle<Gain>) {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = device
        .add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    (server, handle, gain)
}

/// As [`amp`], the server running in its own task.
async fn running_amp() -> (SocketAddr, DeviceHandle, Handle<Gain>) {
    let (server, handle, gain) = amp().await;
    let addr = server.local_addr();
    tokio::spawn(server.run());
    (addr, handle, gain)
}

async fn connect(addr: SocketAddr) -> Client {
    connect_tcp(addr, Limits::default()).await.unwrap()
}

/// Sets the gain from the device's side, raising a property-changed event.
async fn set_on_device(handle: &DeviceHandle, gain: Handle<Gain>, value: f32) {
    let set = handle
        .with(move |d| d.with(gain, |g, cx| g.set(cx, value)))
        .await;
    assert_eq!(set, Some(Ok(())));
}

/// The subscriptions every session holds on the device, in all.
async fn held(handle: &DeviceHandle) -> usize {
    handle
        .with(|d| {
            (0..SESSIONS)
                .map(|s| d.subscriptions_held(SessionId(s)))
                .sum()
        })
        .await
        .unwrap()
}

/// The sessions open on the device.
async fn open_sessions(handle: &DeviceHandle) -> usize {
    handle
        .with(|d| (0..SESSIONS).filter(|&s| d.is_open(SessionId(s))).count())
        .await
        .unwrap()
}

/// Waits, a while at most, until `f` gives `want`; returns the last value.
async fn settles<F, Fut>(want: usize, mut f: F) -> usize
where
    F: FnMut() -> Fut,
    Fut: Future<Output = usize>,
{
    let mut got = f().await;
    for _ in 0..200 {
        if got == want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        got = f().await;
    }
    got
}

fn gain_of(n: &Notification) -> f32 {
    oca_gain::gain_changed(n).expect("a gain change").unwrap()
}

#[tokio::test]
async fn typed_get_and_set_over_tcp() {
    let (addr, _handle, gain_handle) = running_amp().await;
    let client = connect(addr).await;
    let gain: OcaGainProxy<Client> = client.object(gain_handle.ono());
    gain.set_gain(-6.0).await.unwrap();
    assert_eq!(gain.get_gain().await.unwrap(), (-6.0, -80.0, 12.0));
    assert_eq!(
        gain.set_gain(99.0).await,
        Err(Error::Status(OcaStatus::ParameterOutOfRange))
    );
    assert_eq!(gain.get_gain().await.unwrap(), (-6.0, -80.0, 12.0));
}

/// The proxies' futures are `Send`: they run on a multi-threaded runtime's
/// worker, spawned.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxy_calls_can_be_spawned() {
    let (addr, _handle, gain_handle) = running_amp().await;
    let client = connect(addr).await;
    let gain: OcaGainProxy<Client> = client.object(gain_handle.ono());
    let got = tokio::spawn(async move {
        gain.set_gain(-3.0).await?;
        gain.get_gain().await
    })
    .await
    .unwrap();
    assert_eq!(got, Ok((-3.0, -80.0, 12.0)));
}

#[tokio::test]
async fn subscription_delivers_and_drop_unsubscribes() {
    let (addr, handle, gain) = running_amp().await;
    let client = connect(addr).await;
    let ono = gain.ono();
    let mut a = client
        .subscribe(ono, oca_root::PROPERTY_CHANGED)
        .await
        .unwrap();
    assert_eq!(held(&handle).await, 1);

    set_on_device(&handle, gain, -3.0).await;
    let n = soon("a", a.next()).await.unwrap().unwrap();
    assert_eq!((n.emitter, n.event), (ono, oca_root::PROPERTY_CHANGED));
    assert_eq!(gain_of(&n), -3.0);

    // A second handle for the same pair gets every notification too; the
    // device holds one subscription for both.
    let mut b = client
        .subscribe(ono, oca_root::PROPERTY_CHANGED)
        .await
        .unwrap();
    assert_eq!(held(&handle).await, 1);
    set_on_device(&handle, gain, -4.0).await;
    assert_eq!(gain_of(&soon("a", a.next()).await.unwrap().unwrap()), -4.0);
    assert_eq!(gain_of(&soon("b", b.next()).await.unwrap().unwrap()), -4.0);

    // Dropping one leaves the other subscribed.
    drop(a);
    set_on_device(&handle, gain, -5.0).await;
    assert_eq!(gain_of(&soon("b", b.next()).await.unwrap().unwrap()), -5.0);
    assert_eq!(held(&handle).await, 1);

    // Dropping the last unsubscribes on the device.
    drop(b);
    assert_eq!(settles(0, || held(&handle)).await, 0);
    // The connection is still in use.
    let proxy: OcaGainProxy<Client> = client.object(ono);
    assert_eq!(proxy.get_gain().await.unwrap().0, -5.0);
}

#[tokio::test]
async fn typed_property_watch_yields_values() {
    let (addr, _handle, gain) = running_amp().await;
    let watcher = connect(addr).await;
    let setter = connect(addr).await;
    let mut watch = watcher
        .watch_property(gain.ono(), oca_gain::gain_changed)
        .await
        .unwrap();
    let proxy: OcaGainProxy<Client> = setter.object(gain.ono());
    // A change of another property of the same object is skipped.
    proxy.set_label("Main".into()).await.unwrap();
    proxy.set_gain(-6.0).await.unwrap();
    assert_eq!(soon("watch", watch.next()).await, Some(Ok(-6.0)));
}

/// A device whose root block holds an `Echo` OcaCounterNotifier, which
/// raises any event the test asks of it, running in its own task.
async fn counter_device() -> (SocketAddr, DeviceHandle, Handle<Echo>) {
    let mut device = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let root = device.root();
    let notifier = device
        .add(
            root,
            "Counters",
            Echo::new(&anyway_control_client::model::OCA_COUNTER_NOTIFIER, 1),
        )
        .unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    (addr, handle, notifier)
}

/// Raises CounterUpdate (3.1) from `notifier` with `data` as its data.
async fn raise_update<T: Encode + Send + 'static>(
    handle: &DeviceHandle,
    notifier: Handle<Echo>,
    data: T,
) {
    let raised = handle
        .with(move |d| {
            d.with(notifier, |_, cx| {
                cx.event(oca_counter_notifier::COUNTER_UPDATE, &data)
            })
        })
        .await;
    assert_eq!(raised, Some(()));
}

/// CounterUpdate data with one update of `value`.
fn update(value: u64) -> OcaCounterUpdateEventData {
    OcaCounterUpdateEventData {
        updates: vec![OcaCounterUpdate {
            counter_set_id: vec![1, 2],
            counter_id: 7,
            value,
        }],
    }
}

/// A non-property event, typed through the generated description: the
/// counter notifier's CounterUpdate (3.1), raised on the device, reaches
/// the reader as its event data; dropping it unsubscribes.
#[tokio::test]
async fn typed_event_subscription_yields_event_data() {
    use anyway_control_client::generated::events::oca_counter_notifier::COUNTER_UPDATE_EVENT;
    let (addr, handle, notifier) = counter_device().await;
    let client = connect(addr).await;
    let ono = notifier.ono();
    assert_eq!(
        COUNTER_UPDATE_EVENT.id(),
        oca_counter_notifier::COUNTER_UPDATE
    );
    assert_eq!(COUNTER_UPDATE_EVENT.class().name, "OcaCounterNotifier");
    let mut updates = client
        .subscribe_event(ono, COUNTER_UPDATE_EVENT)
        .await
        .unwrap();
    assert_eq!(held(&handle).await, 1);

    raise_update(&handle, notifier, update(1_000_000_007)).await;
    assert_eq!(
        soon("updates", updates.next()).await,
        Some(Ok(update(1_000_000_007)))
    );

    drop(updates);
    assert_eq!(settles(0, || held(&handle)).await, 0);
}

/// The class's proxy subscribes to its own events, typed: the proxy picks
/// the event, so it cannot be another class's.
#[tokio::test]
async fn proxy_subscribes_to_its_class_events() {
    let (addr, handle, notifier) = counter_device().await;
    let client = connect(addr).await;
    let proxy: OcaCounterNotifierProxy<Client> = client.object(notifier.ono());
    let mut updates = proxy.subscribe_counter_update().await.unwrap();
    assert_eq!(held(&handle).await, 1);
    raise_update(&handle, notifier, update(5)).await;
    assert_eq!(soon("updates", updates.next()).await, Some(Ok(update(5))));
}

/// Data that does not decode as the event's type is an error for that
/// notification only: the subscription and the connection go on.
#[tokio::test]
async fn undecodable_event_data_is_one_error() {
    use anyway_control_client::generated::events::oca_counter_notifier::COUNTER_UPDATE_EVENT;
    let (addr, handle, notifier) = counter_device().await;
    let client = connect(addr).await;
    let mut updates = client
        .subscribe_event(notifier.ono(), COUNTER_UPDATE_EVENT)
        .await
        .unwrap();
    raise_update(&handle, notifier, 0u8).await;
    raise_update(&handle, notifier, update(9)).await;
    assert!(matches!(
        soon("bad", updates.next()).await,
        Some(Err(Error::Decode(_)))
    ));
    assert_eq!(soon("good", updates.next()).await, Some(Ok(update(9))));
    assert!(timeout(Duration::from_millis(50), client.closed())
        .await
        .is_err());
}

/// Two typed subscriptions of one pair: both get every notification, the
/// device holds one subscription, and it goes only with the last.
#[tokio::test]
async fn two_typed_subscriptions_share_the_pair() {
    use anyway_control_client::generated::events::oca_counter_notifier::COUNTER_UPDATE_EVENT;
    let (addr, handle, notifier) = counter_device().await;
    let client = connect(addr).await;
    let ono = notifier.ono();
    let mut a = client
        .subscribe_event(ono, COUNTER_UPDATE_EVENT)
        .await
        .unwrap();
    let mut b = client
        .subscribe_event(ono, COUNTER_UPDATE_EVENT)
        .await
        .unwrap();
    assert_eq!(held(&handle).await, 1);
    raise_update(&handle, notifier, update(1)).await;
    assert_eq!(soon("a", a.next()).await, Some(Ok(update(1))));
    assert_eq!(soon("b", b.next()).await, Some(Ok(update(1))));

    drop(a);
    raise_update(&handle, notifier, update(2)).await;
    assert_eq!(soon("b", b.next()).await, Some(Ok(update(2))));
    assert_eq!(held(&handle).await, 1);

    drop(b);
    assert_eq!(settles(0, || held(&handle)).await, 0);
}

/// More than a subscription's buffer holds, unread: the oldest are dropped,
/// and the reader is told how many before the rest.
#[tokio::test]
async fn overflowing_subscription_reports_the_lag() {
    let (addr, handle, gain) = running_amp().await;
    let client = connect(addr).await;
    let ono = gain.ono();
    let mut raw = client
        .subscribe(ono, oca_root::PROPERTY_CHANGED)
        .await
        .unwrap();
    let mut typed = client
        .watch_property(ono, oca_gain::gain_changed)
        .await
        .unwrap();
    let extra = 44;
    let total = SUBSCRIPTION_BUFFER + extra;
    let value = |i: usize| -70.0 + i as f32 * 0.25;
    let sets = handle
        .with(move |d| {
            (0..total)
                .map(|i| d.with(gain, |g, cx| g.set(cx, value(i))))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap();
    assert!(sets.iter().all(Result::is_ok));
    // The answer comes after every notification the sets raised, so they
    // have all been routed once it is in.
    let proxy: OcaGainProxy<Client> = client.object(ono);
    assert_eq!(proxy.get_gain().await.unwrap().0, value(total - 1));

    assert_eq!(
        soon("raw", raw.next()).await,
        Some(Err(Lagged(extra as u64)))
    );
    for i in extra..total {
        let n = soon("raw", raw.next()).await.unwrap().unwrap();
        assert_eq!(gain_of(&n), value(i));
    }

    assert_eq!(
        soon("typed", typed.next()).await,
        Some(Err(Error::Lagged(extra as u64)))
    );
    assert_eq!(soon("typed", typed.next()).await, Some(Ok(value(extra))));
}

/// The device's listener goes away with the connection still in its
/// backlog, never accepted: the socket is reset under the client.
#[tokio::test(start_paused = true)]
async fn server_gone_closes_client() {
    let (server, _handle, gain) = amp().await;
    let client = connect(server.local_addr()).await;
    let proxy: OcaGainProxy<Client> = client.object(gain.ono());
    let pending = tokio::spawn(async move { proxy.get_gain().await });
    // Let the call reach the connection's task and go on the wire.
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    drop(server);
    assert_eq!(
        soon("closed", client.closed()).await,
        CloseReason::Transport
    );
    assert!(matches!(
        soon("pending", pending).await.unwrap(),
        Err(Error::Closed(_))
    ));
    // Calls and subscriptions made once it is closed fail at once.
    let proxy: OcaGainProxy<Client> = client.object(gain.ono());
    assert_eq!(
        soon("late call", proxy.get_gain()).await,
        Err(Error::Closed(CloseReason::Transport))
    );
    assert!(matches!(
        soon(
            "late subscribe",
            client.subscribe(gain.ono(), oca_root::PROPERTY_CHANGED)
        )
        .await,
        Err(Error::Closed(CloseReason::Transport))
    ));
}

/// The connection keeps time on tokio's clock: a device that never
/// answers (its listener never accepts) is given up after three keep-alive
/// intervals, the call waiting on it failing with the close.
#[tokio::test(start_paused = true)]
async fn silent_device_is_given_up() {
    let (server, _handle, gain) = amp().await;
    let client = connect(server.local_addr()).await;
    let started = tokio::time::Instant::now();
    let proxy: OcaGainProxy<Client> = client.object(gain.ono());
    assert_eq!(
        soon("call", proxy.get_gain()).await,
        Err(Error::Closed(CloseReason::KeepAliveLost))
    );
    assert_eq!(client.closed().await, CloseReason::KeepAliveLost);
    assert_eq!(started.elapsed(), Duration::from_secs(3));
    drop(server);
}

/// Calls made by `call`, 64 at a time, until one is refused; panics when
/// none is within 4096.
async fn call_until_refused<F, Fut>(mut call: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), Error>> + Send + 'static,
{
    let (results_tx, mut results) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..64 {
        for _ in 0..64 {
            let results_tx = results_tx.clone();
            let call = call();
            // A call queued waits for an answer that never comes.
            tokio::spawn(async move {
                let _ = results_tx.send(call.await);
            });
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Ok(result) = results.try_recv() {
            assert_eq!(result, Err(Error::OutputFull));
            return;
        }
    }
    panic!("no call was refused");
}

/// A peer that accepts and never reads: once the socket's buffers are
/// full the bytes wait in the connection, and past
/// `Limits::max_output_bytes` calls and subscribes fail with
/// `Error::OutputFull`; the connection stays open.
#[tokio::test]
async fn peer_that_never_reads_makes_calls_fail_not_queue() {
    // The peer's receive buffer is small and fixed, set before `listen` so
    // that the accepted socket has it too. Left to the kernel it grows as
    // data arrives (Linux takes 2.5 MiB at once and several tens of KiB
    // more over the next second, up to `tcp_rmem` and `tcp_wmem`), so the
    // point at which the connection's own queue starts to fill would depend
    // on the machine and on timing. With a fixed buffer the client's
    // socket takes what it can and then nothing more, ever.
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = socket.local_addr().unwrap();
    let listener = socket.listen(16).unwrap();
    let (held_tx, held) = tokio::sync::oneshot::channel::<TcpStream>();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // Held open, never read.
        let _ = held_tx.send(stream);
    });
    let mut limits = Limits::default();
    limits.max_output_bytes = 64 << 10;
    limits.max_outstanding = 100_000;
    limits.command_timeout_ms = 600_000;
    limits.keep_alive_ms = 0;
    let client = connect_tcp(addr, limits).await.unwrap();
    let _peer = soon("accept", held).await.unwrap();
    let call = |method, len: usize| {
        let call = Call::raw(4096, method, 1, vec![0; len], |_, _| Ok(()));
        let client = client.clone();
        async move { client.call(call).await }
    };
    use anyway_control_client::model::oca_gain::{GET_GAIN, SET_GAIN};
    // 64 MiB at most: far more than the client's socket takes (about
    // 2 MiB on Linux with the peer's buffer fixed).
    call_until_refused(|| call(SET_GAIN, 16 << 10)).await;
    // Still open; a new call is refused at once.
    assert_eq!(
        soon("call", call(SET_GAIN, 16 << 10)).await,
        Err(Error::OutputFull)
    );
    // Calls with no parameters fill what room is left until one is
    // refused; a subscribe's PDU is larger, so it is refused too.
    call_until_refused(|| call(GET_GAIN, 0)).await;
    assert_eq!(
        soon(
            "subscribe",
            client.subscribe(4096, oca_root::PROPERTY_CHANGED)
        )
        .await
        .err(),
        Some(Error::OutputFull)
    );
    // A typed event subscription is refused the same way.
    assert_eq!(
        soon(
            "subscribe_event",
            client.subscribe_event(4096, oca_counter_notifier::COUNTER_UPDATE_EVENT)
        )
        .await
        .err(),
        Some(Error::OutputFull)
    );
    assert!(timeout(Duration::from_millis(50), client.closed())
        .await
        .is_err());
}

#[tokio::test]
async fn two_clients_do_not_share_state() {
    let (addr, handle, gain) = running_amp().await;
    let a = connect(addr).await;
    let b = connect(addr).await;
    let a_gain: OcaGainProxy<Client> = a.object(gain.ono());
    let b_gain: OcaGainProxy<Client> = b.object(gain.ono());
    let mut a_sub = a
        .subscribe(gain.ono(), oca_root::PROPERTY_CHANGED)
        .await
        .unwrap();
    let mut b_sub = b
        .subscribe(gain.ono(), oca_root::PROPERTY_CHANGED)
        .await
        .unwrap();
    // One subscription per session on the device.
    assert_eq!(held(&handle).await, 2);

    // Closing A ends A's calls and subscriptions, not B's.
    a.close();
    assert_eq!(soon("a closed", a.closed()).await, CloseReason::Local);
    assert_eq!(soon("a sub", a_sub.next()).await, None);
    assert_eq!(
        a_gain.get_gain().await,
        Err(Error::Closed(CloseReason::Local))
    );
    b_gain.set_gain(-2.0).await.unwrap();
    assert_eq!(
        gain_of(&soon("b sub", b_sub.next()).await.unwrap().unwrap()),
        -2.0
    );
    assert_eq!(b_gain.get_gain().await.unwrap().0, -2.0);
    // The device saw A leave: only B's subscription is left.
    assert_eq!(settles(1, || held(&handle)).await, 1);
}

#[tokio::test]
async fn dropping_every_client_closes_the_socket() {
    let (addr, handle, gain) = running_amp().await;
    let client = connect(addr).await;
    let clone = client.clone();
    let proxy: OcaGainProxy<Client> = client.object(gain.ono());
    proxy.get_gain().await.unwrap();
    assert_eq!(open_sessions(&handle).await, 1);
    drop(client);
    drop(proxy);
    // A clone still holds the connection open.
    let proxy: OcaGainProxy<Client> = clone.object(gain.ono());
    proxy.get_gain().await.unwrap();
    assert_eq!(open_sessions(&handle).await, 1);
    drop(clone);
    drop(proxy);
    assert_eq!(settles(0, || open_sessions(&handle)).await, 0);
}

/// Statically: what the adapter promises about threads.
#[allow(dead_code)]
fn thread_safety() {
    fn send_sync_clone<T: Send + Sync + Clone>() {}
    fn send<T: Send>() {}
    send_sync_clone::<Client>();
    send::<Subscription>();
    send::<TypedSubscription<f32>>();
}

/// A relay between a client and `device` on 127.0.0.1 whose client-to-
/// device direction stops while the gate is shut: what the client sends is
/// held, so the device neither sees nor answers it.
async fn relay(device: SocketAddr) -> (SocketAddr, watch::Sender<bool>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (gate, open) = watch::channel(true);
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let upstream = TcpStream::connect(device).await.unwrap();
        let (mut from_client, mut to_client) = client.into_split();
        let (mut from_device, mut to_device) = upstream.into_split();
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut from_device, &mut to_client).await;
        });
        let mut open = open;
        let mut buf = vec![0u8; 4096];
        loop {
            let n = match from_client.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            if open.wait_for(|o| *o).await.is_err() {
                return;
            }
            if to_device.write_all(&buf[..n]).await.is_err() {
                return;
            }
        }
    });
    (addr, gate)
}

/// An unsubscribe the connection cannot queue at the moment (its command
/// queue is full) is retried once there is room: the device ends holding
/// no subscription, and the pair no longer counts against
/// `max_subscriptions`.
#[tokio::test]
async fn refused_unsubscribe_is_retried() {
    let (device, handle, gain) = running_amp().await;
    let (addr, gate) = relay(device).await;
    let mut limits = Limits::default();
    limits.max_outstanding = 1;
    limits.max_queued_commands = 1;
    limits.max_subscriptions = 1;
    let client = connect_tcp(addr, limits).await.unwrap();
    let sub = client
        .subscribe(gain.ono(), oca_root::PROPERTY_CHANGED)
        .await
        .unwrap();
    assert_eq!(held(&handle).await, 1);

    // One call on the wire, unanswered, and one waiting: the queue is full.
    gate.send_replace(false);
    let proxy: OcaGainProxy<Client> = client.object(gain.ono());
    let first = tokio::spawn({
        let proxy = proxy.clone();
        async move { proxy.get_gain().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = tokio::spawn({
        let proxy = proxy.clone();
        async move { proxy.get_gain().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(sub);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(held(&handle).await, 1);

    gate.send_replace(true);
    assert!(soon("first", first).await.unwrap().is_ok());
    assert!(soon("second", second).await.unwrap().is_ok());
    assert_eq!(settles(0, || held(&handle)).await, 0);
    // With max_subscriptions 1, another pair is taken only once the
    // connection has let go of the first.
    let other = client
        .subscribe(gain.ono(), EventId { level: 1, index: 2 })
        .await;
    assert!(other.is_ok(), "{other:?}");
}
