// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Subscriptions in the connection: counted per (emitter, event), with the
//! fall back from the 2024 style (AddSubscription2) to the older one
//! (AddSubscription), against a real device joined in memory (`Link`) and a
//! `Script` stand-in for a device that knows only the older style.

mod support;

use anyway_control_client::{
    property_changed, Answer, CloseReason, CommandId, Connection, Error, Event, Limits,
    Notification, Style,
};
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo, Handle};
use anyway_control_model::{
    object_numbers::SUBSCRIPTION_MANAGER, EventId, MethodId, OcaEvent, OcaEventID, OcaMethod,
    OcaMethodID, OcaNotificationDeliveryMode, OcaStatus, PropertyId, OCA_GAIN,
};
use anyway_control_ocp1::{DecodeError, Framer, Params, Pdu, Value};
use support::{Link, Script, Sent};

/// The gain's object number: the first one the device hands out.
const GAIN: u32 = 4096;
/// OcaRoot's PropertyChanged (1.1).
const CHANGED: EventId = EventId { level: 1, index: 1 };
/// OcaGain's Gain property (4.1).
const GAIN_PROPERTY: PropertyId = PropertyId { level: 4, index: 1 };

const ADD2: MethodId = MethodId { level: 3, index: 8 };
const REMOVE2: MethodId = MethodId { level: 3, index: 9 };
const ADD1: MethodId = MethodId { level: 3, index: 1 };
const REMOVE1: MethodId = MethodId { level: 3, index: 2 };

/// A device whose root block holds one gain, -80 to +12 dB, at 0 dB.
fn amp() -> (Device, Handle<Gain>) {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    assert_eq!(gain.ono(), GAIN);
    (dev, gain)
}

/// Limits whose keep-alive does not fall due within a test.
fn quiet() -> Limits {
    let mut limits = Limits::default();
    limits.keep_alive_ms = 60_000;
    limits
}

/// The answer a subscribe or unsubscribe gives on success.
fn ok() -> Result<Answer, Error> {
    Ok(Answer {
        param_count: 0,
        params: Vec::new(),
    })
}

/// The next event, which must be the answer to `id`.
fn answer_for(conn: &mut Connection, id: CommandId) -> Result<Answer, Error> {
    match conn.poll_event() {
        Some(Event::Answer { id: got, result }) => {
            assert_eq!(got, id);
            result
        }
        other => panic!("expected the answer to {id:?}, got {other:?}"),
    }
}

/// The methods of every command the link's connection sends, in order,
/// while bytes are moved both ways until neither side has anything to send.
fn sent(l: &mut Link) -> Vec<MethodId> {
    rounds(l).concat()
}

/// As [`sent`], one list per round of bytes the connection sends.
fn rounds(l: &mut Link) -> Vec<Vec<MethodId>> {
    let mut all = Vec::new();
    loop {
        let mut methods = Vec::new();
        let bytes = l.conn.transmit();
        let mut framer = Framer::default();
        framer.push(&bytes);
        while let Some(pdu) = framer.next_pdu().unwrap() {
            if let Pdu::Commands { messages, .. } =
                anyway_control_ocp1::decode_pdu(&pdu).unwrap().pdu
            {
                methods.extend(messages.iter().map(|m| m.method));
            }
        }
        if !bytes.is_empty() {
            l.dev.receive(l.session, &bytes, l.now);
        }
        let mut back = Vec::new();
        l.dev.transmit(l.session, &mut back);
        if !back.is_empty() {
            l.conn.receive(&back, l.now);
        }
        if !methods.is_empty() {
            all.push(methods);
        }
        if bytes.is_empty() && back.is_empty() {
            return all;
        }
    }
}

/// Sets the gain on the device side, as its own code would.
fn set(l: &mut Link, h: Handle<Gain>, db: f32) {
    assert_eq!(l.dev.with(h, |g, cx| g.set(cx, db)), Ok(()));
    l.pump();
}

/// `OcaEvent` for `(emitter, event)`.
fn oca_event(emitter: u32, event: EventId) -> OcaEvent {
    OcaEvent {
        emitter_o_no: emitter,
        event_id: OcaEventID {
            def_level: event.level,
            event_index: event.index,
        },
    }
}

