// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Several registries and Nodes at once, against a scripted network:
//! registries that hold Nodes, go away and come back, and Nodes that
//! answer for themselves.

use anyway_control_nmos::controller::link::At;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    control_for, AsHeld, CallId, Config as Limits5, ControlFault, Item, Operation, OperationFault,
    Outcome as Said, Shown, Side, Target, When,
};
use anyway_control_nmos::controller::mirror::{
    Call, Change, Closed, Config, Failure, Freshness, HttpAnswer, Mirror, Outcome, SocketId,
};
use anyway_control_nmos::controller::sources::{
    Conflict, Doubt, Found, Limits, NotUsed, Sources, Standing, MAX_NODES, MAX_REGISTRIES,
};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::Uuid;
use serde_json::{json, Value};

#[path = "support/seeds.rs"]
mod random;
use random::seeds;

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

fn mic(n: u32) -> Value {
    json!({"id": id(n), "version": "1:0", "label": "Mic"})
}

fn reg(n: u8) -> At {
    format!("192.0.2.{n}:8010").parse().unwrap()
}

fn found(n: u8, priority: u32) -> Found {
    Found {
        addr: reg(n),
        priority,
        not_used: None,
        named: false,
        by_dns: false,
    }
}

fn named(n: u8) -> Found {
    Found {
        named: true,
        ..found(n, 200)
    }
}

/// One registry, or one Node's own API.
#[derive(Default)]
struct Host {
    down: bool,
    /// The Nodes it holds, by number, at a version.
    holds: BTreeMap<u32, u32>,
    /// Of a Node: how many Senders its own API lists.
    senders: u32,
    /// What else it holds: by the place of its kind, and its ID.
    more: BTreeMap<(usize, Uuid), Value>,
}

struct Net {
    s: Sources,
    now: Duration,
    hosts: BTreeMap<At, Host>,
    /// The sockets open, and what kind each is for.
    sockets: BTreeMap<SocketId, (At, usize)>,
    /// The kinds subscribed to at a registry, in order.
    asked: BTreeMap<At, usize>,
    /// What the changes given out add up to.
    told: BTreeSet<(Kind, Uuid)>,
    requests: usize,
    /// A person named some of its registries; or it has none.
    named: bool,
    nodes: bool,
    /// The bytes and the resources that may be held.
    most: (usize, usize),
}

impl Net {
    fn new(config: Config) -> Net {
        Net {
            most: (config.max_bytes, config.max_resources),
            s: Sources::new(config, Limits::default(), 9),
            now: secs(1),
            hosts: BTreeMap::new(),
            sockets: BTreeMap::new(),
            asked: BTreeMap::new(),
            told: BTreeSet::new(),
            requests: 0,
            named: false,
            nodes: false,
        }
    }

    fn host(&mut self, addr: At) -> &mut Host {
        self.hosts.entry(addr).or_default()
    }

