// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Registries that are found: where they may be, and a laptop that goes from
//! one network to another.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyway_control_nmos::controller::announced::{Announcement, Offer, KEPT_FOR};
use anyway_control_nmos::controller::registries::{
    is_private, Host, Registries, Way, MAX_REMEMBERED,
};
use anyway_control_nmos::controller::sources::NotUsed;

#[path = "support/seeds.rs"]
mod random;
use random::seeds;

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

fn listed(b: &Registries) -> Vec<(SocketAddr, Option<NotUsed>)> {
    // (Long after anything answered.)
    listed_at(b, s(1_000_000))
}

fn listed_at(b: &Registries, now: Duration) -> Vec<(SocketAddr, Option<NotUsed>)> {
    let all = b.list(now).into_iter();
    all.map(|f| {
        assert!(!f.named);
        (f.addr.addr, f.not_used)
    })
    .collect()
}

const SERVER: Way = Way::DnsServer(SocketAddr::new(
    IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
    53,
));
fn key(name: &str, interface: u32) -> String {
    format!("{name}\n{interface}")
}

fn with_priority(label: &str, addresses: &[SocketAddr], priority: u32) -> Announcement {
    let mut said = said(label, addresses);
    said.offer.priority = priority;
    said
}

fn ranked(b: &Registries, now: Duration) -> Vec<(SocketAddr, u32)> {
    let all = b.list(now).into_iter();
    all.map(|f| (f.addr.addr, f.priority)).collect()
}

const NOBODY: fn(SocketAddr) -> bool = |_| false;
const ALL: fn(SocketAddr) -> bool = |_| true;
const ELSEWHERE: Option<NotUsed> = Some(NotUsed::AnotherNetwork);

#[test]
fn a_laptop_goes_from_the_studio_to_a_hotel_and_back() {
    let mut b = Registries::default();
    b.found(s(1), "hall", SERVER, said("Hall", &[at(1)]));
    b.review(s(2), &|a| a == at(1));
    assert_eq!(listed(&b), [(at(1), None)]);
    assert_eq!(b.host(at(1).ip()), Host::ByDns);
    assert_eq!(b.unconfirmed_since(at(1)), None);
    // The studio's DNS server is out: nothing changes, but that it is not
    // confirmed. New connections may be made, for hours.
    b.in_doubt(s(100), "hall");
    b.review(s(90_000), &NOBODY);
    assert_eq!(listed(&b), [(at(1), None)]);
    assert_eq!(b.host(at(1).ip()), Host::ByDns);
    assert_eq!(b.unconfirmed_since(at(1)), Some(s(100)));
    b.found(s(90_001), "hall", SERVER, said("Hall", &[at(1)]));

    // The hotel. While the old connection lasts it goes on, and no new one
    // is made; then it is only shown.
    b.review(s(90_002), &|a| a == at(1));
    b.moved(s(90_003), &NOBODY, &ALL);
    assert_eq!(listed(&b), [(at(1), None)]);
    assert_eq!(b.host(at(1).ip()), Host::Elsewhere);
    assert_eq!(b.unconfirmed_since(at(1)), Some(s(90_003)));
    b.review(s(90_040), &NOBODY);
    assert_eq!(listed(&b), [(at(1), ELSEWHERE)]);
    // Where this computer has lost its address, it does not go on: not even
    // for the seconds in which it still seems to answer.
    let mut c = Registries::default();
    c.found(s(1), "hall", SERVER, said("Hall", &[at(1)]));
    c.review(s(2), &|a| a == at(1));
    c.moved(s(3), &NOBODY, &NOBODY);
    assert_eq!(listed(&c), [(at(1), ELSEWHERE)]);
    c.review(s(4), &|a| a == at(1));
    assert_eq!(listed(&c), [(at(1), ELSEWHERE)]);
    // Let in, its answers count again.
    assert!(c.let_in(at(1)));
    c.review(s(5), &|a| a == at(1));
    c.moved(s(6), &NOBODY, &ALL);
    assert_eq!(listed(&c), [(at(1), None)]);
    assert_eq!(b.host(at(1).ip()), Host::Elsewhere);
    assert_eq!(b.label(at(1)), Some("Hall"));
    assert_eq!(b.way(at(1)), Some(SERVER));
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
    assert_eq!(b.host(at(1).ip()), Host::ByDns);
    b.moved(s(200_010), &NOBODY, &ALL);
    assert_eq!(listed(&b), [(at(1), ELSEWHERE), (at(2), ELSEWHERE)]);
    // Back. The same address is no proof that this is the studio: it is not
    // called before the server has named it again.
    b.moved(s(200_020), &NOBODY, &ALL);
    assert_eq!(b.host(at(1).ip()), Host::Elsewhere);
    b.found(s(200_021), "hall", SERVER, said("Hall", &[at(1)]));
    assert_eq!(listed(&b), [(at(1), None), (at(2), ELSEWHERE)]);
    assert_eq!(b.host(at(1).ip()), Host::ByDns);
    // The studio's own server says that it is gone.
    b.lost(s(200_030), "hall");
    b.review(s(200_031), &NOBODY);
    assert_eq!(listed(&b), [(at(2), ELSEWHERE)]);
    assert_eq!(b.host(at(1).ip()), Host::Unknown);
}

