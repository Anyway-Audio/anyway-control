// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Any order of announcements, goodbyes and forged ones: what answers on
//! its own connection counts more. A registry or a Node that answered in
//! the last two minutes, and could be used before, is still listed, and is
//! not said to be unusable. And a registry that was not found
//! since the link that leads to it was lost is not called, unless a person let it in.

#![no_main]

mod script;

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::Duration;

use anyway_control_nmos::controller::announced::{Announced, Announcement, Offer, KEPT_FOR};
use anyway_control_nmos::controller::registries::{Host, Registries, Way};
use anyway_control_nmos::controller::sources::DEVELOPMENT_PRIORITY;
use libfuzzer_sys::fuzz_target;
use script::Script;

fuzz_target!(|data: &[u8]| {
    let mut script = Script::new(data);
    let nodes = script.byte() & 1 != 0;
    let mut a = Announced::nodes();
    let mut b = Registries::default();
    let at = |n: usize| SocketAddr::from(([10, 0, 2, n as u8], 80));
    let mut now = Duration::from_secs(1);
    // When each last answered while it was listed as usable.
    let mut answered: BTreeMap<SocketAddr, Duration> = BTreeMap::new();
    // Those found, or let in, since the link that leads to them was lost.
    let mut may: BTreeSet<SocketAddr> = BTreeSet::new();
    while !script.is_over() {
        let key = (format!("n{}", script.below(6)), script.below(2) as u32);
        match script.below(7) {
            0 | 1 => {
                let some = script.byte();
                let addresses: Vec<_> = (0..6).filter(|n| some & (1 << n) != 0).map(at).collect();
                let values = [
                    script.text(&["http", "https"]),
                    script.text(&["v1.2,v1.3", "v1.2", " v1.3"]),
                    script.text(&["false", "true"]),
                    script.text(&["10", "0", "100", "99", "-1"]),
                ];
                let txt = |k: &str| {
                    let keys = ["api_proto", "api_ver", "api_auth", "pri"];
                    let place = keys.iter().position(|key| *key == k)?;
                    std::str::from_utf8(&values[place]).ok()
                };
                let offer = if nodes {
                    Offer::of_node(txt)
                } else {
                    Offer::of_registry(txt)
                };
                let label = String::new();
                let said = Announcement {
                    label,
                    addresses,
                    offer,
                };
                if nodes {
                    a.found(now, key, said);
                } else {
                    may.extend(&said.addresses);
                    if some & 0x40 == 0 {
                        b.found(now, &name(&key), Way::Multicast, said);
                    } else {
                        // (A DNS server's have no interface.)
                        let way = Way::DnsServer(([10, 0, 0, 1], 53).into());
                        b.found(now, &key.0, way, said);
                    }
                }
            }
            2 if nodes => a.lost(now, &key),
            2 if key.1 == 0 => b.lost(now, &key.0),
            2 => b.lost(now, &name(&key)),
            3 => b.in_doubt(now, &key.0),
            4 => {
                let (leads, goes_on) = (script.byte(), script.byte());
                let of = |some: u8, addr| (0..6).any(|n| some & (1 << n) != 0 && at(n) == addr);
                b.moved(now, &|a| of(leads, a), &|a| of(goes_on, a));
                may.retain(|a| of(leads, *a));
                answered.retain(|a, _| of(leads, *a));
            }
            5 => {
                let addr = at(script.below(6));
                if b.let_in(addr) {
                    may.insert(addr);
                }
            }
            _ => {
                now += Duration::from_secs(u64::from(script.byte()));
                let live = script.byte();
                let is_live =
                    |addr: SocketAddr| (0..6).any(|n| live & (1 << n) != 0 && at(n) == addr);
                for addr in (0..6).map(at).filter(|addr| is_live(*addr)) {
                    // (One nobody lists is not read, and cannot answer.
                    // One that goes on from another network ends when it
                    // does not answer.)
                    let here = nodes || b.host(addr.ip()) > Host::Elsewhere;
                    if here && usable(&a, &b, now).contains(&addr) {
                        answered.insert(addr, now);
                    }
                }
                let live = |addr| is_live(addr) && answered.get(&addr) == Some(&now);
                a.review(now, &live);
                b.review(now, &live);
            }
        }
        let all = b.list(now);
        assert!(all.windows(2).all(|two| two[0].addr < two[1].addr));
        for addr in (0..6).map(at) {
            let called = b.host(addr.ip()) > Host::Elsewhere;
            assert!(
                !called || may.contains(&addr),
                "not found since its link was lost"
            );
        }
        let usable = usable(&a, &b, now);
        for (addr, last) in &answered {
            let taken = now < *last + KEPT_FOR && !usable.contains(addr);
            assert!(!taken, "taken away though it answers");
        }
    }
});

/// What can be used now, of the Nodes and the registries.
fn usable(a: &Announced, b: &Registries, now: Duration) -> Vec<SocketAddr> {
    let registries = b.list(now).into_iter();
    let good = registries.filter(|f| f.not_used.is_none() && f.priority < DEVELOPMENT_PRIORITY);
    a.found_nodes()
        .into_iter()
        .chain(good.map(|f| f.addr.addr))
        .collect()
}

/// The name of an announcement on an interface.
fn name((name, interface): &(String, u32)) -> String {
    format!("{name}\n{interface}")
}
