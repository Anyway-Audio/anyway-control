// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Hostile registries and Nodes: any answers, pages, Grains and ends of
//! sockets, in any order, to what the controller's sources ask, while the
//! registries and Nodes that are found change. What is held stays within
//! its bounds, the changes told add up to the list, only a live source
//! confirms, and one registry that was found is read at a time.

#![no_main]

mod script;

use std::collections::BTreeSet;
use anyway_control_nmos::controller::link::At;
use std::sync::OnceLock;
use std::time::Duration;

use anyway_control_nmos::controller::mirror::{
    Api, Call, CallId, Change, Closed, Config, Failure, Freshness, HttpAnswer, Outcome, SocketId,
};
use anyway_control_nmos::controller::sources::{Found, Limits, NotUsed, Sources};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::Uuid;
use libfuzzer_sys::fuzz_target;
use script::Script;
use serde_json::{json, Value};

fn at(n: usize) -> At {
    std::net::SocketAddr::from(([192, 0, 2, n as u8 + 1], 80)).into()
}

fn id(n: usize) -> Uuid {
    format!("5a5a5a5a-0000-4000-8000-{n:012x}").parse().unwrap()
}

fn resource(n: usize, version: usize) -> Value {
    json!({"id": id(n), "version": format!("{version}:0"), "label": format!("L{n}"),
        "node_id": id(1), "device_id": id(2), "manifest_href": "http://192.0.2.9/a.sdp",
        "controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
            "href": format!("http://192.0.2.{n}/x-nmos/connection/v1.1/")}]})
}

/// What honest ones say: pages, one resource, and Grains.
fn templates() -> &'static [String] {
    static T: OnceLock<Vec<String>> = OnceLock::new();
    T.get_or_init(|| {
        let mut all = vec!["[]".to_string(), "{}".into()];
        for v in 1..3 {
            all.push(json!([resource(1, v), resource(2, v), resource(3, v)]).to_string());
            all.push(resource(1, v).to_string());
            for n in 1..5 {
                let post = json!({"path": id(n), "post": resource(n, v)});
                let gone = json!({"path": id(n), "pre": resource(n, v)});
                all.push(json!({"grain": {"data": [post]}}).to_string());
                all.push(json!({"grain": {"data": [gone]}}).to_string());
            }
        }
        all.push(json!({"grain": {"data": []}}).to_string());
        for n in 0..4 {
            all.push(json!({"ws_href": format!("ws://{}/ws", at(n))}).to_string());
        }
        // As much as may be sent, of small ones and of one.
        let many: Vec<Value> = (10..120).map(|n| resource(n, 1)).collect();
        all.push(json!(many).to_string());
        let mut big = resource(6, 1);
        big["tags"] = json!({"a": ["x".repeat(6_000)]});
        all.push(json!([big]).to_string());
        all
    })
}

struct World {
    s: Sources,
    now: Duration,
    calls: Vec<CallId>,
    sockets: Vec<SocketId>,
    told: BTreeSet<(Kind, Uuid)>,
    named: bool,
    bytes: usize,
    resources: usize,
    at_once: usize,
}

impl World {
    /// Takes every call that is due: they end, or this would spin.
    fn poll(&mut self) {
        for _ in 0..5_000 {
            match self.s.poll(self.now) {
                Some(Call::Http { id, .. }) => {
                    assert!(self.s.addr_of(id).is_some());
                    self.calls.push(id);
                }
                Some(Call::Open { socket, addr, .. }) => {
                    assert!((0..12).any(|n| at(n).ip() == addr.ip()), "{addr}");
                    self.sockets.push(socket);
                }
                Some(Call::Close { socket }) => {
                    let place = self.sockets.iter().position(|s| *s == socket);
                    self.sockets.swap_remove(place.expect("closed twice"));
                }
                None => {
                    let wake = self.s.wake_at(self.now);
                    assert!(wake.is_none_or(|at| at > self.now), "it would spin");
                    return;
                }
            }
        }
        panic!("calls without end");
    }

    fn check(&mut self) {
        let (memory, count) = self.s.held();
        assert!(memory <= self.bytes, "{memory} bytes held");
        assert!(count <= self.resources, "{count} resources held");
        let mirrors = self.s.mirrors();
        let read = mirrors.filter(|m| m.source().api == Api::Query).count();
        assert!(self.named || read <= 1, "two that were found");
        let mut listed = BTreeSet::new();
        for kind in Kind::ALL {
            for (id, seen) in self.s.iter(kind) {
                assert!(listed.insert((kind, id)));
                let live = self
                    .s
                    .mirrors()
                    .any(|m| m.source() == seen.source && m.freshness() == Freshness::Live);
                assert!(!seen.confirmed || live, "confirmed by one that is out");
                assert!(seen.conflict.is_none() || seen.confirmed);
            }
        }
        let events = self.s.take_events();
        if events.overflowed {
            self.told.clone_from(&listed);
        }
        for (kind, id, change) in events.changes {
            assert!(match change {
                Change::Added => self.told.insert((kind, id)),
                Change::Removed => self.told.remove(&(kind, id)),
                Change::Changed => self.told.contains(&(kind, id)),
            });
        }
        assert_eq!(self.told, listed);
    }
}

