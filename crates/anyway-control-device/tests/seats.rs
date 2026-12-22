// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Who may hold how many seats (system review 2026-12-22, finding 4): one
//! address cannot hold every session, and by default a seat is kept for
//! an admin.

use anyway_control_device::testing::Peer;
use anyway_control_device::{Device, DeviceInfo, Grant, Limits, Principal, Role, Via};
use anyway_control_ocp1::KeepAlive;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

fn from(host: u8, port: u16, role: Role) -> Grant {
    let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, host));
    Grant::new(Principal::anonymous(), role, Via::Tcp).with_peer(SocketAddr::new(ip, port))
}

/// Review finding 4: one peer that opens every session it can and sends a
/// keep-alive each second holds, with the default limits, 4 seats, not all
/// 16; a newcomer from another address is admitted on every try for an
/// hour, and the peer's own fifth session is refused.
#[test]
fn review_4_one_address_cannot_hold_every_seat() {
    let limits = Limits::default();
    assert_eq!(limits.max_sessions_per_address, Some(4));
    let mut dev = Device::new(DeviceInfo::default(), limits.clone());
    let mut hog = Vec::new();
    for port in 0..limits.max_sessions as u16 {
        if let Some(a) = dev.connect_as(0, from(66, 50_000 + port, Role::Operator)) {
            assert!(a.evicted.is_none());
            let mut p = Peer::adopt(a.session);
            p.keep_alive(&mut dev, KeepAlive::Seconds(1));
            hog.push(p);
        }
    }
    assert_eq!(hog.len(), 4, "sessions one address holds");
    let (mut now, mut refused) = (0u64, 0);
    for _ in 0..3600 {
        now += 1000;
        dev.handle_timeout(now);
        for p in &mut hog {
            p.now = now;
            p.keep_alive(&mut dev, KeepAlive::Seconds(1));
        }
        assert!(
            dev.connect_as(now, from(66, 40_000, Role::Operator))
                .is_none(),
            "the address got a fifth session"
        );
        match dev.connect_as(now, from(7, 40_000, Role::Operator)) {
            Some(a) => dev.disconnect(a.session),
            None => refused += 1,
        }
    }
    assert_eq!(refused, 0, "newcomer refused {refused} of 3600 tries");
    assert_eq!(dev.sessions_open(), 4);
}

/// An address at its limit whose sessions are dead (no heartbeat, silent
/// past `min_idle_evict_ms`: a controller that crashed and comes back) is
/// not locked out by them: the newcomer takes the place of the one silent
/// longest. Other addresses' sessions are never closed for it.
#[test]
fn review_4_an_address_at_its_limit_replaces_its_own_dead_session() {
    let mut limits = Limits::default();
    limits.max_sessions_per_address = Some(2);
    limits.min_idle_evict_ms = 30_000;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let other = dev
        .connect_as(0, from(7, 1, Role::Operator))
        .unwrap()
        .session;
    let first = dev
        .connect_as(10, from(66, 1, Role::Operator))
        .unwrap()
        .session;
    let second = dev
        .connect_as(20, from(66, 2, Role::Operator))
        .unwrap()
        .session;
    // Too soon: refused, and nobody is closed.
    assert!(dev
        .connect_as(29_000, from(66, 3, Role::Operator))
        .is_none());
    assert!(dev.is_open(first) && dev.is_open(second) && dev.is_open(other));
    let third = dev.connect_as(31_000, from(66, 3, Role::Operator)).unwrap();
    assert_eq!(third.evicted, Some(first));
    assert!(dev.is_open(second) && dev.is_open(other));
}

/// The limit is per address: IPv4-mapped IPv6 is the IPv4 address;
/// loopback (a proxy or forward on this machine, behind which many
/// controllers may be) and a grant with no address are not counted; and
/// `None` turns it off.
#[test]
fn review_4_what_the_address_limit_counts() {
    let mut limits = Limits::default();
    limits.max_sessions_per_address = Some(1);
    limits.admin_seats = 0;
    let mut dev = Device::new(DeviceInfo::default(), limits.clone());
    assert!(dev.connect_as(0, from(66, 1, Role::Operator)).is_some());
    let mapped = SocketAddr::new(IpAddr::V6(Ipv4Addr::new(192, 0, 2, 66).to_ipv6_mapped()), 9);
    let grant = Grant::new(Principal::anonymous(), Role::Operator, Via::Tcp).with_peer(mapped);
    assert!(
        dev.connect_as(0, grant).is_none(),
        "the mapped form is the same address"
    );
    for port in 0..3 {
        let local = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port);
        let grant = Grant::new(Principal::anonymous(), Role::Operator, Via::Tcp).with_peer(local);
        assert!(
            dev.connect_as(0, grant).is_some(),
            "loopback is not counted"
        );
        let grant = Grant::new(Principal::anonymous(), Role::Operator, Via::Tcp);
        assert!(
            dev.connect_as(0, grant).is_some(),
            "no address is not counted"
        );
    }

    limits.max_sessions_per_address = None;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    for port in 0..16 {
        assert!(dev.connect_as(0, from(66, port, Role::Operator)).is_some());
    }
}

/// Review finding 4: by default one seat is kept for an admin, so viewers
/// and operators cannot fill a device against its administrator; and the
/// seats kept never include the last one, so a device of one session
/// still serves whoever comes.
#[test]
fn review_4_a_seat_is_kept_for_an_admin_by_default() {
    let limits = Limits::default();
    assert_eq!(limits.admin_seats, 1);
    let mut dev = Device::new(DeviceInfo::default(), limits.clone());
    let mut open = 0;
    for host in 0..limits.max_sessions as u8 {
        let a = dev.connect_as(0, from(host, 1, Role::Operator));
        if let Some(a) = a {
            let mut p = Peer::adopt(a.session);
            p.keep_alive(&mut dev, KeepAlive::Seconds(1));
            open += 1;
        }
    }
    assert_eq!(open, limits.max_sessions - 1, "operators admitted");
    assert!(dev.connect_as(0, from(200, 1, Role::Admin)).is_some());

    let mut one = Limits::default();
    one.max_sessions = 1;
    let mut dev = Device::new(DeviceInfo::default(), one);
    assert!(
        dev.connect_as(0, from(1, 1, Role::Operator)).is_some(),
        "the only seat is anyone's"
    );
}
