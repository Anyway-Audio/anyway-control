// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The pure session against a real device driven in memory: connecting,
//! requests, subscriptions, the mirror, keep-alive timing and lapses,
//! hostile peers, reconnection and many sessions at once.

mod support;

use anyway_control_client::generic;
use anyway_control_client::mirror::{Change, ValueState};
use anyway_control_client::model::{EventId, PropertyId, OCA_GAIN, OCA_LEVEL_SENSOR};
use anyway_control_client::ocp1::Value;
use anyway_control_client::{CloseReason, Error};
use anyway_control_web::{
    Answered, Event, Options, Reason, State, KEEP_ALIVE_CHANGE_MIN_MS, STABLE_LIVE_MS,
};
use support::{amp, Bench};

const PROPERTY_CHANGED: EventId = EventId { level: 1, index: 1 };
const GAIN: PropertyId = PropertyId { level: 4, index: 1 };
const READING: PropertyId = PropertyId { level: 4, index: 1 };

fn live(options: Options) -> Bench {
    let mut b = Bench::new(options);
    assert!(
        b.until(5_000, |b| b.s.state() == State::Live),
        "not live: {:?}",
        b.s
    );
    b
}

fn states(events: &[Event]) -> Vec<State> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::State { state, .. } => Some(*state),
            _ => None,
        })
        .collect()
}

#[test]
fn connects_and_reaches_live() {
    let mut b = Bench::new(Options::new(1));
    assert_eq!(b.opened, 1, "the first transport is asked for at once");
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    // Connecting is the state a session is made in: not announced.
    assert_eq!(states(&b.events), [State::Syncing, State::Live]);
    let id = b.s.mirror().identity();
    assert_eq!(id.name, "Bench");
    assert_eq!(id.model, "Bench Amp");
    let gain = b.s.mirror().find("Ch 1/Gain").expect("the gain");
    assert_eq!(gain, b.ch[0].gain.ono());
    assert_eq!(b.s.failed_attempts(), 0);
    assert!(b.s.reason().is_none());
}