fuzz_target!(|data: &[u8]| {
    let mut script = Script::new(data);
    let mut config = Config::small();
    config.max_resources = 60;
    config.max_bytes = 40 << 10;
    config.max_events = 40;
    config.max_resource_bytes = 8 << 10;
    config.pinned_bytes = 8 << 10;
    config.page_bytes = 64 << 10;
    config.sync_grain_bytes = 64 << 10;
    config.grain_bytes = 32 << 10;
    let (bytes, resources) = (config.max_bytes, config.max_resources);
    let mut limits = Limits::default();
    limits.calls = 4;
    let at_once = limits.calls;
    let mut w = World {
        s: Sources::new(config, limits, 1),
        now: Duration::from_secs(1),
        calls: Vec::new(),
        sockets: Vec::new(),
        told: BTreeSet::new(),
        named: false,
        bytes,
        resources,
        at_once,
    };
    let texts: Vec<&str> = templates().iter().map(String::as_str).collect();
    for _ in 0..200 {
        if script.is_over() {
            break;
        }
        match script.below(9) {
            0 => {
                let long = [10, 1_000, 5_000, 31_000][script.below(4)];
                w.now += Duration::from_millis(long);
            }
            1 | 2 if !w.calls.is_empty() => {
                let n = script.below(w.calls.len());
                let call = w.calls.swap_remove(n);
                let how = script.byte();
                let outcome = match how & 15 {
                    0 => Outcome::Failed(Failure::Timeout),
                    1 => Outcome::Failed(Failure::NoConnection),
                    2 => Outcome::TooLarge { paging_until: None },
                    _ => Outcome::Answer(HttpAnswer {
                        status: [200, 200, 201, 200, 404, 501, 500, 301][usize::from(how >> 5)],
                        paging_until: (how & 16 != 0).then(|| format!("{}:0", script.byte())),
                        body: script.text(&texts),
                    }),
                };
                w.s.answer(w.now, call, outcome);
            }
            3 if !w.sockets.is_empty() => {
                let n = script.below(w.sockets.len());
                w.s.opened(w.now, w.sockets[n]);
            }
            4 | 5 if !w.sockets.is_empty() => {
                let socket = w.sockets[script.below(w.sockets.len())];
                let text = script.text(&texts);
                w.s.grain(w.now, socket, &String::from_utf8_lossy(&text));
            }
            6 if !w.sockets.is_empty() => {
                let n = script.below(w.sockets.len());
                let socket = w.sockets.swap_remove(n);
                let why = [Closed::Other, Closed::TooLarge][script.below(2)];
                w.s.closed(w.now, socket, why);
            }
            7 => {
                let (some, how) = (script.byte(), script.byte());
                let some = (0..6).filter(|n| some & (1 << n) != 0);
                let found: Vec<Found> = some
                    .map(|n| Found {
                        addr: at(n),
                        priority: if how & 1 != 0 { n as u32 } else { 10 },
                        not_used: (how & 2 != 0 && n == 1).then_some(NotUsed::SignIn),
                        named: how & 12 == 12 && n < 3,
                        by_dns: how & 16 != 0,
                    })
                    .collect();
                w.named = found.iter().any(|f| f.named);
                w.s.set_registries(w.now, &found);
            }
            8 => {
                let some = script.byte();
                let some = (0..6).filter(|n| some & (1 << n) != 0);
                let nodes: Vec<At> = some.map(|n| at(n + 6)).collect();
                w.s.set_nodes(w.now, &nodes);
                if some_pinned(&mut script) {
                    w.s.set_pinned(&[(Kind::Node, id(1)), (Kind::Device, id(2))]);
                }
            }
            _ => {}
        }
        w.poll();
        w.check();
        // (Calls of a source that was let go are answered late, and count
        // for nothing.)
        let out = w.calls.iter().filter(|c| w.s.addr_of(**c).is_some());
        assert!(out.count() <= w.at_once, "too many calls out");
    }
});

fn some_pinned(script: &mut Script<'_>) -> bool {
    script.byte() & 1 != 0
}
