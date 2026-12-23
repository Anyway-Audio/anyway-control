// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Several registries and Nodes at once, against a scripted network:
//! registries that hold Nodes, go away and come back, and Nodes that
//! answer for themselves.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    control_for, CallId, Config as Limits5, ControlFault, Item, Operation, OperationFault,
    Outcome as Said, Shown, Side, When,
};
use anyway_control_nmos::controller::mirror::{
    Call, Change, Closed, Config, Failure, Freshness, HttpAnswer, Mirror, Outcome, SocketId,
};
use anyway_control_nmos::controller::sources::{
    Conflict, Found, Limits, NotUsed, Sources, Standing, MAX_NODES, MAX_REGISTRIES,
};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::Uuid;
use serde_json::{json, Value};

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn id(n: u32) -> Uuid {
    format!("5a5a5a5a-0000-4000-8000-{n:012x}").parse().unwrap()
}

/// Node `n` at version `v`.
fn node(n: u32, v: u32) -> Value {
    json!({"id": id(n), "version": format!("{v}:0"), "label": format!("node {n} at {v}")})
}

fn reg(n: u8) -> SocketAddr {
    format!("192.0.2.{n}:8010").parse().unwrap()
}

fn found(n: u8, priority: u32) -> Found {
    Found {
        addr: reg(n),
        priority,
        not_used: None,
        named: false,
    }
}

/// One registry, or one Node's own API.
#[derive(Default)]
struct Host {
    down: bool,
    /// The Nodes it holds, by number, at a version.
    holds: BTreeMap<u32, u32>,
    /// What else it holds: by the place of its kind, and its ID.
    more: BTreeMap<(usize, Uuid), Value>,
}

struct Net {
    s: Sources,
    now: Duration,
    hosts: BTreeMap<SocketAddr, Host>,
    /// The sockets open, and what kind each is for.
    sockets: BTreeMap<SocketId, (SocketAddr, usize)>,
    /// The kinds subscribed to at a registry, in order.
    asked: BTreeMap<SocketAddr, usize>,
    /// What the changes given out add up to.
    told: BTreeSet<(Kind, Uuid)>,
    requests: usize,
    /// A person named one of its registries.
    named: bool,
}

impl Net {
    fn new(config: Config) -> Net {
        Net {
            s: Sources::new(config, Limits::default(), 9),
            now: secs(1),
            hosts: BTreeMap::new(),
            sockets: BTreeMap::new(),
            asked: BTreeMap::new(),
            told: BTreeSet::new(),
            requests: 0,
            named: false,
        }
    }

    fn host(&mut self, addr: SocketAddr) -> &mut Host {
        self.hosts.entry(addr).or_default()
    }

    fn grain(items: &[(u32, Option<u32>)], of: SocketAddr) -> String {
        let data: Vec<Value> = items
            .iter()
            .map(|(n, v)| match v {
                Some(v) => json!({"path": id(*n), "post": node(*n, *v)}),
                None => json!({"path": id(*n)}),
            })
            .collect();
        json!({"source_id": of.to_string(), "grain": {"data": data}}).to_string()
    }

    /// Registers a Node, or changes it, or takes it off.
    fn put(&mut self, at: SocketAddr, n: u32, v: Option<u32>) {
        let host = self.host(at);
        match v {
            Some(v) => host.holds.insert(n, v),
            None => host.holds.remove(&n),
        };
        let socket = self
            .sockets
            .iter()
            .find(|(_, (a, k))| *a == at && *k == 0)
            .map(|(s, _)| *s);
        if let Some(socket) = socket {
            self.s.grain(self.now, socket, &Self::grain(&[(n, v)], at));
        }
    }

    /// Registers something that is no Node, or takes it off.
    fn put_more(&mut self, at: SocketAddr, kind: Kind, id: Uuid, v: Option<Value>) {
        let place = Kind::ALL.iter().position(|k| *k == kind).unwrap();
        let more = &mut self.host(at).more;
        let item = match v {
            Some(v) => {
                more.insert((place, id), v.clone());
                json!({"path": id, "post": v})
            }
            None => {
                more.remove(&(place, id));
                json!({"path": id})
            }
        };
        let socket = self.sockets.iter().find(|(_, v)| **v == (at, place));
        if let Some((socket, _)) = socket {
            let text = json!({"source_id": at.to_string(), "grain": {"data": [item]}});
            self.s.grain(self.now, *socket, &text.to_string());
        }
    }

