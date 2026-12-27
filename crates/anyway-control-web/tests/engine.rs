// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The JavaScript-facing API, natively: `Engine` against a real device in
//! memory, every answer read as JSON.

mod support;

use anyway_control_device::SessionId;
use anyway_control_web::json::{self, Json};
use anyway_control_web::Engine;
use support::{amp, Channel};

/// A host for an `Engine`, as a page's script would be.
struct Page {
    e: Engine,
    dev: anyway_control_device::Device,
    ch: Vec<Channel>,
    link: Option<(u32, SessionId)>,
    now: f64,
    /// Every change taken, parsed.
    changes: Vec<Json>,
}

impl Page {
    fn new(options: &str) -> Page {
        let (dev, ch) = amp("Engine");
        let mut p = Page {
            e: Engine::new(options, 0, 0.0).expect("options"),
            dev,
            ch,
            link: None,
            now: 0.0,
            changes: Vec::new(),
        };
        p.drive();
        p
    }

    /// The page's loop: sockets as wanted, bytes both ways, changes taken.
    fn drive(&mut self) {
        for _ in 0..10_000 {
            let want = self.e.transport();
            if let Some((id, sid)) = self.link {
                if Some(id) != want {
                    self.dev.disconnect(sid);
                    self.link = None;
                }
            }
            if let (Some(id), None) = (want, self.link) {
                let sid = self.dev.connect(self.now as u64).unwrap().session;
                self.link = Some((id, sid));
                self.e.opened(f64::from(id), self.now).unwrap();
            }
            let text = self.e.take_changes();
            let Json::Array(items) = json::parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"))
            else {
                panic!("not an array: {text}")
            };
            for c in &items {
                assert!(
                    matches!(c.get("type"), Some(Json::String(_))),
                    "a change without a type: {text}"
                );
            }
            self.changes.extend(items);
            let Some((id, sid)) = self.link else { return };
            let up = self.e.transmit();
            if !up.is_empty() {
                self.dev.receive(sid, &up, self.now as u64);
            }
            let mut down = Vec::new();
            self.dev.transmit(sid, &mut down);
            if !down.is_empty() {
                self.e.receive(f64::from(id), &down, self.now).unwrap();
            }
            if up.is_empty() && down.is_empty() {
                return;
            }
        }
        panic!("the page did not settle");
    }

    fn advance(&mut self, ms: f64) {
        self.now += ms;
        self.e.handle_timeout(self.now).unwrap();
        self.dev.handle_timeout(self.now as u64);
        self.drive();
    }

