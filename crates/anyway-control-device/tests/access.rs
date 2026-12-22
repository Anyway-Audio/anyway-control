// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Per-session access levels: which methods are reads (a table pinning
//! every method of every class), what a read-only session is answered,
//! that nothing it is refused runs, and the read-only share of the session
//! table.

use anyway_control_device::controls::*;
use anyway_control_device::testing::{Echo, Peer};
use anyway_control_device::{
    is_read, method_access, Access, Block, Device, DeviceInfo, Limits, Need, SessionId,
};
use anyway_control_model::{
    object_numbers, oca_block, oca_device_manager, oca_gain, oca_root, oca_subscription_manager,
    MethodId, OcaBitstring, OcaLockState, OcaStatus, TypeDesc, CLASSES,
};
use anyway_control_ocp1::{decode_pdu, encode_pdu, Command, KeepAlive, Pdu, Rng};
use std::collections::BTreeMap;

/// Every method of every class (each class's own, current names) and its
/// need, read, operate or administer, as reviewed. A method the model adds,
/// or one whose class or name changes, fails `every_method_is_classified`
/// until it is written here on purpose.
const TABLE: &str = include_str!("access_table.txt");

/// A need as the table writes it.
fn need_name(need: Need) -> &'static str {
    match need {
        Need::Read => "read",
        Need::Operate => "operate",
        Need::Administer => "administer",
        _ => "unknown",
    }
}

/// The classification of every method of every class, by the rule in force:
/// "Class.Method" to "read", "operate" or "administer". A read by the need
/// is a read by `is_read`, and the other way round.
fn classified() -> BTreeMap<String, &'static str> {
    let mut map = BTreeMap::new();
    for class in CLASSES {
        for m in class.methods.iter().filter(|m| m.alias_of.is_none()) {
            let need = method_access(class, m.id);
            assert_eq!(
                need == Need::Read,
                is_read(class, m.id),
                "{}.{}",
                class.name,
                m.name
            );
            map.insert(format!("{}.{}", class.name, m.name), need_name(need));
        }
        // OcaRoot's lock methods, whose need depends on the class they are
        // called on.
        let lock = method_access(class, oca_root::SET_LOCK_NO_WRITE);
        for m in [oca_root::SET_LOCK_NO_READ_WRITE, oca_root::UNLOCK] {
            assert_eq!(method_access(class, m), lock, "{}", class.name);
        }
        map.insert(format!("{}.(lock)", class.name), need_name(lock));
    }
    map
}

#[test]
fn every_method_is_classified() {
    let mut table = BTreeMap::new();
    for line in TABLE
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let (site, kind) = line
            .split_once(' ')
            .expect("\"Class.Method read|operate|administer\"");
        assert!(["read", "operate", "administer"].contains(&kind), "{line}");
        assert!(
            table.insert(site.to_string(), kind).is_none(),
            "twice: {site}"
        );
    }
    let found = classified();
    let mut wrong = Vec::new();
    for (site, kind) in &found {
        match table.get(site) {
            None => wrong.push(format!("not in the table: {site} {kind}")),
            Some(k) if k != kind => wrong.push(format!("{site}: table {k}, rule {kind}")),
            Some(_) => {}
        }
    }
    for site in table.keys().filter(|s| !found.contains_key(*s)) {
        wrong.push(format!("not in the model: {site}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // The table is not empty, and most of the model is reads; of the rest,
    // some are everyday changes and more are administration.
    let count = |k: &str| found.values().filter(|v| **v == k).count();
    let (reads, operate, administer) = (count("read"), count("operate"), count("administer"));
    assert!(
        reads > 200 && operate > 50 && administer > operate,
        "{reads} read, {operate} operate, {administer} administer of {}",
        found.len()
    );
}

/// Sampled inputs for `m` (an opaque last input gets fixed bytes); `None`
/// when one cannot be drawn.
fn sampled_inputs(m: &anyway_control_model::MethodInfo, rng: &mut Rng) -> Option<(u8, Vec<u8>)> {
    let mut params = Vec::new();
    for (i, input) in m.inputs.iter().enumerate() {
        let last = i + 1 == m.inputs.len();
        match (&input.ty, last) {
            (TypeDesc::Opaque(_), true) => params.extend([0xAA, 0xBB]),
            (ty, _) => params.extend(anyway_control_ocp1::sample(ty, rng)?),
        }
    }
    Some((u8::try_from(m.inputs.len()).unwrap(), params))
}

/// Sends one command (response required) on `peer`'s session; its status
/// and output bytes.
fn raw_call(
    dev: &mut Device,
    peer: &mut Peer,
    ono: u32,
    method: MethodId,
    param_count: u8,
    params: &[u8],
) -> (OcaStatus, Vec<u8>) {
    let handle = 77;
    let mut pdu = Vec::new();
    let command = Command {
        handle,
        target: ono,
        method,
        param_count,
        params,
    };
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages: vec![command],
        },
        &mut pdu,
    )
    .unwrap();
    for back in peer.send_raw(dev, &pdu) {
        let decoded = decode_pdu(&back).unwrap();
        if let Pdu::Responses(responses) = decoded.pdu {
            if let Some(r) = responses.iter().find(|r| r.handle == handle) {
                return (r.oca_status().unwrap(), r.params.to_vec());
            }
        }
    }
    panic!("no response from {ono} to {method:?}");
}