#[test]
fn a_read_and_a_call_are_answered() {
    let mut b = live(Options::new(1));
    let gain = b.ch[0].gain.ono();
    let r = b.s.read(gain, GAIN, b.now).expect("a read");
    let set_gain = generic::method_by_name(&OCA_GAIN, "SetGain")
        .expect("SetGain")
        .1;
    let c =
        b.s.call(gain, set_gain, &[Value::F32(-6.0)], b.now)
            .expect("a call");
    b.pump();
    let answers: Vec<_> = b
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Answer { request, result } => Some((*request, result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert_eq!(answers[0].0, r);
    let Ok(Answered::Reading(reading)) = &answers[0].1 else {
        panic!("a reading: {answers:?}")
    };
    assert_eq!(reading.value, Value::F32(0.0));
    assert_eq!(reading.min, Some(Value::F32(-80.0)));
    assert_eq!(answers[1], (c, Ok(Answered::Outputs(vec![]))));
    let g = b.ch[0].gain;
    assert_eq!(b.dev.with(g, |g, _| g.get()), -6.0);
    // A property the class lacks, an object the mirror does not hold.
    assert_eq!(
        b.s.read(gain, PropertyId { level: 9, index: 9 }, b.now),
        Err(Error::UnknownProperty(PropertyId { level: 9, index: 9 }))
    );
    assert_eq!(b.s.read(999_999, GAIN, b.now), Err(Error::UnknownObject));
}

#[test]
fn a_subscription_gives_notifications() {
    let mut b = live(Options::new(1));
    let level = b.ch[1].level;
    b.s.subscribe(level.ono(), PROPERTY_CHANGED, b.now).unwrap();
    b.pump();
    assert!(b.events.iter().any(|e| matches!(
        e,
        Event::Subscribed { emitter, result: Ok(()), .. } if *emitter == level.ono()
    )));
    let from = b.events.len();
    b.dev.with(level, |l, cx| l.set_reading(cx, -6.5));
    b.pump();
    let notes: Vec<_> = b
        .since(from)
        .iter()
        .filter_map(|e| match e {
            Event::Notification(n) => Some(n.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", b.since(from));
    let (id, v) = anyway_control_client::property_changed(&notes[0], &OCA_LEVEL_SENSOR).unwrap();
    assert_eq!((id, v), (READING, Value::F32(-6.5)));
    // Unsubscribed: no more.
    b.s.unsubscribe(level.ono(), PROPERTY_CHANGED, b.now);
    b.pump();
    let from = b.events.len();
    b.dev.with(level, |l, cx| l.set_reading(cx, -3.0));
    b.pump();
    assert!(!b
        .since(from)
        .iter()
        .any(|e| matches!(e, Event::Notification(_))));
}

#[test]
fn subscriptions_are_made_again_after_a_reconnect() {
    let mut b = live(Options::new(1));
    let level = b.ch[0].level;
    b.s.subscribe(level.ono(), PROPERTY_CHANGED, b.now).unwrap();
    b.pump();
    // The device drops the session; the host's socket closes.
    let sid = b.device_session().unwrap();
    b.dev.disconnect(sid);
    b.pump();
    assert_eq!(b.s.state(), State::Waiting);
    assert_eq!(b.s.reason(), Some(&Reason::TransportClosed));
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    let subscribed = b
        .events
        .iter()
        .filter(|e| matches!(e, Event::Subscribed { result: Ok(()), .. }))
        .count();
    assert_eq!(subscribed, 2, "once per connection");
    let from = b.events.len();
    b.dev.with(level, |l, cx| l.set_reading(cx, -1.0));
    b.pump();
    assert!(b
        .since(from)
        .iter()
        .any(|e| matches!(e, Event::Notification(_))));
}

#[test]
fn the_mirror_goes_live_and_sees_a_change() {
    let mut b = live(Options::new(1));
    let gain = b.ch[0].gain;
    b.s.watch(gain.ono(), b.now);
    b.pump();
    let entry = b.s.mirror().object(gain.ono()).unwrap();
    assert!(entry.watched && entry.followed);
    assert_eq!(
        entry.property(GAIN).unwrap().state,
        ValueState::Current(Value::F32(0.0))
    );
    let from = b.events.len();
    b.dev.with(gain, |g, cx| g.set(cx, -12.0)).unwrap();
    b.pump();
    assert!(b.since(from).iter().any(|e| matches!(
        e,
        Event::Mirror(Change::Property { ono, id }) if *ono == gain.ono() && *id == GAIN
    )));
    assert_eq!(
        b.s.mirror()
            .object(gain.ono())
            .unwrap()
            .property(GAIN)
            .unwrap()
            .state,
        ValueState::Current(Value::F32(-12.0))
    );
    // And a write through the mirror reaches the device.
    b.s.set(gain.ono(), GAIN, Value::F32(3.0), b.now).unwrap();
    b.pump();
    assert_eq!(b.dev.with(gain, |g, _| g.get()), 3.0);
    // No Change::State passes: the session's State covers it.
    assert!(!b
        .events
        .iter()
        .any(|e| matches!(e, Event::Mirror(Change::State(_)))));
}

#[test]
fn keep_alives_keep_the_device_session_open() {
    let mut b = live(Options::new(1));
    let sid = b.device_session().unwrap();
    let start = b.now;
    // The next deadline is never more than one interval away.
    for _ in 0..100 {
        let due = b.s.next_deadline().expect("a deadline");
        assert!(due <= b.now + 1000, "due {due} at {}", b.now);
        b.advance(100);
    }
    assert!(b.now - start >= 10_000);
    assert!(b.dev.is_open(sid));
    assert_eq!(b.s.state(), State::Live);
    assert!(!b.events.iter().any(|e| matches!(e, Event::Lapse { .. })));
}

/// A host whose timer does not fire (a hidden tab): the device's own
/// keep-alives arrive as messages, and each receive sends the session's.
#[test]
fn device_traffic_carries_the_keep_alive_when_the_timer_is_late() {
    let mut b = live(Options::new(1));
    let sid = b.device_session().unwrap();
    b.timers = false;
    b.advance(60_000);
    assert!(b.dev.is_open(sid), "the device kept the session");
    assert_eq!(b.s.state(), State::Live);
    assert!(!b.events.iter().any(|e| matches!(e, Event::Lapse { .. })));
}

/// Neither side's timer runs for 5 s (a frozen tab, a sleeping laptop):
/// the late call gives a lapse; the connection has heard nothing for three
/// intervals and closes; the session reconnects.
#[test]
fn a_lapse_is_reported_and_the_session_recovers() {
    let mut b = live(Options::new(1));
    b.s.watch(b.ch[0].gain.ono(), b.now);
    b.pump();
    let due = b.s.next_deadline().unwrap();
    b.timers = false;
    b.device_timers = false;
    b.advance(5_000);
    b.timers = true;
    b.device_timers = true;
    let from = b.events.len();
    let late = b.now;
    b.s.handle_timeout(late);
    b.pump();
    let lapses: Vec<_> = b
        .since(from)
        .iter()
        .filter(|e| matches!(e, Event::Lapse { .. }))
        .cloned()
        .collect();
    assert_eq!(lapses, [Event::Lapse { due, now: late }]);
    assert_eq!(
        b.s.reason(),
        Some(&Reason::Connection(CloseReason::KeepAliveLost))
    );
    assert_eq!(b.s.state(), State::Waiting);
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    assert_eq!(
        b.s.mirror()
            .object(b.ch[0].gain.ono())
            .unwrap()
            .property(GAIN)
            .unwrap()
            .state,
        ValueState::Current(Value::F32(0.0)),
        "the recovery read the watched value again"
    );
}

/// A longer keep-alive, asked for live: a new connection declares it and
/// the device then waits three of those intervals.
#[test]
fn a_longer_keep_alive_reconnects_once_and_survives_slow_timers() {
    let mut b = live(Options::new(1));
    b.advance(KEEP_ALIVE_CHANGE_MIN_MS);
    let opened = b.opened;
    b.s.set_keep_alive(30_000, b.now);
    assert_eq!(b.s.reason(), Some(&Reason::KeepAliveChanged));
    b.pump();
    assert_eq!(b.opened, opened + 1, "one new transport, at once");
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    assert_eq!(b.s.failed_attempts(), 0);
    assert_eq!(b.s.keep_alive_ms(), 30_000);
    // The same interval again: nothing.
    b.s.set_keep_alive(30_000, b.now);
    b.pump();
    assert_eq!(b.opened, opened + 1);
    // Timers once a minute (Chrome's hidden-tab budget) and a device that
    // stays quiet between: the session lives.
    let sid = b.device_session().unwrap();
    b.timers = false;
    b.device_timers = false;
    for _ in 0..5 {
        b.advance(60_000);
        b.s.handle_timeout(b.now);
        b.dev.handle_timeout(b.now);
        b.pump();
    }
    assert!(b.dev.is_open(sid));
    assert_eq!(b.s.state(), State::Live);
}

#[test]
fn garbage_from_the_peer_closes_with_a_reason() {
    let mut b = live(Options::new(1));
    let (id, _) = b.link.unwrap();
    let gain = b.ch[0].gain.ono();
    let r = b.s.read(gain, GAIN, b.now).unwrap();
    // A read on the wire, then bytes that are no PDU.
    let _ = b.s.transmit();
    b.s.receive(id, b"GET / HTTP/1.1\r\n\r\n", b.now);
    assert_eq!(b.s.state(), State::Waiting);
    assert!(
        matches!(
            b.s.reason(),
            Some(Reason::Connection(CloseReason::BadPdu(_)))
        ),
        "{:?}",
        b.s.reason()
    );
    assert_eq!(b.s.transport(), None, "the host closes the socket");
    b.pump();
    assert!(b.events.iter().any(|e| matches!(
        e,
        Event::Answer { request, result: Err(Error::Closed(CloseReason::BadPdu(_))) } if *request == r
    )));
    // Requests now: not live.
    assert_eq!(b.s.read(gain, GAIN, b.now), Err(Error::NotLive));
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
}

#[test]
fn a_close_in_the_middle_of_a_message_is_a_loss() {
    let mut b = live(Options::new(1));
    let (id, sid) = b.link.unwrap();
    let gain = b.ch[0].gain.ono();
    let r = b.s.read(gain, GAIN, b.now).unwrap();
    let up = b.s.transmit();
    b.dev.receive(sid, &up, b.now);
    let mut down = Vec::new();
    b.dev.transmit(sid, &mut down);
    assert!(down.len() > 4);
    // Half the answer, then the socket closes.
    b.s.receive(id, &down[..down.len() / 2], b.now);
    b.s.transport_closed(id, b.now);
    assert_eq!(b.s.state(), State::Waiting);
    assert_eq!(b.s.reason(), Some(&Reason::TransportClosed));
    b.link = None;
    b.dev.disconnect(sid);
    b.pump();
    assert!(b.events.iter().any(|e| matches!(
        e,
        Event::Answer { request, result: Err(Error::Closed(CloseReason::Transport)) } if *request == r
    )));
    // The rest of the old socket's bytes, and its close again: nothing.
    b.s.receive(id, &down[down.len() / 2..], b.now);
    b.s.transport_closed(id, b.now);
    assert_eq!(b.s.state(), State::Waiting);
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
}

/// Every prefix of a hostile byte stream, then a close: never a panic, and
/// the session always ends `Waiting` with a reason.
#[test]
fn hostile_streams_never_panic() {
    let mut rng = 0x1234_5678_9abc_def0_u64;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for round in 0..300 {
        let mut b = live(Options::new(1));
        let (id, _) = b.link.unwrap();
        let len = (next() % 64) as usize;
        let mut bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        if round % 3 == 0 && !bytes.is_empty() {
            bytes[0] = 0x3B; // the sync byte: a header that may parse
        }
        b.s.receive(id, &bytes, b.now);
        b.s.transport_closed(id, b.now);
        assert_eq!(b.s.state(), State::Waiting, "round {round}");
        assert!(b.s.reason().is_some());
    }
}

#[test]
fn waits_double_with_jitter_and_reset_when_live() {
    let options = Options::new(42);
    let (dev, ch) = amp("Down");
    let mut b = Bench::configured(options, dev, ch, |b| b.device_up = false);
    let mut waits = Vec::new();
    for _ in 0..8 {
        assert_eq!(b.s.state(), State::Waiting);
        assert_eq!(b.s.reason(), Some(&Reason::TransportClosed));
        let at = b.s.retry_at().unwrap();
        assert_eq!(b.s.next_deadline(), Some(at));
        waits.push(at - b.now);
        b.advance(at - b.now);
    }
    let nominal = [1000, 2000, 4000, 8000, 16_000, 30_000, 30_000, 30_000];
    for (w, n) in waits.iter().zip(nominal) {
        assert!(*w <= n && *w >= n * 3 / 4, "waits {waits:?}");
    }
    assert!(
        waits.iter().zip(nominal).any(|(w, n)| *w != n),
        "jittered: {waits:?}"
    );
    assert_eq!(b.s.failed_attempts(), 9);
    b.device_up = true;
    assert!(b.until(40_000, |b| b.s.state() == State::Live));
    assert_eq!(b.s.failed_attempts(), 9, "not yet stable");
    b.advance(STABLE_LIVE_MS);
    assert_eq!(b.s.failed_attempts(), 0, "live for STABLE_LIVE_MS");
    // Lost once stable: the first wait again.
    let sid = b.device_session().unwrap();
    b.dev.disconnect(sid);
    b.pump();
    let w = b.s.retry_at().unwrap() - b.now;
    assert!((750..=1000).contains(&w), "{w}");
}

#[test]
fn a_transport_never_opened_times_out() {
    let mut options = Options::new(1);
    options.connect_timeout_ms = 2_000;
    let (dev, ch) = amp("Slow");
    let mut b = Bench::configured(options, dev, ch, |b| b.open_transports = false);
    assert_eq!(b.s.state(), State::Connecting);
    assert!(b.s.transport().is_some());
    assert_eq!(b.s.next_deadline(), Some(2_000));
    b.advance(1_999);
    assert_eq!(b.s.state(), State::Connecting);
    b.advance(1);
    assert_eq!(b.s.state(), State::Waiting);
    assert_eq!(b.s.transport(), None);
    assert_eq!(b.s.reason(), Some(&Reason::ConnectTimeout));
    assert_eq!(b.s.failed_attempts(), 1);
    // A late open of that transport does nothing.
    b.s.transport_opened(anyway_control_web::TransportId::from(1), b.now);
    assert_eq!(b.s.state(), State::Waiting);
}

#[test]
fn reconnect_off_closes_on_the_first_loss() {
    let mut options = Options::new(1);
    options.reconnect = false;
    let mut b = live(options);
    let sid = b.device_session().unwrap();
    b.dev.disconnect(sid);
    b.pump();
    assert_eq!(b.s.state(), State::Closed);
    assert_eq!(b.s.next_deadline(), None);
    assert!(b
        .events
        .iter()
        .any(|e| matches!(e, Event::Mirror(Change::Ended))));
}

#[test]
fn close_ends_everything() {
    let mut b = live(Options::new(1));
    let r = b.s.read(b.ch[0].gain.ono(), GAIN, b.now).unwrap();
    b.s.close(b.now);
    b.pump();
    assert_eq!(b.s.state(), State::Closed);
    assert_eq!(b.s.transport(), None);
    assert_eq!(b.s.reason(), Some(&Reason::Local));
    assert!(b.link.is_none(), "the host closed the socket");
    assert!(b.events.iter().any(|e| matches!(
        e,
        Event::Answer { request, result: Err(Error::Closed(CloseReason::Local)) } if *request == r
    )));
    assert!(matches!(
        b.events.last(),
        Some(Event::Mirror(Change::Ended))
    ));
    // Everything after: nothing, no panic.
    b.s.retry_now(b.now);
    b.s.handle_timeout(b.now + 100_000);
    assert_eq!(b.s.state(), State::Closed);
    assert_eq!(b.s.read(1, GAIN, b.now), Err(Error::NotLive));
}

#[test]
fn retry_now_skips_the_wait() {
    let mut b = live(Options::new(1));
    let sid = b.device_session().unwrap();
    b.dev.disconnect(sid);
    b.pump();
    assert_eq!(b.s.state(), State::Waiting);
    assert!(b.s.retry_at().unwrap() > b.now);
    let opened = b.opened;
    b.s.retry_now(b.now);
    b.pump();
    assert_eq!(b.opened, opened + 1, "a transport at once");
    assert!(b.until(100, |b| b.s.state() == State::Live));
    // Live: nothing to skip.
    b.s.retry_now(b.now);
    b.pump();
    assert_eq!(b.opened, opened + 1);
}

/// One process holding many sessions, each to its own device, all live
/// and answering, then all lost and back.
#[test]
fn many_sessions_in_one_process() {
    let mut benches: Vec<Bench> = (0..64)
        .map(|i| {
            let (dev, ch) = amp(&format!("Amp {i}"));
            Bench::with_device(Options::new(i), dev, ch)
        })
        .collect();
    for b in &mut benches {
        assert!(b.until(5_000, |b| b.s.state() == State::Live));
        b.s.watch(b.ch[1].gain.ono(), b.now);
        b.pump();
    }
    for (i, b) in benches.iter_mut().enumerate() {
        assert_eq!(b.s.mirror().identity().name, format!("Amp {i}"));
        let g = b.ch[1].gain;
        b.dev.with(g, |g, cx| g.set(cx, -(i as f32))).unwrap();
        b.pump();
        let v =
            &b.s.mirror()
                .object(g.ono())
                .unwrap()
                .property(GAIN)
                .unwrap()
                .state;
        assert_eq!(*v, ValueState::Current(Value::F32(-(i as f32))));
        let sid = b.device_session().unwrap();
        b.dev.disconnect(sid);
        b.pump();
    }
    let retries: Vec<u64> = benches.iter().map(|b| b.s.retry_at().unwrap()).collect();
    let distinct: std::collections::BTreeSet<_> = retries.iter().collect();
    assert!(
        distinct.len() > 32,
        "jitter spreads the retries: {retries:?}"
    );
    for b in &mut benches {
        assert!(b.until(5_000, |b| b.s.state() == State::Live));
    }
}

/// Two sessions made alike and lost alike wait alike only if their seeds
/// are alike: the seed is what tells them apart.
#[test]
fn the_seed_spreads_identical_sessions() {
    let lost_at = |seed: u64| {
        let (dev, ch) = amp("Down");
        let b = Bench::configured(Options::new(seed), dev, ch, |b| b.device_up = false);
        b.s.retry_at().unwrap()
    };
    assert_eq!(lost_at(7), lost_at(7));
    let spread: std::collections::BTreeSet<u64> = (0..16).map(lost_at).collect();
    assert!(spread.len() > 4, "{spread:?}");
}

/// Each `State` carries the reason and the retry time of its own
/// transition, not those of a later one.
#[test]
fn each_state_carries_its_own_reason_and_time() {
    let mut options = Options::new(3);
    options.connect_timeout_ms = 2_000;
    let (dev, ch) = amp("Slow");
    let mut b = Bench::configured(options, dev, ch, |b| b.open_transports = false);
    b.events.clear();
    // Three transitions, nothing polled between (the bench polls only in
    // pump): a connect timeout, the retry, then a close.
    b.timers = false;
    b.s.handle_timeout(2_000);
    let first_retry = b.s.retry_at().unwrap();
    b.s.handle_timeout(first_retry);
    assert_eq!(b.s.state(), State::Connecting);
    b.s.close(first_retry + 5);
    let mut told = Vec::new();
    while let Some(e) = b.s.poll_event() {
        if let Event::State {
            state,
            reason,
            retry_at,
        } = e
        {
            told.push((state, reason, retry_at));
        }
    }
    assert_eq!(
        told,
        [
            (
                State::Waiting,
                Some(Reason::ConnectTimeout),
                Some(first_retry)
            ),
            (State::Connecting, None, None),
            (State::Closed, Some(Reason::Local), None),
        ]
    );
}

/// A device that reaches Live and then sends garbage at once does not get
/// the first wait back each time: the waits keep doubling.
#[test]
fn a_device_failing_right_after_live_still_backs_off() {
    let mut b = live(Options::new(5));
    let mut waits = Vec::new();
    for _ in 0..5 {
        assert_eq!(b.s.state(), State::Live);
        let (t, _) = b.link.unwrap();
        b.s.receive(t, &[0xFF; 64], b.now);
        assert!(matches!(b.s.reason(), Some(Reason::Connection(_))));
        let at = b.s.retry_at().unwrap();
        waits.push(at - b.now);
        b.pump();
        assert!(b.until(60_000, |b| b.s.state() == State::Live));
    }
    let nominal = [1000, 2000, 4000, 8000, 16_000];
    for (w, n) in waits.iter().zip(nominal) {
        assert!(*w <= n && *w >= n * 3 / 4, "waits {waits:?}");
    }
    assert_eq!(b.s.failed_attempts(), 5);
}

/// The transport asked for after a keep-alive change is an attempt like
/// any other: when it never opens, that is a failed attempt, though the
/// connection it replaced had stayed Live long enough.
#[test]
fn a_keep_alive_change_whose_transport_never_opens_is_a_failed_attempt() {
    let mut b = live(Options::new(1));
    b.advance(KEEP_ALIVE_CHANGE_MIN_MS + 1);
    assert_eq!(b.s.failed_attempts(), 0);
    b.open_transports = false;
    b.s.set_keep_alive(30_000, b.now);
    assert_eq!(b.s.reason(), Some(&Reason::KeepAliveChanged));
    assert!(b.until(20_000, |b| b.s.reason() == Some(&Reason::ConnectTimeout)));
    assert_eq!(b.s.failed_attempts(), 1);
}

/// Changes of the keep-alive interval come no closer than
/// KEEP_ALIVE_CHANGE_MIN_MS after a transport opened.
#[test]
fn keep_alive_changes_are_throttled() {
    let mut b = live(Options::new(1));
    let opened = b.opened;
    let start = b.now;
    for i in 0..10 {
        b.s.set_keep_alive(if i % 2 == 0 { 5_000 } else { 1_000 }, b.now);
        b.pump();
    }
    assert_eq!(b.opened, opened, "no transport yet");
    assert_eq!(b.s.state(), State::Live);
    // The last change was back to the interval declared: nothing waits.
    b.advance(KEEP_ALIVE_CHANGE_MIN_MS);
    assert_eq!(b.opened, opened);
    // A change now (past the floor) takes effect at once.
    b.s.set_keep_alive(5_000, b.now);
    b.pump();
    assert_eq!(b.opened, opened + 1);
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    // And one right after waits for the floor, then happens by itself.
    let reopened = b.now;
    b.s.set_keep_alive(20_000, b.now);
    b.pump();
    assert_eq!(b.opened, opened + 1);
    assert!(b.s.next_deadline().unwrap() <= reopened + KEEP_ALIVE_CHANGE_MIN_MS);
    assert!(b.until(KEEP_ALIVE_CHANGE_MIN_MS + 100, |b| b.opened == opened + 2));
    assert!(b.now >= start + KEEP_ALIVE_CHANGE_MIN_MS);
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    assert_eq!(b.s.keep_alive_ms(), 20_000);
}

/// A transport lost while the mirror syncs is a failed attempt; the next
/// one reaches Live.
#[test]
fn a_loss_mid_sync_is_a_failed_attempt() {
    let (dev, ch) = amp("Bench");
    let mut b = Bench::configured(Options::new(9), dev, ch, |b| b.open_transports = false);
    // The host opens the transport; it is lost before the mirror is read.
    let id = b.s.transport().unwrap();
    b.s.transport_opened(id, b.now);
    assert_eq!(b.s.state(), State::Syncing);
    b.s.transport_closed(id, b.now);
    b.open_transports = true;
    b.pump();
    assert_eq!(b.s.state(), State::Waiting);
    assert_eq!(b.s.failed_attempts(), 1);
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    assert_eq!(
        states(&b.events),
        [
            State::Syncing,
            State::Waiting,
            State::Connecting,
            State::Syncing,
            State::Live
        ]
    );
    b.advance(STABLE_LIVE_MS);
    assert_eq!(b.s.failed_attempts(), 0);
}

/// Never polled, the session holds at most `max_events` (plus its latest
/// State and one Dropped), and says what it dropped.
#[test]
fn the_event_queue_is_bounded_and_coalesced() {
    let mut options = Options::new(2);
    options.max_events = 8;
    let mut b = live(options);
    let level = b.ch[0].level.ono();
    b.s.subscribe(level, PROPERTY_CHANGED, b.now).unwrap();
    b.pump();
    // Stop polling: drive the session by hand.
    let (t, _) = b.link.unwrap();
    for i in 0..40 {
        b.dev
            .with(b.ch[0].level, |l, cx| l.set_reading(cx, i as f32));
        b.now += 10;
        b.dev.handle_timeout(b.now);
        let mut out = Vec::new();
        b.dev.transmit(b.link.unwrap().1, &mut out);
        b.s.receive(t, &out, b.now);
    }
    // Lost and back several times: many State events.
    for _ in 0..4 {
        b.s.transport_closed(b.s.transport().unwrap(), b.now);
        b.s.retry_now(b.now);
    }
    let mut events = Vec::new();
    while let Some(e) = b.s.poll_event() {
        if !matches!(e, Event::Mirror(_)) {
            events.push(e);
        }
    }
    assert!(events.len() <= 8 + 2, "{events:?}");
    let dropped = events.iter().find_map(|e| match e {
        Event::Dropped {
            notifications,
            events,
        } => Some((*notifications, *events)),
        _ => None,
    });
    let (n, e) = dropped.expect("a Dropped");
    assert!(n > 0 && e > 0, "{n} {e}");
    assert_eq!(n, b.s.dropped_notifications());
    assert_eq!(e, b.s.dropped_events());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Dropped { .. }))
            .count(),
        1
    );
    // The latest State is kept.
    let last = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::State { state, .. } => Some(*state),
            _ => None,
        })
        .unwrap();
    assert_eq!(last, b.s.state());
}

