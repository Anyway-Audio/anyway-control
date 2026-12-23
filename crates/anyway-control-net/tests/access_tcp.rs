// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(feature = "device")]

//! Access levels over TCP on 127.0.0.1: what the access policy gives a
//! connection, a read-only session's answers (PermissionDenied, status
//! 15, on the wire for writes; the session staying open; reads and
//! notifications as usual), and the read-only share of the session table.

use anyway_control_device::controls::Gain;
use anyway_control_device::model::{
    object_numbers, oca_device_manager, oca_gain, oca_root, oca_subscription_manager, MethodId,
    OcaEvent, OcaEventID, OcaNetworkAddress, OcaNotificationDeliveryMode, OcaStatus,
};
use anyway_control_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Params, Pdu};
use anyway_control_device::{Access, Device, DeviceInfo, Handle, Limits};
use anyway_control_net::device::{DeviceHandle, PeerInfo, Server, ServerBuilder};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(30);

/// A device with one gain; its handle.
fn device(limits: Limits) -> (Device, Handle<Gain>) {
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    (dev, gain)
}

async fn start(builder: ServerBuilder) -> (SocketAddr, DeviceHandle) {
    let (server, handle) = builder
        .tcp((Ipv4Addr::LOCALHOST, 0).into())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    (addr, handle)
}

/// A controller speaking raw OCP.1 over one connection.
struct Client {
    stream: TcpStream,
    framer: Framer,
    next_handle: u32,
    notifications: usize,
}

impl Client {
    async fn connect(addr: SocketAddr) -> Client {
        Client {
            stream: TcpStream::connect(addr).await.unwrap(),
            framer: Framer::default(),
            next_handle: 1,
            notifications: 0,
        }
    }

