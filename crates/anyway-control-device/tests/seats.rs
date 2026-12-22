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
    // The seat is kept for an admin somebody chose, or one on this
    // machine: an Admin role every peer gets by default is no claim to it.
    assert!(dev.connect_as(0, from(200, 1, Role::Admin)).is_none());
    let chosen = dev.connect_as(0, from(200, 1, Role::Admin).assigned());
    dev.disconnect(chosen.expect("an assigned admin").session);
    let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1);
    let local = Grant::new(Principal::anonymous(), Role::Admin, Via::Tcp).with_peer(local);
    let local = dev.connect_as(0, local).expect("a loopback admin");
    dev.disconnect(local.session);
    let inside = Grant::new(Principal::anonymous(), Role::Admin, Via::Other);
    assert!(
        dev.connect_as(0, inside).is_some(),
        "an admin with no address"
    );

    let mut one = Limits::default();
    one.max_sessions = 1;
    let mut dev = Device::new(DeviceInfo::default(), one);
    assert!(
        dev.connect_as(0, from(1, 1, Role::Operator)).is_some(),
        "the only seat is anyone's"
    );
}

fn at(ip: IpAddr, port: u16, role: Role) -> Grant {
    Grant::new(Principal::anonymous(), role, Via::Tcp).with_peer(SocketAddr::new(ip, port))
}

/// What a host that opens every session it can from addresses `addr(0..16)`
/// (four tries each) with `role`, and sends a keep-alive on each every
/// second, holds; and of 600 tries, one a second, how many were refused to
/// an operator at another address, to an admin there that a policy chose,
/// and to an admin on loopback.
fn hog(role: Role, addr: impl Fn(u16) -> IpAddr) -> (usize, [u32; 3]) {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let mut held = Vec::new();
    for i in 0..64u16 {
        if let Some(a) = dev.connect_as(0, at(addr(i / 4), 50_000 + i, role)) {
            let mut p = Peer::adopt(a.session);
            p.keep_alive(&mut dev, KeepAlive::Seconds(1));
            held.push(p);
        }
    }
    let mut now = 0u64;
    let mut refused = [0u32; 3];
    let owner = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 200));
    for _ in 0..600 {
        now += 1000;
        dev.handle_timeout(now);
        for p in &mut held {
            p.now = now;
            p.keep_alive(&mut dev, KeepAlive::Seconds(1));
        }
        let tries = [
            at(owner, 1, Role::Operator),
            at(owner, 2, Role::Admin).assigned(),
            at(IpAddr::V4(Ipv4Addr::LOCALHOST), 3, Role::Admin),
        ];
        for (grant, refused) in tries.into_iter().zip(&mut refused) {
            match dev.connect_as(now, grant) {
                Some(a) => dev.disconnect(a.session),
                None => *refused += 1,
            }
        }
    }
    (held.len(), refused)
}

/// The review of #82, Important: one host with many IPv6 addresses in one
/// /64 (as any host on an IPv6 subnet can give itself) cannot take every
/// seat, whatever role every peer is granted by default. Each address
/// holds its four, as an IPv4 address does, and the /64 together holds the
/// table less a quarter: 12 of 16. So an honest subnet of IPv6
/// controllers is not held to four sessions, and an IPv4 newcomer, an
/// admin a policy assigned and an admin on loopback still get in on every
/// try.
#[test]
fn review2_an_ipv6_64_cannot_take_every_seat() {
    let v6 = |n: u16| IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0, 0, 0, n));
    for role in [Role::Admin, Role::Operator] {
        assert_eq!(hog(role, v6), (12, [0, 0, 0]), "{role:?}");
    }
    // Link-local addresses are one /64 too; another /64 is another.
    let local = |n: u16| IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0x200, 0, 0, n));
    assert_eq!(hog(Role::Admin, local), (12, [0, 0, 0]));
    let nets = |n: u16| IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, n, 0, 0, 0, 1));
    assert_eq!(hog(Role::Operator, nets).0, 15);
}

