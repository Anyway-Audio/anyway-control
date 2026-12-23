// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Registries that DNS servers name: where they may be, and a laptop that
//! goes from one network to another.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyway_control_nmos::controller::announced::{Announcement, Offer, KEPT_FOR};
use anyway_control_nmos::controller::by_dns::{is_private, ByDns, MAX_REMEMBERED};
use anyway_control_nmos::controller::sources::NotUsed;

const fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// In a private network: 10.9.N.10.
fn at(n: u8) -> SocketAddr {
    SocketAddr::from(([10, 9, n, 10], 8010))
}

fn said(label: &str, addresses: &[SocketAddr]) -> Announcement {
    Announcement {
        label: label.into(),
        addresses: addresses.to_vec(),
        offer: Offer {
            priority: 10,
            not_used: None,
        },
    }
}

fn listed(b: &ByDns) -> Vec<(SocketAddr, Option<NotUsed>)> {
    let all = b.registries().into_iter();
    all.map(|f| {
        assert!(f.by_dns && !f.named);
        (f.addr, f.not_used)
    })
    .collect()
}

const SERVER: SocketAddr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 53);
const NOBODY: fn(SocketAddr) -> bool = |_| false;
const ELSEWHERE: Option<NotUsed> = Some(NotUsed::AnotherNetwork);

#[test]
fn a_laptop_goes_from_the_studio_to_a_hotel_and_back() {
    let mut b = ByDns::default();
    b.is_in(s(0), "studio", true);
    b.found(s(1), "hall", SERVER, said("Hall", &[at(1)]));
    b.review(s(2), &|a| a == at(1));
    assert_eq!(listed(&b), [(at(1), None)]);
    assert_eq!(b.may_call(at(1).ip()), Some(true));
    assert_eq!(b.unconfirmed_since(at(1)), None);
    // The studio's DNS server is out: nothing changes, but that it is not
    // confirmed. New connections may be made, for hours.
    b.in_doubt(s(100), "hall");
    b.review(s(90_000), &NOBODY);
    assert_eq!(listed(&b), [(at(1), None)]);
    assert_eq!(b.may_call(at(1).ip()), Some(true));
    assert_eq!(b.unconfirmed_since(at(1)), Some(s(100)));
    b.found(s(90_001), "hall", SERVER, said("Hall", &[at(1)]));

    // The hotel. While the old connection lasts it goes on, and no new one
    // is made; then it is only shown.
    b.review(s(90_002), &|a| a == at(1));
    b.is_in(s(90_003), "hotel", true);
    assert_eq!(listed(&b), [(at(1), None)]);
    assert_eq!(b.may_call(at(1).ip()), Some(false));
    assert_eq!(b.unconfirmed_since(at(1)), Some(s(90_003)));
    b.review(s(90_040), &NOBODY);
    assert_eq!(listed(&b), [(at(1), ELSEWHERE)]);
    // Where this computer has lost its address, it does not go on: not even
    // for the seconds in which it still seems to answer.
    let mut c = ByDns::default();
    c.is_in(s(0), "studio", true);
    c.found(s(1), "hall", SERVER, said("Hall", &[at(1)]));
    c.review(s(2), &|a| a == at(1));
    c.is_in(s(3), "hotel", false);
    assert_eq!(listed(&c), [(at(1), ELSEWHERE)]);
    c.review(s(4), &|a| a == at(1));
    assert_eq!(listed(&c), [(at(1), ELSEWHERE)]);
    // Let in, or back, its answers count again.
    assert!(c.let_in(at(1)));
    c.review(s(5), &|a| a == at(1));
    c.is_in(s(6), "train", true);
    assert_eq!(listed(&c), [(at(1), None)]);
    assert_eq!(b.may_call(at(1).ip()), Some(false));
    assert_eq!(b.label(at(1)), Some("Hall"));
    assert_eq!((b.server(at(1)), b.network()), (Some(SERVER), "hotel"));
    // The hotel's server knows nothing of it, or says so: that is no word
    // on the studio's.
    b.in_doubt(s(90_050), "hall");
    b.lost(s(90_050), "hall");
    b.review(s(200_000), &NOBODY);
    assert_eq!(listed(&b), [(at(1), ELSEWHERE)]);
    assert_eq!(b.unconfirmed_since(at(1)), Some(s(90_003)));

    // A person says so, for that one, in this network and in no other.
    b.found(s(200_001), "other", SERVER, said("Other", &[at(2)]));
    assert!(b.let_in(at(1)) && !b.let_in(at(7)));
    assert_eq!(listed(&b), [(at(1), None), (at(2), None)]);
    assert_eq!(b.may_call(at(1).ip()), Some(true));
    b.is_in(s(200_010), "train", true);
    assert_eq!(listed(&b), [(at(1), ELSEWHERE), (at(2), ELSEWHERE)]);
    // Back: as it was, before the server has said a word.
    b.is_in(s(200_020), "studio", true);
    assert_eq!(listed(&b), [(at(1), None), (at(2), ELSEWHERE)]);
    assert_eq!(b.may_call(at(1).ip()), Some(true));
    // The studio's own server says that it is gone.
    b.lost(s(200_030), "hall");
    b.review(s(200_031), &NOBODY);
    assert_eq!(listed(&b), [(at(2), ELSEWHERE)]);
    assert_eq!(b.may_call(at(1).ip()), None);
}

