// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The registration state machine against each case of IS-04 "Behaviour:
//! Registration", with a fake clock and fake registry answers.

mod support;

use std::time::Duration;

use anyway_control_nmos::is04::Registration;
use anyway_control_nmos::registration::{
    Answer, Call, Event, Registrar, Registry, Skipped, BACKOFF_FIRST, BACKOFF_MAX,
    DEFAULT_HEARTBEAT,
};
use anyway_control_nmos::Uuid;
use serde_json::Value;
use support::{engine, Validator, IS04};

#[path = "support/seeds.rs"]
mod random;
use random::seeds;

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn reg(name: &str, pri: u32) -> Registry {
    Registry {
        name: name.into(),
        pri,
    }
}

/// A registrar for the test engine, with every resource set.
fn registrar() -> (Registrar, Vec<Registration>) {
    let e = engine();
    let mut all = vec![
        Registration::Node(e.node.clone()),
        Registration::Device(e.device.clone()),
    ];
    all.extend(e.sources.iter().cloned().map(Registration::Source));
    all.extend(e.flows.iter().cloned().map(Registration::Flow));
    all.extend(e.senders.iter().cloned().map(Registration::Sender));
    all.extend(e.receivers.iter().cloned().map(Registration::Receiver));
    let mut r = Registrar::new(e.node);
    // In an order a registry would refuse: children first.
    for x in all.iter().skip(1).rev() {
        r.set(x.clone());
    }
    (r, all)
}

/// What a call is, for comparing: "POST nodes 5a5a...", "HB", "DELETE senders <id>".
fn what(c: &Call) -> String {
    if c.path.contains("/health/nodes/") {
        return "HB".into();
    }
    match c.method {
        "POST" => {
            let body: Value = serde_json::from_slice(c.body.as_ref().unwrap()).unwrap();
            format!(
                "POST {} {}",
                body["type"].as_str().unwrap(),
                body["data"]["id"].as_str().unwrap()
            )
        }
        m => {
            let mut p = c.path.rsplit('/');
            let id = p.next().unwrap();
            let plural = p.next().unwrap();
            format!("{m} {plural} {id}")
        }
    }
}

/// Runs calls at `now` until none is left, each answered by `answer`.
fn drive(r: &mut Registrar, now: Duration, mut answer: impl FnMut(&Call) -> Answer) -> Vec<String> {
    let mut out = vec![];
    while let Some(c) = r.poll(now) {
        let a = answer(&c);
        out.push(format!("{}@{}", what(&c), c.registry));
        r.answer(now, a);
        assert!(out.len() < 100, "a loop: {out:?}");
    }
    out
}

/// The order a registrar posts in: by kind (parents first), then by ID.
fn sorted(all: &[Registration]) -> Vec<Registration> {
    let rank = |x: &Registration| {
        [
            "nodes",
            "devices",
            "sources",
            "flows",
            "senders",
            "receivers",
        ]
        .iter()
        .position(|p| *p == x.plural())
        .unwrap()
    };
    let mut v = all.to_vec();
    v.sort_by_key(|x| (rank(x), x.core().id.to_string()));
    v
}

fn posts_in_order(all: &[Registration], at: &str) -> Vec<String> {
    sorted(all)
        .iter()
        .map(|x| format!("POST {} {}@{at}", type_of(x), x.core().id))
        .collect()
}

fn type_of(x: &Registration) -> &'static str {
    let p = x.plural();
    &p[..p.len() - 1]
}

fn ok(c: &Call) -> Answer {
    if c.path.contains("/health/") {
        Answer::Status(200)
    } else if c.method == "DELETE" {
        Answer::Status(204)
    } else {
        Answer::Status(201)
    }
}

#[test]
fn registers_in_order_then_heartbeats() {
    let (mut r, all) = registrar();
    assert!(r.poll(secs(0)).is_none(), "no registry yet");
    r.set_registries(vec![reg("a", 10)]);
    let mut v = Validator::new(IS04);
    let mut bodies = vec![];
    let calls = drive(&mut r, secs(0), |c| {
        assert_eq!(c.registry, "a");
        assert_eq!(c.timeout, DEFAULT_HEARTBEAT);
        if c.method == "POST" {
            assert_eq!(c.path, "/x-nmos/registration/v1.3/resource");
            bodies.push(serde_json::from_slice::<Value>(c.body.as_ref().unwrap()).unwrap());
        }
        ok(c)
    });
    for b in &bodies {
        v.check("registrationapi-resource-post-request.json", b);
    }
    assert_eq!(calls, posts_in_order(&all, "a"));
    assert!(r.is_registered());
    assert_eq!(r.take_events(), vec![Event::Registered("a".into())]);
    // Nothing until the heartbeat is due.
    assert_eq!(r.wake_at(), Some(secs(5)));
    assert!(r.poll(secs(4)).is_none());
    let c = r.poll(secs(5)).unwrap();
    assert_eq!(
        (c.method, c.path.as_str()),
        (
            "POST",
            &*format!(
                "/x-nmos/registration/v1.3/health/nodes/{}",
                all[0].core().id
            )
        )
    );
    assert!(c.body.is_none());
    assert!(r.poll(secs(5)).is_none(), "one call at a time");
    r.answer(secs(5), Answer::Status(200));
    assert_eq!(r.wake_at(), Some(secs(10)));
    // IS-09's interval from the next heartbeat on.
    r.set_heartbeat_interval(secs(2));
    drive(&mut r, secs(10), ok);
    assert_eq!(r.wake_at(), Some(secs(12)));
}

