// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Hostile devices under a Take: any answers, late, twice or never, while
//! the Receivers and Senders change in the list. Nothing is sent to a
//! device that has not just said who it is, nor for a Receiver or Sender
//! that is another by then; "active" is said only when the device's own
//! last `/active` shows what was asked; nothing goes out once a person has
//! stopped it; and it always ends.

#![no_main]

mod script;

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    control_of, Call, CallId, Config, Control, IdentifiedBy, Item, Now, Outcome, Reply, Shown,
    Side, Target, When,
};
use anyway_control_nmos::controller::mirror::Failure;
use anyway_control_nmos::controller::take::{Entry, Take};
use anyway_control_nmos::{TaiTime, Uuid};
use libfuzzer_sys::fuzz_target;
use script::Script;
use serde_json::{json, Value};

const DEVICES: usize = 2;
const EACH: usize = 3;
const SDP: &str = "v=0\r\no=- 1 1 IN IP4 192.0.2.9\r\ns=Mic\r\nt=0 0\r\n\
m=audio 5004 RTP/AVP 97\r\nc=IN IP4 239.69.1.2/32\r\n\
a=source-filter: incl IN IP4 239.69.1.2 192.0.2.9\r\na=rtpmap:97 L24/48000/2\r\n";

fn id(n: usize) -> Uuid {
    format!("5a5a5a5a-0000-4000-8000-{n:012x}").parse().unwrap()
}

fn all(_: IpAddr) -> bool {
    true
}

fn control(device: usize) -> Control {
    let root = format!("http://192.0.2.{}", 10 + device);
    let text = json!({"controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
        "href": format!("{root}/x-nmos/connection/v1.1/")}]});
    let from: IpAddr = [192, 0, 2, 5].into();
    let node = json!({"href": format!("{root}/")}).to_string();
    control_of(&text.to_string(), from, &all).unwrap().of_node(
        id(100 + device),
        Some(&node),
        from,
        &all,
    )
}

fn sender() -> Shown {
    let text =
        json!({"id": id(50), "device_id": id(51), "manifest_href": "http://192.0.2.9/a.sdp"});
    let from: IpAddr = [192, 0, 2, 5].into();
    Shown::read(id(50), &text.to_string(), "Mic", Some("Stage"), from, &all).unwrap()
}

fn target(n: usize) -> Target {
    Target {
        side: Side::Receiver,
        id: id(n),
        label: format!("In {n}"),
        device: id(200 + n / EACH),
        device_label: "Amp".into(),
        control: control(n / EACH),
        doubt: None,
    }
}

fn entries() -> &'static [Entry] {
    static E: OnceLock<Vec<Entry>> = OnceLock::new();
    E.get_or_init(|| {
        let all = 0..DEVICES * EACH;
        all.map(|n| Entry {
            control: control(n / EACH),
            side: Side::Receiver,
            item: Item::connect(id(n), sender(), SDP).on(target(n)),
        })
        .collect()
    })
}

fn active(sender: Option<Uuid>, on: bool, group: Option<&str>, port: Value) -> Value {
    json!({"sender_id": sender, "master_enable": on,
        "transport_file": {"data": group.map(|_| SDP), "type": group.map(|_| "application/sdp")},
        "transport_params": [{"multicast_ip": group, "source_ip": group.map(|_| "192.0.2.9"),
            "interface_ip": "192.0.2.10", "destination_port": port, "rtp_enabled": on}],
        "activation": {"mode": null, "requested_time": null, "activation_time": null}})
}