/// A full queue refuses new requests (Busy) so that every answer has room.
#[test]
fn requests_are_busy_when_the_queue_is_full() {
    let mut options = Options::new(2);
    options.max_events = 3;
    let mut b = live(options);
    let g = b.ch[0].gain.ono();
    for _ in 0..3 {
        b.s.read(g, GAIN, b.now).unwrap();
    }
    assert_eq!(b.s.read(g, GAIN, b.now), Err(Error::Busy));
    b.pump();
    assert_eq!(
        b.events
            .iter()
            .filter(|e| matches!(e, Event::Answer { result: Ok(_), .. }))
            .count(),
        3
    );
    b.s.read(g, GAIN, b.now).unwrap();
}

/// A refused subscription is removed, so it can be made again and does
/// not count against the limit.
#[test]
fn a_refused_subscription_is_removed() {
    let mut b = live(Options::new(1));
    let nobody = 0x7FFF_0000;
    b.s.subscribe(nobody, PROPERTY_CHANGED, b.now).unwrap();
    b.pump();
    let refused = |b: &Bench| {
        b.events
            .iter()
            .filter(|e| {
                matches!(e, Event::Subscribed { emitter, result: Err(_), .. } if *emitter == nobody)
            })
            .count()
    };
    assert_eq!(refused(&b), 1, "{:?}", b.events);
    assert_eq!(b.s.subscriptions().count(), 0);
    // Again: sent again, refused again.
    b.s.subscribe(nobody, PROPERTY_CHANGED, b.now).unwrap();
    b.pump();
    assert_eq!(refused(&b), 2);
    assert_eq!(b.s.subscriptions().count(), 0);
}