/// The /64 limit: by default the table less a quarter and at least 1,
/// whatever the table's size; a number when the host gives one; counted
/// apart from the limit of one address, which an IPv6 address has as an
/// IPv4 one does. At the limit a newcomer takes only the place of a dead
/// session of the same /64, and nobody else's.
#[test]
fn review2_what_the_ipv6_64_limit_counts() {
    let v6 = |net: u16, n: u16| IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, net, 0, 0, 0, n));
    let fill = |limits: Limits| -> usize {
        let mut dev = Device::new(DeviceInfo::default(), limits);
        (0..64u16)
            .filter(|&i| {
                dev.connect_as(0, at(v6(1, i), 50_000 + i, Role::Operator))
                    .is_some()
            })
            .count()
    };
    assert_eq!(fill(Limits::default()), 12);
    assert_eq!(fill(Limits::small()), 6, "8 sessions less a quarter");
    let mut one = Limits::default();
    one.max_sessions = 1;
    one.admin_seats = 0;
    assert_eq!(fill(one), 1, "at least 1");
    let mut three = Limits::default();
    three.max_sessions_per_ipv6_subnet = Some(3);
    assert_eq!(fill(three), 3);
    let mut none = Limits::default();
    none.max_sessions_per_ipv6_subnet = Some(usize::MAX);
    assert_eq!(fill(none), 15, "every seat but the admin's");

    // One IPv6 address holds four, as an IPv4 address does.
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let same: Vec<bool> = (0..5u16)
        .map(|i| {
            dev.connect_as(0, at(v6(1, 9), 50_000 + i, Role::Operator))
                .is_some()
        })
        .collect();
    assert_eq!(same, [true, true, true, true, false]);

    // At the /64's limit: only the place of its own dead session.
    let mut limits = Limits::default();
    limits.max_sessions_per_ipv6_subnet = Some(2);
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let other = dev
        .connect_as(0, at(v6(2, 1), 1, Role::Operator))
        .unwrap()
        .session;
    let first = dev
        .connect_as(1, at(v6(1, 1), 1, Role::Operator))
        .unwrap()
        .session;
    let second = dev
        .connect_as(2, at(v6(1, 2), 1, Role::Operator))
        .unwrap()
        .session;
    // Nobody is dead yet: refused, though the other /64's session is older.
    assert!(dev.connect_as(3, at(v6(1, 3), 1, Role::Operator)).is_none());
    let late = 2 + Limits::default().min_idle_evict_ms;
    let got = dev
        .connect_as(late, at(v6(1, 3), 1, Role::Operator))
        .unwrap();
    assert_eq!(got.evicted, Some(first), "its own /64's, silent longest");
    assert!(dev.is_open(other) && dev.is_open(second));
    // An IPv4-mapped address is its IPv4 address, in no /64.
    let mapped = |n: u8| IpAddr::V6(Ipv4Addr::new(192, 0, 2, n).to_ipv6_mapped());
    let mut dev = Device::new(DeviceInfo::default(), limits_with_subnet(1));
    assert!((1..=3).all(|n| dev
        .connect_as(0, at(mapped(n), 1, Role::Operator))
        .is_some()));
}

fn limits_with_subnet(n: usize) -> Limits {
    let mut limits = Limits::default();
    limits.max_sessions_per_ipv6_subnet = Some(n);
    limits
}

/// The review of #82, Important: the seat kept for an admin is not taken
/// by a peer whose Admin role is only the default every peer gets (the
/// net crate's, with no policy). A host with four IPv4 addresses, which
/// nothing tells from four hosts, fills every seat but that one: an admin
/// on loopback, or one a policy assigned, still gets in on every try. The
/// limit that stays, stated here so that a change shows: an operator
/// elsewhere is refused while such a host keeps its sessions busy; only
/// knowing who the peers are closes that.
#[test]
fn review2_a_default_admin_does_not_take_the_kept_seat() {
    let four = |n: u16| IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10 + (n % 4) as u8));
    assert_eq!(hog(Role::Admin, four), (15, [600, 0, 0]));
    assert_eq!(hog(Role::Operator, four), (15, [600, 0, 0]));
}

/// Strangers behind one address (a NAT) take its share of the seats, with
/// heartbeats, and an approved controller at the same address, of any role,
/// still gets in: its grant is assigned.
#[test]
fn strangers_at_its_address_do_not_keep_an_approved_controller_out() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    for port in 0..4 {
        let a = dev.connect_as(0, from(7, port, Role::Viewer)).unwrap();
        Peer::adopt(a.session).keep_alive(&mut dev, KeepAlive::Seconds(1));
    }
    assert!(dev.connect_as(0, from(7, 50, Role::Operator)).is_none());
    for role in [Role::Viewer, Role::Operator, Role::Admin] {
        let approved = dev.connect_as(0, from(7, 51, role).assigned());
        assert!(approved.expect("approved").evicted.is_none());
    }
}

/// One key holds `max_sessions_per_key` sessions, from whatever addresses,
/// its grant assigned or not; past it only its own dead session makes way.
#[test]
fn one_key_holds_a_few_seats() {
    let with_key = |key: u8, host: u8, port: u16| {
        let mut g = from(host, port, Role::Admin).assigned();
        g.principal.id = Some([key; 32]);
        g
    };
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let mut held = Vec::new();
    for host in 0..4 {
        let a = dev.connect_as(0, with_key(1, host, 1)).unwrap();
        let mut p = Peer::adopt(a.session);
        // The first says nothing more.
        if host > 0 {
            p.keep_alive(&mut dev, KeepAlive::Seconds(30));
        }
        held.push(a.session);
    }
    assert!(dev.connect_as(0, with_key(1, 9, 1)).is_none());
    assert!(dev.connect_as(0, with_key(2, 9, 1)).is_some());
    let late = Limits::default().min_idle_evict_ms;
    let again = dev.connect_as(late, with_key(1, 9, 2)).unwrap();
    assert_eq!(again.evicted, Some(held[0]));
}
