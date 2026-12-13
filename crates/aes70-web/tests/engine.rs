// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The JavaScript-facing API, natively: `Engine` against a real device in
//! memory, every answer read as JSON.

mod support;

use aes70_device::SessionId;
use aes70_web::json::{self, Json};
use aes70_web::Engine;
use support::{amp, Channel};

/// A host for an `Engine`, as a page's script would be.
struct Page {
    e: Engine,
    dev: aes70_device::Device,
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
            e: Engine::new(options, 0.0).expect("options"),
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
                self.e.opened(id, self.now);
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
                self.e.receive(id, &down, self.now);
            }
            if up.is_empty() && down.is_empty() {
                return;
            }
        }
        panic!("the page did not settle");
    }

    fn advance(&mut self, ms: f64) {
        self.now += ms;
        self.e.handle_timeout(self.now);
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
    let class = json::parse(&p.e.class(gain).unwrap()).unwrap();
    let Some(Json::Array(methods)) = class.get("methods") else {
        panic!("methods")
    };
    let set_gain = methods
        .iter()
        .find(|m| text(m.get("name")) == "SetGain")
        .expect("SetGain");
    assert_eq!(text(set_gain.get("id")), "4.2");
    assert!(p.e.tree_generation() > 0.0);
    assert_eq!(p.e.object(999_999), "null");
}

#[test]
fn watch_value_set_and_changes() {
    let mut p = Page::live("");
    let gain = p.ch[0].gain;
    p.e.watch(gain.ono(), p.now);
    p.drive();
    let v = json::parse(&p.e.value(gain.ono(), "Gain").unwrap()).unwrap();
    assert_eq!(text(v.get("state")), "current");
    assert_eq!(num(v.get("value")), 0.0);
    assert_eq!(num(v.get("min")), -80.0);
    assert_eq!(num(v.get("max")), 12.0);
    // By ID too.
    assert_eq!(
        p.e.value(gain.ono(), "4.1").unwrap(),
        p.e.value(gain.ono(), "Gain").unwrap()
    );
    p.e.set(gain.ono(), "Gain", "-6.5", p.now).unwrap();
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
    let e = p.e.set(gain.ono(), "Gain", "\"loud\"", p.now).unwrap_err();
    assert!(e.contains("expected a number"), "{e}");
    let e = p.e.set(gain.ono(), "NoSuch", "1", p.now).unwrap_err();
    assert!(e.contains("no property"), "{e}");
    assert!(p
        .e
        .value(p.ch[1].gain.ono(), "Gain")
        .unwrap_err()
        .contains("not watched"));
}

#[test]
fn read_call_and_raw_call_answers() {
    let mut p = Page::live("");
    let gain = p.ch[1].gain.ono();
    let r = p.e.read(gain, "Gain", p.now).unwrap();
    let c = p.e.call(gain, "SetGain", "[3]", p.now).unwrap();
    // GetGain (4.1) by its ID, parameters given as bytes: none.
    let raw = p.e.call_raw(gain, 4, 1, 0, &[], p.now).unwrap();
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
    p.e.subscribe(level.ono(), "PropertyChanged", p.now)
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
    p.e.unsubscribe(level.ono(), "1.1", p.now).unwrap();
    p.drive();
    p.dev.with(level, |l, cx| l.set_reading(cx, -1.0));
    p.drive();
    assert_eq!(p.changes_of("notification").len(), 1);
    assert!(p.e.subscribe(level.ono(), "NoSuchEvent", p.now).is_err());
}

#[test]
fn a_loss_shows_as_waiting_with_a_reason_then_live() {
    let mut p = Page::live("");
    let (_, sid) = p.link.unwrap();
    p.dev.disconnect(sid);
    let (id, _) = p.link.take().unwrap();
    p.e.closed(id, p.now);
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
    p.e.set_keep_alive(5000, p.now);
    p.drive();
    for _ in 0..100 {
        p.advance(10.0);
    }
    assert_eq!(p.state(), "live");
    assert_eq!(
        num(json::parse(&p.e.state()).unwrap().get("keepAliveMs")),
        5000.0
    );
    // A timer 20 s late: a lapse.
    p.now += 20_000.0;
    p.e.handle_timeout(p.now);
    p.drive();
    let lapse = p.changes_of("lapse");
    assert_eq!(lapse.len(), 1);
    assert!(num(lapse[0].get("lateMs")) >= 5000.0);
}

#[test]
fn options_are_checked() {
    assert!(Engine::new("{\"keepAliveMs\": -1}", 0.0).is_err());
    assert!(Engine::new("{\"nope\": 1}", 0.0).is_err());
    assert!(Engine::new("[1]", 0.0).is_err());
    assert!(Engine::new("{\"reconnect\": 1}", 0.0).is_err());
    let e = Engine::new("{\"maxTotalBytes\": 1000000, \"readLabels\": false}", 0.0).unwrap();
    assert!(e.transport().is_some());
}

#[test]
fn close_as_json() {
    let mut p = Page::live("");
    p.e.close(p.now);
    p.drive();
    assert_eq!(p.state(), "closed");
    assert!(p.link.is_none());
    assert_eq!(text(p.changes.last().unwrap().get("type")), "ended");
    assert_eq!(p.e.next_deadline(), None);
}