/// The subscriber method the old style names: method 1.1 of object 0.
fn subscriber() -> OcaMethod {
    OcaMethod {
        o_no: 0,
        method_id: OcaMethodID {
            def_level: 1,
            method_index: 1,
        },
    }
}

/// Asserts `s` is a new-style subscription command (3.8 or 3.9) for
/// `(emitter, event)`: delivery mode Normal, empty destination.
fn assert_new_style(s: &Sent, method: MethodId, emitter: u32, event: EventId) {
    assert_eq!((s.target, s.method), (SUBSCRIPTION_MANAGER, method));
    let params =
        <(OcaEvent, OcaNotificationDeliveryMode, Vec<u8>)>::decode_params(s.param_count, &s.params)
            .unwrap();
    assert_eq!(
        params,
        (
            oca_event(emitter, event),
            OcaNotificationDeliveryMode::Normal,
            Vec::new()
        )
    );
}

/// Asserts `s` is AddSubscription (3.1) for `(emitter, event)`: subscriber
/// method 1.1 of object 0, empty context, delivery mode Normal, empty
/// destination.
fn assert_old_add(s: &Sent, emitter: u32, event: EventId) {
    assert_eq!((s.target, s.method), (SUBSCRIPTION_MANAGER, ADD1));
    let params = <(
        OcaEvent,
        OcaMethod,
        Vec<u8>,
        OcaNotificationDeliveryMode,
        Vec<u8>,
    )>::decode_params(s.param_count, &s.params)
    .unwrap();
    assert_eq!(
        params,
        (
            oca_event(emitter, event),
            subscriber(),
            Vec::new(),
            OcaNotificationDeliveryMode::Normal,
            Vec::new()
        )
    );
}

/// Asserts `s` is RemoveSubscription (3.2) for `(emitter, event)`.
fn assert_old_remove(s: &Sent, emitter: u32, event: EventId) {
    assert_eq!((s.target, s.method), (SUBSCRIPTION_MANAGER, REMOVE1));
    let params = <(OcaEvent, OcaMethod)>::decode_params(s.param_count, &s.params).unwrap();
    assert_eq!(params, (oca_event(emitter, event), subscriber()));
}

/// A connection and a script that has refused 3.8 with `NotImplemented`
/// and accepted 3.1 for `(GAIN, CHANGED)`, the subscribe answered.
fn fallen_back() -> (Connection, Script) {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    let id = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let first = s.read(&mut c);
    c.receive(
        &Script::answer(first[0].handle, OcaStatus::NotImplemented as u8, 0, &[]),
        0,
    );
    let retry = s.read(&mut c);
    c.receive(&Script::answer(retry[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, id), ok());
    (c, s)
}

#[test]
fn subscribe_then_change_notifies() {
    let (dev, h) = amp();
    let mut l = Link::new(dev, quiet());
    assert_eq!(l.conn.style(), None);
    let id = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    assert_eq!(answer_for(&mut l.conn, id), ok());
    assert_eq!(l.conn.style(), Some(Style::New));
    assert_eq!(l.conn.subscriptions(), 1);
    assert_eq!(l.dev.subscriptions_held(l.session), 1);

    set(&mut l, h, -6.0);
    let Some(Event::Notification(n)) = l.conn.poll_event() else {
        panic!("a notification")
    };
    assert_eq!((n.emitter, n.event, n.exception), (GAIN, CHANGED, false));
    assert_eq!(
        property_changed(&n, &OCA_GAIN),
        Ok((GAIN_PROPERTY, Value::F32(-6.0)))
    );
    assert_eq!(l.conn.poll_event(), None);
    assert_eq!(l.conn.dropped_notifications(), 0);
}

#[test]
fn two_users_one_wire_subscription() {
    let (dev, h) = amp();
    let mut l = Link::new(dev, quiet());
    let a = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    assert_eq!(answer_for(&mut l.conn, a), ok());

    // The second user: no bytes, answered at once.
    let b = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    assert_ne!(a, b);
    assert!(l.conn.transmit().is_empty());
    assert_eq!(answer_for(&mut l.conn, b), ok());
    assert_eq!(l.conn.subscriptions(), 1);
    assert_eq!(l.dev.subscriptions_held(l.session), 1);

    // One change, one notification, for both users.
    set(&mut l, h, -3.0);
    assert!(matches!(l.conn.poll_event(), Some(Event::Notification(_))));
    assert_eq!(l.conn.poll_event(), None);

    // The first unsubscribe: no bytes, answered at once; still subscribed.
    let u = l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap();
    assert!(l.conn.transmit().is_empty());
    assert_eq!(answer_for(&mut l.conn, u), ok());
    assert_eq!(l.conn.subscriptions(), 1);
    assert_eq!(l.dev.subscriptions_held(l.session), 1);

    // The last one sends 3.9.
    let u = l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [REMOVE2]);
    assert_eq!(answer_for(&mut l.conn, u), ok());
    assert_eq!(l.conn.subscriptions(), 0);
    assert_eq!(l.dev.subscriptions_held(l.session), 0);
}

