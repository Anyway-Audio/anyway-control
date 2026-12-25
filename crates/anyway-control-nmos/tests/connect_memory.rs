// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What a device can make the IS-05 client take in memory, measured. The
//! limits on its answers count bytes of text, and JSON read into a tree
//! of values can take a hundred times its text (`{"":0}`): so a text is
//! weighed before it is read. One test in this file: the count is of the
//! whole process.

mod counting;

use std::collections::{BTreeSet, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    control_of, disconnect_patch, Call, CallId, Config, Control, Failure, Item, Now, Operation,
    Outcome, Reply, Shown, Side, Target, When,
};
use anyway_control_nmos::controller::take::{Entry, Take, DEVICES_AT_ONCE, KEPT_BYTES};
use anyway_control_nmos::Uuid;
use counting::{NOW, PEAK};
use serde_json::json;

/// What is held now: each Sender by this, and every Receiver by the word of
/// the changes themselves.
struct Is<F>(F, std::collections::BTreeMap<Uuid, Target>);

impl<F: Fn(Uuid) -> Option<Shown>> Now for Is<F> {
    fn sender(&self, id: Uuid) -> Option<Shown> {
        (self.0)(id)
    }

    fn target(&self, _: Side, id: Uuid) -> Option<Target> {
        self.1.get(&id).cloned()
    }
}

/// A Receiver as a person saw it.
fn seen(control: &Control, id: Uuid) -> Target {
    Target {
        side: Side::Receiver,
        id,
        label: "In 1".into(),
        device: id,
        device_label: "Amp".into(),
        control: control.clone(),
        doubt: None,
    }
}

/// Every Receiver of these as it was seen.
fn all_seen(entries: &mut [Entry]) -> std::collections::BTreeMap<Uuid, Target> {
    let mut all = std::collections::BTreeMap::new();
    for e in entries {
        let target = seen(&e.control, e.item.id);
        e.item = e.item.clone().on(target.clone());
        all.insert(e.item.id, target);
    }
    all
}

/// The most memory taken while `f` runs, over what there was before.
fn peak<T>(f: impl FnOnce() -> T) -> (usize, T) {
    let before = NOW.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let out = f();
    (PEAK.load(Ordering::Relaxed) - before, out)
}

/// `head`, as many `item`s as fit in `bytes`, and `tail`.
fn filled(head: &str, item: &str, tail: &str, bytes: usize) -> String {
    let n = (bytes - head.len() - tail.len() + 1) / (item.len() + 1);
    let items = vec![item; n].join(",");
    let text = format!("{head}{items}{tail}");
    assert!(text.len() <= bytes && text.len() + item.len() + 1 >= bytes);
    text
}

/// A click that takes one Receiver off, on a device that answers `body`
/// to everything it is asked of that Receiver.
fn click(control: &Control, id: Uuid, body: &str, config: &Config) -> Operation {
    let mut op = Operation::new(
        control.clone(),
        Side::Receiver,
        vec![Item::receiver(id, &disconnect_patch())
            .on(seen(control, id))
            .held(body)],
        When::Now,
        CallId(0),
        config.clone(),
        &Is(|_| None, [(id, seen(control, id))].into()),
    )
    .unwrap();
    let mut now = Duration::ZERO;
    while !op.is_done() {
        while let Some(call) = op.poll(now) {
            // (It says that it has the Receiver: who it is comes first.)
            let body = if call.target.ends_with("/single/receivers/") {
                json!([format!("{id}/")]).to_string().into_bytes()
            } else {
                body.as_bytes().to_vec()
            };
            let reply = Reply::Answer { status: 200, body };
            op.answer(now, call.id, reply);
        }
        now = op.wake_at(now).unwrap_or(now);
    }
    op
}

/// The Sender of stream `n`.
fn sender(n: usize) -> Uuid {
    let mut id = [0xee; 16];
    id[..2].copy_from_slice(&(n as u16).to_be_bytes());
    Uuid::new_v4(id)
}