#[test]
fn the_new_networks_own_word_counts() {
    // The same address there is another registry's; and the very same one is
    // reached through a VPN.
    let mut b = Registries::default();
    b.moved(s(0), &NOBODY, &ALL);
    b.found(s(1), "hall.studio", SERVER, said("Hall", &[at(1), at(2)]));
    b.moved(s(2), &NOBODY, &ALL);
    b.found(s(3), "desk.van", SERVER, said("Desk", &[at(1)]));
    assert_eq!(listed(&b), [(at(1), None), (at(2), ELSEWHERE)]);
    assert_eq!(b.host(at(1).ip()), Host::ByDns);
    assert_eq!(b.host(at(2).ip()), Host::Elsewhere);
    b.found(s(4), "hall.studio", SERVER, said("Hall", &[at(1), at(2)]));
    assert_eq!(listed(&b), [(at(1), None), (at(2), None)]);
    assert_eq!(b.not_the_same(at(1), &[at(2), at(3)]), [at(3)]);
    // A person's word is on the one address that was given.
    b.moved(s(5), &NOBODY, &ALL);
    assert!(b.let_in(at(2)));
    assert_eq!(listed(&b), [(at(1), ELSEWHERE), (at(2), None)]);
    assert_eq!(b.host(at(1).ip()), Host::Elsewhere);
    assert_eq!(b.host(at(2).ip()), Host::ByDns);
}

#[test]
fn what_answers_is_not_taken_away_and_what_is_kept_is_bounded() {
    let mut b = Registries::default();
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
    assert_eq!(listed_at(&b, s(5_002)), [(at(1), None)]);
    b.review(s(5_002), &NOBODY);
    assert_eq!(listed(&b), [(at(1), Some(NotUsed::SignIn))]);
    b.lost(s(5_003), "hall");
    b.review(s(5_000) + KEPT_FOR, &NOBODY);
    assert_eq!(listed(&b), []);

    b.found(s(6_000), "good", SERVER, said("", &[at(1)]));
    b.moved(s(6_001), &NOBODY, &ALL);
    b.review(s(6_002), &|a| a == at(1));
    for n in 0..200u8 {
        b.found(s(7_000), &n.to_string(), SERVER, said("", &[at(n.max(2))]));
        b.in_doubt(s(7_000), &n.to_string());
    }
    let all = listed(&b);
    assert!(all.len() <= MAX_REMEMBERED && all.contains(&(at(1), None)));
}

#[test]
fn many_that_say_they_moved_do_not_push_out_the_one_that_answers() {
    // Found by the fuzzer: the one in use, and more than are remembered that
    // were found later or have a name further on. When a link of this
    // computer changes none of them is confirmed any more, and those longest
    // ago went: also the one that answered a second before.
    let mut b = Registries::default();
    b.found(s(1), "a", SERVER, said("Hall", &[at(1)]));
    b.review(s(2), &|a| a == at(1));
    for n in 0..100u8 {
        b.found(s(2), &format!("b{n}"), SERVER, said("", &[at(n + 2)]));
    }
    // (Its address is led to by the same link; the connection is cut.)
    b.moved(s(3), &ALL, &NOBODY);
    let all = listed(&b);
    assert_eq!(all.len(), MAX_REMEMBERED);
    assert!(all.contains(&(at(1), None)), "it is taken away");

    // Nor does somebody who announces a better one at its address, which goes
    // elsewhere before it ever answered.
    let mut b = Registries::default();
    b.found(s(1), "a", SERVER, said("Hall", &[at(1)]));
    b.review(s(2), &|a| a == at(1));
    b.found(s(2), "better", SERVER, with_priority("", &[at(1)], 0));
    for n in 0..100u8 {
        b.found(s(2), &format!("b{n}"), SERVER, said("", &[at(n + 2)]));
    }
    b.moved(s(3), &ALL, &NOBODY);
    b.found(s(3), "better", SERVER, with_priority("", &[at(150)], 0));
    assert!(listed(&b).contains(&(at(1), None)), "it is taken away");

    // One that is announced at one address after another is the same one:
    // what it leaves behind at each is no reason to forget another.
    let mut b = Registries::default();
    b.found(s(1), "a", SERVER, said("Hall", &[at(1)]));
    b.review(s(2), &|a| a == at(1));
    b.in_doubt(s(2), "a");
    for n in 0..200u64 {
        let one = [at(2), at(3)][n as usize % 2];
        b.found(s(3), "b", SERVER, said("", &[one]));
        b.review(s(3), &|a| a == at(2) || a == at(3));
    }
    assert!(listed(&b).contains(&(at(1), None)), "it is taken away");
}