#[test]
fn unsubscribe_stops_notifications() {
    let (dev, h) = amp();
    let mut l = Link::new(dev, quiet());
    let id = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    l.pump();
    assert_eq!(answer_for(&mut l.conn, id), ok());
    assert_eq!(l.dev.subscriptions_held(l.session), 1);

    let id = l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap();
    l.pump();
    assert_eq!(answer_for(&mut l.conn, id), ok());
    assert_eq!(l.dev.subscriptions_held(l.session), 0);
    assert_eq!(l.conn.subscriptions(), 0);

    set(&mut l, h, -6.0);
    assert_eq!(l.conn.poll_event(), None);
    assert_eq!(l.conn.dropped_notifications(), 0);
}

#[test]
fn unsubscribe_of_what_is_not_subscribed_is_ok_without_bytes() {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    s.read(&mut c);
    let id = c.unsubscribe(GAIN, CHANGED, 0).unwrap();
    assert!(c.transmit().is_empty());
    assert_eq!(answer_for(&mut c, id), ok());
    assert_eq!(c.poll_event(), None);
    assert_eq!(c.subscriptions(), 0);
}

#[test]
fn falls_back_to_old_style() {
    for refusal in [OcaStatus::NotImplemented, OcaStatus::BadMethod] {
        let mut c = Connection::new(quiet(), 0);
        let mut s = Script::new();
        let id = c.subscribe(GAIN, CHANGED, 0).unwrap();
        let first = s.read(&mut c);
        assert_eq!(first.len(), 1);
        assert_new_style(&first[0], ADD2, GAIN, CHANGED);
        assert_eq!(c.style(), None);

        c.receive(&Script::answer(first[0].handle, refusal as u8, 0, &[]), 0);
        // The refusal is not shown: the retry is on the wire instead.
        assert_eq!(c.poll_event(), None, "{refusal:?}");
        assert_eq!(c.style(), Some(Style::Old));
        let retry = s.read(&mut c);
        assert_eq!(retry.len(), 1);
        assert_old_add(&retry[0], GAIN, CHANGED);

        c.receive(&Script::answer(retry[0].handle, 0, 0, &[]), 0);
        assert_eq!(answer_for(&mut c, id), ok());
        assert_eq!(c.poll_event(), None);
        assert_eq!(c.style(), Some(Style::Old));
        assert_eq!(c.subscriptions(), 1);

        // Old-style notifications reach the user.
        let data = [0, 4, 0, 1, 0xC0, 0xC0, 0, 0, 1];
        c.receive(&Script::notification1(GAIN, CHANGED, &[], &data), 0);
        let Some(Event::Notification(n)) = c.poll_event() else {
            panic!("a notification")
        };
        assert_eq!(
            property_changed(&n, &OCA_GAIN),
            Ok((GAIN_PROPERTY, Value::F32(-6.0)))
        );
    }
}