/// What an honest device says, and what one says that is not.
fn templates() -> &'static [String] {
    static T: OnceLock<Vec<String>> = OnceLock::new();
    T.get_or_init(|| {
        let group = Some("239.69.1.2");
        let mut wrong_file = active(Some(id(50)), true, group, json!(5004));
        wrong_file["transport_params"][0]["source_ip"] = json!("192.0.2.66");
        // Nearly active: its leg is off, it has no file, or a further leg
        // plays something else.
        let good = active(Some(id(50)), true, group, json!(5004));
        let (mut leg_off, mut no_file, mut further) = (good.clone(), good.clone(), good);
        leg_off["transport_params"][0]["rtp_enabled"] = json!(false);
        no_file["transport_file"]["data"] = Value::Null;
        let mut leg = further["transport_params"][0].clone();
        leg["multicast_ip"] = json!("239.9.9.9");
        further["transport_params"].as_array_mut().unwrap().push(leg);
        let waits = |t: &str| {
            let mut a = active(Some(id(50)), true, group, json!(5004));
            a["activation"] = json!({"mode": "activate_scheduled_absolute", "requested_time": t, "activation_time": null});
            a.to_string()
        };
        vec![
            active(Some(id(50)), true, group, json!(5004)).to_string(),
            active(None, false, None, json!(5004)).to_string(),
            active(Some(id(50)), false, group, json!(5004)).to_string(),
            active(Some(id(51)), true, group, json!(5004)).to_string(),
            active(Some(id(50)), true, Some("239.69.9.9"), json!(5004)).to_string(),
            active(Some(id(50)), true, group, json!(5006)).to_string(),
            active(Some(id(50)), true, group, json!("auto")).to_string(),
            wrong_file.to_string(),
            waits("1800000010:0"),
            waits("1800000011:0"),
            json!({"id": id(100)}).to_string(),
            json!({"id": id(101)}).to_string(),
            json!({"id": id(7)}).to_string(),
            json!([format!("{}/", id(0)), id(1), id(4)]).to_string(),
            json!([{"id": id(0), "code": 200}, {"id": id(1), "code": 500, "error": "no"}]).to_string(),
            SDP.into(),
            SDP.replace("239.69.1.2", "239.69.7.7"),
            r#"{"code": 423, "error": "locked", "debug": null}"#.into(),
            leg_off.to_string(),
            no_file.to_string(),
            further.to_string(),
        ]
    })
}

/// What is so now: a bit for each Receiver, and one for the Sender, that is
/// set when it is another.
struct IsNow(u8);

impl Now for IsNow {
    fn sender(&self, _: Uuid) -> Option<Shown> {
        let mut s = sender();
        if self.0 & 128 != 0 {
            s.device_label = "Another".into();
        }
        Some(s)
    }

    fn target(&self, _: Side, wanted: Uuid) -> Option<Target> {
        let n = (0..DEVICES * EACH).find(|n| id(*n) == wanted)?;
        let mut t = target(n);
        if self.0 & (1 << n) != 0 {
            t.label = "Main PA".into();
        }
        Some(t)
    }
}

/// Whether a device's words show the connection, by a reading of our own.
fn shows(active: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(active) else {
        return false;
    };
    let Some([leg, further @ ..]) = v["transport_params"].as_array().map(Vec::as_slice) else {
        return false;
    };
    let is = |v: &Value, want: &str| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(want));
    is(&v["sender_id"], &id(50).to_string())
        && v["master_enable"] == json!(true)
        && is(&leg["multicast_ip"], "239.69.1.2")
        && is(&leg["source_ip"], "192.0.2.9")
        && leg["destination_port"].as_f64() == Some(5004.0)
        && leg["rtp_enabled"] != json!(false)
        && further.iter().all(|l| l["rtp_enabled"] != json!(true))
        && !v["transport_file"]["data"].is_null()
}

struct Out {
    call: Call,
    asked: Duration,
    /// Its place among all calls.
    place: usize,
}

#[derive(Default)]
struct Knows {
    /// For each device: when the word who it is was asked for that came
    /// last, and how long that took; `None` when it was not its own.
    who: BTreeMap<usize, Option<(Duration, Duration)>>,
    /// The last `/active` of each Receiver that came whole, and the place
    /// of its call.
    active: BTreeMap<usize, (usize, Vec<u8>)>,
    /// The place of the last change for each.
    changed: BTreeMap<usize, usize>,
    /// How often a change went out for each Receiver: with others in one
    /// request (`true`), and by itself.
    sent: BTreeMap<(usize, bool), usize>,
}

fn device_of(call: &Call) -> Option<usize> {
    (0..DEVICES).find(|d| call.addr == control(*d).addr)
}

fn receivers_of(call: &Call) -> Vec<usize> {
    let body = String::from_utf8_lossy(call.body.as_deref().unwrap_or_default()).into_owned();
    let bulk = call.target.contains("/bulk/");
    (0..DEVICES * EACH)
        .filter(|n| {
            let id = id(*n).to_string();
            call.target.contains(&id) || (bulk && body.contains(&id))
        })
        .collect()
}

