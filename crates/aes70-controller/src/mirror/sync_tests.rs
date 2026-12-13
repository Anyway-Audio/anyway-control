// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The work queue's inner rules, driven from inside: what a public API
//! cannot line up deterministically.

use super::*;
use crate::mirror::MirrorLimits;
use crate::Limits;
use aes70_model::{EventId, OCA_GAIN};
use aes70_ocp1::{encode_pdu, Pdu, Response};

const EV: EventId = oca_root::EVENT_PROPERTY_CHANGED;

/// Gives every pending event of `conn` to `m`.
fn drain(m: &mut Mirror, conn: &mut Connection) {
    while let Some(e) = conn.poll_event() {
        m.handle(conn, &e, 10);
    }
}

/// Answers OK every command `conn` has put on the wire.
fn answer_all(conn: &mut Connection) {
    let bytes = conn.transmit();
    let mut framer = aes70_ocp1::Framer::default();
    framer.push(&bytes);
    while let Some(pdu) = framer.next_pdu().unwrap() {
        if let Pdu::Commands { messages, .. } = aes70_ocp1::decode_pdu(&pdu).unwrap().pdu {
            for c in messages {
                let mut out = Vec::new();
                encode_pdu(
                    &Pdu::Responses(alloc::vec![Response {
                        handle: c.handle,
                        status: 0,
                        param_count: 0,
                        params: &[],
                    }]),
                    &mut out,
                )
                .unwrap();
                conn.receive(&out, 10);
            }
        }
    }
}

/// Subscribe, unsubscribe, subscribe queued for one object, the first
/// meeting the subscription limit: it is dropped without forgetting the
/// object, and the last one, sent once there is room, leaves the object
/// watched and followed on a pair the connection holds.
#[test]
fn stale_subscribe_at_the_limit_forgets_nothing() {
    let limits = Limits {
        max_subscriptions: 1,
        keep_alive_ms: 0,
        command_timeout_ms: 10,
        ..Limits::default()
    };
    let mut conn = Connection::new(limits, 0);
    let mut m = Mirror::new(MirrorLimits::default());
    m.state = MirrorState::Live;
    m.conn = Some(conn.id());
    assert!(m.adopt(4096, OCA_GAIN.class_id.into(), None, Some("g".into())));
    // Another user holds the only pair, its subscribe on the wire.
    conn.subscribe(7000, EV, 0).unwrap();
    // The mirror has MAX_STARTED - 1 commands out: its queue stalls after
    // one more.
    for i in 0..(MAX_STARTED as u32 - 1) {
        let id = conn.unsubscribe(9000 + i, EV, 0).unwrap();
        m.jobs
            .started
            .insert(id, (Started::Unsubscribe(9000 + i), false));
    }
    m.watch_known(4096);
    m.unwatch_known(4096);
    m.watch_known(4096);
    m.pump(&mut conn, 0);
    // The first subscribe met the limit; the unsubscribe went; the last
    // subscribe waits.
    assert!(!m.truncated());
    assert!(m.objects.get(&4096).unwrap().watched);
    assert!(m.subscribed.contains(&4096));
    // Room comes: the other user's subscribe times out.
    conn.handle_timeout(10);
    m.jobs
        .started
        .retain(|_, (s, _)| !matches!(s, Started::Unsubscribe(x) if *x >= 9000));
    drain(&mut m, &mut conn);
    answer_all(&mut conn);
    drain(&mut m, &mut conn);
    assert_eq!(conn.subscriptions(), 1);
    let entry = m.objects.get(&4096).unwrap();
    assert!(entry.watched && entry.followed);
    assert!(m.subscribed.contains(&4096));
}

/// An object removed leaves the queue of labels to read: churn on a
/// device cannot grow it past the objects held.
#[test]
fn a_removed_object_leaves_the_label_queue() {
    let mut m = Mirror::new(MirrorLimits::default());
    m.state = MirrorState::Syncing;
    for ono in 4096..4196 {
        assert!(m.adopt(ono, OCA_GAIN.class_id.into(), None, Some("g".into())));
    }
    assert_eq!(m.jobs.labels.len(), 100);
    for ono in 4096..4196 {
        m.remove_detached(ono);
    }
    assert_eq!(m.jobs.labels.len(), 0);
    // Queued twice, it is read once.
    assert!(m.adopt(5000, OCA_GAIN.class_id.into(), None, Some("g".into())));
    m.push(Work::Label(5000));
    assert_eq!(m.jobs.labels.len(), 1);
}