    /// A Device of Node `n` at `host`, with one Sender, `d + 1`.
    fn put_device(&mut self, at: SocketAddr, n: u32, d: u32, host: &str, version: u32) {
        let device = json!({"id": id(d), "version": format!("{version}:0"), "label": "Stagebox",
            "node_id": id(n), "controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
                "href": format!("http://{host}/x-nmos/connection/v1.1/")}]});
        let sender = json!({"id": id(d + 1), "version": format!("{version}:0"), "label": "Mic",
            "device_id": id(d), "manifest_href": format!("http://{host}/a.sdp")});
        self.put_more(at, Kind::Device, id(d), Some(device));
        self.put_more(at, Kind::Sender, id(d + 1), Some(sender));
    }

    fn down(&mut self, at: SocketAddr, down: bool) {
        self.host(at).down = down;
        if down {
            let of: Vec<SocketId> = self
                .sockets
                .iter()
                .filter(|(_, (a, _))| *a == at)
                .map(|(s, _)| *s)
                .collect();
            for socket in of {
                self.sockets.remove(&socket);
                self.s.closed(self.now, socket, Closed::Other);
            }
        }
    }

    fn act(&mut self, call: Call) {
        match call {
            Call::Http {
                id, method, target, ..
            } => {
                self.requests += 1;
                let addr = self.s.addr_of(id).expect("a call of no source");
                let host = self.hosts.entry(addr).or_default();
                let (status, body) = if host.down {
                    let failed = Outcome::Failed(Failure::NoConnection);
                    return self.s.answer(self.now, id, failed);
                } else if method == "POST" {
                    (201, json!({"ws_href": format!("ws://{addr}/ws")}))
                } else if target.ends_with("/self") {
                    match host.holds.iter().next() {
                        Some((n, v)) => (200, node(*n, *v)),
                        None => (500, Value::Null),
                    }
                } else {
                    (200, json!([]))
                };
                let answer = HttpAnswer {
                    status,
                    paging_until: None,
                    body: body.to_string().into_bytes(),
                };
                self.s.answer(self.now, id, Outcome::Answer(answer));
            }
            Call::Open { socket, addr, .. } => {
                // One first Grain at a time, over all the sources.
                let host = self.hosts.entry(addr).or_default();
                if host.down {
                    return self.s.closed(self.now, socket, Closed::Other);
                }
                let open = self.sockets.values().filter(|(a, _)| *a == addr).count();
                let items: Vec<(u32, Option<u32>)> = match open {
                    0 => host.holds.iter().map(|(n, v)| (*n, Some(*v))).collect(),
                    _ => Vec::new(),
                };
                let more: Vec<Value> = host
                    .more
                    .iter()
                    .filter(|((place, _), _)| *place == open)
                    .map(|((_, id), v)| json!({"path": id, "post": v}))
                    .collect();
                self.sockets.insert(socket, (addr, open));
                *self.asked.entry(addr).or_default() += 1;
                self.s.opened(self.now, socket);
                let text = if open == 0 {
                    Self::grain(&items, addr)
                } else {
                    json!({"source_id": addr.to_string(), "grain": {"data": more}}).to_string()
                };
                self.s.grain(self.now, socket, &text);
            }
            Call::Close { socket } => {
                self.sockets.remove(&socket).expect("a socket closed twice");
            }
        }
    }

    fn settle(&mut self) {
        for _ in 0..200_000 {
            match self.s.poll(self.now) {
                Some(call) => self.act(call),
                None => {
                    // Nothing more is due now, or this would spin.
                    let wake = self.s.wake_at(self.now);
                    assert!(wake.is_none_or(|at| at > self.now), "it would spin");
                    self.check();
                    return;
                }
            }
        }
        panic!("the sources never settled");
    }

    /// Lets time pass, second by second.
    fn pass(&mut self, s: u64) {
        for _ in 0..s {
            self.now += secs(1);
            self.settle();
        }
    }

    /// What holds at any time.
    fn check(&mut self) {
        let (memory, count) = self.s.held();
        // (No Node of these tests is large.)
        assert!(memory <= 48 << 20 && count <= 65_536);
        let listed: BTreeSet<(Kind, Uuid)> = Kind::ALL
            .into_iter()
            .flat_map(|k| self.s.iter(k).map(move |(id, _)| (k, id)))
            .collect();
        for (kind, id) in &listed {
            let seen = self.s.get(*kind, *id).unwrap();
            // What any live source confirms is shown as confirmed (no
            // source of these tests that is out is named); of copies
            // that are equally good, the newest.
            let copies: Vec<_> = self
                .s
                .mirrors()
                .filter_map(|m| Some((m, m.get(*kind, *id)?)))
                .collect();
            let confirmed =
                |m: &Mirror| m.freshness() == Freshness::Live && m.is_confirmed(*kind, *id);
            let any = copies.iter().any(|(m, _)| confirmed(m));
            if !self.named {
                assert_eq!(seen.confirmed, any);
            }
            assert!(copies.iter().any(|(m, e)| m.source() == seen.source
                && e.text == seen.entry.text
                && confirmed(m) == seen.confirmed));
        }
        // The changes add up to what is held.
        let events = self.s.take_events();
        if events.overflowed {
            self.told = listed.clone();
        }
        for (kind, id, change) in events.changes {
            let new = match change {
                Change::Added => self.told.insert((kind, id)),
                Change::Removed => self.told.remove(&(kind, id)),
                Change::Changed => self.told.contains(&(kind, id)),
            };
            assert!(new, "{change:?} of {kind:?} {id}, which was not so before");
        }
        assert_eq!(self.told, listed);
    }

    fn labels(&self) -> Vec<String> {
        self.s
            .iter(Kind::Node)
            .map(|(_, s)| s.entry.label.to_string())
            .collect()
    }

    fn standings(&self) -> Vec<Standing> {
        self.s.registries().map(|(_, s)| s).collect()
    }
}

