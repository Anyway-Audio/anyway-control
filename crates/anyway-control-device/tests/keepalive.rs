// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Keep-alive, session timeouts and the per-session queue limit, driven
//! through `testing::Peer` and raw bytes.

use anyway_control_device::generated::*;
use anyway_control_device::testing::Peer;
use anyway_control_device::{impl_object, Context, Device, DeviceInfo, Limits};
use anyway_control_model::{
    oca_gain, oca_root, oca_subscription_manager as sm, OcaDB, OcaEvent, OcaEventID, OcaLockState,
    OcaNotificationDeliveryMode, OcaStatus,
};
use anyway_control_ocp1::{decode_pdu, encode_pdu, KeepAlive, Pdu};

const SUBSCRIPTION_MANAGER: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;

/// A gain whose `set_gain` raises `PropertyChanged` for property 4.1.
struct TestGain(f32);
impl OcaRoot for TestGain {}
impl OcaWorker for TestGain {}
impl OcaActuator for TestGain {}
impl OcaGain for TestGain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 12.0))
    }
    fn set_gain(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        self.0 = gain;
        cx.property_changed(oca_gain::PROP_GAIN, &gain);
        Ok(())
    }
}
impl_object!(TestGain, OcaGain, anyway_control_model::OCA_GAIN);

fn device_with(limits: Limits) -> Device {
    Device::new(DeviceInfo::default(), limits)
}

fn device() -> Device {
    device_with(Limits::default())
}

/// The bytes of the keep-alive PDU carrying `k`.
fn keep_alive_bytes(k: KeepAlive) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(&Pdu::KeepAlive(k), &mut out).unwrap();
    out
}

/// A keep-alive PDU of interval 0 in the seconds form, which `encode_pdu`
/// refuses to write.
const KEEP_ALIVE_ZERO: [u8; 12] = [0x3b, 0, 1, 0, 0, 0, 11, 4, 0, 1, 0, 0];

/// What the device queued for session `p`, as raw bytes.
fn queued(p: &Peer, dev: &mut Device) -> Vec<u8> {
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    out
}

/// 3.8 on event 1.1 of `ono`, delivery mode Normal, no destination.
fn subscribe(p: &mut Peer, dev: &mut Device, ono: u32) {
    let event = OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = p
        .call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
}

/// A command that changes nothing: `GetGain` would need a gain, so ask the
/// root block for its role.
fn ping(p: &mut Peer, dev: &mut Device) {
    let _: (String,) = p
        .call(
            dev,
            anyway_control_model::ROOT_BLOCK_ONO,
            anyway_control_model::oca_root::GET_ROLE,
            &(),
        )
        .unwrap();
}

#[test]
fn no_heartbeat_until_peer_sends_one() {
    let mut dev = device();
    let p = Peer::connect(&mut dev);
    assert_eq!(dev.next_timeout(), None);
    dev.handle_timeout(1_000_000_000);
    assert!(dev.is_open(p.session()));
    assert!(queued(&p, &mut dev).is_empty());
}

#[test]
fn device_sends_keepalive_after_one_silent_interval() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    assert!(p.keep_alive(&mut dev, KeepAlive::Seconds(2)).is_empty());
    assert_eq!(dev.next_timeout(), Some(2000));
    dev.handle_timeout(1999);
    assert!(queued(&p, &mut dev).is_empty());
    dev.handle_timeout(2000);
    assert_eq!(
        queued(&p, &mut dev),
        keep_alive_bytes(KeepAlive::Seconds(2))
    );
    // The next one is due one interval after that one.
    assert_eq!(dev.next_timeout(), Some(4000));

    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Millis(1500));
    assert_eq!(dev.next_timeout(), Some(1500));
    dev.handle_timeout(1500);
    assert_eq!(
        queued(&p, &mut dev),
        keep_alive_bytes(KeepAlive::Millis(1500))
    );
}

/// Anything the device queues counts as sending: a response pushes its own
/// keep-alive back.
#[test]
fn device_traffic_defers_its_keepalive() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    p.now = 800;
    ping(&mut p, &mut dev);
    assert_eq!(dev.next_timeout(), Some(1800));
    dev.handle_timeout(1000);
    assert!(queued(&p, &mut dev).is_empty());
}