#[test]
fn a_registry_that_forgets_the_node_in_a_long_interval_is_not_left_that_long_again() {
    let (mut r, _) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    r.set_heartbeat_interval(secs(1000));
    drive(&mut r, secs(0), |c| {
        assert_eq!(c.timeout, DEFAULT_HEARTBEAT, "no call is waited for longer");
        ok(c)
    });
    assert_eq!(r.wake_at(), Some(secs(1000)), "as the system says");
    let mut forgot = true;
    drive(&mut r, secs(1000), |c| {
        if what(c) == "HB" && std::mem::take(&mut forgot) {
            Answer::Status(404)
        } else {
            ok(c)
        }
    });
    assert!(r.is_registered());
    assert_eq!(r.heartbeat_interval(), DEFAULT_HEARTBEAT);
    assert_eq!(r.wake_at(), Some(secs(1005)));
    // The same again from the same system changes nothing; another does.
    r.set_heartbeat_interval(secs(1000));
    assert_eq!(r.heartbeat_interval(), DEFAULT_HEARTBEAT);
    r.set_heartbeat_interval(secs(10));
    assert_eq!(r.heartbeat_interval(), secs(10));
    // One under 5 s is not made longer by a 404.
    r.set_heartbeat_interval(secs(2));
    drive(&mut r, secs(1005), ok);
    let mut forgot = true;
    drive(&mut r, secs(1007), |c| {
        if what(c) == "HB" && std::mem::take(&mut forgot) {
            Answer::Status(404)
        } else {
            ok(c)
        }
    });
    assert_eq!(r.heartbeat_interval(), secs(2));
}

#[test]
fn another_registry_that_does_not_know_the_node_says_nothing_of_the_interval() {
    let (mut r, _) = registrar();
    r.set_registries(vec![reg("a", 10), reg("b", 20)]);
    r.set_heartbeat_interval(secs(60));
    drive(&mut r, secs(0), ok);
    let mut asked = Vec::new();
    drive(&mut r, secs(60), |c| {
        asked.push(format!("{} {}", c.registry, what(c) == "HB"));
        match (c.registry.as_str(), what(c) == "HB") {
            ("a", _) => Answer::Failed,
            (_, true) => Answer::Status(404),
            _ => ok(c),
        }
    });
    assert_eq!(asked[..2], ["a true", "b true"]);
    assert_eq!(r.heartbeat_interval(), secs(60));
}

#[test]
fn a_200_on_first_registration_deletes_and_registers_again() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    let node = all[0].core().id;
    let mut first = true;
    let calls = drive(&mut r, secs(0), |c| {
        if what(c).starts_with("POST node") && first {
            first = false;
            Answer::Status(200)
        } else {
            ok(c)
        }
    });
    let mut want = vec![
        format!("POST node {node}@a"),
        format!("DELETE nodes {node}@a"),
    ];
    want.extend(posts_in_order(&all, "a"));
    assert_eq!(calls, want);
    assert_eq!(
        r.take_events(),
        vec![
            Event::StaleRecord("a".into()),
            Event::Registered("a".into())
        ]
    );

    // A registry that answers 200 again: accepted, no loop.
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    let calls = drive(&mut r, secs(0), |c| {
        if what(c).starts_with("POST node") {
            Answer::Status(200)
        } else {
            ok(c)
        }
    });
    assert_eq!(calls.len(), 2 + all.len());
    assert!(r.is_registered());
}

#[test]
fn a_400_is_not_retried_until_the_resource_changes() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    let bad = all[6].core().id; // a Sender
    let calls = drive(&mut r, secs(0), |c| {
        if what(c).contains(&bad.to_string()) {
            Answer::Status(400)
        } else {
            ok(c)
        }
    });
    // The others go on, the Receivers included.
    assert_eq!(calls, posts_in_order(&all, "a"));
    assert!(r.take_events().contains(&Event::Rejected {
        id: bad,
        status: 400
    }));
    // Heartbeats only, from now on.
    assert_eq!(drive(&mut r, secs(5), ok), vec!["HB@a".to_string()]);
    // Changed: tried again.
    r.set(all[6].clone());
    assert_eq!(
        drive(&mut r, secs(6), ok),
        vec![format!("POST sender {bad}@a")]
    );
}

#[test]
fn a_rejected_node_stops_everything_until_it_changes() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    let calls = drive(&mut r, secs(0), |_| Answer::Status(400));
    assert_eq!(calls.len(), 1);
    assert!(r.poll(secs(100)).is_none());
    assert!(!r.is_registered());
    r.set(all[0].clone());
    assert_eq!(drive(&mut r, secs(101), ok), posts_in_order(&all, "a"));
}

#[test]
fn a_404_heartbeat_registers_everything_again() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    drive(&mut r, secs(0), ok);
    r.take_events();
    let mut first = true;
    let calls = drive(&mut r, secs(5), |c| {
        if what(c) == "HB" && first {
            first = false;
            Answer::Status(404)
        } else {
            ok(c)
        }
    });
    let mut want = vec!["HB@a".to_string()];
    want.extend(posts_in_order(&all, "a"));
    assert_eq!(calls, want);
    assert_eq!(
        r.take_events(),
        vec![Event::Forgotten("a".into()), Event::Registered("a".into())]
    );
}

#[test]
fn a_failing_registry_hands_over_to_the_next_with_a_heartbeat_first() {
    for failure in [
        Answer::Status(500),
        Answer::Status(503),
        Answer::Failed,
        Answer::Status(409),
    ] {
        let (mut r, all) = registrar();
        r.set_registries(vec![reg("b", 20), reg("a", 10)]);
        drive(&mut r, secs(0), ok);
        assert_eq!(r.registry().unwrap().name, "a");
        r.take_events();
        // a fails the heartbeat; b still holds the Node (a cluster).
        let calls = drive(&mut r, secs(5), |c| {
            if c.registry == "a" {
                failure
            } else {
                ok(c)
            }
        });
        assert_eq!(
            calls,
            vec!["HB@a".to_string(), "HB@b".to_string()],
            "{failure:?}"
        );
        assert_eq!(r.registry().unwrap().name, "b");
        assert!(r.is_registered());
        assert_eq!(
            r.take_events(),
            vec![
                Event::Failed {
                    registry: "a".into(),
                    answer: failure
                },
                Event::Registered("b".into())
            ]
        );
        // b does not: everything again.
        let (mut r, _) = registrar();
        r.set_registries(vec![reg("a", 10), reg("b", 20)]);
        drive(&mut r, secs(0), ok);
        let calls = drive(&mut r, secs(5), |c| {
            match (c.registry.as_str(), what(c).as_str()) {
                ("a", _) => failure,
                ("b", "HB") => Answer::Status(404),
                _ => ok(c),
            }
        });
        let mut want = vec!["HB@a".to_string(), "HB@b".to_string()];
        want.extend(posts_in_order(&all, "b"));
        assert_eq!(calls, want, "{failure:?}");
    }
}