#[test]
fn a_public_address_is_a_persons_to_name() {
    let public: SocketAddr = "192.0.2.7:8010".parse().unwrap();
    let mut b = Registries::default();
    b.found(s(1), "hall", SERVER, said("Hall", &[public, at(1)]));
    let not = Some(NotUsed::NotPrivate);
    assert_eq!(listed(&b), [(at(1), None), (public, not)]);
    assert_eq!(b.host(public.ip()), Host::Here, "no more than any other");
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

#[test]
fn one_that_announces_itself_is_held_to_the_same() {
    // The same laptop, and a registry on the studio's own switch.
    let mut b = Registries::default();
    b.moved(s(0), &NOBODY, &ALL);
    b.found(s(1), "hall", Way::Multicast, said("Hall", &[at(1)]));
    assert_eq!(
        (b.host(at(1).ip()), b.way(at(1))),
        (Host::Here, Some(Way::Multicast))
    );
    b.review(s(2), &|a| a == at(1));
    // The cable was out for a moment, and the address is the same again: that
    // is no proof. It goes on when it announces itself again.
    b.moved(s(3), &NOBODY, &NOBODY);
    assert_eq!(b.host(at(1).ip()), Host::Elsewhere);
    b.moved(s(4), &NOBODY, &NOBODY);
    b.review(s(5), &|a| a == at(1));
    assert_eq!(
        (listed(&b), b.host(at(1).ip())),
        (vec![(at(1), ELSEWHERE)], Host::Elsewhere)
    );
    b.found(s(6), "hall", Way::Multicast, said("Hall", &[at(1)]));
    b.review(s(7), &|a| a == at(1));
    assert_eq!(
        (listed(&b), b.host(at(1).ip())),
        (vec![(at(1), None)], Host::Here)
    );
    assert_eq!(b.unconfirmed_since(at(1)), None);

    // The hotel: its goodbye, or an interface that went, is no word on it.
    b.moved(s(10), &NOBODY, &NOBODY);
    b.lost(s(10), "hall");
    b.lost_all(s(11), |way| way == Way::Multicast);
    b.review(s(12), &|a| a == at(1));
    b.review(s(9_000), &NOBODY);
    assert_eq!(listed(&b), [(at(1), ELSEWHERE)]);
    assert_eq!(b.unconfirmed_since(at(1)), Some(s(10)));
    // The same address is found there, by another name: that is enough, and
    // nobody is asked.
    b.found(s(9_001), "other", Way::Multicast, said("Other", &[at(1)]));
    assert_eq!(
        (listed(&b), b.host(at(1).ip())),
        (vec![(at(1), None)], Host::Here)
    );
    b.lost(s(9_002), "other");
    b.review(s(9_003), &NOBODY);
    assert_eq!(listed(&b), [(at(1), ELSEWHERE)]);

    // Back in the studio, where it says goodbye: gone, but for the two
    // minutes that one that is started again has.
    b.moved(s(9_010), &NOBODY, &NOBODY);
    b.found(s(9_011), "hall", Way::Multicast, said("Hall", &[at(1)]));
    b.review(s(9_012), &|a| a == at(1));
    b.lost_all(s(9_013), |way| way == Way::Multicast);
    b.review(s(9_100), &NOBODY);
    assert_eq!(listed(&b), [(at(1), None)]);
    b.review(s(9_012) + KEPT_FOR, &NOBODY);
    assert_eq!(listed(&b), []);
}

#[test]
fn a_goodbye_takes_nothing_away_that_answers() {
    let mut a = Registries::default();
    a.found(
        s(1),
        &key("a", 1),
        Way::Multicast,
        with_priority("A", &[at(1)], 10),
    );
    a.found(
        s(1),
        &key("b", 1),
        Way::Multicast,
        with_priority("B", &[at(2)], 20),
    );
    a.review(s(2), &|addr| addr == at(1));
    // Both end. B was never read: it goes at once.
    a.lost(s(3), &key("a", 1));
    a.lost(s(3), &key("b", 1));
    assert_eq!(ranked(&a, s(3)), [(at(1), 10)]);
    // As long as it answers, and two minutes more.
    for t in 4..1_000 {
        a.review(s(t), &|addr| addr == at(1));
    }
    assert_eq!(a.label(at(1)), Some("A"));
    let last = s(999);
    a.review(last + KEPT_FOR - s(1), &|_| false);
    assert_eq!(ranked(&a, last + KEPT_FOR - s(1)), [(at(1), 10)]);
    a.review(last + KEPT_FOR, &|_| false);
    assert_eq!(ranked(&a, last + KEPT_FOR), []);
    // One that is announced stays, whether it answers or not.
    a.found(
        s(2_000),
        &key("a", 1),
        Way::Multicast,
        with_priority("A", &[at(1)], 11),
    );
    a.review(s(9_000), &|_| false);
    assert_eq!(ranked(&a, s(9_000)), [(at(1), 11)]);
}

#[test]
fn one_that_moved_is_at_its_new_address() {
    let mut a = Registries::default();
    a.found(
        s(1),
        &key("a", 1),
        Way::Multicast,
        with_priority("A", &[at(1)], 10),
    );
    a.review(s(2), &|_| true);
    a.found(
        s(3),
        &key("a", 1),
        Way::Multicast,
        with_priority("A", &[at(2)], 10),
    );
    assert_eq!(
        ranked(&a, s(3)),
        [(at(1), 10), (at(2), 10)],
        "the old one answered"
    );
    a.review(s(2) + KEPT_FOR, &|addr| addr == at(2));
    assert_eq!(ranked(&a, s(2) + KEPT_FOR), [(at(2), 10)]);
}

#[test]
fn nobody_can_talk_a_registry_down_by_its_address() {
    let mut a = Registries::default();
    a.found(
        s(1),
        &key("m", 1),
        Way::Multicast,
        with_priority("Real", &[at(1)], 10),
    );
    for name in ["a", "z"] {
        let mut bad = with_priority("Bad", &[at(1)], 200);
        a.found(s(1), &key(name, 1), Way::Multicast, bad.clone());
        bad.offer.not_used = Some(NotUsed::SignIn);
        bad.offer.priority = 0;
        a.found(s(1), &key(&format!("{name}2"), 1), Way::Multicast, bad);
    }
    let all = a.list(s(1));
    assert_eq!((all.len(), all[0].not_used, all[0].priority), (1, None, 10));
    assert_eq!(a.label(at(1)), Some("Real"));
}

#[test]
fn no_announcement_bars_what_answers() {
    // The review of db52fc4: a goodbye, and then its address with a
    // sign-in, dropped a live registry. The same for
    // the registry that this program is registered with.
    let live = |addr| addr == at(1);
    for (not_used, priority) in [
        (Some(NotUsed::SignIn), 10),
        (Some(NotUsed::Protocol), 10),
        (Some(NotUsed::Announcement), u32::MAX),
        (None, 100),
    ] {
        {
            let mut a = Registries::default();
            a.found(
                s(1),
                &key("a", 1),
                Way::Multicast,
                with_priority("A", &[at(1)], 10),
            );
            a.found(
                s(1),
                &key("b", 1),
                Way::Multicast,
                with_priority("B", &[at(2)], 10),
            );
            a.review(s(2), &live);
            a.lost(s(3), &key("a", 1));
            let forged = Offer { priority, not_used };
            for (name, addr) in [("a", at(1)), ("x", at(1)), ("b", at(2))] {
                let mut said = with_priority("A", &[addr], 0);
                said.offer = forged;
                a.found(s(3), &key(name, 1), Way::Multicast, said);
            }
            for t in 4..500 {
                a.review(s(t), &live);
                let one = a.list(s(t)).into_iter().find(|f| f.addr == at(1));
                let one = one.unwrap();
                assert_eq!((one.not_used, one.priority), (None, 10));
            }
            // Of the one that does not answer it counts.
            let other = a.list(s(499))[1];
            assert_eq!((other.not_used, other.priority), (not_used, priority));
            // It answers no more: then it was true, or it is gone.
            a.review(s(499) + KEPT_FOR, &|_| false);
            let one = a.list(s(499) + KEPT_FOR)[0];
            assert_eq!((one.not_used, one.priority), (not_used, priority));
        }
    }
}

#[test]
fn one_registry_at_two_addresses_is_not_two() {
    let mut a = Registries::default();
    // On two networks, each with its own address; and one at two on one.
    a.found(
        s(1),
        &key("a", 1),
        Way::Multicast,
        with_priority("A", &[at(1)], 10),
    );
    a.found(
        s(1),
        &key("a", 2),
        Way::Multicast,
        with_priority("A", &[at(2)], 10),
    );
    a.found(
        s(1),
        &key("b", 1),
        Way::Multicast,
        with_priority("B", &[at(3), at(4)], 10),
    );
    let all: Vec<SocketAddr> = ranked(&a, s(1)).iter().map(|(addr, _)| *addr).collect();
    assert_eq!(all, [at(1), at(2), at(3), at(4)]);
    assert_eq!(a.not_the_same(at(1), &all[1..]), [at(3), at(4)]);
    assert_eq!(
        a.not_the_same(at(3), &[at(1), at(2), at(4)]),
        [at(1), at(2)]
    );
}

#[test]
fn of_two_at_one_address_the_better_word_counts() {
    let public: SocketAddr = "192.0.2.7:8010".parse().unwrap();
    let with = |priority, not_used| {
        let mut a = said("", &[public]);
        a.offer = Offer { priority, not_used };
        a
    };
    let one = |b: &Registries| {
        let all = b.list(s(9_000));
        assert_eq!(all.len(), 1);
        (all[0].by_dns, all[0].priority, all[0].not_used)
    };
    let mut b = Registries::default();
    // On a site whose own subnet is of public addresses it announces
    // itself, and is used.
    b.found(s(1), "a", Way::Multicast, with(20, None));
    assert_eq!(one(&b), (false, 20, None));
    b.found(
        s(1),
        "forged",
        Way::Multicast,
        with(0, Some(NotUsed::SignIn)),
    );
    b.found(s(1), "b", Way::Multicast, with(10, None));
    assert_eq!(one(&b), (false, 10, None));
    // That a DNS server names it, too, takes nothing away.
    b.found(s(2), "c", SERVER, with(0, None));
    assert_eq!(one(&b), (false, 10, None));
}

#[test]
fn of_two_words_that_count_the_same_the_name_and_the_reason_are_of_one() {
    let with = |label: &str, not_used| {
        let mut a = with_priority(label, &[at(1)], 10);
        a.offer.not_used = Some(not_used);
        a
    };
    let mut b = Registries::default();
    b.found(s(1), "a", Way::Multicast, with("One", NotUsed::SignIn));
    b.found(s(1), "b", Way::Multicast, with("Two", NotUsed::Protocol));
    assert_eq!(b.label(at(1)), Some("One"));
    assert_eq!(listed(&b), [(at(1), Some(NotUsed::SignIn))]);
}

/// Whatever is found, lost, doubted, let in and answered while this computer
/// goes from network to network: a host is called only where it was found or
/// let in, what is said of the list and of a host agrees, and what is kept
/// is bounded.
#[test]
fn whatever_happens_nobody_is_called_in_another_network() {
    for seed in seeds(1, 300) {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut below = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 20) % n
        };
        let mut b = Registries::default();
        let (mut now, mut here) = (s(1), 0u64);
        // Those found or let in since the link that leads to them was lost, by
        // a reading of our own.
        let mut good: std::collections::BTreeSet<u8> = Default::default();
        let mut live: Option<u8> = None;
        for _ in 0..400 {
            now += [Duration::ZERO, s(1), s(30), s(500)][below(4) as usize];
            let n = below(6) as u8 + 1;
            // (A name has one address, and an address several names.)
            let name = format!("{} {}", n, below(3));
            let way = [SERVER, Way::Multicast][below(2) as usize];
            match below(9) {
                0 => {
                    here += 1;
                    let (leads, goes_on) = (below(64), below(64));
                    let of = |some: u64, a: SocketAddr| {
                        (1..=6).any(|n| a == at(n) && some >> (n - 1) & 1 == 1)
                    };
                    b.moved(now, &|a| of(leads, a), &|a| of(goes_on, a));
                    good.retain(|n| of(leads, at(*n)));
                    let last = live.is_some_and(|n| of(goes_on, at(n)));
                    live = live.filter(|_| last);
                }
                1 | 2 => {
                    b.found(now, &name, way, said("", &[at(n)]));
                    good.insert(n);
                }
                3 => b.lost(now, &name),
                4 => b.in_doubt(now, &name),
                5 => b.lost_all(now, |w| w == way),
                6 if b.let_in(at(n)) => {
                    good.insert(n);
                }
                // (It answers only where it may be called.)
                7 if b.host(at(n).ip()) >= Host::Here => live = Some(n),
                _ => live = None,
            }
            b.review(now, &|a| live.is_some_and(|n| a == at(n)));
            let list = b.list(now);
            for n in 1..=6 {
                let host = b.host(at(n).ip());
                let may = good.contains(&n);
                assert!(
                    host < Host::Here || may,
                    "seed {seed}: {n} after {here} moves"
                );
                let row = list.iter().find(|f| f.addr == at(n));
                assert_eq!(row.is_some(), host != Host::Unknown, "seed {seed}");
                if let Some(row) = row {
                    let elsewhere = row.not_used == Some(NotUsed::AnotherNetwork);
                    let goes_on = host == Host::Elsewhere && live == Some(n);
                    assert_eq!(
                        elsewhere,
                        host == Host::Elsewhere && !goes_on,
                        "seed {seed}"
                    );
                    assert!(b.way(at(n)).is_some());
                }
            }
            if let Some(n) = live {
                assert!(list.iter().any(|f| f.addr == at(n) && f.not_used.is_none()));
            }
            assert!(list.len() <= 6);
        }
    }
}

