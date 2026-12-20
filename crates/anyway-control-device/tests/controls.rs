// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Ready-made controls (gain, mute, polarity, delay, switch, level sensor
//! and the basic actuators and sensors), driven through `testing::Peer`.

use anyway_control_device::controls::*;
use anyway_control_device::testing::Peer;
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_model::{
    oca_bitstring_actuator, oca_bitstring_sensor, oca_boolean_actuator, oca_boolean_sensor,
    oca_delay, oca_float32_actuator, oca_float32_sensor, oca_float64_actuator, oca_float64_sensor,
    oca_gain, oca_int16_actuator, oca_int16_sensor, oca_int32_actuator, oca_int32_sensor,
    oca_int64_actuator, oca_int64_sensor, oca_int8_actuator, oca_int8_sensor, oca_level_sensor,
    oca_mute, oca_polarity, oca_sensor, oca_string_actuator, oca_string_sensor,
    oca_subscription_manager as sm, oca_switch, oca_uint16_actuator, oca_uint16_sensor,
    oca_uint32_actuator, oca_uint32_sensor, oca_uint64_actuator, oca_uint64_sensor,
    oca_uint8_actuator, oca_uint8_sensor, OcaBitstring, OcaEvent, OcaEventID, OcaMuteState,
    OcaNotificationDeliveryMode, OcaPolarityState, OcaSensorReadingState, OcaStatus, PropertyId,
};
use anyway_control_ocp1::{decode_pdu, Pdu, PropertyChangedRaw};
use core::ops::RangeInclusive;

const SUBSCRIPTION_MANAGER: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
const POOR: OcaStatus = OcaStatus::ParameterOutOfRange;

fn device() -> Device {
    Device::new(DeviceInfo::default(), Limits::default())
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

/// The (property, value bytes) of every `PropertyChanged` sent to `p` since
/// it last looked.
fn changes(p: &mut Peer, dev: &mut Device) -> Vec<(PropertyId, Vec<u8>)> {
    p.poll(dev);
    let mut all = Vec::new();
    for pdu in p.take_notifications() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("a new-style notification")
        };
        for n in ns {
            let data = PropertyChangedRaw::parse(n.data).unwrap();
            assert_eq!(data.change_type, 1);
            all.push((data.property, data.value.to_vec()));
        }
    }
    all
}

/// A device holding `object` under the root block, and a peer subscribed
/// to its property changes.
fn setup<T: anyway_control_device::Object>(
    object: T,
) -> (Device, Peer, anyway_control_device::Handle<T>) {
    let mut dev = device();
    let h = dev.add(dev.root(), "Control", object).unwrap();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, h.ono());
    (dev, p, h)
}

#[test]
fn gain_get_returns_value_and_limits() {
    let (mut dev, mut p, h) = setup(Gain::new("Gain", -80.0..=12.0, -6.0));
    let got: (f32, f32, f32) = p.call(&mut dev, h.ono(), oca_gain::GET_GAIN, &()).unwrap();
    assert_eq!(got, (-6.0, -80.0, 12.0));
    assert_eq!(dev.with(h, |g, _| g.get()), -6.0);
    // The worker properties come from its WorkerBase.
    let (label,): (String,) = p
        .call(
            &mut dev,
            h.ono(),
            anyway_control_model::oca_worker::GET_LABEL,
            &(),
        )
        .unwrap();
    assert_eq!(label, "Gain");
}

#[test]
fn gain_set_in_range_notifies_once() {
    let (mut dev, mut p, h) = setup(Gain::new("Gain", -80.0..=12.0, -6.0));
    let () = p
        .call(&mut dev, h.ono(), oca_gain::SET_GAIN, &(3.0f32,))
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_gain::PROP_GAIN, 3.0f32.to_be_bytes().to_vec())]
    );
    let got: (f32, f32, f32) = p.call(&mut dev, h.ono(), oca_gain::GET_GAIN, &()).unwrap();
    assert_eq!(got, (3.0, -80.0, 12.0));
    // Local code notifies the same way.
    assert_eq!(dev.with(h, |g, cx| g.set(cx, -20.0)), Ok(()));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_gain::PROP_GAIN, (-20.0f32).to_be_bytes().to_vec())]
    );
    // The limits themselves are in range.
    for edge in [-80.0f32, 12.0] {
        assert_eq!(dev.with(h, |g, cx| g.set(cx, edge)), Ok(()));
    }
    assert_eq!(changes(&mut p, &mut dev).len(), 2);
}