/// A registry that holds the engine's Node at v1.2, as a version before this
/// one registered it, until it is deleted there.
struct HeldAtV12 {
    held: bool,
    calls: Vec<String>,
}

impl HeldAtV12 {
    fn answer(&mut self, c: &Call) -> (Answer, Option<String>) {
        self.calls.push(format!("{} {}", c.method, c.path));
        let old = |node: &str| format!("/x-nmos/registration/v1.2/resource/nodes/{node}");
        let node = engine().node.core.id.to_string();
        if c.method == "DELETE" && c.path == old(&node) {
            self.held = false;
            return (Answer::Status(204), None);
        }
        if self.held {
            return (Answer::Status(409), Some(old(&node)));
        }
        (ok(c), None)
    }
}

/// Makes every call due at `now`, each answered with its `Location`.
fn drive_with(
    r: &mut Registrar,
    now: Duration,
    mut answer: impl FnMut(&Call) -> (Answer, Option<String>),
) -> usize {
    let mut n = 0;
    while let Some(c) = r.poll(now) {
        let (a, location) = answer(&c);
        r.answer_at(now, a, location.as_deref());
        n += 1;
        assert!(n < 100, "calls without end");
    }
    n
}

#[test]
fn a_409_is_unregistered_where_it_is_held_then_registered_again() {
    let (mut r, all) = registrar();
    let node = all[0].core().id;
    r.set_registries(vec![reg("a", 10)]);
    let mut registry = HeldAtV12 {
        held: true,
        calls: Vec::new(),
    };
    drive_with(&mut r, secs(0), |c| registry.answer(c));
    assert_eq!(
        registry.calls[..3],
        [
            "POST /x-nmos/registration/v1.3/resource".to_string(),
            format!("DELETE /x-nmos/registration/v1.2/resource/nodes/{node}"),
            "POST /x-nmos/registration/v1.3/resource".to_string(),
        ]
    );
    assert_eq!(registry.calls.len(), 2 + all.len(), "everything, once");
    assert!(r.is_registered());
    assert_eq!(
        r.take_events(),
        [
            Event::StaleRecord("a".into()),
            Event::Registered("a".into())
        ]
    );
    // The same on a later heartbeat: all of it is registered again.
    drive_with(&mut r, secs(5), |c| registry.answer(c));
    registry.held = true;
    registry.calls.clear();
    drive_with(&mut r, secs(10), |c| registry.answer(c));
    assert!(registry.calls[0].contains("/health/nodes/"));
    assert!(registry.calls[1].starts_with("DELETE /x-nmos/registration/v1.2/"));
    assert_eq!(registry.calls.len(), 2 + all.len());
    assert!(r.is_registered());
}

#[test]
fn a_child_held_at_another_version_is_unregistered_there_and_registered_again() {
    let (mut r, all) = registrar();
    let device = all[1].core().id;
    let old = format!("/x-nmos/registration/v1.1/resource/devices/{device}");
    r.set_registries(vec![reg("a", 10)]);
    let (mut held, mut calls) = (true, Vec::new());
    drive_with(&mut r, secs(0), |c| {
        calls.push(format!("{} {}", c.method, c.path));
        if c.path == old {
            held = false;
            return (Answer::Status(204), None);
        }
        let it = c.method == "POST" && what(c).starts_with("POST device");
        if held && it {
            return (Answer::Status(409), Some(old.clone()));
        }
        (ok(c), None)
    });
    assert_eq!(calls.iter().filter(|c| c.starts_with("DELETE")).count(), 1);
    assert_eq!(calls.len(), 2 + all.len());
    assert!(r.is_registered());
}

#[test]
fn a_resource_changed_at_a_registry_that_restarted_empty_is_registered_again() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    drive(&mut r, secs(0), ok);
    // The registry starts again with nothing. A Sender changes before the
    // next heartbeat: refused, as the registry has no parent for it.
    let mut held: Vec<String> = Vec::new();
    let mut registry = |c: &Call| {
        if c.path.contains("/health/") {
            let known = held.iter().any(|h| h == "node");
            return Answer::Status(if known { 200 } else { 404 });
        }
        let kind = what(c).split(' ').nth(1).unwrap().to_string();
        let parent = match kind.as_str() {
            "node" => None,
            "device" => Some("node"),
            _ => Some("device"),
        };
        if parent.is_some_and(|p| !held.iter().any(|h| h == p)) {
            return Answer::Status(400);
        }
        held.push(kind);
        Answer::Status(201)
    };
    let sender = sorted(&all)[6].clone();
    assert_eq!(sender.plural(), "senders");
    r.set(sender.clone());
    let calls = drive(&mut r, secs(1), &mut registry);
    assert_eq!(calls, [format!("POST sender {}@a", sender.core().id)]);
    // The heartbeat finds the Node gone: each resource, that one too.
    let calls = drive(&mut r, secs(5), &mut registry);
    let mut want = vec!["HB@a".to_string()];
    want.extend(posts_in_order(&all, "a"));
    assert_eq!(calls, want);
    // One that is truly bad is refused once more, and then let be.
    r.set(sender.clone());
    let bad = |c: &Call| match what(c).starts_with("POST sender") {
        true => Answer::Status(400),
        false => ok(c),
    };
    assert_eq!(drive(&mut r, secs(6), bad).len(), 1);
    assert_eq!(drive(&mut r, secs(10), bad), ["HB@a"]);
}

/// A registry that takes a resource only when it holds its parent, and none of
/// `bad` (as `what` writes them).
struct Strict {
    held: Vec<String>,
    bad: Vec<String>,
}