/// Review Focus 3.
#[test]
fn three_missed_intervals_close_the_session() {
    let mut dev = device();
    let g = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, g.ono());
    assert_eq!(dev.subscriptions_held(p.session()), 1);
    let () = p
        .call(&mut dev, g.ono(), oca_root::SET_LOCK_NO_READ_WRITE, &())
        .unwrap();
    assert_eq!(
        dev.tree().lock(g.ono()),
        (OcaLockState::LockNoReadWrite, Some(p.session()))
    );
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    for t in [1000, 2000, 2999] {
        dev.handle_timeout(t);
        assert!(dev.is_open(p.session()), "closed at {t}");
    }
    // The device kept sending its own keep-alives meanwhile.
    let sent = queued(&p, &mut dev);
    let one = keep_alive_bytes(KeepAlive::Seconds(1));
    assert_eq!(sent, [one.clone(), one].concat());
    assert_eq!(dev.next_timeout(), Some(3000));
    dev.handle_timeout(3000);
    assert!(!dev.is_open(p.session()));
    assert_eq!(dev.subscriptions_held(p.session()), 0);
    // Its lock went with it.
    assert_eq!(dev.tree().lock(g.ono()), (OcaLockState::NoLock, None));
    dev.with(g, |t, cx| t.set_gain(cx, 1.0)).unwrap();
    assert!(queued(&p, &mut dev).is_empty());
    assert_eq!(dev.next_timeout(), None);
}

#[test]
fn activity_resets_the_clock() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    dev.handle_timeout(1000);
    dev.handle_timeout(2000);
    p.now = 2500;
    ping(&mut p, &mut dev);
    dev.handle_timeout(3000);
    dev.handle_timeout(5499);
    assert!(dev.is_open(p.session()));
    dev.handle_timeout(5500);
    assert!(!dev.is_open(p.session()));
}

/// Any PDU counts, a keep-alive included, and one the device ignores.
#[test]
fn any_received_pdu_is_activity() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    p.now = 2000;
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    dev.handle_timeout(4999);
    assert!(dev.is_open(p.session()));
    // A response from the controller is ignored, but is activity.
    p.now = 4999;
    let mut response = Vec::new();
    let one = anyway_control_ocp1::Response {
        handle: 1,
        status: 0,
        param_count: 0,
        params: &[],
    };
    encode_pdu(&Pdu::Responses(vec![one]), &mut response).unwrap();
    p.send_raw(&mut dev, &response);
    dev.handle_timeout(7998);
    assert!(dev.is_open(p.session()));
    dev.handle_timeout(7999);
    assert!(!dev.is_open(p.session()));
}

/// Review Focus 1.
#[test]
fn slow_reader_is_dropped_others_live() {
    let mut dev = device_with({
        let mut limits = Limits::default();
        limits.max_queued_bytes = 4096;
        limits
    });
    let g = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut a, &mut dev, g.ono());
    subscribe(&mut b, &mut dev, g.ono());
    let mut received = 0;
    for i in 0..1000 {
        dev.with(g, |t, cx| t.set_gain(cx, i as f32)).unwrap();
        b.poll(&mut dev);
        received += b.take_notifications().len();
    }
    assert!(!dev.is_open(a.session()));
    assert!(dev.is_open(b.session()));
    assert_eq!(received, 1000);
    assert_eq!(dev.subscriptions_held(a.session()), 0);
    // Nothing is held for A: its queue went with it.
    assert!(queued(&a, &mut dev).is_empty());
    assert!(a.poll(&mut dev).is_empty());
    assert!(a.take_notifications().is_empty());
}

/// The device's keep-alives count towards `max_queued_bytes` too.
#[test]
fn keepalives_to_a_silent_reader_fill_its_queue() {
    let mut dev = device_with({
        let mut limits = Limits::default();
        limits.max_queued_bytes = 40;
        limits
    });
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Millis(10));
    // Each is 14 bytes: two fit in 40, the third does not. The peer keeps
    // talking, so only the queue can close the session.
    for t in [10, 20] {
        p.now = t;
        dev.handle_timeout(t);
        dev.receive(p.session(), &keep_alive_bytes(KeepAlive::Millis(10)), t);
        assert!(dev.is_open(p.session()));
    }
    dev.handle_timeout(30);
    assert!(!dev.is_open(p.session()));
}