/// Every method of every class, own and inherited, called with sampled
/// inputs on an `Echo` of the class from a read-only session: exactly the
/// methods outside the read set answer `PermissionDenied`, and for those
/// nothing ran (the `Echo` recorded no call, no lock was set); the reads
/// answer with the status a full session gets. The same calls from a full session never
/// answer `PermissionDenied`.
#[test]
fn read_only_session_on_every_method_of_every_class() {
    let mut rng = Rng::new(5);
    let (mut denied, mut allowed) = (0, 0);
    for class in CLASSES {
        let mut dev = Device::new(DeviceInfo::default(), Limits::default());
        let root = dev.root();
        let echo = dev
            .add_at(root, 20000, "echo", Echo::new(class, 3))
            .unwrap();
        let mut ro = Peer::connect_with(&mut dev, Access::ReadOnly);
        let mut full = Peer::connect(&mut dev);
        assert_eq!(dev.access(ro.session()), Some(Access::ReadOnly));
        let mut level = Some(*class);
        while let Some(k) = level {
            for m in k.methods.iter().filter(|m| m.alias_of.is_none()) {
                let site = format!("{} ({}.{})", class.name, k.name, m.name);
                let Some((count, params)) = sampled_inputs(m, &mut rng) else {
                    continue;
                };
                let before = dev.with(echo, |e, _| e.calls.len());
                let (ro_status, _) = raw_call(&mut dev, &mut ro, 20000, m.id, count, &params);
                let after = dev.with(echo, |e, _| e.calls.len());
                let locked = dev.tree().lock(20000);
                let (status, _) = raw_call(&mut dev, &mut full, 20000, m.id, count, &params);
                assert_ne!(status, OcaStatus::PermissionDenied, "{site}: full session");
                if is_read(class, m.id) {
                    // Answered as the full session is (the Echo draws its
                    // values afresh each call, so the status compares).
                    assert_eq!(ro_status, status, "{site}");
                    if m.id.level > 1 {
                        assert_eq!(after, before + 1, "{site}: not run");
                    }
                    allowed += 1;
                } else {
                    assert_eq!(ro_status, OcaStatus::PermissionDenied, "{site}");
                    assert_eq!(after, before, "{site}: ran");
                    assert_eq!(locked, (OcaLockState::NoLock, None), "{site}");
                    denied += 1;
                }
                // A full session's lock would hide the next read-only
                // answer behind Locked: undo it.
                let _ = raw_call(&mut dev, &mut full, 20000, oca_root::UNLOCK, 0, &[]);
            }
            level = k.parent;
        }
    }
    assert!(
        denied > 500 && allowed > 1000,
        "denied {denied}, allowed {allowed}"
    );
}