#[test]
fn a_failed_retry_is_the_answer() {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    let id = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let first = s.read(&mut c);
    c.receive(
        &Script::answer(first[0].handle, OcaStatus::BadMethod as u8, 0, &[]),
        0,
    );
    let retry = s.read(&mut c);
    c.receive(
        &Script::answer(retry[0].handle, OcaStatus::BadONo as u8, 0, &[]),
        0,
    );
    assert_eq!(
        answer_for(&mut c, id),
        Err(Error::Status(OcaStatus::BadONo))
    );
    assert_eq!(c.poll_event(), None);
    assert_eq!(c.subscriptions(), 0);
    assert_eq!(c.style(), Some(Style::Old));
}

#[test]
fn fallback_is_remembered() {
    let (mut c, mut s) = fallen_back();
    let other = EventId { level: 3, index: 1 };
    let id = c.subscribe(GAIN, other, 0).unwrap();
    let cmds = s.read(&mut c);
    assert_eq!(cmds.len(), 1);
    assert_old_add(&cmds[0], GAIN, other);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, id), ok());
    assert_eq!(c.subscriptions(), 2);

    // The removal is the old style's too.
    let id = c.unsubscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    assert_eq!(cmds.len(), 1);
    assert_old_remove(&cmds[0], GAIN, CHANGED);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, id), ok());
    assert_eq!(c.subscriptions(), 1);
}

#[test]
fn other_refusals_do_not_fall_back() {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    let id = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let first = s.read(&mut c);
    c.receive(
        &Script::answer(first[0].handle, OcaStatus::DeviceError as u8, 0, &[]),
        0,
    );
    assert_eq!(
        answer_for(&mut c, id),
        Err(Error::Status(OcaStatus::DeviceError))
    );
    assert!(s.read(&mut c).is_empty());
    assert_eq!(c.style(), None);

    // Once 3.8 has worked, a later refusal does not switch styles.
    let id = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, id), ok());
    assert_eq!(c.style(), Some(Style::New));
    let other = EventId { level: 3, index: 1 };
    let id = c.subscribe(GAIN, other, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(
        &Script::answer(cmds[0].handle, OcaStatus::NotImplemented as u8, 0, &[]),
        0,
    );
    assert_eq!(
        answer_for(&mut c, id),
        Err(Error::Status(OcaStatus::NotImplemented))
    );
    assert!(s.read(&mut c).is_empty());
    assert_eq!(c.style(), Some(Style::New));
}

#[test]
fn subscribe_to_missing_object_fails() {
    let (dev, _) = amp();
    let mut l = Link::new(dev, quiet());
    let id = l.conn.subscribe(9999, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    assert_eq!(
        answer_for(&mut l.conn, id),
        Err(Error::Status(OcaStatus::BadONo))
    );
    assert_eq!(l.conn.subscriptions(), 0);
    // The count is back to zero: the next subscribe goes on the wire again.
    let id = l.conn.subscribe(9999, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    assert_eq!(
        answer_for(&mut l.conn, id),
        Err(Error::Status(OcaStatus::BadONo))
    );
}

#[test]
fn users_waiting_share_the_outcome() {
    for (status, result) in [
        (0, ok()),
        (
            OcaStatus::BadONo as u8,
            Err(Error::Status(OcaStatus::BadONo)),
        ),
    ] {
        let mut c = Connection::new(quiet(), 0);
        let mut s = Script::new();
        let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
        let b = c.subscribe(GAIN, CHANGED, 0).unwrap();
        let cmds = s.read(&mut c);
        assert_eq!(cmds.len(), 1, "one command for both users");
        assert_eq!(c.poll_event(), None, "b waits for a's outcome");
        c.receive(&Script::answer(cmds[0].handle, status, 0, &[]), 0);
        assert_eq!(answer_for(&mut c, a), result);
        assert_eq!(answer_for(&mut c, b), result);
        assert_eq!(c.poll_event(), None);
        assert_eq!(c.subscriptions(), usize::from(result.is_ok()));
    }
}

#[test]
fn a_timeout_fails_every_waiting_user() {
    let mut c = Connection::new(quiet(), 0);
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let b = c.subscribe(GAIN, CHANGED, 0).unwrap();
    c.handle_timeout(5000);
    assert_eq!(answer_for(&mut c, a), Err(Error::Timeout));
    assert_eq!(answer_for(&mut c, b), Err(Error::Timeout));
    assert_eq!(c.subscriptions(), 0);
}

#[test]
fn closing_fails_waiting_users_and_forgets_subscriptions() {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, a), ok());
    let other = EventId { level: 3, index: 1 };
    let b = c.subscribe(GAIN, other, 0).unwrap();
    let d = c.subscribe(GAIN, other, 0).unwrap();
    c.close(CloseReason::Local);
    let closed = Err(Error::Closed(CloseReason::Local));
    assert_eq!(answer_for(&mut c, b), closed);
    assert_eq!(answer_for(&mut c, d), closed);
    assert_eq!(c.poll_event(), Some(Event::Closed(CloseReason::Local)));
    assert_eq!(c.subscriptions(), 0);
    assert_eq!(
        c.subscribe(GAIN, CHANGED, 0),
        Err(Error::Closed(CloseReason::Local))
    );
    assert_eq!(
        c.unsubscribe(GAIN, CHANGED, 0),
        Err(Error::Closed(CloseReason::Local))
    );
}

