// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Subscriptions and notifications, both styles, driven through
//! `testing::Peer` and raw bytes.

#![allow(deprecated)]

use anyway_control_device::controls::{Gain, StringActuator};
use anyway_control_device::generated::*;
use anyway_control_device::testing::Peer;
use anyway_control_device::{impl_object, Context, Device, DeviceInfo, Handle, Limits};
use anyway_control_model::{
    oca_gain, oca_string_actuator, oca_subscription_manager as sm, oca_worker, EventId, MethodId,
    OcaDB, OcaEvent, OcaEventID, OcaMethod, OcaMethodID, OcaNotificationDeliveryMode,
    OcaPropertyID, OcaStatus, PropertyId, TypeDesc,
};
use anyway_control_ocp1::{
    decode_pdu, encode_pdu, Command, Framer, Params, Pdu, PropertyChangedRaw, Value,
};

const SUBSCRIPTION_MANAGER: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
const NORMAL: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Normal;
const LIGHTWEIGHT: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Lightweight;
const LABEL: PropertyId = PropertyId { level: 2, index: 3 };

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

fn info() -> DeviceInfo {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.name = "Amp 1".into();
    info
}

/// A device holding one `TestGain` (object 4096).
fn device_with(limits: Limits) -> (Device, u32) {
    let mut dev = Device::new(info(), limits);
    let g = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    (dev, g.ono())
}

fn device() -> (Device, u32) {
    device_with(Limits::default())
}

/// Event 1.1 (`PropertyChanged`) of object `ono`.
fn changed(ono: u32) -> OcaEvent {
    OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    }
}

fn prop(id: PropertyId) -> OcaPropertyID {
    OcaPropertyID {
        def_level: id.level,
        property_index: id.index,
    }
}

fn subscriber() -> OcaMethod {
    OcaMethod {
        o_no: 55,
        method_id: OcaMethodID {
            def_level: 1,
            method_index: 1,
        },
    }
}

/// 3.8 on event 1.1 of `ono`, delivery mode Normal, no destination.
fn add2(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(
        dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_SUBSCRIPTION2,
        &(changed(ono), NORMAL, Vec::<u8>::new()),
    )
}

/// 3.1 on event 1.1 of `ono` for subscriber 55 / 1.1 with `context`.
fn add1(p: &mut Peer, dev: &mut Device, ono: u32, context: &[u8]) -> Result<(), OcaStatus> {
    p.call(
        dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_SUBSCRIPTION,
        &(
            changed(ono),
            subscriber(),
            context.to_vec(),
            NORMAL,
            Vec::<u8>::new(),
        ),
    )
}

fn set_gain(p: &mut Peer, dev: &mut Device, g: u32, value: f32) {
    let () = p.call(dev, g, oca_gain::SET_GAIN, &(value,)).unwrap();
}

/// What session `p` has been sent since it last looked: its responses are
/// discarded, its notifications returned.
fn notifications(p: &mut Peer, dev: &mut Device) -> Vec<Vec<u8>> {
    p.poll(dev);
    p.take_notifications()
}

/// The (emitter, event, data) of every new-style notification in `pdus`.
fn new_style(pdus: &[Vec<u8>]) -> Vec<(u32, EventId, Vec<u8>)> {
    let mut all = Vec::new();
    for pdu in pdus {
        if let Pdu::Notifications2(ns) = decode_pdu(pdu).unwrap().pdu {
            for n in ns {
                assert!(!n.exception);
                all.push((n.emitter, n.event, n.data.to_vec()));
            }
        }
    }
    all
}

/// How many old-style notification messages `pdus` hold.
fn old_style_count(pdus: &[Vec<u8>]) -> usize {
    pdus.iter()
        .map(|pdu| match decode_pdu(pdu).unwrap().pdu {
            Pdu::Notifications1(ns) => ns.len(),
            _ => 0,
        })
        .sum()
}

const EVENT_1_1: EventId = EventId { level: 1, index: 1 };