/// Review Focus 5: out of range, NaN and the infinities are refused, from
/// the network and from local code, and change nothing.
#[test]
fn gain_out_of_range_nan_inf_refused() {
    let (mut dev, mut p, h) = setup(Gain::new("Gain", -80.0..=12.0, -6.0));
    for bad in [12.5f32, -80.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let r: Result<(), _> = p.call(&mut dev, h.ono(), oca_gain::SET_GAIN, &(bad,));
        assert_eq!(r, Err(POOR), "{bad}");
        assert_eq!(dev.with(h, |g, cx| g.set(cx, bad)), Err(POOR), "{bad}");
        let got: (f32, f32, f32) = p.call(&mut dev, h.ono(), oca_gain::GET_GAIN, &()).unwrap();
        assert_eq!(got, (-6.0, -80.0, 12.0), "{bad}");
    }
    assert!(changes(&mut p, &mut dev).is_empty());
}

#[test]
fn gain_set_same_value_is_silent() {
    let (mut dev, mut p, h) = setup(Gain::new("Gain", -80.0..=12.0, -6.0));
    let () = p
        .call(&mut dev, h.ono(), oca_gain::SET_GAIN, &(-6.0f32,))
        .unwrap();
    assert_eq!(dev.with(h, |g, cx| g.set(cx, -6.0)), Ok(()));
    assert!(changes(&mut p, &mut dev).is_empty());
}

/// Odd constructor arguments never panic: the initial value is clamped
/// into the range, an inverted or NaN range collapses to the initial
/// value, and a NaN initial value counts as 0.
#[test]
fn constructors_take_odd_arguments() {
    let mut dev = device();
    let root = dev.root();
    let cases = [
        (Gain::new("", -80.0..=12.0, 20.0), (12.0, -80.0, 12.0)),
        (Gain::new("", -80.0..=12.0, -100.0), (-80.0, -80.0, 12.0)),
        (Gain::new("", 12.0..=-80.0, 3.0), (3.0, 3.0, 3.0)),
        (Gain::new("", f32::NAN..=12.0, 3.0), (3.0, 3.0, 3.0)),
        (Gain::new("", -80.0..=f32::NAN, 3.0), (3.0, 3.0, 3.0)),
        (Gain::new("", -80.0..=12.0, f32::NAN), (0.0, -80.0, 12.0)),
        (Gain::new("", 1.0..=12.0, f32::NAN), (1.0, 1.0, 12.0)),
        // A non-finite bound is treated as a NaN one; a non-finite initial
        // value counts as 0.
        (
            Gain::new("", f32::NEG_INFINITY..=12.0, 3.0),
            (3.0, 3.0, 3.0),
        ),
        (Gain::new("", -80.0..=f32::INFINITY, 3.0), (3.0, 3.0, 3.0)),
        (
            Gain::new("", -80.0..=12.0, f32::INFINITY),
            (0.0, -80.0, 12.0),
        ),
        (
            Gain::new("", -80.0..=12.0, f32::NEG_INFINITY),
            (0.0, -80.0, 12.0),
        ),
        (
            Gain::new("", f32::NEG_INFINITY..=f32::INFINITY, f32::INFINITY),
            (0.0, 0.0, 0.0),
        ),
    ];
    let mut p = Peer::connect(&mut dev);
    for (i, (gain, want)) in cases.into_iter().enumerate() {
        let h = dev.add(root, &format!("Gain {i}"), gain).unwrap();
        let got: (f32, f32, f32) = p.call(&mut dev, h.ono(), oca_gain::GET_GAIN, &()).unwrap();
        assert_eq!(got, want);
    }
    let h = dev
        .add(
            root,
            "F64",
            Float64Actuator::new("", f64::NEG_INFINITY..=1.0, 0.5),
        )
        .unwrap();
    let got: (f64, f64, f64) = p
        .call(&mut dev, h.ono(), oca_float64_actuator::GET_SETTING, &())
        .unwrap();
    assert_eq!(got, (0.5, 0.5, 0.5));
    let h = dev
        .add(
            root,
            "Int",
            Int8Actuator::new("", RangeInclusive::new(10, -10), 3),
        )
        .unwrap();
    let got: (i8, i8, i8) = p
        .call(&mut dev, h.ono(), oca_int8_actuator::GET_SETTING, &())
        .unwrap();
    assert_eq!(got, (3, 3, 3));
    // A sensor starts at the low end of its range; an inverted range, or
    // one with a non-finite bound, collapses to its low end when that is
    // finite, else to 0.
    for (i, (range, want)) in [
        (-60.0f32..=0.0, (-60.0, -60.0, 0.0)),
        (0.0..=-60.0, (0.0, 0.0, 0.0)),
        (f32::NAN..=0.0, (0.0, 0.0, 0.0)),
        (f32::NEG_INFINITY..=0.0, (0.0, 0.0, 0.0)),
        (-60.0..=f32::INFINITY, (-60.0, -60.0, -60.0)),
        (-60.0..=f32::NAN, (-60.0, -60.0, -60.0)),
    ]
    .into_iter()
    .enumerate()
    {
        let h = dev
            .add(root, &format!("Meter {i}"), LevelSensor::new("", range))
            .unwrap();
        let got: (f32, f32, f32) = p
            .call(&mut dev, h.ono(), oca_level_sensor::GET_READING, &())
            .unwrap();
        assert_eq!(got, want);
    }
    let h = dev
        .add(root, "U", Uint8Sensor::new("", RangeInclusive::new(9, 2)))
        .unwrap();
    let got: (u8, u8, u8) = p
        .call(&mut dev, h.ono(), oca_uint8_sensor::GET_READING, &())
        .unwrap();
    assert_eq!(got, (9, 9, 9));
}

