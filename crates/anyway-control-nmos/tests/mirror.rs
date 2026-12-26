// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The mirror against this crate's own registry, both with no I/O: every
//! call the mirror asks for is answered by `Registry::handle`, and every
//! Grain the registry gives is fed to the mirror. Then against made-up
//! answers, for what a hostile or broken source does.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use anyway_control_nmos::api::Request;
use anyway_control_nmos::controller::mirror::{
    Api, Call, CallId, Change, Closed, Config, Failure, Freshness, HttpAnswer, LinkFault, Mirror,
    Mode, Outcome, PolledWhy, SocketId, Source, StaleReason, RESOURCE_COST,
};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::registry::{self, ConnectionId, Now, Outgoing, Registry};
use anyway_control_nmos::TaiTime;
use serde_json::{json, Value};
use support::{engine, t};

#[path = "support/seeds.rs"]
mod random;
use random::seeds;

const HOST: &str = "192.0.2.5:8010";

fn source(api: Api) -> Source {
    Source {
        api,
        addr: HOST.parse().unwrap(),
    }
}

fn base() -> TaiTime {
    t(1_800_000_000, 0)
}

/// A registry, a mirror of it, and the wires between them.
struct Rig {
    r: Registry,
    m: Mirror,
    now: TaiTime,
    sockets: BTreeMap<SocketId, ConnectionId>,
    /// The registry answers 404 to a request for a subscription.
    no_subscriptions: bool,
    /// Every call the mirror asked for.
    calls: Vec<Call>,
    /// The most bytes of a message each socket takes.
    /// For each socket: the most bytes of its first message, of a later
    /// one, and whether the first has come.
    message_limits: BTreeMap<SocketId, (usize, usize, bool)>,
    /// The network is down: no call is answered, no socket opens.
    lose: bool,
    /// How long the registry takes over each HTTP answer.
    slow: Duration,
    /// HTTP answers are on their way and not yet given to the mirror,
    /// while Grains go on arriving: given by `deliver_late`.
    late: bool,
    on_their_way: Vec<(CallId, Outcome)>,
    /// How often the registry began again.
    restarts: u32,
}

fn resources() -> Vec<(&'static str, Value)> {
    let e = engine();
    fn j<T: serde::Serialize>(v: &T) -> Value {
        serde_json::to_value(v).unwrap()
    }
    let mut out = vec![("node", j(&e.node)), ("device", j(&e.device))];
    out.extend(e.sources.iter().map(|x| ("source", j(x))));
    out.extend(e.flows.iter().map(|x| ("flow", j(x))));
    out.extend(e.senders.iter().map(|x| ("sender", j(x))));
    out.extend(e.receivers.iter().map(|x| ("receiver", j(x))));
    out
}

/// A Source of the engine's Device, numbered.
fn numbered(n: u32, label: &str) -> Value {
    let template = resources()
        .into_iter()
        .find(|(kind, _)| *kind == "source")
        .unwrap()
        .1;
    let mut s = template;
    s["id"] = json!(format!("5a5a5a5a-0000-4000-8000-{n:012x}"));
    s["label"] = json!(label);
    s
}

fn rig_with(api: Api, config: Config) -> Rig {
    let mut rc = registry::Config::new(Uuid::new_v4([0x77; 16]));
    // No Node of these tests sends heartbeats.
    rc.expiry = Duration::from_secs(86_400);
    Rig {
        r: Registry::new(rc).unwrap(),
        m: Mirror::new(source(api), config, 7),
        now: base(),
        sockets: BTreeMap::new(),
        no_subscriptions: false,
        calls: Vec::new(),
        message_limits: BTreeMap::new(),
        lose: false,
        slow: Duration::ZERO,
        late: false,
        on_their_way: Vec::new(),
        restarts: 0,
    }
}

fn rig() -> Rig {
    rig_with(Api::Query, Config::default())
}

impl Rig {
    fn mono(&self) -> Duration {
        self.now.checked_sub(base()).unwrap().as_duration()
    }

    fn at(&self) -> Now {
        Now::new(self.now, self.mono())
    }

    fn advance(&mut self, d: Duration) {
        self.now = self.now.checked_add(TaiTime::from_duration(d)).unwrap();
    }

    fn tick(&mut self) -> Now {
        self.advance(Duration::from_millis(1));
        self.at()
    }

