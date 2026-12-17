// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The device's own say over the device manager's operational state
//! (`DeviceManager::set_operational_state`), driven through
//! `testing::Peer`.

// AddSubscription is deprecated in AES70-2024; the old style is tested on purpose.
#![allow(deprecated)]

use anyway_control_device::testing::Peer;
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_model::{
    oca_device_manager as dm, oca_subscription_manager as sm, OcaDeviceGenericState,
    OcaDeviceOperationalState, OcaEvent, OcaEventID, OcaMethod, OcaMethodID,
    OcaNotificationDeliveryMode,
};
use anyway_control_ocp1::{decode_pdu, Decode, Pdu, PropertyChangedRaw};

const DM: u32 = anyway_control_model::object_numbers::DEVICE_MANAGER;
const SM: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;

fn normal() -> OcaDeviceOperationalState {
    OcaDeviceOperationalState {
        generic: OcaDeviceGenericState::NormalOperation,
        details: Vec::new(),
    }
}

fn fault() -> OcaDeviceOperationalState {
    OcaDeviceOperationalState {
        generic: OcaDeviceGenericState::Fault,
        details: vec![7, 1],
    }
}

fn device() -> Device {
    Device::new(DeviceInfo::default(), Limits::default())
}

fn state_event() -> OcaEvent {
    OcaEvent {
        emitter_o_no: DM,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    }
}

fn get(p: &mut Peer, dev: &mut Device) -> OcaDeviceOperationalState {
    let (s,): (OcaDeviceOperationalState,) =
        p.call(dev, DM, dm::GET_OPERATIONAL_STATE, &()).unwrap();
    s
}

fn set(dev: &mut Device, state: OcaDeviceOperationalState) {
    let h = dev.device_manager();
    dev.with(h, |m, cx| m.set_operational_state(cx, state));
}

/// A session subscribed in the new style.
fn watcher(dev: &mut Device) -> Peer {
    let mut w = Peer::connect(dev);
    let () = w
        .call(
            dev,
            SM,
            sm::ADD_SUBSCRIPTION2,
            &(
                state_event(),
                OcaNotificationDeliveryMode::Normal,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    w
}

/// A session subscribed in the old style.
fn old_watcher(dev: &mut Device) -> Peer {
    let mut w = Peer::connect(dev);
    let subscriber = OcaMethod {
        o_no: 55,
        method_id: OcaMethodID {
            def_level: 1,
            method_index: 1,
        },
    };
    let () = w
        .call(
            dev,
            SM,
            sm::ADD_SUBSCRIPTION,
            &(
                state_event(),
                subscriber,
                Vec::<u8>::new(),
                OcaNotificationDeliveryMode::Normal,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    w
}

/// The (property, value) pairs of the new-style notifications `w` has.
fn new_style(w: &mut Peer, dev: &mut Device) -> Vec<(anyway_control_model::PropertyId, Vec<u8>)> {
    w.poll(dev);
    let mut all = Vec::new();
    for pdu in w.take_notifications() {
        if let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu {
            for n in ns {
                let raw = PropertyChangedRaw::parse(n.data).unwrap();
                all.push((raw.property, raw.value.to_vec()));
            }
        }
    }
    all
}

/// What an old-style notification carries: the subscriber's method, its
/// context, the emitter and event, and the change's property and value.
type OldStyle = (
    u32,
    anyway_control_model::MethodId,
    Vec<u8>,
    u32,
    anyway_control_model::EventId,
    anyway_control_model::PropertyId,
    Vec<u8>,
);

/// The old-style notifications `w` has.
fn old_style(w: &mut Peer, dev: &mut Device) -> Vec<OldStyle> {
    w.poll(dev);
    let mut all = Vec::new();
    for pdu in w.take_notifications() {
        if let Pdu::Notifications1(ns) = decode_pdu(&pdu).unwrap().pdu {
            for n in ns {
                let raw = PropertyChangedRaw::parse(n.data).unwrap();
                all.push((
                    n.target,
                    n.method,
                    n.context.to_vec(),
                    n.emitter,
                    n.event,
                    raw.property,
                    raw.value.to_vec(),
                ));
            }
        }
    }
    all
}

#[test]
fn operational_state_is_normal_until_set() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    assert_eq!(get(&mut p, &mut dev), normal());
}

#[test]
fn a_set_operational_state_is_answered_and_raised_once() {
    let mut dev = device();
    let mut w = watcher(&mut dev);
    let mut old = old_watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);

    set(&mut dev, fault());
    assert_eq!(get(&mut p, &mut dev), fault());

    let seen = new_style(&mut w, &mut dev);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, dm::PROP_OPERATIONAL_STATE);
    let value =
        OcaDeviceOperationalState::decode(&mut anyway_control_ocp1::Reader::new(&seen[0].1))
            .unwrap();
    assert_eq!(value, fault());

    // The old style gets its notification too, to the method and with
    // the context it gave, carrying the same change.
    let seen = old_style(&mut old, &mut dev);
    assert_eq!(seen.len(), 1);
    let (target, method, context, emitter, event, property, value) = &seen[0];
    assert_eq!(
        (*target, *method),
        (55, anyway_control_model::MethodId { level: 1, index: 1 })
    );
    assert!(context.is_empty());
    assert_eq!(*emitter, DM);
    assert_eq!(*event, anyway_control_model::EventId { level: 1, index: 1 });
    assert_eq!(*property, dm::PROP_OPERATIONAL_STATE);
    let value =
        OcaDeviceOperationalState::decode(&mut anyway_control_ocp1::Reader::new(value)).unwrap();
    assert_eq!(value, fault());

    // And back to normal is a change as well.
    set(&mut dev, normal());
    assert_eq!(get(&mut p, &mut dev), normal());
    assert_eq!(new_style(&mut w, &mut dev).len(), 1);
}

#[test]
fn the_same_operational_state_set_again_raises_nothing() {
    let mut dev = device();
    // Normal is already held.
    let mut w = watcher(&mut dev);
    set(&mut dev, normal());
    assert!(new_style(&mut w, &mut dev).is_empty());

    set(&mut dev, fault());
    assert_eq!(new_style(&mut w, &mut dev).len(), 1);
    set(&mut dev, fault());
    assert!(new_style(&mut w, &mut dev).is_empty());
    // Same generic state, other details: a change.
    let mut other = fault();
    other.details = vec![9];
    set(&mut dev, other);
    assert_eq!(new_style(&mut w, &mut dev).len(), 1);
}

/// A subscription to property 3.17 alone (`AddPropertyChangeSubscription2`)
/// is told of a new operational state; one to another property of the
/// device manager is not.
#[test]
fn a_property_subscription_to_the_operational_state_is_told() {
    let mut dev = device();
    let mut on_state = Peer::connect(&mut dev);
    let mut on_other = Peer::connect(&mut dev);
    for (peer, property) in [
        (&mut on_state, dm::PROP_OPERATIONAL_STATE),
        (&mut on_other, dm::PROP_DEVICE_NAME),
    ] {
        let () = peer
            .call(
                &mut dev,
                SM,
                sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
                &(
                    DM,
                    anyway_control_model::OcaPropertyID {
                        def_level: property.level,
                        property_index: property.index,
                    },
                    OcaNotificationDeliveryMode::Normal,
                    Vec::<u8>::new(),
                ),
            )
            .unwrap();
    }
    set(&mut dev, fault());
    let seen = new_style(&mut on_state, &mut dev);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, dm::PROP_OPERATIONAL_STATE);
    let value =
        OcaDeviceOperationalState::decode(&mut anyway_control_ocp1::Reader::new(&seen[0].1))
            .unwrap();
    assert_eq!(value, fault());
    assert!(new_style(&mut on_other, &mut dev).is_empty());
}