#[test]
fn mute_round_trip() {
    let (mut dev, mut p, h) = setup(Mute::new("Mute", false));
    let (state,): (OcaMuteState,) = p.call(&mut dev, h.ono(), oca_mute::GET_STATE, &()).unwrap();
    assert_eq!(state, OcaMuteState::Unmuted);
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_mute::SET_STATE,
            &(OcaMuteState::Muted,),
        )
        .unwrap();
    assert_eq!(changes(&mut p, &mut dev), [(oca_mute::PROP_STATE, vec![1])]);
    assert!(dev.with(h, |m, _| m.is_muted()));
    // The same state again is silent.
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_mute::SET_STATE,
            &(OcaMuteState::Muted,),
        )
        .unwrap();
    assert!(changes(&mut p, &mut dev).is_empty());
    dev.with(h, |m, cx| m.set_muted(cx, false));
    assert_eq!(changes(&mut p, &mut dev), [(oca_mute::PROP_STATE, vec![2])]);
    let (state,): (OcaMuteState,) = p.call(&mut dev, h.ono(), oca_mute::GET_STATE, &()).unwrap();
    assert_eq!(state, OcaMuteState::Unmuted);
    // A state the enum does not have does not decode: BadFormat
    // (AES70-2-2024 Annex A, OcaStatus).
    let r: Result<(), _> = p.call(&mut dev, h.ono(), oca_mute::SET_STATE, &(3u8,));
    assert_eq!(r, Err(OcaStatus::BadFormat));
}

#[test]
fn delay_and_polarity_round_trip() {
    let (mut dev, mut p, d) = setup(Delay::new("Delay", 0.0..=0.5, 0.001));
    let got: (f32, f32, f32) = p
        .call(&mut dev, d.ono(), oca_delay::GET_DELAY_TIME, &())
        .unwrap();
    assert_eq!(got, (0.001, 0.0, 0.5));
    let () = p
        .call(&mut dev, d.ono(), oca_delay::SET_DELAY_TIME, &(0.25f32,))
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_delay::PROP_DELAY_TIME, 0.25f32.to_be_bytes().to_vec())]
    );
    assert_eq!(dev.with(d, |d, _| d.get()), 0.25);
    for bad in [0.6f32, -0.1, f32::NAN, f32::INFINITY] {
        let r: Result<(), _> = p.call(&mut dev, d.ono(), oca_delay::SET_DELAY_TIME, &(bad,));
        assert_eq!(r, Err(POOR), "{bad}");
    }
    assert_eq!(dev.with(d, |d, cx| d.set(cx, 0.1)), Ok(()));
    assert_eq!(changes(&mut p, &mut dev).len(), 1);

    let pol = dev
        .add(dev.root(), "Polarity", Polarity::new("Polarity", false))
        .unwrap();
    subscribe(&mut p, &mut dev, pol.ono());
    let (state,): (OcaPolarityState,) = p
        .call(&mut dev, pol.ono(), oca_polarity::GET_STATE, &())
        .unwrap();
    assert_eq!(state, OcaPolarityState::NonInverted);
    let () = p
        .call(
            &mut dev,
            pol.ono(),
            oca_polarity::SET_STATE,
            &(OcaPolarityState::Inverted,),
        )
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_polarity::PROP_STATE, vec![2])]
    );
    assert!(dev.with(pol, |p, _| p.is_inverted()));
    dev.with(pol, |p, cx| p.set_inverted(cx, false));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_polarity::PROP_STATE, vec![1])]
    );
}

/// The value bytes of a list of strings, as a PropertyChanged carries it.
fn names_bytes(names: &[&str]) -> Vec<u8> {
    let mut out = (names.len() as u16).to_be_bytes().to_vec();
    for n in names {
        out.extend((n.len() as u16).to_be_bytes());
        out.extend(n.as_bytes());
    }
    out
}