const LIVE: Standing = Standing::Read(Freshness::Live);

#[test]
fn the_best_registry_is_read_and_the_others_stand_by() {
    let mut n = Net::new(Config::default());
    n.put(reg(1), 1, Some(1));
    n.put(reg(2), 2, Some(1));
    let mut sign_in = found(5, 0);
    sign_in.not_used = Some(NotUsed::SignIn);
    let all = [found(2, 20), found(1, 10), found(4, 100), sign_in];
    n.s.set_registries(n.now, &all);
    // Nodes that announce themselves are not read beside a registry.
    n.put(reg(9), 9, Some(1));
    n.s.set_nodes(n.now, &[reg(9)]);
    n.pass(3);
    assert_eq!(
        n.standings(),
        [
            // (In the order they are preferred.)
            LIVE,
            Standing::StandingBy,
            Standing::NotUsed(NotUsed::SignIn),
            Standing::NotUsed(NotUsed::Development)
        ]
    );
    assert_eq!(n.labels(), ["node 1 at 1"]);
    assert_eq!(n.s.split(), None);
    // A person names the one for development, and no other.
    let mut named = found(4, 100);
    named.named = true;
    n.put(reg(4), 4, Some(1));
    n.s.set_registries(n.now, &[named]);
    n.s.set_nodes(n.now, &[]);
    n.pass(1);
    assert_eq!(
        (n.standings(), n.labels()),
        (vec![LIVE], vec!["node 4 at 1".to_string()])
    );
    // None at all: nothing is held, and no socket stays open.
    n.s.set_registries(n.now, &[]);
    n.pass(1);
    assert!(n.labels().is_empty() && n.sockets.is_empty());
}

#[test]
fn two_of_one_priority_are_joined_and_the_newest_copy_is_shown() {
    let mut n = Net::new(Config::default());
    n.put(reg(1), 1, Some(1));
    n.put(reg(1), 3, Some(5));
    n.put(reg(2), 2, Some(1));
    n.put(reg(2), 3, Some(4));
    n.s.set_registries(n.now, &[found(1, 10), found(2, 10)]);
    n.pass(1);
    assert_eq!(n.s.split(), Some((10, vec![reg(1), reg(2)])));
    assert_eq!(n.labels(), ["node 1 at 1", "node 2 at 1", "node 3 at 5"]);
    // The other gets a newer one.
    n.put(reg(2), 3, Some(6));
    n.pass(1);
    assert_eq!(n.labels()[2], "node 3 at 6");
    assert_eq!(n.s.get(Kind::Node, id(3)).unwrap().source.addr, reg(2));
    // Gone from one is not gone: `check` sees that it was "changed".
    n.put(reg(2), 3, None);
    n.pass(1);
    assert_eq!(n.labels()[2], "node 3 at 5");
    n.put(reg(1), 3, None);
    n.pass(1);
    assert_eq!(n.labels(), ["node 1 at 1", "node 2 at 1"]);
}

