// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Any order of announcements, goodbyes and forged ones: what answers on
//! its own connection counts more. A registry or a Node that answered in
//! the last two minutes, and could be used before, is still listed, and is
//! not said to be unusable.

#![no_main]

mod script;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use anyway_control_nmos::controller::announced::{Announced, Announcement, Offer, KEPT_FOR};
use anyway_control_nmos::controller::registries::{Registries, Way};
use anyway_control_nmos::controller::sources::DEVELOPMENT_PRIORITY;
use libfuzzer_sys::fuzz_target;
use script::Script;

fuzz_target!(|data: &[u8]| {
    let mut script = Script::new(data);
    let nodes = script.byte() & 1 != 0;
    let mut a = Announced::nodes();
    let mut b = Registries::default();
    let at = |n: usize| SocketAddr::from(([192, 0, 2, n as u8], 80));
    let mut now = Duration::from_secs(1);
    // When each last answered while it was listed as usable.
    let mut answered: BTreeMap<SocketAddr, Duration> = BTreeMap::new();
    while !script.is_over() {
        let key = (format!("n{}", script.below(6)), script.below(2) as u32);
        match script.below(4) {
            0 | 1 => {
                let some = script.byte();
                let addresses = (0..6).filter(|n| some & (1 << n) != 0).map(at).collect();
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
                    b.found(now, &name(&key), Way::Multicast, said);
                }
            }
            2 if nodes => a.lost(now, &key),
            2 => b.lost(now, &name(&key)),
            _ => {
                now += Duration::from_secs(u64::from(script.byte()));
                let live = script.byte();
                let is_live =
                    |addr: SocketAddr| (0..6).any(|n| live & (1 << n) != 0 && at(n) == addr);
                for addr in (0..6).map(at).filter(|addr| is_live(*addr)) {
                    // (One nobody lists is not read, and cannot answer.)
                    if usable(&a, &b, now).contains(&addr) {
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
        .chain(good.map(|f| f.addr))
        .collect()
}

/// The name of an announcement on an interface.
fn name((name, interface): &(String, u32)) -> String {
    format!("{name}\n{interface}")
}
