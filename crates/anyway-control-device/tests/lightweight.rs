// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Lightweight notification delivery (AES70-3-2024 6.1, 8.1.1, 8.4.3.1.3,
//! 8.4.3.4.3; AES70-1-2024 9.2.2): notifications as UDP datagrams to the
//! address a subscription gives, outside the session's queue. The datagram
//! socket is the transport's (`anyway-control-net`); here the device's
//! side: the destination, the datagrams it makes, and their bounds.

#![allow(deprecated)]

use anyway_control_device::generated::*;
use anyway_control_device::testing::Peer;
use anyway_control_device::{
    impl_object, Context, Datagram, Device, DeviceInfo, Grant, Limits, Principal, Role, Via,
};
use anyway_control_model::{
    oca_gain, oca_subscription_manager as sm, OcaDB, OcaEvent, OcaEventID, OcaMethod, OcaMethodID,
    OcaNotificationDeliveryMode, OcaPropertyID, OcaStatus,
};
use anyway_control_ocp1::{decode_pdu, Pdu};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

const SUBSCRIPTION_MANAGER: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
const NORMAL: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Normal;
const LIGHTWEIGHT: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Lightweight;

/// The subscriber's address in these tests (documentation range).
const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 50_123);
/// Another host, also in a documentation range.
const OTHER: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7));

struct TestGain(f32);
impl OcaRoot for TestGain {}
impl OcaWorker for TestGain {}
impl OcaActuator for TestGain {}
impl OcaGain for TestGain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 12.0))
    }
    fn set_gain(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        self.0 = gain;
        cx.property_changed(oca_gain::PROP_GAIN, &gain);
        Ok(())
    }
}
impl_object!(TestGain, OcaGain, anyway_control_model::OCA_GAIN);

/// A device that sends datagrams, holding one gain.
fn device_with(limits: Limits) -> (Device, u32) {
    let mut dev = Device::new(DeviceInfo::default(), limits);
    dev.set_lightweight(true);
    let g = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    (dev, g.ono())
}

fn device() -> (Device, u32) {
    device_with(Limits::default())
}

fn connect(dev: &mut Device, role: Role, peer: Option<SocketAddr>) -> Peer {
    let mut grant = Grant::new(Principal::anonymous(), role, Via::Tcp);
    if let Some(peer) = peer {
        grant = grant.with_peer(peer);
    }
    Peer::connect_as(dev, grant)
}

fn changed(ono: u32) -> OcaEvent {
    OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    }
}

/// An `Ocp1IPNetworkAddress` (AES70-3-2024 8.1.1) in its blob: the address
/// as an `OcaString`, then the port.
fn destination(address: &str, port: u16) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(address.chars().count() as u16).to_be_bytes());
    b.extend_from_slice(address.as_bytes());
    b.extend_from_slice(&port.to_be_bytes());
    b
}

fn add2(p: &mut Peer, dev: &mut Device, g: u32, to: Vec<u8>) -> Result<(), OcaStatus> {
    p.call(
        dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_SUBSCRIPTION2,
        &(changed(g), LIGHTWEIGHT, to),
    )
}

fn set_gain(p: &mut Peer, dev: &mut Device, g: u32, value: f32) {
    let () = p.call(dev, g, oca_gain::SET_GAIN, &(value,)).unwrap();
}

fn datagrams(dev: &mut Device) -> Vec<Datagram> {
    let mut out = Vec::new();
    dev.take_datagrams(&mut out);
    out
}

/// AES70-3-2024 8.4.3.1.3: the notification goes as one UDP datagram to
/// the destination given, a whole OCP.1 PDU, and not over the session.
#[test]
fn lightweight_goes_to_the_address_given() {
    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Admin, Some(PEER));
    add2(&mut p, &mut dev, g, destination("198.51.100.7", 49_999)).unwrap();
    set_gain(&mut p, &mut dev, g, -3.0);
    assert!(
        p.take_notifications().is_empty(),
        "nothing over the session"
    );
    let got = datagrams(&mut dev);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].to, SocketAddr::new(OTHER, 49_999));
    assert_eq!(got[0].session, p.session());
    let Pdu::Notifications2(ns) = decode_pdu(&got[0].bytes).unwrap().pdu else {
        panic!("not a new-style notification");
    };
    assert_eq!(ns.len(), 1);
    assert_eq!(ns[0].emitter, g);
    // Taken: gone.
    assert!(datagrams(&mut dev).is_empty());
}

/// AES70-3-2024 8.4.3.1.3 and 8.4.3.4.3: a null address means the
/// subscribing controller, at the port given; an empty blob, the address
/// and port it connected from.
#[test]
fn lightweight_null_address_is_the_subscriber() {
    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Operator, Some(PEER));
    add2(&mut p, &mut dev, g, destination("", 40_000)).unwrap();
    set_gain(&mut p, &mut dev, g, 1.0);
    let got = datagrams(&mut dev);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].to, SocketAddr::new(PEER.ip(), 40_000));

    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Viewer, Some(PEER));
    add2(&mut p, &mut dev, g, Vec::new()).unwrap();
    let mut q = connect(&mut dev, Role::Operator, None);
    set_gain(&mut q, &mut dev, g, 2.0);
    let got = datagrams(&mut dev);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].to, PEER);
}

