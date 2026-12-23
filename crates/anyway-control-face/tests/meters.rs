// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The level meters as a controller sees them: who watches, what is told,
//! how often, and that what is not measured is never a low reading.

use anyway_control_device::model::{
    oca_agent, oca_audio_level_sensor, oca_level_sensor, oca_numeric_observer_list as ol, oca_root,
    oca_sensor, oca_subscription_manager as sm, oca_worker, EventId, OcaEvent, OcaEventID,
    OcaLevelMeterLaw, OcaNotificationDeliveryMode, OcaObservationListEventData, OcaProperty,
    OcaSensorReadingState, OcaStatus,
};
use anyway_control_device::ocp1::{decode_pdu, from_bytes, Pdu};
use anyway_control_device::testing::Peer;
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_face::meters::{ASKED_KEEPS_MS, PERIOD_MS, STALE_MS};
use anyway_control_face::numbers::roles;
use anyway_control_face::{Level, MeterFrame, Meters};

fn rig() -> (Device, Meters) {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let meters = Meters::build(&mut dev).unwrap();
    (dev, meters)
}

fn find(dev: &Device, role: &str) -> u32 {
    dev.tree()
        .objects()
        .find(|&o| dev.tree().role(o) == Some(role))
        .unwrap_or_else(|| panic!("no {role}"))
}

fn level(peak_db: f32, rms_db: f32) -> Option<Level> {
    Some(Level::new(peak_db, rms_db))
}

fn subscribe(p: &mut Peer, dev: &mut Device, ono: u32, event: EventId) {
    let ev = OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: event.level,
            event_index: event.index,
        },
    };
    p.call::<_, ()>(
        dev,
        4,
        sm::ADD_SUBSCRIPTION2,
        &(ev, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
    )
    .unwrap();
}

/// The (emitter, event, data) of the notifications waiting, and their bytes.
fn told(p: &mut Peer, dev: &mut Device) -> (Vec<(u32, EventId, Vec<u8>)>, usize) {
    let mut out = Vec::new();
    let mut bytes = 0;
    p.poll(dev);
    for pdu in p.take_notifications() {
        bytes += pdu.len();
        if let Pdu::Notifications2(n) = decode_pdu(&pdu).unwrap().pdu {
            for n in n {
                out.push((n.emitter, n.event, n.data.to_vec()));
            }
        }
    }
    (out, bytes)
}

fn readings(data: &[u8]) -> Vec<f64> {
    from_bytes::<OcaObservationListEventData>(data)
        .unwrap()
        .reading
}

fn frame() -> MeterFrame {
    let mut f = MeterFrame::sized(2, 1, &[1, 2]);
    f.inputs[0] = level(-6.0, -9.0);
    f.outputs[0] = level(f32::NEG_INFINITY, f32::NEG_INFINITY);
    f.receives[0] = level(0.0, -3.0);
    f.sends = vec![vec![level(-20.0, -23.0)], vec![None, level(-30.0, -33.0)]];
    f
}

#[test]
fn nobody_watches_until_a_session_subscribes_and_again_once_it_has_gone() {
    let (mut dev, mut m) = rig();
    m.refresh(&mut dev, 0, &frame().unmeasured()).unwrap();
    assert!(!m.watched(&mut dev, 0));
    let mut p = Peer::connect(&mut dev);
    assert!(!m.watched(&mut dev, 0), "a session alone does not watch");
    let sends = find(&dev, roles::SEND_LEVELS);
    subscribe(&mut p, &mut dev, sends, ol::EVENT_OBSERVATION);
    assert!(m.watched(&mut dev, 0));
    dev.disconnect(p.session());
    assert!(!m.watched(&mut dev, 0));
    // A generic controller that follows one sensor's property watches too.
    let mut p = Peer::connect(&mut dev);
    let one = find(&dev, "Send 2 Channel 2 RMS");
    subscribe(&mut p, &mut dev, one, oca_root::EVENT_PROPERTY_CHANGED);
    assert!(m.watched(&mut dev, 0));
}