#[test]
fn switch_position_and_names() {
    let names = vec!["A".to_string(), "B".to_string(), "C".to_string()];
    let (mut dev, mut p, h) = setup(Switch::new("Input", names, 1));
    let got: (u16, u16, u16) = p
        .call(&mut dev, h.ono(), oca_switch::GET_POSITION, &())
        .unwrap();
    assert_eq!(got, (1, 0, 2));
    let () = p
        .call(&mut dev, h.ono(), oca_switch::SET_POSITION, &(2u16,))
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_switch::PROP_POSITION, vec![0, 2])]
    );
    assert_eq!(dev.with(h, |s, _| s.position()), 2);
    let r: Result<(), _> = p.call(&mut dev, h.ono(), oca_switch::SET_POSITION, &(3u16,));
    assert_eq!(r, Err(POOR));
    assert_eq!(dev.with(h, |s, cx| s.set_position(cx, 3)), Err(POOR));
    assert_eq!(dev.with(h, |s, cx| s.set_position(cx, 0)), Ok(()));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_switch::PROP_POSITION, vec![0, 0])]
    );

    let (name,): (String,) = p
        .call(&mut dev, h.ono(), oca_switch::GET_POSITION_NAME, &(0u16,))
        .unwrap();
    assert_eq!(name, "A");
    let r: Result<(String,), _> =
        p.call(&mut dev, h.ono(), oca_switch::GET_POSITION_NAME, &(3u16,));
    assert_eq!(r, Err(POOR));
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_switch::SET_POSITION_NAME,
            &(1u16, "Bee".to_string()),
        )
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(
            oca_switch::PROP_POSITION_NAMES,
            names_bytes(&["A", "Bee", "C"])
        )]
    );
    let r: Result<(), _> = p.call(
        &mut dev,
        h.ono(),
        oca_switch::SET_POSITION_NAME,
        &(3u16, "D".to_string()),
    );
    assert_eq!(r, Err(POOR));
    let (all,): (Vec<String>,) = p
        .call(&mut dev, h.ono(), oca_switch::GET_POSITION_NAMES, &())
        .unwrap();
    assert_eq!(all, ["A", "Bee", "C"]);
    // A list of another length is refused; one of the same length is taken.
    let r: Result<(), _> = p.call(
        &mut dev,
        h.ono(),
        oca_switch::SET_POSITION_NAMES,
        &(vec!["X".to_string()],),
    );
    assert_eq!(r, Err(POOR));
    let new_names = vec!["X".to_string(), "Y".to_string(), "Z".to_string()];
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_switch::SET_POSITION_NAMES,
            &(new_names,),
        )
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(
            oca_switch::PROP_POSITION_NAMES,
            names_bytes(&["X", "Y", "Z"])
        )]
    );
    assert_eq!(
        dev.with(h, |s, _| s.position_names().to_vec()),
        ["X", "Y", "Z"]
    );
    // Enable flags are left to the device author.
    let r: Result<(Vec<bool>,), _> = p.call(
        &mut dev,
        h.ono(),
        oca_switch::GET_POSITION_ENABLE_FLAGS,
        &(),
    );
    assert_eq!(r, Err(OcaStatus::NotImplemented));

    // An initial position beyond the names is position 0; no names at all
    // means no position can be set.
    let names = vec!["A".to_string(), "B".to_string()];
    let s = dev.add(dev.root(), "S", Switch::new("", names, 7)).unwrap();
    let got: (u16, u16, u16) = p
        .call(&mut dev, s.ono(), oca_switch::GET_POSITION, &())
        .unwrap();
    assert_eq!(got, (0, 0, 1));
    let e = dev
        .add(dev.root(), "E", Switch::new("", Vec::new(), 0))
        .unwrap();
    let got: (u16, u16, u16) = p
        .call(&mut dev, e.ono(), oca_switch::GET_POSITION, &())
        .unwrap();
    assert_eq!(got, (0, 0, 0));
    let r: Result<(), _> = p.call(&mut dev, e.ono(), oca_switch::SET_POSITION, &(0u16,));
    assert_eq!(r, Err(POOR));
}

#[test]
fn level_sensor_reading_clamps_and_notifies() {
    let (mut dev, mut p, h) = setup(LevelSensor::new("Meter", -60.0..=0.0));
    let got: (f32, f32, f32) = p
        .call(&mut dev, h.ono(), oca_level_sensor::GET_READING, &())
        .unwrap();
    assert_eq!(got, (-60.0, -60.0, 0.0));
    let (state,): (OcaSensorReadingState,) = p
        .call(&mut dev, h.ono(), oca_sensor::GET_READING_STATE, &())
        .unwrap();
    assert_eq!(state, OcaSensorReadingState::Valid);
    dev.with(h, |s, cx| s.set_reading(cx, -12.0));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(
            oca_level_sensor::PROP_READING,
            (-12.0f32).to_be_bytes().to_vec()
        )]
    );
    assert_eq!(dev.with(h, |s, _| s.reading()), -12.0);
    // Above the range: clamped to the top, notified once.
    dev.with(h, |s, cx| s.set_reading(cx, 6.0));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(
            oca_level_sensor::PROP_READING,
            0.0f32.to_be_bytes().to_vec()
        )]
    );
    // Below the range: clamped to the bottom.
    dev.with(h, |s, cx| s.set_reading(cx, -100.0));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(
            oca_level_sensor::PROP_READING,
            (-60.0f32).to_be_bytes().to_vec()
        )]
    );
    dev.with(h, |s, cx| s.set_reading(cx, -3.0));
    assert_eq!(changes(&mut p, &mut dev).len(), 1);
    // A non-finite reading keeps the old one and raises nothing.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        dev.with(h, |s, cx| s.set_reading(cx, bad));
        assert!(changes(&mut p, &mut dev).is_empty(), "{bad}");
        let got: (f32, f32, f32) = p
            .call(&mut dev, h.ono(), oca_level_sensor::GET_READING, &())
            .unwrap();
        assert_eq!(got, (-3.0, -60.0, 0.0), "{bad}");
    }
}

