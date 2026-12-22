// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(feature = "device")]

//! Lightweight notification delivery over loopback (AES70-3-2024 6.1,
//! 8.4.1 Table 4, 8.4.3.1.3; AES70-1-2024 9.2.2): a controller on a TCP
//! session subscribes with a UDP destination, and the notification arrives
//! there as one datagram holding one OCP.1 PDU, not over the session.

use anyway_control_device::controls::Gain;
use anyway_control_device::model::{
    object_numbers, oca_gain, oca_subscription_manager, MethodId, OcaEvent, OcaEventID,
    OcaNotificationDeliveryMode, OcaStatus,
};
use anyway_control_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Params, Pdu};
use anyway_control_device::{Device, DeviceInfo, Handle, Limits};
use anyway_control_net::device::{DeviceHandle, Server, ServerBuilder};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(30);

fn device() -> (Device, Handle<Gain>) {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    (dev, gain)
}

async fn start(builder: ServerBuilder, at: IpAddr) -> (SocketAddr, DeviceHandle, Vec<SocketAddr>) {
    let (server, handle) = builder.tcp((at, 0).into()).start().await.unwrap();
    let addr = server.local_addr();
    let from = server.lightweight_addrs();
    tokio::spawn(server.run());
    (addr, handle, from)
}

/// A controller speaking raw OCP.1 over one TCP connection.
struct Client {
    stream: TcpStream,
    framer: Framer,
    next_handle: u32,
    /// Notifications met on the session.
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
        self.stream.write_all(&pdu).await.map_err(|_| None)?;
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

    /// AddSubscription2 (3.8) on the gain's PropertyChanged, Lightweight,
    /// to `destination`.
    async fn subscribe(
        &mut self,
        gain: u32,
        destination: Vec<u8>,
    ) -> Result<(), Option<OcaStatus>> {
        let event = OcaEvent {
            emitter_o_no: gain,
            event_id: OcaEventID {
                def_level: 1,
                event_index: 1,
            },
        };
        self.call(
            object_numbers::SUBSCRIPTION_MANAGER,
            oca_subscription_manager::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Lightweight, destination),
        )
        .await
    }
}

/// An `Ocp1IPNetworkAddress` (AES70-3-2024 8.1.1) in its blob.
fn destination(address: &str, port: u16) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(address.chars().count() as u16).to_be_bytes());
    b.extend_from_slice(address.as_bytes());
    b.extend_from_slice(&port.to_be_bytes());
    b
}

/// One datagram on `socket`: its PDU's emitter, and where it came from.
async fn receive(socket: &UdpSocket) -> (u32, SocketAddr) {
    let mut buf = vec![0u8; 65_536];
    let (n, from) = timeout(PATIENCE, socket.recv_from(&mut buf))
        .await
        .expect("no datagram came")
        .unwrap();
    let Pdu::Notifications2(ns) = decode_pdu(&buf[..n]).unwrap().pdu else {
        panic!("not a new-style notification");
    };
    assert_eq!(ns.len(), 1);
    (ns[0].emitter, from)
}

/// AES70-3-2024 8.4.3.1.3: the destination given; the notification is a
/// UDP datagram, from one of the server's Lightweight sockets, and nothing
/// comes over the session.
#[tokio::test]
async fn lightweight_to_the_address_given() {
    let (dev, gain) = device();
    let (addr, handle, from) =
        start(Server::open_to_everyone(dev), Ipv4Addr::LOCALHOST.into()).await;
    assert!(!from.is_empty());
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = udp.local_addr().unwrap().port();
    let mut c = Client::connect(addr).await;
    c.subscribe(gain.ono(), destination("127.0.0.1", port))
        .await
        .unwrap();
    let () = c
        .call(gain.ono(), oca_gain::SET_GAIN, &(-6.0f32,))
        .await
        .unwrap();
    let (emitter, sender) = receive(&udp).await;
    assert_eq!(emitter, gain.ono());
    assert!(
        from.iter().any(|a| a.port() == sender.port()),
        "{sender} not in {from:?}"
    );
    // A change from local code goes the same way.
    handle
        .with(move |d| d.with(gain, |g, cx| g.set(cx, 1.0)))
        .await;
    assert_eq!(receive(&udp).await.0, gain.ono());
    // A read after both: had either come over the session it would be
    // counted on the way.
    let _: (f32, f32, f32) = c.call(gain.ono(), oca_gain::GET_GAIN, &()).await.unwrap();
    assert_eq!(c.notifications, 0);
}

/// AES70-3-2024 8.4.3.1.3: a null address is the subscribing controller,
/// at the port it gives.
#[tokio::test]
async fn lightweight_null_address_is_the_subscriber() {
    let (dev, gain) = device();
    let (addr, _handle, _) = start(Server::open_to_everyone(dev), Ipv4Addr::LOCALHOST.into()).await;
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = udp.local_addr().unwrap().port();
    let mut c = Client::connect(addr).await;
    c.subscribe(gain.ono(), destination("", port))
        .await
        .unwrap();
    let () = c
        .call(gain.ono(), oca_gain::SET_GAIN, &(3.0f32,))
        .await
        .unwrap();
    assert_eq!(receive(&udp).await.0, gain.ono());
}

/// The same over IPv6 loopback, where the machine has it.
#[tokio::test]
async fn lightweight_over_ipv6_loopback() {
    let Ok(udp) = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await else {
        eprintln!("no IPv6 loopback here; skipped");
        return;
    };
    let (dev, gain) = device();
    let (addr, _handle, _) = start(Server::open_to_everyone(dev), Ipv6Addr::LOCALHOST.into()).await;
    let port = udp.local_addr().unwrap().port();
    let mut c = Client::connect(addr).await;
    c.subscribe(gain.ono(), destination("", port))
        .await
        .unwrap();
    let () = c
        .call(gain.ono(), oca_gain::SET_GAIN, &(2.0f32,))
        .await
        .unwrap();
    assert_eq!(receive(&udp).await.0, gain.ono());
}

/// With Lightweight turned off the server binds no UDP socket and the
/// device answers NotImplemented.
#[tokio::test]
async fn lightweight_off() {
    let (dev, gain) = device();
    let builder = Server::open_to_everyone(dev).lightweight(false);
    let (addr, _handle, from) = start(builder, Ipv4Addr::LOCALHOST.into()).await;
    assert!(from.is_empty());
    let mut c = Client::connect(addr).await;
    assert_eq!(
        c.subscribe(gain.ono(), destination("", 40_000)).await,
        Err(Some(OcaStatus::NotImplemented))
    );
}