/// The answer to a subscription unsubscribed before it came is not told.
#[test]
fn no_subscribed_after_an_unsubscribe() {
    let mut b = live(Options::new(1));
    let level = b.ch[0].level.ono();
    b.s.subscribe(level, PROPERTY_CHANGED, b.now).unwrap();
    b.s.unsubscribe(level, PROPERTY_CHANGED, b.now);
    b.pump();
    assert!(
        !b.events
            .iter()
            .any(|e| matches!(e, Event::Subscribed { .. })),
        "{:?}",
        b.events
    );
}

/// Unsubscribed and subscribed again before the first answer came: the
/// first answer is not taken for the second subscription's.
#[test]
fn a_stale_subscription_answer_is_ignored() {
    let mut b = live(Options::new(1));
    let level = b.ch[0].level.ono();
    b.s.subscribe(level, PROPERTY_CHANGED, b.now).unwrap();
    b.s.unsubscribe(level, PROPERTY_CHANGED, b.now);
    b.s.subscribe(level, PROPERTY_CHANGED, b.now).unwrap();
    b.pump();
    let subscribed = b
        .events
        .iter()
        .filter(|e| matches!(e, Event::Subscribed { .. }))
        .count();
    assert_eq!(subscribed, 1, "{:?}", b.events);
    // And the second subscription is the one in force.
    let from = b.events.len();
    b.dev.with(b.ch[0].level, |l, cx| l.set_reading(cx, -2.0));
    b.pump();
    assert!(b
        .since(from)
        .iter()
        .any(|e| matches!(e, Event::Notification(_))));
}

