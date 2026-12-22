// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Exception notifications (AES70-3-2024 6.2.4.7; AES70-1-2024 9.2.3): the
//! device announces the end of a subscription that the controller did not
//! cancel. The tests are named for the rows of the conformance audit: R26
//! and R27 (AES70-3), M27 (AES70-1).

#![allow(deprecated)]

use anyway_control_device::generated::*;
use anyway_control_device::testing::Peer;
use anyway_control_device::{
    impl_object, Context, Datagram, Device, DeviceInfo, Grant, Limits, Principal, Role, SessionId,
    Via,
};
use anyway_control_model::{
    oca_gain, oca_subscription_manager as sm, EventId, OcaDB, OcaEvent, OcaEventID, OcaMethod,
    OcaMethodID, OcaNotificationDeliveryMode, OcaPropertyID, OcaStatus,
};
use anyway_control_ocp1::{decode_pdu, Decode, ExceptionData, Framer, KeepAlive, Pdu, Reader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

const SUBSCRIPTION_MANAGER: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
const NORMAL: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Normal;
const LIGHTWEIGHT: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Lightweight;
const EVENT_1_1: EventId = EventId { level: 1, index: 1 };

/// The subscriber's address in these tests (documentation range).
const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 50_123);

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

/// A device of three seats that sends datagrams and evicts at once,
/// holding two gains.
fn device_with(mut limits: Limits) -> (Device, u32, u32) {
    limits.max_sessions = 3;
    limits.min_idle_evict_ms = 0;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    dev.set_lightweight(true);
    let g = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let h = dev.add(dev.root(), "trim", TestGain(0.0)).unwrap();
    (dev, g.ono(), h.ono())
}

fn device() -> (Device, u32, u32) {
    device_with(Limits::default())
}

fn connect(dev: &mut Device) -> Peer {
    let grant = Grant::new(Principal::anonymous(), Role::Admin, Via::Tcp).with_peer(PEER);
    Peer::connect_as(dev, grant)
}

fn changed(ono: u32) -> OcaEvent {
    OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    }
}

/// 3.8 on event 1.1 of `ono`: Normal delivery.
fn add2(p: &mut Peer, dev: &mut Device, ono: u32) {
    let () = p
        .call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(changed(ono), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
}

/// 3.8 on event 1.1 of `ono`: Lightweight delivery to the subscriber's
/// address at `port`.
fn add2_lightweight(p: &mut Peer, dev: &mut Device, ono: u32, port: u16) {
    let mut to = vec![0, 0];
    to.extend_from_slice(&port.to_be_bytes());
    let () = p
        .call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(changed(ono), LIGHTWEIGHT, to),
        )
        .unwrap();
}

/// 3.1 on event 1.1 of `ono`: an old-style subscription.
fn add1(p: &mut Peer, dev: &mut Device, ono: u32) {
    let subscriber = OcaMethod {
        o_no: 55,
        method_id: OcaMethodID {
            def_level: 1,
            method_index: 1,
        },
    };
    let () = p
        .call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION,
            &(
                changed(ono),
                subscriber,
                Vec::<u8>::new(),
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
}

/// The session's last words, as the transport takes them.
fn last_words(dev: &mut Device, s: SessionId) -> Vec<u8> {
    let mut out = Vec::new();
    let any = dev.take_last_words(s, &mut out);
    assert_eq!(any, !out.is_empty());
    out
}

/// The (emitter, event, exception data) of every notification in the
/// stream `bytes`, each of which must be an Exception notification in a
/// well-formed PDU.
fn exceptions(bytes: &[u8]) -> Vec<(u32, EventId, ExceptionData)> {
    let mut framer = Framer::new(1 << 16);
    framer.push(bytes);
    let mut all = Vec::new();
    while let Some(pdu) = framer.next_pdu().unwrap() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("not a new-style notification PDU");
        };
        assert!(!ns.is_empty());
        for n in ns {
            assert!(n.exception, "an Event notification among the last words");
            let mut r = Reader::new(n.data);
            let data = ExceptionData::decode(&mut r).unwrap();
            assert_eq!(r.remaining(), 0, "bytes after the exception data");
            all.push((n.emitter, n.event, data));
        }
    }
    all
}

fn datagrams(dev: &mut Device) -> Vec<Datagram> {
    let mut out = Vec::new();
    dev.take_datagrams(&mut out);
    out
}

/// What every Exception notification of this device says: the device
/// cancelled the subscription, it may be made again, no data.
fn cancelled() -> ExceptionData {
    ExceptionData {
        kind: ExceptionData::CANCELLED_BY_DEVICE,
        try_again: true,
        data: Vec::new(),
    }
}