/// Every event \`conn\` has, which must all be answers, as (id, result).
fn answers(conn: &mut Connection) -> Vec<(CommandId, Result<Answer, Error>)> {
    let mut out = Vec::new();
    while let Some(e) = conn.poll_event() {
        match e {
            Event::Answer { id, result } => out.push((id, result)),
            other => panic!("expected only answers, got {other:?}"),
        }
    }
    out
}

#[test]
fn subscribe_then_unsubscribe_before_pumping() {
    let (dev, _) = amp();
    let mut l = Link::new(dev, quiet());
    let s = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    let u = l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap();
    // One command at a time: the removal goes out after the subscribe's answer.
    assert_eq!(rounds(&mut l), [[ADD2], [REMOVE2]]);
    assert_eq!(answers(&mut l.conn), [(s, ok()), (u, ok())]);
    assert_eq!(l.conn.subscriptions(), 0);
    assert_eq!(l.dev.subscriptions_held(l.session), 0);
}

#[test]
fn unsubscribe_then_subscribe_before_pumping_on_a_held_pair() {
    let (dev, h) = amp();
    let mut l = Link::new(dev, quiet());
    let first = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    l.pump();
    assert_eq!(answer_for(&mut l.conn, first), ok());

    let u = l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap();
    let s = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(rounds(&mut l), [[REMOVE2], [ADD2]]);
    assert_eq!(answers(&mut l.conn), [(u, ok()), (s, ok())]);
    assert_eq!(l.conn.subscriptions(), 1);
    assert_eq!(l.dev.subscriptions_held(l.session), 1);
    set(&mut l, h, -6.0);
    assert!(matches!(l.conn.poll_event(), Some(Event::Notification(_))));
}

#[test]
fn a_chain_faster_than_the_device_ends_as_the_last_request_asks() {
    let (dev, _) = amp();
    let mut l = Link::new(dev, quiet());
    let ids = [
        l.conn.subscribe(GAIN, CHANGED, 0).unwrap(),
        l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap(),
        l.conn.subscribe(GAIN, CHANGED, 0).unwrap(),
        l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap(),
    ];
    // The middle two cancel out: one subscribe, then one removal.
    assert_eq!(rounds(&mut l), [[ADD2], [REMOVE2]]);
    assert!(sent(&mut l).is_empty());
    let got = answers(&mut l.conn);
    assert_eq!(got, ids.map(|id| (id, ok())));
    assert_eq!(l.conn.subscriptions(), 0);
    assert_eq!(l.dev.subscriptions_held(l.session), 0);

    // The other way round on a held pair ends held.
    let first = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    l.pump();
    assert_eq!(answer_for(&mut l.conn, first), ok());
    let ids = [
        l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap(),
        l.conn.subscribe(GAIN, CHANGED, 0).unwrap(),
        l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap(),
        l.conn.subscribe(GAIN, CHANGED, 0).unwrap(),
    ];
    assert_eq!(rounds(&mut l), [[REMOVE2], [ADD2]]);
    assert!(sent(&mut l).is_empty());
    assert_eq!(answers(&mut l.conn), ids.map(|id| (id, ok())));
    assert_eq!(l.conn.subscriptions(), 1);
    assert_eq!(l.dev.subscriptions_held(l.session), 1);
}