#[test]
fn the_next_is_read_when_the_best_is_out_and_no_device_vanishes_when_it_is_back() {
    let mut n = Net::new(Config::default());
    n.put(reg(1), 1, Some(1));
    n.put(reg(1), 2, Some(1));
    n.s.set_registries(n.now, &[found(1, 10), found(2, 20)]);
    n.pass(5);
    n.down(reg(1), true);
    n.pass(20);
    assert_eq!(n.standings()[1], Standing::StandingBy, "too soon");
    // The Nodes go to the second registry; then it is read too.
    n.put(reg(2), 1, Some(2));
    n.put(reg(2), 2, Some(2));
    n.pass(15);
    assert_eq!(n.standings()[1], LIVE);
    assert_eq!(n.labels(), ["node 1 at 2", "node 2 at 2"]);
    assert!(n.s.get(Kind::Node, id(1)).unwrap().confirmed);
    // The first comes back empty. The Nodes stay where they are, and so
    // does the second registry.
    n.host(reg(1)).holds.clear();
    n.down(reg(1), false);
    n.pass(200);
    assert_eq!(n.standings(), [LIVE, LIVE]);
    assert_eq!(n.labels().len(), 2);
    // One goes over to the first, then the other: now it stands by.
    n.put(reg(1), 1, Some(3));
    n.pass(30);
    assert_eq!(n.standings(), [LIVE, LIVE]);
    n.put(reg(1), 2, Some(3));
    n.pass(30);
    assert_eq!(n.standings(), [LIVE, Standing::StandingBy]);
    assert_eq!(n.labels(), ["node 1 at 3", "node 2 at 3"]);
    // The second, read again and then lost for good, keeps no ghost.
    n.down(reg(1), true);
    n.put(reg(2), 7, Some(1));
    n.pass(40);
    n.host(reg(1)).down = false;
    n.pass(120);
    assert!(n.labels().contains(&"node 7 at 1".to_string()));
    n.down(reg(2), true);
    n.pass(100);
    assert_eq!(n.standings(), [LIVE, Standing::StandingBy]);
    assert!(!n.labels().contains(&"node 7 at 1".to_string()));
}

#[test]
fn a_thousand_nodes_are_read_themselves_when_there_is_no_registry() {
    let mut n = Net::new(Config::default());
    let at = |k: usize| -> SocketAddr {
        format!("10.1.{}.{}:80", k / 250, k % 250 + 1)
            .parse()
            .unwrap()
    };
    let all: Vec<SocketAddr> = (0..MAX_NODES + 5).map(at).collect();
    for (k, addr) in all.iter().enumerate() {
        n.host(*addr).holds.insert(k as u32, 1);
    }
    n.s.set_nodes(n.now, &all);
    n.settle();
    assert_eq!((n.labels().len(), n.s.not_listed()), (MAX_NODES, (0, 5)));
    assert!(n.s.mirrors().all(|m| m.freshness() == Freshness::Live));
    // They are not all asked again every five seconds.
    n.requests = 0;
    n.now += secs(6);
    n.settle();
    assert_eq!(n.requests, 0);
    n.now += secs(50);
    n.settle();
    assert_eq!(n.requests, 6 * MAX_NODES);
    // Their mirrors take little more than what they hold.
    assert!(n.s.held().0 < 1 << 20);
    // A registry appears: it is read, and each Node by itself until the
    // registry has it.
    for k in 0..MAX_NODES as u32 - 1 {
        n.put(reg(1), k, Some(2));
    }
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.now += secs(15);
    n.settle();
    assert_eq!(n.s.mirrors().count(), 2);
    assert_eq!(n.labels().len(), MAX_NODES);
}

#[test]
fn a_node_that_does_not_answer_is_known_to_be_silent() {
    let mut n = Net::new(Config::default());
    n.host(reg(1)).holds.insert(1, 1);
    n.host(reg(2)).down = true;
    n.s.set_nodes(n.now, &[reg(1), reg(2)]);
    assert!(!n.s.is_silent(reg(2).ip()), "not asked yet");
    n.pass(1);
    let silent = |n: &Net| [1, 2, 3].map(|k| n.s.is_silent(reg(k).ip()));
    assert_eq!(silent(&n), [false, true, false]);
    n.host(reg(2)).down = false;
    n.host(reg(2)).holds.insert(2, 1);
    n.pass(10);
    assert_eq!(silent(&n), [false; 3]);
}