/// The mirror's slow re-read runs on the session's own deadlines, with no
/// keep-alives to call it: a change the device did not tell of (its
/// notifications were off before this session came) is found.
#[test]
fn a_change_not_told_is_found_on_the_sessions_deadlines() {
    use anyway_control_client::generated::calls::oca_subscription_manager as sm;
    let mut options = Options::new(1);
    options.limits.keep_alive_ms = 0;
    options.mirror.recheck_ms = 60_000;
    let (mut dev, ch) = amp("Bench");
    let other = dev.connect(0).unwrap().session;
    let mut conn = anyway_control_client::Connection::new(Default::default(), 0);
    conn.send(sm::disable_notifications(4), 0).unwrap();
    dev.receive(other, &conn.transmit(), 0);
    let mut b = Bench::with_device(options, dev, ch);
    assert!(b.until(5_000, |b| b.s.state() == State::Live));
    let gain = b.ch[0].gain;
    b.s.watch(gain.ono(), b.now);
    b.pump();
    b.dev.with(gain, |g, cx| g.set(cx, -12.0)).unwrap();
    let found = b.until(121_000, |b| {
        let object = b.s.mirror().object(gain.ono()).unwrap();
        object.property(GAIN).unwrap().state == ValueState::Current(Value::F32(-12.0))
    });
    assert!(found);
}