#[test]
fn a_user_leaving_while_the_subscribe_is_on_the_wire_and_it_fails() {
    // Object 9999 does not exist: the device answers BadONo.
    let (dev, _) = amp();
    let mut l = Link::new(dev, quiet());
    let a = l.conn.subscribe(9999, CHANGED, 0).unwrap();
    let b = l.conn.subscribe(9999, CHANGED, 0).unwrap();
    let u = l.conn.unsubscribe(9999, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    assert!(sent(&mut l).is_empty());
    let bad = Err(Error::Status(OcaStatus::BadONo));
    assert_eq!(
        answers(&mut l.conn),
        [(a, bad.clone()), (b, bad), (u, ok())]
    );
    assert_eq!(l.conn.subscriptions(), 0);
    assert_eq!(l.dev.subscriptions_held(l.session), 0);
}

#[test]
fn a_user_leaving_while_the_subscribe_is_on_the_wire_and_it_succeeds() {
    let (dev, _) = amp();
    let mut l = Link::new(dev, quiet());
    let a = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    let b = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    let u = l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    assert!(sent(&mut l).is_empty(), "one user is left");
    assert_eq!(answers(&mut l.conn), [(a, ok()), (b, ok()), (u, ok())]);
    assert_eq!(l.conn.subscriptions(), 1);
    assert_eq!(l.dev.subscriptions_held(l.session), 1);
}

#[test]
fn a_failed_subscribe_with_the_last_user_leaving_queued() {
    let (dev, _) = amp();
    let mut l = Link::new(dev, quiet());
    let s = l.conn.subscribe(9999, CHANGED, 0).unwrap();
    let u = l.conn.unsubscribe(9999, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    // Nothing to remove: no removal is sent.
    assert!(sent(&mut l).is_empty());
    assert_eq!(
        answers(&mut l.conn),
        [(s, Err(Error::Status(OcaStatus::BadONo))), (u, ok())]
    );
    assert_eq!(l.conn.subscriptions(), 0);
    assert_eq!(l.dev.subscriptions_held(l.session), 0);
}

#[test]
fn subscribing_again_after_a_removal() {
    let (dev, h) = amp();
    let mut l = Link::new(dev, quiet());
    for _ in 0..2 {
        let s = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
        assert_eq!(sent(&mut l), [ADD2]);
        assert_eq!(answer_for(&mut l.conn, s), ok());
        let u = l.conn.unsubscribe(GAIN, CHANGED, 0).unwrap();
        assert_eq!(sent(&mut l), [REMOVE2]);
        assert_eq!(answer_for(&mut l.conn, u), ok());
        assert_eq!(l.dev.subscriptions_held(l.session), 0);
    }
    let s = l.conn.subscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(sent(&mut l), [ADD2]);
    assert_eq!(answer_for(&mut l.conn, s), ok());
    assert_eq!(l.conn.subscriptions(), 1);
    assert_eq!(l.dev.subscriptions_held(l.session), 1);
    set(&mut l, h, -6.0);
    assert!(matches!(l.conn.poll_event(), Some(Event::Notification(_))));
}

#[test]
fn a_retry_that_cannot_be_queued_answers_the_waiting_users() {
    // One command on the wire and one waiting fill the connection.
    let mut c = Connection::new(
        {
            let mut limits = quiet();
            limits.max_outstanding = 1;
            limits.max_queued_commands = 1;
            limits
        },
        0,
    );
    let mut s = Script::new();
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let b = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let u = c.unsubscribe(GAIN, CHANGED, 0).unwrap();
    let get = anyway_control_client::Call::new(
        GAIN,
        MethodId { level: 1, index: 1 },
        &(),
        <()>::decode_params,
    );
    c.send(get, 0).unwrap();
    let first = s.read(&mut c);
    assert_eq!(first.len(), 1);
    c.receive(
        &Script::answer(first[0].handle, OcaStatus::NotImplemented as u8, 0, &[]),
        0,
    );
    assert_eq!(
        answers(&mut c),
        [(a, Err(Error::Busy)), (b, Err(Error::Busy)), (u, ok())]
    );
    assert_eq!(c.subscriptions(), 0);
    // Only the waiting call went out after.
    let next = s.read(&mut c);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].target, GAIN);
    c.receive(&Script::answer(next[0].handle, 0, 0, &[]), 0);
    assert_eq!(answers(&mut c).len(), 1);
}