/// One numeric basic actuator: get, a set in range (one notification, read
/// back), a set out of range refused, a set to the same value silent.
macro_rules! numeric_actuator {
    ($ty:ident, $module:ident, $t:ty, $range:expr, $initial:expr, $new:expr, $bad:expr) => {{
        let range: ::core::ops::RangeInclusive<$t> = $range;
        let (lo, hi) = (*range.start(), *range.end());
        let (mut dev, mut p, h) = setup($ty::new("", range, $initial));
        let got: ($t, $t, $t) = p
            .call(&mut dev, h.ono(), $module::GET_SETTING, &())
            .unwrap();
        assert_eq!(got, ($initial, lo, hi), stringify!($ty));
        let () = p
            .call(&mut dev, h.ono(), $module::SET_SETTING, &($new,))
            .unwrap();
        assert_eq!(
            changes(&mut p, &mut dev),
            [($module::PROP_SETTING, $new.to_be_bytes().to_vec())],
            stringify!($ty)
        );
        let got: ($t, $t, $t) = p
            .call(&mut dev, h.ono(), $module::GET_SETTING, &())
            .unwrap();
        assert_eq!(got, ($new, lo, hi), stringify!($ty));
        assert_eq!(dev.with(h, |a, _| a.get()), $new, stringify!($ty));
        for bad in $bad {
            let r: Result<(), _> = p.call(&mut dev, h.ono(), $module::SET_SETTING, &(bad,));
            assert_eq!(r, Err(POOR), stringify!($ty));
            assert_eq!(
                dev.with(h, |a, cx| a.set(cx, bad)),
                Err(POOR),
                stringify!($ty)
            );
            let got: ($t, $t, $t) = p
                .call(&mut dev, h.ono(), $module::GET_SETTING, &())
                .unwrap();
            assert_eq!(got, ($new, lo, hi), stringify!($ty));
            assert!(changes(&mut p, &mut dev).is_empty(), stringify!($ty));
        }
        let () = p
            .call(&mut dev, h.ono(), $module::SET_SETTING, &($new,))
            .unwrap();
        assert_eq!(dev.with(h, |a, cx| a.set(cx, $initial)), Ok(()));
        assert_eq!(changes(&mut p, &mut dev).len(), 1, stringify!($ty));
    }};
}

/// One numeric basic sensor: starts at the low end, a local reading is
/// notified once and read back, the reading state is Valid.
macro_rules! numeric_sensor {
    ($ty:ident, $module:ident, $t:ty, $range:expr, $reading:expr) => {{
        let range: ::core::ops::RangeInclusive<$t> = $range;
        let (lo, hi) = (*range.start(), *range.end());
        let (mut dev, mut p, h) = setup($ty::new("", range));
        let got: ($t, $t, $t) = p
            .call(&mut dev, h.ono(), $module::GET_READING, &())
            .unwrap();
        assert_eq!(got, (lo, lo, hi), stringify!($ty));
        dev.with(h, |s, cx| s.set_reading(cx, $reading));
        assert_eq!(
            changes(&mut p, &mut dev),
            [($module::PROP_READING, $reading.to_be_bytes().to_vec())],
            stringify!($ty)
        );
        let got: ($t, $t, $t) = p
            .call(&mut dev, h.ono(), $module::GET_READING, &())
            .unwrap();
        assert_eq!(got, ($reading, lo, hi), stringify!($ty));
        assert_eq!(dev.with(h, |s, _| s.reading()), $reading, stringify!($ty));
        // Above the range: clamped.
        dev.with(h, |s, cx| s.set_reading(cx, <$t>::MAX));
        assert_eq!(dev.with(h, |s, _| s.reading()), hi, stringify!($ty));
        assert_eq!(changes(&mut p, &mut dev).len(), 1, stringify!($ty));
        let (state,): (OcaSensorReadingState,) = p
            .call(&mut dev, h.ono(), oca_sensor::GET_READING_STATE, &())
            .unwrap();
        assert_eq!(state, OcaSensorReadingState::Valid, stringify!($ty));
    }};
}