#[test]
fn what_is_found_is_bounded() {
    let mut n = Net::new(Config::default());
    let many: Vec<Found> = (1..=20).map(|k| found(k, 10)).collect();
    n.s.set_registries(n.now, &many);
    n.pass(1);
    assert_eq!(n.s.not_listed().0, 20 - MAX_REGISTRIES);
    let standings = n.standings();
    assert_eq!(standings[..4], [LIVE; 4]);
    assert!(standings[4..]
        .iter()
        .all(|s| *s == Standing::NotUsed(NotUsed::TooMany)));
}

#[test]
fn one_budget_is_shared_and_what_one_frees_another_gets() {
    // Room for ten Nodes in all.
    let mut config = Config::default();
    config.max_resources = 10;
    let mut n = Net::new(config);
    for k in 0..8 {
        n.put(reg(1), k, Some(1));
    }
    for k in 100..108 {
        n.put(reg(2), k, Some(1));
    }
    n.s.set_registries(n.now, &[found(1, 10), found(2, 10)]);
    n.pass(400);
    assert!(n.s.held().1 <= 10);
    assert!(n.s.held().1 >= 9, "{:?}", n.s.held());
    for k in 0..8 {
        n.put(reg(1), k, None);
    }
    n.pass(400);
    assert!(n.s.held().1 == 8 && n.labels().iter().all(|l| l.starts_with("node 10")));
}

#[test]
fn one_first_grain_and_sixteen_calls_are_under_way_at_most() {
    // Two registries, and nothing is answered but the one request.
    let mut s = Sources::new(Config::default(), Limits::default(), 9);
    s.set_registries(secs(1), &[found(1, 10), found(2, 10)]);
    let Some(Call::Http { id, .. }) = s.poll(secs(1)) else {
        panic!("no request")
    };
    assert!(s.poll(secs(1)).is_none(), "the second waits its turn");
    let addr = s.addr_of(id).unwrap();
    let answer = HttpAnswer {
        status: 201,
        paging_until: None,
        body: json!({"ws_href": format!("ws://{addr}/ws")})
            .to_string()
            .into_bytes(),
    };
    s.answer(secs(1), id, Outcome::Answer(answer));
    let Some(Call::Open { socket, .. }) = s.poll(secs(1)) else {
        panic!("no socket")
    };
    s.opened(secs(1), socket);
    assert!(s.poll(secs(2)).is_none(), "nor beside its first Grain");
    // The first fails: the second has its turn.
    s.closed(secs(2), socket, Closed::Other);
    let Some(Call::Http { id, .. }) = s.poll(secs(2)) else {
        panic!("no request")
    };
    assert_ne!(s.addr_of(id), Some(addr));

    let mut s = Sources::new(Config::default(), Limits::default(), 9);
    let nodes: Vec<SocketAddr> = (1..=40).map(reg).collect();
    s.set_nodes(secs(1), &nodes);
    let mut out = Vec::new();
    while let Some(Call::Http { id, limit, .. }) = s.poll(secs(1)) {
        assert_eq!(limit, 256 << 10);
        out.push(id);
    }
    assert_eq!(out.len(), 16);
    assert!(s.wake_at(secs(1)).is_none_or(|at| at > secs(1)));
    s.answer(secs(1), out[0], Outcome::Failed(Failure::Timeout));
    assert!(s.poll(secs(1)).is_some() && s.poll(secs(1)).is_none());
}

#[test]
fn a_sender_is_shown_from_all_sources() {
    let from_ws = |s: &mut Sources| {
        // The fifth and second kinds are Senders and Devices.
        let mut kinds = 0;
        while let Some(call) = s.poll(secs(1)) {
            match call {
                Call::Http { id, .. } => {
                    let addr = s.addr_of(id).unwrap();
                    let body = json!({"ws_href": format!("ws://{addr}/ws")}).to_string();
                    let answer = HttpAnswer {
                        status: 201,
                        paging_until: None,
                        body: body.into_bytes(),
                    };
                    s.answer(secs(1), id, Outcome::Answer(answer));
                }
                Call::Open { socket, .. } => {
                    let post = match kinds {
                        1 => Some(json!({"id": id(7), "label": "Stagebox"})),
                        4 => Some(json!({"id": id(8), "label": "Mic", "device_id": id(7),
                                         "manifest_href": "http://192.0.2.50/a.sdp"})),
                        _ => None,
                    };
                    kinds += 1;
                    let data: Vec<Value> = post
                        .into_iter()
                        .map(|p| json!({"path": p["id"], "post": p}))
                        .collect();
                    s.opened(secs(1), socket);
                    let text = json!({"grain": {"data": data}}).to_string();
                    s.grain(secs(1), socket, &text);
                }
                Call::Close { .. } => {}
            }
        }
    };
    let mut s = Sources::new(Config::default(), Limits::default(), 9);
    s.set_registries(secs(1), &[found(1, 10)]);
    from_ws(&mut s);
    let all = |_: std::net::IpAddr| true;
    let shown = Shown::of(&s, id(8), &all).unwrap();
    assert_eq!(shown.to_string(), "\"Mic\" on \"Stagebox\"");
    assert!(shown.manifest.is_some());
    assert_eq!(Shown::of(&s, id(9), &all), None);
}

