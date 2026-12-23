// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What announces itself, and how long it is kept.

use std::net::SocketAddr;
use std::time::Duration;

use anyway_control_nmos::controller::announced::{
    Announced, Announcement, Key, Offer, KEPT_FOR, MAX_KEPT, TRIED_FOR,
};
use anyway_control_nmos::controller::sources::NotUsed;

const fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn at(n: u8) -> SocketAddr {
    SocketAddr::from(([192, 0, 2, n], 8010))
}

fn key(name: &str, interface: u32) -> Key {
    (name.into(), interface)
}

fn said(label: &str, addresses: &[SocketAddr], priority: u32) -> Announcement {
    Announcement {
        label: label.into(),
        addresses: addresses.to_vec(),
        offer: Offer {
            priority,
            not_used: None,
        },
    }
}

fn listed(a: &Announced) -> Vec<(SocketAddr, u32)> {
    let all = a.found_registries().into_iter();
    all.map(|f| (f.addr, f.priority)).collect()
}

#[test]
fn a_txt_record_says_whether_it_can_be_used() {
    const GOOD: [(&str, &str); 4] = [
        ("api_proto", "http"),
        ("api_ver", "v1.2,v1.3"),
        ("api_auth", "false"),
        ("pri", "10"),
    ];
    let of = |change: Option<(&str, Option<&'static str>)>| {
        Offer::of_registry(|k| match change {
            Some((key, value)) if key == k => value,
            _ => GOOD.iter().find(|(g, _)| *g == k).map(|(_, v)| *v),
        })
    };
    let not = |priority, why| Offer {
        priority,
        not_used: why,
    };
    assert_eq!(of(None), not(10, None));
    for (key, value, why) in [
        ("api_proto", Some("https"), NotUsed::Protocol),
        ("api_proto", None, NotUsed::Announcement),
        ("api_ver", Some("v1.0,v1.2"), NotUsed::Protocol),
        ("api_ver", None, NotUsed::Announcement),
        ("api_auth", Some("true"), NotUsed::SignIn),
        ("api_auth", Some("maybe"), NotUsed::Announcement),
        ("api_auth", None, NotUsed::Announcement),
    ] {
        assert_eq!(
            of(Some((key, value))),
            not(10, Some(why)),
            "{key} {value:?}"
        );
    }
    for value in [None, Some(""), Some("-1"), Some("high"), Some("4294967296")] {
        let want = not(u32::MAX, Some(NotUsed::Announcement));
        assert_eq!(of(Some(("pri", value))), want, "{value:?}");
    }
    // (Development ones are the sources' matter: a person may name one.)
    assert_eq!(of(Some(("pri", Some("100")))), not(100, None));
    // A Node has no priority.
    let node = Offer::of_node(|k| GOOD[..3].iter().find(|(g, _)| *g == k).map(|(_, v)| *v));
    assert_eq!(node, not(0, None));
}

#[test]
fn a_goodbye_takes_nothing_away_that_answers() {
    let mut a = Announced::registries();
    a.found(s(1), key("a", 1), said("A", &[at(1)], 10));
    a.found(s(1), key("b", 1), said("B", &[at(2)], 20));
    a.review(s(2), &|addr| addr == at(1));
    // Both end. B was never read: it goes at once.
    a.lost(s(3), &key("a", 1));
    a.lost(s(3), &key("b", 1));
    assert_eq!(listed(&a), [(at(1), 10)]);
    // As long as it answers, and two minutes more.
    for t in 4..1_000 {
        a.review(s(t), &|addr| addr == at(1));
    }
    assert_eq!(a.label(at(1)), Some("A"));
    let last = s(999);
    a.review(last + KEPT_FOR - s(1), &|_| false);
    assert_eq!(listed(&a), [(at(1), 10)]);
    a.review(last + KEPT_FOR, &|_| false);
    assert_eq!(listed(&a), []);
    // One that is announced stays, whether it answers or not.
    a.found(s(2_000), key("a", 1), said("A", &[at(1)], 11));
    a.review(s(9_000), &|_| false);
    assert_eq!(listed(&a), [(at(1), 11)]);
}

#[test]
fn one_that_moved_is_at_its_new_address() {
    let mut a = Announced::registries();
    a.found(s(1), key("a", 1), said("A", &[at(1)], 10));
    a.review(s(2), &|_| true);
    a.found(s(3), key("a", 1), said("A", &[at(2)], 10));
    assert_eq!(
        listed(&a),
        [(at(1), 10), (at(2), 10)],
        "the old one answered"
    );
    a.review(s(2) + KEPT_FOR, &|addr| addr == at(2));
    assert_eq!(listed(&a), [(at(2), 10)]);
}