/// Details longer than an `OcaBlob` can carry (65,535 bytes) cannot be
/// sent: `GetOperationalState` answers `DeviceError`, and the change is
/// not raised. The state is still held, so a later state that fits is a
/// change and is raised.
#[test]
fn details_too_long_to_send_are_answered_with_device_error() {
    let mut dev = device();
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    let mut long = fault();
    long.details = vec![1; 65_536];
    // A subscriber wanted the change: it counts as dropped.
    let h = dev.device_manager();
    let dropped = dev.with(h, |m, cx| {
        m.set_operational_state(cx, long);
        cx.dropped_events()
    });
    assert_eq!(dropped, 1);
    let r: Result<(OcaDeviceOperationalState,), _> =
        p.call(&mut dev, DM, dm::GET_OPERATIONAL_STATE, &());
    assert_eq!(r.unwrap_err(), anyway_control_model::OcaStatus::DeviceError);
    assert!(new_style(&mut w, &mut dev).is_empty());

    let mut longest = fault();
    longest.details = vec![1; 65_535];
    let dropped = dev.with(h, |m, cx| {
        m.set_operational_state(cx, longest.clone());
        cx.dropped_events()
    });
    assert_eq!(dropped, 0);
    assert_eq!(get(&mut p, &mut dev), longest);
    assert_eq!(new_style(&mut w, &mut dev).len(), 1);
}

/// With no subscriber, details too long to send are not counted as
/// dropped: a change nobody wants is never encoded.
#[test]
fn details_too_long_with_no_subscriber_count_nothing() {
    let mut dev = device();
    let mut long = fault();
    long.details = vec![1; 65_536];
    let h = dev.device_manager();
    let dropped = dev.with(h, |m, cx| {
        m.set_operational_state(cx, long);
        cx.dropped_events()
    });
    assert_eq!(dropped, 0);
}