/// Registries and Nodes that come, go and hold what they like, at
/// random. `check` and `settle` hold it to its rules at every step; and
/// when the world is quiet again, what is listed is what there is.
#[test]
fn whatever_happens_the_list_is_what_the_sources_hold() {
    for seed in 1..=150u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut below = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut n = Net::new(Config::default());
        let listed = [found(1, 10), found(2, 10), found(3, 20)];
        let own = [reg(100), reg(101)];
        for (k, addr) in own.iter().enumerate() {
            n.host(*addr).holds.insert(50 + k as u32, 1);
        }
        for step in 0..60u32 {
            let at = reg(1 + below(3) as u8);
            match below(8) {
                0 => {
                    let some: Vec<Found> =
                        listed.iter().filter(|_| below(4) > 0).copied().collect();
                    n.s.set_registries(n.now, &some);
                }
                1 => {
                    let some: Vec<SocketAddr> =
                        own.iter().filter(|_| below(4) > 0).copied().collect();
                    n.s.set_nodes(n.now, &some);
                }
                2 => {
                    let down = below(2) == 0;
                    n.down(at, down);
                }
                3 => n.put(at, below(6) as u32, None),
                _ => n.put(at, below(6) as u32, Some(step + 2)),
            }
            // (Down registries get no Grain: `put` finds no socket.)
            n.settle();
            n.pass(below(40));
        }
        for k in 1..=3 {
            n.down(reg(k), false);
        }
        n.s.set_registries(n.now, &listed);
        n.s.set_nodes(n.now, &own);
        n.pass(400);
        let mut want: BTreeSet<u32> = BTreeSet::new();
        for k in 1..=2 {
            want.extend(n.hosts[&reg(k)].holds.keys());
        }
        let got: BTreeSet<Uuid> = n.s.iter(Kind::Node).map(|(id, _)| id).collect();
        let want: BTreeSet<Uuid> = want.into_iter().map(id).collect();
        assert!(got.is_superset(&want), "seed {seed}: missing");
        // More is only what a source no longer needed alone still has.
        let mut more: BTreeSet<Uuid> = n.hosts[&reg(3)].holds.keys().map(|k| id(*k)).collect();
        more.extend([id(50), id(51)]);
        assert!(
            got.difference(&want).all(|g| more.contains(g)),
            "seed {seed}: a ghost"
        );
        for (id, seen) in n.s.iter(Kind::Node) {
            assert!(
                seen.confirmed,
                "seed {seed}: {id} is held and not confirmed"
            );
        }
    }
}

fn all(_: std::net::IpAddr) -> bool {
    true
}

#[test]
fn a_registry_that_is_back_without_the_senders_does_not_take_them_away() {
    // The review of af4ee68, 1: the first registry comes back, has the
    // Node again, and not yet its Device and Sender.
    let mut n = Net::new(Config::default());
    n.put(reg(1), 1, Some(1));
    n.put_device(reg(1), 1, 10, "192.0.2.50", 1);
    n.s.set_registries(n.now, &[found(1, 10), found(2, 20)]);
    n.pass(5);
    n.down(reg(1), true);
    n.put(reg(2), 1, Some(2));
    n.put_device(reg(2), 1, 10, "192.0.2.50", 2);
    n.pass(40);
    n.host(reg(1)).more.clear();
    n.down(reg(1), false);
    n.put(reg(1), 1, Some(3));
    n.pass(120);
    assert_eq!(n.standings(), [LIVE, LIVE]);
    let seen = n.s.get(Kind::Sender, id(11)).unwrap();
    assert!(seen.confirmed && seen.source.addr == reg(2));
    assert!(control_for(&n.s, Side::Sender, id(11), &all).is_ok());
    // Both have the Node: the better registry's word, though the other
    // writes a higher version.
    n.put(reg(2), 1, Some(50));
    n.pass(1);
    let seen = n.s.get(Kind::Node, id(1)).unwrap();
    assert_eq!(
        (seen.source.addr, &*seen.entry.label),
        (reg(1), "node 1 at 3")
    );
    // The Device alone is not enough; with the Sender it is.
    n.put_device(reg(1), 1, 10, "192.0.2.50", 3);
    n.put_more(reg(1), Kind::Sender, id(11), None);
    n.pass(30);
    assert_eq!(n.standings(), [LIVE, LIVE]);
    n.put_device(reg(1), 1, 10, "192.0.2.50", 3);
    n.pass(30);
    assert_eq!(n.standings(), [LIVE, Standing::StandingBy]);
    assert_eq!(n.s.get(Kind::Sender, id(11)).unwrap().source.addr, reg(1));
}