#[test]
fn interval_zero_turns_heartbeat_off() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    assert_eq!(dev.next_timeout(), Some(1000));
    p.now = 500;
    assert!(p.send_raw(&mut dev, &KEEP_ALIVE_ZERO).is_empty());
    assert!(dev.is_open(p.session()));
    assert_eq!(dev.next_timeout(), None);
    dev.handle_timeout(1_000_000);
    assert!(dev.is_open(p.session()));
    assert!(queued(&p, &mut dev).is_empty());
    // Zero in the millisecond form too; a later keep-alive turns it back on.
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    assert_eq!(dev.next_timeout(), Some(1000));
    let zero_ms = [0x3b, 0, 1, 0, 0, 0, 13, 4, 0, 1, 0, 0, 0, 0];
    p.send_raw(&mut dev, &zero_ms);
    assert!(dev.is_open(p.session()));
    assert_eq!(dev.next_timeout(), None);
}

/// A malformed keep-alive still closes the session.
#[test]
fn malformed_keepalive_closes_the_session() {
    let mut dev = device();
    let p = Peer::connect(&mut dev);
    // Three bytes of interval: neither form.
    dev.receive(p.session(), &[0x3b, 0, 1, 0, 0, 0, 12, 4, 0, 1, 0, 0, 0], 0);
    assert!(!dev.is_open(p.session()));
    // Interval zero, but protocol version 0, which does not decode.
    let p = Peer::connect(&mut dev);
    dev.receive(p.session(), &[0x3b, 0, 0, 0, 0, 0, 11, 4, 0, 1, 0, 0], 0);
    assert!(!dev.is_open(p.session()));
}

/// Peer-supplied intervals at their largest, near the end of time: no
/// overflow, and a deadline past `u64::MAX` never falls due.
#[test]
fn huge_intervals_near_the_end_of_time_do_not_overflow() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.now = u64::MAX - 5;
    p.keep_alive(&mut dev, KeepAlive::Millis(u32::MAX));
    // Nothing has been sent since t=0, so a keep-alive is due already.
    assert_eq!(dev.next_timeout(), Some(u64::from(u32::MAX)));
    dev.handle_timeout(u64::MAX);
    assert_eq!(
        queued(&p, &mut dev),
        keep_alive_bytes(KeepAlive::Millis(u32::MAX))
    );
    assert!(dev.is_open(p.session()));
    assert_eq!(dev.next_timeout(), None);
    dev.handle_timeout(u64::MAX);
    assert!(dev.is_open(p.session()));
    assert!(queued(&p, &mut dev).is_empty());

    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.now = u64::MAX;
    p.keep_alive(&mut dev, KeepAlive::Seconds(u16::MAX));
    dev.handle_timeout(u64::MAX);
    assert!(dev.is_open(p.session()));
}

/// A time earlier than one given before counts as no time passed.
#[test]
fn time_going_backwards_is_no_time_passed() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    p.now = 2500;
    ping(&mut p, &mut dev);
    // Received at "t=10": taken as t=2500, so the deadline stays 5500.
    p.now = 10;
    ping(&mut p, &mut dev);
    dev.handle_timeout(0);
    assert!(dev.is_open(p.session()));
    assert!(queued(&p, &mut dev).is_empty());
    dev.handle_timeout(5499);
    assert!(dev.is_open(p.session()));
    dev.handle_timeout(100);
    assert!(dev.is_open(p.session()));
    dev.handle_timeout(5500);
    assert!(!dev.is_open(p.session()));
    // A session opened at an earlier time is stamped with the latest one.
    let mut q = Peer::connect(&mut dev);
    q.now = 5500;
    q.keep_alive(&mut dev, KeepAlive::Seconds(1));
    assert_eq!(dev.next_timeout(), Some(6500));
}