#[test]
fn new_style_notification_bytes() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, g).unwrap();

    // Set the gain by hand, to see the order of everything queued.
    let mut buf = Vec::new();
    let cmd = Command::with_params(77, g, oca_gain::SET_GAIN, &(3.0f32,), &mut buf).unwrap();
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages: vec![cmd],
        },
        &mut pdu,
    )
    .unwrap();
    dev.receive(p.session(), &pdu, 0);
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    let mut framer = Framer::default();
    framer.push(&out);
    let mut pdus = Vec::new();
    while let Some(pdu) = framer.next_pdu().unwrap() {
        pdus.push(pdu);
    }
    assert_eq!(pdus.len(), 2, "a response, then a notification");
    let Pdu::Responses(rs) = decode_pdu(&pdus[0]).unwrap().pdu else {
        panic!("the response comes first")
    };
    assert_eq!((rs[0].handle, rs[0].status), (77, OcaStatus::OK as u8));

    let Pdu::Notifications2(ns) = decode_pdu(&pdus[1]).unwrap().pdu else {
        panic!("then a type-5 notification")
    };
    assert_eq!(ns.len(), 1);
    assert_eq!((ns[0].emitter, ns[0].event), (g, EVENT_1_1));
    assert!(!ns[0].exception);
    let data = PropertyChangedRaw::parse(ns[0].data).unwrap();
    assert_eq!(data.property, PropertyId { level: 4, index: 1 });
    assert_eq!(data.value_with(&TypeDesc::F32).unwrap(), Value::F32(3.0));
    assert_eq!(data.change_type, 1);

    #[rustfmt::skip]
    let want: &[u8] = &[
        0x3B, 0, 1, 0, 0, 0, 0x1F, 5, 0, 1,     // header: size 31, notification (new), 1 message
        0, 0, 0, 0x16,                          // size 22
        0, 0, 0x10, 0, 0, 1, 0, 1,              // emitter 4096, event 1.1
        0,                                      // an event, not an exception
        0, 4, 0, 1, 0x40, 0x40, 0, 0, 1,        // property 4.1, 3.0, CurrentChanged
    ];
    assert_eq!(pdus[1], want);
}

#[test]
fn old_style_notification_carries_context() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    add1(&mut p, &mut dev, g, &[1, 2, 3]).unwrap();
    set_gain(&mut p, &mut dev, g, -6.0);
    let got = p.take_notifications();
    assert_eq!(got.len(), 1);
    let Pdu::Notifications1(ns) = decode_pdu(&got[0]).unwrap().pdu else {
        panic!("a type-2 notification")
    };
    assert_eq!(ns.len(), 1);
    let n = &ns[0];
    assert_eq!(n.target, 55);
    assert_eq!(n.method, MethodId { level: 1, index: 1 });
    assert_eq!(n.param_count, 2);
    assert_eq!(n.context, [1, 2, 3]);
    assert_eq!((n.emitter, n.event), (g, EVENT_1_1));
    let data = PropertyChangedRaw::parse(n.data).unwrap();
    assert_eq!(data.property, oca_gain::PROP_GAIN);
    assert_eq!(data.value_as::<f32>().unwrap(), -6.0);

    // The layout of the old-form notification (AES70-3-2024 6.2.4,
    // type 2): size, target, method ID, parameter count, context
    // (u16 length + bytes), event (emitter, level, index), event data.
    #[rustfmt::skip]
    let want: &[u8] = &[
        0x3B, 0, 1, 0, 0, 0, 0x2C, 2, 0, 1,     // header: size 44, notification (old), 1 message
        0, 0, 0, 0x23,                          // size 35
        0, 0, 0, 55,                            // target: the subscriber, object 55
        0, 1, 0, 1,                             // its method 1.1
        2,                                      // parameter count
        0, 3, 1, 2, 3,                          // context: 3 bytes
        0, 0, 0x10, 0, 0, 1, 0, 1,              // emitter 4096, event 1.1
        0, 4, 0, 1, 0xC0, 0xC0, 0, 0, 1,        // property 4.1, -6.0, CurrentChanged
    ];
    assert_eq!(got[0], want);
}

#[test]
fn both_styles_both_delivered() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    add1(&mut p, &mut dev, g, &[]).unwrap();
    add2(&mut p, &mut dev, g).unwrap();
    set_gain(&mut p, &mut dev, g, 1.0);
    let got = p.take_notifications();
    assert_eq!(new_style(&got).len(), 1);
    assert_eq!(old_style_count(&got), 1);
}

#[test]
fn duplicate_subscription_delivers_once() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, g).unwrap();
    add2(&mut p, &mut dev, g).unwrap();
    add1(&mut p, &mut dev, g, &[9]).unwrap();
    add1(&mut p, &mut dev, g, &[9]).unwrap();
    set_gain(&mut p, &mut dev, g, 1.0);
    let got = p.take_notifications();
    assert_eq!(new_style(&got).len(), 1);
    assert_eq!(old_style_count(&got), 1);
}

#[test]
fn other_session_is_notified_and_unsubscribed_is_not() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let mut c = Peer::connect(&mut dev);
    add2(&mut a, &mut dev, g).unwrap();
    add2(&mut b, &mut dev, g).unwrap();
    set_gain(&mut c, &mut dev, g, 2.0);
    assert!(c.take_notifications().is_empty());
    assert!(c.poll(&mut dev).is_empty(), "C got only its response");
    for p in [&mut a, &mut b] {
        let got = new_style(&notifications(p, &mut dev));
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].0, got[0].1), (g, EVENT_1_1));
    }
}

#[test]
fn local_change_notifies() {
    let (mut dev, g) = device();
    let handle = dev.add(dev.root(), "second", TestGain(0.0)).unwrap();
    // No sessions at all: nothing to do.
    dev.with(handle, |t, cx| t.set_gain(cx, -20.0)).unwrap();

    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, handle.ono()).unwrap();
    add2(&mut p, &mut dev, g).unwrap();
    dev.with(handle, |t, cx| t.set_gain(cx, -20.0)).unwrap();
    let got = new_style(&notifications(&mut p, &mut dev));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, handle.ono());
    let data = PropertyChangedRaw::parse(&got[0].2).unwrap();
    assert_eq!(data.value_as::<f32>().unwrap(), -20.0);
}