    fn post(&mut self, kind: &str, data: &Value) {
        let now = self.tick();
        let text = json!({"type": kind, "data": data}).to_string();
        let r = self.r.handle(
            &Request::new("POST", "/x-nmos/registration/v1.3/resource")
                .with_host(HOST)
                .with_json(text.as_bytes()),
            now,
        );
        assert!(
            r.status == 200 || r.status == 201,
            "{kind}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }

    fn delete(&mut self, plural: &str, id: &str) {
        let now = self.tick();
        let path = format!("/x-nmos/registration/v1.3/resource/{plural}/{id}");
        let r = self
            .r
            .handle(&Request::new("DELETE", &path).with_host(HOST), now);
        assert_eq!(r.status, 204, "{path}");
    }

    fn register_all(&mut self) {
        for (kind, data) in resources() {
            self.post(kind, &data);
        }
    }

    fn deliver(&mut self, out: Vec<Outgoing>) {
        for o in out {
            let socket = self
                .sockets
                .iter()
                .find(|(_, c)| **c == o.connection)
                .map(|(s, _)| *s);
            if let Some(socket) = socket {
                let now = self.mono();
                // As a client does: a message over the limit is not
                // read, and the socket closes.
                let limits = self.message_limits.get_mut(&socket).unwrap();
                let limit = if limits.2 { limits.1 } else { limits.0 };
                limits.2 = true;
                if o.text.len() > limit {
                    let connection = self.sockets.remove(&socket).unwrap();
                    self.r.disconnect(connection);
                    self.m.closed(now, socket, Closed::TooLarge);
                } else {
                    self.m.grain(now, socket, &o.text);
                }
            }
        }
    }

    /// Does one thing the mirror asked for.
    fn perform(&mut self, call: Call) {
        self.calls.push(call.clone());
        match call {
            Call::Http {
                id,
                method,
                target,
                body,
                limit,
                ..
            } => {
                if self.lose {
                    let now = self.mono();
                    self.m
                        .answer(now, id, Outcome::Failed(Failure::NoConnection));
                    return;
                }
                let now = self.tick();
                let mut req = Request::new(method, &target).with_host(HOST);
                let body = body.unwrap_or_default();
                if method == "POST" {
                    req = req.with_json(&body);
                }
                let outcome = if self.no_subscriptions && target.ends_with("/subscriptions") {
                    Outcome::Answer(HttpAnswer {
                        status: 404,
                        paging_until: None,
                        body: Vec::new(),
                    })
                } else {
                    let r = self.r.handle(&req, now);
                    let paging_until = r
                        .headers
                        .iter()
                        .find(|(name, _)| *name == "X-Paging-Until")
                        .map(|(_, v)| v.clone());
                    if r.body.len() > limit {
                        // As a client does: the head is read, the body
                        // is not.
                        Outcome::TooLarge { paging_until }
                    } else {
                        Outcome::Answer(HttpAnswer {
                            status: r.status,
                            paging_until,
                            body: r.body,
                        })
                    }
                };
                if self.late {
                    self.on_their_way.push((id, outcome));
                    return;
                }
                self.advance(self.slow);
                let now = self.mono();
                self.m.answer(now, id, outcome);
            }
            Call::Open {
                socket,
                target,
                first_message_limit,
                message_limit,
                ..
            } => {
                self.message_limits
                    .insert(socket, (first_message_limit, message_limit, false));
                let now = self.tick();
                let mono = self.mono();
                match self.r.websocket_target(&target) {
                    _ if self.lose => self.m.closed(mono, socket, Closed::Other),
                    Some(subscription) => {
                        let (connection, out) = self.r.connect(subscription, now).unwrap();
                        self.sockets.insert(socket, connection);
                        self.m.opened(mono, socket);
                        self.deliver(out);
                    }
                    None => self.m.closed(mono, socket, Closed::Other),
                }
            }
            Call::Close { socket } => {
                if let Some(connection) = self.sockets.remove(&socket) {
                    self.r.disconnect(connection);
                }
            }
        }
    }

    /// The answers that were on their way arrive.
    fn deliver_late(&mut self) {
        self.late = false;
        let now = self.mono();
        for (id, outcome) in std::mem::take(&mut self.on_their_way) {
            self.m.answer(now, id, outcome);
        }
        self.settle();
    }

    /// The network goes down: every socket ends.
    fn cut(&mut self) {
        self.lose = true;
        let now = self.mono();
        for (socket, connection) in std::mem::take(&mut self.sockets) {
            self.r.disconnect(connection);
            self.m.closed(now, socket, Closed::Other);
        }
    }

    /// The registry begins again, holding nothing, under an ID that it
    /// never had (as `anyway-nmos-registry` does).
    fn restart(&mut self) {
        self.restarts += 1;
        let mut own = [0x78; 16];
        own[..4].copy_from_slice(&self.restarts.to_be_bytes());
        let mut rc = registry::Config::new(Uuid::new_v4(own));
        rc.expiry = Duration::from_secs(86_400);
        self.r = Registry::new(rc).unwrap();
        let now = self.mono();
        for (socket, _) in std::mem::take(&mut self.sockets) {
            self.m.closed(now, socket, Closed::Other);
        }
    }

    /// Runs both sides until neither has anything to do at this time.
    fn settle(&mut self) {
        for _ in 0..10_000 {
            let now = self.mono();
            if let Some(call) = self.m.poll(now) {
                self.perform(call);
                continue;
            }
            let at = self.at();
            let out = self.r.poll(at);
            if out.is_empty() {
                return;
            }
            self.deliver(out);
        }
        panic!("the mirror and the registry never settled");
    }

    /// Lets time pass, then settles.
    fn pass(&mut self, d: Duration) {
        self.advance(d);
        self.settle();
    }

    /// What the registry's Query API lists for `kind`, by ID.
    fn listed(&mut self, kind: Kind) -> BTreeMap<String, Value> {
        let mut all = BTreeMap::new();
        let mut since = "0:0".to_string();
        loop {
            let now = self.tick();
            let path = format!(
                "/x-nmos/query/v1.3/{}?paging.order=create&paging.limit=1000&paging.since={since}",
                kind.plural()
            );
            let r = self
                .r
                .handle(&Request::new("GET", &path).with_host(HOST), now);
            assert_eq!(r.status, 200);
            let items: Vec<Value> = serde_json::from_slice(&r.body).unwrap();
            if items.is_empty() {
                return all;
            }
            since = r
                .headers
                .iter()
                .find(|(name, _)| *name == "X-Paging-Until")
                .map(|(_, v)| v.clone())
                .unwrap();
            all.extend(
                items
                    .into_iter()
                    .map(|v| (v["id"].as_str().unwrap().to_string(), v)),
            );
        }
    }

    fn held(&self, kind: Kind) -> BTreeMap<String, Value> {
        self.m
            .iter(kind)
            .map(|(id, e)| (id.to_string(), serde_json::from_str(&e.text).unwrap()))
            .collect()
    }

    /// The mirror holds exactly what a fresh read of the registry gives.
    fn assert_equal(&mut self) {
        let mut count = 0;
        for kind in Kind::ALL {
            let listed = self.listed(kind);
            assert_eq!(self.held(kind), listed, "{kind:?}");
            count += listed.len();
        }
        assert_eq!(self.m.len(), count);
        let bytes: usize = Kind::ALL
            .iter()
            .flat_map(|k| self.m.iter(*k))
            .map(|(_, e)| e.text.len())
            .sum();
        assert_eq!(self.m.bytes(), bytes);
    }
}

/// The memory a resource counts for.
fn taken(v: &Value) -> usize {
    v.to_string().len() + v["label"].as_str().unwrap().len() + RESOURCE_COST
}

fn id_of(v: &Value) -> Uuid {
    v["id"].as_str().unwrap().parse().unwrap()
}

#[test]
fn a_subscribed_mirror_holds_what_the_registry_holds_and_follows_it() {
    let mut b = rig();
    b.register_all();
    assert_eq!(b.m.freshness(), Freshness::Syncing);
    b.settle();
    assert_eq!(b.m.freshness(), Freshness::Live);
    assert_eq!(b.m.mode(), Mode::Subscribed);
    b.assert_equal();
    assert_eq!(b.m.len(), resources().len());
    // Six subscriptions were asked for, one for each kind, and six
    // WebSockets opened at the registry's own address.
    let posts = b
        .calls
        .iter()
        .filter(|c| matches!(c, Call::Http { method: "POST", .. }));
    assert_eq!(posts.count(), 6);
    let opens: Vec<_> = b
        .calls
        .iter()
        .filter_map(|c| match c {
            Call::Open { addr, .. } => Some(*addr),
            _ => None,
        })
        .collect();
    assert_eq!(
        opens,
        vec![HOST.parse::<std::net::SocketAddr>().unwrap(); 6]
    );
    // Everything is new to the caller, once.
    let events = b.m.take_events();
    assert!(!events.overflowed);
    assert_eq!(events.changes.len(), resources().len());
    assert!(events.changes.iter().all(|(_, _, c)| *c == Change::Added));
    assert!(b.m.take_events().changes.is_empty());

    // A change, an addition and a removal come as Grains.
    let all = resources();
    let (_, mut sender) = all.iter().find(|(k, _)| *k == "sender").unwrap().clone();
    sender["label"] = json!("renamed\u{7}");
    sender["version"] = json!("1800000100:0");
    b.post("sender", &sender);
    let extra = numbered(1, "one more");
    b.post("source", &extra);
    let (_, receiver) = all.iter().find(|(k, _)| *k == "receiver").unwrap().clone();
    b.delete("receivers", receiver["id"].as_str().unwrap());
    b.pass(Duration::from_millis(200));
    b.assert_equal();
    assert_eq!(b.m.freshness(), Freshness::Live);
    let entry = b.m.get(Kind::Sender, id_of(&sender)).unwrap();
    assert_eq!(&*entry.label, "renamed ");
    assert_eq!(entry.version, Some(t(1_800_000_100, 0)));
    let mut changes = b.m.take_events().changes;
    changes.sort_by_key(|(kind, _, _)| *kind);
    assert_eq!(
        changes,
        vec![
            (Kind::Source, id_of(&extra), Change::Added),
            (Kind::Sender, id_of(&sender), Change::Changed),
            (Kind::Receiver, id_of(&receiver), Change::Removed),
        ]
    );
}

/// After any sequence of changes, fed as the Grains the registry sends,
/// the mirror equals a fresh read.
#[test]
fn after_any_sequence_of_grains_the_mirror_equals_a_fresh_read() {
    for seed in seeds(1, 20) {
        let mut b = rig();
        b.register_all();
        b.settle();
        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut present = [false; 12];
        for step in 0..120 {
            let n = (next() % 12) as usize;
            match next() % 4 {
                0 | 1 => {
                    b.post("source", &numbered(n as u32, &format!("s{n} at {step}")));
                    present[n] = true;
                }
                2 if present[n] => {
                    let id = format!("5a5a5a5a-0000-4000-8000-{n:012x}");
                    b.delete("sources", &id);
                    present[n] = false;
                }
                // Now and then, the Grains are let through mid-way.
                _ => b.pass(Duration::from_millis(next() % 150)),
            }
        }
        b.pass(Duration::from_millis(200));
        b.assert_equal();
        assert_eq!(b.m.freshness(), Freshness::Live, "seed {seed}");
    }
}

#[test]
fn a_lost_socket_is_said_as_stale_and_ends_in_a_full_sync() {
    let mut b = rig();
    b.register_all();
    b.settle();
    let lost_at = b.mono();
    // One of the six WebSockets closes.
    let (socket, connection) = b.sockets.iter().next().map(|(s, c)| (*s, *c)).unwrap();
    b.r.disconnect(connection);
    b.sockets.remove(&socket);
    b.m.closed(lost_at, socket, Closed::Other);
    assert_eq!(
        b.m.freshness(),
        Freshness::Stale {
            since: Some(lost_at),
            reason: StaleReason::SocketClosed
        }
    );
    // What was held is kept, and nothing is asked before the backoff
    // (half a second to a second) but the closing of the other five.
    assert_eq!(b.m.len(), resources().len());
    b.calls.clear();
    b.settle();
    assert_eq!(b.calls.len(), 5);
    assert!(b.calls.iter().all(|c| matches!(c, Call::Close { .. })));
    let wake = b.m.wake_at(b.mono()).unwrap();
    let wait = wake - b.mono();
    assert!(wait >= Duration::from_millis(500) && wait <= Duration::from_secs(1));
    // Meanwhile the registry changes.
    let (_, receiver) = resources()
        .into_iter()
        .find(|(k, _)| *k == "receiver")
        .unwrap();
    b.delete("receivers", receiver["id"].as_str().unwrap());
    b.post("source", &numbered(3, "while away"));
    b.pass(Duration::from_millis(400));
    assert!(matches!(b.m.freshness(), Freshness::Stale { .. }));
    assert!(
        b.m.get(Kind::Receiver, id_of(&receiver)).is_some(),
        "kept while stale"
    );
    // After the backoff: a sync from the start, then live. It is the
    // same registry (its Grains carry the same `source_id`), which lost
    // nothing: what it no longer holds is gone, at once.
    b.pass(Duration::from_millis(700));
    assert_eq!(b.m.freshness(), Freshness::Live);
    assert!(b.m.instance().is_some());
    assert!(b.m.get(Kind::Receiver, id_of(&receiver)).is_none());
    assert_eq!(b.m.unconfirmed(), None);
    assert!(b.m.is_confirmed(Kind::Source, id_of(&numbered(3, ""))));
    b.assert_equal();
}

#[test]
fn the_backoff_doubles_to_its_bound() {
    let mut m = Mirror::new(source(Api::Query), Config::default(), 3);
    let mut now = Duration::ZERO;
    let mut waits = Vec::new();
    for _ in 0..9 {
        let Some(Call::Http { id, .. }) = m.poll(now) else {
            panic!("a subscription request was due");
        };
        // The other five are asked for too; one failure ends them all.
        while m.poll(now).is_some() {}
        m.answer(now, id, Outcome::Failed(Failure::NoConnection));
        assert_eq!(
            m.freshness(),
            Freshness::Stale {
                since: None,
                reason: StaleReason::Call(Failure::NoConnection)
            }
        );
        assert_eq!(m.poll(now), None);
        let wake = m.wake_at(now).unwrap();
        waits.push(wake - now);
        now = wake;
    }
    for (i, wait) in waits.iter().enumerate() {
        let full = Duration::from_secs(1 << i.min(6));
        assert!(*wait >= full / 2 && *wait <= full, "{i}: {wait:?}");
    }
}

#[test]
fn a_registry_without_subscriptions_is_read_by_pages() {
    let mut config = Config::default();
    config.page_limit = 3;
    let mut b = rig_with(Api::Query, config);
    b.no_subscriptions = true;
    b.register_all();
    for n in 0..10 {
        b.post("source", &numbered(n, &format!("s{n}")));
    }
    b.settle();
    assert_eq!(b.m.mode(), Mode::Polled(PolledWhy::NoSubscriptions));
    assert_eq!(b.m.freshness(), Freshness::Live);
    b.assert_equal();
    let stats = b.m.last_walk().unwrap();
    // Twelve Sources in pages of three: the ask for where the updates
    // stand, four pages and the empty one.
    let gets: Vec<&str> = b
        .calls
        .iter()
        .filter_map(|c| match c {
            Call::Http { target, .. } if target.contains("/sources?") => Some(target.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(gets.len(), 6);
    assert!(gets[0].ends_with("/sources?query.downgrade=v1.0&paging.order=update&paging.limit=1"));
    assert!(gets[1].ends_with(
        "/sources?query.downgrade=v1.0&paging.order=create&paging.limit=3&paging.since=0:0"
    ));
    assert!(stats.calls >= 17 && stats.bytes > 0);
    assert_eq!(stats.next_in, Duration::from_secs(30));
    // No `Link` was followed: every target is of the mirror's own making.
    assert!(b.calls.iter().all(|c| match c {
        Call::Http { target, .. } => target.starts_with("/x-nmos/query/v1.3/"),
        _ => true,
    }));

    // Nothing is asked until the ask for what changed is due (5 s).
    let gone: Uuid = "5a5a5a5a-0000-4000-8000-000000000004".parse().unwrap();
    b.delete("sources", &gone.to_string());
    b.post("source", &numbered(5, "changed"));
    b.post("source", &numbered(77, "new"));
    b.calls.clear();
    b.pass(Duration::from_secs(4));
    assert!(b.calls.is_empty());
    assert_eq!(b.m.wake_at(b.mono()).map(|w| w > b.mono()), Some(true));
    // It finds the change and the new one, in update order from where
    // the full walk began, and costs one call a kind and one more where
    // something changed. It cannot find the deletion.
    b.pass(Duration::from_secs(2));
    assert_eq!(b.calls.len(), 7, "{:?}", b.calls);
    assert!(b.calls.iter().all(|c| matches!(
        c,
        Call::Http { target, .. } if target.contains("&paging.order=update&paging.limit=3&paging.since=")
    )));
    let id5 = id_of(&numbered(5, ""));
    assert_eq!(&*b.m.get(Kind::Source, id5).unwrap().label, "changed");
    assert!(b.m.get(Kind::Source, id_of(&numbered(77, ""))).is_some());
    assert!(b.m.get(Kind::Source, gone).is_some(), "not seen yet");
    assert_eq!(b.m.freshness(), Freshness::Live);
    // Nothing changes: six calls each time, no more.
    b.calls.clear();
    b.pass(Duration::from_secs(5));
    assert_eq!(b.calls.len(), 6);
    // The next full walk (30 s after the first ended) finds the
    // deletion, and what a walk of a registry does not hold waits out
    // the grace time: not confirmed, then gone.
    b.pass(Duration::from_secs(25));
    assert!(b.m.get(Kind::Source, gone).is_some());
    assert!(!b.m.is_confirmed(Kind::Source, gone));
    assert_eq!(b.m.unconfirmed().unwrap().count, 1);
    b.pass(Duration::from_secs(31));
    assert!(b.m.get(Kind::Source, gone).is_none());
    b.assert_equal();
    assert_eq!(b.m.freshness(), Freshness::Live);
}

#[test]
fn a_polled_registry_is_asked_for_a_subscription_again_after_an_hour() {
    let posts = |b: &Rig| {
        let post = |c: &&Call| matches!(c, Call::Http { method: "POST", .. });
        b.calls.iter().filter(post).count()
    };
    // Lets time pass in steps no longer than a walk's interval.
    let pass = |b: &mut Rig, s: u64| {
        for _ in 0..s / 60 {
            b.pass(secs(60));
        }
    };
    let mut b = rig();
    b.no_subscriptions = true;
    b.register_all();
    b.settle();
    b.calls.clear();
    // It still has none: one request, and nothing else changes.
    pass(&mut b, 3_540);
    assert_eq!(posts(&b), 0);
    pass(&mut b, 120);
    assert_eq!(posts(&b), 1);
    assert_eq!(b.m.freshness(), Freshness::Live);
    assert_eq!(b.m.mode(), Mode::Polled(PolledWhy::NoSubscriptions));
    let _ = b.m.take_events();
    // An hour later it takes them: followed by Grains again, and
    // nothing that is there was ever gone.
    b.no_subscriptions = false;
    pass(&mut b, 3_600);
    assert_eq!(b.m.mode(), Mode::Subscribed);
    assert_eq!(b.m.freshness(), Freshness::Live);
    assert_eq!(b.m.take_events().changes, []);
    b.assert_equal();
    b.post("source", &numbered(3, "new"));
    b.pass(secs(1));
    assert!(b.m.get(Kind::Source, id_of(&numbered(3, ""))).is_some());
    b.assert_equal();
}

#[test]
fn a_registry_whose_grains_stay_too_large_is_tried_ever_less_often() {
    let mut config = Config::default();
    config.sync_grain_bytes = 2_000;
    let mut b = rig_with(Api::Query, config);
    b.register_all();
    b.post("source", &heavy(1, 5_000));
    b.settle();
    assert_eq!(b.m.mode(), Mode::Polled(PolledWhy::GrainTooLarge));
    let start = b.mono();
    let mut tries = Vec::new();
    for _ in 0..23 * 60 {
        b.calls.clear();
        b.pass(secs(60));
        if b.calls.iter().any(|c| matches!(c, Call::Open { .. })) {
            tries.push((b.mono() - start).as_secs() / 3_600);
        }
        assert_eq!(b.m.freshness(), Freshness::Live);
    }
    assert_eq!(tries, [1, 3, 7, 15]);
    b.assert_equal();
}

#[test]
fn a_grain_or_a_page_of_nothing_is_given_up_early() {
    // 16 MB of `1,1,1` took 4.4 s to read to its end.
    let ones = "1,".repeat(1_000_000);
    let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
    let (id, _) = http(&mut m, secs(1));
    m.answer(
        secs(1),
        id,
        Outcome::Answer(HttpAnswer {
            status: 201,
            paging_until: None,
            body: br#"{"ws_href":"ws://192.0.2.5:8010/ws"}"#.to_vec(),
        }),
    );
    let Some(Call::Open { socket, .. }) = m.poll(secs(1)) else {
        panic!("no socket")
    };
    m.opened(secs(1), socket);
    m.grain(
        secs(1),
        socket,
        &format!(r#"{{"grain":{{"data":[{ones}1]}}}}"#),
    );
    assert_eq!(m.malformed(), 4_097);
    assert!(matches!(
        m.freshness(),
        Freshness::Stale {
            reason: StaleReason::BadGrain,
            ..
        }
    ));
}

// ---- Made-up answers. ----

fn ok(body: Value) -> Outcome {
    Outcome::Answer(HttpAnswer {
        status: 200,
        paging_until: None,
        body: body.to_string().into_bytes(),
    })
}

fn page(body: Value, until: &str) -> Outcome {
    Outcome::Answer(HttpAnswer {
        status: 200,
        paging_until: Some(until.into()),
        body: body.to_string().into_bytes(),
    })
}

fn thing(n: u32) -> Value {
    json!({"id": format!("00000000-0000-4000-8000-{n:012x}"), "label": format!("thing {n}"), "version": "1:0"})
}

fn http(m: &mut Mirror, now: Duration) -> (CallId, String) {
    match m.poll(now) {
        // As it was before the mirror asked for older versions too
        // (`a_registry_is_asked_for_what_is_registered_at_older_versions`
        // looks at that).
        Some(Call::Http { id, target, .. }) => (
            id,
            target
                .replace("query.downgrade=v1.0&", "")
                .replace("?query.downgrade=v1.0", ""),
        ),
        other => panic!("an HTTP call was due, not {other:?}"),
    }
}

/// A Node API walk: `self` is one object, the five lists are not paged.
fn node_walk(m: &mut Mirror, now: Duration, lists: [Value; 5]) {
    let (id, target) = http(m, now);
    assert_eq!(target, "/x-nmos/node/v1.3/self");
    m.answer(now, id, ok(thing(1)));
    for (list, name) in
        lists
            .into_iter()
            .zip(["devices", "sources", "flows", "senders", "receivers"])
    {
        let (id, target) = http(m, now);
        assert_eq!(target, format!("/x-nmos/node/v1.3/{name}"));
        m.answer(now, id, ok(list));
    }
    // The removals of what was not seen are done in the polls after.
    while m.poll(now).is_some() {}
}

#[test]
fn a_node_api_is_walked_and_what_is_gone_is_removed() {
    let mut m = Mirror::new(source(Api::Node), Config::default(), 1);
    assert_eq!(m.mode(), Mode::Polled(PolledWhy::NodeApi));
    let now = Duration::from_secs(10);
    let empty = || json!([]);
    node_walk(
        &mut m,
        now,
        [
            json!([thing(2)]),
            json!([thing(3), thing(4)]),
            empty(),
            empty(),
            json!([thing(5)]),
        ],
    );
    assert_eq!(m.freshness(), Freshness::Live);
    assert_eq!(m.len(), 5);
    assert_eq!(m.iter(Kind::Source).count(), 2);
    assert_eq!(m.take_events().changes.len(), 5);
    // Not before the interval.
    assert_eq!(m.poll(now + Duration::from_secs(4)), None);
    assert_eq!(m.wake_at(now), Some(now + Duration::from_secs(5)));
    // The next walk: a Source is gone, the Receiver changed.
    let later = now + Duration::from_secs(5);
    let mut changed = thing(5);
    changed["label"] = json!("other");
    node_walk(
        &mut m,
        later,
        [
            json!([thing(2)]),
            json!([thing(4)]),
            empty(),
            empty(),
            json!([changed]),
        ],
    );
    assert_eq!(m.len(), 4);
    let id = |n: u32| id_of(&thing(n));
    assert_eq!(
        m.take_events().changes,
        vec![
            (Kind::Source, id(3), Change::Removed),
            (Kind::Receiver, id(5), Change::Changed),
        ]
    );
}

#[test]
fn the_interval_grows_with_the_time_and_the_size_of_a_walk() {
    // A walk that took 3 s: the next begins 30 s after its end.
    let mut m = Mirror::new(source(Api::Node), Config::default(), 1);
    let start = Duration::from_secs(100);
    let (id, _) = http(&mut m, start);
    m.answer(start, id, ok(thing(1)));
    for step in 1..=5u64 {
        let now = start + Duration::from_millis(600 * step);
        let (id, _) = http(&mut m, now);
        m.answer(now, id, ok(json!([])));
    }
    let end = start + Duration::from_secs(3);
    let stats = m.last_walk().unwrap();
    assert_eq!(stats.took, Duration::from_secs(3));
    assert_eq!(stats.next_in, Duration::from_secs(30));
    assert_eq!(m.poll(end + Duration::from_secs(29)), None);
    assert!(m.poll(end + Duration::from_secs(30)).is_some());

    // A walk of 4 MiB at 256 KiB/s: 16 s. And never more than the bound
    // (the same walk at 1 KiB/s would be over an hour: 300 s).
    for (rate, want) in [(256usize << 10, 16), (1 << 10, 300)] {
        let bytes = 4usize << 20;
        let mut config = Config::default();
        config.poll_bytes_per_sec = rate;
        config.page_bytes = bytes + 1024;
        config.max_resource_bytes = bytes + 1024;
        let mut m = Mirror::new(source(Api::Node), config, 1);
        let (id, _) = http(&mut m, start);
        let mut big = thing(1);
        big["description"] = json!("x".repeat(bytes));
        m.answer(start, id, ok(big));
        for _ in 0..5 {
            let (id, _) = http(&mut m, start);
            m.answer(start, id, ok(json!([])));
        }
        let next_in = m.last_walk().unwrap().next_in;
        assert_eq!(next_in.as_secs(), want, "{rate}");
    }
}

/// Drives a mirror through its subscriptions, answering each request
/// with `ws_href`. The mirror asks for one kind at a time and goes on
/// when that kind's first Grain has come: `first` gives it (by the
/// kind's place), or, with none, the mirror is left waiting for the
/// first. Gives back the sockets it asked to open.
fn drive(
    m: &mut Mirror,
    now: Duration,
    ws_href: &str,
    first: Option<&dyn Fn(usize) -> String>,
) -> Vec<SocketId> {
    let mut sockets = Vec::new();
    for _ in 0..100 {
        match m.poll(now) {
            Some(Call::Http {
                id, method: "POST", ..
            }) => {
                m.answer(now, id, ok(json!({"ws_href": ws_href})));
            }
            Some(Call::Open {
                socket,
                addr,
                first_message_limit,
                message_limit,
                ..
            }) => {
                assert_eq!(addr.ip(), source(Api::Query).addr.ip());
                assert_eq!(first_message_limit, m.config().sync_grain_bytes);
                assert_eq!(message_limit, m.config().grain_bytes);
                m.opened(now, socket);
                if let Some(first) = first {
                    m.grain(now, socket, &first(sockets.len()));
                }
                sockets.push(socket);
            }
            Some(Call::Close { .. }) => {}
            Some(other) => panic!("{other:?}"),
            None => break,
        }
    }
    sockets
}

/// Subscribes, and leaves the mirror waiting for its first Grain.
fn subscribe_all(m: &mut Mirror, now: Duration, ws_href: &str) -> Vec<SocketId> {
    drive(m, now, ws_href, None)
}

/// A whole sync: `things` as the Nodes, nothing of the other kinds, from
/// the Query API instance `instance` (none: the Grains do not say).
fn sync_nodes(
    m: &mut Mirror,
    now: Duration,
    things: &[Value],
    instance: Option<&str>,
) -> Vec<SocketId> {
    let first = |i: usize| {
        let all = if i == 0 { things } else { &[] };
        let mut g: Value = serde_json::from_str(&sync_of(all)).unwrap();
        if let Some(instance) = instance {
            g["source_id"] = json!(instance);
        }
        g.to_string()
    };
    let sockets = drive(m, now, WS, Some(&first));
    assert_eq!(sockets.len(), 6);
    assert_eq!(m.freshness(), Freshness::Live);
    sockets
}

fn grain(items: Vec<Value>) -> String {
    json!({"grain_type": "event", "grain": {"type": "urn:x-nmos:format:data.event", "topic": "/x/", "data": items}})
        .to_string()
}

fn sync_of(things: &[Value]) -> String {
    grain(
        things
            .iter()
            .map(|v| json!({"path": v["id"], "pre": v, "post": v}))
            .collect(),
    )
}

const WS: &str = "ws://192.0.2.5:8010/x-nmos/query/v1.3/subscriptions/s/ws";

/// A live subscribed mirror holding `things` as Nodes.
fn live_with(config: Config, things: &[Value]) -> (Mirror, Vec<SocketId>) {
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let now = Duration::from_secs(1);
    let sockets = sync_nodes(&mut m, now, things, None);
    while m.poll(now).is_some() {}
    assert_eq!(m.freshness(), Freshness::Live);
    (m, sockets)
}

#[test]
fn a_ws_href_that_points_elsewhere_is_never_opened() {
    for (href, fault) in [
        (
            "ws://198.51.100.7:8010/x-nmos/query/v1.3/subscriptions/s/ws",
            LinkFault::Elsewhere,
        ),
        ("ws://registry.example/ws", LinkFault::NotAnAddress),
        ("wss://192.0.2.5:8010/ws", LinkFault::Scheme),
        ("ws://127.0.0.1:22/", LinkFault::Loopback),
        ("ws://u@192.0.2.5:8010/ws", LinkFault::Userinfo),
    ] {
        let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
        let now = Duration::from_secs(1);
        let sockets = subscribe_all(&mut m, now, href);
        assert!(sockets.is_empty(), "{href}");
        assert_eq!(
            m.freshness(),
            Freshness::Stale {
                since: None,
                reason: StaleReason::Link(fault)
            }
        );
    }
    // An answer that is not a subscription at all.
    let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
    let (id, _) = http(&mut m, Duration::ZERO);
    m.answer(Duration::ZERO, id, ok(json!({"ws_href": 5})));
    assert!(matches!(
        m.freshness(),
        Freshness::Stale {
            reason: StaleReason::BadAnswer,
            ..
        }
    ));
}

#[test]
fn a_full_mirror_keeps_what_it_has_and_counts_what_it_left_out() {
    let mut config = Config::default();
    config.max_resources = 3;
    config.max_resource_bytes = 200;
    let things: Vec<Value> = (1..=5).map(thing).collect();
    let (mut m, sockets) = live_with(config, &things);
    assert_eq!(m.len(), 3);
    assert_eq!(m.left_out(), 2);
    // One that is held may change; a new one is still left out; one too
    // large is left out, and what was held of it stays.
    let now = Duration::from_secs(2);
    let mut renamed = thing(1);
    renamed["label"] = json!("renamed");
    let mut huge = thing(2);
    huge["description"] = json!("x".repeat(500));
    m.grain(
        now,
        sockets[0],
        &grain(vec![
            json!({"path": renamed["id"], "pre": thing(1), "post": renamed}),
            json!({"path": thing(9)["id"], "post": thing(9)}),
            json!({"path": huge["id"], "pre": thing(2), "post": huge}),
        ]),
    );
    assert_eq!(m.len(), 3);
    assert_eq!((m.left_out(), m.too_large()), (3, 1));
    assert_eq!(
        &*m.get(Kind::Node, id_of(&thing(1))).unwrap().label,
        "renamed"
    );
    assert_eq!(
        &*m.get(Kind::Node, id_of(&thing(2))).unwrap().label,
        "thing 2"
    );
    assert!(m.get(Kind::Node, id_of(&thing(9))).is_none());
    // A removal makes room.
    m.grain(
        now,
        sockets[0],
        &grain(vec![
            json!({"path": thing(3)["id"], "pre": thing(3)}),
            json!({"path": thing(9)["id"], "post": thing(9)}),
        ]),
    );
    assert!(m.get(Kind::Node, id_of(&thing(9))).is_some());
    assert_eq!(m.len(), 3);

    // The memory of the whole is bounded too.
    let mut config = Config::default();
    config.max_bytes = 2 * taken(&thing(1)) + 10;
    let (m, _) = live_with(config, &things);
    assert_eq!((m.len(), m.left_out()), (2, 3));
    assert!(m.bytes() < m.memory() && m.memory() <= m.config().max_bytes);
}

#[test]
fn what_cannot_be_read_is_skipped_and_counted_or_ends_in_stale() {
    let (mut m, sockets) = live_with(Config::default(), &[thing(1)]);
    let now = Duration::from_secs(2);
    // Items with no ID, an ID that is not one, a resource filed under
    // another's ID, a resource that is no object: skipped, counted.
    m.grain(
        now,
        sockets[0],
        &grain(vec![
            json!({"post": thing(2)}),
            json!({"path": "not-an-id", "post": thing(2)}),
            json!({"path": thing(3)["id"], "post": thing(2)}),
            json!({"path": thing(4)["id"], "post": "text"}),
            json!(7),
        ]),
    );
    assert_eq!((m.len(), m.malformed()), (1, 5));
    assert_eq!(m.freshness(), Freshness::Live);
    // A removal of what is not held is nothing.
    m.grain(
        now,
        sockets[0],
        &grain(vec![json!({"path": thing(8)["id"], "pre": thing(8)})]),
    );
    assert_eq!(m.len(), 1);
    // A Grain that is not one: stale, every socket closed, a full sync
    // after the backoff; what was held is kept.
    for bad in ["", "{", "[]", "{\"grain\": {\"data\": 5}}", "null"] {
        let (mut m, sockets) = live_with(Config::default(), &[thing(1)]);
        m.grain(now, sockets[3], bad);
        assert_eq!(
            m.freshness(),
            Freshness::Stale {
                since: Some(now),
                reason: StaleReason::BadGrain
            },
            "{bad:?}"
        );
        assert_eq!(m.len(), 1);
        let mut closes = 0;
        while let Some(call) = m.poll(now) {
            assert!(matches!(call, Call::Close { .. }));
            closes += 1;
        }
        assert_eq!(closes, 6);
        // A Grain on a socket that was closed is dropped.
        m.grain(now, sockets[0], &sync_of(&[]));
        assert_eq!(m.len(), 1);
    }
}

#[test]
fn a_first_grain_too_large_turns_the_mirror_to_polling_not_to_a_loop() {
    // The next first Grain would be as large: a resync would never end.
    let mut config = Config::default();
    config.sync_grain_bytes = 600;
    let mut m = Mirror::new(source(Api::Query), config.clone(), 5);
    let now = Duration::from_secs(1);
    let sockets = subscribe_all(&mut m, now, WS);
    // Told by the caller, which read no more than the limit...
    assert_eq!(sockets.len(), 1, "one kind at a time");
    m.closed(now, sockets[0], Closed::TooLarge);
    assert_eq!(m.mode(), Mode::Polled(PolledWhy::GrainTooLarge));
    assert_eq!(
        m.freshness(),
        Freshness::Stale {
            since: None,
            reason: StaleReason::ChangingToPolling
        }
    );
    // ...and the walk begins at once.
    let (_, target) = http(&mut m, now);
    assert_eq!(
        target,
        "/x-nmos/query/v1.3/nodes?paging.order=update&paging.limit=1"
    );
    // ...or seen here, should the caller have let one through.
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let sockets = subscribe_all(&mut m, now, WS);
    let big: Vec<Value> = (1..=20).map(thing).collect();
    m.grain(now, sockets[0], &sync_of(&big));
    assert_eq!(m.mode(), Mode::Polled(PolledWhy::GrainTooLarge));
    assert!(m.is_empty());
}

#[test]
fn a_later_grain_too_large_syncs_again_once_then_polls() {
    let mut config = Config::default();
    config.grain_bytes = 600;
    let (mut m, sockets) = live_with(config, &[thing(1)]);
    let now = Duration::from_secs(2);
    // A change too large to read: what it said is lost, so a sync.
    m.closed(now, sockets[2], Closed::TooLarge);
    assert_eq!(m.mode(), Mode::Subscribed);
    assert_eq!(
        m.freshness(),
        Freshness::Stale {
            since: Some(now),
            reason: StaleReason::GrainTooLarge
        }
    );
    assert_eq!(m.len(), 1);
    // The sync succeeds (the first Grain has its own, larger bound).
    let later = m.wake_at(now).unwrap().max(now + Duration::from_secs(1));
    let twenty: Vec<Value> = (1..=20).map(thing).collect();
    let sockets = sync_nodes(&mut m, later, &twenty, None);
    assert_eq!(m.len(), 20);
    // Again within ten minutes: this registry's changes do not fit, and
    // it is read by polling. Seen here this time, not told.
    let again = later + Duration::from_secs(500);
    m.grain(
        again,
        sockets[0],
        &grain(
            (30..60)
                .map(|n| json!({"path": thing(n)["id"], "post": thing(n)}))
                .collect(),
        ),
    );
    assert_eq!(m.mode(), Mode::Polled(PolledWhy::GrainTooLarge));
    assert_eq!(m.len(), 20);

    // Far apart, each is a sync of its own.
    let mut config = Config::default();
    config.grain_bytes = 600;
    let (mut m, sockets) = live_with(config, &[thing(1)]);
    m.closed(now, sockets[0], Closed::TooLarge);
    let later = now + Duration::from_secs(700);
    let sockets = sync_nodes(&mut m, later, &[], None);
    m.closed(later, sockets[0], Closed::TooLarge);
    assert_eq!(m.mode(), Mode::Subscribed);
}

#[test]
fn a_first_grain_that_never_comes_is_stale() {
    let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
    let now = Duration::from_secs(1);
    // The first Grain of the Nodes comes; the Devices' never does.
    let first = |i: usize| if i == 0 { sync_of(&[]) } else { "".into() };
    let mut sockets = Vec::new();
    while sockets.len() < 2 {
        match m.poll(now) {
            Some(Call::Http { id, .. }) => m.answer(now, id, ok(json!({"ws_href": WS}))),
            Some(Call::Open { socket, .. }) => {
                m.opened(now, socket);
                if sockets.is_empty() {
                    m.grain(now, socket, &first(0));
                }
                sockets.push(socket);
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(m.freshness(), Freshness::Syncing);
    // Nothing more is asked for meanwhile: one first Grain at a time.
    assert_eq!(m.poll(now), None);
    assert_eq!(m.wake_at(now), Some(now + Duration::from_secs(30)));
    assert_eq!(m.poll(now + Duration::from_secs(29)), None);
    let late = now + Duration::from_secs(30);
    assert!(matches!(m.poll(late), Some(Call::Close { .. })));
    assert!(matches!(m.poll(late), Some(Call::Close { .. })));
    assert_eq!(
        m.freshness(),
        Freshness::Stale {
            since: None,
            reason: StaleReason::NoFirstGrain
        }
    );
}

/// A polled registry mirror with pages of two, at its first call.
fn polled() -> Mirror {
    let mut config = Config::default();
    config.page_limit = 2;
    config.max_pages = 4;
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let (id, _) = http(&mut m, Duration::ZERO);
    m.answer(
        Duration::ZERO,
        id,
        Outcome::Answer(HttpAnswer {
            status: 404,
            paging_until: None,
            body: Vec::new(),
        }),
    );
    assert_eq!(m.mode(), Mode::Polled(PolledWhy::NoSubscriptions));
    cursor(&mut m, Duration::ZERO, "nodes");
    m
}

/// Answers the ask for where the updates of a kind stand.
fn cursor(m: &mut Mirror, now: Duration, plural: &str) {
    let (id, target) = http(m, now);
    assert_eq!(
        target,
        format!("/x-nmos/query/v1.3/{plural}?paging.order=update&paging.limit=1")
    );
    m.answer(now, id, page(json!([]), "9:0"));
}

#[test]
fn pages_must_move_on_and_end() {
    let now = Duration::ZERO;
    // A page that claims to end where it began, or before.
    for until in ["0:0", "5:0"] {
        let mut m = polled();
        let (id, _) = http(&mut m, now);
        m.answer(now, id, page(json!([thing(1), thing(2)]), "5:0"));
        let (id, target) = http(&mut m, now);
        assert!(target.ends_with("paging.since=5:0"), "{target}");
        m.answer(now, id, page(json!([thing(3)]), until));
        assert!(matches!(
            m.freshness(),
            Freshness::Stale {
                reason: StaleReason::PagingStuck,
                ..
            }
        ));
    }
    // Pages without end.
    let mut m = polled();
    for n in 1..=4u32 {
        let (id, _) = http(&mut m, now);
        m.answer(now, id, page(json!([thing(n)]), &format!("{n}:0")));
    }
    assert!(matches!(
        m.freshness(),
        Freshness::Stale {
            reason: StaleReason::TooManyPages,
            ..
        }
    ));
    // An `X-Paging-Until` that is no time; a body that is no list; a
    // status that is not 200; no answer.
    let bad: [(Outcome, StaleReason); 4] = [
        (page(json!([thing(1)]), "soon"), StaleReason::BadAnswer),
        (ok(json!({"id": 1})), StaleReason::BadAnswer),
        (
            Outcome::Answer(HttpAnswer {
                status: 503,
                paging_until: None,
                body: vec![],
            }),
            StaleReason::Status(503),
        ),
        (
            Outcome::Failed(Failure::Timeout),
            StaleReason::Call(Failure::Timeout),
        ),
    ];
    for (outcome, reason) in bad {
        let mut m = polled();
        let (id, _) = http(&mut m, now);
        m.answer(now, id, outcome);
        assert_eq!(
            m.freshness(),
            Freshness::Stale {
                since: None,
                reason
            }
        );
        // After the backoff the walk starts again from the first page.
        let wake = m.wake_at(now).unwrap();
        assert!(wake > now);
        cursor(&mut m, wake, "nodes");
        let (_, target) = http(&mut m, wake);
        assert!(target.contains("/nodes?") && target.ends_with("paging.since=0:0"));
    }
    // An answer to a call the mirror no longer waits for is dropped.
    let mut m = polled();
    let (id, _) = http(&mut m, now);
    m.answer(now, id, Outcome::Failed(Failure::Timeout));
    m.answer(now, id, ok(json!([thing(1)])));
    m.answer(now, CallId(999), ok(json!([thing(1)])));
    assert!(m.is_empty());
}

#[test]
fn changes_are_merged_for_each_resource_and_bounded() {
    let (mut m, sockets) = live_with(Config::default(), &[thing(1)]);
    m.take_events();
    let now = Duration::from_secs(2);
    let id = |n: u32| id_of(&thing(n));
    // A resource changed a thousand times is one event.
    for n in 0..1_000 {
        let mut v = thing(1);
        v["label"] = json!(format!("label {n}"));
        m.grain(
            now,
            sockets[0],
            &grain(vec![json!({"path": v["id"], "post": v})]),
        );
    }
    assert_eq!(
        m.take_events().changes,
        vec![(Kind::Node, id(1), Change::Changed)]
    );
    // Added then removed is nothing; removed then added is a change;
    // the same again is nothing.
    let add = |n: u32| json!({"path": thing(n)["id"], "post": thing(n)});
    let del = |n: u32| json!({"path": thing(n)["id"], "pre": thing(n)});
    m.grain(
        now,
        sockets[0],
        &grain(vec![add(2), del(2), del(1), add(1), add(1)]),
    );
    assert_eq!(
        m.take_events().changes,
        vec![(Kind::Node, id(1), Change::Changed)]
    );
    // More resources changed than the bound: the caller is told to read
    // the store again, once.
    let mut config = Config::default();
    config.max_events = 10;
    let (mut m, sockets) = live_with(config, &[]);
    m.take_events();
    m.grain(now, sockets[0], &grain((1..=50).map(add).collect()));
    let events = m.take_events();
    assert!(events.overflowed && events.changes.is_empty());
    assert_eq!(m.len(), 50);
    m.grain(now, sockets[0], &grain(vec![del(1)]));
    let events = m.take_events();
    assert!(!events.overflowed);
    assert_eq!(events.changes, vec![(Kind::Node, id(1), Change::Removed)]);
}

#[test]
fn a_page_too_large_is_asked_for_again_with_half_as_many() {
    let now = Duration::ZERO;
    let mut config = Config::default();
    config.page_limit = 8;
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let (id, _) = http(&mut m, now);
    m.answer(
        now,
        id,
        Outcome::Answer(HttpAnswer {
            status: 404,
            paging_until: None,
            body: Vec::new(),
        }),
    );
    cursor(&mut m, now, "nodes");
    let too_large = |until: Option<&str>| Outcome::TooLarge {
        paging_until: until.map(str::to_string),
    };
    // 8, 4, 2, 1: the same place each time.
    for limit in [8, 4, 2, 1] {
        let (id, target) = http(&mut m, now);
        assert!(
            target.ends_with(&format!("paging.limit={limit}&paging.since=0:0")),
            "{target}"
        );
        // Also when the caller let it through, and when it only says
        // "too large".
        match limit {
            8 => m.answer(now, id, too_large(Some("3:0"))),
            4 => m.answer(now, id, Outcome::Failed(Failure::TooLarge)),
            2 => {
                let body = vec![b' '; (1 << 20) + 1];
                let answer = HttpAnswer {
                    status: 200,
                    paging_until: Some("2:0".into()),
                    body,
                };
                m.answer(now, id, Outcome::Answer(answer));
            }
            // One resource, and still too large: passed over by what
            // the head said.
            _ => m.answer(now, id, too_large(Some("1:0"))),
        }
        // No failure: still on its way to its first full walk.
        assert!(matches!(
            m.freshness(),
            Freshness::Stale {
                reason: StaleReason::ChangingToPolling,
                ..
            }
        ));
    }
    assert_eq!(m.too_large(), 1);
    // On from there, and the limit grows again with each page read.
    for (limit, since, until) in [(1, "1:0", "2:0"), (2, "2:0", "3:0"), (4, "3:0", "4:0")] {
        let (id, target) = http(&mut m, now);
        assert!(
            target.ends_with(&format!("paging.limit={limit}&paging.since={since}")),
            "{target}"
        );
        m.answer(now, id, page(json!([thing(limit)]), until));
    }
    assert_eq!(m.len(), 3);
    // A page of one too large whose head says it ends where it began:
    // there is no way past it.
    let stuck = |until: Option<&str>| {
        let mut config = Config::default();
        config.page_limit = 1;
        let mut m = Mirror::new(source(Api::Query), config, 5);
        let (id, _) = http(&mut m, now);
        let none = HttpAnswer {
            status: 404,
            paging_until: None,
            body: Vec::new(),
        };
        m.answer(now, id, Outcome::Answer(none));
        cursor(&mut m, now, "nodes");
        let (id, _) = http(&mut m, now);
        m.answer(now, id, too_large(until));
        m
    };
    assert_eq!(
        stuck(Some("0:0")).freshness(),
        Freshness::Stale {
            since: None,
            reason: StaleReason::PagingStuck
        }
    );
    // One whose head does not say where it ends: the kind is not read,
    // it is counted, and the walk goes on with the next kind.
    let mut m = stuck(None);
    assert_eq!(m.too_large(), 1);
    cursor(&mut m, now, "devices");
    // A registry that only ever says "too large" ends at the bound on
    // pages, not never.
    let mut config = Config::default();
    config.page_limit = 1 << 20;
    config.max_pages = 6;
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let (id, _) = http(&mut m, now);
    let none = HttpAnswer {
        status: 404,
        paging_until: None,
        body: Vec::new(),
    };
    m.answer(now, id, Outcome::Answer(none));
    cursor(&mut m, now, "nodes");
    for _ in 0..6 {
        let (id, _) = http(&mut m, now);
        m.answer(now, id, too_large(Some("0:0")));
    }
    assert!(matches!(
        m.freshness(),
        Freshness::Stale {
            reason: StaleReason::TooManyPages,
            ..
        }
    ));
}

#[test]
fn a_node_whose_list_is_too_large_is_still_read_for_the_rest() {
    let mut m = Mirror::new(source(Api::Node), Config::default(), 5);
    let start = Duration::from_secs(1);
    node_walk(
        &mut m,
        start,
        [
            json!([thing(2)]),
            json!([thing(3)]),
            json!([]),
            json!([]),
            json!([]),
        ],
    );
    assert_eq!((m.len(), m.too_large()), (3, 0));
    // The next walk: its Devices are too large to read. What was held
    // of them stays; a Source that is gone goes.
    let next = start + Duration::from_secs(5);
    let (id, _) = http(&mut m, next);
    m.answer(next, id, ok(thing(1)));
    let (id, target) = http(&mut m, next);
    assert!(target.ends_with("/devices"));
    m.answer(next, id, Outcome::TooLarge { paging_until: None });
    for _ in 0..4 {
        let (id, _) = http(&mut m, next);
        m.answer(next, id, ok(json!([])));
    }
    while m.poll(next).is_some() {}
    assert_eq!(m.freshness(), Freshness::Live);
    assert_eq!(m.too_large(), 1);
    assert!(m.get(Kind::Device, id_of(&thing(2))).is_some());
    assert!(m.get(Kind::Source, id_of(&thing(3))).is_none());
}

#[test]
fn a_share_of_the_budget_can_be_set_while_running() {
    let things: Vec<Value> = (1..=5).map(thing).collect();
    let (mut m, sockets) = live_with(Config::default(), &things);
    assert_eq!((m.len(), m.left_out()), (5, 0));
    // Its owner gives it less than it holds: nothing is put out, nothing
    // new is taken, what is held may still change.
    m.set_budget(3, m.memory() - 1);
    let now = Duration::from_secs(2);
    let add = |n: u32| json!({"path": thing(n)["id"], "post": thing(n)});
    m.grain(now, sockets[0], &grain(vec![add(6), add(1)]));
    assert_eq!((m.len(), m.left_out()), (5, 1));
    assert!(m.is_confirmed(Kind::Node, id_of(&thing(1))));
    // Under its share again, it takes what comes.
    let del = |n: u32| json!({"path": thing(n)["id"], "pre": thing(n)});
    m.grain(
        now,
        sockets[0],
        &grain(vec![del(1), del(2), del(3), add(6)]),
    );
    assert_eq!(m.len(), 3);
    assert!(m.get(Kind::Node, id_of(&thing(6))).is_some());
    // The bounds of a small device are smaller in every size.
    let (small, default) = (Config::small(), Config::default());
    assert!(small.max_bytes * 16 <= default.max_bytes);
    assert!(small.max_resources < default.max_resources);
    assert!(small.sync_grain_bytes < default.sync_grain_bytes);
    assert!(small.max_resource_bytes <= small.page_bytes);
}

#[test]
fn a_large_removal_is_spread_over_polls() {
    let mut config = Config::default();
    config.sweep_budget = 100;
    let many: Vec<Value> = (1..=1_000).map(thing).collect();
    let mut m = Mirror::new(source(Api::Node), config, 5);
    let now = Duration::from_secs(1);
    node_walk(
        &mut m,
        now,
        [
            Value::Array(many.clone()),
            json!([]),
            json!([]),
            json!([]),
            json!([]),
        ],
    );
    while m.poll(now).is_some() {}
    assert_eq!(m.len(), 1_001);
    // The next read holds ten of them.
    let later = now + Duration::from_secs(5);
    let (id, _) = http(&mut m, later);
    m.answer(later, id, ok(thing(1)));
    let (id, _) = http(&mut m, later);
    m.answer(later, id, ok(Value::Array(many[..10].to_vec())));
    // Nothing is removed in the call that brought the answer...
    assert_eq!(m.len(), 1_001);
    // ...and each poll looks at a hundred.
    assert_eq!(m.wake_at(later), Some(later));
    let mut polls = 0;
    while m.len() > 11 {
        let before = m.len();
        // (The poll also gives the walk's next call.)
        let _ = m.poll(later);
        assert!(before - m.len() <= 100);
        polls += 1;
        assert!(polls <= 20);
    }
    assert!(polls >= 9);
}

// The review of 12-22, finding 5: the cases it measured.

/// A Receiver of the engine's Device, numbered.
fn receiver(n: u32) -> Value {
    let template = resources()
        .into_iter()
        .find(|(kind, _)| *kind == "receiver")
        .unwrap()
        .1;
    let mut r = template;
    r["id"] = json!(format!("6b6b6b6b-0000-4000-8000-{n:012x}"));
    r["label"] = json!(format!("Receiver {n}"));
    r
}

#[test]
fn a_first_grain_of_2400_receivers_is_taken_by_subscription() {
    let mut rig = rig();
    rig.register_all();
    for n in 0..2_400 {
        rig.post("receiver", &receiver(n));
    }
    rig.settle();
    // The first Grain is the registry's whole state: over 1 MiB here.
    let whole: usize = rig.m.iter(Kind::Receiver).map(|(_, e)| e.text.len()).sum();
    assert!(whole > 1 << 20, "{whole}");
    assert_eq!(rig.m.mode(), Mode::Subscribed);
    assert_eq!(rig.m.freshness(), Freshness::Live);
    assert!(rig.m.iter(Kind::Receiver).count() >= 2_400);
    rig.assert_equal();
}

/// A Source with a description that makes it `bytes` long, about.
fn heavy(n: u32, bytes: usize) -> Value {
    let mut s = numbered(n, "heavy");
    s["description"] = json!("d".repeat(bytes));
    s
}

#[test]
fn five_large_resources_do_not_blind_a_polled_mirror() {
    // Each is under the bound for one resource; five fill a page.
    let mut rig = rig();
    rig.no_subscriptions = true;
    rig.register_all();
    for n in 0..5 {
        rig.post("source", &heavy(n, 250_000));
    }
    rig.post("source", &numbered(9, "after them"));
    rig.settle();
    assert_eq!(rig.m.freshness(), Freshness::Live);
    rig.assert_equal();
}

#[test]
fn a_resource_that_costs_too_much_to_read_does_not_blind_the_mirror() {
    // Its text is within every bound, and its key would be copied: the
    // Grain is not read, and the pages pass over that one alone.
    let mut config = Config::default();
    config.max_resource_bytes = 10_000;
    let mut b = rig_with(Api::Query, config);
    b.register_all();
    let mut odd = numbered(1, "odd");
    odd[format!("\n{}", "k".repeat(12_000))] = json!(0);
    b.post("source", &odd);
    b.post("source", &numbered(2, "after it"));
    b.settle();
    assert_eq!(b.m.mode(), Mode::Polled(PolledWhy::GrainTooLarge));
    assert_eq!(b.m.freshness(), Freshness::Live);
    assert!(b.m.get(Kind::Source, id_of(&odd)).is_none());
    assert!(b.m.get(Kind::Source, id_of(&numbered(2, ""))).is_some());
    assert_eq!(b.m.len(), resources().len() + 1);
    assert_eq!((b.m.too_large(), b.m.left_out()), (1, 0));
}

#[test]
fn a_resource_too_large_is_passed_over_and_counted() {
    // This mirror takes less than the registry holds: 100 kB a resource,
    // 200 kB a page.
    let mut config = Config::default();
    config.max_resource_bytes = 100_000;
    config.page_bytes = 200_000;
    let mut rig = rig_with(Api::Query, config);
    rig.no_subscriptions = true;
    rig.register_all();
    rig.post("source", &numbered(1, "before"));
    for n in 10..13 {
        rig.post("source", &heavy(n, 250_000));
    }
    rig.post("source", &numbered(2, "after"));
    rig.settle();
    assert_eq!(rig.m.freshness(), Freshness::Live);
    // Everything else is shown.
    let labels: Vec<String> = rig
        .m
        .iter(Kind::Source)
        .map(|(_, e)| e.label.to_string())
        .collect();
    assert!(labels.contains(&"before".to_string()) && labels.contains(&"after".to_string()));
    assert!(!labels.contains(&"heavy".to_string()));
    assert_eq!(rig.m.len(), resources().len() + 2);
    // And it says what it passed over.
    assert_eq!((rig.m.too_large(), rig.m.left_out()), (3, 0));
}

#[test]
fn a_registry_that_restarts_empty_does_not_empty_the_mirror() {
    let mut rig = rig();
    rig.register_all();
    rig.settle();
    let held = rig.m.len();
    assert_eq!(held, resources().len());
    let _ = rig.m.take_events();
    // The registry restarts: its connections are gone, and it holds
    // nothing until its Nodes come back.
    let mut rc = registry::Config::new(Uuid::new_v4([0x78; 16]));
    rc.expiry = Duration::from_secs(86_400);
    rig.r = Registry::new(rc).unwrap();
    let sockets: Vec<SocketId> = rig.sockets.keys().copied().collect();
    rig.sockets.clear();
    let now = rig.mono();
    rig.m.closed(now, sockets[0], Closed::Other);
    rig.settle();
    assert!(matches!(rig.m.freshness(), Freshness::Stale { .. }));
    // The mirror syncs again with a registry that holds nothing.
    rig.pass(Duration::from_secs(2));
    assert_eq!(rig.m.freshness(), Freshness::Live);
    assert_eq!(rig.m.len(), held, "what was held is kept");
    assert_eq!(rig.m.take_events().changes, []);
    // And it is said: all of it is not confirmed, since the loss.
    let unconfirmed = rig.m.unconfirmed().unwrap();
    assert_eq!((unconfirmed.count, unconfirmed.since), (held, now));
    // The Nodes come back within the grace time: nothing was ever gone.
    rig.advance(Duration::from_secs(5));
    rig.register_all();
    rig.settle();
    assert_eq!(rig.m.unconfirmed(), None, "all are back");
    rig.pass(Duration::from_secs(60));
    assert_eq!(rig.m.len(), held);
    rig.assert_equal();
    let events = rig.m.take_events();
    assert!(
        events.changes.iter().all(|(_, _, c)| *c == Change::Changed),
        "{events:?}"
    );
}

#[test]
fn what_does_not_come_back_after_a_restart_goes_when_the_grace_time_ends() {
    let mut rig = rig();
    rig.register_all();
    rig.post("source", &numbered(1, "never comes back"));
    rig.settle();
    let held = rig.m.len();
    let _ = rig.m.take_events();
    let mut rc = registry::Config::new(Uuid::new_v4([0x78; 16]));
    rc.expiry = Duration::from_secs(86_400);
    rig.r = Registry::new(rc).unwrap();
    let sockets: Vec<SocketId> = rig.sockets.keys().copied().collect();
    rig.sockets.clear();
    let now = rig.mono();
    rig.m.closed(now, sockets[0], Closed::Other);
    rig.settle();
    rig.pass(Duration::from_secs(2));
    rig.register_all();
    rig.settle();
    // Within the grace time it is still shown.
    rig.pass(Duration::from_secs(20));
    assert_eq!(rig.m.len(), held);
    // After it, only that one is gone.
    rig.pass(Duration::from_secs(15));
    assert_eq!(rig.m.len(), held - 1);
    rig.assert_equal();
    let removed: Vec<_> = rig
        .m
        .take_events()
        .changes
        .into_iter()
        .filter(|(_, _, c)| *c == Change::Removed)
        .collect();
    assert_eq!(removed.len(), 1);
}

#[test]
fn a_flapping_link_cannot_keep_a_ghost_for_ever() {
    // Second review of 12-22, point 4. Each sync after a loss has its
    // own deadline, for what it was the first not to hold; a deadline
    // never starts again.
    let things: Vec<Value> = (1..=3).map(thing).collect();
    let (mut m, mut sockets) = live_with(Config::default(), &things);
    let secs = Duration::from_secs;
    // Lost at 10 s; back at 12 s without thing 3 (deadline 42 s). Then
    // the link flaps every 20 s for ever, and thing 3 never comes back.
    m.closed(secs(10), sockets[0], Closed::Other);
    sockets = sync_nodes(&mut m, secs(12), &things[..2], None);
    let waiting = m.unconfirmed().unwrap();
    assert_eq!(
        (waiting.count, waiting.since, waiting.until),
        (1, secs(10), secs(42))
    );
    // Lost again just before the deadline, and still away at it: thing 3
    // goes all the same.
    let lost = Duration::from_millis(41_800);
    m.closed(lost, sockets[0], Closed::Other);
    assert_eq!(m.len(), 3);
    while let Some(call) = m.poll(secs(42)) {
        assert!(matches!(call, Call::Close { .. }), "{call:?}");
    }
    assert!(matches!(m.freshness(), Freshness::Stale { .. }));
    assert_eq!(m.len(), 2);
    assert!(m.get(Kind::Node, id_of(&thing(3))).is_none());

    // What the second sync is the first not to hold has its own time.
    let (mut m, sockets) = live_with(Config::default(), &things);
    m.closed(secs(10), sockets[0], Closed::Other);
    let sockets = sync_nodes(&mut m, secs(12), &things[..2], None);
    m.closed(secs(20), sockets[0], Closed::Other);
    let _ = sync_nodes(&mut m, secs(25), &things[..1], None);
    let waiting = m.unconfirmed().unwrap();
    assert_eq!(
        (waiting.count, waiting.since, waiting.until),
        (2, secs(10), secs(42))
    );
    while m.poll(secs(42)).is_some() {}
    assert_eq!(m.len(), 2, "thing 3 went at the first deadline");
    while m.poll(secs(54)).is_some() {}
    assert_eq!(m.len(), 2);
    while m.poll(secs(55)).is_some() {}
    assert_eq!(m.len(), 1, "thing 2 at the second");
    assert_eq!(m.unconfirmed(), None);
    // A first sync has nothing to keep, and holds nothing back.
    let (m, _) = live_with(Config::default(), &things);
    assert_eq!(m.unconfirmed(), None);
}

#[test]
fn the_same_registry_after_a_loss_removes_at_once_and_another_waits() {
    // Point 4: a Grain's `source_id` is the Query API instance.
    let things: Vec<Value> = (1..=3).map(thing).collect();
    let secs = Duration::from_secs;
    let start = |instance: Option<&str>| {
        let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
        let sockets = sync_nodes(&mut m, secs(1), &things, instance);
        while m.poll(secs(1)).is_some() {}
        m.closed(secs(10), sockets[0], Closed::Other);
        m
    };
    let settle = |m: &mut Mirror| while m.poll(secs(12)).is_some() {};
    // The same instance: it lost nothing, so what it lacks is gone.
    let mut m = start(Some("a1"));
    assert_eq!(m.instance(), None, "not known while lost");
    sync_nodes(&mut m, secs(12), &things[..1], Some("a1"));
    settle(&mut m);
    assert_eq!((m.len(), m.unconfirmed()), (1, None));
    assert_eq!(m.instance(), Some("a1"));
    // Another instance: it may have just started.
    let mut m = start(Some("a1"));
    sync_nodes(&mut m, secs(12), &things[..1], Some("b2"));
    settle(&mut m);
    assert_eq!(m.len(), 3);
    assert_eq!(m.unconfirmed().map(|u| u.count), Some(2));
    assert_eq!(m.instance(), Some("b2"));
    // A registry that does not say, before or after: wait.
    for (before, after) in [(None, None), (Some("a1"), None), (None, Some("a1"))] {
        let mut m = start(before);
        sync_nodes(&mut m, secs(12), &things[..1], after);
        settle(&mut m);
        assert_eq!(m.len(), 3, "{before:?} {after:?}");
    }
    // Two losses in a row, the same instance throughout.
    let mut m = start(Some("a1"));
    let id = loop {
        match m.poll(secs(12)) {
            Some(Call::Http { id, .. }) => break id,
            Some(Call::Close { .. }) => {}
            other => panic!("{other:?}"),
        }
    };
    m.answer(secs(12), id, Outcome::Failed(Failure::NoConnection));
    sync_nodes(&mut m, secs(20), &things[..1], Some("a1"));
    while m.poll(secs(20)).is_some() {}
    assert_eq!(m.len(), 1);
    // A `source_id` that is no short string is none.
    let mut m = start(Some("a1"));
    let long = "x".repeat(100);
    sync_nodes(&mut m, secs(12), &things[..1], Some(&long));
    assert_eq!(m.instance(), None);
}

#[test]
fn what_the_owner_uses_is_never_left_out_and_is_read_first() {
    // Point 5: a small device against a registry larger than it holds.
    let things: Vec<Value> = (1..=6).map(thing).collect();
    let mut config = Config::small();
    config.max_resources = 3;
    let mut m = Mirror::new(source(Api::Query), config.clone(), 5);
    m.set_pinned(&[
        (Kind::Node, id_of(&thing(6))),
        (Kind::Node, id_of(&thing(5))),
    ]);
    sync_nodes(&mut m, Duration::from_secs(1), &things, None);
    // Three by the order met, and the two pinned over the budget.
    assert_eq!((m.len(), m.left_out()), (5, 1));
    assert!(m.get(Kind::Node, id_of(&thing(5))).is_some());
    assert!(m.get(Kind::Node, id_of(&thing(6))).is_some());
    assert!(m.get(Kind::Node, id_of(&thing(4))).is_none());

    // Polled: the pinned are asked for by ID before anything else.
    let mut m = Mirror::new(source(Api::Query), config, 5);
    m.set_pinned(&[
        (Kind::Node, id_of(&thing(6))),
        (Kind::Sender, id_of(&thing(7))),
    ]);
    let now = Duration::ZERO;
    let (id, _) = http(&mut m, now);
    let none = HttpAnswer {
        status: 404,
        paging_until: None,
        body: Vec::new(),
    };
    m.answer(now, id, Outcome::Answer(none.clone()));
    let (id, target) = http(&mut m, now);
    assert_eq!(
        target,
        format!(
            "/x-nmos/query/v1.3/nodes/{}",
            thing(6)["id"].as_str().unwrap()
        )
    );
    m.answer(now, id, ok(thing(6)));
    assert_eq!(m.len(), 1);
    // One that is not there (404) is no failure.
    let (id, target) = http(&mut m, now);
    assert!(
        target.starts_with("/x-nmos/query/v1.3/senders/"),
        "{target}"
    );
    m.answer(now, id, Outcome::Answer(none));
    // Then the walk itself.
    cursor(&mut m, now, "nodes");
    let (_, target) = http(&mut m, now);
    assert!(target.contains("/nodes?paging.order=create"), "{target}");
    // At most 256 are pinned.
    let many: Vec<(Kind, Uuid)> = (0..1_000).map(|n| (Kind::Flow, id_of(&thing(n)))).collect();
    let mut m = Mirror::new(source(Api::Query), Config::small(), 5);
    m.set_pinned(&many);
    let mut gets = 0;
    let (id, _) = http(&mut m, now);
    m.answer(
        now,
        id,
        Outcome::Answer(HttpAnswer {
            status: 404,
            paging_until: None,
            body: Vec::new(),
        }),
    );
    loop {
        let (id, target) = http(&mut m, now);
        if !target.contains("/flows/") {
            break;
        }
        gets += 1;
        m.answer(now, id, Outcome::Failed(Failure::TooLarge));
    }
    assert_eq!(gets, 256);
}

#[test]
fn a_registry_without_paging_is_read_whole_by_full_walks_only() {
    // Point 5: no `X-Paging-Until` anywhere.
    let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
    let now = Duration::ZERO;
    let (id, _) = http(&mut m, now);
    let none = HttpAnswer {
        status: 404,
        paging_until: None,
        body: Vec::new(),
    };
    m.answer(now, id, Outcome::Answer(none));
    let lists = [
        json!([thing(1), thing(2), thing(3)]),
        json!([thing(4)]),
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    ];
    for (i, list) in lists.iter().enumerate() {
        // The ask for where the updates stand gets the whole list too.
        let (id, target) = http(&mut m, now);
        assert!(
            target.ends_with("paging.order=update&paging.limit=1"),
            "{target}"
        );
        m.answer(now, id, ok(list.clone()));
        let (id, _) = http(&mut m, now);
        // The Devices' list is too large whole: not read, counted.
        if i == 1 {
            m.answer(now, id, Outcome::TooLarge { paging_until: None });
            // (Asked again in halves down to one, to no avail.)
            for _ in 0..6 {
                let (id, target) = http(&mut m, now);
                assert!(target.contains("/devices?"), "{target}");
                m.answer(now, id, Outcome::TooLarge { paging_until: None });
            }
        } else {
            m.answer(now, id, ok(list.clone()));
        }
    }
    assert_eq!(m.freshness(), Freshness::Live);
    assert_eq!((m.len(), m.too_large()), (3, 1));
    // No ask for what changed: the next call is the next full walk.
    let next_in = m.last_walk().unwrap().next_in;
    assert_eq!(next_in, Duration::from_secs(30));
    assert_eq!(m.poll(now + Duration::from_secs(29)), None);
    assert_eq!(m.wake_at(now), Some(now + next_in));
    let then = now + next_in;
    let (id, target) = http(&mut m, then);
    assert!(target.ends_with("/nodes?paging.order=update&paging.limit=1"));
    // This time the Nodes' list is too large whole: the three that were
    // held stay, since nothing says they are gone.
    m.answer(then, id, Outcome::TooLarge { paging_until: None });
    for _ in 0..7 {
        let (id, target) = http(&mut m, then);
        assert!(target.contains("/nodes?"), "{target}");
        m.answer(then, id, Outcome::TooLarge { paging_until: None });
    }
    let (_, target) = http(&mut m, then);
    assert!(target.contains("/devices?"), "{target}");
    assert_eq!((m.len(), m.too_large()), (3, 1));
}

// The review of 12-22 (third), its probes as tests.

fn status(status: u16) -> Outcome {
    Outcome::Answer(HttpAnswer {
        status,
        paging_until: None,
        body: Vec::new(),
    })
}

/// A registry mirror that has been told there are no subscriptions.
fn polled_with(config: Config) -> Mirror {
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let (id, _) = http(&mut m, Duration::ZERO);
    m.answer(Duration::ZERO, id, status(404));
    m
}

/// Answers every call due at `now`: `nodes` as the Nodes in one page,
/// nothing of the other kinds, `newest` as the newest update of every
/// kind, and 404 to a read by ID.
fn answer_walk(m: &mut Mirror, now: Duration, nodes: &[Value], newest: &str) {
    while let Some(call) = m.poll(now) {
        let Call::Http { id, target, .. } = call else {
            continue;
        };
        if target.contains("paging.order=update&paging.limit=1") {
            m.answer(now, id, page(json!([]), newest));
        } else if !target.contains("paging.") {
            m.answer(now, id, status(404));
        } else if target.contains("/nodes?") && target.ends_with("paging.since=0:0") {
            m.answer(now, id, page(json!(nodes), "5:0"));
        } else {
            m.answer(now, id, page(json!([]), "5:0"));
        }
    }
}

#[test]
fn a_pinned_resource_that_cannot_be_read_does_not_stop_the_mirror() {
    // 1a: 409 (our own registry's answer for one registered at another
    // version), or any other no, is passed over.
    for refusal in [409u16, 400, 500, 301] {
        let mut m = polled_with(Config::default());
        m.set_pinned(&[(Kind::Sender, id_of(&thing(7)))]);
        let now = Duration::ZERO;
        let (id, target) = http(&mut m, now);
        assert!(target.contains("/senders/"), "{target}");
        m.answer(now, id, status(refusal));
        answer_walk(&mut m, now, &[thing(1)], "9:0");
        assert_eq!(m.freshness(), Freshness::Live, "{refusal}");
        assert_eq!(m.len(), 1);
    }
    // No answer at all to it: the walk goes on, and it is asked again
    // later.
    let mut m = polled_with(Config::default());
    m.set_pinned(&[(Kind::Sender, id_of(&thing(7)))]);
    let (id, _) = http(&mut m, secs(0));
    m.answer(secs(0), id, Outcome::Failed(Failure::Timeout));
    answer_walk(&mut m, secs(0), &[thing(1)], "9:0");
    assert_eq!(m.freshness(), Freshness::Live);
    assert!(m.wake_at(secs(1)).is_some_and(|at| at <= secs(5)));
    let (_, target) = http(&mut m, secs(5));
    assert!(target.contains("/senders/"), "{target}");
}

#[test]
fn a_walk_that_waits_for_a_read_by_id_wakes_nobody() {
    // Found by fuzzing: the next walk is due while one resource is read by
    // its ID. `poll` waits, and `wake_at` said "now", over and over.
    let mut m = polled_with(Config::default());
    answer_walk(&mut m, secs(0), &[thing(1)], "9:0");
    m.set_pinned(&[(Kind::Sender, id_of(&thing(7)))]);
    let (id, target) = http(&mut m, secs(1));
    assert!(target.contains("/senders/"), "{target}");
    for t in [1, 100, 1_000] {
        while m.poll(secs(t)).is_some() {}
        assert!(m.wake_at(secs(t)).is_none_or(|at| at > secs(t)), "at {t} s");
    }
    m.answer(secs(1_000), id, status(404));
    assert!(m.wake_at(secs(1_000)).is_some_and(|at| at <= secs(1_000)));
    assert!(m.poll(secs(1_000)).is_some());
}

#[test]
fn a_shorter_list_of_pins_loses_no_call() {
    // 1b: the list shrinks between an answer and the next poll, and
    // while a read by ID is out.
    let pins: Vec<(Kind, Uuid)> = (1..=3).map(|n| (Kind::Node, id_of(&thing(n)))).collect();
    for shrink_while_out in [false, true] {
        let mut m = polled_with(Config::default());
        m.set_pinned(&pins);
        let now = Duration::ZERO;
        let (id, _) = http(&mut m, now);
        if shrink_while_out {
            m.set_pinned(&pins[..1]);
            m.answer(now, id, ok(thing(1)));
        } else {
            m.answer(now, id, ok(thing(1)));
            m.set_pinned(&pins[..1]);
        }
        // Something is always due, or out, until the walk is done.
        assert_eq!(m.wake_at(now), Some(now));
        answer_walk(&mut m, now, &[thing(1), thing(2)], "9:0");
        assert_eq!(m.freshness(), Freshness::Live, "{shrink_while_out}");
        assert_eq!(m.len(), 2);
        assert!(m.wake_at(now).is_some(), "the next walk has its time");
    }
}

#[test]
fn a_read_by_id_takes_only_the_id_asked_for() {
    // 5: the answer carries another resource.
    let mut m = polled_with(Config::default());
    m.set_pinned(&[(Kind::Node, id_of(&thing(1)))]);
    let (id, _) = http(&mut m, secs(0));
    m.answer(secs(0), id, ok(thing(2)));
    assert_eq!((m.len(), m.malformed()), (0, 1));
}

#[test]
fn a_walk_has_one_deadline_and_no_cap_on_what_it_reads() {
    // 2: every call is answered within its own time, and the walk never
    // ends. It ends: stale, when its one deadline has passed.
    let mut config = Config::default();
    config.page_limit = 1;
    config.max_pages = 1_000_000;
    let mut m = polled_with(config.clone());
    answer_walk(&mut m, secs(0), &[thing(1)], "9:0");
    assert_eq!(m.freshness(), Freshness::Live);
    let begun = secs(40);
    let mut now = begun;
    let mut n = 0u32;
    let mut calls = 0;
    while m.freshness() == Freshness::Live {
        let Some(Call::Http { id, target, .. }) = m.poll(now) else {
            now = m.wake_at(now).expect("something is due");
            continue;
        };
        calls += 1;
        assert!(calls < 1_000, "the walk never ended");
        now += Duration::from_millis(4_900);
        if target.contains("paging.limit=1&paging.since") {
            // One more Node on every page, each a little later.
            n += 1;
            m.answer(now, id, page(json!([thing(n)]), &format!("{}:0", 10 + n)));
        } else {
            m.answer(now, id, page(json!([]), "9:0"));
        }
    }
    assert!(
        matches!(
            m.freshness(),
            Freshness::Stale {
                reason: StaleReason::WalkTooLong,
                ..
            }
        ),
        "{:?}",
        m.freshness()
    );
    assert!(now <= begun + config.walk_timeout + secs(5), "{now:?}");
    // What a walk reads has no cap of its own (fourth review, 4: a
    // registry of 51,000 resources against a small device was stale for
    // good). What is held has: the rest is counted, and the mirror is
    // live.
    let mut config = Config::small();
    config.max_resources = 3;
    let mut m = polled_with(config);
    let things: Vec<Value> = (1..=6).map(thing).collect();
    answer_walk(&mut m, secs(0), &things, "9:0");
    assert_eq!(m.freshness(), Freshness::Live);
    assert_eq!((m.len(), m.left_out()), (3, 3));
}

#[test]
fn a_walk_that_runs_out_of_time_still_removes_what_whole_kinds_no_longer_hold() {
    // Fifth review: a registry too large to walk in five minutes. Every
    // walk ends stale, and 200 Nodes that had left were still held an
    // hour later: the removals that waited for the walk's end were
    // dropped with it.
    let mut config = Config::default();
    config.page_limit = 1;
    config.max_pages = 1_000_000;
    let mut m = polled_with(config.clone());
    answer_walk(&mut m, secs(0), &[thing(1)], "9:0");
    // (One Node to a page: the second comes by the page after.)
    let two = id_of(&thing(2));
    let mut now = secs(0);
    let mut seen_two = false;
    let mut in_full = false;
    let mut n = 100u32;
    let mut calls = 0;
    let stale = |m: &Mirror| {
        matches!(
            m.freshness(),
            Freshness::Stale {
                reason: StaleReason::WalkTooLong,
                ..
            }
        )
    };
    while !stale(&m) {
        let Some(Call::Http { id, target, .. }) = m.poll(now) else {
            now = m.wake_at(now).expect("something is due");
            continue;
        };
        calls += 1;
        assert!(calls < 2_000, "the walk never ended");
        let nodes = target.contains("/nodes?");
        if target.contains("paging.order=update&paging.limit=1") {
            m.answer(now, id, page(json!([]), "9:0"));
        } else if !target.contains("paging.") {
            m.answer(now, id, status(404));
        } else if nodes && target.ends_with("paging.since=0:0") {
            // A full walk begins. The first: two Nodes. Every later
            // one: the second has left.
            in_full = seen_two;
            m.answer(now, id, page(json!([thing(1)]), "5:0"));
        } else if nodes && !seen_two && target.ends_with("paging.since=5:0") {
            seen_two = true;
            m.answer(now, id, page(json!([thing(2)]), "6:0"));
        } else if in_full && !nodes {
            // The kinds after it never end: one more on every page.
            n += 1;
            now += Duration::from_millis(4_900);
            m.answer(now, id, page(json!([thing(n)]), &format!("{n}:0")));
        } else {
            m.answer(now, id, page(json!([]), "9:0"));
        }
    }
    assert!(seen_two && in_full);
    // Stale, and the Node that left is held for the grace time yet.
    assert!(m.get(Kind::Node, two).is_some());
    assert!(!m.is_confirmed(Kind::Node, two));
    // Then it goes, though no walk has ended since.
    let later = now + config.grace + secs(1);
    let _ = m.poll(later);
    assert!(m.get(Kind::Node, two).is_none(), "still held");
    assert!(m.get(Kind::Node, id_of(&thing(1))).is_some());
}

#[test]
fn a_polled_mirror_says_as_of_when() {
    let mut m = polled_with(Config::default());
    assert_eq!(m.as_of(secs(0)).changes, None);
    answer_walk(&mut m, secs(3), &[thing(1)], "9:0");
    let as_of = m.as_of(secs(4));
    assert_eq!(
        (as_of.changes, as_of.deletions),
        (Some(secs(3)), Some(secs(3)))
    );
    // An ask for what changed: changes as of then, deletions as before.
    answer_walk(&mut m, secs(9), &[thing(1)], "9:0");
    let as_of = m.as_of(secs(10));
    assert_eq!(
        (as_of.changes, as_of.deletions),
        (Some(secs(9)), Some(secs(3)))
    );
    // A walk that takes its time: as of when it began, not when it
    // ended (what changed meanwhile, behind the page being read, it did
    // not see).
    let begun = secs(60);
    let mut now = begun;
    while let Some(Call::Http { id, .. }) = m.poll(now) {
        now += secs(1);
        m.answer(now, id, page(json!([]), "9:0"));
    }
    assert!(now > begun + secs(5));
    let as_of = m.as_of(now);
    assert_eq!((as_of.changes, as_of.deletions), (Some(begun), Some(begun)));
    // A subscribed mirror that is live: now, less the rate asked of the
    // subscription.
    let (m, _) = live_with(Config::default(), &[thing(1)]);
    let late = secs(10) - Duration::from_millis(100);
    assert_eq!(m.as_of(secs(10)).changes, Some(late));
}

#[test]
fn an_update_that_is_not_taken_marks_the_copy_outdated() {
    // 3: full, and the update is larger than what is held.
    let small = thing(1);
    let mut config = Config::default();
    config.max_bytes = taken(&small) + 10;
    let (mut m, sockets) = live_with(config, core::slice::from_ref(&small));
    let id = id_of(&small);
    assert!(m.is_confirmed(Kind::Node, id));
    let _ = m.take_events();
    let mut grown = small.clone();
    grown["description"] = json!("x".repeat(100));
    let update = |post: &Value| {
        grain(vec![
            json!({"path": small["id"], "pre": small, "post": post}),
        ])
    };
    m.grain(secs(2), sockets[0], &update(&grown));
    let e = m.get(Kind::Node, id).unwrap();
    assert!(e.outdated && !e.text.contains("xxx"));
    assert!(
        !m.is_confirmed(Kind::Node, id),
        "an old copy is not the registry's"
    );
    assert_eq!(m.take_events().changes, [(Kind::Node, id, Change::Changed)]);
    assert_eq!(m.left_out(), 1);
    // The same update again is no second event.
    m.grain(secs(2), sockets[0], &update(&grown));
    assert_eq!(m.take_events().changes, []);
    // One that fits is taken, and the mark goes.
    m.grain(secs(3), sockets[0], &update(&small));
    assert!(m.is_confirmed(Kind::Node, id));
    assert_eq!(m.take_events().changes, [(Kind::Node, id, Change::Changed)]);
    // The same for an update over the bound for one resource.
    let mut config = Config::default();
    config.max_resource_bytes = 200;
    let (mut m, sockets) = live_with(config, core::slice::from_ref(&small));
    grown["description"] = json!("x".repeat(300));
    m.grain(secs(2), sockets[0], &update(&grown));
    assert!(m.get(Kind::Node, id).unwrap().outdated);
    assert!(!m.is_confirmed(Kind::Node, id));
    assert_eq!(m.too_large(), 1);
}

#[test]
fn a_second_loss_does_not_end_the_grace_time_early() {
    // 4a: a new registry comes up empty, the link drops again, and the
    // next first Grains are from "the same instance".
    let things = [thing(1), thing(2)];
    let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
    let sockets = sync_nodes(&mut m, secs(1), &things, Some("a1"));
    m.closed(secs(10), sockets[0], Closed::Other);
    let sockets = sync_nodes(&mut m, secs(12), &[], Some("b2"));
    let until = m.unconfirmed().unwrap().until;
    assert_eq!(until, secs(42));
    m.closed(secs(13), sockets[0], Closed::Other);
    sync_nodes(&mut m, secs(15), &[], Some("b2"));
    while m.poll(secs(15)).is_some() {}
    assert_eq!(m.len(), 2, "they wait out their time");
    assert_eq!(m.unconfirmed().unwrap().until, until);
    while m.poll(secs(41)).is_some() {}
    assert_eq!(m.len(), 2);
    while m.poll(secs(42)).is_some() {}
    assert_eq!(m.len(), 0);
}

#[test]
fn what_a_polled_walk_of_a_registry_does_not_hold_waits_out_the_grace_time() {
    // No call failed, and nothing in the answers says so (fourth review,
    // 1: with one Node back before the walk, the newest update is newer
    // than before). So whatever a walk of a registry does not hold
    // waits out the grace time, always.
    let mut m = polled_with(Config::default());
    answer_walk(&mut m, secs(0), &[thing(1), thing(2)], "9:0");
    assert_eq!((m.len(), m.freshness()), (2, Freshness::Live));
    let next = secs(0) + m.last_walk().unwrap().next_in;
    answer_walk(&mut m, next, &[], "12:0");
    assert_eq!(m.freshness(), Freshness::Live);
    assert_eq!(m.len(), 2, "kept for the grace time");
    let unconfirmed = m.unconfirmed().unwrap();
    assert_eq!((unconfirmed.count, unconfirmed.until), (2, next + secs(30)));
    assert!(!m.is_confirmed(Kind::Node, id_of(&thing(1))));
    // One comes back; the other goes when the time ends.
    answer_walk(&mut m, next + secs(29), &[thing(1)], "3:0");
    answer_walk(&mut m, next + secs(31), &[thing(1)], "3:0");
    assert!(m.get(Kind::Node, id_of(&thing(1))).is_some());
    assert!(m.get(Kind::Node, id_of(&thing(2))).is_none());
}

#[test]
fn what_is_pinned_while_live_and_full_is_fetched() {
    // Third review, 5: full; the pin comes after the sync.
    let things: Vec<Value> = (1..=6).map(thing).collect();
    let mut config = Config::default();
    config.max_resources = 3;
    let six = id_of(&thing(6));
    let pins = [(Kind::Node, six), (Kind::Node, id_of(&thing(1)))];
    // Subscribed: by one more sync (a read by ID cannot be put in order
    // with the Grains), not sooner than 30 s after the last.
    let (mut m, _) = live_with(config.clone(), &things);
    assert_eq!(m.len(), 3);
    m.set_pinned(&pins);
    let at = m.wake_at(secs(2)).expect("a sync for the pin is due");
    assert_eq!(at, secs(1) + m.config().full_min);
    assert_eq!(m.poll(secs(2)), None, "and no read by ID");
    sync_nodes(&mut m, at, &things, Some("a1"));
    assert!(m.get(Kind::Node, six).is_some());
    assert_eq!(m.len(), 4, "over the budget by the one pinned");
    // The same list again asks for nothing.
    m.set_pinned(&pins);
    while m.poll(at).is_some() {}
    assert_eq!(m.wake_at(at), None);
    // Polled: by ID, at once.
    let mut m = polled_with(config);
    answer_walk(&mut m, secs(0), &things, "9:0");
    assert_eq!((m.len(), m.freshness()), (3, Freshness::Live));
    m.set_pinned(&pins);
    assert_eq!(m.wake_at(secs(2)), Some(secs(2)));
    let (id, target) = http(&mut m, secs(2));
    assert_eq!(target, format!("/x-nmos/query/v1.3/nodes/{six}"));
    m.answer(secs(2), id, ok(thing(6)));
    assert!(m.get(Kind::Node, six).is_some());
    // What is held already is not asked for.
    assert_eq!(m.poll(secs(2)), None);
    assert_eq!(m.freshness(), Freshness::Live);
}

#[test]
fn pinned_resources_named_again_and_again_cost_no_more_than_others() {
    // The review of 5058ad3: a first Grain of 16 MiB that names the 256
    // pinned over and over took 3.2 s, for the sum of the pinned was
    // made anew each time. Counted here as it is kept: always right.
    let mut config = Config::default();
    config.max_resources = 0;
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let pins: Vec<(Kind, Uuid)> = (0..200).map(|n| (Kind::Node, id_of(&thing(n)))).collect();
    m.set_pinned(&pins);
    let mut things: Vec<Value> = (0..300).map(thing).collect();
    for n in 0..5_000u32 {
        let mut t = thing(n % 200);
        t["description"] = json!("d".repeat((n * 7 % 90) as usize));
        things.push(t);
    }
    let sockets = sync_nodes(&mut m, secs(1), &things, None);
    let sum = |m: &Mirror| -> usize {
        m.iter(Kind::Node)
            .map(|(_, e)| e.text.len() + e.label.len() + RESOURCE_COST)
            .sum()
    };
    // Only the pinned fit: what is held is what they take.
    assert_eq!((m.len(), m.memory()), (200, sum(&m)));
    // Room for the pinned is counted by that sum: one more byte fits.
    let del = |n: u32| json!({"path": thing(n)["id"], "pre": thing(n)});
    m.grain(secs(2), sockets[0], &grain((0..200).map(del).collect()));
    assert_eq!((m.len(), m.memory()), (0, 0));
    let add = |n: u32| json!({"path": thing(n)["id"], "post": thing(n)});
    m.grain(secs(2), sockets[0], &grain((0..200).map(add).collect()));
    assert_eq!((m.len(), m.pinned_left_out()), (200, 0));
}

#[test]
fn pins_have_a_byte_cap_of_their_own() {
    // 5: 256 pins of the largest resource are four times a small
    // device's whole budget.
    let things: Vec<Value> = (1..=4)
        .map(|n| {
            let mut t = thing(n);
            t["description"] = json!("d".repeat(200));
            t
        })
        .collect();
    let one = taken(&things[0]);
    let mut config = Config::small();
    config.max_resources = 1;
    config.pinned_bytes = 2 * one;
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let pins: Vec<(Kind, Uuid)> = things[1..].iter().map(|t| (Kind::Node, id_of(t))).collect();
    m.set_pinned(&pins);
    sync_nodes(&mut m, secs(1), &things, None);
    // One by the budget, two pinned over it, and the third pin is over
    // the pins' own cap: left out, and said.
    assert_eq!((m.len(), m.pinned_left_out()), (3, 1));
    assert!(m.memory() <= 3 * one);
    assert_eq!(Config::small().pinned_bytes, 512 << 10);
    assert_eq!(Config::default().pinned_bytes, 4 << 20);
}

#[test]
fn a_registry_that_begins_again_is_never_taken_for_the_one_before() {
    // The night of 12-25, seed 359000447: the rig's registry came back
    // with the ID it had, which no registry of ours does, so what it had
    // lost went at once.
    let mut b = rig();
    b.settle();
    let mut met = BTreeSet::new();
    for step in 0..400 {
        let instance = b.m.instance().expect("a whole sync").to_string();
        assert!(met.insert(instance), "restart {step}: an ID it had before");
        b.restart();
        b.pass(secs(70));
    }
}

/// Whenever a resource is shown as live and confirmed, it is what the
/// registry held at some moment no older than the mirror says
/// ([`Mirror::as_of`]), under delays, losses, restarts, refusals (full,
/// too large) and pins, subscribed and polled.
#[test]
fn what_is_shown_as_live_and_confirmed_was_the_registrys_truth_within_the_stated_age() {
    const N: usize = 12;
    let id = |n: usize| -> Uuid { format!("5a5a5a5a-0000-4000-8000-{n:012x}").parse().unwrap() };
    // One seed again: NMOS_SEED=33, and what happened at each step.
    let only: Option<u64> = std::env::var("NMOS_SEED").ok().and_then(|s| s.parse().ok());
    // What the runs checked in all: a single run may check few (all its
    // Sources not live, or not confirmed, at the steps that count).
    let (mut checked_all, mut runs) = (0, 0);
    for seed in seeds(1, 40) {
        if only.is_some_and(|only| only != seed) {
            continue;
        }
        runs += 1;
        let polled = seed % 2 == 0;
        let mut config = Config::default();
        config.max_resources = resources().len() + 9;
        config.max_resource_bytes = 2_500;
        let mut b = rig_with(Api::Query, config);
        b.no_subscriptions = polled;
        b.register_all();
        b.settle();
        let mut rng = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        // For each Source: when it became what (its label), or nothing.
        let mut history: Vec<Vec<(Duration, Option<String>)>> =
            vec![vec![(Duration::ZERO, None)]; N];
        let mut checked = 0;
        // After a restart: the Sources the mirror held, confirmed, and
        // the registry had, which must stay held for the grace time
        // (until then).
        let mut must_hold: (Duration, Vec<usize>) = (Duration::ZERO, Vec::new());
        for step in 0..400 {
            let n = (next() % N as u64) as usize;
            let present = history[n].last().unwrap().1.is_some();
            match next() % 16 {
                0..=4 if !b.lose => {
                    let label = format!("s{n} at {step}");
                    // Now and then one too large for the mirror.
                    let data = if next() % 5 == 0 {
                        let mut s = heavy(n as u32, 3_000);
                        s["label"] = json!(label);
                        s
                    } else {
                        numbered(n as u32, &label)
                    };
                    b.post("source", &data);
                    history[n].push((b.mono(), Some(label)));
                }
                5 | 6 if present && !b.lose => {
                    b.delete("sources", &id(n).to_string());
                    history[n].push((b.mono(), None));
                    must_hold.1.retain(|held| *held != n);
                }
                // A read by ID is under way (the Source is pinned and
                // not held) while the registry removes or changes it:
                // the Grain comes first, the answer after.
                11 if present && !b.lose => {
                    b.late = true;
                    b.m.set_pinned(&[(Kind::Source, id(n))]);
                    b.settle();
                    if next() % 2 == 0 {
                        b.delete("sources", &id(n).to_string());
                        history[n].push((b.mono(), None));
                        must_hold.1.retain(|held| *held != n);
                    } else {
                        let label = format!("s{n} at {step}, raced");
                        b.post("source", &numbered(n as u32, &label));
                        history[n].push((b.mono(), Some(label)));
                    }
                    b.settle();
                    b.pass(Duration::from_millis(200));
                    b.deliver_late();
                }
                7 => b.slow = Duration::from_millis(next() % 400),
                8 if next() % 3 == 0 => {
                    if b.lose {
                        b.lose = false;
                    } else {
                        b.cut();
                    }
                }
                9 if next() % 6 == 0 && !b.lose => {
                    // The registry begins again; its Nodes come back at
                    // once, some Sources with them (a registry that is
                    // partly back when it is next read), and the others
                    // as the steps bring them.
                    must_hold = (
                        b.mono() + Duration::from_secs(25),
                        (0..N)
                            .filter(|n| {
                                // (One that already waits out an
                                // earlier grace time goes at that time.)
                                history[*n].last().unwrap().1.is_some()
                                    && b.m.is_confirmed(Kind::Source, id(*n))
                            })
                            .collect(),
                    );
                    b.restart();
                    b.register_all();
                    for (n, h) in history.iter_mut().enumerate() {
                        if h.last().unwrap().1.is_some() {
                            h.push((b.mono(), None));
                            if next() % 4 == 0 {
                                let label = format!("s{n} back at {step}");
                                b.post("source", &numbered(n as u32, &label));
                                h.push((b.mono(), Some(label)));
                            }
                        }
                    }
                }
                10 => {
                    let pins: Vec<(Kind, Uuid)> = (0..next() % 4)
                        .map(|_| (Kind::Source, id((next() % N as u64) as usize)))
                        .collect();
                    b.m.set_pinned(&pins);
                }
                _ => b.pass(Duration::from_millis(next() % 4_000)),
            }
            b.settle();
            if only.is_some() {
                eprintln!(
                    "step {step} at {:?}: {:?} {:?} lose {} held {} left out {} not confirmed {:?}",
                    b.mono(),
                    b.m.freshness(),
                    b.m.mode(),
                    b.lose,
                    b.m.len(),
                    b.m.left_out(),
                    b.m.unconfirmed()
                );
            }
            // A registry that began again does not empty the screen:
            // what was held stays for the grace time.
            if b.mono() < must_hold.0 {
                for n in &must_hold.1 {
                    assert!(
                        b.m.get(Kind::Source, id(*n)).is_some(),
                        "seed {seed} step {step} (polled {polled}): Source {n} went {:?} before the \
                         grace time of the restart ended",
                        must_hold.0 - b.mono()
                    );
                }
            }
            // The invariant.
            if b.m.freshness() != Freshness::Live {
                continue;
            }
            let now = b.mono();
            let as_of = b.m.as_of(now);
            let (changes, deletions) = (as_of.changes.unwrap(), as_of.deletions.unwrap());
            for (n, h) in history.iter().enumerate() {
                let Some(e) = b.m.get(Kind::Source, id(n)) else {
                    continue;
                };
                if !b.m.is_confirmed(Kind::Source, id(n)) {
                    continue;
                }
                checked += 1;
                let truth = h.iter().enumerate().any(|(i, (_, what))| {
                    // It was this until `end`. That is no older than
                    // the changes are said to be; or it has been
                    // removed since (a polled mirror cannot be told of a
                    // change to what is gone), and is no older than the
                    // removals are said to be.
                    let end = h.get(i + 1).map_or(Duration::MAX, |a| a.0);
                    let removed_since = h[i + 1..].iter().any(|a| a.1.is_none());
                    what.as_deref() == Some(&*e.label)
                        && (end >= changes || (removed_since && end >= deletions))
                });
                assert!(
                    truth,
                    "seed {seed} step {step} (polled {polled}): Source {n} is shown as {:?}, live and \
                     confirmed, as of {changes:?} and {deletions:?} at {now:?}; it was {h:?}",
                    e.label
                );
            }
        }
        checked_all += checked;
    }
    println!("{runs} runs checked {checked_all} in all");
    // The runs check 700 each on average (117 at the least of the first
    // forty seeds), so many of them check far more than 25 each; one run
    // alone may check little.
    let least = if runs >= 10 { 25 * runs } else { 1 };
    assert!(
        checked_all >= least,
        "{runs} runs checked {checked_all} in all, not {least}"
    );
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

#[test]
fn a_registry_is_asked_for_what_is_registered_at_older_versions() {
    // Point 9: a v1.3 Query API leaves a v1.0 to v1.2 device out unless
    // asked. Asked: in the subscription, in every page, in a read by ID.
    let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
    assert!(m.reads_older_versions());
    let Some(Call::Http { id, body, .. }) = m.poll(secs(0)) else {
        panic!()
    };
    let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
    assert_eq!(body["params"], json!({"query.downgrade": "v1.0"}));
    m.answer(secs(0), id, status(404));
    m.set_pinned(&[(Kind::Node, id_of(&thing(1)))]);
    for _ in 0..3 {
        let Some(Call::Http { id, target, .. }) = m.poll(secs(0)) else {
            panic!()
        };
        assert!(target.contains("query.downgrade=v1.0"), "{target}");
        m.answer(secs(0), id, page(json!([]), "9:0"));
    }
    // A registry that refuses the downgrade is asked once more without,
    // and it is said.
    for refusal in [501u16, 400] {
        let mut m = Mirror::new(source(Api::Query), Config::default(), 5);
        let (id, _) = http(&mut m, secs(0));
        m.answer(secs(0), id, status(refusal));
        assert!(!m.reads_older_versions());
        assert_eq!(m.mode(), Mode::Subscribed);
        let Some(Call::Http { id, body, .. }) = m.poll(secs(0)) else {
            panic!()
        };
        let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
        assert_eq!(body["params"], json!({}));
        // A second refusal is of subscriptions themselves.
        m.answer(secs(0), id, status(501));
        assert_eq!(m.mode(), Mode::Polled(PolledWhy::NoSubscriptions));
        // In a walk: the same call again, without.
        let mut m = polled_with(Config::default());
        let Some(Call::Http { id, target, .. }) = m.poll(secs(0)) else {
            panic!()
        };
        assert!(target.contains("query.downgrade"));
        let before = m.freshness();
        m.answer(secs(0), id, status(refusal));
        assert_eq!(m.freshness(), before, "no failure");
        let Some(Call::Http { target: again, .. }) = m.poll(secs(0)) else {
            panic!()
        };
        assert_eq!(again, target.replace("query.downgrade=v1.0&", ""));
        assert!(!m.reads_older_versions());
    }
    // A Node API has no such thing.
    assert!(!Mirror::new(source(Api::Node), Config::default(), 5).reads_older_versions());
}

#[test]
fn a_source_that_drops_after_every_sync_is_not_asked_more_often() {
    // Point 6: the backoff began again at each whole sync, so a registry
    // that dropped right after one was synced 79 times in a minute.
    let mut m = Mirror::new(source(Api::Query), Config::default(), 9);
    let mut now = secs(0);
    let mut syncs = 0;
    while now < secs(60) {
        let sockets = sync_nodes(&mut m, now, &[thing(1)], Some("a1"));
        syncs += 1;
        m.closed(now, sockets[0], Closed::Other);
        while let Some(call) = m.poll(now) {
            assert!(matches!(call, Call::Close { .. }), "{call:?}");
        }
        now = m.wake_at(now).unwrap();
    }
    assert!(syncs <= 8, "{syncs} whole syncs in a minute");
    // One that stayed up for a while starts from the first backoff.
    let sockets = sync_nodes(&mut m, now, &[thing(1)], Some("a1"));
    let later = now + secs(60);
    m.closed(later, sockets[0], Closed::Other);
    while m.poll(later).is_some() {}
    assert!(m.wake_at(later).unwrap() <= later + secs(1));
}

#[test]
fn a_read_by_id_never_puts_an_older_version_over_a_newer_one() {
    // Fourth review, 2.
    let mut newer = thing(1);
    newer["version"] = json!("2:0");
    newer["label"] = json!("newer");
    let mut m = polled_with(Config::default());
    m.set_pinned(&[(Kind::Node, id_of(&thing(1)))]);
    let (call, _) = http(&mut m, secs(0));
    m.answer(secs(0), call, ok(newer.clone()));
    answer_walk(&mut m, secs(0), core::slice::from_ref(&newer), "9:0");
    assert_eq!(m.freshness(), Freshness::Live);
    // The next full walk reads the pin first, and its answer is old.
    let next = secs(0) + m.last_walk().unwrap().next_in;
    let (call, target) = http(&mut m, next);
    assert!(target.contains("/nodes/"), "{target}");
    m.answer(next, call, ok(thing(1)));
    assert_eq!(
        &*m.get(Kind::Node, id_of(&thing(1))).unwrap().label,
        "newer"
    );
}

#[test]
fn a_full_mirror_fills_up_again_when_there_is_room() {
    // Fourth review, 3: room for 5 of 10; the 5 held leave; nothing was
    // ever read again.
    let things: Vec<Value> = (1..=10).map(thing).collect();
    let mut config = Config::default();
    config.max_resources = 5;
    let (mut m, sockets) = live_with(config, &things);
    assert_eq!((m.len(), m.left_out()), (5, 5));
    assert_eq!(m.wake_at(secs(2)), None, "full: nothing to do");
    let gone: Vec<Value> = things[..5]
        .iter()
        .map(|t| json!({"path": t["id"], "pre": t}))
        .collect();
    m.grain(secs(2), sockets[0], &grain(gone));
    assert_eq!(m.len(), 0);
    // One sync to fill up, not sooner than the least time between two
    // full readings.
    let at = m.wake_at(secs(2)).expect("a sync to fill up is due");
    assert_eq!(at, secs(1) + m.config().full_min);
    assert_eq!(m.poll(at - secs(1)), None);
    // While it reads everything again, a change may be missed: it is
    // not live, and says why.
    assert!(matches!(m.poll(at), Some(Call::Close { .. })));
    assert_eq!(
        m.freshness(),
        Freshness::Stale {
            since: Some(at),
            reason: StaleReason::FillingUp
        }
    );
    sync_nodes(&mut m, at, &things[5..], Some("a1"));
    assert_eq!((m.len(), m.left_out()), (5, 0));
    assert_eq!(m.freshness(), Freshness::Live);
    while m.poll(at).is_some() {}
    assert_eq!(m.wake_at(at), None, "and no more");
}

/// One device's ten resources: the engine's, under IDs of its own.
fn device(n: u32) -> Vec<(&'static str, Value)> {
    let all = resources();
    let mut text = serde_json::to_string(&all.iter().map(|(_, v)| v).collect::<Vec<_>>()).unwrap();
    for (k, (_, v)) in all.iter().enumerate() {
        let own = format!("d0d0d0d0-{k:04x}-4000-8000-{n:012x}");
        text = text.replace(v["id"].as_str().unwrap(), &own);
    }
    let values: Vec<Value> = serde_json::from_str(&text).unwrap();
    all.iter().map(|(kind, _)| *kind).zip(values).collect()
}

/// Crews load in and out: every week `leave` of `devices` devices go and
/// as many new ones come, with a cut of the link every other week and
/// one restart of the registry. At the end the mirror holds exactly what
/// the registry holds: no ghost, nothing missing, and its count of bytes
/// is the bytes it holds.
fn turnover(devices: u32, weeks: u32, leave: u32, polled: bool) {
    let mut b = rig();
    b.no_subscriptions = polled;
    let mut present: std::collections::VecDeque<u32> = (0..devices).collect();
    let mut next_device = devices;
    for n in &present {
        for (kind, data) in device(*n) {
            b.post(kind, &data);
        }
    }
    b.pass(secs(60));
    b.assert_equal();
    let mut changes = 0usize;
    for week in 0..weeks {
        for _ in 0..leave {
            let gone = present.pop_front().unwrap();
            // Children first.
            for (kind, data) in device(gone).into_iter().rev() {
                b.delete(&format!("{kind}s"), data["id"].as_str().unwrap());
                changes += 1;
            }
            let come = next_device;
            next_device += 1;
            present.push_back(come);
            for (kind, data) in device(come) {
                b.post(kind, &data);
                changes += 1;
            }
            b.pass(Duration::from_millis(700));
        }
        if week % 2 == 1 {
            b.cut();
            b.pass(secs(10));
            b.lose = false;
        }
        if week == weeks / 2 {
            b.restart();
            for n in &present {
                for (kind, data) in device(*n) {
                    b.post(kind, &data);
                }
            }
        }
        b.pass(secs(120));
    }
    b.pass(secs(700));
    assert_eq!(b.m.freshness(), Freshness::Live);
    b.assert_equal();
    assert_eq!(b.m.len(), present.len() * resources().len());
    assert_eq!((b.m.left_out(), b.m.unconfirmed()), (0, None));
    assert!(changes >= (weeks * leave) as usize * 2 * resources().len());
}

#[test]
fn crews_load_in_and_out_and_the_mirror_holds_what_the_registry_holds() {
    turnover(12, 6, 4, false);
    turnover(12, 6, 4, true);
}

/// The month by hand: 300 devices, all of them changed every week for
/// four weeks (24,000 adds and removes), subscribed and polled.
/// `cargo test -p anyway-control-nmos --all-features --test mirror -- --ignored a_month`
#[test]
#[ignore = "a long run, by hand"]
fn a_month_of_weekly_turnover_with_300_devices() {
    turnover(300, 4, 300, false);
    turnover(300, 4, 300, true);
}

/// The most devices of the ordinary profile, for a memory figure:
/// `cargo test --release -p anyway-control-nmos --all-features --test mirror -- --ignored a_week_with_1024`
#[test]
#[ignore = "a long run, by hand"]
fn a_week_with_1024_devices() {
    turnover(1_024, 1, 1_024, false);
    turnover(1_024, 1, 1_024, true);
}

#[test]
fn many_syncs_after_losses_end_no_grace_time_early() {
    // Found by the property test (seed 33): with more sweeps waiting
    // than there are places, one that waited took over an older one's
    // deadline, and what it was for went before its own time.
    let mut config = Config::default();
    config.backoff_first = Duration::from_millis(500);
    config.backoff_max = Duration::from_millis(500);
    let mut m = Mirror::new(source(Api::Query), config, 5);
    let both = [thing(1), thing(2)];
    let mut sockets = sync_nodes(&mut m, secs(1), &both, Some("a"));
    // Six registries one after another, two seconds apart. Thing 2 is
    // absent from the first on, thing 1 from the second on.
    for k in 0..6u64 {
        let at = secs(10 + 2 * k);
        m.closed(at - secs(1), sockets[0], Closed::Other);
        let holds: &[Value] = if k == 0 { &both[..1] } else { &[] };
        sockets = sync_nodes(&mut m, at, holds, Some(&format!("b{k}")));
        while m.poll(at).is_some() {}
        assert_eq!(m.len(), 2, "{k}");
    }
    // Each goes when its own 30 s have passed, and not before.
    let one = id_of(&thing(1));
    let two = id_of(&thing(2));
    while m.poll(secs(39)).is_some() {}
    assert!(m.get(Kind::Node, two).is_some());
    while m.poll(secs(40)).is_some() {}
    assert!(m.get(Kind::Node, two).is_none());
    while m.poll(secs(41)).is_some() {}
    assert!(m.get(Kind::Node, one).is_some(), "its time ends at 42 s");
    while m.poll(secs(42)).is_some() {}
    assert!(m.get(Kind::Node, one).is_none());
}