impl Strict {
    fn answer(&mut self, c: &Call) -> Answer {
        let w = what(c);
        if w == "HB" {
            return Answer::Status(200);
        }
        let kind = w.split(' ').nth(1).unwrap();
        let parent = match kind {
            "node" => None,
            "device" => Some("node"),
            _ => Some("device"),
        };
        let there = |p: &str| self.held.iter().any(|h| h == p);
        if self.bad.contains(&w) || parent.is_some_and(|p| !there(p)) {
            return Answer::Status(400);
        }
        self.held.push(kind.to_string());
        Answer::Status(201)
    }
}

#[test]
fn what_was_refused_for_want_of_its_parent_is_sent_once_the_parent_is_taken() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    let name = |x: &Registration| format!("POST {} {}", type_of(x), x.core().id);
    let (device, sender) = (sorted(&all)[1].clone(), sorted(&all)[6].clone());
    assert_eq!((device.plural(), sender.plural()), ("devices", "senders"));
    let mut registry = Strict {
        held: Vec::new(),
        // The Device; and one Sender on its own account.
        bad: vec![name(&device), name(&sender)],
    };
    // All are tried, once, and refused but for the Node.
    let calls = drive(&mut r, secs(0), |c| registry.answer(c));
    assert_eq!(calls, posts_in_order(&all, "a"));
    assert_eq!(registry.held, ["node"]);
    for n in 1..4 {
        let calls = drive(&mut r, secs(5 * n), |c| registry.answer(c));
        assert_eq!(calls, ["HB@a"], "not again as they are");
    }
    // The Device has changed and is taken: what is below it follows, in order.
    registry.bad.remove(0);
    r.set(device.clone());
    let calls = drive(&mut r, secs(16), |c| registry.answer(c));
    assert_eq!(calls, posts_in_order(&all, "a")[1..]);
    assert_eq!(registry.held.len(), all.len() - 1);
    // The Sender was refused with its parent there: on its own account, so not
    // sent again, also when the Device changes once more.
    r.set(device.clone());
    let calls = drive(&mut r, secs(17), |c| registry.answer(c));
    assert_eq!(calls, [format!("{}@a", name(&device))]);
    registry.bad.clear();
    r.set(sender.clone());
    let calls = drive(&mut r, secs(18), |c| registry.answer(c));
    assert_eq!(calls, [format!("{}@a", name(&sender))]);
    assert_eq!(registry.held.len(), all.len() + 1);
}

#[test]
fn what_is_changed_or_removed_while_its_parent_is_refused_is_sent_as_it_is_then() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    let s = sorted(&all);
    let (device, gone, changed) = (s[1].clone(), s[7].clone(), s[8].clone());
    let name = |x: &Registration| format!("POST {} {}", type_of(x), x.core().id);
    let mut registry = Strict {
        held: Vec::new(),
        bad: vec![name(&device)],
    };
    drive(&mut r, secs(0), |c| registry.answer(c));
    // One goes; one changes, and is refused again.
    r.remove(gone.core().id);
    r.set(changed.clone());
    let calls = drive(&mut r, secs(1), |c| registry.answer(c));
    assert_eq!(calls, [format!("{}@a", name(&changed))]);
    registry.bad.clear();
    r.set(device.clone());
    let calls = drive(&mut r, secs(2), |c| registry.answer(c));
    let mut want = posts_in_order(&all, "a")[1..].to_vec();
    want.retain(|c| !c.contains(&gone.core().id.to_string()));
    assert_eq!(calls, want, "each once");
}

#[test]
fn a_call_out_when_its_registry_goes_is_made_again_at_the_next() {
    // Whichever call is out, and whether or not the next still holds the Node.
    for nth in 1..=10 {
        for knows in [true, false] {
            let (mut r, all) = registrar();
            r.set_registries(vec![reg("a", 10)]);
            let mut at_b: Vec<String> = Vec::new();
            let mut taken: Vec<String> = Vec::new();
            for n in 1..=nth {
                let c = r.poll(secs(0)).unwrap();
                if n == nth {
                    r.set_registries(vec![reg("b", 10)]);
                } else {
                    taken.push(what(&c));
                }
                r.answer(secs(0), ok(&c));
            }
            for t in 1..20 {
                let calls = drive(&mut r, secs(t), |c| match what(c).as_str() {
                    // A cluster holds what the first one took.
                    "HB" if !knows && !at_b.iter().any(|x| x.starts_with("POST node")) => {
                        Answer::Status(404)
                    }
                    w => {
                        at_b.push(w.to_string());
                        ok(c)
                    }
                });
                assert!(calls.len() <= 12, "{calls:?}");
            }
            if knows {
                at_b.extend(taken);
            }
            for x in &all {
                let posts = at_b.iter().filter(|p| p.contains(&x.core().id.to_string()));
                assert_eq!(
                    posts.count(),
                    1,
                    "call {nth}, knows {knows}: {}",
                    type_of(x)
                );
            }
        }
    }
}