#[test]
fn waiting_requests_count_towards_max_pending_events() {
    let mut c = Connection::new(
        {
            let mut limits = quiet();
            limits.max_pending_events = 2;
            limits
        },
        0,
    );
    let mut s = Script::new();
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let b = c.subscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(c.subscribe(GAIN, CHANGED, 0), Err(Error::Busy));
    assert_eq!(c.unsubscribe(GAIN, CHANGED, 0), Err(Error::Busy));
    let cmds = s.read(&mut c);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answers(&mut c), [(a, ok()), (b, ok())]);
}

#[test]
fn a_subscription_answer_s_parameters_are_not_charged() {
    let mut c = Connection::new(
        {
            let mut limits = quiet();
            limits.max_pending_event_bytes = 50;
            limits
        },
        0,
    );
    let mut s = Script::new();
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(&Script::answer(cmds[0].handle, 0, 1, &[0; 60]), 0);
    assert_eq!(c.closed(), None);
    assert_eq!(answers(&mut c), [(a, ok())]);
}

#[test]
fn a_failed_removal_still_forgets_the_pair() {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, a), ok());
    let u = c.unsubscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(
        &Script::answer(cmds[0].handle, OcaStatus::DeviceError as u8, 0, &[]),
        0,
    );
    assert_eq!(
        answer_for(&mut c, u),
        Err(Error::Status(OcaStatus::DeviceError))
    );
    assert_eq!(c.subscriptions(), 0);
    c.receive(&Script::notification2(GAIN, CHANGED, false, &[1, 2]), 0);
    assert_eq!(c.poll_event(), None);
    assert_eq!(c.dropped_notifications(), 1);
}

#[test]
fn a_notification_nobody_wants_is_dropped_and_counted() {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    c.receive(&Script::notification2(GAIN, CHANGED, false, &[1]), 0);
    c.receive(&Script::notification1(GAIN, CHANGED, &[9], &[1]), 0);
    assert_eq!(c.poll_event(), None);
    assert_eq!(c.dropped_notifications(), 2);

    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, a), ok());
    // Same event, other emitter; same emitter, other event.
    c.receive(&Script::notification2(GAIN + 1, CHANGED, false, &[1]), 0);
    let other = EventId { level: 3, index: 1 };
    c.receive(&Script::notification2(GAIN, other, false, &[1]), 0);
    assert_eq!(c.poll_event(), None);
    assert_eq!(c.dropped_notifications(), 4);
    c.receive(&Script::notification2(GAIN, CHANGED, true, &[1]), 0);
    assert_eq!(
        c.poll_event(),
        Some(Event::Notification(Notification {
            emitter: GAIN,
            event: CHANGED,
            data: vec![1],
            exception: true,
        }))
    );
    assert_eq!(c.dropped_notifications(), 4);
}

#[test]
fn past_max_subscriptions_is_busy() {
    let mut c = Connection::new(
        {
            let mut limits = quiet();
            limits.max_subscriptions = 1;
            limits
        },
        0,
    );
    let mut s = Script::new();
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    assert_eq!(c.subscribe(GAIN + 1, CHANGED, 0), Err(Error::Busy));
    // Another user of the pair held is not a new entry.
    let b = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    assert_eq!(cmds.len(), 1);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, a), ok());
    assert_eq!(answer_for(&mut c, b), ok());
    assert_eq!(c.subscriptions(), 1);
    assert_eq!(Limits::default().max_subscriptions, 65_536);
}