#[test]
fn the_new_networks_own_word_counts() {
    // The same address there is another registry's; and the very same one is
    // reached through a VPN.
    let mut b = ByDns::default();
    b.is_in(s(0), "studio", true);
    b.found(s(1), "hall.studio", SERVER, said("Hall", &[at(1), at(2)]));
    b.is_in(s(2), "van", true);
    b.found(s(3), "desk.van", SERVER, said("Desk", &[at(1)]));
    assert_eq!(listed(&b), [(at(1), None), (at(2), ELSEWHERE)]);
    assert_eq!(b.may_call(at(1).ip()), Some(true));
    assert_eq!(b.may_call(at(2).ip()), Some(false));
    b.found(s(4), "hall.studio", SERVER, said("Hall", &[at(1), at(2)]));
    assert_eq!(listed(&b), [(at(1), None), (at(2), None)]);
    assert_eq!(b.not_the_same(at(1), &[at(2), at(3)]), [at(3)]);
}

#[test]
fn what_answers_is_not_taken_away_and_what_is_kept_is_bounded() {
    let mut b = ByDns::default();
    b.found(s(1), "hall", SERVER, said("Hall", &[at(1)]));
    b.review(s(10), &|a| a == at(1));
    // Gone by the server's word, and it answers all the same; nor does a
    // record that says that it cannot be used count.
    b.lost(s(11), "hall");
    b.review(s(5_000), &|a| a == at(1));
    assert_eq!(listed(&b), [(at(1), None)]);
    let mut closed = said("Hall", &[at(1)]);
    closed.offer.not_used = Some(NotUsed::SignIn);
    b.found(s(5_001), "hall", SERVER, closed);
    assert_eq!(listed(&b), [(at(1), None)]);
    b.review(s(5_002), &NOBODY);
    assert_eq!(listed(&b), [(at(1), Some(NotUsed::SignIn))]);
    b.lost(s(5_003), "hall");
    b.review(s(5_000) + KEPT_FOR, &NOBODY);
    assert_eq!(listed(&b), []);

    b.found(s(6_000), "good", SERVER, said("", &[at(1)]));
    b.is_in(s(6_001), "other", true);
    b.review(s(6_002), &|a| a == at(1));
    for n in 0..200u8 {
        b.found(s(7_000), &n.to_string(), SERVER, said("", &[at(n.max(2))]));
        b.in_doubt(s(7_000), &n.to_string());
    }
    let all = listed(&b);
    assert!(all.len() <= MAX_REMEMBERED && all.contains(&(at(1), None)));
}

#[test]
fn a_public_address_is_a_persons_to_name() {
    let public: SocketAddr = "192.0.2.7:8010".parse().unwrap();
    let mut b = ByDns::default();
    b.found(s(1), "hall", SERVER, said("Hall", &[public, at(1)]));
    let not = Some(NotUsed::NotPrivate);
    assert_eq!(listed(&b), [(at(1), None), (public, not)]);
    assert_eq!(b.may_call(public.ip()), None, "no more than any other");
    for (ip, is) in [
        ("10.0.0.1", true),
        ("172.16.0.1", true),
        ("172.32.0.1", false),
        ("192.168.7.7", true),
        ("100.64.0.1", true),
        ("100.128.0.1", false),
        ("::ffff:10.0.0.1", true),
        ("fd12::1", true),
        ("fe80::1", false),
        ("127.0.0.1", false),
        ("169.254.1.1", false),
        ("2001:db8::1", false),
        ("::1", false),
    ] {
        assert_eq!(is_private(ip.parse::<IpAddr>().unwrap()), is, "{ip}");
    }
}