    fn state(&self) -> String {
        let s = json::parse(&self.e.state()).unwrap();
        match s.get("state") {
            Some(Json::String(s)) => s.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn live(options: &str) -> Page {
        let mut p = Page::new(options);
        for _ in 0..500 {
            if p.state() == "live" {
                return p;
            }
            p.advance(10.0);
        }
        panic!("not live: {}", p.e.state());
    }

    fn changes_of(&self, kind: &str) -> Vec<&Json> {
        self.changes
            .iter()
            .filter(|c| c.get("type") == Some(&Json::String(kind.into())))
            .collect()
    }

    fn answer(&self, request: u32) -> &Json {
        self.changes_of("answer")
            .into_iter()
            .find(|c| c.get("request") == Some(&Json::Number(request.to_string())))
            .unwrap_or_else(|| panic!("no answer to {request}: {:?}", self.changes))
    }
}

fn num(j: Option<&Json>) -> f64 {
    j.and_then(Json::as_f64)
        .unwrap_or_else(|| panic!("a number: {j:?}"))
}

fn text(j: Option<&Json>) -> &str {
    match j {
        Some(Json::String(s)) => s,
        other => panic!("a string: {other:?}"),
    }
}

#[test]
fn state_identity_and_the_tree_as_json() {
    let p = Page::live(r#"{"seed": 3, "keepAliveMs": 1000}"#);
    let state = json::parse(&p.e.state()).unwrap();
    assert_eq!(text(state.get("state")), "live");
    assert_eq!(state.get("reason"), Some(&Json::Null));
    assert_eq!(num(state.get("keepAliveMs")), 1000.0);
    let id = json::parse(&p.e.identity()).unwrap();
    assert_eq!(text(id.get("name")), "Engine");
    assert_eq!(text(id.get("model")), "Bench Amp");
    let gain = p.e.find("Ch 1/Gain").unwrap();
    assert_eq!(gain, p.ch[0].gain.ono());
    assert!(p.e.find("Ch 9/Gain").is_err());
    let Json::Array(objects) = json::parse(&p.e.objects()).unwrap() else {
        panic!("an array")
    };
    let g = objects
        .iter()
        .find(|o| num(o.get("ono")) == f64::from(gain))
        .expect("the gain listed");
    assert_eq!(text(g.get("path")), "Ch 1/Gain");
    assert_eq!(text(g.get("class")), "OcaGain");
    assert_eq!(text(g.get("role")), "Gain");
    let class = json::parse(&p.e.class(gain.into()).unwrap()).unwrap();
    let Some(Json::Array(methods)) = class.get("methods") else {
        panic!("methods")
    };
    let set_gain = methods
        .iter()
        .find(|m| text(m.get("name")) == "SetGain")
        .expect("SetGain");
    assert_eq!(text(set_gain.get("id")), "4.2");
    assert!(p.e.tree_generation() > 0.0);
    assert_eq!(p.e.object(999_999.0).unwrap(), "null");
}

#[test]
fn watch_value_set_and_changes() {
    let mut p = Page::live("");
    let gain = p.ch[0].gain;
    p.e.watch(gain.ono().into(), p.now).unwrap();
    p.drive();
    let v = json::parse(&p.e.value(gain.ono().into(), "Gain").unwrap()).unwrap();
    assert_eq!(text(v.get("state")), "current");
    assert_eq!(num(v.get("value")), 0.0);
    assert_eq!(num(v.get("min")), -80.0);
    assert_eq!(num(v.get("max")), 12.0);
    // By ID too.
    assert_eq!(
        p.e.value(gain.ono().into(), "4.1").unwrap(),
        p.e.value(gain.ono().into(), "Gain").unwrap()
    );
    p.e.set(gain.ono().into(), "Gain", "-6.5", p.now).unwrap();
    p.drive();
    assert_eq!(p.dev.with(gain, |g, _| g.get()), -6.5);
    // The device changes it: a property change carrying the value.
    let from = p.changes.len();
    p.dev.with(gain, |g, cx| g.set(cx, -20.0)).unwrap();
    p.drive();
    let change = p.changes[from..]
        .iter()
        .find(|c| text(c.get("type")) == "property")
        .expect("a property change");
    assert_eq!(text(change.get("property")), "Gain");
    assert_eq!(text(change.get("state")), "current");
    assert_eq!(num(change.get("value")), -20.0);
    // Errors are messages.
    let e =
        p.e.set(gain.ono().into(), "Gain", "\"loud\"", p.now)
            .unwrap_err();
    assert!(e.contains("expected a number"), "{e}");
    let e =
        p.e.set(gain.ono().into(), "NoSuch", "1", p.now)
            .unwrap_err();
    assert!(e.contains("no property"), "{e}");
    assert!(p
        .e
        .value(p.ch[1].gain.ono().into(), "Gain")
        .unwrap_err()
        .contains("not watched"));
}

#[test]
fn read_call_and_raw_call_answers() {
    let mut p = Page::live("");
    let gain = f64::from(p.ch[1].gain.ono());
    let r = p.e.read(gain, "Gain", p.now).unwrap();
    let c = p.e.call(gain, "SetGain", "[3]", p.now).unwrap();
    // GetGain (4.1) by its ID, parameters given as bytes: none.
    let raw = p.e.call_raw(gain, 4.0, 1.0, 0.0, &[], p.now).unwrap();
    p.drive();
    let a = p.answer(r);
    assert_eq!(a.get("ok"), Some(&Json::Bool(true)));
    assert_eq!(num(a.get("value")), 0.0);
    assert_eq!(num(a.get("min")), -80.0);
    let a = p.answer(c);
    assert_eq!(a.get("outputs"), Some(&Json::Array(vec![])));
    let a = p.answer(raw);
    assert_eq!(num(a.get("paramCount")), 3.0, "gain, min, max");
    let Some(Json::Array(bytes)) = a.get("bytes") else {
        panic!("bytes")
    };
    assert_eq!(bytes.len(), 12);
    // GetGain after SetGain(3): 3 dB, as a float32's bytes.
    let first: Vec<u8> = bytes[..4].iter().map(|b| num(Some(b)) as u8).collect();
    assert_eq!(f32::from_be_bytes(first.try_into().unwrap()), 3.0);
    // A device refusal is an answer with ok false.
    let bad = p.e.call(gain, "SetGain", "[99]", p.now).unwrap();
    p.drive();
    let a = p.answer(bad);
    assert_eq!(a.get("ok"), Some(&Json::Bool(false)));
    assert!(text(a.get("error")).contains("answered"), "{a:?}");
    // Wrong arguments never reach the wire.
    assert!(p
        .e
        .call(gain, "SetGain", "[]", p.now)
        .unwrap_err()
        .contains("takes 1"));
    assert!(p
        .e
        .call(gain, "SetGain", "{}", p.now)
        .unwrap_err()
        .contains("array"));
    assert!(p
        .e
        .call(gain, "Nope", "[]", p.now)
        .unwrap_err()
        .contains("no method"));
}

#[test]
fn subscribe_and_notifications() {
    let mut p = Page::live("");
    let level = p.ch[0].level;
    p.e.subscribe(level.ono().into(), "PropertyChanged", p.now)
        .unwrap();
    p.drive();
    let s = p.changes_of("subscribed");
    assert_eq!(s.len(), 1);
    assert_eq!(text(s[0].get("event")), "1.1");
    assert_eq!(s[0].get("ok"), Some(&Json::Bool(true)));
    p.dev.with(level, |l, cx| l.set_reading(cx, -6.5));
    p.drive();
    let n = p.changes_of("notification");
    assert_eq!(n.len(), 1, "{:?}", p.changes);
    assert_eq!(text(n[0].get("name")), "PropertyChanged");
    assert_eq!(text(n[0].get("property")), "Reading");
    assert_eq!(num(n[0].get("value")), -6.5);
    p.e.unsubscribe(level.ono().into(), "1.1", p.now).unwrap();
    p.drive();
    p.dev.with(level, |l, cx| l.set_reading(cx, -1.0));
    p.drive();
    assert_eq!(p.changes_of("notification").len(), 1);
    assert!(p
        .e
        .subscribe(level.ono().into(), "NoSuchEvent", p.now)
        .is_err());
}

#[test]
fn a_loss_shows_as_waiting_with_a_reason_then_live() {
    let mut p = Page::live("");
    let (_, sid) = p.link.unwrap();
    p.dev.disconnect(sid);
    let (id, _) = p.link.take().unwrap();
    p.e.closed(id.into(), p.now).unwrap();
    p.drive();
    let state = json::parse(&p.e.state()).unwrap();
    assert_eq!(text(state.get("state")), "waiting");
    assert_eq!(text(state.get("reason")), "the transport closed");
    assert!(num(state.get("retryAt")) > p.now);
    let waiting = p
        .changes_of("state")
        .into_iter()
        .find(|c| text(c.get("state")) == "waiting")
        .expect("a state change");
    assert_eq!(text(waiting.get("reason")), "the transport closed");
    for _ in 0..200 {
        p.advance(10.0);
    }
    assert_eq!(p.state(), "live");
}

#[test]
fn set_keep_alive_and_lapses_as_json() {
    let mut p = Page::live("");
    p.e.set_keep_alive(5000.0, p.now).unwrap();
    p.drive();
    // The change waits for KEEP_ALIVE_CHANGE_MIN_MS after the open.
    for _ in 0..1100 {
        p.advance(10.0);
    }
    assert_eq!(p.state(), "live");
    assert_eq!(
        num(json::parse(&p.e.state()).unwrap().get("keepAliveMs")),
        5000.0
    );
    // A timer 20 s late: a lapse.
    p.now += 20_000.0;
    p.e.handle_timeout(p.now).unwrap();
    p.drive();
    let lapse = p.changes_of("lapse");
    assert_eq!(lapse.len(), 1);
    assert!(num(lapse[0].get("lateMs")) >= 5000.0);
}

#[test]
fn options_are_checked() {
    assert!(Engine::new("{\"keepAliveMs\": -1}", 0, 0.0).is_err());
    assert!(Engine::new("{\"nope\": 1}", 0, 0.0).is_err());
    assert!(Engine::new("[1]", 0, 0.0).is_err());
    assert!(Engine::new("{\"reconnect\": 1}", 0, 0.0).is_err());
    let e = Engine::new(
        "{\"maxTotalBytes\": 1000000, \"readLabels\": false}",
        0,
        0.0,
    )
    .unwrap();
    assert!(e.transport().is_some());
    let o = anyway_control_web::engine::options_from_json(
        r#"{"maxChanges": 16, "maxEvents": 9, "recheckMs": 0, "quietRecheckMs": 7000}"#,
        0,
    )
    .unwrap();
    assert_eq!((o.mirror.max_changes, o.max_events), (16, 9));
    assert_eq!(o.mirror.recheck_ms, 0);
    assert_eq!(o.mirror.quiet_recheck_ms, 7000);
    // A size must fit the target's usize: 2^32 does not on wasm32 (the Node
    // test checks it there); 2^53 is past every JavaScript whole number.
    let e = anyway_control_web::engine::options_from_json(r#"{"maxEvents": 9007199254740992}"#, 0)
        .unwrap_err();
    assert!(e.contains("maxEvents"), "{e}");
}

#[test]
fn close_as_json() {
    let mut p = Page::live("");
    p.e.close(p.now).unwrap();
    p.drive();
    assert_eq!(p.state(), "closed");
    assert!(p.link.is_none());
    assert_eq!(text(p.changes.last().unwrap().get("type")), "ended");
    assert_eq!(p.e.next_deadline(), None);
}

/// Every numeric argument is checked: JavaScript's own conversion would
/// wrap these into another number without a word.
#[test]
fn numbers_out_of_range_are_errors() {
    use anyway_control_web::engine::{time, whole};
    assert_eq!(whole("n", 7.0, 10), Ok(7));
    assert_eq!(whole("n", 0.0, 10), Ok(0));
    assert_eq!(whole("n", -0.0, 10), Ok(0));
    assert_eq!(whole("n", 10.0, 10), Ok(10));
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 1.9, 11.0] {
        assert!(whole("n", bad, 10).is_err(), "{bad}");
    }
    let e = whole("object number", 4_294_967_296.0 + 4097.0, u32::MAX.into()).unwrap_err();
    assert!(
        e.contains("object number") && e.contains("more than"),
        "{e}"
    );
    assert!(whole("n", -1.0, 10).unwrap_err().contains("negative"));
    assert!(whole("n", 1.9, 10)
        .unwrap_err()
        .contains("not a whole number"));
    assert!(whole("n", f64::NAN, 10).unwrap_err().contains("NaN"));
    assert!(whole("n", 2f64.powi(60), u64::MAX).is_err(), "past 2^53");
    // Time keeps performance.now()'s fraction out, but not the rest.
    assert_eq!(time(1234.75), Ok(1234));
    for bad in [f64::NAN, f64::INFINITY, -1.0, 2f64.powi(54)] {
        assert!(time(bad).is_err(), "{bad}");
    }

    let mut p = Page::live("");
    let gain = f64::from(p.ch[0].gain.ono());
    let id = f64::from(p.link.unwrap().0);
    let bad = [-1.0, 1.9, f64::NAN, f64::INFINITY, 4_294_967_296.0 + 1000.0];
    for n in bad {
        assert!(p.e.set_keep_alive(n, p.now).is_err(), "setKeepAlive {n}");
        assert!(p.e.opened(n, p.now).is_err(), "opened {n}");
        assert!(p.e.receive(n, &[], p.now).is_err(), "receive {n}");
        assert!(p.e.closed(n, p.now).is_err(), "closed {n}");
        assert!(p.e.object(n).is_err(), "object {n}");
        assert!(p.e.class(n).is_err(), "class {n}");
        assert!(p.e.watch(n, p.now).is_err(), "watch {n}");
        assert!(p.e.unwatch(n, p.now).is_err(), "unwatch {n}");
        assert!(p.e.value(n, "Gain").is_err(), "value {n}");
        assert!(p.e.set(n, "Gain", "1", p.now).is_err(), "set {n}");
        assert!(p.e.read(n, "Gain", p.now).is_err(), "read {n}");
        assert!(p.e.call(n, "GetGain", "[]", p.now).is_err(), "call {n}");
        assert!(p.e.call_raw(n, 4.0, 1.0, 0.0, &[], p.now).is_err());
        assert!(p.e.call_raw(gain, n, 1.0, 0.0, &[], p.now).is_err());
        assert!(p.e.call_raw(gain, 4.0, n, 0.0, &[], p.now).is_err());
        assert!(p.e.call_raw(gain, 4.0, 1.0, n, &[], p.now).is_err());
        assert!(p.e.subscribe(n, "1.1", p.now).is_err(), "subscribe {n}");
        assert!(p.e.unsubscribe(n, "1.1", p.now).is_err(), "unsubscribe {n}");
    }
    // Levels and indexes past u16, counts past u8.
    assert!(p.e.call_raw(gain, 65_540.0, 1.0, 0.0, &[], p.now).is_err());
    assert!(p.e.call_raw(gain, 4.0, 65_536.0, 0.0, &[], p.now).is_err());
    assert!(p.e.call_raw(gain, 4.0, 1.0, 256.0, &[], p.now).is_err());
    // `now` everywhere.
    for n in [-1.0, f64::NAN, f64::INFINITY] {
        assert!(p.e.handle_timeout(n).is_err());
        assert!(p.e.retry_now(n).is_err());
        assert!(p.e.watch_all(n).is_err());
        assert!(p.e.receive(id, &[], n).is_err());
        assert!(p.e.read(gain, "Gain", n).is_err());
        assert!(p.e.close(n).is_err());
    }
    assert!(Engine::new("", 0, f64::NAN).is_err());
    assert!(Engine::new("{\"seed\": 1.5}", 0, 0.0).is_err());
    assert!(Engine::new("{\"keepAliveMs\": 4294967296}", 0, 0.0).is_err());
    // Nothing was done by any of them.
    assert_eq!(p.state(), "live");
    let state = json::parse(&p.e.state()).unwrap();
    assert_eq!(num(state.get("keepAliveMs")), 1000.0);
}

#[test]
fn dropped_counts_are_in_the_state_and_one_change() {
    let mut p = Page::live(r#"{"maxEvents": 4}"#);
    let level = p.ch[0].level;
    p.e.subscribe(level.ono().into(), "PropertyChanged", p.now)
        .unwrap();
    p.drive();
    // Many notifications before the page takes its changes.
    let (id, sid) = p.link.unwrap();
    for i in 0..20 {
        p.dev.with(level, |l, cx| l.set_reading(cx, i as f32));
        let mut down = Vec::new();
        p.dev.transmit(sid, &mut down);
        p.e.receive(f64::from(id), &down, p.now).unwrap();
    }
    let state = json::parse(&p.e.state()).unwrap();
    let dropped = num(state.get("droppedNotifications"));
    assert!(dropped >= 15.0, "{state:?}");
    assert_eq!(num(state.get("droppedEvents")), 0.0);
    p.drive();
    let d = p.changes_of("dropped");
    assert_eq!(d.len(), 1, "coalesced: {:?}", p.changes);
    assert_eq!(num(d[0].get("notifications")), dropped);
}

/// Refuses every write to a gain: `Locked` for the first channel's,
/// `PermissionDenied` for the others.
struct GainsRefused {
    locked: u32,
}

impl anyway_control_device::Authorizer for GainsRefused {
    fn decide(
        &self,
        req: &anyway_control_device::AuthzRequest<'_>,
    ) -> anyway_control_device::Decision {
        use anyway_control_device::{Decision, Need, Refusal};
        if req.class.name != "OcaGain" || req.need == Need::Read {
            Decision::Allow
        } else if req.ono == self.locked {
            Decision::Deny(Refusal::Locked)
        } else {
            Decision::Deny(Refusal::PermissionDenied)
        }
    }
}

/// A device's authorizer refuses a call: the page's answer says so, typed
/// (`refused`), with the session's role once the host has told the engine
/// it; a write through the mirror that is refused says the same; other
/// failures carry no `refused`.
#[test]
fn a_refusal_reaches_the_page_typed() {
    let mut p = Page::live("");
    let (g0, g1) = (p.ch[0].gain.ono(), p.ch[1].gain.ono());
    p.dev.set_authorizer(GainsRefused { locked: g0 });
    let denied = p.e.call(g1.into(), "SetGain", "[3]", p.now).unwrap();
    p.drive();
    let a = p.answer(denied);
    assert_eq!(a.get("ok"), Some(&Json::Bool(false)));
    assert_eq!(text(a.get("refused")), "permissionDenied");
    assert_eq!(a.get("role"), Some(&Json::Null));
    assert_eq!(p.dev.with(p.ch[1].gain, |g, _| g.get()), 0.0);
    p.e.set_role("viewer").unwrap();
    let locked = p.e.call(g0.into(), "SetGain", "[3]", p.now).unwrap();
    let read = p.e.read(g0.into(), "Gain", p.now).unwrap();
    p.drive();
    let a = p.answer(locked);
    assert_eq!(text(a.get("refused")), "locked");
    assert_eq!(text(a.get("role")), "viewer");
    assert_eq!(p.answer(read).get("ok"), Some(&Json::Bool(true)));
    // Through the mirror.
    p.e.watch(g1.into(), p.now).unwrap();
    p.drive();
    p.e.set(g1.into(), "Gain", "-6", p.now).unwrap();
    p.drive();
    let failed = p.changes_of("writeFailed");
    let w = failed.last().expect("a write failed");
    assert_eq!(text(w.get("refused")), "permissionDenied");
    assert_eq!(text(w.get("role")), "viewer");
    // Not a refusal: no `refused`.
    p.dev.set_authorizer(anyway_control_device::RoleAuthorizer);
    let bad = p.e.call(g1.into(), "SetGain", "[99]", p.now).unwrap();
    p.drive();
    assert_eq!(p.answer(bad).get("refused"), None);
    assert!(p.e.set_role("root").is_err());
    p.e.set_role("").unwrap();
}

/// Another controller's LockNoReadWrite on a watched object: a `locked`
/// change, the value `stale`, and at its end `locked` false and the value
/// read again.
#[test]
fn another_controllers_lock_is_a_change_and_the_value_stale() {
    use anyway_control_client::generated::calls::oca_root as root;
    use anyway_control_client::{Connection, Limits};
    let mut p = Page::live("");
    let gain = p.ch[0].gain;
    let ono = gain.ono();
    p.e.watch(ono.into(), p.now).unwrap();
    p.drive();
    let session = p.dev.connect(0).unwrap().session;
    let mut other = Connection::new(Limits::default(), 0);
    let mut turn = |p: &mut Page, call| {
        other.send(call, 0).unwrap();
        p.dev.receive(session, &other.transmit(), 0);
        p.drive();
    };
    turn(&mut p, root::set_lock_no_read_write(ono));
    p.dev.with(gain, |g, cx| g.set(cx, -20.0)).unwrap();
    p.drive();
    let locked = p.changes_of("locked");
    assert_eq!(locked.len(), 1, "{:?}", p.changes);
    assert_eq!(num(locked[0].get("ono")), f64::from(ono));
    assert_eq!(locked[0].get("locked"), Some(&Json::Bool(true)));
    let v = json::parse(&p.e.value(ono.into(), "Gain").unwrap()).unwrap();
    assert_eq!(text(v.get("state")), "stale");
    assert_eq!(num(v.get("value")), 0.0);
    turn(&mut p, root::unlock(ono));
    let locked = p.changes_of("locked");
    assert_eq!(locked.len(), 2, "{:?}", p.changes);
    assert_eq!(locked[1].get("locked"), Some(&Json::Bool(false)));
    let v = json::parse(&p.e.value(ono.into(), "Gain").unwrap()).unwrap();
    assert_eq!(text(v.get("state")), "current");
    assert_eq!(num(v.get("value")), -20.0);
}