#[test]
fn a_registry_that_goes_on_refusing_is_asked_ever_less_often() {
    type Refuse = fn(&Call) -> (Answer, Option<String>);
    let place = |c: &Call| {
        // Wherever it says, and however often it is deleted there.
        let node = engine().node.core.id;
        let at = format!("http://192.0.2.9/x-nmos/registration/v1.2/resource/nodes/{node}");
        let gone = c.method == "DELETE";
        (Answer::Status(if gone { 204 } else { 409 }), Some(at))
    };
    let refusals: [(&str, Refuse); 7] = [
        ("409, with a place", place),
        ("409, without one", |_| (Answer::Status(409), None)),
        ("409, at our own version", |_| {
            let at = "/x-nmos/registration/v1.3/resource/nodes/x";
            (Answer::Status(409), Some(at.into()))
        }),
        ("409, and its DELETE too", |_| {
            let at = "/x-nmos/registration/v1.2/resource/nodes/x";
            (Answer::Status(409), Some(at.into()))
        }),
        ("503", |_| (Answer::Status(503), None)),
        // It takes everything, and then no heartbeat.
        ("409 for each heartbeat", |c| {
            let at = "/x-nmos/registration/v1.2/resource/nodes/x";
            match what(c) == "HB" {
                true => (Answer::Status(409), Some(at.into())),
                false => (ok(c), None),
            }
        }),
        // The Node is taken each time, what comes after it never.
        ("503 for a Device", |c| match what(c).as_str() {
            w if w.starts_with("POST device") => (Answer::Status(503), None),
            _ => (ok(c), None),
        }),
    ];
    for (name, refuse) in refusals {
        let (mut r, _) = registrar();
        r.set_registries(vec![reg("a", 10)]);
        let (mut calls, mut early, mut waits) = (0, 0, Vec::new());
        let mut now = secs(0);
        while now < secs(3_600) {
            let made = drive_with(&mut r, now, refuse);
            calls += made;
            early += if now <= secs(11) { made } else { 0 };
            let next = r.wake_at().expect(name);
            assert!(next > now, "{name}: at once again");
            waits.push(next - now);
            now = next;
        }
        // Where it takes everything, that alone is ten calls.
        let most = if name.contains("heartbeat") { 40 } else { 16 };
        assert!(early <= most, "{name}: {early} calls in 11 s");
        // Rounds of 1, 2, 4 ... 64 s, each by its jitter down to half; and
        // where it registers, the 5 s to a heartbeat within each.
        println!("{name}: {calls} calls, {} rounds in an hour", waits.len());
        assert!(waits.len() <= 260, "{name}: {} rounds", waits.len());
        assert!(calls <= 1_200, "{name}: {calls} calls in an hour");
        assert!(waits.iter().all(|w| *w <= BACKOFF_MAX), "{name}");
        let last = waits.iter().rev().take(4).max().unwrap();
        assert!(*last >= BACKOFF_MAX / 2, "{name}: {last:?} at the end");
        // Once it has taken all and a heartbeat, the next trouble starts
        // from the shortest wait.
        for later in [0, 5] {
            drive_with(&mut r, now + secs(later), |c| (ok(c), None));
        }
        assert!(r.is_registered(), "{name}");
        r.take_events();
        drive_with(&mut r, now + secs(10), |_| (Answer::Status(503), None));
        let events = r.take_events();
        let first = events
            .iter()
            .any(|e| matches!(e, Event::AllFailed(w) if *w <= BACKOFF_FIRST));
        assert!(first, "{name}: {events:?}");
    }
}

#[test]
fn what_a_409_says_deletes_nothing_but_the_nodes_own() {
    let (_, all) = registrar();
    let node = all[0].core().id;
    for (location, deleted) in [
        (
            format!("/x-nmos/registration/v1.2/resource/nodes/{node}"),
            true,
        ),
        (
            format!("/x-nmos/registration/v1.0/health/nodes/{node}"),
            true,
        ),
        // Another place, another resource: the version alone is taken.
        (
            "http://192.0.2.66:81/x-nmos/registration/v1.2/resource/nodes/other".into(),
            true,
        ),
        ("/x-nmos/registration/v1.3/resource/nodes/x".into(), false),
        ("/x-nmos/registration/v1.2/../../../admin".into(), true),
        ("/x-nmos/registration/../v1.2/resource".into(), false),
        ("/x-nmos/registration/v1.99999/x".into(), false),
        ("/x-nmos/query/v1.2/nodes".into(), false),
        ("v1.2".into(), false),
        (String::new(), false),
    ] {
        let (mut r, _) = registrar();
        r.set_registries(vec![reg("a", 10)]);
        let mut calls = Vec::new();
        drive_with(&mut r, secs(0), |c| {
            calls.push((c.method, c.path.clone(), c.registry.clone()));
            (Answer::Status(409), Some(location.clone()))
        });
        let deletes: Vec<_> = calls.iter().filter(|c| c.0 == "DELETE").collect();
        assert_eq!(!deletes.is_empty(), deleted, "{location:?}");
        for (_, path, registry) in deletes {
            assert!(path.ends_with(&format!("/resource/nodes/{node}")), "{path}");
            assert!(path.starts_with("/x-nmos/registration/v1."), "{path}");
            assert!(!path.contains(".."), "{path}");
            assert_eq!(registry, "a");
        }
    }
}

#[test]
fn a_resource_removed_or_left_at_another_version_is_deleted_there() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    drive(&mut r, secs(0), ok);
    let at_v12 = |calls: &mut Vec<String>, c: &Call| {
        calls.push(c.path.clone());
        let new = c.method == "DELETE" && c.path.contains("/v1.3/");
        match c.path.replace("/v1.3/", "/v1.2/") {
            old if new => (Answer::Status(409), Some(old)),
            _ => (ok(c), None),
        }
    };
    // Removed while the engine runs.
    let sender = sorted(&all)[6].core().id;
    r.remove(sender);
    let mut calls = Vec::new();
    drive_with(&mut r, secs(1), |c| at_v12(&mut calls, c));
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[1].contains("/v1.2/") && calls[1].ends_with(&sender.to_string()));
    // And at the end.
    r.shutdown();
    let mut calls = Vec::new();
    drive_with(&mut r, secs(2), |c| at_v12(&mut calls, c));
    assert!(r.is_stopped());
    assert_eq!(
        calls.iter().filter(|c| c.contains("/v1.2/")).count(),
        all.len() - 1
    );
}

#[test]
fn a_call_that_fails_mid_registration_is_made_again_at_the_next_registry() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10), reg("b", 20)]);
    let flow = sorted(&all)[4].core().id;
    assert_eq!(sorted(&all)[4].plural(), "flows");
    let calls = drive(&mut r, secs(0), |c| {
        if c.registry == "a" && what(c).contains(&flow.to_string()) {
            Answer::Failed
        } else {
            ok(c)
        }
    });
    // Node, device, two sources at a; the flow fails; b holds the Node
    // (heartbeat 200), so the flow and the rest go to b.
    let mut want: Vec<String> = posts_in_order(&all, "a")[..5].to_vec();
    want.push("HB@b".into());
    want.extend(posts_in_order(&all, "b")[4..].iter().cloned());
    assert_eq!(calls, want);
}