#[test]
fn a_server_that_says_for_development_takes_away_none_that_is_in_use() {
    let mut b = Registries::default();
    b.found(s(1), "hall\n2", Way::Multicast, said("Hall", &[at(1)]));
    b.review(s(2), &|a| a == at(1));
    b.found(s(3), "hall", SERVER, with_priority("Test", &[at(1)], 100));
    assert_eq!(ranked(&b, s(4)), [(at(1), 10)]);
    assert_eq!(b.label(at(1)), Some("Hall"));
    // Of two that can be used the server's word counts.
    b.found(s(5), "hall", SERVER, with_priority("Hall", &[at(1)], 50));
    assert_eq!(ranked(&b, s(6)), [(at(1), 50)]);
}

#[test]
fn what_happens_to_another_link_counts_for_nothing() {
    // One by each of two links, and Wi-Fi goes: it led to the second.
    let mut b = Registries::default();
    b.found(s(1), "hall", SERVER, said("Hall", &[at(1)]));
    b.found(s(1), "room", Way::Multicast, said("Room", &[at(2)]));
    b.review(s(2), &|a| a == at(1));
    let cable = |a: SocketAddr| a == at(1);
    b.moved(s(3), &cable, &cable);
    // It is in use, and may be called, though the DNS server is silent now.
    assert_eq!(listed(&b), [(at(1), None), (at(2), ELSEWHERE)]);
    assert_eq!(b.host(at(1).ip()), Host::ByDns);
    assert_eq!(b.host(at(2).ip()), Host::Elsewhere);
    assert_eq!(b.unconfirmed_since(at(1)), Some(s(3)));
    b.review(s(90_000), &NOBODY);
    assert_eq!(b.host(at(1).ip()), Host::ByDns);
    // A VPN takes the way there, and the connection goes on by its own link.
    b.review(s(90_001), &cable);
    b.moved(s(90_002), &NOBODY, &cable);
    assert_eq!(listed(&b)[0], (at(1), None));
    assert_eq!(b.host(at(1).ip()), Host::Elsewhere);
    b.review(s(90_100), &NOBODY);
    assert_eq!(listed(&b)[0], (at(1), ELSEWHERE));
}

#[test]
fn a_connection_that_went_is_not_believed_for_another_address() {
    let mut b = Registries::default();
    b.found(s(1), "hall", SERVER, said("Hall", &[at(1), at(2)]));
    b.review(s(2), &|a| a == at(1));
    // The link to the first is lost, and with it the connection, which still
    // seems to answer.
    b.moved(s(3), &|a| a == at(2), &NOBODY);
    b.review(s(4), &|a| a == at(1));
    assert_eq!(listed(&b), [(at(1), ELSEWHERE), (at(2), None)]);
    assert_eq!(b.host(at(1).ip()), Host::Elsewhere);
}