/// A stream of two paths, as large as one is.
fn sdp(n: usize) -> String {
    let leg = |net: usize| {
        format!(
            "m=audio 5004 RTP/AVP 97\r\nc=IN IP4 239.{net}.{}.{}/32\r\n\
             a=source-filter: incl IN IP4 239.{net}.{}.{} 192.0.2.99\r\na=rtpmap:97 L24/48000/8\r\n\
             a=ptime:1\r\na=ts-refclk:ptp=IEEE1588-2008:00-00-00-ff-fe-00-00-00:100\r\n\
             a=mediaclk:direct=0\r\na=mid:{net}\r\n",
            n / 256,
            n % 256,
            n / 256,
            n % 256,
        )
    };
    format!(
        "v=0\r\no=- 1 1 IN IP4 192.0.2.99\r\ns=Mic {n}\r\nt=0 0\r\na=group:DUP 1 2\r\n{}{}",
        leg(1),
        leg(2)
    )
}

/// A Receiver's `/active` or `/staged`: off, or playing stream `n`.
/// `pad` fills it up to that many bytes.
fn shows(n: usize, on: bool, scheduled: Option<&str>, pad: usize) -> String {
    let leg = |net: usize| {
        let group = format!("239.{net}.{}.{}", n / 256, n % 256);
        json!({
            "multicast_ip": on.then_some(group), "source_ip": on.then_some("192.0.2.99"),
            "interface_ip": "192.0.2.10", "destination_port": 5004, "rtp_enabled": true,
            "fec_enabled": false, "fec_destination_ip": null, "fec_mode": "1D",
            "fec1D_destination_port": 5006, "fec2D_destination_port": 5008,
            "rtcp_enabled": false, "rtcp_destination_ip": null, "rtcp_destination_port": 5005,
        })
    };
    let mut v = json!({
        "sender_id": on.then(|| sender(n).to_string()), "master_enable": on,
        "transport_file": {"data": on.then(|| sdp(n)), "type": on.then_some("application/sdp")},
        "transport_params": [leg(1), leg(2)],
        "activation": {"mode": scheduled.map(|_| "activate_scheduled_absolute"),
                       "requested_time": scheduled, "activation_time": null, "x": ""},

    });
    let len = v.to_string().len();
    v["activation"]["x"] = json!("p".repeat(pad.saturating_sub(len)));
    v.to_string()
}

/// Whose sake a call is for: the device's own, or its Sender's file.
fn device_of(call: &Call) -> usize {
    if let Some(name) = call.target.strip_suffix(".sdp") {
        return name[1..].parse().unwrap();
    }
    let IpAddr::V4(ip) = call.addr.ip() else {
        panic!("{call:?}")
    };
    let [_, _, a, b] = ip.octets();
    usize::from(a) * 250 + usize::from(b) - 1
}

/// A Take of one Receiver on each of `devices` devices, none asked yet.
fn silent_take(devices: usize) -> Take {
    let all = |_: IpAddr| true;
    let from: IpAddr = "192.0.2.5".parse().unwrap();
    let saw = |n: usize| {
        let text = json!({"id": sender(n), "device_id": Uuid::new_v4([7; 16]),
                          "manifest_href": format!("http://192.0.2.99/{n}.sdp")});
        Shown::read(sender(n), &text.to_string(), "Mic", None, from, &all).unwrap()
    };
    let mut entries: Vec<Entry> = (0..devices)
        .map(|n| {
            let device = json!({"controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
                "href": format!("http://10.0.{}.{}/x-nmos/connection/v1.1/", n / 250, n % 250 + 1)}]});
            Entry {
                control: control_of(&device.to_string(), from, &all).unwrap(),
                side: Side::Receiver,
                item: Item::connect(sender(n), saw(n), &sdp(n)),
            }
        })
        .collect();
    let is = |id: Uuid| (0..devices).find(|n| sender(*n) == id).map(saw);
    let is = Is(is, all_seen(&mut entries));
    Take::new(entries, When::Now, None, &Config::default(), &is).unwrap()
}