/// Two registries: the first restarts (503) and is well again, then the one
/// in use goes away. The first is asked again, and waited for if it fails.
#[test]
fn when_the_registry_in_use_goes_away_the_ones_that_failed_before_are_asked_again() {
    for well in [true, false] {
        let (mut r, _) = registrar();
        r.set_registries(vec![reg("a", 10), reg("b", 20)]);
        drive(&mut r, secs(0), ok);
        let failed = |c: &Call| match c.registry.as_str() {
            "a" => Answer::Status(503),
            _ => ok(c),
        };
        assert_eq!(drive(&mut r, secs(5), failed), ["HB@a", "HB@b"]);
        assert!(r.is_registered());
        r.take_events();
        r.set_registries(vec![reg("a", 10)]);
        assert!(!r.is_registered());
        if well {
            assert_eq!(drive(&mut r, secs(6), ok), ["HB@a"]);
            assert!(r.is_registered());
            continue;
        }
        assert_eq!(drive(&mut r, secs(6), failed), ["HB@a"]);
        let events = r.take_events();
        let waits = |e: &Event| matches!(e, Event::AllFailed(w) if *w <= BACKOFF_FIRST);
        assert!(events.iter().any(waits), "{events:?}");
        assert_eq!(drive(&mut r, secs(7), ok), ["HB@a"]);
        assert!(r.is_registered());
    }
}

/// All failed, and a long wait has begun: one that comes back, or a new one,
/// has not failed, and is asked at the next poll.
#[test]
fn a_registry_that_comes_to_the_list_does_not_wait_for_those_that_failed() {
    for name in ["b", "c"] {
        let (mut r, _) = registrar();
        r.set_registries(vec![reg("a", 10), reg("b", 20)]);
        let dead = |_: &Call| Answer::Failed;
        let mut now = secs(0);
        for _ in 0..8 {
            drive(&mut r, now, dead);
            now = r.wake_at().unwrap();
        }
        drive(&mut r, now, dead);
        r.set_registries(vec![reg("a", 10)]);
        assert!(r.wake_at().unwrap() > now + BACKOFF_MAX / 4);
        assert!(r.poll(now).is_none(), "nothing new: the wait goes on");
        r.set_registries(vec![reg("a", 10), reg(name, 20)]);
        let calls = drive(&mut r, now, ok);
        assert!(calls[0].ends_with(&format!("@{name}")), "{calls:?}");
        assert!(r.is_registered());
    }
}

/// What a registry of the model holds.
#[derive(Default)]
struct Held {
    node: bool,
    children: std::collections::BTreeSet<String>,
}

impl Held {
    fn answer(&mut self, c: &Call) -> Answer {
        let id = c.path.rsplit('/').next().unwrap().to_string();
        if c.path.contains("/health/") {
            return Answer::Status(if self.node { 200 } else { 404 });
        }
        if c.method == "DELETE" {
            if c.path.contains("/nodes/") {
                self.node = false;
                self.children.clear();
            } else {
                self.children.remove(&id);
            }
            return Answer::Status(204);
        }
        let body: Value = serde_json::from_slice(c.body.as_ref().unwrap()).unwrap();
        let id = body["data"]["id"].as_str().unwrap().to_string();
        let held = if body["type"] == "node" {
            std::mem::replace(&mut self.node, true)
        } else {
            !self.children.insert(id)
        };
        Answer::Status(if held { 200 } else { 201 })
    }
}

/// Registries come and go in any order: listed or not, answering or not,
/// forgetting what they held, also while a call is out. Whenever one that is
/// listed has answered for as long as the longest wait, the Node is
/// registered with one, and, where the registries share what they hold (a
/// cluster, for which IS-04 has a heartbeat first at the next), all of it is
/// there. Of single ones only the Node is asked: one that got half of it
/// before says 200 to the heartbeat, until it drops that by itself.
#[test]
fn with_a_registry_that_answers_the_node_is_registered_in_the_end() {
    const NAMES: [&str; 3] = ["a", "b", "c"];
    let mut seen = [0u32; 2];
    for seed in seeds(1, 600) {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut roll = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let (mut r, all) = registrar();
        r.set_seed(seed);
        // Each its own store, or all the first.
        let single = seed % 2 == 0;
        let store = |i: usize| if single { i } else { 0 };
        let mut held: [Held; 3] = Default::default();
        let (mut listed, mut up) = ([false; 3], [false; 3]);
        let mut now = secs(0);
        let list = |r: &mut Registrar, listed: &[bool; 3]| {
            let all = (0..3).filter(|&i| listed[i]);
            r.set_registries(all.map(|i| reg(NAMES[i], i as u32)).collect());
        };
        let at = |c: &Call| NAMES.iter().position(|n| *n == c.registry).unwrap();
        for _ in 0..12 {
            for _ in 0..roll(12) {
                let i = roll(3) as usize;
                match roll(4) {
                    0 | 1 => {
                        listed[i] = !listed[i];
                        list(&mut r, &listed);
                    }
                    2 => up[i] = !up[i],
                    // Started again, empty.
                    _ => held[store(i)] = Held::default(),
                }
                // Some calls, perhaps none, and time.
                for _ in 0..roll(12) {
                    let Some(c) = r.poll(now) else { break };
                    if roll(6) == 0 {
                        // The list changes with the call out.
                        let i = roll(3) as usize;
                        listed[i] = !listed[i];
                        list(&mut r, &listed);
                    }
                    let i = at(&c);
                    let a = if up[i] {
                        held[store(i)].answer(&c)
                    } else {
                        Answer::Failed
                    };
                    r.answer(now, a);
                }
                now += Duration::from_millis(roll(4_000));
                // One that has come back to the list since it last failed is
                // asked at the next poll.
                if roll(4) == 0 && !r.is_registered() {
                    let i = roll(3) as usize;
                    listed[i] = false;
                    list(&mut r, &listed);
                    (listed[i], up[i]) = (true, true);
                    list(&mut r, &listed);
                    let mut asked = false;
                    for _ in 0..4 {
                        let Some(c) = r.poll(now) else { break };
                        asked |= at(&c) == i;
                        let i = at(&c);
                        let a = if up[i] {
                            held[store(i)].answer(&c)
                        } else {
                            Answer::Failed
                        };
                        r.answer(now, a);
                    }
                    assert!(asked || r.is_registered(), "seed {seed}: {i} not asked");
                }
            }
            // From here on nothing changes. The longest wait, and the
            // heartbeats after it.
            let end = now + BACKOFF_MAX + 3 * DEFAULT_HEARTBEAT;
            let mut calls = 0;
            while now < end {
                while let Some(c) = r.poll(now) {
                    let i = at(&c);
                    let a = if up[i] {
                        held[store(i)].answer(&c)
                    } else {
                        Answer::Failed
                    };
                    r.answer(now, a);
                    calls += 1;
                    assert!(calls < 5_000, "seed {seed}: a loop");
                }
                now += Duration::from_millis(250);
            }
            let well = (0..3).any(|i| listed[i] && up[i]);
            assert_eq!(r.is_registered(), well, "seed {seed}");
            seen[usize::from(well)] += 1;
            if well {
                let i = NAMES
                    .iter()
                    .position(|n| *n == r.registry().unwrap().name)
                    .unwrap();
                assert!(up[i] && listed[i] && held[store(i)].node, "seed {seed}");
                if !single {
                    assert_eq!(held[0].children.len(), all.len() - 1, "seed {seed}");
                }
            }
        }
    }
    assert!(seen.iter().all(|n| *n > 1_000), "{seen:?}");
}