#[test]
fn every_basic_actuator_and_sensor() {
    numeric_actuator!(
        Int8Actuator,
        oca_int8_actuator,
        i8,
        -10..=10,
        3,
        7i8,
        [11i8, -11]
    );
    numeric_actuator!(
        Int16Actuator,
        oca_int16_actuator,
        i16,
        -1000..=1000,
        0,
        -999i16,
        [1001i16]
    );
    numeric_actuator!(
        Int32Actuator,
        oca_int32_actuator,
        i32,
        -5..=5,
        1,
        5i32,
        [6i32, i32::MIN]
    );
    numeric_actuator!(
        Int64Actuator,
        oca_int64_actuator,
        i64,
        -5..=5,
        1,
        -5i64,
        [6i64, i64::MAX]
    );
    numeric_actuator!(
        Uint8Actuator,
        oca_uint8_actuator,
        u8,
        1..=200,
        1,
        200u8,
        [0u8, 201]
    );
    numeric_actuator!(
        Uint16Actuator,
        oca_uint16_actuator,
        u16,
        0..=9,
        0,
        9u16,
        [10u16]
    );
    numeric_actuator!(
        Uint32Actuator,
        oca_uint32_actuator,
        u32,
        0..=9,
        0,
        4u32,
        [10u32]
    );
    numeric_actuator!(
        Uint64Actuator,
        oca_uint64_actuator,
        u64,
        0..=9,
        0,
        4u64,
        [u64::MAX]
    );
    numeric_actuator!(
        Float32Actuator,
        oca_float32_actuator,
        f32,
        -1.0..=1.0,
        0.0,
        0.5f32,
        [1.5f32, f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
    );
    numeric_actuator!(
        Float64Actuator,
        oca_float64_actuator,
        f64,
        -1.0..=1.0,
        0.0,
        -0.5f64,
        [-1.5f64, f64::NAN, f64::INFINITY, f64::NEG_INFINITY]
    );

    numeric_sensor!(Int8Sensor, oca_int8_sensor, i8, -10..=10, 4i8);
    numeric_sensor!(Int16Sensor, oca_int16_sensor, i16, -10..=10, 4i16);
    numeric_sensor!(Int32Sensor, oca_int32_sensor, i32, -10..=10, 4i32);
    numeric_sensor!(Int64Sensor, oca_int64_sensor, i64, -10..=10, 4i64);
    numeric_sensor!(Uint8Sensor, oca_uint8_sensor, u8, 0..=10, 4u8);
    numeric_sensor!(Uint16Sensor, oca_uint16_sensor, u16, 0..=10, 4u16);
    numeric_sensor!(Uint32Sensor, oca_uint32_sensor, u32, 0..=10, 4u32);
    numeric_sensor!(Uint64Sensor, oca_uint64_sensor, u64, 0..=10, 4u64);
    numeric_sensor!(Float32Sensor, oca_float32_sensor, f32, -1.0..=1.0, 0.25f32);
    numeric_sensor!(Float64Sensor, oca_float64_sensor, f64, -1.0..=1.0, 0.25f64);

    // Boolean.
    let (mut dev, mut p, h) = setup(BooleanActuator::new("", false));
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_boolean_actuator::SET_SETTING,
            &(true,),
        )
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_boolean_actuator::PROP_SETTING, vec![1])]
    );
    let (b,): (bool,) = p
        .call(&mut dev, h.ono(), oca_boolean_actuator::GET_SETTING, &())
        .unwrap();
    assert!(b && dev.with(h, |a, _| a.get()));
    dev.with(h, |a, cx| a.set(cx, false));
    assert_eq!(changes(&mut p, &mut dev).len(), 1);

    let (mut dev, mut p, h) = setup(BooleanSensor::new(""));
    dev.with(h, |s, cx| s.set_reading(cx, true));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_boolean_sensor::PROP_READING, vec![1])]
    );
    let (b,): (bool,) = p
        .call(&mut dev, h.ono(), oca_boolean_sensor::GET_READING, &())
        .unwrap();
    assert!(b && dev.with(h, |s, _| s.reading()));

    // String.
    let (mut dev, mut p, h) = setup(StringActuator::new("", "hello"));
    let (s,): (String,) = p
        .call(&mut dev, h.ono(), oca_string_actuator::GET_SETTING, &())
        .unwrap();
    assert_eq!(s, "hello");
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_string_actuator::SET_SETTING,
            &("hi".to_string(),),
        )
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_string_actuator::PROP_SETTING, vec![0, 2, b'h', b'i'])]
    );
    assert_eq!(dev.with(h, |a, _| a.get().to_string()), "hi");
    assert_eq!(dev.with(h, |a, cx| a.set(cx, "hi")), Ok(()));
    assert!(changes(&mut p, &mut dev).is_empty());

    let (mut dev, mut p, h) = setup(StringSensor::new(""));
    assert_eq!(dev.with(h, |s, cx| s.set_reading(cx, "ok")), Ok(()));
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_string_sensor::PROP_READING, vec![0, 2, b'o', b'k'])]
    );
    let (s,): (String,) = p
        .call(&mut dev, h.ono(), oca_string_sensor::GET_READING, &())
        .unwrap();
    assert_eq!(s, "ok");
    assert_eq!(dev.with(h, |s, _| s.reading().to_string()), "ok");

    // Bitstring: the number of bits is fixed by the initial setting.
    let bits = |b: &[bool]| OcaBitstring(b.to_vec());
    let (mut dev, mut p, h) = setup(BitstringActuator::new("", bits(&[false, true, false])));
    let (n,): (u16,) = p
        .call(&mut dev, h.ono(), oca_bitstring_actuator::GET_NR_BITS, &())
        .unwrap();
    assert_eq!(n, 3);
    let (b,): (bool,) = p
        .call(&mut dev, h.ono(), oca_bitstring_actuator::GET_BIT, &(1u16,))
        .unwrap();
    assert!(b);
    let r: Result<(bool,), _> =
        p.call(&mut dev, h.ono(), oca_bitstring_actuator::GET_BIT, &(3u16,));
    assert_eq!(r, Err(POOR));
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_bitstring_actuator::SET_BIT,
            &(0u16, true),
        )
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(
            oca_bitstring_actuator::PROP_SETTING,
            vec![0, 3, 0b1100_0000]
        )]
    );
    let r: Result<(), _> = p.call(
        &mut dev,
        h.ono(),
        oca_bitstring_actuator::SET_BIT,
        &(3u16, true),
    );
    assert_eq!(r, Err(POOR));
    let () = p
        .call(
            &mut dev,
            h.ono(),
            oca_bitstring_actuator::SET_SETTING,
            &(bits(&[false, false, true]),),
        )
        .unwrap();
    assert_eq!(changes(&mut p, &mut dev).len(), 1);
    let (got,): (OcaBitstring,) = p
        .call(&mut dev, h.ono(), oca_bitstring_actuator::GET_SETTING, &())
        .unwrap();
    assert_eq!(got, bits(&[false, false, true]));
    let r: Result<(), _> = p.call(
        &mut dev,
        h.ono(),
        oca_bitstring_actuator::SET_SETTING,
        &(bits(&[true]),),
    );
    assert_eq!(r, Err(POOR));
    assert_eq!(dev.with(h, |a, cx| a.set(cx, bits(&[true; 4]))), Err(POOR));
    assert_eq!(
        dev.with(h, |a, _| a.get().clone()),
        bits(&[false, false, true])
    );
    assert!(changes(&mut p, &mut dev).is_empty());

    let (mut dev, mut p, h) = setup(BitstringSensor::new(""));
    let (n,): (u16,) = p
        .call(&mut dev, h.ono(), oca_bitstring_sensor::GET_NR_BITS, &())
        .unwrap();
    assert_eq!(n, 0);
    assert_eq!(
        dev.with(h, |s, cx| s.set_reading(cx, bits(&[true, false]))),
        Ok(())
    );
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_bitstring_sensor::PROP_READING, vec![0, 2, 0b1000_0000])]
    );
    let (got,): (OcaBitstring,) = p
        .call(&mut dev, h.ono(), oca_bitstring_sensor::GET_READING, &())
        .unwrap();
    assert_eq!(got, bits(&[true, false]));
    let (b,): (u8,) = p
        .call(&mut dev, h.ono(), oca_bitstring_sensor::GET_BIT, &(0u16,))
        .unwrap();
    assert_eq!(b, 1);
    let r: Result<(u8,), _> = p.call(&mut dev, h.ono(), oca_bitstring_sensor::GET_BIT, &(2u16,));
    assert_eq!(r, Err(POOR));
    assert_eq!(
        dev.with(h, |s, _| s.reading().clone()),
        bits(&[true, false])
    );
}