/// A Take of one Receiver on each of `devices` devices, and its undo.
/// Every device answers in its turn, `fill` of what may be read of it.
/// Gives the most memory taken, and what the ended Take holds.
fn take_of(devices: usize, scheduled: bool, fill: bool) -> (usize, usize) {
    let all = |_: IpAddr| true;
    let from: IpAddr = "192.0.2.5".parse().unwrap();
    let sender_of = |n: usize| sender(n);
    let addr = |n: usize| format!("10.0.{}.{}:80", n / 250, n % 250 + 1);
    let saw = |n: usize| {
        let sender = sender_of(n);
        let text = json!({"id": sender, "device_id": Uuid::new_v4([7; 16]),
                          "manifest_href": format!("http://192.0.2.99/{n}.sdp")});
        Shown::read(
            sender,
            &text.to_string(),
            "Mic",
            Some("Stagebox"),
            from,
            &all,
        )
        .unwrap()
    };
    let receiver = |n: usize| {
        let mut id = [1; 16];
        id[..8].copy_from_slice(&(n as u64).to_be_bytes());
        Uuid::new_v4(id)
    };
    let config = Config::default();
    let mut on = vec![false; devices];
    let mut now = Duration::from_secs(10);
    let due = now + Duration::from_secs(5);
    let when = if scheduled {
        When::At {
            tai: "1800000005:0".parse().unwrap(),
            due,
        }
    } else {
        When::Now
    };
    let mut most_at_once = 0;
    let mut run = |take: &mut Take, on: &mut Vec<bool>, to: bool, when: When| {
        let mut out: VecDeque<Call> = Default::default();
        while !take.is_done() {
            // Every call the Take will make goes out before one is
            // answered: the most there can be under way.
            while let Some(call) = take.poll(now) {
                out.push_back(call);
            }
            let hosts: BTreeSet<usize> = out.iter().map(device_of).collect();
            most_at_once = most_at_once.max(hosts.len());
            let Some(call) = out.pop_front() else {
                now = take
                    .wake_at(now)
                    .expect("nothing under way, and nothing due");
                continue;
            };
            now += Duration::from_millis(1);
            let body = if let Some(name) = call.target.strip_suffix(".sdp") {
                sdp(name[1..].parse().unwrap())
            } else {
                let n = device_of(&call);
                if call.target.ends_with("/single/receivers/") {
                    let own = json!([format!("{}/", receiver(n))]).to_string();
                    let reply = Reply::Answer {
                        status: 200,
                        body: own.into_bytes(),
                    };
                    take.answer(now, call.id, reply);
                    continue;
                }
                if call.method == "PATCH" {
                    on[n] = to;
                }
                let done = !matches!(when, When::At { due, .. } if now < due);
                let pad = if fill { call.limit } else { 0 };
                let shown = if done { on[n] } else { !to };
                shows(n, shown, None, pad)
            };
            let reply = if body.len() > call.limit {
                Reply::Failed(Failure::TooLarge)
            } else {
                Reply::Answer {
                    status: 200,
                    body: body.into_bytes(),
                }
            };
            take.answer(now, call.id, reply);
        }
        assert!(take.report().all_done(), "{}", take.report());
    };
    let before = NOW.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let entries: Vec<Entry> = (0..devices)
        .map(|n| {
            let device = json!({"controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
                "href": format!("http://{}/x-nmos/connection/v1.1/", addr(n))}]});
            Entry {
                control: control_of(&device.to_string(), from, &all).unwrap(),
                side: Side::Receiver,
                item: Item::connect(receiver(n), saw(n), &sdp(n)).held(&shows(n, false, None, 0)),
            }
        })
        .collect();
    // Every Sender is still as it was seen.
    let is = |id: Uuid| (0..devices).find(|n| sender(*n) == id).map(saw);
    let mut entries: Vec<Entry> = if fill {
        // What the person saw was as large as what is read now.
        let part = config
            .resource_bytes
            .min((KEPT_BYTES / devices).max(4 << 10));
        entries
            .into_iter()
            .enumerate()
            .map(|(n, e)| Entry {
                item: e.item.held(&shows(n, false, None, part)),
                ..e
            })
            .collect()
    } else {
        entries
    };
    let is = Is(is, all_seen(&mut entries));
    let mut take = Take::new(entries, when, None, &config, &is).unwrap();
    run(&mut take, &mut on, true, when);
    assert!(on.iter().all(|on| *on));
    let held = NOW.load(Ordering::Relaxed) - before;
    // And all of it back again.
    let undo = take.undo();
    assert_eq!(
        (undo.entries.len(), undo.unread.len(), undo.left.len()),
        (devices, 0, 0)
    );
    let mut back = Take::new(undo.entries, When::Now, None, &config, &is).unwrap();
    run(&mut back, &mut on, false, When::Now);
    assert!(!on.iter().any(|on| *on));
    let peak = PEAK.load(Ordering::Relaxed) - before;
    assert_eq!(most_at_once, devices.min(DEVICES_AT_ONCE));
    (peak, held)
}