#[test]
fn when_every_registry_fails_it_backs_off_exponentially() {
    /// The waits of nine rounds of failure, from a seed (or the default).
    fn waits(seed: Option<u64>) -> (Registrar, Vec<Registration>, Duration, Vec<Duration>) {
        let (mut r, all) = registrar();
        if let Some(seed) = seed {
            r.set_seed(seed);
        }
        r.set_registries(vec![reg("a", 10), reg("b", 20)]);
        let mut now = secs(0);
        let mut waits = vec![];
        for _ in 0..9 {
            let calls = drive(&mut r, now, |_| Answer::Status(503));
            assert_eq!(calls.len(), 2, "{calls:?}");
            let at = r.wake_at().unwrap();
            waits.push(at - now);
            assert!(r.poll(at - Duration::from_nanos(1)).is_none());
            now = at;
        }
        (r, all, now, waits)
    }
    let (mut r, all, now, w) = waits(None);
    // Between half and all of 1 s doubling to 64 s.
    for (wait, full) in w.iter().zip([1, 2, 4, 8, 16, 32, 64, 64, 64]) {
        assert!(*wait >= secs(full) / 2 && *wait <= secs(full), "{w:?}");
    }
    assert_eq!(BACKOFF_FIRST, secs(1));
    assert_eq!(BACKOFF_MAX, secs(64));
    let events = r.take_events();
    assert!(events.contains(&Event::AllFailed(*w.last().unwrap())));
    // Jitter: nodes with other seeds do not retry in step; the same seed
    // gives the same waits (no clock, no random source in the crate).
    let (_, _, _, w2) = waits(Some(42));
    let (_, _, _, w3) = waits(Some(42));
    assert_ne!(w, w2);
    assert_eq!(w2, w3);
    // A registry comes back: registered, and the backoff starts over.
    assert_eq!(drive(&mut r, now, ok), posts_in_order(&all, "a"));
    let t = now + secs(5);
    drive(&mut r, t, |_| Answer::Status(500));
    let next = r.wake_at().unwrap() - t;
    assert!(
        next >= BACKOFF_FIRST / 2 && next <= BACKOFF_FIRST,
        "{next:?}"
    );
}

#[test]
fn changes_made_while_no_registry_holds_the_node_are_posted_later() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10), reg("b", 20)]);
    drive(&mut r, secs(0), ok);
    // Both fail the heartbeat: backoff, nothing holds the Node.
    drive(&mut r, secs(5), |_| Answer::Status(503));
    assert!(!r.is_registered());
    // An activation during the outage: the Receiver and Sender change.
    let rx = all[9].clone();
    let tx = all[6].clone();
    r.set(rx.clone());
    r.set(tx.clone());
    let at = r.wake_at().unwrap();
    // b still holds the Node (a cluster): heartbeat 200, then the two
    // changes, the Sender first (parents before children).
    let calls = drive(&mut r, at, |c| {
        if c.registry == "a" {
            Answer::Status(503)
        } else {
            ok(c)
        }
    });
    assert_eq!(
        calls,
        vec![
            "HB@a".to_string(),
            "HB@b".to_string(),
            format!("POST sender {}@b", tx.core().id),
            format!("POST receiver {}@b", rx.core().id),
        ]
    );
    // Posted once: nothing more.
    assert!(drive(&mut r, at, ok).is_empty());

    // The same during a failover without backoff.
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10), reg("b", 20)]);
    drive(&mut r, secs(0), ok);
    let c = r.poll(secs(5)).unwrap();
    assert_eq!(what(&c), "HB");
    r.answer(secs(5), Answer::Failed);
    // Between the failure and the first heartbeat to b.
    r.set(all[3].clone());
    let calls = drive(&mut r, secs(5), ok);
    assert_eq!(
        calls,
        vec![
            "HB@b".to_string(),
            format!("POST source {}@b", all[3].core().id)
        ]
    );
}

#[test]
fn changes_while_registered_are_posted_and_removals_deleted() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    drive(&mut r, secs(0), ok);
    let rx = all.last().unwrap().clone();
    let id = rx.core().id;
    r.set(rx.clone());
    r.set(rx.clone());
    assert_eq!(
        drive(&mut r, secs(1), ok),
        vec![format!("POST receiver {id}@a")]
    );
    r.remove(id);
    assert_eq!(
        drive(&mut r, secs(2), ok),
        vec![format!("DELETE receivers {id}@a")]
    );
    // The Node is never removed this way, and an unknown ID is ignored.
    r.remove(all[0].core().id);
    r.remove(Uuid::new_v4([9; 16]));
    assert!(drive(&mut r, secs(3), ok).is_empty());
    // Removed before its registration was answered: deleted after.
    let tx = all[6].clone();
    r.set(tx.clone());
    let c = r.poll(secs(4)).unwrap();
    assert!(what(&c).starts_with("POST sender"));
    r.remove(tx.core().id);
    r.answer(secs(4), Answer::Status(200));
    assert_eq!(
        drive(&mut r, secs(4), ok),
        vec![format!("DELETE senders {}@a", tx.core().id)]
    );
}

