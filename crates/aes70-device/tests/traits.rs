// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The tests end a context's borrow of the event list with drop(cx).
#![allow(clippy::drop_non_drop)]

use aes70_device::{generated::*, Context, RaisedEvent};
use aes70_model::{OcaDB, OcaStatus};

struct G(f32);
impl OcaRoot for G {}
impl OcaWorker for G {}
impl OcaActuator for G {}
impl OcaGain for G {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 12.0))
    }
}

#[test]
fn defaults_answer_not_implemented() {
    let mut ev = Vec::new();
    let mut cx = Context::for_test(10001, &mut ev);
    let mut g = G(-6.0);
    assert_eq!(g.get_gain(&mut cx), Ok((-6.0, -80.0, 12.0)));
    assert_eq!(g.set_gain(&mut cx, 0.0), Err(OcaStatus::NotImplemented));
    assert_eq!(g.get_label(&mut cx), Err(OcaStatus::NotImplemented));
}

#[test]
fn property_changed_is_collected() {
    let mut ev = Vec::new();
    let mut cx = Context::for_test(10001, &mut ev);
    cx.property_changed(aes70_model::PropertyId { level: 4, index: 1 }, &-6.0f32);
    drop(cx);
    assert_eq!(ev.len(), 1);
    assert_eq!(
        (ev[0].emitter, ev[0].event.level, ev[0].event.index),
        (10001, 1, 1)
    );
    // Property 4.1, the f32 -6.0, change type 1 (current value changed).
    assert_eq!(ev[0].data, [0, 4, 0, 1, 0xc0, 0xc0, 0, 0, 1]);
}

#[test]
fn context_reports_object_and_session() {
    let mut ev = Vec::new();
    let cx = Context::for_test(10001, &mut ev);
    assert_eq!(cx.this(), 10001);
    assert_eq!(cx.session(), None);
    assert_eq!(cx.dropped_events(), 0);
}

#[test]
fn event_data_is_encoded() {
    let mut ev = Vec::new();
    let mut cx = Context::for_test(7, &mut ev);
    let id = aes70_model::EventId { level: 3, index: 2 };
    cx.event(id, &String::from("ab"));
    drop(cx);
    assert_eq!(
        ev,
        [RaisedEvent {
            emitter: 7,
            event: id,
            data: vec![0, 2, b'a', b'b'],
        }]
    );
}

#[test]
fn unencodable_event_is_dropped_and_counted() {
    let mut ev = Vec::new();
    let mut cx = Context::for_test(7, &mut ev);
    // A string's count is 16 bits: this one cannot be encoded.
    let long = "x".repeat(70_000);
    cx.property_changed(aes70_model::PropertyId { level: 1, index: 6 }, &long);
    cx.event(aes70_model::EventId { level: 3, index: 1 }, &long);
    assert_eq!(cx.dropped_events(), 2);
    drop(cx);
    assert!(ev.is_empty());
}