#[test]
fn property_filter() {
    let (mut dev, g) = device();
    let mut on_gain = Peer::connect(&mut dev);
    let mut on_label = Peer::connect(&mut dev);
    let () = on_gain
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
            &(g, prop(oca_gain::PROP_GAIN), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    let () = on_label
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
            &(g, prop(LABEL), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    set_gain(&mut on_gain, &mut dev, g, 4.0);
    assert_eq!(new_style(&on_gain.take_notifications()).len(), 1);
    assert!(notifications(&mut on_label, &mut dev).is_empty());

    // The old form (3.5) filters the same way and carries its context.
    let () = on_label
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION,
            &(
                g,
                prop(oca_gain::PROP_GAIN),
                subscriber(),
                vec![7u8],
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    set_gain(&mut on_gain, &mut dev, g, 5.0);
    assert_eq!(new_style(&on_gain.take_notifications()).len(), 1);
    assert_eq!(old_style_count(&notifications(&mut on_label, &mut dev)), 1);

    // Removing the property subscriptions stops them.
    let () = on_gain
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_PROPERTY_CHANGE_SUBSCRIPTION2,
            &(g, prop(oca_gain::PROP_GAIN), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    let () = on_label
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_PROPERTY_CHANGE_SUBSCRIPTION,
            &(g, prop(oca_gain::PROP_GAIN), subscriber()),
        )
        .unwrap();
    set_gain(&mut on_gain, &mut dev, g, 6.0);
    assert!(on_gain.take_notifications().is_empty());
    assert!(notifications(&mut on_label, &mut dev).is_empty());
}

#[test]
fn disable_and_reenable() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    add2(&mut a, &mut dev, g).unwrap();
    add2(&mut b, &mut dev, g).unwrap();
    let () = a
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::DISABLE_NOTIFICATIONS,
            &(),
        )
        .unwrap();
    set_gain(&mut a, &mut dev, g, 1.0);
    assert!(a.take_notifications().is_empty(), "A disabled its own");
    assert!(notifications(&mut b, &mut dev).is_empty(), "and B's");

    let () = a
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::RE_ENABLE_NOTIFICATIONS,
            &(),
        )
        .unwrap();
    set_gain(&mut a, &mut dev, g, 2.0);
    let got = new_style(&a.take_notifications());
    assert_eq!(got.len(), 1);
    let data = PropertyChangedRaw::parse(&got[0].2).unwrap();
    assert_eq!(data.value_as::<f32>().unwrap(), 2.0);
    assert_eq!(new_style(&notifications(&mut b, &mut dev)).len(), 1);
}

const NOTIFICATIONS_DISABLED: EventId = EventId { level: 3, index: 1 };
const SYNCHRONIZE_STATE: EventId = EventId { level: 3, index: 2 };

fn disable(p: &mut Peer, dev: &mut Device) {
    let () = p
        .call(dev, SUBSCRIPTION_MANAGER, sm::DISABLE_NOTIFICATIONS, &())
        .unwrap();
}

fn re_enable(p: &mut Peer, dev: &mut Device) {
    let () = p
        .call(dev, SUBSCRIPTION_MANAGER, sm::RE_ENABLE_NOTIFICATIONS, &())
        .unwrap();
}

/// Subscribes `p` to event `event` of the subscription manager.
fn watch_manager(p: &mut Peer, dev: &mut Device, event: EventId) {
    let () = p
        .call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(
                OcaEvent {
                    emitter_o_no: SUBSCRIPTION_MANAGER,
                    event_id: OcaEventID {
                        def_level: event.level,
                        event_index: event.index,
                    },
                },
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
}

/// DisableNotifications stops every subscriber's notifications, not the
/// caller's alone, and raises NotificationsDisabled (3.1) once, to its
/// subscribers (the manager's own events are not disabled).
#[test]
fn disable_is_device_wide_and_raises_the_event() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let mut w = Peer::connect(&mut dev);
    add2(&mut a, &mut dev, g).unwrap();
    add2(&mut b, &mut dev, g).unwrap();
    watch_manager(&mut w, &mut dev, NOTIFICATIONS_DISABLED);
    watch_manager(&mut w, &mut dev, SYNCHRONIZE_STATE);
    disable(&mut a, &mut dev);
    let got = new_style(&notifications(&mut w, &mut dev));
    assert_eq!(
        got,
        [(SUBSCRIPTION_MANAGER, NOTIFICATIONS_DISABLED, vec![])]
    );
    // Again: no state change, no second event.
    disable(&mut b, &mut dev);
    assert!(notifications(&mut w, &mut dev).is_empty());
    set_gain(&mut a, &mut dev, g, 1.0);
    assert!(a.take_notifications().is_empty());
    assert!(notifications(&mut b, &mut dev).is_empty());
}