#[test]
fn shutdown_unregisters_children_first() {
    let (mut r, all) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    drive(&mut r, secs(0), ok);
    r.shutdown();
    let calls = drive(&mut r, secs(1), ok);
    let mut want: Vec<String> = all
        .iter()
        .rev()
        .map(|x| format!("DELETE {} {}@a", x.plural(), x.core().id))
        .collect();
    // Within one kind the order does not matter: compare kinds in order.
    let kinds = |v: &[String]| {
        v.iter()
            .map(|s| s.split(' ').nth(1).unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(&calls), kinds(&want));
    want.sort();
    let mut got = calls.clone();
    got.sort();
    assert_eq!(got, want);
    assert!(r.is_stopped());
    assert!(r.take_events().contains(&Event::Stopped));
    assert!(r.poll(secs(10)).is_none());
    assert_eq!(r.wake_at(), None);

    // A failure during shutdown: give up, the registry's garbage
    // collection does the rest.
    let (mut r, _) = registrar();
    r.set_registries(vec![reg("a", 10)]);
    drive(&mut r, secs(0), ok);
    r.shutdown();
    assert_eq!(drive(&mut r, secs(1), |_| Answer::Failed).len(), 1);
    assert!(r.is_stopped());

    // Never registered: stopped at once.
    let (mut r, _) = registrar();
    r.shutdown();
    assert!(r.is_stopped());
}

#[test]
fn registries_are_picked_by_priority_and_kept_while_listed() {
    let (mut r, _) = registrar();
    r.set_registries(vec![reg("c", 30), reg("a", 10), reg("b", 10)]);
    assert_eq!(r.poll(secs(0)).unwrap().registry, "a");
    r.answer(secs(0), Answer::Status(201));
    drive(&mut r, secs(0), ok);
    // A better one appears: stay.
    r.set_registries(vec![reg("z", 0), reg("a", 10), reg("c", 30)]);
    assert_eq!(drive(&mut r, secs(5), ok), vec!["HB@a".to_string()]);
    // The current one goes: the best of the rest, heartbeat first.
    r.set_registries(vec![reg("z", 0), reg("c", 30)]);
    assert!(!r.is_registered());
    assert_eq!(drive(&mut r, secs(6), ok), vec!["HB@z".to_string()]);
    // None left.
    r.set_registries(vec![]);
    assert!(r.take_events().contains(&Event::NoRegistry));
    assert!(r.poll(secs(7)).is_none());
}

#[test]
fn txt_records_filter_registries() {
    let good = [
        ("api_ver", "v1.2,v1.3"),
        ("api_proto", "http"),
        ("api_auth", "false"),
        ("pri", "10"),
    ];
    assert_eq!(Registry::from_txt("r", good, false), Ok(reg("r", 10)));
    let with = |k: &str, v: &'static str| {
        good.iter()
            .map(move |&(a, b)| if a == k { (a, v) } else { (a, b) })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        Registry::from_txt("r", with("api_ver", "v1.2"), false),
        Err(Skipped::NoVersion)
    );
    assert_eq!(
        Registry::from_txt("r", with("api_ver", "v1.30"), false),
        Err(Skipped::NoVersion)
    );
    assert_eq!(
        Registry::from_txt("r", with("api_proto", "https"), false),
        Err(Skipped::NotHttp)
    );
    assert_eq!(
        Registry::from_txt("r", with("api_auth", "true"), false),
        Err(Skipped::NeedsAuthorization)
    );
    assert_eq!(
        Registry::from_txt("r", with("api_auth", "maybe"), false),
        Err(Skipped::BadTxt("api_auth"))
    );
    assert_eq!(
        Registry::from_txt("r", with("pri", "x"), false),
        Err(Skipped::BadTxt("pri"))
    );
    assert_eq!(
        Registry::from_txt("r", with("pri", "100"), false),
        Err(Skipped::Development)
    );
    assert_eq!(
        Registry::from_txt("r", with("pri", "100"), true),
        Ok(reg("r", 100))
    );
    let missing: Vec<_> = good
        .iter()
        .copied()
        .filter(|(k, _)| *k != "api_auth")
        .collect();
    assert_eq!(
        Registry::from_txt("r", missing, false),
        Err(Skipped::BadTxt("api_auth"))
    );
}

#[test]
fn it_registers_again_after_a_shutdown() {
    let (mut r, all) = registrar();
    r.restart();
    r.set_registries(vec![reg("a", 10)]);
    let first = drive(&mut r, secs(0), ok);
    r.shutdown();
    drive(&mut r, secs(1), ok);
    assert!(r.is_stopped() && !r.is_registered());
    r.restart();
    assert!(!r.is_stopped());
    let again = drive(&mut r, secs(2), ok);
    assert_eq!(again, first, "everything, in order, from the start");
    assert!(r.is_registered());

    // Asked for while the shutdown goes on: that is finished first.
    r.shutdown();
    let one = r.poll(secs(3)).unwrap();
    assert_eq!(one.method, "DELETE");
    r.restart();
    r.answer(secs(3), Answer::Status(204));
    let calls = drive(&mut r, secs(3), ok);
    let gone = calls.iter().take_while(|c| c.starts_with("DELETE")).count();
    assert_eq!(gone, all.len() - 1);
    assert_eq!(calls[gone..], first);
    assert!(r.is_registered());

    // And off again before that has begun: off is the last word.
    r.shutdown();
    let one = r.poll(secs(4)).unwrap();
    r.restart();
    r.shutdown();
    r.answer(secs(4), Answer::Status(204));
    assert!(one.method == "DELETE");
    let calls = drive(&mut r, secs(4), ok);
    assert!(calls.iter().all(|c| c.starts_with("DELETE")));
    assert!(r.is_stopped());
}