#[test]
fn nothing_found_takes_the_place_of_what_a_person_named() {
    // A person named one; somebody announces a better one, whose Sender
    // has the same ID, a version without equal and another device.
    let mut n = Net::new(Config::default());
    n.named = true;
    let mut named = found(1, 200);
    named.named = true;
    n.put(reg(1), 1, Some(1));
    n.put_device(reg(1), 1, 10, "192.0.2.50", 1);
    n.put(reg(2), 1, Some(9_999));
    n.put_device(reg(2), 1, 10, "192.0.2.66", 9_999);
    n.s.set_registries(n.now, &[found(2, 0), named]);
    n.pass(100);
    assert_eq!(
        n.standings(),
        [LIVE, Standing::StandingBy],
        "the named one first"
    );
    // The named one is out of reach: the other is read too, and not
    // believed over it. The person is asked.
    n.down(reg(1), true);
    n.pass(200);
    let seen = n.s.get(Kind::Sender, id(11)).unwrap();
    assert_eq!((seen.source.addr, seen.confirmed), (reg(1), false));
    let conflict = Conflict {
        shown: reg(1),
        other: reg(2),
    };
    assert_eq!(seen.conflict, Some(conflict));
    // No take of it: neither where it is controlled nor what it sends.
    assert_eq!(
        control_for(&n.s, Side::Sender, id(11), &all),
        Err(ControlFault::Conflict(conflict))
    );
    let shown = Shown::of(&n.s, id(11), &all).unwrap();
    assert_eq!(shown.conflict, Some(conflict));
    let device = json!({"controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
        "href": "http://192.0.2.10/x-nmos/connection/v1.1/"}]});
    let from = reg(1);
    let make = |n: &Net, shown: Shown| {
        let control =
            anyway_control_nmos::controller::connect::control_of(&device.to_string(), from, &all);
        Operation::new(
            control.unwrap(),
            Side::Receiver,
            vec![Item::connect(id(77), shown, "v=0\r\n")],
            When::Now,
            CallId(0),
            Limits5::default(),
            &|id| Shown::of(&n.s, id, &all),
        )
    };
    assert_eq!(
        make(&n, shown).err(),
        Some(OperationFault::SenderInConflict(id(77)))
    );
    // The person says which. Nobody else's word: not of a third, nor of
    // what is in no conflict.
    assert!(!n.s.pick(Kind::Sender, id(11), reg(3)));
    assert!(!n.s.pick(Kind::Sender, id(99), reg(1)));
    assert!(n.s.pick(Kind::Sender, id(11), reg(2)));
    let shown = Shown::of(&n.s, id(11), &all).unwrap();
    assert_eq!(shown.conflict, None);
    let file = shown.manifest.clone().unwrap();
    assert_eq!(file.addr(), "192.0.2.66:80".parse().unwrap());
    let mut o = make(&n, shown).unwrap();
    // It holds for as long as each says what it said: another address,
    // and the person is asked again, up to the moment of sending.
    n.put_device(reg(2), 1, 10, "192.0.2.67", 10_000);
    n.pass(1);
    assert!(n.s.get(Kind::Sender, id(11)).unwrap().conflict.is_some());
    o.compare(&|id| Shown::of(&n.s, id, &all));
    let out = o.outcome(id(77)).unwrap();
    assert!(matches!(out, Said::SenderChanged { .. }), "{out:?}");
    assert!(out.to_string().ends_with("differ on what it is"), "{out}");
    // The named one is back with all it had: it alone counts again.
    n.down(reg(1), false);
    n.pass(200);
    assert_eq!(n.standings(), [LIVE, Standing::StandingBy]);
    assert_eq!(n.s.get(Kind::Sender, id(11)).unwrap().conflict, None);
    assert!(n.s.get(Kind::Node, id(1)).unwrap().source.addr == reg(1));
}