/// ReEnableNotifications (by any session) raises SynchronizeState (3.2)
/// with the objects that raised events meanwhile, each once, whether or not
/// anyone had subscribed to them; then notifications flow again.
#[test]
fn re_enable_raises_synchronize_state_with_the_changed_objects() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let mut w = Peer::connect(&mut dev);
    add2(&mut b, &mut dev, g).unwrap();
    watch_manager(&mut w, &mut dev, SYNCHRONIZE_STATE);
    // Re-enabling when nothing is disabled raises nothing.
    re_enable(&mut a, &mut dev);
    assert!(notifications(&mut w, &mut dev).is_empty());
    disable(&mut a, &mut dev);
    set_gain(&mut a, &mut dev, g, 1.0);
    set_gain(&mut a, &mut dev, g, 2.0);
    // The device's own change of an object nobody subscribed to.
    let () = a
        .call(&mut dev, 100, oca_worker::SET_LABEL, &("x".to_string(),))
        .unwrap();
    re_enable(&mut b, &mut dev);
    let got = new_style(&notifications(&mut w, &mut dev));
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].0, got[0].1),
        (SUBSCRIPTION_MANAGER, SYNCHRONIZE_STATE)
    );
    // OcaList of object numbers, ascending: u16 count, then each u32.
    assert_eq!(got[0].2, [0, 2, 0, 0, 0, 100, 0, 0, 0x10, 0x00]);
    set_gain(&mut a, &mut dev, g, 3.0);
    assert_eq!(new_style(&notifications(&mut b, &mut dev)).len(), 1);
}

/// When the session that disabled notifications ends, they are re-enabled.
#[test]
fn the_disabling_session_ending_re_enables() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let mut w = Peer::connect(&mut dev);
    add2(&mut b, &mut dev, g).unwrap();
    watch_manager(&mut w, &mut dev, SYNCHRONIZE_STATE);
    disable(&mut a, &mut dev);
    set_gain(&mut a, &mut dev, g, 1.0);
    dev.disconnect(a.session());
    let got = new_style(&notifications(&mut w, &mut dev));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].2, [0, 1, 0, 0, 0x10, 0x00]);
    let mut c = Peer::connect(&mut dev);
    set_gain(&mut c, &mut dev, g, 2.0);
    assert_eq!(new_style(&notifications(&mut b, &mut dev)).len(), 1);
}