#[test]
fn nobody_can_talk_a_registry_down_by_its_address() {
    let mut a = Announced::registries();
    a.found(s(1), key("m", 1), said("Real", &[at(1)], 10));
    for name in ["a", "z"] {
        let mut bad = said("Bad", &[at(1)], 200);
        a.found(s(1), key(name, 1), bad.clone());
        bad.offer.not_used = Some(NotUsed::SignIn);
        bad.offer.priority = 0;
        a.found(s(1), key(&format!("{name}2"), 1), bad);
    }
    let all = a.found_registries();
    assert_eq!((all.len(), all[0].not_used, all[0].priority), (1, None, 10));
    assert_eq!(a.label(at(1)), Some("Real"));
}

#[test]
fn no_announcement_bars_what_answers() {
    // The review of db52fc4: a goodbye, and then its address with a
    // sign-in, dropped a live registry. The same for a Node that is read,
    // and for the registry that this program is registered with.
    let live = |addr| addr == at(1);
    for (not_used, priority) in [
        (Some(NotUsed::SignIn), 10),
        (Some(NotUsed::Protocol), 10),
        (Some(NotUsed::Announcement), u32::MAX),
        (None, 100),
    ] {
        for nodes in [false, true] {
            let mut a = if nodes {
                Announced::nodes()
            } else {
                Announced::registries()
            };
            a.found(s(1), key("a", 1), said("A", &[at(1)], 10));
            a.found(s(1), key("b", 1), said("B", &[at(2)], 10));
            a.review(s(2), &live);
            a.lost(s(3), &key("a", 1));
            let forged = Offer { priority, not_used };
            for (name, addr) in [("a", at(1)), ("x", at(1)), ("b", at(2))] {
                let mut said = said("A", &[addr], 0);
                said.offer = forged;
                a.found(s(3), key(name, 1), said);
            }
            for t in 4..500 {
                a.review(s(t), &live);
                let one = a.found_registries().into_iter().find(|f| f.addr == at(1));
                let one = one.unwrap();
                assert_eq!((one.not_used, one.priority), (None, 10));
                assert!(!nodes || a.found_nodes().contains(&at(1)));
            }
            // Of the one that does not answer it counts.
            let other = a.found_registries()[1];
            assert_eq!((other.not_used, other.priority), (not_used, priority));
            // It answers no more: then it was true, or it is gone.
            a.review(s(499) + KEPT_FOR, &|_| false);
            let one = a.found_registries()[0];
            assert_eq!((one.not_used, one.priority), (not_used, priority));
        }
    }
}

#[test]
fn one_registry_at_two_addresses_is_not_two() {
    let mut a = Announced::registries();
    // On two networks, each with its own address; and one at two on one.
    a.found(s(1), key("a", 1), said("A", &[at(1)], 10));
    a.found(s(1), key("a", 2), said("A", &[at(2)], 10));
    a.found(s(1), key("b", 1), said("B", &[at(3), at(4)], 10));
    let all: Vec<SocketAddr> = listed(&a).iter().map(|(addr, _)| *addr).collect();
    assert_eq!(all, [at(1), at(2), at(3), at(4)]);
    assert_eq!(a.not_the_same(at(1), &all[1..]), [at(3), at(4)]);
    assert_eq!(
        a.not_the_same(at(3), &[at(1), at(2), at(4)]),
        [at(1), at(2)]
    );
}

#[test]
fn a_node_is_read_at_one_address_and_at_the_next_when_that_is_silent() {
    let mut a = Announced::nodes();
    a.found(s(0), key("n", 1), said("N", &[at(1), at(2)], 0));
    assert_eq!(a.found_nodes(), [at(1)]);
    a.review(TRIED_FOR - s(1), &|_| false);
    assert_eq!(a.found_nodes(), [at(1)]);
    a.review(TRIED_FOR, &|_| false);
    assert_eq!(a.found_nodes(), [at(2)]);
    // That one answers: it stays, also when the announcement is renewed.
    for t in 30..300 {
        a.review(s(t), &|addr| addr == at(2));
        a.found(s(t), key("n", 1), said("N", &[at(1), at(2)], 0));
    }
    assert_eq!(a.found_nodes(), [at(2)]);
    // Silent for a moment: no change.
    a.review(s(310), &|_| false);
    assert_eq!(a.found_nodes(), [at(2)]);
    // One that cannot be read is counted.
    let mut other = said("H", &[at(9)], 0);
    other.offer.not_used = Some(NotUsed::Protocol);
    a.found(s(311), key("h", 1), other);
    assert_eq!((a.found_nodes(), a.not_usable()), (vec![at(2)], 1));
}

#[test]
fn what_is_kept_without_an_announcement_is_bounded() {
    let mut a = Announced::nodes();
    let addr = |n: usize| SocketAddr::from(([10, 1, (n / 250) as u8, (n % 250) as u8 + 1], 80));
    for n in 0..MAX_KEPT + 50 {
        a.found(s(1), key(&n.to_string(), 1), said("N", &[addr(n)], 0));
    }
    a.review(s(2), &|_| true);
    a.lost_all(s(3));
    assert_eq!(a.found_nodes().len(), MAX_KEPT);
    a.review(s(2) + KEPT_FOR, &|_| false);
    assert!(a.found_nodes().is_empty());
}