impl Knows {
    fn was_sent(&self, n: usize) -> bool {
        [true, false]
            .iter()
            .any(|b| self.sent.contains_key(&(n, *b)))
    }

    fn answered(&mut self, now: Duration, out: &Out, reply: &Reply) {
        let Some(device) = device_of(&out.call) else {
            return;
        };
        let Reply::Answer { status: 200, body } = reply else {
            return;
        };
        let target = &out.call.target;
        let took = now - out.asked;
        if target.ends_with("/self") {
            #[derive(serde::Deserialize)]
            struct Own {
                id: Uuid,
            }
            if let Ok(own) = serde_json::from_slice::<Own>(body) {
                let is = (own.id == id(100 + device)).then_some((out.asked, took));
                self.who.insert(device, is);
            }
        } else if target.ends_with("/single/receivers/") {
            if serde_json::from_slice::<Vec<Value>>(body).is_ok() {
                self.who.insert(device, Some((out.asked, took)));
            }
        } else if target.ends_with("/active") {
            for n in receivers_of(&out.call) {
                self.active.insert(n, (out.place, body.clone()));
            }
        }
    }
}

/// A Take of honest devices, by the same templates: all is done. Or no
/// check of what "active" means would ever be made below.
fn honest_devices_are_done() {
    let made = Take::new(
        entries().to_vec(),
        When::Now,
        None,
        &Config::default(),
        &IsNow(0),
    );
    let mut take = made.unwrap();
    let mut on = [false; DEVICES * EACH];
    let now = Duration::from_secs(1);
    while let Some(call) = take.poll_compared(now, &IsNow(0)) {
        let of = receivers_of(&call);
        if call.method != "GET" {
            of.iter().for_each(|n| on[*n] = true);
        }
        let plays = of.first().is_some_and(|n| on[*n]);
        let body = fits(&call, u8::from(!plays));
        take.answer(now, call.id, Reply::Answer { status: 200, body });
    }
    assert!(take.report().all_done(), "{}", take.report());
}

