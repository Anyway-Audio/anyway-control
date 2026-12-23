// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What a device can make the IS-05 client take in memory, measured. The
//! limits on its answers count bytes of text, and JSON read into a tree
//! of values can take a hundred times its text (`{"":0}`): so a text is
//! weighed before it is read. One test in this file: the count is of the
//! whole process.

mod counting;

use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    control_of, disconnect_patch, CallId, Config, Control, Item, Operation, Outcome, Reply, Side,
    When,
};
use anyway_control_nmos::Uuid;
use counting::{NOW, PEAK};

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
/// to everything.
fn click(control: &Control, id: Uuid, body: &str, config: &Config) -> Operation {
    let mut op = Operation::new(
        control.clone(),
        Side::Receiver,
        vec![Item::receiver(id, &disconnect_patch()).held(body)],
        When::Now,
        CallId(0),
        config.clone(),
        &|_| None,
    )
    .unwrap();
    let mut now = Duration::ZERO;
    while !op.is_done() {
        while let Some(call) = op.poll(now) {
            let reply = Reply::Answer {
                status: 200,
                body: body.as_bytes().to_vec(),
            };
            op.answer(now, call.id, reply);
        }
        now = op.wake_at(now).unwrap_or(now);
    }
    op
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
}