    fn grain(items: &[(u32, Option<u32>)], of: At) -> String {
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
    fn put(&mut self, at: At, n: u32, v: Option<u32>) {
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
    fn put_more(&mut self, at: At, kind: Kind, id: Uuid, v: Option<Value>) {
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
    fn put_device(&mut self, at: At, n: u32, d: u32, host: &str, version: u32) {
        let device = json!({"id": id(d), "version": format!("{version}:0"), "label": "Stagebox",
            "node_id": id(n), "controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
                "href": format!("http://{host}/x-nmos/connection/v1.1/")}]});
        let sender = json!({"id": id(d + 1), "version": format!("{version}:0"), "label": "Mic",
            "device_id": id(d), "manifest_href": format!("http://{host}/a.sdp")});
        self.put_more(at, Kind::Device, id(d), Some(device));
        self.put_more(at, Kind::Sender, id(d + 1), Some(sender));
    }

    fn down(&mut self, at: At, down: bool) {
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
                } else if target.ends_with("/senders") {
                    let all = 0..host.senders;
                    let sender = |n| mic(n + 9_000);
                    (200, all.map(sender).collect())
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
        assert!(memory <= self.most.0, "{memory} bytes held");
        assert!(count <= self.most.1, "{count} resources held");
        let listed: BTreeSet<(Kind, Uuid)> = Kind::ALL
            .into_iter()
            .flat_map(|k| self.s.iter(k).map(move |(id, _)| (k, id)))
            .collect();
        for (kind, id) in &listed {
            let seen = self.s.get(*kind, *id).unwrap();
            // It is a copy that a source holds; confirmed when one that is
            // live has it so.
            // (One that was found and is only tried yet counts for nothing.)
            let trying = self.s.trying();
            let copies: Vec<_> = self
                .s
                .mirrors()
                .filter(|m| Some(m.source().addr) != trying)
                .filter_map(|m| Some((m, m.get(*kind, *id)?)))
                .collect();
            let current = |m: &Mirror| m.is_current(*kind, *id);
            assert_eq!(seen.confirmed, copies.iter().any(|(m, _)| current(m)));
            assert!(
                copies.is_empty()
                    || copies.iter().any(|(m, e)| m.source() == seen.source
                        && e.text == seen.entry.text
                        && current(m) == seen.confirmed)
            );
            // Only registries a person named are ever two.
            assert!(self.named || self.s.mirrors().count() <= 1 || self.nodes);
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

/// The devices of one half of a site: Node `n`, Device `d`, Sender `d + 1`.
fn half(n: &mut Net, at: At, node: u32, d: u32) {
    n.put(at, node, Some(1));
    n.put_device(at, node, d, &format!("192.0.2.{}", 50 + node), 1);
}

/// Whether the Sender `d + 1` may be taken, and connected to.
fn taken(n: &Net, d: u32) -> Result<(), Doubt> {
    let shown = Shown::of(&n.s, id(d + 1), &all).unwrap();
    let control = control_for(&n.s, Side::Sender, id(d + 1), &all);
    match (shown.doubt, control) {
        (None, Ok(_)) => Ok(()),
        (Some(a), Err(ControlFault::InDoubt(b))) if a == b => Err(a),
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_registry_that_was_found_is_read_and_the_others_stand_by() {
    let mut n = Net::new(Config::default());
    n.put(reg(1), 1, Some(1));
    n.put(reg(2), 2, Some(1));
    let mut sign_in = found(5, 0);
    sign_in.not_used = Some(NotUsed::SignIn);
    let all = [found(2, 20), found(1, 10), found(4, 100), sign_in];
    n.s.set_registries(n.now, &all);
    n.pass(1);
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
    assert_eq!(n.s.reading(), Some(found(1, 10)));
    // A person names the one for development: it, and no other.
    n.put(reg(4), 4, Some(1));
    n.s.set_registries(n.now, &[found(1, 10), named(4)]);
    n.pass(1);
    let others = Standing::NotUsed(NotUsed::OthersNamed);
    assert_eq!(
        (n.standings(), n.labels()),
        (vec![LIVE, others], vec!["node 4 at 1".into()])
    );
    assert_eq!(n.s.reading(), None);
    // None at all: the Nodes, by themselves; then nothing.
    n.nodes = true;
    n.s.set_registries(n.now, &[]);
    n.pass(1);
    assert_eq!(n.labels(), ["node 9 at 1"]);
    n.s.set_nodes(n.now, &[]);
    n.pass(1);
    assert!(n.labels().is_empty() && n.sockets.is_empty());
}

#[test]
fn among_equals_one_is_read_by_chance_and_the_others_are_named_in_a_warning() {
    let mut met = BTreeSet::new();
    for seed in 0..40 {
        let mut s = Sources::new(Config::default(), Limits::default(), seed);
        s.set_registries(
            secs(1),
            &[found(1, 10), found(2, 10), found(3, 10), found(4, 9)],
        );
        assert_eq!(s.reading().unwrap().addr, reg(4), "the better one first");
        s.set_registries(
            secs(1),
            &[found(1, 10), found(2, 10), found(3, 10), found(4, 11)],
        );
        assert_eq!(
            s.reading().unwrap().addr,
            reg(4),
            "and kept as long as it is there"
        );
        s.set_registries(secs(1), &[found(1, 10), found(2, 10), found(3, 10)]);
        let one = s.reading().unwrap().addr;
        let others = s.others_like_it();
        assert!(others.len() == 2 && !others.contains(&one));
        met.insert(one);
    }
    assert_eq!(met.len(), 3);
}

#[test]
fn a_found_registry_is_replaced_only_when_it_is_out_and_never_joined_by_another() {
    let mut n = Net::new(Config::default());
    half(&mut n, reg(1), 1, 10);
    half(&mut n, reg(1), 2, 20);
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(5);
    // The review of e99de5c: another is announced, with a better
    // priority, every ID of the good one, nothing in them and a version
    // without equal. It is not read.
    for (node, d) in [(1, 10), (2, 20)] {
        n.put(reg(2), node, Some(9_999));
        n.put_more(reg(2), Kind::Device, id(d), Some(json!({"id": id(d)})));
        n.put_more(
            reg(2),
            Kind::Sender,
            id(d + 1),
            Some(json!({"id": id(d + 1)})),
        );
    }
    n.s.set_registries(n.now, &[found(2, 0), found(1, 10)]);
    n.pass(300);
    assert_eq!(n.standings(), [Standing::StandingBy, LIVE]);
    assert_eq!((taken(&n, 10), taken(&n, 20)), (Ok(()), Ok(())));
    // The good one is out: what it held stays, and nothing is taken.
    n.down(reg(1), true);
    n.pass(20);
    assert_eq!(n.standings()[0], Standing::StandingBy, "too soon");
    assert_eq!(taken(&n, 10), Err(Doubt::NotConfirmed));
    assert_eq!(n.labels(), ["node 1 at 1", "node 2 at 1"]);
    // It is back in time: as if nothing had been.
    n.down(reg(1), false);
    n.pass(120);
    assert_eq!((n.standings()[1], taken(&n, 10)), (LIVE, Ok(())));

    // Out for longer: the next is read in its place. What that one has is
    // its word alone; what it does not have stays a while, not confirmed.
    n.put_device(reg(2), 1, 10, "192.0.2.51", 2);
    n.put_more(reg(2), Kind::Device, id(20), None);
    n.put_more(reg(2), Kind::Sender, id(21), None);
    n.down(reg(1), true);
    n.pass(35);
    assert_eq!(n.standings()[0], LIVE);
    assert_eq!(n.s.reading().unwrap().addr, reg(2));
    assert_eq!(n.labels(), ["node 1 at 9999", "node 2 at 9999"]);
    assert_eq!(
        (taken(&n, 10), taken(&n, 20)),
        (Ok(()), Err(Doubt::NotConfirmed))
    );
    // The first is back: the second lives, and is kept.
    n.down(reg(1), false);
    n.pass(30);
    assert_eq!(n.standings(), [LIVE, Standing::StandingBy]);
    n.pass(40);
    assert!(
        n.s.get(Kind::Sender, id(21)).is_none(),
        "gone after a minute"
    );
}

#[test]
fn many_better_ones_announced_do_not_push_out_the_one_that_is_read() {
    let mut n = Net::new(Config::default());
    half(&mut n, reg(1), 1, 10);
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(5);
    let mut many: Vec<Found> = (2..=40).map(|k| found(k, 0)).collect();
    many.push(found(1, 10));
    n.s.set_registries(n.now, &many);
    n.pass(60);
    assert_eq!(n.s.reading().map(|f| f.addr), Some(reg(1)));
    assert_eq!(taken(&n, 10), Ok(()));
    assert_eq!(n.s.not_listed().0, 40 - MAX_REGISTRIES);
}

#[test]
fn a_registry_that_never_answers_takes_no_node_away() {
    // The review of db52fc4: one announcement of a registry that is not
    // there emptied the list of the Nodes, for good.
    let mut n = Net::new(Config::default());
    n.nodes = true;
    n.put(reg(50), 5, Some(1));
    n.put(reg(51), 6, Some(1));
    n.s.set_nodes(n.now, &[reg(50), reg(51)]);
    n.pass(2);
    n.down(reg(1), true);
    n.s.set_registries(n.now, &[found(1, 10)]);
    for _ in 0..200 {
        n.pass(1);
        assert_eq!(n.labels(), ["node 5 at 1", "node 6 at 1"]);
        assert!(n.s.iter(Kind::Node).all(|(_, s)| s.confirmed));
        assert_eq!(n.s.trying(), Some(reg(1)));
        assert!(n.s.wants_nodes(n.now));
    }
    // It answers, and must do so for ten seconds before it takes over.
    // What the Nodes had that it has not stays for a minute, not
    // confirmed, and that is said.
    n.put(reg(1), 7, Some(1));
    n.put(reg(1), 6, Some(2));
    n.down(reg(1), false);
    while n.s.standing(reg(1).addr) != Some(LIVE) {
        n.pass(1);
    }
    n.pass(8);
    assert_eq!(n.labels(), ["node 5 at 1", "node 6 at 1"]);
    n.pass(4);
    assert_eq!((n.s.trying(), n.s.mirrors().count()), (None, 1));
    let of = |n: &Net| -> Vec<(String, bool)> {
        let all = n.s.iter(Kind::Node);
        all.map(|(_, s)| (s.entry.label.to_string(), s.confirmed))
            .collect()
    };
    let there = |label: &str, confirmed| (label.to_string(), confirmed);
    let want = [
        there("node 5 at 1", false),
        there("node 6 at 2", true),
        there("node 7 at 1", true),
    ];
    assert_eq!(of(&n), want);
    n.pass(50);
    assert_eq!(of(&n), want);
    n.pass(12);
    assert_eq!(n.labels(), ["node 6 at 2", "node 7 at 1"]);
    assert!(!n.s.wants_nodes(n.now));
    // It is out for a while: nothing changes. Then the Nodes are read
    // beside it, and what it had stays, not confirmed.
    n.down(reg(1), true);
    n.pass(20);
    assert_eq!(
        of(&n),
        [there("node 6 at 2", false), there("node 7 at 1", false)]
    );
    assert!(!n.s.wants_nodes(n.now));
    n.pass(20);
    let beside = [
        there("node 5 at 1", true),
        there("node 6 at 1", true),
        there("node 7 at 1", false),
    ];
    assert_eq!(of(&n), beside);
    // It is back, and must prove itself again: the Nodes answer.
    n.down(reg(1), false);
    while n.s.standing(reg(1).addr) != Some(LIVE) {
        n.pass(1);
    }
    n.pass(7);
    assert!(n.s.wants_nodes(n.now));
    assert_eq!(n.s.mirrors().count(), 3);
    // Meanwhile a Node's own word goes before the registry's, however new
    // that says it is, and is no conflict with it.
    let six = n.s.get(Kind::Node, id(6)).unwrap();
    assert_eq!(&*six.entry.label, "node 6 at 1");
    assert!(six.confirmed && six.conflict.is_none());
    n.pass(5);
    assert!(!n.s.wants_nodes(n.now));
    assert_eq!(n.s.mirrors().count(), 1);
}

#[test]
fn a_registry_that_answers_now_and_then_leaves_no_node_unsure() {
    // The review of 2673714: one that answers for one second in eleven
    // left ten live Nodes unsure for 243 of 440 seconds. The same for one
    // that was good for long before.
    for good_before in [false, true] {
        let mut n = Net::new(Config::default());
        n.nodes = true;
        let nodes: Vec<At> = (50..60).map(reg).collect();
        for (k, at) in nodes.iter().enumerate() {
            n.put(*at, k as u32, Some(1));
            n.put(reg(1), k as u32, Some(1));
        }
        n.s.set_registries(n.now, &[found(1, 10)]);
        n.s.set_nodes(n.now, &nodes);
        n.down(reg(1), !good_before);
        n.pass(100);
        assert_eq!(n.s.wants_nodes(n.now), !good_before);
        let mut unsure = 0;
        for _ in 0..40 {
            // (Up until it is seen to be live, or this would only be one
            // that is out.)
            n.down(reg(1), false);
            while n.s.standing(reg(1).addr) != Some(LIVE) {
                n.pass(1);
            }
            n.pass(1);
            n.down(reg(1), true);
            for _ in 0..10 {
                n.pass(1);
                let all = n.s.iter(Kind::Node);
                unsure += usize::from(all.filter(|(_, s)| s.confirmed).count() < 10);
            }
        }
        println!("good before {good_before}: unsure for {unsure} s of 440");
        // (A good one that goes bad has its half minute first.)
        assert!(unsure <= if good_before { 40 } else { 0 }, "{unsure}");
    }
}

#[test]
fn what_nodes_had_goes_after_a_minute_whatever_the_registry_does() {
    let mut n = Net::new(Config::default());
    n.nodes = true;
    n.put(reg(50), 5, Some(1));
    n.put(reg(1), 7, Some(1));
    n.s.set_nodes(n.now, &[reg(50)]);
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(15);
    assert_eq!(n.s.mirrors().count(), 1);
    assert_eq!(n.labels(), ["node 5 at 1", "node 7 at 1"]);
    // The registry goes, and the Node has gone too.
    n.down(reg(1), true);
    n.s.set_nodes(n.now, &[]);
    n.pass(70);
    assert_eq!(n.labels(), ["node 7 at 1"]);
}

#[test]
fn one_that_is_live_at_last_is_not_left_for_another() {
    // It took long to answer; now it does, and has not for ten seconds
    // yet. Another is announced, and is no reason to leave it.
    let mut n = Net::new(Config::default());
    half(&mut n, reg(1), 1, 10);
    n.down(reg(1), true);
    n.down(reg(2), true);
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(100);
    n.down(reg(1), false);
    while n.s.standing(reg(1).addr) != Some(LIVE) {
        n.pass(1);
    }
    n.s.set_registries(n.now, &[found(1, 10), found(2, 0)]);
    for _ in 0..20 {
        n.pass(1);
        assert_eq!(n.s.reading().map(|f| f.addr), Some(reg(1)));
        assert_eq!(taken(&n, 10), Ok(()));
    }
}

#[test]
fn what_nodes_had_and_the_registry_has_not_is_counted() {
    let mut n = Net::new(Config::default());
    n.named = true;
    half(&mut n, reg(1), 1, 10);
    half(&mut n, reg(1), 2, 20);
    half(&mut n, reg(2), 1, 10);
    n.s.set_registries(n.now, &[found(1, 10), found(2, 20)]);
    n.pass(5);
    assert_eq!(n.s.not_in_it(), 0);
    n.down(reg(1), true);
    n.pass(40);
    assert_eq!((n.s.reading().unwrap().addr, n.s.not_in_it()), (reg(2), 1));
    assert_eq!(taken(&n, 20), Err(Doubt::NotConfirmed));
    n.pass(60);
    assert_eq!(n.s.not_in_it(), 0);
}

#[test]
fn a_registry_is_shown_when_all_of_it_was_read_and_not_before() {
    let mut n = Net::new(Config::default());
    n.nodes = true;
    n.put(reg(50), 5, Some(1));
    n.s.set_nodes(n.now, &[reg(50)]);
    n.pass(2);
    for k in 60..90 {
        n.put(reg(1), k, Some(1));
    }
    n.s.set_registries(n.now, &[found(1, 10)]);
    // One call after another: half of it is read, and none of that is in
    // the list, nor told.
    let mut half_read = false;
    while let Some(call) = n.s.poll(n.now) {
        n.act(call);
        let held = n.s.mirrors().map(Mirror::len).sum::<usize>();
        if n.s.trying().is_some() {
            half_read |= held > 1;
            assert_eq!(n.labels(), ["node 5 at 1"]);
            assert!(n.s.get(Kind::Node, id(60)).is_none());
            assert!(n.s.take_events().changes.is_empty());
        }
    }
    assert!(half_read, "it was never seen half read");
    n.told = [(Kind::Node, id(5))].into();
    n.pass(10);
    // (And the Node's own, for a minute.)
    assert_eq!(n.labels().len(), 31);
}

#[test]
fn what_was_never_told_is_not_told_as_removed() {
    // Found by the fuzzer: beside a Node that answers, a registry that was
    // found proves itself first, and nothing of it is in the list. The Node
    // stops answering, and before anything else happens the registry is
    // found no more: what it held was in the list for no moment that anybody
    // saw, and was told as removed.
    let mut n = Net::new(Config::default());
    n.nodes = true;
    n.put(reg(50), 5, Some(1));
    n.s.set_nodes(n.now, &[reg(50)]);
    n.pass(2);
    n.put(reg(1), 60, Some(1));
    // (Just before the Node is read again.)
    while n.requests == 0 || n.s.wake_at(n.now) > Some(n.now + secs(2)) {
        n.pass(1);
    }
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.settle();
    assert_eq!(n.s.trying(), Some(reg(1)));
    n.down(reg(50), true);
    while n.s.is_live(reg(50).addr) {
        n.pass(1);
    }
    assert_eq!(n.s.trying(), Some(reg(1)), "it was shown before");
    assert!(n.s.is_live(reg(1).addr));
    n.s.set_registries(n.now, &[]);
    n.settle();
    assert_eq!(n.labels(), ["node 5 at 1"]);
    // And when it is found again, it is new.
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(30);
    assert!(n.labels().contains(&"node 60 at 1".to_string()));
}

#[test]
fn nodes_are_read_at_once_when_the_registry_is_found_no_more() {
    // The Nodes are known all the while and were not needed. The registry
    // that answered is in the list no more, and nobody says anything else.
    let mut n = Net::new(Config::default());
    n.nodes = true;
    n.put(reg(1), 60, Some(1));
    n.put(reg(50), 5, Some(1));
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(5);
    n.s.set_nodes(n.now, &[reg(50)]);
    n.pass(5);
    assert_eq!(n.labels(), ["node 60 at 1"]);
    n.s.set_registries(n.now, &[]);
    n.pass(5);
    assert_eq!(n.labels(), ["node 5 at 1"]);
}

#[test]
fn nodes_are_read_at_once_when_the_registry_may_be_used_no_more() {
    // It is still announced and still answers, and asks for a sign-in now.
    let mut n = Net::new(Config::default());
    n.nodes = true;
    n.put(reg(1), 60, Some(1));
    n.put(reg(50), 5, Some(1));
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.s.set_nodes(n.now, &[reg(50)]);
    n.pass(20);
    assert_eq!(n.s.reading(), Some(found(1, 10)));
    assert!(!n.s.wants_nodes(n.now));
    let sign_in = Found {
        not_used: Some(NotUsed::SignIn),
        ..found(1, 10)
    };
    n.s.set_registries(n.now, &[sign_in]);
    n.settle();
    assert!(n.s.is_live(reg(50).addr), "the Node is read");
    assert_eq!(n.labels(), ["node 5 at 1"]);
}

#[test]
fn more_changes_than_are_kept_are_said_to_be_too_many() {
    // (`Net::check` holds what was told against what is listed.)
    let few = || {
        let mut config = Config::default();
        config.max_events = 16;
        let mut n = Net::new(config);
        n.named = true;
        n.s.set_registries(n.now, &[named(1)]);
        n.pass(2);
        assert_eq!(n.standings(), [LIVE]);
        n
    };
    // From a registry that is read.
    let mut n = few();
    (0..40).for_each(|k| n.put(reg(1), k, Some(1)));
    assert!(n.s.take_events().overflowed);
    // From one that is let go before anybody asked: it holds none of
    // them any more, and they are all still on the screen.
    let mut n = few();
    for k in 0..40 {
        n.put(reg(1), k, Some(1));
        n.settle();
    }
    assert_eq!(n.told.len(), 40);
    (0..40).for_each(|k| n.put(reg(1), k, None));
    n.s.set_registries(n.now, &[]);
    n.settle();
    assert!(n.told.is_empty());
}

#[test]
fn dead_registries_do_not_keep_the_right_one_out() {
    // The review of db52fc4: sixteen of a better or the same priority, there
    // first. And more than are listed.
    for dead in [16, 40] {
        let mut n = Net::new(Config::default());
        half(&mut n, reg(200), 1, 10);
        let mut all: Vec<Found> = (1..=dead).map(|k| found(k, 5)).collect();
        for k in 1..=dead {
            n.down(reg(k), true);
        }
        n.s.set_registries(n.now, &all);
        n.pass(5);
        all.push(found(200, 5));
        // The list is handed over once, as `Look` does: only when it has
        // changed.
        n.s.set_registries(n.now, &all);
        let from = n.now;
        while n.s.standing(reg(200).addr) != Some(LIVE) {
            n.pass(1);
            // (Each is tried for ten seconds, or a little less.)
            assert!(n.now < from + secs(u64::from(dead) * 10), "{dead}: never");
        }
        println!("{dead} dead ones: read after {:?}", n.now - from);
        for _ in 0..100 {
            n.pass(1);
            assert_eq!(taken(&n, 10), Ok(()));
        }
    }
}

#[test]
fn a_successor_that_never_was_there_takes_nothing_away() {
    let mut n = Net::new(Config::default());
    half(&mut n, reg(1), 1, 10);
    n.s.set_registries(n.now, &[found(1, 10), found(2, 20), found(3, 30)]);
    n.pass(5);
    for k in 1..=3 {
        n.down(reg(k), true);
    }
    // Each is tried in turn, half a minute each, over and over.
    let mut tried = BTreeSet::new();
    for _ in 0..200 {
        n.pass(1);
        tried.extend(n.s.reading().map(|f| f.addr));
        assert_eq!(taken(&n, 10), Err(Doubt::NotConfirmed));
    }
    assert_eq!(tried.len(), 3);
    n.down(reg(1), false);
    n.pass(100);
    assert_eq!(
        (n.s.reading().unwrap().addr, taken(&n, 10)),
        (reg(1), Ok(()))
    );
}

#[test]
fn what_a_person_named_is_the_truth_and_nothing_found_is_read_beside_it() {
    // Four that were found, better by priority, stand before the named
    // one; and the bad one is there through its outage.
    let mut n = Net::new(Config::default());
    n.named = true;
    half(&mut n, reg(1), 1, 10);
    for k in 2..=5 {
        n.put(reg(k), 1, Some(9_999));
        n.put_device(reg(k), 1, 10, "192.0.2.66", 9_999);
    }
    let all: Vec<Found> = (2..=5).map(|k| found(k, 0)).chain([named(1)]).collect();
    n.s.set_registries(n.now, &all);
    n.pass(5);
    assert_eq!((n.standings()[0], taken(&n, 10)), (LIVE, Ok(())));
    for _ in 0..20 {
        n.down(reg(1), true);
        n.pass(200);
        assert_eq!(taken(&n, 10), Err(Doubt::NotConfirmed));
        assert_eq!(n.labels(), ["node 1 at 1"]);
        assert_eq!(n.asked.len(), 1, "nobody else was asked for anything");
        n.down(reg(1), false);
        n.pass(70);
        assert_eq!(taken(&n, 10), Ok(()));
    }
}

#[test]
fn two_halves_of_a_site_are_read_side_by_side() {
    let mut n = Net::new(Config::default());
    n.named = true;
    half(&mut n, reg(1), 1, 10);
    half(&mut n, reg(2), 2, 20);
    n.s.set_registries(n.now, &[named(1), named(2)]);
    n.pass(2);
    assert_eq!(n.standings(), [LIVE, LIVE]);
    assert_eq!((taken(&n, 10), taken(&n, 20)), (Ok(()), Ok(())));
    // One half is out: the other goes on.
    n.down(reg(2), true);
    n.pass(300);
    assert_eq!(
        (taken(&n, 10), taken(&n, 20)),
        (Ok(()), Err(Doubt::NotConfirmed))
    );
    // Its devices move over to the first: confirmed again, though the
    // dead one had a newer version.
    half(&mut n, reg(1), 2, 20);
    n.pass(1);
    assert_eq!(taken(&n, 20), Ok(()));
    // One is taken off the list: what only it held is gone.
    n.s.set_registries(n.now, &[named(2)]);
    n.pass(1);
    assert!(n.s.get(Kind::Sender, id(11)).is_none());
}

#[test]
fn two_named_registries_that_differ_are_in_conflict_until_they_agree() {
    let conflict = |a, b| {
        Err(Doubt::Conflict(Conflict {
            shown: reg(a).addr,
            other: reg(b).addr,
        }))
    };
    let setup = || {
        let mut n = Net::new(Config::default());
        n.named = true;
        for k in [1, 2] {
            half(&mut n, reg(k), 1, 10);
        }
        n.s.set_registries(n.now, &[named(1), named(2)]);
        n.pass(2);
        assert_eq!(taken(&n, 10), Ok(()));
        n
    };
    let sender = |label: &str, device: u32, host: &str| {
        json!({"id": id(11), "version": "1:0", "label": label, "device_id": id(device),
            "manifest_href": format!("http://{host}/a.sdp")})
    };
    // Its label (two that were swapped: "Mic" is really "Playback"), its
    // transport file, its Device.
    for other in [
        sender("Playback", 10, "192.0.2.51"),
        sender("Mic", 10, "192.0.2.66"),
        sender("Mic", 12, "192.0.2.51"),
    ] {
        let mut n = setup();
        n.put_more(reg(2), Kind::Sender, id(11), Some(other));
        n.pass(1);
        assert_eq!(taken(&n, 10), conflict(1, 2));
        // They agree again.
        n.put_more(
            reg(2),
            Kind::Sender,
            id(11),
            Some(sender("Mic", 10, "192.0.2.51")),
        );
        n.pass(1);
        assert_eq!(taken(&n, 10), Ok(()));
    }
    // Its Device's Node, address and label.
    for (node, host, label) in [
        (2, "192.0.2.51", "Stagebox"),
        (1, "192.0.2.66", "Stagebox"),
        (1, "192.0.2.51", "Other box"),
    ] {
        let mut n = setup();
        let device = json!({"id": id(10), "version": "1:0", "label": label, "node_id": id(node),
            "controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
                "href": format!("http://{host}/x-nmos/connection/v1.1/")}]});
        n.put_more(reg(2), Kind::Device, id(10), Some(device));
        n.pass(1);
        assert_eq!(taken(&n, 10), conflict(1, 2), "{node} {host} {label}");
        // And it is said of the Device itself, where that is shown.
        let of_it = n.s.get(Kind::Device, id(10)).unwrap().conflict;
        let (shown, other) = (reg(1).addr, reg(2).addr);
        assert_eq!(
            of_it,
            Some(Conflict { shown, other }),
            "{node} {host} {label}"
        );
        // The person removes one: the other's word.
        n.s.set_registries(n.now, &[named(1)]);
        n.pass(1);
        assert_eq!(taken(&n, 10), Ok(()));
    }
    // One that does not have the Device yet says nothing of it; and a
    // registry that is out contradicts nobody.
    let mut n = setup();
    n.put_more(reg(2), Kind::Device, id(10), None);
    n.pass(1);
    assert_eq!(taken(&n, 10), Ok(()));
    n.put_device(reg(2), 5, 10, "192.0.2.66", 7);
    n.pass(1);
    assert_eq!(taken(&n, 10), conflict(2, 1), "the newest is shown");
    n.down(reg(2), true);
    n.pass(1);
    assert_eq!(taken(&n, 10), Ok(()));
}

fn held(n: &Net) -> AsHeld<'_> {
    AsHeld {
        held: &n.s,
        peers: &all,
    }
}

#[test]
fn nothing_is_taken_from_a_sender_in_doubt() {
    let mut n = Net::new(Config::default());
    half(&mut n, reg(1), 1, 10);
    half(&mut n, reg(1), 2, 20);
    let receiver =
        |label: &str| json!({"id": id(22), "version": "1:0", "label": label, "device_id": id(20)});
    n.put_more(reg(1), Kind::Receiver, id(22), Some(receiver("In 1")));
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(2);
    let shown = Shown::of(&n.s, id(11), &all).unwrap();
    let target = Target::of(&n.s, Side::Receiver, id(22), &all).unwrap();
    assert_eq!(target.to_string(), "\"In 1\" on \"Stagebox\"");
    let make = |n: &Net, shown: &Shown| {
        Operation::new(
            target.control.clone(),
            Side::Receiver,
            vec![Item::connect(id(22), shown.clone(), "v=0\r\n").on(target.clone())],
            When::Now,
            CallId(0),
            Limits5::default(),
            &held(n),
        )
    };
    let mut under_way = make(&n, &shown).unwrap();
    // The registry goes away. What is under way goes on: nothing says
    // that the Sender is another. What begins now does not, also when the
    // person had looked before.
    n.down(reg(1), true);
    n.pass(1);
    under_way.compare(&held(&n));
    assert_eq!(under_way.outcome(id(22)), Some(&Said::Waiting));
    let refused = Some(OperationFault::TargetInDoubt(id(22), Doubt::NotConfirmed));
    assert_eq!(make(&n, &shown).err(), refused);
    let now = Shown::of(&n.s, id(11), &all).unwrap();
    assert_eq!(make(&n, &now).err(), refused);
    // It is another: that stops what is under way too.
    n.down(reg(1), false);
    n.put_device(reg(1), 1, 10, "192.0.2.66", 3);
    n.pass(70);
    under_way.compare(&held(&n));
    let out = under_way.outcome(id(22)).unwrap();
    assert!(matches!(out, Said::SenderChanged { .. }), "{out:?}");
    // The Receiver is another, by its name or by where it is controlled:
    // the review of ac0ee53 found a held Take that went on when "In 1" was
    // "Main PA" by then.
    let shown = Shown::of(&n.s, id(11), &all).unwrap();
    let mut held_take = make(&n, &shown).unwrap();
    assert_eq!(held_take.outcome(id(22)), Some(&Said::Waiting));
    n.put_more(reg(1), Kind::Receiver, id(22), Some(receiver("Main PA")));
    n.pass(1);
    held_take.compare(&held(&n));
    assert_eq!(
        held_take.outcome(id(22)).unwrap().to_string(),
        "Changed meanwhile: was \"In 1\" on \"Stagebox\", is now \"Main PA\" on \"Stagebox\""
    );
    n.put_more(reg(1), Kind::Receiver, id(22), Some(receiver("In 1")));
    n.put_device(reg(1), 2, 20, "192.0.2.77", 4);
    n.pass(1);
    assert_eq!(
        make(&n, &shown)
            .unwrap()
            .outcome(id(22))
            .unwrap()
            .to_string(),
        "Changed meanwhile: was \"In 1\" on \"Stagebox\", is now \"In 1\" on \"Stagebox\" \
         (controlled at another address, 192.0.2.77:80)"
    );
    // The next registry has the Sender, and not its Device yet: the
    // Device's name is only what the old one said.
    n.s.set_registries(n.now, &[found(1, 10), found(2, 20)]);
    n.put(reg(2), 1, Some(1));
    n.put_device(reg(2), 1, 10, "192.0.2.66", 3);
    n.put_more(reg(2), Kind::Device, id(10), None);
    n.down(reg(1), true);
    n.pass(35);
    assert!(n.s.get(Kind::Sender, id(11)).unwrap().confirmed);
    let shown = Shown::of(&n.s, id(11), &all).unwrap();
    assert_eq!(
        (&*shown.device_label, shown.doubt),
        ("Stagebox", Some(Doubt::NotConfirmed))
    );
}

#[test]
fn a_thousand_nodes_are_read_themselves_when_there_is_no_registry() {
    let mut n = Net::new(Config::default());
    n.nodes = true;
    let at = |k: usize| -> At {
        format!("10.1.{}.{}:80", k / 250, k % 250 + 1)
            .parse()
            .unwrap()
    };
    let all: Vec<At> = (0..MAX_NODES + 5).map(at).collect();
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
    // A registry appears: it alone is read.
    n.put(reg(1), 7, Some(2));
    n.s.set_registries(n.now, &[found(1, 10)]);
    for _ in 0..80 {
        n.now += secs(1);
        n.settle();
    }
    assert_eq!(
        (n.s.mirrors().count(), n.labels()),
        (1, vec!["node 7 at 2".to_string()])
    );

    // Two that say they are the same Node, and are not.
    let mut n = Net::new(Config::default());
    n.nodes = true;
    n.host(reg(1)).holds.insert(7, 1);
    n.host(reg(2)).holds.insert(7, 2);
    n.s.set_nodes(n.now, &[reg(1), reg(2)]);
    n.settle();
    assert!(n.s.get(Kind::Node, id(7)).unwrap().conflict.is_some());
}

#[test]
fn a_node_that_does_not_answer_is_known_to_be_silent() {
    let mut n = Net::new(Config::default());
    n.nodes = true;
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
fn one_first_grain_and_sixteen_calls_are_under_way_at_most() {
    // Two registries, and nothing is answered but the one request.
    let mut s = Sources::new(Config::default(), Limits::default(), 9);
    s.set_registries(secs(1), &[named(1), named(2)]);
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
    let nodes: Vec<At> = (1..=40).map(reg).collect();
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

#[test]
fn sixteen_announced_first_do_not_hide_the_right_one() {
    let mut n = Net::new(Config::default());
    let mut many: Vec<Found> = (10..30).map(|k| found(k, 50)).collect();
    many.push(found(2, 1));
    many.push(named(1));
    n.put(reg(1), 1, Some(1));
    n.s.set_registries(n.now, &many);
    n.pass(1);
    let first: Vec<At> = n.s.registries().map(|(f, _)| f.addr).take(2).collect();
    assert_eq!(
        (first, n.s.not_listed().0),
        (vec![reg(1), reg(2)], 22 - MAX_REGISTRIES)
    );
    assert_eq!(
        n.standings()[..2],
        [LIVE, Standing::NotUsed(NotUsed::OthersNamed)]
    );
}

#[test]
fn what_is_found_is_bounded() {
    let mut n = Net::new(Config::default());
    n.named = true;
    let many: Vec<Found> = (1..=20).map(named).collect();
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
fn no_registry_leaves_the_next_one_without_room() {
    let of = |n: &Net, k: u8| {
        let mut all = n.s.mirrors();
        let m = all.find(|m| m.source().addr == reg(k));
        m.unwrap().len()
    };
    let full = || {
        let mut config = Config::default();
        config.max_resources = 400;
        let mut n = Net::new(config);
        for k in 0..1_000 {
            n.put(reg(1), k, Some(1));
            n.put(reg(2), k + 2_000, Some(1));
        }
        n
    };
    // The one that was found has all of it. The next finds half at once,
    // and all of it when what the first had is gone.
    let mut n = full();
    n.s.set_registries(n.now, &[found(1, 10), found(2, 20)]);
    n.pass(5);
    assert_eq!(of(&n, 1), 400);
    n.down(reg(1), true);
    n.pass(40);
    assert_eq!((of(&n, 2), n.s.held().1), (200, 400));
    n.pass(400);
    assert_eq!((of(&n, 2), n.s.held().1), (400, 400));
    // Two that a person named have equal parts, whoever comes first.
    let mut n = full();
    n.named = true;
    n.s.set_registries(n.now, &[named(1), named(2)]);
    n.pass(5);
    assert_eq!((of(&n, 1), of(&n, 2)), (200, 200));
}

#[test]
fn the_bound_holds_whoever_comes_and_no_node_loses_by_it() {
    // Found by fuzzing: a registry on trial had filled all there is, and
    // the Nodes' lists came on top. (`check` holds it to the bound at
    // every step.)
    let small = || {
        let mut config = Config::default();
        config.max_resources = 400;
        config
    };
    let count = |n: &Net, k: u8| {
        let mut all = n.s.mirrors();
        all.find(|m| m.source().addr == reg(k))
            .map_or(0, Mirror::len)
    };
    let node = |n: &mut Net, k: u8| n.put(reg(k), u32::from(k), Some(1));
    let mut n = Net::new(small());
    n.nodes = true;
    for k in 0..1_000 {
        n.put(reg(1), k + 2_000, Some(1));
    }
    node(&mut n, 50);
    n.s.set_nodes(n.now, &[reg(50)]);
    n.pass(1);
    n.s.set_registries(n.now, &[found(1, 10)]);
    n.pass(5);
    assert!(n.s.trying().is_some());
    assert_eq!(count(&n, 1), 399, "what the Node leaves");
    // More Nodes come: each whole, and the one on trial yields.
    let nodes: Vec<At> = (50..70).map(reg).collect();
    for k in 51..70 {
        node(&mut n, k);
    }
    n.s.set_nodes(n.now, &nodes);
    n.pass(3);
    assert_eq!((n.labels().len(), count(&n, 1)), (20, 380));
    // It takes over, and has all but half of a half for what was there.
    n.pass(80);
    assert_eq!((n.s.mirrors().count(), count(&n, 1)), (1, 400));

    // A second named registry: equal parts, and what is over is put out.
    let mut n = Net::new(small());
    n.named = true;
    for k in 0..1_000 {
        n.put(reg(1), k, Some(1));
        n.put(reg(2), k + 2_000, Some(1));
    }
    n.s.set_registries(n.now, &[named(1)]);
    n.pass(5);
    assert_eq!(count(&n, 1), 400);
    n.s.set_registries(n.now, &[named(1), named(2)]);
    n.pass(5);
    assert_eq!((count(&n, 1), count(&n, 2)), (200, 200));
    // And alone again it has all.
    n.s.set_registries(n.now, &[named(1)]);
    n.pass(400);
    assert_eq!(count(&n, 1), 400);
}

#[test]
fn a_large_node_keeps_what_it_has_when_more_are_announced() {
    // An eighth of all at most, and that is not taken from it by others'
    // announcements.
    let mut config = Config::default();
    config.max_resources = 800;
    let mut n = Net::new(config);
    n.nodes = true;
    n.hosts.entry(reg(1)).or_default().senders = 80;
    n.hosts.entry(reg(1)).or_default().holds.insert(1, 1);
    n.s.set_nodes(n.now, &[reg(1)]);
    n.pass(3);
    let held = |n: &Net| {
        let mut all = n.s.mirrors();
        all.find(|m| m.source().addr == reg(1)).unwrap().len()
    };
    assert_eq!(held(&n), 81);
    let many: Vec<At> = (1..=200).map(reg).collect();
    for k in 2..=200u8 {
        n.put(reg(k), u32::from(k), Some(1));
    }
    n.s.set_nodes(n.now, &many);
    n.pass(60);
    assert_eq!((held(&n), n.labels().len()), (81, 200));
}

#[test]
fn a_device_of_five_thousand_senders_is_read_once_for_all() {
    // Two named registries hold the same Device with 5,000 Senders: its
    // text was read again for each (7.1 s).
    let mut n = Net::new(Config::default());
    n.named = true;
    let senders: Vec<Uuid> = (0..5_000).map(|k| id(k + 100)).collect();
    let device = json!({"id": id(10), "version": "1:0", "label": "Big", "node_id": id(1),
        "senders": senders, "controls": []});
    for at in [reg(1), reg(2)] {
        n.host(at).holds.insert(1, 1);
        let more = &mut n.host(at).more;
        more.insert((1, id(10)), device.clone());
        for s in &senders {
            let sender = json!({"id": s, "version": "1:0", "label": "Mic", "device_id": id(10)});
            more.insert((4, *s), sender);
        }
    }
    n.s.set_registries(n.now, &[named(1), named(2)]);
    while let Some(call) = n.s.poll(n.now) {
        n.act(call);
    }
    let from = std::time::Instant::now();
    let seen = n.s.iter(Kind::Sender);
    let good = seen
        .filter(|(_, s)| s.confirmed && s.conflict.is_none())
        .count();
    let took = from.elapsed();
    println!("5,000 Senders of one Device, two registries: {took:?}");
    assert_eq!(good, 5_000);
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[test]
fn a_socket_that_ended_by_itself_is_not_asked_to_be_closed() {
    // The night of 12-25, seed 359000000 on. A registry that never stays
    // is left for the next at the moment it drops: the first of its sockets
    // to end lets go of the others, which end by themselves just after.
    let mut n = Net::new(Config::default());
    n.s.set_registries(n.now, &[found(1, 10), found(2, 20)]);
    for _ in 0..40 {
        // Never up for ten seconds, and up when it has been so for thirty.
        let drops = n.now < secs(22) || n.now >= secs(31);
        if drops && n.standings()[0] == LIVE {
            n.down(reg(1), true);
            n.down(reg(1), false);
        }
        n.pass(1);
    }
    // (`Net::act` takes no `Close` for a socket that is not open.)
    assert_eq!(n.s.reading(), Some(found(2, 20)), "the next is read");
    assert_eq!(n.sockets.len(), Kind::ALL.len(), "and only its sockets are");
}

/// Registries and Nodes that come, go and hold what they like, at
/// random. `check` and `settle` hold it to its rules at every step; and
/// when the world is quiet again, what is listed is what there is.
#[test]
fn whatever_happens_the_list_is_what_the_sources_hold() {
    for seed in seeds(1, 200) {
        // (Shown when it fails, wherever that is.)
        println!("seed {seed}");
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut below = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut n = Net::new(Config::default());
        n.nodes = true;
        n.named = seed % 2 == 0;
        let listed = if n.named {
            [named(1), named(2), found(3, 20)]
        } else {
            [found(1, 10), found(2, 10), found(3, 20)]
        };
        let own = [reg(100), reg(101)];
        for (k, addr) in own.iter().enumerate() {
            n.host(*addr).holds.insert(50 + k as u32, 1);
        }
        for step in 0..60u32 {
            let at = reg(1 + below(3) as u8);
            match below(8) {
                0 => {
                    let some = listed.iter().filter(|_| below(4) > 0);
                    let some: Vec<Found> = some.copied().collect();
                    n.s.set_registries(n.now, &some);
                }
                1 => {
                    let some = own.iter().filter(|_| below(4) > 0);
                    let some: Vec<At> = some.copied().collect();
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
        // What the one that is read holds, or what both that are named.
        let read: Vec<At> = n.s.mirrors().map(|m| m.source().addr).collect();
        assert_eq!(read.len(), if n.named { 2 } else { 1 }, "seed {seed}");
        let want: BTreeSet<Uuid> = read
            .iter()
            .flat_map(|at| n.hosts[at].holds.keys().map(|k| id(*k)))
            .collect();
        let got: BTreeSet<Uuid> = n.s.iter(Kind::Node).map(|(id, _)| id).collect();
        assert_eq!(got, want, "seed {seed}");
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
fn one_that_the_dns_server_names_is_tried_before_all_that_announce_themselves() {
    let by_dns = |n: u8, priority: u32| Found {
        by_dns: true,
        ..found(n, priority)
    };
    let mut n = Net::new(Config::default());
    for k in [1, 2, 7] {
        n.put(reg(k), u32::from(k), Some(1));
    }
    let dns = by_dns(7, 90);
    n.s.set_registries(n.now, &[found(1, 0), dns, found(2, 1)]);
    n.pass(3);
    assert_eq!(
        (n.s.reading(), n.labels()),
        (Some(dns), vec!["node 7 at 1".into()])
    );
    // (Not even one of the same priority is like it.)
    n.s.set_registries(n.now, &[found(1, 90), dns]);
    assert!(n.s.others_like_it().is_empty());
    n.s.set_registries(n.now, &[found(1, 90), dns, by_dns(8, 90)]);
    assert_eq!(n.s.others_like_it(), [reg(8)]);
    // At one address by both ways: the server's word counts.
    n.s.set_registries(n.now, &[found(7, 1), dns, found(1, 0)]);
    assert_eq!(n.s.reading(), Some(dns));

    // It is out: one that announces itself takes its place, and stays as
    // long as it answers.
    n.down(reg(7), true);
    n.pass(60);
    assert_eq!(n.s.reading(), Some(found(1, 0)));
    n.down(reg(7), false);
    n.pass(60);
    assert_eq!(n.s.reading(), Some(found(1, 0)));
    // It stands by, and is not used for development, nor beside a named one.
    n.s.set_registries(n.now, &[by_dns(7, 100), found(1, 0)]);
    let development = Standing::NotUsed(NotUsed::Development);
    assert_eq!(n.s.standing(reg(7).addr), Some(development));
    n.s.set_registries(n.now, &[dns, named(2)]);
    assert_eq!(
        n.s.standing(reg(7).addr),
        Some(Standing::NotUsed(NotUsed::OthersNamed))
    );
}