#[test]
fn a_controller_that_only_reads_keeps_the_measuring_on_for_a_while() {
    let (mut dev, mut m) = rig();
    m.refresh(&mut dev, 0, &frame().unmeasured()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let x = find(&dev, "Input 1 Peak");
    let (state,): (OcaSensorReadingState,) = p
        .call(&mut dev, x, oca_sensor::GET_READING_STATE, &())
        .unwrap();
    assert_eq!(
        state,
        OcaSensorReadingState::Unknown,
        "nothing measured yet"
    );
    assert!(m.watched(&mut dev, 1_000));
    m.refresh(&mut dev, 1_100, &frame()).unwrap();
    let got: (f32, f32, f32) = p
        .call(&mut dev, x, oca_level_sensor::GET_READING, &())
        .unwrap();
    assert_eq!(got, (-6.0, -144.0, 0.0));
    assert!(m.watched(&mut dev, 1_200));
    assert!(m.watched(&mut dev, 1_199 + ASKED_KEEPS_MS));
    // The reading ends: what it said last is not said any more.
    assert!(!m.watched(&mut dev, 1_200 + ASKED_KEEPS_MS));
    let (reading, _, _): (f32, f32, f32) = p
        .call(&mut dev, x, oca_level_sensor::GET_READING, &())
        .unwrap();
    assert!(reading.is_nan(), "{reading}");
}

#[test]
fn a_list_tells_peak_then_rms_of_each_channel_and_nan_for_one_not_measured() {
    let (mut dev, mut m) = rig();
    let mut p = Peer::connect(&mut dev);
    let lists: Vec<u32> = [
        roles::INPUT_LEVELS,
        roles::OUTPUT_LEVELS,
        roles::RECEIVE_LEVELS,
        roles::SEND_LEVELS,
    ]
    .iter()
    .map(|r| find(&dev, r))
    .collect();
    for &l in &lists {
        subscribe(&mut p, &mut dev, l, ol::EVENT_OBSERVATION);
    }
    m.refresh(&mut dev, 100, &frame()).unwrap();
    let (got, _) = told(&mut p, &mut dev);
    assert_eq!(got.len(), 4);
    let of = |i: usize| readings(&got.iter().find(|g| g.0 == lists[i]).unwrap().2);
    let inputs = of(0);
    assert_eq!(&inputs[..2], &[-6.0, -9.0]);
    assert!(inputs[2].is_nan() && inputs[3].is_nan() && inputs.len() == 4);
    assert_eq!(of(1), [-144.0, -144.0], "digital silence is a reading");
    assert_eq!(of(2), [0.0, -3.0]);
    let sends = of(3);
    assert_eq!(&sends[..2], &[-20.0, -23.0]);
    assert!(sends[2].is_nan() && sends[3].is_nan());
    assert_eq!(&sends[4..], &[-30.0, -33.0]);
    // The list says which object each value is of, in that order.
    let (observed,): (Vec<OcaProperty>,) = p
        .call(&mut dev, lists[3], ol::GET_OBSERVED_PROPERTIES, &())
        .unwrap();
    let names: Vec<&str> = observed
        .iter()
        .map(|o| dev.tree().role(o.o_no).unwrap())
        .collect();
    assert_eq!(names[0], "Send 1 Channel 1 Peak");
    assert_eq!(names[1], "Send 1 Channel 1 RMS");
    assert_eq!(names[5], "Send 2 Channel 2 RMS");
    let (last,): (Vec<f64>,) = p
        .call(&mut dev, lists[1], ol::GET_LAST_OBSERVATION, &())
        .unwrap();
    assert_eq!(last, [-144.0, -144.0]);
}

#[test]
fn each_sensors_state_says_silent_clipped_and_not_measured_apart() {
    let (mut dev, mut m) = rig();
    m.refresh(&mut dev, 0, &frame().unmeasured()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let one = find(&dev, "Input 1 Peak");
    subscribe(&mut p, &mut dev, one, oca_root::EVENT_PROPERTY_CHANGED);
    assert!(m.watched(&mut dev, 0));
    m.refresh(&mut dev, 0, &frame()).unwrap();
    let mut state = |dev: &mut Device, role: &str| -> OcaSensorReadingState {
        let x = find(dev, role);
        let (s,) = p.call(dev, x, oca_sensor::GET_READING_STATE, &()).unwrap();
        s
    };
    use OcaSensorReadingState as S;
    assert_eq!(state(&mut dev, "Input 1 Peak"), S::Valid);
    assert_eq!(state(&mut dev, "Input 2 Peak"), S::Unknown);
    assert_eq!(state(&mut dev, "Input 2 RMS"), S::Unknown);
    assert_eq!(state(&mut dev, "Output 1 Peak"), S::Underrange);
    assert_eq!(state(&mut dev, "Receive 1 Peak"), S::Overrange);
    assert_eq!(state(&mut dev, "Receive 1 RMS"), S::Valid);
    // The measuring stops: every one is unknown, none keeps its last level.
    m.refresh(&mut dev, 100, &frame().unmeasured()).unwrap();
    for role in ["Input 1 Peak", "Output 1 RMS", "Receive 1 Peak"] {
        assert_eq!(state(&mut dev, role), S::Unknown, "{role}");
    }
    let mut p = Peer::connect(&mut dev);
    for (role, law) in [
        ("Input 1 Peak", OcaLevelMeterLaw::Peak),
        ("Input 1 RMS", OcaLevelMeterLaw::RMS),
    ] {
        let x = find(&dev, role);
        let got: (OcaLevelMeterLaw,) = p
            .call(&mut dev, x, oca_audio_level_sensor::GET_LAW, &())
            .unwrap();
        assert_eq!(got.0, law);
    }
}

fn wide(channels: usize) -> MeterFrame {
    let mut f = MeterFrame::default();
    f.inputs = vec![level(-6.0, -9.0); channels];
    f.outputs = f.inputs.clone();
    f.receives = f.inputs.clone();
    f.sends = vec![vec![level(-6.0, -9.0); 8]; channels.div_ceil(8)];
    f
}

/// Notifications and bytes told in ten seconds to a session subscribed to
/// `events` of every meter object of a device of `channels`.
fn ten_seconds(channels: usize, lists_only: bool) -> (usize, usize) {
    let (mut dev, mut m) = rig();
    let mut f = wide(channels);
    m.refresh(&mut dev, 0, &f.unmeasured()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let block = find(&dev, roles::METERS);
    let members: Vec<u32> = dev.tree().children(block).to_vec();
    for ono in members {
        let list = dev.tree().role(ono).unwrap().ends_with(" Levels");
        if list && lists_only {
            subscribe(&mut p, &mut dev, ono, ol::EVENT_OBSERVATION);
        } else if !list && !lists_only {
            subscribe(&mut p, &mut dev, ono, oca_root::EVENT_PROPERTY_CHANGED);
        }
    }
    let (mut n, mut bytes) = (0, 0);
    for k in 1..=100u64 {
        // Every reading differs from the last.
        for l in f.inputs.iter_mut().chain(&mut f.outputs) {
            *l = level(-6.0 - (k % 7) as f32, -9.0 - (k % 5) as f32);
        }
        assert!(m.watched(&mut dev, k * PERIOD_MS));
        m.refresh(&mut dev, k * PERIOD_MS, &f).unwrap();
        let (got, b) = told(&mut p, &mut dev);
        n += got.len();
        bytes += b;
    }
    assert!(dev.is_open(p.session()));
    (n, bytes)
}

#[test]
fn a_watcher_of_the_lists_gets_forty_updates_a_second_for_two_channels_or_sixty_four() {
    let (few, small) = ten_seconds(2, true);
    let (many, large) = ten_seconds(64, true);
    assert_eq!((few, many), (400, 400));
    println!("10 s of the four lists: 2 channels {small} B, 64 channels {large} B");
    assert!(large < 10 * 45_000, "{large}");
}

#[test]
fn a_watcher_of_every_sensor_is_held_to_a_bounded_rate_too() {
    let (many, _) = ten_seconds(64, false);
    // 512 sensors: one change of state each at first, and 100 readings a second.
    assert!(many <= 512 + 512 * 3, "{many}");
    assert!(many >= 512, "{many}");
}

#[test]
fn a_channel_that_goes_leaves_the_list_and_its_sensors_say_nothing_more() {
    let (mut dev, mut m) = rig();
    m.refresh(&mut dev, 0, &frame()).unwrap();
    let mut fewer = frame();
    fewer.sends.pop();
    m.refresh(&mut dev, 100, &fewer).unwrap();
    let mut p = Peer::connect(&mut dev);
    let list = find(&dev, roles::SEND_LEVELS);
    let (last,): (Vec<f64>,) = p
        .call(&mut dev, list, ol::GET_LAST_OBSERVATION, &())
        .unwrap();
    assert_eq!(last, [-20.0, -23.0]);
    let gone = find(&dev, "Send 2 Channel 2 Peak");
    let (state,): (OcaSensorReadingState,) = p
        .call(&mut dev, gone, oca_sensor::GET_READING_STATE, &())
        .unwrap();
    assert_eq!(state, OcaSensorReadingState::Unknown);
    // A send there again uses the same sensors.
    let objects = dev.tree().objects().count();
    m.refresh(&mut dev, 200, &frame()).unwrap();
    assert_eq!(dev.tree().objects().count(), objects);
}

/// Every meter object: the lists and the sensors.
fn meters_of(dev: &Device) -> Vec<u32> {
    let block = find(dev, roles::METERS);
    dev.tree().children(block).to_vec()
}

#[test]
fn no_meter_can_be_locked_or_set() {
    let (mut dev, mut m) = rig();
    m.refresh(&mut dev, 0, &frame()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let all = meters_of(&dev);
    assert_eq!(all.len(), 4 + 2 * 7);
    for ono in all {
        let role = dev.tree().role(ono).unwrap().to_string();
        let lockable: (bool,) = p.call(&mut dev, ono, oca_root::GET_LOCKABLE, &()).unwrap();
        assert_eq!(lockable, (false,), "{role}");
        for lock in [
            oca_root::SET_LOCK_NO_READ_WRITE,
            oca_root::SET_LOCK_NO_WRITE,
        ] {
            let r = p.call::<_, ()>(&mut dev, ono, lock, &());
            assert_eq!(r, Err(OcaStatus::NotImplemented), "{role}");
        }
        // Read-only, which B.3.1 asks of what is not lockable.
        let set_label = if role.ends_with(" Levels") {
            oca_agent::SET_LABEL
        } else {
            let r = p.call::<_, ()>(&mut dev, ono, oca_worker::SET_ENABLED, &(false,));
            assert_eq!(r, Err(OcaStatus::NotImplemented), "{role}");
            let r = p.call::<_, ()>(&mut dev, ono, oca_worker::SET_LATENCY, &(1.0f32,));
            assert_eq!(r, Err(OcaStatus::NotImplemented), "{role}");
            oca_worker::SET_LABEL
        };
        let r = p.call::<_, ()>(&mut dev, ono, set_label, &("x".to_string(),));
        assert_eq!(r, Err(OcaStatus::NotImplemented), "{role}");
    }
}

#[test]
fn the_lists_forget_their_values_when_the_last_watcher_goes() {
    let (mut dev, mut m) = rig();
    let mut p = Peer::connect(&mut dev);
    let list = find(&dev, roles::OUTPUT_LEVELS);
    subscribe(&mut p, &mut dev, list, ol::EVENT_OBSERVATION);
    assert!(m.watched(&mut dev, 0));
    m.refresh(&mut dev, 0, &frame()).unwrap();
    dev.disconnect(p.session());
    // The host is not asked to do it: it only stops measuring.
    assert!(!m.watched(&mut dev, 100));
    let mut p = Peer::connect(&mut dev);
    let (last,): (Vec<f64>,) = p
        .call(&mut dev, list, ol::GET_LAST_OBSERVATION, &())
        .unwrap();
    assert!(
        last.len() == 2 && last.iter().all(|v| v.is_nan()),
        "{last:?}"
    );
}

#[test]
fn nothing_is_measured_while_notifications_are_off() {
    let (mut dev, mut m) = rig();
    let mut p = Peer::connect(&mut dev);
    for role in [roles::OUTPUT_LEVELS, roles::SEND_LEVELS] {
        let list = find(&dev, role);
        subscribe(&mut p, &mut dev, list, ol::EVENT_OBSERVATION);
    }
    assert!(m.watched(&mut dev, 0));
    p.call::<_, ()>(&mut dev, 4, sm::DISABLE_NOTIFICATIONS, &())
        .unwrap();
    assert!(!m.watched(&mut dev, 100), "nobody would be told");
    p.call::<_, ()>(&mut dev, 4, sm::RE_ENABLE_NOTIFICATIONS, &())
        .unwrap();
    assert!(m.watched(&mut dev, 200), "the subscriptions stand");
}

#[test]
fn the_sensors_are_left_alone_while_only_the_lists_are_watched() {
    let (mut dev, mut m) = rig();
    let mut p = Peer::connect(&mut dev);
    let list = find(&dev, roles::RECEIVE_LEVELS);
    subscribe(&mut p, &mut dev, list, ol::EVENT_OBSERVATION);
    assert!(m.watched(&mut dev, 0));
    m.refresh(&mut dev, 0, &frame()).unwrap();
    let x = find(&dev, "Receive 1 RMS");
    let read = |p: &mut Peer, dev: &mut Device| -> (OcaSensorReadingState, f32) {
        let (state,) = p.call(dev, x, oca_sensor::GET_READING_STATE, &()).unwrap();
        let (reading, _, _): (f32, f32, f32) =
            p.call(dev, x, oca_level_sensor::GET_READING, &()).unwrap();
        (state, reading)
    };
    let (state, reading) = read(&mut p, &mut dev);
    assert!(state == OcaSensorReadingState::Unknown && reading.is_nan());
    // Having been read, they are set from the next period on.
    assert!(m.watched(&mut dev, 100));
    m.refresh(&mut dev, 100, &frame()).unwrap();
    assert_eq!(read(&mut p, &mut dev), (OcaSensorReadingState::Valid, -3.0));
    // And unknown again, not standing at that, once nobody reads them.
    assert!(m.watched(&mut dev, 200));
    let later = 300 + ASKED_KEEPS_MS;
    assert!(m.watched(&mut dev, later), "the list is watched still");
    m.refresh(&mut dev, later, &frame()).unwrap();
    let (state, reading) = read(&mut p, &mut dev);
    assert!(state == OcaSensorReadingState::Unknown && reading.is_nan());
}

#[test]
fn a_controller_can_set_nothing_of_a_list() {
    let (mut dev, _m) = rig();
    let mut p = Peer::connect(&mut dev);
    let list = find(&dev, roles::SEND_LEVELS);
    let r = p.call::<_, ()>(&mut dev, list, ol::SET_PERIOD, &(0.001f32,));
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let r = p.call::<_, ()>(
        &mut dev,
        list,
        ol::SET_OBSERVED_PROPERTIES,
        &(Vec::<OcaProperty>::new(),),
    );
    assert_eq!(r, Err(OcaStatus::NotImplemented));
}

#[test]
fn a_sensor_says_at_once_that_it_has_no_reading_any_more() {
    let (mut dev, mut m) = rig();
    // 512 sensors: each waits 5.12 s between two readings told.
    let f = wide(64);
    m.refresh(&mut dev, 0, &f.unmeasured()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let x = find(&dev, "Output 64 Peak");
    subscribe(&mut p, &mut dev, x, oca_root::EVENT_PROPERTY_CHANGED);
    assert!(m.watched(&mut dev, 0));
    m.refresh(&mut dev, 100, &f).unwrap();
    assert_eq!(
        told(&mut p, &mut dev).0.len(),
        2,
        "its state and its reading"
    );
    m.refresh(&mut dev, 200, &f.unmeasured()).unwrap();
    let (got, _) = told(&mut p, &mut dev);
    assert_eq!(got.len(), 2, "both again, 100 ms after");
    // Property 3.1 (the state) Unknown, then 4.1 (the reading) NaN.
    assert_eq!(
        got[0].2,
        [0, 3, 0, 1, OcaSensorReadingState::Unknown.value(), 1]
    );
    assert_eq!(got[1].2[..4], [0, 4, 0, 1]);
    let reading = f32::from_be_bytes(got[1].2[4..8].try_into().unwrap());
    assert!(reading.is_nan(), "{reading}");
    // Said once; and a flapping channel is held to its interval.
    for k in 3..20u64 {
        let now = if k % 2 == 1 { &f } else { &f.unmeasured() };
        m.refresh(&mut dev, k * 100, now).unwrap();
    }
    assert!(told(&mut p, &mut dev).0.is_empty());
}

#[test]
fn values_do_not_stand_when_the_host_is_held_up() {
    let (mut dev, mut m) = rig();
    let mut p = Peer::connect(&mut dev);
    let list = find(&dev, roles::SEND_LEVELS);
    let x = find_after(&mut dev, &mut m, "Send 1 Channel 1 Peak");
    subscribe(&mut p, &mut dev, list, ol::EVENT_OBSERVATION);
    subscribe(&mut p, &mut dev, x, oca_root::EVENT_PROPERTY_CHANGED);
    assert!(m.watched(&mut dev, 0));
    m.refresh(&mut dev, 0, &frame()).unwrap();
    told(&mut p, &mut dev);
    assert!(m.watched(&mut dev, STALE_MS - 1));
    assert!(told(&mut p, &mut dev).0.is_empty(), "not yet");
    assert!(m.watched(&mut dev, STALE_MS), "still watched");
    let (got, _) = told(&mut p, &mut dev);
    let of_list: Vec<_> = got.iter().filter(|g| g.0 == list).collect();
    assert_eq!(of_list.len(), 1, "told once that nothing is known");
    assert!(readings(&of_list[0].2).iter().all(|v| v.is_nan()));
    assert_eq!(got.iter().filter(|g| g.0 == x).count(), 2);
    assert!(m.watched(&mut dev, 2 * STALE_MS));
    assert!(told(&mut p, &mut dev).0.is_empty(), "and not again");
    m.refresh(&mut dev, 2 * STALE_MS, &frame()).unwrap();
    let (got, _) = told(&mut p, &mut dev);
    let again = got.iter().find(|g| g.0 == list).unwrap();
    assert_eq!(readings(&again.2)[0], -20.0, "it goes on");
}

/// The sensor of `role`, once the frame's channels have theirs.
fn find_after(dev: &mut Device, m: &mut Meters, role: &str) -> u32 {
    m.refresh(dev, 0, &frame().unmeasured()).unwrap();
    find(dev, role)
}