    /// The next PDU; `None` once the connection is closed.
    async fn next_pdu(&mut self) -> Option<Vec<u8>> {
        let mut buf = [0u8; 4096];
        loop {
            if let Some(pdu) = self.framer.next_pdu().unwrap() {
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

    /// Calls `method` on `ono`: the outputs, `Err(Some(status))`, or
    /// `Err(None)` when the connection closed first. Notifications met on
    /// the way are counted.
    async fn call<P: Params, R: Params>(
        &mut self,
        ono: u32,
        method: MethodId,
        params: &P,
    ) -> Result<R, Option<OcaStatus>> {
        let handle = self.next_handle;
        self.next_handle += 1;
        let mut buf = Vec::new();
        let c = Command::with_params(handle, ono, method, params, &mut buf).unwrap();
        let mut pdu = Vec::new();
        encode_pdu(
            &Pdu::Commands {
                response_required: true,
                messages: vec![c],
            },
            &mut pdu,
        )
        .unwrap();
        if self.stream.write_all(&pdu).await.is_err() {
            return Err(None);
        }
        while let Some(pdu) = self.next_pdu().await {
            match decode_pdu(&pdu).unwrap().pdu {
                Pdu::Responses(responses) => {
                    if let Some(r) = responses.iter().find(|r| r.handle == handle) {
                        let status = r.oca_status().unwrap();
                        if status != OcaStatus::OK {
                            return Err(Some(status));
                        }
                        return Ok(r.params::<R>().unwrap());
                    }
                }
                _ => self.notifications += 1,
            }
        }
        Err(None)
    }

    /// Waits for one notification.
    async fn notification(&mut self) {
        while let Some(pdu) = self.next_pdu().await {
            if !matches!(decode_pdu(&pdu).unwrap().pdu, Pdu::Responses(_)) {
                self.notifications += 1;
                return;
            }
        }
        panic!("closed before a notification");
    }
}

fn subscribe_gain(gain: u32) -> (OcaEvent, OcaNotificationDeliveryMode, OcaNetworkAddress) {
    (
        OcaEvent {
            emitter_o_no: gain,
            event_id: OcaEventID {
                def_level: 1,
                event_index: 1,
            },
        },
        OcaNotificationDeliveryMode::Normal,
        OcaNetworkAddress::default(),
    )
}

/// A read-only session over TCP: a write answers status 15 on the wire and
/// changes nothing, the session stays open, reads answer, a subscription
/// works and its notification comes; locks and notifications-off are
/// refused.
#[tokio::test]
async fn read_only_session_over_tcp() {
    let (dev, gain) = device(Limits::default());
    let builder = Server::open_to_everyone(dev).access_policy(|_: &PeerInfo| Access::ReadOnly);
    let (addr, handle) = start(builder).await;
    let mut c = Client::connect(addr).await;
    let g = gain.ono();
    assert_eq!(
        c.call::<_, ()>(g, oca_gain::SET_GAIN, &(-6.0f32,)).await,
        Err(Some(OcaStatus::PermissionDenied))
    );
    assert_eq!(OcaStatus::PermissionDenied as u8, 15);
    assert_eq!(
        handle.with(move |d| d.with(gain, |g, _| g.get())).await,
        Some(0.0)
    );
    let (value, _, _): (f32, f32, f32) = c.call(g, oca_gain::GET_GAIN, &()).await.unwrap();
    assert_eq!(value, 0.0);
    let (name,): (String,) = c
        .call(
            object_numbers::DEVICE_MANAGER,
            oca_device_manager::GET_DEVICE_NAME,
            &(),
        )
        .await
        .unwrap();
    assert_eq!(name, "");
    assert_eq!(
        c.call::<_, ()>(
            object_numbers::DEVICE_MANAGER,
            oca_device_manager::SET_DEVICE_NAME,
            &("x".to_string(),)
        )
        .await,
        Err(Some(OcaStatus::PermissionDenied))
    );
    for ono in [object_numbers::DEVICE_MANAGER, g] {
        assert_eq!(
            c.call::<(), ()>(ono, oca_root::SET_LOCK_NO_READ_WRITE, &())
                .await,
            Err(Some(OcaStatus::PermissionDenied))
        );
    }
    let sm = object_numbers::SUBSCRIPTION_MANAGER;
    assert_eq!(
        c.call::<(), ()>(sm, oca_subscription_manager::DISABLE_NOTIFICATIONS, &())
            .await,
        Err(Some(OcaStatus::PermissionDenied))
    );
    c.call::<_, ()>(
        sm,
        oca_subscription_manager::ADD_SUBSCRIPTION2,
        &subscribe_gain(g),
    )
    .await
    .unwrap();
    // Local code changes the gain: the read-only subscriber is told.
    handle
        .with(move |d| d.with(gain, |g, cx| g.set(cx, -3.0)))
        .await
        .unwrap()
        .unwrap();
    c.notification().await;
    assert_eq!(c.notifications, 1);
    let access = handle
        .with(|d| (d.sessions_open(), d.read_only_sessions_open()))
        .await;
    assert_eq!(access, Some((1, 1)));
}

/// `network_access(ReadOnly)`: loopback peers (this machine) keep full
/// control. (A network peer's read-only session is the test above, with a
/// policy that treats loopback as the network.)
#[tokio::test]
async fn network_access_leaves_loopback_full() {
    let (dev, gain) = device(Limits::default());
    let (addr, handle) =
        start(Server::open_to_everyone(dev).network_access(Access::ReadOnly)).await;
    let mut c = Client::connect(addr).await;
    c.call::<_, ()>(gain.ono(), oca_gain::SET_GAIN, &(-6.0f32,))
        .await
        .unwrap();
    assert_eq!(handle.with(|d| d.read_only_sessions_open()).await, Some(0));
}

/// The policy is asked with the peer's address and the listener.
#[tokio::test]
async fn the_policy_sees_the_peer() {
    let (dev, _) = device(Limits::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let builder = Server::open_to_everyone(dev).access_policy(move |p: &PeerInfo| {
        let _ = tx.lock().unwrap().send(*p);
        Access::Full
    });
    let (addr, _handle) = start(builder).await;
    let mut c = Client::connect(addr).await;
    let _: (String,) = c
        .call(
            object_numbers::DEVICE_MANAGER,
            oca_device_manager::GET_DEVICE_NAME,
            &(),
        )
        .await
        .unwrap();
    let seen = rx.try_recv().unwrap();
    assert_eq!(seen.addr, Ipv4Addr::LOCALHOST);
    assert_eq!(seen.listener.addr, addr);
}

/// GetDeviceName on `c`: `Ok` when answered OK.
async fn ask(c: &mut Client) -> Result<(), Option<OcaStatus>> {
    c.call::<(), (String,)>(
        object_numbers::DEVICE_MANAGER,
        oca_device_manager::GET_DEVICE_NAME,
        &(),
    )
    .await
    .map(|_| ())
}

/// Read-only peers get half the table (2 of 4 here): a third is closed at
/// once while the two are fresh, and a full session still gets in.
#[tokio::test]
async fn read_only_peers_cannot_fill_the_table() {
    let mut limits = Limits::default();
    limits.max_sessions = 4;
    let (dev, _) = device(limits);
    let builder = Server::open_to_everyone(dev).access_policy(|_: &PeerInfo| Access::ReadOnly);
    let (addr, handle) = start(builder).await;
    let mut a = Client::connect(addr).await;
    let mut b = Client::connect(addr).await;
    assert_eq!(ask(&mut a).await, Ok(()));
    assert_eq!(ask(&mut b).await, Ok(()));
    let mut third = Client::connect(addr).await;
    assert_eq!(ask(&mut third).await, Err(None));
    // A full session, handed over as a stream (a paired controller, say):
    // admitted.
    let (near, far) = tokio::io::duplex(4096);
    assert!(handle.accept_stream_with(far, Access::Full).await);
    let open = handle
        .with(|d| (d.sessions_open(), d.read_only_sessions_open()))
        .await;
    assert_eq!(open, Some((3, 2)));
    drop(near);
}

/// A WebSocket session from the web listener is under the policy too: a
/// read-only one is refused a write with status 15 and answered a read.
#[cfg(all(feature = "web", feature = "controller"))]
#[tokio::test]
async fn read_only_session_over_websocket() {
    use anyway_control_client::generated::OcaGainProxy;
    use anyway_control_net::controller::{connect_ws, Client as WsClient};
    use anyway_control_net::web::WebOptions;
    let (dev, gain) = device(Limits::default());
    let (server, _handle) = Server::open_to_everyone(dev)
        .web((Ipv4Addr::LOCALHOST, 0).into(), WebOptions::default())
        .access_policy(|_: &PeerInfo| Access::ReadOnly)
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.run());
    let client = timeout(
        PATIENCE,
        connect_ws(
            &format!("ws://{addr}/"),
            anyway_control_client::Limits::default(),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    let proxy: OcaGainProxy<WsClient> = client.object(gain.ono());
    // Failed once on a very busy machine, and never since: so it says all.
    let asked = std::time::Instant::now();
    let got = proxy.set_gain(-6.0).await;
    let took = asked.elapsed();
    if got
        != Err(anyway_control_client::Error::Status(
            OcaStatus::PermissionDenied,
        ))
    {
        let closed = timeout(Duration::from_millis(100), client.closed()).await;
        panic!("{got:?} after {took:?}; closed: {closed:?}");
    }
    let (value, _, _) = proxy.get_gain().await.unwrap();
    assert_eq!(value, 0.0);
    client.close();
}

/// The full policy over TCP: asked with the peer, the TCP listener, no
/// Origin and no key, it answers a grant; an operator may change a gain
/// and not the device's name. The default grant of `access_policy` is
/// local from loopback.
#[tokio::test]
async fn the_admission_policy_answers_a_grant() {
    use anyway_control_device::{Grant, Principal, PrincipalKind, Role, Via};
    use anyway_control_net::device::{Admission, ListenerKind};
    let (dev, gain) = device(Limits::default());
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let builder = Server::open_to_everyone(dev).admission_policy(move |a: &Admission<'_>| {
        let today = a.grant(Access::Full);
        let _ = tx.lock().unwrap().send((
            a.listener(),
            a.peer_addr(),
            a.origin.is_none(),
            a.peer_key,
            today.clone(),
        ));
        Grant::new(Principal::anonymous(), Role::Operator, Via::Tcp).with_peer(a.peer_addr())
    });
    let (addr, handle) = start(builder).await;
    let mut c = Client::connect(addr).await;
    c.call::<_, ()>(gain.ono(), oca_gain::SET_GAIN, &(-6.0f32,))
        .await
        .unwrap();
    assert_eq!(
        c.call::<_, ()>(
            object_numbers::DEVICE_MANAGER,
            oca_device_manager::SET_DEVICE_NAME,
            &("x".to_string(),)
        )
        .await,
        Err(Some(OcaStatus::PermissionDenied))
    );
    let (kind, peer, no_origin, key, today) = rx.try_recv().unwrap();
    assert_eq!(kind, ListenerKind::Tcp);
    assert_eq!(peer, c.stream.local_addr().unwrap());
    assert!(no_origin);
    assert_eq!(key, None);
    assert_eq!(today.principal.kind, PrincipalKind::Local);
    assert_eq!(
        (today.role, today.via, today.peer),
        (Role::Admin, Via::Tcp, Some(peer))
    );
    // An operator holds a full seat, not a read-only one.
    assert_eq!(handle.with(|d| d.read_only_sessions_open()).await, Some(0));
}