/// AES70-3-2024 8.1.1: IPv6 destinations, bare or in brackets.
#[test]
fn lightweight_ipv6_destination() {
    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Admin, Some(PEER));
    add2(&mut p, &mut dev, g, destination("[2001:db8::5]", 50_000)).unwrap();
    set_gain(&mut p, &mut dev, g, 1.0);
    let got = datagrams(&mut dev);
    let ip = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 5));
    assert_eq!(got[0].to, SocketAddr::new(ip, 50_000));
}

/// AES70-3-2024 8.4.3.1.3 allows a multicast destination.
#[test]
fn lightweight_multicast_destination() {
    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Admin, Some(PEER));
    add2(&mut p, &mut dev, g, destination("239.255.70.3", 50_001)).unwrap();
    set_gain(&mut p, &mut dev, g, 1.0);
    let got = datagrams(&mut dev);
    assert_eq!(got[0].to.ip(), IpAddr::V4(Ipv4Addr::new(239, 255, 70, 3)));
}

/// AES70-3-2024 8.1.1 gives the blob's layout: one that does not decode
/// answers BadFormat (the model's status for a parameter in an invalid
/// format); a port of 0, or a null address from a session with no address,
/// ParameterError. Nothing is subscribed.
#[test]
fn lightweight_bad_destinations() {
    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Operator, Some(PEER));
    let bad_format = [
        vec![0u8, 1],                                         // a string with no bytes
        destination("not an address", 50_000),                // not an IP address
        destination("0.0.0.0", 50_000),                       // unspecified
        [destination("192.0.2.1", 50_000), vec![0]].concat(), // bytes after the port
        destination("192.0.2.1", 50_000)[..10].to_vec(),      // no port
    ];
    for to in bad_format {
        assert_eq!(
            add2(&mut p, &mut dev, g, to.clone()),
            Err(OcaStatus::BadFormat),
            "{to:?}"
        );
    }
    assert_eq!(
        add2(&mut p, &mut dev, g, destination("192.0.2.1", 0)),
        Err(OcaStatus::ParameterError)
    );
    let mut nowhere = connect(&mut dev, Role::Operator, None);
    assert_eq!(
        add2(&mut nowhere, &mut dev, g, destination("", 50_000)),
        Err(OcaStatus::ParameterError)
    );
    assert_eq!(
        add2(&mut nowhere, &mut dev, g, Vec::new()),
        Err(OcaStatus::ParameterError)
    );
    set_gain(&mut p, &mut dev, g, 1.0);
    assert!(datagrams(&mut dev).is_empty());
    assert_eq!(dev.subscriptions_held(p.session()), 0);
}

/// A viewer, or an operator, may aim Lightweight notifications only at
/// itself, or the device becomes a reflector (the read-only rule of
/// `is_read`); another host or a group takes an administrator.
#[test]
fn lightweight_viewer_only_to_itself() {
    let (mut dev, g) = device();
    let mut o = connect(&mut dev, Role::Operator, Some(PEER));
    assert_eq!(
        add2(&mut o, &mut dev, g, destination("198.51.100.7", 50_000)),
        Err(OcaStatus::PermissionDenied)
    );
    assert_eq!(
        add2(&mut o, &mut dev, g, destination("239.255.70.3", 50_000)),
        Err(OcaStatus::PermissionDenied)
    );
    add2(&mut o, &mut dev, g, destination("192.0.2.10", 50_000)).unwrap();
    let (mut dev, g) = device();
    let mut v = connect(&mut dev, Role::Viewer, Some(PEER));
    assert_eq!(
        add2(&mut v, &mut dev, g, destination("198.51.100.7", 50_000)),
        Err(OcaStatus::PermissionDenied)
    );
    assert_eq!(
        add2(&mut v, &mut dev, g, destination("239.255.70.3", 50_000)),
        Err(OcaStatus::PermissionDenied)
    );
    add2(&mut v, &mut dev, g, destination("192.0.2.10", 50_000)).unwrap();
    let mut anon = connect(&mut dev, Role::Viewer, None);
    assert_eq!(
        add2(&mut anon, &mut dev, g, destination("192.0.2.10", 50_000)),
        Err(OcaStatus::PermissionDenied)
    );
}