/// Every way a session ends (disconnect, heartbeat timeout, undecodable
/// bytes, its own queue overflowing, eviction for a newcomer) releases its
/// locks and turns back on the notifications it turned off.
#[test]
fn every_way_a_session_ends_releases_locks_and_re_enables() {
    #[derive(Clone, Copy, Debug)]
    enum End {
        Disconnect,
        Timeout,
        BadBytes,
        Overflow,
        Evicted,
    }
    for end in [
        End::Disconnect,
        End::Timeout,
        End::BadBytes,
        End::Overflow,
        End::Evicted,
    ] {
        let mut limits = Limits::default();
        limits.max_sessions = 3;
        limits.min_idle_evict_ms = 0;
        // Room for A's lock and disable responses, not for much more.
        limits.max_queued_bytes = if matches!(end, End::Overflow) {
            120
        } else {
            1 << 20
        };
        let (mut dev, g) = device_with(limits);
        let mut a = Peer::connect(&mut dev);
        let mut b = Peer::connect(&mut dev);
        let mut w = Peer::connect(&mut dev);
        if matches!(end, End::Timeout) {
            a.keep_alive(&mut dev, anyway_control_ocp1::KeepAlive::Seconds(1));
        }
        add2(&mut b, &mut dev, g).unwrap();
        watch_manager(&mut w, &mut dev, SYNCHRONIZE_STATE);
        let () = a.call(&mut dev, g, oca_root_lock(), &()).unwrap();
        disable(&mut a, &mut dev);
        assert_eq!(
            dev.tree().lock(g),
            (
                anyway_control_model::OcaLockState::LockNoWrite,
                Some(a.session())
            ),
            "{end:?}"
        );
        match end {
            End::Disconnect => dev.disconnect(a.session()),
            End::Timeout => dev.handle_timeout(3000),
            End::BadBytes => {
                a.send_raw(
                    &mut dev,
                    &[0x3b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
                );
            }
            End::Overflow => {
                // Asks for more answers than the queue holds.
                let calls: Vec<Call> = (0..20).map(|_| call(g, oca_gain::GET_GAIN, &())).collect();
                dev.receive(a.session(), &command_pdu(&calls), 0);
            }
            End::Evicted => {
                let _c = Peer::connect(&mut dev);
            }
        }
        assert!(!dev.is_open(a.session()), "{end:?}: still open");
        assert_eq!(
            dev.tree().lock(g),
            (anyway_control_model::OcaLockState::NoLock, None),
            "{end:?}: lock kept"
        );
        let got = new_style(&notifications(&mut w, &mut dev));
        assert!(
            got.iter().any(|n| n.1 == SYNCHRONIZE_STATE),
            "{end:?}: no SynchronizeState: {got:?}"
        );
        set_gain(&mut b, &mut dev, g, 2.0);
        assert!(
            !new_style(&notifications(&mut b, &mut dev)).is_empty(),
            "{end:?}: notifications still off"
        );
    }
}

fn oca_root_lock() -> MethodId {
    anyway_control_model::oca_root::SET_LOCK_NO_WRITE
}

#[test]
fn remove_subscription() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, g).unwrap();
    add1(&mut p, &mut dev, g, &[1]).unwrap();
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION2,
            &(changed(g), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION,
            &(changed(g), subscriber()),
        )
        .unwrap();
    set_gain(&mut p, &mut dev, g, 1.0);
    assert!(p.take_notifications().is_empty());
    // Removing what does not exist, even on an unknown object, is OK.
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION2,
            &(changed(9999), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION2,
            &(changed(g), NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
}

#[test]
fn list_forms() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    let (statuses,): (Vec<OcaStatus>,) = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2_LIST,
            &(vec![changed(g), changed(9999)], NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    assert_eq!(statuses, [OcaStatus::OK, OcaStatus::BadONo]);
    set_gain(&mut p, &mut dev, g, 1.0);
    assert_eq!(new_style(&p.take_notifications()).len(), 1);
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_SUBSCRIPTION2_LIST,
            &(vec![changed(g), changed(9999)], NORMAL, Vec::<u8>::new()),
        )
        .unwrap();
    set_gain(&mut p, &mut dev, g, 2.0);
    assert!(p.take_notifications().is_empty());

    // Property lists pair emitters and properties by position; 3.14 answers
    // one status per pair (an output by a generator override).
    let (statuses,): (Vec<OcaStatus>,) = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2_LIST,
            &(
                vec![g, g],
                vec![prop(oca_gain::PROP_GAIN), prop(LABEL)],
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    assert_eq!(statuses, [OcaStatus::OK, OcaStatus::OK]);
    set_gain(&mut p, &mut dev, g, 3.0);
    assert_eq!(new_style(&p.take_notifications()).len(), 1);
    // Lists of different lengths: no attempt is made, the call fails.
    let r: Result<(Vec<OcaStatus>,), _> = p.call(
        &mut dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2_LIST,
        &(
            vec![g],
            Vec::<OcaPropertyID>::new(),
            NORMAL,
            Vec::<u8>::new(),
        ),
    );
    assert_eq!(r.unwrap_err(), OcaStatus::ParameterError);
    // An unknown object fails its own pair only; the call is OK.
    let (statuses,): (Vec<OcaStatus>,) = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2_LIST,
            &(
                vec![100, 9999],
                vec![prop(LABEL), prop(LABEL)],
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    assert_eq!(statuses, [OcaStatus::OK, OcaStatus::BadONo]);
    let () = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::REMOVE_PROPERTY_CHANGE_SUBSCRIPTION2_LIST,
            &(
                vec![g, g],
                vec![prop(oca_gain::PROP_GAIN), prop(LABEL)],
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    set_gain(&mut p, &mut dev, g, 4.0);
    assert!(p.take_notifications().is_empty());
}

/// 3.14 answers OK with one status per pair: an overflow part-way through
/// fails the pairs after it and keeps the pairs before it.
#[test]
fn property_list_reports_each_pair() {
    let mut limits = Limits::default();
    limits.max_subscriptions_per_session = 3;
    let (mut dev, g) = device_with(limits);
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, g).unwrap();
    // Two pairs fit, the third does not.
    let (statuses,): (Vec<OcaStatus>,) = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2_LIST,
            &(
                vec![g, g, g],
                vec![
                    prop(oca_gain::PROP_GAIN),
                    prop(LABEL),
                    prop(PropertyId { level: 2, index: 4 }),
                ],
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    assert_eq!(
        statuses,
        [OcaStatus::OK, OcaStatus::OK, OcaStatus::BufferOverflow]
    );
    // The plain subscription and the 4.1 pair both deliver.
    set_gain(&mut p, &mut dev, g, 1.0);
    assert_eq!(new_style(&p.take_notifications()).len(), 2);
    assert_eq!(add2(&mut p, &mut dev, 100), Err(OcaStatus::BufferOverflow));
}

/// An identical property-change subscription (emitter, property, delivery
/// mode, destination) is not added again: the list reports InvalidRequest
/// for it, whether it was held before or comes twice in the list, and so
/// does 3.13.
#[test]
fn identical_property_subscription_is_invalid_request() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    let add = |p: &mut Peer, dev: &mut Device, pairs: Vec<(u32, PropertyId)>| {
        let (e, pr): (Vec<u32>, Vec<OcaPropertyID>) =
            pairs.into_iter().map(|(e, pr)| (e, prop(pr))).unzip();
        p.call::<_, (Vec<OcaStatus>,)>(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2_LIST,
            &(e, pr, NORMAL, Vec::<u8>::new()),
        )
        .unwrap()
        .0
    };
    assert_eq!(
        add(
            &mut p,
            &mut dev,
            vec![(g, oca_gain::PROP_GAIN), (g, oca_gain::PROP_GAIN)]
        ),
        [OcaStatus::OK, OcaStatus::InvalidRequest]
    );
    assert_eq!(
        add(&mut p, &mut dev, vec![(g, oca_gain::PROP_GAIN), (g, LABEL)]),
        [OcaStatus::InvalidRequest, OcaStatus::OK]
    );
    let r: Result<(), _> = p.call(
        &mut dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
        &(g, prop(LABEL), NORMAL, Vec::<u8>::new()),
    );
    assert_eq!(r, Err(OcaStatus::InvalidRequest));
    // Another session's identical subscription is its own.
    let mut q = Peer::connect(&mut dev);
    assert_eq!(
        add(&mut q, &mut dev, vec![(g, oca_gain::PROP_GAIN)]),
        [OcaStatus::OK]
    );
    // Held once: one notification each.
    set_gain(&mut p, &mut dev, g, 1.0);
    assert_eq!(new_style(&p.take_notifications()).len(), 1);
}

#[test]
fn subscribe_unknown_object_is_bad_ono() {
    let (mut dev, _) = device();
    let mut p = Peer::connect(&mut dev);
    assert_eq!(add2(&mut p, &mut dev, 9999), Err(OcaStatus::BadONo));
    assert_eq!(add1(&mut p, &mut dev, 9999, &[]), Err(OcaStatus::BadONo));
    let r: Result<(), _> = p.call(
        &mut dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
        &(9999u32, prop(LABEL), NORMAL, Vec::<u8>::new()),
    );
    assert_eq!(r, Err(OcaStatus::BadONo));
}

/// AES70-3-2024 8.4.3.1.3: Lightweight needs a transport that sends UDP
/// datagrams. A device whose transport has none (the default, as for a
/// page's device in a browser) answers NotImplemented, and nothing is
/// subscribed.
#[test]
fn lightweight_without_datagrams_is_not_implemented() {
    let (mut dev, g) = device();
    assert!(!dev.lightweight());
    let mut p = Peer::connect(&mut dev);
    let r: Result<(), _> = p.call(
        &mut dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_SUBSCRIPTION2,
        &(changed(g), LIGHTWEIGHT, Vec::<u8>::new()),
    );
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    // Normal mode with a destination: Normal has no other path.
    let r: Result<(), _> = p.call(
        &mut dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_SUBSCRIPTION2,
        &(changed(g), NORMAL, vec![10u8, 0, 0, 1]),
    );
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let r: Result<(), _> = p.call(
        &mut dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_SUBSCRIPTION,
        &(
            changed(g),
            subscriber(),
            Vec::<u8>::new(),
            LIGHTWEIGHT,
            Vec::<u8>::new(),
        ),
    );
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    set_gain(&mut p, &mut dev, g, 1.0);
    assert!(p.take_notifications().is_empty());
    let mut out = Vec::new();
    dev.take_datagrams(&mut out);
    assert!(out.is_empty());
}

#[test]
fn limit_is_buffer_overflow() {
    let mut limits = Limits::default();
    limits.max_subscriptions_per_session = 2;
    let (mut dev, g) = device_with(limits);
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, g).unwrap();
    add1(&mut p, &mut dev, g, &[]).unwrap();
    assert_eq!(add2(&mut p, &mut dev, 100), Err(OcaStatus::BufferOverflow));
    // Adding one it already holds is still OK.
    add2(&mut p, &mut dev, g).unwrap();
    // The limit is per session.
    let mut q = Peer::connect(&mut dev);
    add2(&mut q, &mut dev, 100).unwrap();
}

/// Of the subscription methods only the two EV1 ones (3.1 and 3.5) carry a
/// context; the model allows none or at most four bytes, and the device says
/// four.
#[test]
fn subscriber_context_length() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    let (max,): (u16,) = p
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::GET_MAXIMUM_SUBSCRIBER_CONTEXT_LENGTH,
            &(),
        )
        .unwrap();
    assert_eq!(max, 4);
    add1(&mut p, &mut dev, g, &[]).unwrap();
    add1(&mut p, &mut dev, g, &[1, 2, 3, 4]).unwrap();
    assert_eq!(
        add1(&mut p, &mut dev, 100, &[0; 5]),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(
        add1(&mut p, &mut dev, 100, &[0; 255]),
        Err(OcaStatus::ParameterOutOfRange)
    );
    // The same limit for 3.5.
    let add5 = |p: &mut Peer, dev: &mut Device, context: &[u8]| -> Result<(), OcaStatus> {
        p.call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION,
            &(
                g,
                prop(oca_gain::PROP_GAIN),
                subscriber(),
                context.to_vec(),
                NORMAL,
                Vec::<u8>::new(),
            ),
        )
    };
    add5(&mut p, &mut dev, &[9; 4]).unwrap();
    assert_eq!(
        add5(&mut p, &mut dev, &[9; 5]),
        Err(OcaStatus::ParameterOutOfRange)
    );
}