#[test]
fn a_device_cannot_make_the_client_take_many_times_its_answer() {
    let from: IpAddr = "192.0.2.5".parse().unwrap();
    let all = |_: IpAddr| true;
    let config = Config::default();
    let limit = config.resource_bytes;

    // A Device as large as the mirror takes, all of it controls.
    const DEVICE: usize = 256 << 10;
    let good = r#"{"type":"urn:x-nmos:control:sr-ctrl/v1.1","href":"http://192.0.2.10/x-nmos/connection/v1.1/"}"#;
    for item in [r#"{"":0}"#, "0", "[]", r#"{"type":"x","href":"y"}"#] {
        let text = filled(&format!(r#"{{"controls":[{good},"#), item, "]}", DEVICE);
        let (took, control) = peak(|| control_of(&text, from, &all));
        assert!(control.is_ok());
        println!(
            "controls of {item}: {took} bytes for {} of text",
            text.len()
        );
        assert!(took <= 64 << 10, "{item}: {took}");
    }
    let control = control_of(&format!(r#"{{"controls":[{good}]}}"#), from, &all).unwrap();

    // Every answer to a click. (It has the shape of an `/active`, so
    // that it is looked into.)
    let id = Uuid::new_v4([1; 16]);
    let head =
        r#"{"sender_id":null,"master_enable":false,"transport_params":[],"activation":{},"x":["#;
    for item in [r#"{"":0}"#, "0", "[]", "[0]", r#"{"a":{"a":0}}"#, r#""""#] {
        // As full as its limit allows, and then the fullest one that is
        // read at all: that one's trees are the most there can be.
        let mut full = limit;
        let (mut most, mut read) = (0, 0);
        while read == 0 {
            let body = filled(head, item, "]}", full);
            let (took, op) = peak(|| click(&control, id, &body, &config));
            most = most.max(took);
            if op.outcome(id) == Some(&Outcome::Active { answered: true }) {
                read = body.len();
            }
            full = full * 19 / 20;
        }
        println!("answers of {item}: at most {most} bytes; read up to {read} of text");
        // Two trees at once at most, each 8 times the limit, and the
        // texts themselves.
        assert!(most <= 2 * 8 * limit + 8 * limit, "{item}: {most}");
    }

    // Devices that say nothing: 16 with a place and 256 beside, each
    // with two questions to itself (what it plays, and who it is) and one
    // to its Sender's device.
    let before = NOW.load(Ordering::Relaxed);
    let mut take = silent_take(300);
    let made = NOW.load(Ordering::Relaxed) - before;
    let mut calls = 0;
    let mut now = Duration::ZERO;
    for _ in 0..20 {
        while take.poll(now).is_some() {
            calls += 1;
        }
        now += Duration::from_millis(500);
    }
    let asked = NOW.load(Ordering::Relaxed) - before;
    println!(
        "272 silent devices, {calls} calls out: {made} bytes before the first, {asked} with all"
    );
    // (Two each, and to the Sender's device, one address, no more than
    // `per_address` at once: no answer comes, so no more go out.)
    assert_eq!(calls, 2 * (16 + 256) + Config::default().per_address);
    // (A quarter of a kB each: the list by which the devices of a Take
    // share the reads of a Sender's file.)
    assert!(asked < made + (96 << 10), "{asked}");
    drop(take);

    // A Take of 300 Receivers on as many devices, and its undo.
    for scheduled in [false, true] {
        for fill in [false, true] {
            let (peak, held) = take_of(300, scheduled, fill);
            println!(
                "300 devices, scheduled {scheduled}, answers as large as may be {fill}: \
                 {peak} bytes at most, {held} held at the end"
            );
            assert!(peak <= if fill { 10 << 20 } else { 4 << 20 }, "{peak}");
        }
    }
    let (peak, _) = take_of(5, false, true);
    assert!(peak <= 1 << 20, "{peak}");
}