/// A device with one of every ready-made object.
fn every_ready_made() -> Device {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let b = dev.add(root, "Block", Block::new()).unwrap();
    dev.add(b, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    dev.add(b, "Mute", Mute::new("Mute", false)).unwrap();
    dev.add(b, "Polarity", Polarity::new("Polarity", false))
        .unwrap();
    dev.add(b, "Delay", Delay::new("Delay", 0.0..=1.0, 0.0))
        .unwrap();
    let names = vec!["A".to_string(), "B".to_string()];
    dev.add(b, "Switch", Switch::new("Switch", names, 0))
        .unwrap();
    dev.add(b, "Level", LevelSensor::new("Level", -80.0..=0.0))
        .unwrap();
    dev.add(b, "Bool", BooleanActuator::new("Bool", false))
        .unwrap();
    dev.add(b, "BoolS", BooleanSensor::new("BoolS")).unwrap();
    dev.add(b, "I8", Int8Actuator::new("I8", -1..=1, 0))
        .unwrap();
    dev.add(b, "I16", Int16Actuator::new("I16", -1..=1, 0))
        .unwrap();
    dev.add(b, "I32", Int32Actuator::new("I32", -1..=1, 0))
        .unwrap();
    dev.add(b, "I64", Int64Actuator::new("I64", -1..=1, 0))
        .unwrap();
    dev.add(b, "U8", Uint8Actuator::new("U8", 0..=1, 0))
        .unwrap();
    dev.add(b, "U16", Uint16Actuator::new("U16", 0..=1, 0))
        .unwrap();
    dev.add(b, "U32", Uint32Actuator::new("U32", 0..=1, 0))
        .unwrap();
    dev.add(b, "U64", Uint64Actuator::new("U64", 0..=1, 0))
        .unwrap();
    dev.add(b, "F32", Float32Actuator::new("F32", 0.0..=1.0, 0.0))
        .unwrap();
    dev.add(b, "F64", Float64Actuator::new("F64", 0.0..=1.0, 0.0))
        .unwrap();
    dev.add(b, "I8S", Int8Sensor::new("I8S", -1..=1)).unwrap();
    dev.add(b, "I16S", Int16Sensor::new("I16S", -1..=1))
        .unwrap();
    dev.add(b, "I32S", Int32Sensor::new("I32S", -1..=1))
        .unwrap();
    dev.add(b, "I64S", Int64Sensor::new("I64S", -1..=1))
        .unwrap();
    dev.add(b, "U8S", Uint8Sensor::new("U8S", 0..=1)).unwrap();
    dev.add(b, "U16S", Uint16Sensor::new("U16S", 0..=1))
        .unwrap();
    dev.add(b, "U32S", Uint32Sensor::new("U32S", 0..=1))
        .unwrap();
    dev.add(b, "U64S", Uint64Sensor::new("U64S", 0..=1))
        .unwrap();
    dev.add(b, "F32S", Float32Sensor::new("F32S", 0.0..=1.0))
        .unwrap();
    dev.add(b, "F64S", Float64Sensor::new("F64S", 0.0..=1.0))
        .unwrap();
    dev.add(b, "Str", StringActuator::new("Str", "x")).unwrap();
    dev.add(b, "StrS", StringSensor::new("StrS")).unwrap();
    let bits = OcaBitstring(vec![false, true]);
    dev.add(b, "Bits", BitstringActuator::new("Bits", bits))
        .unwrap();
    dev.add(b, "BitsS", BitstringSensor::new("BitsS")).unwrap();
    dev
}

/// Every object's state as a full session reads it: each read method of
/// its class whose name starts with `Get`, called with inputs drawn from
/// one seed, answered (status and outputs).
fn snapshot(dev: &mut Device, full: &mut Peer) -> Vec<(u32, MethodId, OcaStatus, Vec<u8>)> {
    let mut rng = Rng::new(9);
    let mut shot = Vec::new();
    let objects: Vec<u32> = dev.tree().objects().collect();
    for ono in objects {
        let class = dev.tree().class(ono).unwrap();
        let mut level = Some(class);
        while let Some(k) = level {
            for m in k.methods.iter().filter(|m| m.alias_of.is_none()) {
                if !m.name.starts_with("Get") {
                    continue;
                }
                let Some((count, params)) = sampled_inputs(m, &mut rng) else {
                    continue;
                };
                let (status, out) = raw_call(dev, full, ono, m.id, count, &params);
                shot.push((ono, m.id, status, out));
            }
            level = k.parent;
        }
    }
    shot
}

/// Every method of every object of a device holding every ready-made
/// object (block, managers, every control), called from a read-only
/// session with sampled inputs: `PermissionDenied` exactly outside the
/// read set, and the device's state, as a full session reads it, unchanged.
#[test]
fn read_only_session_changes_no_ready_made_object() {
    let mut dev = every_ready_made();
    let mut full = Peer::connect(&mut dev);
    let mut ro = Peer::connect_with(&mut dev, Access::ReadOnly);
    let before = snapshot(&mut dev, &mut full);
    let mut rng = Rng::new(13);
    let objects: Vec<u32> = dev.tree().objects().collect();
    let mut denied = 0;
    for &ono in &objects {
        let class = dev.tree().class(ono).unwrap();
        let mut level = Some(class);
        while let Some(k) = level {
            for m in k.methods.iter().filter(|m| m.alias_of.is_none()) {
                let Some((count, params)) = sampled_inputs(m, &mut rng) else {
                    continue;
                };
                let (status, _) = raw_call(&mut dev, &mut ro, ono, m.id, count, &params);
                let site = format!("{ono} {}.{}", k.name, m.name);
                if is_read(class, m.id) {
                    assert_ne!(status, OcaStatus::PermissionDenied, "{site}");
                } else {
                    assert_eq!(status, OcaStatus::PermissionDenied, "{site}");
                    denied += 1;
                }
            }
            level = k.parent;
        }
    }
    assert!(denied > 100, "{denied}");
    // The read-only session's subscriptions (reads) go before comparing.
    dev.disconnect(ro.session());
    assert_eq!(before, snapshot(&mut dev, &mut full));
    for ono in objects {
        assert_eq!(dev.tree().lock(ono), (OcaLockState::NoLock, None), "{ono}");
    }
}

/// A read-only session cannot lock anything (the root block, the device
/// manager, an object), nor turn notifications off; it can subscribe and
/// is notified of a full session's change.
#[test]
fn read_only_cannot_lock_or_silence_but_is_notified() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let gain = dev
        .add(root, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let mut ro = Peer::connect_with(&mut dev, Access::ReadOnly);
    let mut full = Peer::connect(&mut dev);
    for ono in [root.ono(), object_numbers::DEVICE_MANAGER, gain.ono()] {
        for method in [
            oca_root::SET_LOCK_NO_WRITE,
            oca_root::SET_LOCK_NO_READ_WRITE,
        ] {
            assert_eq!(
                ro.call::<(), ()>(&mut dev, ono, method, &()),
                Err(OcaStatus::PermissionDenied)
            );
        }
        assert_eq!(dev.tree().lock(ono), (OcaLockState::NoLock, None));
    }
    let sm = object_numbers::SUBSCRIPTION_MANAGER;
    assert_eq!(
        ro.call::<(), ()>(
            &mut dev,
            sm,
            oca_subscription_manager::DISABLE_NOTIFICATIONS,
            &()
        ),
        Err(OcaStatus::PermissionDenied)
    );
    // Subscribe (new style, Normal delivery) to the gain's PropertyChanged.
    let event = anyway_control_model::OcaEvent {
        emitter_o_no: gain.ono(),
        event_id: anyway_control_model::OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let add = (
        event.clone(),
        anyway_control_model::OcaNotificationDeliveryMode::Normal,
        anyway_control_model::OcaNetworkAddress::default(),
    );
    assert_eq!(
        ro.call::<_, ()>(
            &mut dev,
            sm,
            oca_subscription_manager::ADD_SUBSCRIPTION2,
            &add
        ),
        Ok(())
    );
    // A delivery elsewhere is refused for every session (no UDP here).
    let lightweight = (
        event,
        anyway_control_model::OcaNotificationDeliveryMode::Lightweight,
        anyway_control_model::OcaNetworkAddress::default(),
    );
    assert_eq!(
        ro.call::<_, ()>(
            &mut dev,
            sm,
            oca_subscription_manager::ADD_SUBSCRIPTION2,
            &lightweight
        ),
        Err(OcaStatus::NotImplemented)
    );
    assert_eq!(
        ro.call::<_, ()>(&mut dev, gain.ono(), oca_gain::SET_GAIN, &(-3.0f32,)),
        Err(OcaStatus::PermissionDenied)
    );
    assert_eq!(dev.with(gain, |g, _| g.get()), 0.0);
    assert_eq!(
        full.call::<_, ()>(&mut dev, gain.ono(), oca_gain::SET_GAIN, &(-6.0f32,)),
        Ok(())
    );
    ro.poll(&mut dev);
    assert_eq!(ro.take_notifications().len(), 1);
    // Reads answer as for anybody.
    let (g, _, _): (f32, f32, f32) = ro
        .call(&mut dev, gain.ono(), oca_gain::GET_GAIN, &())
        .unwrap();
    assert_eq!(g, -6.0);
    let found: Result<(Vec<anyway_control_model::OcaActionObjectSearchResult>,), _> = ro.call(
        &mut dev,
        root.ono(),
        oca_block::FIND_ACTION_OBJECTS_BY_ROLE,
        &(
            "Gain".to_string(),
            anyway_control_model::OcaStringComparisonType::Exact,
            anyway_control_model::OcaClassID(Vec::new()),
            anyway_control_model::OcaActionObjectSearchResultFlags::ONo,
        ),
    );
    assert_eq!(found.map(|f| f.0.len()), Ok(1));
    // A device-manager write is refused before any hook or lock.
    assert_eq!(
        ro.call::<_, ()>(
            &mut dev,
            object_numbers::DEVICE_MANAGER,
            oca_device_manager::SET_DEVICE_NAME,
            &("x".to_string(),)
        ),
        Err(OcaStatus::PermissionDenied)
    );
}

/// A read-only session answers `PermissionDenied`, not `Locked`, under
/// another session's lock: access is checked first.
#[test]
fn access_is_checked_before_locks() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let gain = dev
        .add(root, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let mut full = Peer::connect(&mut dev);
    let mut ro = Peer::connect_with(&mut dev, Access::ReadOnly);
    full.call::<(), ()>(&mut dev, gain.ono(), oca_root::SET_LOCK_NO_WRITE, &())
        .unwrap();
    assert_eq!(
        ro.call::<_, ()>(&mut dev, gain.ono(), oca_gain::SET_GAIN, &(-3.0f32,)),
        Err(OcaStatus::PermissionDenied)
    );
}

/// Raising a session takes effect at its next command; lowering one
/// releases its locks and its notifications-off.
#[test]
fn set_access_raises_and_lowers() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let gain = dev
        .add(root, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let mut peer = Peer::connect_with(&mut dev, Access::ReadOnly);
    let set = |dev: &mut Device, peer: &mut Peer| {
        peer.call::<_, ()>(dev, gain.ono(), oca_gain::SET_GAIN, &(-3.0f32,))
    };
    assert_eq!(set(&mut dev, &mut peer), Err(OcaStatus::PermissionDenied));
    assert!(dev.set_access(peer.session(), Access::Full));
    assert_eq!(set(&mut dev, &mut peer), Ok(()));
    peer.call::<(), ()>(&mut dev, root.ono(), oca_root::SET_LOCK_NO_WRITE, &())
        .unwrap();
    let sm = object_numbers::SUBSCRIPTION_MANAGER;
    peer.call::<(), ()>(
        &mut dev,
        sm,
        oca_subscription_manager::DISABLE_NOTIFICATIONS,
        &(),
    )
    .unwrap();
    assert!(dev.set_access(peer.session(), Access::ReadOnly));
    assert_eq!(dev.tree().lock(root.ono()), (OcaLockState::NoLock, None));
    // Notifications are on again: a subscriber hears a change.
    let mut other = Peer::connect(&mut dev);
    let event = anyway_control_model::OcaEvent {
        emitter_o_no: gain.ono(),
        event_id: anyway_control_model::OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let add = (
        event,
        anyway_control_model::OcaNotificationDeliveryMode::Normal,
        anyway_control_model::OcaNetworkAddress::default(),
    );
    other
        .call::<_, ()>(
            &mut dev,
            sm,
            oca_subscription_manager::ADD_SUBSCRIPTION2,
            &add,
        )
        .unwrap();
    other
        .call::<_, ()>(&mut dev, gain.ono(), oca_gain::SET_GAIN, &(-9.0f32,))
        .unwrap();
    other.poll(&mut dev);
    assert_eq!(other.take_notifications().len(), 1);
    assert_eq!(set(&mut dev, &mut peer), Err(OcaStatus::PermissionDenied));
    assert!(!dev.set_access(SessionId(999), Access::Full));
}

/// Read-only sessions get `Limits::read_only_seats` (half the table by
/// default): past it a newcomer is refused while they are fresh, and the
/// rest of the table stays for full sessions.
#[test]
fn read_only_sessions_get_half_the_table() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    assert_eq!(Limits::default().read_only_seats(), 8);
    let mut ro = Vec::new();
    for _ in 0..8 {
        ro.push(dev.connect_with(0, Access::ReadOnly).unwrap().session);
    }
    assert!(dev.connect_with(0, Access::ReadOnly).is_none());
    for _ in 0..8 {
        dev.connect(0).unwrap();
    }
    assert_eq!(dev.sessions_open(), 16);
    assert_eq!(dev.read_only_sessions_open(), 8);
    // Full table, everyone idle long enough: a read-only newcomer takes
    // the place of a read-only session, never of a full one.
    let admitted = dev.connect_with(60_000, Access::ReadOnly).unwrap();
    assert!(admitted.evicted.is_some_and(|e| ro.contains(&e)));
    assert_eq!(dev.read_only_sessions_open(), 8);
    assert_eq!(dev.sessions_open(), 16);
}

/// A read-only newcomer past its share takes the place of an idle
/// read-only session (none with a trusted heartbeat), never a full one.
#[test]
fn read_only_newcomer_evicts_only_idle_read_only() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let full = dev.connect(0).unwrap().session;
    let mut ro = Vec::new();
    for _ in 0..8 {
        ro.push(Peer::connect_with(&mut dev, Access::ReadOnly));
    }
    // Every read-only session keeps a trusted heartbeat but one, which
    // turns its heartbeat off; until it has been idle long enough nobody
    // may be evicted.
    for (i, p) in ro.iter_mut().enumerate() {
        p.now = 1_000;
        if i == 3 {
            p.send_raw(&mut dev, &keep_alive_zero());
        } else {
            p.keep_alive(&mut dev, KeepAlive::Seconds(10));
        }
    }
    assert!(dev.connect_with(25_000, Access::ReadOnly).is_none());
    for (i, p) in ro.iter_mut().enumerate() {
        if i != 3 {
            p.now = 31_000;
            p.keep_alive(&mut dev, KeepAlive::Seconds(10));
        }
    }
    let admitted = dev.connect_with(32_000, Access::ReadOnly).unwrap();
    assert_eq!(admitted.evicted, Some(ro[3].session()));
    assert!(dev.is_open(full));
    assert_eq!(dev.read_only_sessions_open(), 8);
}

/// A keep-alive of interval 0: the session's heartbeat goes off.
fn keep_alive_zero() -> Vec<u8> {
    // Sync, version 1, size 11, type 4, count 1, two bytes of seconds.
    vec![0x3B, 0, 1, 0, 0, 0, 11, 4, 0, 1, 0, 0]
}

/// A table full of read-only sessions (their share raised to the whole
/// table, every one with a trusted heartbeat and fresh): a full session
/// still gets in, in place of the read-only session silent longest.
#[test]
fn full_session_gets_in_past_a_table_of_read_only() {
    let mut limits = Limits::default();
    limits.max_read_only_sessions = Some(limits.max_sessions);
    // No seat kept for an admin: this is about the read-only share.
    limits.admin_seats = 0;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let mut ro = Vec::new();
    for i in 0..16 {
        let mut p = Peer::connect_with(&mut dev, Access::ReadOnly);
        p.now = 100 + i;
        p.keep_alive(&mut dev, KeepAlive::Seconds(10));
        ro.push(p);
    }
    assert!(dev.connect_with(200, Access::ReadOnly).is_none());
    let admitted = dev.connect(200).unwrap();
    assert_eq!(admitted.evicted, Some(ro[0].session()));
    assert_eq!(dev.access(admitted.session), Some(Access::Full));
    // Full sessions are never evicted for one another by this rule: with
    // the table full of fresh full sessions, a full newcomer is refused.
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    for _ in 0..16 {
        dev.connect(0).unwrap();
    }
    assert!(dev.connect(1).is_none());
}

/// A share of zero refuses every read-only session; `connect` is
/// `connect_with(.., Full)`.
#[test]
fn zero_read_only_seats() {
    let mut limits = Limits::default();
    limits.max_read_only_sessions = Some(0);
    let mut dev = Device::new(DeviceInfo::default(), limits);
    assert!(dev.connect_with(0, Access::ReadOnly).is_none());
    let s = dev.connect(0).unwrap().session;
    assert_eq!(dev.access(s), Some(Access::Full));
}

/// The reviewer's case: one idle full session (no heartbeat), every other
/// seat a fresh read-only session with a trusted heartbeat, read-only
/// share raised to the whole table. A full newcomer takes a read-only
/// session's seat (the one silent longest), not the idle full session's.
#[test]
fn full_newcomer_evicts_read_only_before_an_idle_full_session() {
    let mut limits = Limits::default();
    limits.max_read_only_sessions = Some(limits.max_sessions);
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let paired = dev.connect(0).unwrap().session;
    let mut ro = Vec::new();
    for i in 0..15 {
        let mut p = Peer::connect_with(&mut dev, Access::ReadOnly);
        p.now = 40_000 + i;
        p.keep_alive(&mut dev, KeepAlive::Seconds(10));
        ro.push(p);
    }
    // The full session has been silent 40 s: the idle rule alone would
    // take it.
    let admitted = dev.connect(40_100).unwrap();
    assert_eq!(admitted.evicted, Some(ro[0].session()));
    assert!(dev.is_open(paired));
    // With no read-only session open, the idle rule over full sessions
    // stands as before.
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let idle = dev.connect(0).unwrap().session;
    for _ in 1..16 {
        dev.connect(35_000).unwrap();
    }
    assert_eq!(dev.connect(35_000).unwrap().evicted, Some(idle));
}

/// `set_access` may lower a session past the read-only share: it is never
/// refused or evicted for it; newcomers are.
#[test]
fn lowering_past_the_share_is_allowed() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    for _ in 0..8 {
        dev.connect_with(0, Access::ReadOnly).unwrap();
    }
    let s = dev.connect(0).unwrap().session;
    assert!(dev.set_access(s, Access::ReadOnly));
    assert_eq!(dev.read_only_sessions_open(), 9);
    assert!(dev.connect_with(0, Access::ReadOnly).is_none());
    assert!(dev.is_open(s));
}