/// Review Focus 3.
#[test]
fn disconnect_removes_subscriptions() {
    let mut dev = Device::new(info(), Limits::default());
    let h = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, h.ono()).unwrap();
    add1(&mut p, &mut dev, h.ono(), &[]).unwrap();
    dev.disconnect(p.session());
    dev.with(h, |t, cx| t.set_gain(cx, 1.0)).unwrap();
    let mut q = Peer::connect(&mut dev);
    dev.with(h, |t, cx| t.set_gain(cx, 2.0)).unwrap();
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    assert!(out.is_empty());
    assert!(notifications(&mut q, &mut dev).is_empty());
}

/// Notifications count towards `max_queued_bytes` as responses do: a
/// session not reading them is closed once they would pass it.
#[test]
fn notifications_count_towards_the_queue_limit() {
    let mut limits = Limits::default();
    limits.max_queued_bytes = 200;
    let mut dev = Device::new(info(), limits);
    let h = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let g = h.ono();
    let mut slow = Peer::connect(&mut dev);
    let mut reader = Peer::connect(&mut dev);
    add2(&mut slow, &mut dev, g).unwrap();
    add2(&mut reader, &mut dev, g).unwrap();
    // Each notification PDU is 32 bytes: six fit in 200, the seventh does not.
    for i in 0..6 {
        dev.with(h, |t, cx| t.set_gain(cx, i as f32)).unwrap();
        assert_eq!(new_style(&notifications(&mut reader, &mut dev)).len(), 1);
    }
    assert!(dev.is_open(slow.session()));
    dev.with(h, |t, cx| t.set_gain(cx, 9.0)).unwrap();
    assert!(!dev.is_open(slow.session()));
    assert!(dev.is_open(reader.session()));
    assert_eq!(new_style(&notifications(&mut reader, &mut dev)).len(), 1);
}