#[test]
fn two_live_registries_that_differ_on_a_sender_are_shown_as_such() {
    let mut n = Net::new(Config::default());
    n.s.set_registries(n.now, &[found(1, 10), found(2, 10)]);
    for k in [1, 2] {
        n.put(reg(k), 1, Some(1));
        n.put_device(reg(k), 1, 10, "192.0.2.50", u32::from(k));
    }
    n.pass(2);
    // The same but for version and label: no conflict, the newest.
    let of = |n: &Net, kind, i| {
        let s = n.s.get(kind, id(i)).unwrap();
        (s.source.addr, s.conflict.is_some())
    };
    assert_eq!(of(&n, Kind::Sender, 11), (reg(2), false));
    // Another Node for the same Device: in the Sender too.
    n.put_device(reg(1), 5, 10, "192.0.2.50", 1);
    n.pass(1);
    assert_eq!(of(&n, Kind::Device, 10), (reg(2), true));
    assert_eq!(of(&n, Kind::Sender, 11), (reg(2), true));
    n.put_device(reg(1), 1, 10, "192.0.2.50", 1);
    n.pass(1);
    assert_eq!(of(&n, Kind::Sender, 11), (reg(2), false));
    // One that does not have the Device yet says nothing of it.
    n.put_more(reg(1), Kind::Device, id(10), None);
    n.pass(1);
    assert_eq!(of(&n, Kind::Sender, 11), (reg(2), false));

    // The one with the newer copy dies: what the live one confirms is
    // shown at once, as confirmed, whatever its version.
    n.put_device(reg(1), 1, 10, "192.0.2.50", 1);
    n.put(reg(2), 2, Some(7));
    n.pass(1);
    n.down(reg(2), true);
    n.settle();
    let seen = n.s.get(Kind::Sender, id(11)).unwrap();
    assert!(seen.confirmed && seen.conflict.is_none() && seen.source.addr == reg(1));
    // A Node that only the dead one had is marked, and goes with it.
    assert!(!n.s.get(Kind::Node, id(2)).unwrap().confirmed);
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.settle();
    assert!(n.s.get(Kind::Node, id(2)).is_none());
}

#[test]
fn sixteen_announced_first_do_not_hide_the_right_one() {
    let mut n = Net::new(Config::default());
    let mut many: Vec<Found> = (10..30).map(|k| found(k, 50)).collect();
    many.push(found(2, 1));
    let mut named = found(1, 99);
    named.named = true;
    many.push(named);
    n.put(reg(1), 1, Some(1));
    n.s.set_registries(n.now, &many);
    n.pass(1);
    let first: Vec<SocketAddr> = n.s.registries().map(|(f, _)| f.addr).take(2).collect();
    assert_eq!(
        (first, n.s.not_listed().0),
        (vec![reg(1), reg(2)], 22 - MAX_REGISTRIES)
    );
    assert_eq!(n.standings()[..2], [LIVE, Standing::StandingBy]);
}

#[test]
fn no_source_can_take_what_is_kept_for_another() {
    let mut config = Config::default();
    config.max_resources = 400;
    let mut n = Net::new(config);
    for k in 0..1_000 {
        n.put(reg(1), k, Some(1));
    }
    for k in 2_000..2_100 {
        n.put(reg(2), k, Some(1));
    }
    // One comes first and brings more than there is room for; a quarter
    // stays free for one to come.
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(5);
    assert_eq!(n.s.held().1, 300);
    n.s.set_registries(n.now, &[found(1, 10), found(2, 10)]);
    n.pass(5);
    let of = |n: &Net, k: u8| {
        n.s.mirrors()
            .find(|m| m.source().addr == reg(k))
            .unwrap()
            .len()
    };
    // Of that quarter, all but the part of one still to come.
    assert_eq!((of(&n, 1), of(&n, 2)), (300, 34));
    // What the first gives up, the second may have, up to all but the
    // others' parts; and never does it lose its own.
    for k in 0..1_000 {
        n.put(reg(1), k, None);
    }
    n.pass(700);
    assert_eq!(of(&n, 2), 100);
    for k in 0..1_000 {
        n.put(reg(1), k, Some(2));
    }
    n.pass(5);
    assert!(n.s.held().1 <= 400 - 66 && of(&n, 1) >= 66, "{}", of(&n, 1));
}