#[test]
fn keepalive_rules_are_provisional() {
    let p = anyway_control_device::PROVISIONAL;
    for needle in [
        "interval 0",
        "three",
        "earlier",
        "u64::MAX",
        "keep-alive of its own",
        "in the form",
        "keep-alives count towards max_queued_bytes",
        "latest keep-alive sets the interval",
    ] {
        assert!(p.iter().any(|r| r.contains(needle)), "{needle}: {p:#?}");
    }
}

/// The device's keep-alive decodes as one.
#[test]
fn device_keepalive_decodes() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(3));
    dev.handle_timeout(3000);
    let pdus = p.poll(&mut dev);
    assert_eq!(pdus.len(), 1);
    assert_eq!(
        decode_pdu(&pdus[0]).unwrap().pdu,
        Pdu::KeepAlive(KeepAlive::Seconds(3))
    );
}

/// AES70-3-2024 6.2.1.2: a PDU holds at least one message. A command PDU of
/// none is malformed: the session closes, and no response PDU is queued.
#[test]
fn a_command_pdu_of_no_messages_closes_the_session_with_no_response() {
    for kind in [0u8, 1] {
        let mut dev = device();
        let p = Peer::connect(&mut dev);
        dev.receive(p.session(), &[0x3b, 0, 1, 0, 0, 0, 9, kind, 0, 0], 0);
        assert!(!dev.is_open(p.session()), "type {kind}");
        assert!(queued(&p, &mut dev).is_empty(), "type {kind}");
    }
}

/// The device says why a session closed when it was for malformed OCP.1
/// data, once: the WebSocket layer closes such a connection with 1007.
#[test]
fn a_session_closed_for_a_malformed_pdu_is_reported_once() {
    let mut dev = device();
    // Bytes that do not frame.
    let p = Peer::connect(&mut dev);
    dev.receive(p.session(), &[0u8; 16], 0);
    assert!(!dev.is_open(p.session()));
    assert!(dev.take_bad_pdu(p.session()));
    assert!(!dev.take_bad_pdu(p.session()));
    // A PDU that frames but does not decode (no messages).
    let p = Peer::connect(&mut dev);
    dev.receive(p.session(), &[0x3b, 0, 1, 0, 0, 0, 9, 1, 0, 0], 0);
    assert!(dev.take_bad_pdu(p.session()));
    // Other ends are not malformed data.
    let p = Peer::connect(&mut dev);
    dev.disconnect(p.session());
    assert!(!dev.take_bad_pdu(p.session()));
    let p = Peer::connect(&mut dev);
    assert!(!dev.take_bad_pdu(p.session()));
}

/// A host that reports its reads (`Device::read_empty`) has silence judged
/// by them: a session past its deadline is closed only once a read of its
/// own connection, begun after the deadline, found nothing. Before it, the
/// device keeps it (what the controller sent may be waiting in its socket
/// unread); a read that found nothing before the deadline does not count; a
/// PDU read in between moves the deadline.
#[test]
fn silence_is_shown_by_a_read_that_found_nothing_after_the_deadline() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    dev.read_empty(p.session(), 500);
    // Due at 3000; the clock is past it, and the last empty read was before.
    dev.handle_timeout(4000);
    assert!(dev.is_open(p.session()));
    // Still due, and still not shown: the next turn is asked for at once.
    assert_eq!(dev.next_timeout(), Some(3000));
    dev.handle_timeout(5000);
    assert!(dev.is_open(p.session()));
    // A read begun before the deadline found nothing: not enough.
    dev.read_empty(p.session(), 2999);
    dev.handle_timeout(5000);
    assert!(dev.is_open(p.session()));
    // One begun at the deadline did.
    dev.read_empty(p.session(), 3000);
    dev.handle_timeout(5000);
    assert!(!dev.is_open(p.session()));

    // A PDU read after that empty read moves the deadline: kept.
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    dev.read_empty(p.session(), 3500);
    p.now = 3600;
    ping(&mut p, &mut dev);
    dev.handle_timeout(4000);
    assert!(dev.is_open(p.session()));
}

/// A host that never reports its reads has silence judged by the clock
/// alone, as before.
#[test]
fn without_reported_reads_silence_is_judged_by_the_clock() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    p.keep_alive(&mut dev, KeepAlive::Seconds(1));
    dev.handle_timeout(3000);
    assert!(!dev.is_open(p.session()));
}