/// An event raised when no subscription matches is dropped at once: a
/// subscription added later in the same PDU gets no notification.
#[test]
fn unwatched_event_is_dropped_when_raised() {
    let (mut dev, g) = device();
    let mut p = Peer::connect(&mut dev);
    p.poll(&mut dev);
    let calls = [
        call(g, oca_gain::SET_GAIN, &(5.0f32,)),
        call(
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(changed(g), NORMAL, Vec::<u8>::new()),
        ),
    ];
    let before = dev.dropped_events();
    dev.receive(p.session(), &command_pdu(&calls), 0);
    assert!(dev.is_open(p.session()));
    assert!(notifications(&mut p, &mut dev).is_empty());
    assert_eq!(dev.dropped_events(), before);
    // The subscription was added: a later change is delivered.
    set_gain(&mut p, &mut dev, g, 6.0);
    assert_eq!(new_style(&notifications(&mut p, &mut dev)).len(), 1);
}

/// One command: target, method, parameter count and encoded parameters.
type Call = (u32, MethodId, u8, Vec<u8>);

fn call<P: Params>(ono: u32, method: MethodId, params: &P) -> Call {
    let mut buf = Vec::new();
    params.encode_params(&mut buf).unwrap();
    (ono, method, P::COUNT, buf)
}

/// One command PDU holding `calls`, handles 1 up, response required.
fn command_pdu(calls: &[Call]) -> Vec<u8> {
    let messages = calls
        .iter()
        .zip(1..)
        .map(|((target, method, count, params), handle)| Command {
            handle,
            target: *target,
            method: *method,
            param_count: *count,
            params,
        })
        .collect();
    let mut out = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages,
        },
        &mut out,
    )
    .unwrap();
    out
}