/// Fills the table: the session silent longest, `a`, is evicted.
fn evict(dev: &mut Device, a: &Peer) -> Vec<Peer> {
    let mut others = Vec::new();
    while dev.is_open(a.session()) {
        others.push(connect(dev));
        assert!(others.len() <= 3, "nobody was evicted");
    }
    others
}

/// R26 (AES70-3-2024 6.2.4.7): a session the device evicts for a newcomer
/// is sent an Exception notification for each subscription it held, since
/// none of them was cancelled by the controller.
#[test]
fn r26_an_evicted_session_is_sent_an_exception_for_each_subscription() {
    let (mut dev, g, h) = device();
    let mut a = connect(&mut dev);
    add2(&mut a, &mut dev, g);
    add2(&mut a, &mut dev, h);
    a.poll(&mut dev);
    assert!(last_words(&mut dev, a.session()).is_empty(), "still open");

    let _others = evict(&mut dev, &a);
    let got = exceptions(&last_words(&mut dev, a.session()));
    assert_eq!(
        got,
        vec![(g, EVENT_1_1, cancelled()), (h, EVENT_1_1, cancelled())]
    );
    // Taken once.
    assert!(last_words(&mut dev, a.session()).is_empty());
}

/// R26: so is a session closed for silence past its heartbeat, for
/// malformed data, and for a queue it does not read.
#[test]
fn r26_every_end_by_the_device_sends_the_exception() {
    #[derive(Clone, Copy, Debug)]
    enum End {
        Timeout,
        BadBytes,
        Overflow,
    }
    for end in [End::Timeout, End::BadBytes, End::Overflow] {
        let mut limits = Limits::default();
        if matches!(end, End::Overflow) {
            limits.max_queued_bytes = 200;
        }
        let (mut dev, g, _) = device_with(limits);
        let mut a = connect(&mut dev);
        let mut b = connect(&mut dev);
        add2(&mut a, &mut dev, g);
        a.poll(&mut dev);
        match end {
            End::Timeout => {
                a.keep_alive(&mut dev, KeepAlive::Seconds(1));
                dev.handle_timeout(3000);
            }
            End::BadBytes => {
                a.send_raw(
                    &mut dev,
                    &[0x3b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
                );
            }
            End::Overflow => {
                // Notifications `a` does not read, past its queue's limit.
                for i in 0..40 {
                    let () = b
                        .call(&mut dev, g, oca_gain::SET_GAIN, &(i as f32 / 10.0,))
                        .unwrap();
                }
            }
        }
        assert!(!dev.is_open(a.session()), "{end:?}: still open");
        let got = exceptions(&last_words(&mut dev, a.session()));
        assert_eq!(got, vec![(g, EVENT_1_1, cancelled())], "{end:?}");
    }
}

/// R26 and M27 (AES70-1-2024 9.2.3): a controller that cancels its
/// subscription, or closes its own connection, is not sent one over that
/// connection: the first is the explicit cancellation, and after the
/// second there is nowhere to send it.
#[test]
fn r26_no_exception_for_a_cancelled_subscription_or_a_connection_that_is_gone() {
    let (mut dev, g, h) = device();
    let mut a = connect(&mut dev);
    add2(&mut a, &mut dev, g);
    add2(&mut a, &mut dev, h);
    let () = a
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION2,
            &(changed(g), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    a.poll(&mut dev);
    assert!(a.take_notifications().is_empty(), "cancelling is silent");

    // The transport reports the connection gone.
    dev.disconnect(a.session());
    assert!(last_words(&mut dev, a.session()).is_empty());

    // Evicted with only the cancelled one gone: only `h` is announced.
    let mut b = connect(&mut dev);
    add2(&mut b, &mut dev, g);
    add2(&mut b, &mut dev, h);
    let () = b
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION2,
            &(changed(g), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    let _others = evict(&mut dev, &b);
    assert_eq!(
        exceptions(&last_words(&mut dev, b.session())),
        vec![(h, EVENT_1_1, cancelled())]
    );
}

/// M27 (AES70-1-2024 9.2.3, "deleted for any reason"): a Lightweight
/// subscription does not go by the session's connection, so its Exception
/// notification is sent, to its destination, however the session ended:
/// also when the controller's connection is simply gone.
#[test]
fn m27_a_lightweight_subscription_ends_with_an_exception_datagram_however_the_session_ended() {
    for by_device in [false, true] {
        let (mut dev, g, h) = device();
        let mut a = connect(&mut dev);
        add2_lightweight(&mut a, &mut dev, g, 40_000);
        add2(&mut a, &mut dev, h);
        a.poll(&mut dev);
        assert!(datagrams(&mut dev).is_empty());
        if by_device {
            let _others = evict(&mut dev, &a);
        } else {
            dev.disconnect(a.session());
        }
        let got = datagrams(&mut dev);
        assert_eq!(got.len(), 1, "one datagram for the one destination");
        assert_eq!(got[0].to, SocketAddr::new(PEER.ip(), 40_000));
        assert_eq!(got[0].session, a.session());
        assert_eq!(
            exceptions(&got[0].bytes),
            vec![(g, EVENT_1_1, cancelled())],
            "by_device {by_device}"
        );
        // The Normal one goes by the connection, when there still is one.
        let stream = exceptions(&last_words(&mut dev, a.session()));
        if by_device {
            assert_eq!(stream, vec![(h, EVENT_1_1, cancelled())]);
        } else {
            assert!(stream.is_empty());
        }
    }
}

/// M27: an event is announced once however many subscriptions to it end
/// (property filters), and an old-style subscription, which has no
/// Exception form (AES70-3-2024 Annex C), ends unannounced.
#[test]
fn m27_one_exception_an_event_and_none_for_the_old_style() {
    let (mut dev, g, h) = device();
    let mut a = connect(&mut dev);
    add2(&mut a, &mut dev, g);
    for index in 1..=3 {
        let property = OcaPropertyID {
            def_level: 4,
            property_index: index,
        };
        let () = a
            .call(
                &mut dev,
                SUBSCRIPTION_MANAGER,
                sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
                &(g, property, NORMAL, Vec::<u8>::new()),
            )
            .unwrap();
    }
    add1(&mut a, &mut dev, h);
    let _others = evict(&mut dev, &a);
    assert_eq!(
        exceptions(&last_words(&mut dev, a.session())),
        vec![(g, EVENT_1_1, cancelled())]
    );
}

/// R27 (AES70-3-2024 6.2.4.7): the bytes of an Exception notification.
/// Its data is `Ocp1Notification2ExceptionData`: the exception type, then
/// TryAgain, then a blob. The type is written in one byte, as the two
/// other enumerations of AES70-3 are (Provisional: the standard does not
/// state its width).
#[test]
fn r27_the_bytes_of_an_exception_notification() {
    let (mut dev, g, _) = device();
    let mut a = connect(&mut dev);
    add2(&mut a, &mut dev, g);
    let _others = evict(&mut dev, &a);
    let bytes = last_words(&mut dev, a.session());
    let g = g.to_be_bytes();
    #[rustfmt::skip]
    let expected = [
        0x3b,                   // sync
        0x00, 0x01,             // protocol version 1
        0x00, 0x00, 0x00, 0x1a, // PDU size: 26, the sync byte not counted
        0x05,                   // PDU type: Ntf2
        0x00, 0x01,             // one message
        0x00, 0x00, 0x00, 0x11, // notification size: 17
        g[0], g[1], g[2], g[3], // emitter
        0x00, 0x01, 0x00, 0x01, // event 1.1
        0x01,                   // notification type: Exception
        0x01,                   // exception type: CancelledByDevice
        0x01,                   // TryAgain: true
        0x00, 0x00,             // blob: empty
    ];
    assert_eq!(bytes, expected);
}

/// R26: what waits for a transport that never asks is bounded: by the
/// session limit in number and by the queue limit in bytes; and a new
/// session that gets an ended one's number does not get its last words.
#[test]
fn r26_last_words_are_bounded_and_never_another_sessions() {
    let (mut dev, g, _) = device();
    let mut ended = Vec::new();
    for _ in 0..10 {
        let mut a = connect(&mut dev);
        add2(&mut a, &mut dev, g);
        let s = a.session();
        // `a` is the session silent longest: the next ones take its seat.
        let _others = evict(&mut dev, &a);
        for o in _others {
            dev.disconnect(o.session());
        }
        ended.push(s);
    }
    let kept = ended
        .iter()
        .filter(|&&s| !dev.is_open(s) && !last_words(&mut dev, s).is_empty())
        .count();
    assert!(kept <= 3, "{kept} kept with 3 seats");

    // A queue limit smaller than one session's exceptions keeps none.
    let mut limits = Limits::default();
    limits.max_queued_bytes = 200;
    let (mut dev, g, h) = device_with(limits);
    let mut a = connect(&mut dev);
    add2(&mut a, &mut dev, g);
    add2(&mut a, &mut dev, h);
    a.poll(&mut dev);
    let _others = evict(&mut dev, &a);
    assert!(last_words(&mut dev, a.session()).len() <= 200);

    // A number used again starts with nothing.
    let (mut dev, g, _) = device();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..40 {
        let mut a = connect(&mut dev);
        assert!(
            last_words(&mut dev, a.session()).is_empty(),
            "a new session has last words"
        );
        seen.insert(a.session());
        add2(&mut a, &mut dev, g);
        let others = evict(&mut dev, &a);
        for o in others {
            dev.disconnect(o.session());
        }
    }
}