/// AES70-1-2024 9.2.2: both modes on one session, and old-style
/// subscriptions too; removing one ends its datagrams; closing the session
/// ends them all.
#[test]
fn lightweight_with_normal_and_old_style() {
    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Operator, Some(PEER));
    // New style, Normal, over the session.
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
            &(
                g,
                OcaPropertyID {
                    def_level: 4,
                    property_index: 1,
                },
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    // Old style, Lightweight.
    let subscriber = OcaMethod {
        o_no: 55,
        method_id: OcaMethodID {
            def_level: 1,
            method_index: 1,
        },
    };
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION,
            &(
                changed(g),
                subscriber.clone(),
                vec![9u8, 9],
                LIGHTWEIGHT,
                destination("", 40_001),
            ),
        )
        .unwrap();
    set_gain(&mut p, &mut dev, g, 4.0);
    assert_eq!(p.take_notifications().len(), 1, "the Normal one");
    let got = datagrams(&mut dev);
    assert_eq!(got.len(), 1);
    let Pdu::Notifications1(ns) = decode_pdu(&got[0].bytes).unwrap().pdu else {
        panic!("not an old-style notification");
    };
    assert_eq!(ns[0].target, 55);
    assert_eq!(ns[0].context, [9, 9]);

    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION,
            &(changed(g), subscriber),
        )
        .unwrap();
    set_gain(&mut p, &mut dev, g, 5.0);
    assert!(datagrams(&mut dev).is_empty());

    add2(&mut p, &mut dev, g, destination("", 40_002)).unwrap();
    dev.disconnect(p.session());
    // Its end is announced (AES70-3-2024 6.2.4.7; `tests/exceptions.rs`).
    let got = datagrams(&mut dev);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].to, SocketAddr::new(PEER.ip(), 40_002));
    let Pdu::Notifications2(ns) = decode_pdu(&got[0].bytes).unwrap().pdu else {
        panic!("not a new-style notification");
    };
    assert!(ns.len() == 1 && ns[0].exception && ns[0].emitter == g);
    let mut q = connect(&mut dev, Role::Operator, None);
    set_gain(&mut q, &mut dev, g, 6.0);
    assert!(datagrams(&mut dev).is_empty(), "ended with the session");
}

/// Datagrams wait outside every session's queue, at most
/// `max_queued_bytes` of them; past that they are dropped and counted,
/// and no session is closed for it.
#[test]
fn lightweight_waiting_is_bounded() {
    let mut limits = Limits::default();
    limits.max_queued_bytes = 200;
    let (mut dev, g) = device_with(limits);
    let mut p = connect(&mut dev, Role::Operator, Some(PEER));
    add2(&mut p, &mut dev, g, destination("", 40_000)).unwrap();
    for i in 0..20 {
        set_gain(&mut p, &mut dev, g, i as f32);
    }
    assert!(dev.is_open(p.session()));
    let got = datagrams(&mut dev);
    let bytes: usize = got.iter().map(|d| d.bytes.len()).sum();
    assert!(bytes <= 200, "{bytes}");
    assert!(!got.is_empty());
    assert_eq!(dev.dropped_datagrams(), 20 - got.len() as u64);
    // Taken: room again.
    set_gain(&mut p, &mut dev, g, 1.0);
    assert_eq!(datagrams(&mut dev).len(), 1);
}

/// Re-adding a subscription held gives it the new delivery: one
/// subscription, never two.
#[test]
fn lightweight_readd_moves_delivery() {
    let (mut dev, g) = device();
    let mut p = connect(&mut dev, Role::Operator, Some(PEER));
    add2(&mut p, &mut dev, g, destination("", 40_000)).unwrap();
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(changed(g), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    assert_eq!(dev.subscriptions_held(p.session()), 1);
    set_gain(&mut p, &mut dev, g, 1.0);
    assert!(datagrams(&mut dev).is_empty());
    assert_eq!(p.take_notifications().len(), 1);
}

/// AES70-3-2024 8.4.3.1.3: a subscriber at an IPv6 link-local address is
/// reached at it, its scope kept (an address with no scope reaches no
/// link).
#[test]
fn lightweight_to_a_link_local_subscriber_keeps_its_scope() {
    use std::net::SocketAddrV6;
    let link_local = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 5);
    let peer = SocketAddr::V6(SocketAddrV6::new(link_local, 50_123, 0, 3));
    for to in [
        Vec::new(),
        destination("", 40_000),
        destination("fe80::5", 40_000),
    ] {
        let (mut dev, g) = device();
        let mut p = connect(&mut dev, Role::Viewer, Some(peer));
        add2(&mut p, &mut dev, g, to.clone()).unwrap();
        let mut q = connect(&mut dev, Role::Operator, None);
        set_gain(&mut q, &mut dev, g, 2.0);
        let got = datagrams(&mut dev);
        assert_eq!(got.len(), 1, "{to:?}");
        let SocketAddr::V6(v6) = got[0].to else {
            panic!("not IPv6")
        };
        assert_eq!((*v6.ip(), v6.scope_id()), (link_local, 3), "{to:?}");
    }
}

/// Datagrams are in clear, so a session over the secure transport has none
/// (AES70-3-2024 8.4.3.2.4 calls them a loophole there).
#[test]
fn lightweight_is_refused_on_a_secure_session() {
    let (mut dev, g) = device();
    for via in [Via::Tls, Via::WebSocketTls] {
        let grant = Grant::new(Principal::anonymous(), Role::Admin, via).with_peer(PEER);
        let mut p = Peer::connect_as(&mut dev, grant);
        assert_eq!(
            add2(&mut p, &mut dev, g, destination("192.0.2.10", 50_000)),
            Err(OcaStatus::NotImplemented)
        );
    }
}