/// A device with `max_queued_bytes` = `limit` holding a string actuator
/// and a gain.
fn text_and_gain(limit: usize) -> (Device, Handle<StringActuator>, Handle<Gain>) {
    let mut limits = Limits::default();
    limits.max_queued_bytes = limit;
    let mut dev = Device::new(info(), limits);
    let root = dev.root();
    let text = dev
        .add(root, "Text", StringActuator::new("Text", ""))
        .unwrap();
    let gain = dev
        .add(root, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    (dev, text, gain)
}

/// Eight pairs: a 1000-character setting of `text` (a new letter each
/// time), then gain `i + 1` dB of `gain`; handle `2 * (i + 1)` sets gain
/// `i + 1`.
fn text_gain_pairs(text: u32, gain: u32) -> Vec<Call> {
    let mut calls = Vec::new();
    for (i, letter) in ('a'..='h').enumerate() {
        let setting = letter.to_string().repeat(1000);
        calls.push(call(text, oca_string_actuator::SET_SETTING, &(setting,)));
        calls.push(call(gain, oca_gain::SET_GAIN, &(i as f32 + 1.0,)));
    }
    calls
}

/// Final review finding 2: a PDU whose pending events pass max_queued_bytes
/// has them delivered early, the responses so far first; its later
/// commands are answered in a later response PDU. Every notification
/// still follows the response to the command that caused it.
#[test]
fn early_flush_keeps_responses_before_their_notifications() {
    let (mut dev, text, gain) = text_and_gain(4096);
    // A subscriber to the text that never reads: its events are kept (they
    // have a subscriber) until delivered, which closes it.
    let mut quiet = Peer::connect(&mut dev);
    add2(&mut quiet, &mut dev, text.ono()).unwrap();
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, gain.ono()).unwrap();
    p.poll(&mut dev);
    let calls = text_gain_pairs(text.ono(), gain.ono());
    dev.receive(p.session(), &command_pdu(&calls), 0);
    assert!(dev.is_open(p.session()));
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    let mut framer = Framer::default();
    framer.push(&out);
    let (mut answered, mut response_pdus, mut gains) = (Vec::new(), 0, 0);
    while let Some(pdu) = framer.next_pdu().unwrap() {
        match decode_pdu(&pdu).unwrap().pdu {
            Pdu::Responses(rs) => {
                response_pdus += 1;
                for r in rs {
                    assert_eq!(r.oca_status(), Ok(OcaStatus::OK));
                    answered.push(r.handle);
                }
            }
            Pdu::Notifications2(ns) => {
                for n in ns {
                    assert_eq!(n.emitter, gain.ono());
                    let value: f32 = PropertyChangedRaw::parse(n.data)
                        .unwrap()
                        .value_as()
                        .unwrap();
                    let handle = 2 * value as u32;
                    assert!(
                        answered.contains(&handle),
                        "gain {value} notified before the response to handle {handle}"
                    );
                    gains += 1;
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(answered, (1..=16).collect::<Vec<u32>>());
    assert!(
        response_pdus >= 2,
        "no early flush: {response_pdus} response PDU"
    );
    assert_eq!(gains, 8);
}

/// Final review finding 2: when an early flush closes the commanding
/// session (its own notifications pass max_queued_bytes), the rest of the
/// PDU is not executed.
#[test]
fn early_flush_that_closes_the_session_stops_the_pdu() {
    let (mut dev, text, gain) = text_and_gain(4096);
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, text.ono()).unwrap();
    p.poll(&mut dev);
    let calls = text_gain_pairs(text.ono(), gain.ono());
    dev.receive(p.session(), &command_pdu(&calls), 0);
    assert!(!dev.is_open(p.session()));
    let last = dev.with(gain, |g, _| g.get());
    assert!(last < 8.0, "the whole PDU ran: gain {last}");
}

/// A PDU's own notifications that take the commanding session past
/// max_queued_bytes after its response is queued close it; every command
/// has run and other subscribers are notified.
#[test]
fn own_notifications_close_the_session_after_its_response() {
    let (mut dev, text, gain) = text_and_gain(2000);
    let mut watcher = Peer::connect(&mut dev);
    add2(&mut watcher, &mut dev, gain.ono()).unwrap();
    let mut p = Peer::connect(&mut dev);
    add2(&mut p, &mut dev, text.ono()).unwrap();
    add1(&mut p, &mut dev, text.ono(), &[7]).unwrap();
    add2(&mut p, &mut dev, gain.ono()).unwrap();
    p.poll(&mut dev);
    watcher.poll(&mut dev);
    let setting = "x".repeat(1500);
    let calls = [
        call(gain.ono(), oca_gain::SET_GAIN, &(1.0f32,)),
        call(
            text.ono(),
            oca_string_actuator::SET_SETTING,
            &(setting.clone(),),
        ),
    ];
    dev.receive(p.session(), &command_pdu(&calls), 0);
    assert!(!dev.is_open(p.session()));
    assert_eq!(dev.with(gain, |g, _| g.get()), 1.0);
    assert_eq!(dev.with(text, |t, _| t.get().to_string()), setting);
    assert_eq!(new_style(&notifications(&mut watcher, &mut dev)).len(), 1);
}

#[test]
fn subscription_rules_are_provisional() {
    let p = anyway_control_device::PROVISIONAL;
    for needle in [
        "same session",
        "Lightweight",
        "twice",
        "DisableNotifications",
        "255",
        "parameter count 2",
        "SubscriptionManager",
        "ResultStatuses",
        "end of the PDU",
        "does not define",
        "not yet delivered take more than max_queued_bytes",
        "dropped at once",
        "stops its PDU",
        "AddSubscription2List with a refused",
        "answers OK with one status per pair",
        "identical subscription answers InvalidRequest",
        "takes the new context",
        "a subscriber context longer than 4 bytes",
        "given to a removal are ignored",
        "longer than 255 bytes",
        "gets a notification in each",
        "the subscription manager's name in GetManagers",
    ] {
        assert!(p.iter().any(|r| r.contains(needle)), "{needle}: {p:#?}");
    }
}