/// Strings, names and bitstrings longer than the u16 wire length are
/// refused by setters and truncated by constructors, so every stored value
/// encodes.
#[test]
fn over_long_values_refused_or_truncated() {
    const MAX: usize = u16::MAX as usize;
    let long = "x".repeat(MAX + 1);
    // Characters count, not bytes.
    let wide = "é".repeat(MAX);

    let (mut dev, mut p, h) = setup(StringActuator::new(long.clone(), long.clone()));
    assert_eq!(dev.with(h, |a, _| a.get().chars().count()), MAX);
    let (label,): (String,) = p
        .call(
            &mut dev,
            h.ono(),
            anyway_control_model::oca_worker::GET_LABEL,
            &(),
        )
        .unwrap();
    // A label is held to 255 bytes, not the wire length.
    assert_eq!(label.len(), 255);
    assert_eq!(dev.with(h, |a, cx| a.set(cx, long.clone())), Err(POOR));
    assert_eq!(dev.with(h, |a, _| a.get().chars().count()), MAX);
    assert!(changes(&mut p, &mut dev).is_empty());
    assert_eq!(dev.with(h, |a, cx| a.set(cx, wide.clone())), Ok(()));
    assert_eq!(changes(&mut p, &mut dev).len(), 1);

    let (mut dev, mut p, h) = setup(StringSensor::new(""));
    assert_eq!(
        dev.with(h, |s, cx| s.set_reading(cx, long.clone())),
        Err(POOR)
    );
    assert_eq!(dev.with(h, |s, _| s.reading().to_string()), "");
    assert!(changes(&mut p, &mut dev).is_empty());
    assert_eq!(dev.with(h, |s, cx| s.set_reading(cx, wide.clone())), Ok(()));
    assert_eq!(changes(&mut p, &mut dev).len(), 1);

    let (mut dev, _p, h) = setup(BitstringActuator::new(
        "",
        OcaBitstring(vec![true; MAX + 1]),
    ));
    assert_eq!(dev.with(h, |a, _| a.get().0.len()), MAX);
    let mut p = Peer::connect(&mut dev);
    let (n,): (u16,) = p
        .call(&mut dev, h.ono(), oca_bitstring_actuator::GET_NR_BITS, &())
        .unwrap();
    assert_eq!(n, u16::MAX);

    let (mut dev, mut p, h) = setup(BitstringSensor::new(""));
    let too_many = OcaBitstring(vec![true; MAX + 1]);
    assert_eq!(dev.with(h, |s, cx| s.set_reading(cx, too_many)), Err(POOR));
    assert!(dev.with(h, |s, _| s.reading().0.is_empty()));
    assert!(changes(&mut p, &mut dev).is_empty());
    let most = OcaBitstring(vec![true; MAX]);
    assert_eq!(dev.with(h, |s, cx| s.set_reading(cx, most)), Ok(()));
    assert_eq!(changes(&mut p, &mut dev).len(), 1);

    // Switch: each name truncated, the list cut to u16::MAX names.
    let names = vec![long.clone(), "B".to_string()];
    let (mut dev, mut p, h) = setup(Switch::new("", names, 0));
    assert_eq!(
        dev.with(h, |s, _| s.position_names()[0].chars().count()),
        MAX
    );
    let r = dev.with(h, |s, cx| {
        anyway_control_device::generated::OcaSwitch::set_position_name(s, cx, 1, long.clone())
    });
    assert_eq!(r, Err(POOR));
    let r = dev.with(h, |s, cx| {
        anyway_control_device::generated::OcaSwitch::set_position_names(
            s,
            cx,
            vec!["A".to_string(), long.clone()],
        )
    });
    assert_eq!(r, Err(POOR));
    assert_eq!(dev.with(h, |s, _| s.position_names()[1].clone()), "B");
    assert!(changes(&mut p, &mut dev).is_empty());

    let many: Vec<String> = (0..=MAX).map(|_| String::new()).collect();
    let (mut dev, mut p, h) = setup(Switch::new("", many, 0));
    assert_eq!(dev.with(h, |s, _| s.position_names().len()), MAX);
    let got: (u16, u16, u16) = p
        .call(&mut dev, h.ono(), oca_switch::GET_POSITION, &())
        .unwrap();
    assert_eq!(got, (0, 0, u16::MAX - 1));
}

#[test]
fn control_rules_are_provisional() {
    let p = anyway_control_device::PROVISIONAL;
    for needle in [
        "a set to the value a property already has answers OK",
        "refuses NaN and the infinities for a float kind",
        "set_reading with a non-finite value keeps the old reading",
        "reading state is always Valid",
        "a ready-made sensor's reading outside its range is clamped",
        "OcaSwitch GetPosition answers min 0",
        "an OcaSwitch position at or beyond the number of names",
        "an OcaSwitch name index at or beyond the number of names",
        "OcaSwitch SetPositionNames with another number of names",
        "OcaBitstringActuator SetSetting with another number of bits",
        "bit number at or beyond the number of bits",
        "OcaBitstringSensor GetBit (an OcaUint8 in the model) answers 1",
        "longer than its u16 wire length",
        "constructor cuts a string, position name or bitstring",
    ] {
        let hits = p.iter().filter(|r| r.contains(needle)).count();
        assert_eq!(hits, 1, "{needle}: {p:#?}");
    }
}