#[test]
fn property_changed_rejects_what_it_cannot_read() {
    let n = |event: EventId, data: &[u8]| Notification {
        emitter: GAIN,
        event,
        data: data.to_vec(),
        exception: false,
    };
    // An inherited property (OcaRoot's Role, 1.5, a string) is found
    // through the class's ancestors.
    let role = [0, 1, 0, 5, 0, 2, b'h', b'i', 1];
    assert_eq!(
        property_changed(&n(CHANGED, &role), &OCA_GAIN),
        Ok((
            PropertyId { level: 1, index: 5 },
            Value::String("hi".into())
        ))
    );
    // A property ID the class does not have.
    assert_eq!(
        property_changed(&n(CHANGED, &[0, 4, 0, 99, 0, 0, 0, 0, 1]), &OCA_GAIN),
        Err(Error::UnknownProperty(PropertyId {
            level: 4,
            index: 99
        }))
    );
    // Too short to parse.
    assert_eq!(
        property_changed(&n(CHANGED, &[0, 4]), &OCA_GAIN),
        Err(Error::Decode(DecodeError::UnexpectedEnd))
    );
    // A value of the wrong size for the property's type.
    assert!(matches!(
        property_changed(&n(CHANGED, &[0, 4, 0, 1, 0, 0, 1]), &OCA_GAIN),
        Err(Error::Decode(_))
    ));
    // Not a property-changed event.
    let other = EventId { level: 3, index: 1 };
    assert_eq!(
        property_changed(&n(other, &[0, 4, 0, 1, 0xC0, 0xC0, 0, 0, 1]), &OCA_GAIN),
        Err(Error::OtherEvent(other))
    );
}

/// An exception notification's data is exception data: `property_changed`
/// gives it as `Error::Exception`, and the generated readers give `None`,
/// even when the bytes would read as a change or as the event's data.
#[test]
fn exception_notifications_are_not_read_as_data() {
    use anyway_control_client::generated::events::{
        oca_gain, oca_root, oca_subscription_manager as sm,
    };
    let change = [0, 4, 0, 1, 0, 0, 0, 0, 1];
    let n = |event: EventId, data: &[u8]| Notification {
        emitter: GAIN,
        event,
        data: data.to_vec(),
        exception: true,
    };
    assert_eq!(
        property_changed(&n(CHANGED, &change), &OCA_GAIN),
        Err(Error::Exception(change.to_vec()))
    );
    assert_eq!(oca_gain::gain_changed(&n(CHANGED, &change)), None);
    assert!(oca_root::property_changed(&n(CHANGED, &change)).is_none());
    assert_eq!(
        sm::notifications_disabled(&n(sm::NOTIFICATIONS_DISABLED, &[])),
        None
    );
    assert_eq!(
        sm::NOTIFICATIONS_DISABLED_EVENT.decode(&n(sm::NOTIFICATIONS_DISABLED, &[])),
        None
    );
}

/// AES70-1-2024 9.2.3 and AES70-3-2024 6.2.4.7: an exception notification
/// says the device ended the subscription. It is delivered, and the pair
/// leaves the client's table: later notifications of it are dropped, an
/// unsubscribe sends nothing, and a new subscribe sends the add again.
#[test]
fn an_exception_ends_the_pair() {
    let mut c = Connection::new(quiet(), 0);
    let mut s = Script::new();
    let a = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, a), ok());
    assert_eq!(c.subscriptions(), 1);

    c.receive(
        &Script::notification2(GAIN, CHANGED, true, &[2, 0, 0, 0]),
        0,
    );
    assert!(matches!(
        c.poll_event(),
        Some(Event::Notification(Notification {
            exception: true,
            ..
        }))
    ));
    assert_eq!(c.subscriptions(), 0);
    c.receive(&Script::notification2(GAIN, CHANGED, false, &[1]), 0);
    assert_eq!(c.poll_event(), None);
    assert_eq!(c.dropped_notifications(), 1);

    let u = c.unsubscribe(GAIN, CHANGED, 0).unwrap();
    assert!(c.transmit().is_empty());
    assert_eq!(answer_for(&mut c, u), ok());

    let b = c.subscribe(GAIN, CHANGED, 0).unwrap();
    let cmds = s.read(&mut c);
    assert_eq!(cmds.len(), 1, "the add is sent again");
    c.receive(&Script::answer(cmds[0].handle, 0, 0, &[]), 0);
    assert_eq!(answer_for(&mut c, b), ok());
    assert_eq!(c.subscriptions(), 1);
}