fuzz_target!(|data: &[u8]| {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(honest_devices_are_done);
    let mut script = Script::new(data);
    let how = script.byte();
    let when = if how & 1 != 0 {
        When::At {
            tai: "1800000010:0".parse::<TaiTime>().unwrap(),
            due: Duration::from_secs(10),
        }
    } else {
        When::Now
    };
    let config = Config::default();
    let made = Take::new(entries().to_vec(), when, None, &config, &IsNow(0));
    let mut take = made.unwrap();
    let mut now = Duration::from_secs(1);
    let mut is = IsNow(0);
    let mut out: Vec<Out> = Vec::new();
    let mut old: Vec<CallId> = Vec::new();
    let mut knows = Knows::default();
    let texts: Vec<&str> = templates().iter().map(String::as_str).collect();
    let (mut steps, mut calls) = (0, 0);
    // A person stops it while the first requests are out.
    let stops = how & 2 != 0;
    let mut stopped = false;
    while !take.is_done() {
        steps += 1;
        assert!(steps < 20_000, "it does not end");
        let mut polls = 0;
        while let Some(call) = take.poll_compared(now, &is) {
            polls += 1;
            calls += 1;
            assert!(polls < 2_000, "calls without end");
            if call.method != "GET" {
                assert!(!stopped, "sent after it was stopped");
                let device = device_of(&call).expect("sent to a device of the take");
                let (asked, took) = knows
                    .who
                    .get(&device)
                    .copied()
                    .flatten()
                    .expect("sent to one that did not say who it is");
                let good = config.fresh_for.max(took * 2 + config.gather);
                assert!(now <= asked + good, "sent on an old word");
                assert_eq!(is.0 & 128, 0, "the sender is another");
                let of = receivers_of(&call);
                assert!(!of.is_empty());
                for n in of {
                    assert_eq!(is.0 & (1 << n), 0, "the receiver is another");
                    assert!(knows.active.contains_key(&n), "sent unread");
                    let bulk = call.target.contains("/bulk/");
                    *knows.sent.entry((n, bulk)).or_default() += 1;
                    knows.changed.insert(n, calls);
                }
                if let When::At { due, .. } = when {
                    assert!(now < due, "sent late");
                }
            }
            out.push(Out {
                call,
                asked: now,
                place: calls,
            });
        }
        if stops && !stopped && take.is_sending() {
            take.stop_unsent();
            stopped = true;
        }
        if take.is_done() {
            break;
        }
        if script.is_over() {
            // Nobody says anything any more: it ends by itself.
            let ends = out.iter().map(|o| o.asked + o.call.timeout).min();
            let next = ends.into_iter().chain(take.wake_at(now)).min();
            now = now.max(next.expect("nothing is awaited"));
            if let Some(k) = out.iter().position(|o| o.asked + o.call.timeout <= now) {
                let o = out.remove(k);
                take.answer(now, o.call.id, Reply::Failed(Failure::Timeout));
            }
            continue;
        }
        match script.below(8) {
            0 => now += Duration::from_millis([1, 100, 600, 3_000][script.below(4)]),
            1 => is.0 = script.byte(),
            2 if !old.is_empty() => {
                // An answer twice.
                let id = old[script.below(old.len())];
                let body = script.text(&texts);
                take.answer(now, id, Reply::Answer { status: 200, body });
            }
            _ if !out.is_empty() => {
                let n = script.below(out.len());
                let o = out.remove(n);
                let how = script.byte();
                let reply = match how & 31 {
                    0 => Reply::Failed(Failure::Timeout),
                    1 => Reply::Failed(Failure::NoConnection),
                    2 => Reply::Failed(Failure::Unreadable),
                    3..=7 => Reply::Answer {
                        status: [202, 400, 404, 423, 500][usize::from(how & 31) - 3],
                        body: script.text(&texts),
                    },
                    // Mostly the word that fits the question.
                    8..=23 => Reply::Answer {
                        status: 200,
                        body: fits(&o.call, how >> 5),
                    },
                    _ => Reply::Answer {
                        status: 200,
                        body: script.text(&texts),
                    },
                };
                knows.answered(now, &o, &reply);
                old.push(o.call.id);
                take.answer(now, o.call.id, reply);
            }
            _ => {}
        }
    }
    let report = take.report();
    assert_eq!(report.len(), DEVICES * EACH);
    assert!(report.waiting.is_empty());
    for line in &report.done {
        let n = (0..DEVICES * EACH).find(|n| id(*n) == line.id).unwrap();
        assert!(matches!(line.outcome, Outcome::Active { .. }));
        let (asked, active) = &knows.active[&n];
        assert!(shows(active), "said to be active");
        assert!(*asked > knows.changed[&n], "read before it was changed");
        assert!(knows.was_sent(n));
    }
    // (Both only where the device does not know the one with others.)
    assert!(knows.sent.values().all(|n| *n == 1), "sent twice");
    for op in take.operations() {
        let by = op.identified_by();
        assert!(matches!(
            by,
            None | Some(IdentifiedBy::Node | IdentifiedBy::ListAlone)
        ));
    }
    // An undo is made of what was read, and of nothing else.
    let undo = take.undo();
    for e in &undo.entries {
        let n = (0..DEVICES * EACH).find(|n| id(*n) == e.item.id).unwrap();
        assert!(knows.was_sent(n), "nothing was sent for it");
    }
});

/// What fits this call; `on`: what of it a device plays.
fn fits(call: &Call, on: u8) -> Vec<u8> {
    let texts = templates();
    let Some(device) = device_of(call) else {
        return SDP.into();
    };
    if call.target.ends_with("/self") {
        texts[10 + device].clone().into_bytes()
    } else if call.target.contains("/bulk/") {
        let each = receivers_of(call);
        let each: Vec<Value> = each
            .iter()
            .map(|n| json!({"id": id(*n), "code": 200}))
            .collect();
        json!(each).to_string().into_bytes()
    } else {
        // It plays it, or not; or nearly, all else right: another sender or
        // group; another port (the one device) or source (the other); a leg
        // that is off, no file, a further leg with another stream.
        let near = [5, 7][device % 2];
        texts[[0, 1, 3, 4, near, 18, 19, 20][usize::from(on & 7)]]
            .clone()
            .into_bytes()
    }
}
