// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The authorization hook: the default authorizer decides as the read-only
//! rule did, for every method of the access table; a custom one can refuse,
//! and its refusal reaches the controller as its status, nothing having run.

use anyway_control_device::controls::Gain;
use anyway_control_device::testing::Peer;
use anyway_control_device::{
    is_read, method_access, Access, Authorizer, AuthzRequest, Decision, Device, DeviceInfo, Grant,
    Limits, Need, Principal, PrincipalKind, Refusal, Role, RoleAuthorizer, SessionId, Via,
};
use anyway_control_model::{oca_gain, oca_root, MethodId, OcaStatus, CLASSES};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const TABLE: &str = include_str!("access_table.txt");

/// The table: "Class.Method" to its need as written.
fn table() -> BTreeMap<&'static str, &'static str> {
    TABLE
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.contains(".(lock) "))
        .map(|l| l.split_once(' ').expect("\"Class.Method need\""))
        .collect()
}

/// Every method in the access table, put to the default authorizer for a
/// session of each of today's two access levels: a read-only session
/// (viewer) is allowed exactly the reads of `is_read`, as before the hook,
/// and a full session (admin) everything. A method of the model missing
/// from the table fails the test.
#[test]
fn default_authorizer_gives_todays_answers_for_every_method_in_the_table() {
    let table = table();
    let viewer = Grant::from(Access::ReadOnly);
    let admin = Grant::from(Access::Full);
    assert_eq!((viewer.role, admin.role), (Role::Viewer, Role::Admin));
    let mut missing = Vec::new();
    let mut checked = 0;
    for class in CLASSES {
        for m in class.methods.iter().filter(|m| m.alias_of.is_none()) {
            let site = format!("{}.{}", class.name, m.name);
            let Some(&written) = table.get(site.as_str()) else {
                missing.push(site);
                continue;
            };
            let need = method_access(class, m.id);
            let ask = |grant: &Grant| {
                RoleAuthorizer.decide(&AuthzRequest::new(
                    SessionId(1),
                    grant,
                    20000,
                    class,
                    m.id,
                    need,
                ))
            };
            let today_read_only = is_read(class, m.id);
            let expect_viewer = if today_read_only {
                Decision::Allow
            } else {
                Decision::Deny(Refusal::PermissionDenied)
            };
            assert_eq!(ask(&viewer), expect_viewer, "{site} (viewer)");
            assert_eq!(ask(&admin), Decision::Allow, "{site} (admin)");
            assert_eq!(
                written == "read",
                today_read_only,
                "{site}: table {written}"
            );
            checked += 1;
        }
    }
    assert!(
        missing.is_empty(),
        "not in the table:\n{}",
        missing.join("\n")
    );
    assert_eq!(
        checked,
        table.len(),
        "the table lists methods the model lacks"
    );
}

/// An operator meets the everyday changes and not administration; it may
/// lock and unlock what it may operate (a gain), not a manager.
#[test]
fn operator_meets_operate_only() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let grant = Grant::new(Principal::anonymous(), Role::Operator, Via::Tcp);
    let mut op = Peer::connect_as(&mut dev, grant);
    assert_eq!(dev.role(op.session()), Some(Role::Operator));
    assert_eq!(dev.access(op.session()), Some(Access::Full));
    assert_eq!(dev.read_only_sessions_open(), 0);
    assert_eq!(
        method_access(&anyway_control_model::OCA_GAIN, oca_gain::SET_GAIN),
        Need::Operate
    );
    op.call::<_, ()>(&mut dev, gain.ono(), oca_gain::SET_GAIN, &(-3.0f32,))
        .unwrap();
    assert_eq!(dev.with(gain, |g, _| g.get()), -3.0);
    op.call::<_, ()>(&mut dev, gain.ono(), oca_root::SET_LOCK_NO_WRITE, &())
        .unwrap();
    op.call::<_, ()>(&mut dev, gain.ono(), oca_root::UNLOCK, &())
        .unwrap();
    let dm = anyway_control_model::object_numbers::DEVICE_MANAGER;
    assert_eq!(
        op.call::<_, ()>(&mut dev, dm, oca_root::SET_LOCK_NO_WRITE, &()),
        Err(OcaStatus::PermissionDenied)
    );
    assert_eq!(
        op.call::<_, ()>(
            &mut dev,
            dm,
            anyway_control_model::oca_device_manager::SET_DEVICE_NAME,
            &("x".to_string(),)
        ),
        Err(OcaStatus::PermissionDenied)
    );
}

/// What the custom authorizer saw.
type Seen = Arc<Mutex<Vec<(SessionId, u32, MethodId, Need, Decision, PrincipalKind)>>>;

/// Refuses SetGain from anyone not local: `Locked` from a named
/// principal, `PermissionDenied` otherwise; allows everything else.
struct NoRemoteGain {
    seen: Seen,
}

impl Authorizer for NoRemoteGain {
    fn decide(&self, req: &AuthzRequest<'_>) -> Decision {
        if req.method != oca_gain::SET_GAIN || req.grant.principal.kind == PrincipalKind::Local {
            return Decision::Allow;
        }
        if req.grant.principal.name.is_some() {
            Decision::Deny(Refusal::Locked)
        } else {
            Decision::Deny(Refusal::PermissionDenied)
        }
    }

    fn observe(&self, req: &AuthzRequest<'_>, decision: &Decision) {
        self.seen.lock().unwrap().push((
            req.session,
            req.ono,
            req.method,
            req.need,
            decision.clone(),
            req.grant.principal.kind,
        ));
    }
}

/// A custom authorizer refuses a command an admin's role meets: the
/// controller gets the refusal's status, the object's code does not run,
/// and the authorizer is told of every decision with the session's grant.
#[test]
fn custom_authorizer_refuses_and_the_refusal_reaches_the_controller() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let seen = Seen::default();
    dev.set_authorizer(NoRemoteGain {
        seen: Arc::clone(&seen),
    });
    let peer: std::net::SocketAddr = "[fe80::1]:50000".parse().unwrap();
    let mut anon = Peer::connect(&mut dev);
    let named = Grant::new(
        Principal::new(PrincipalKind::Paired).with_name("Kitchen phone"),
        Role::Admin,
        Via::WebSocket,
    )
    .with_peer(peer);
    let mut phone = Peer::connect_as(&mut dev, named.clone());
    let mut local = Peer::connect_as(
        &mut dev,
        Grant::new(Principal::local(), Role::Admin, Via::Local),
    );
    assert_eq!(dev.grant(phone.session()), Some(&named));

    let set = |p: &mut Peer, dev: &mut Device, v: f32| {
        p.call::<_, ()>(dev, gain.ono(), oca_gain::SET_GAIN, &(v,))
    };
    assert_eq!(
        set(&mut anon, &mut dev, -1.0),
        Err(OcaStatus::PermissionDenied)
    );
    assert_eq!(set(&mut phone, &mut dev, -2.0), Err(OcaStatus::Locked));
    assert_eq!(dev.with(gain, |g, _| g.get()), 0.0, "refused, nothing ran");
    let read: (f32, f32, f32) = phone
        .call(&mut dev, gain.ono(), oca_gain::GET_GAIN, &())
        .unwrap();
    assert_eq!(read.0, 0.0);
    set(&mut local, &mut dev, -4.0).unwrap();
    assert_eq!(dev.with(gain, |g, _| g.get()), -4.0);
    // Local code is never asked.
    let before = seen.lock().unwrap().len();
    dev.with(gain, |g, _| g.get());
    assert_eq!(seen.lock().unwrap().len(), before);

    let seen = seen.lock().unwrap();
    let set_gain = |s: SessionId| {
        seen.iter()
            .find(|e| e.0 == s && e.2 == oca_gain::SET_GAIN)
            .cloned()
            .unwrap()
    };
    let (_, ono, _, need, decision, kind) = set_gain(phone.session());
    assert_eq!((ono, need), (gain.ono(), Need::Operate));
    assert_eq!(decision, Decision::Deny(Refusal::Locked));
    assert_eq!(kind, PrincipalKind::Paired);
    assert_eq!(
        set_gain(anon.session()).4,
        Decision::Deny(Refusal::PermissionDenied)
    );
    assert_eq!(set_gain(local.session()).4, Decision::Allow);
    assert!(seen
        .iter()
        .any(|e| e.2 == oca_gain::GET_GAIN && e.3 == Need::Read && e.4 == Decision::Allow));
}

/// Lowering a role releases what only the higher one could set, as
/// `set_access` always did.
#[test]
fn lowering_a_role_releases_locks() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    p.call::<_, ()>(&mut dev, gain.ono(), oca_root::SET_LOCK_NO_WRITE, &())
        .unwrap();
    assert!(dev.tree().lock(gain.ono()).1.is_some());
    assert!(dev.set_role(p.session(), Role::Operator));
    assert!(dev.tree().lock(gain.ono()).1.is_none());
    assert_eq!(dev.role(p.session()), Some(Role::Operator));
    assert!(!dev.set_role(SessionId(999), Role::Admin));
}

/// The ready-made objects keep the crate's rule: `Object::method_access`
/// answers `method_access` for its class, for every method of the class
/// and its ancestors. An override in a ready-made object fails here until
/// it is pinned on purpose.
#[test]
fn ready_made_objects_keep_the_rule() {
    use anyway_control_device::controls::*;
    use anyway_control_device::{Block, Object};
    let names = vec!["A".to_string(), "B".to_string()];
    let objects: Vec<Box<dyn Object>> = vec![
        Box::new(Block::new()),
        Box::new(Gain::new("Gain", -80.0..=12.0, 0.0)),
        Box::new(Mute::new("Mute", false)),
        Box::new(Polarity::new("Polarity", false)),
        Box::new(Delay::new("Delay", 0.0..=1.0, 0.0)),
        Box::new(Switch::new("Switch", names, 0)),
        Box::new(LevelSensor::new("Level", -80.0..=0.0)),
        Box::new(BooleanActuator::new("Bool", false)),
        Box::new(BooleanSensor::new("BoolS")),
        Box::new(Int8Actuator::new("I8", -1..=1, 0)),
        Box::new(Int16Actuator::new("I16", -1..=1, 0)),
        Box::new(Int32Actuator::new("I32", -1..=1, 0)),
        Box::new(Int64Actuator::new("I64", -1..=1, 0)),
        Box::new(Uint8Actuator::new("U8", 0..=1, 0)),
        Box::new(Uint16Actuator::new("U16", 0..=1, 0)),
        Box::new(Uint32Actuator::new("U32", 0..=1, 0)),
        Box::new(Uint64Actuator::new("U64", 0..=1, 0)),
        Box::new(Float32Actuator::new("F32", 0.0..=1.0, 0.0)),
        Box::new(Float64Actuator::new("F64", 0.0..=1.0, 0.0)),
        Box::new(Int8Sensor::new("I8S", -1..=1)),
        Box::new(Int16Sensor::new("I16S", -1..=1)),
        Box::new(Int32Sensor::new("I32S", -1..=1)),
        Box::new(Int64Sensor::new("I64S", -1..=1)),
        Box::new(Uint8Sensor::new("U8S", 0..=1)),
        Box::new(Uint16Sensor::new("U16S", 0..=1)),
        Box::new(Uint32Sensor::new("U32S", 0..=1)),
        Box::new(Uint64Sensor::new("U64S", 0..=1)),
        Box::new(Float32Sensor::new("F32S", 0.0..=1.0)),
        Box::new(Float64Sensor::new("F64S", 0.0..=1.0)),
        Box::new(StringActuator::new("Str", "x")),
        Box::new(StringSensor::new("StrS")),
        Box::new(BitstringActuator::new(
            "Bits",
            anyway_control_model::OcaBitstring(vec![false, true]),
        )),
        Box::new(BitstringSensor::new("BitsS")),
    ];
    let mut checked = 0;
    for o in &objects {
        let class = o.class();
        let mut level = Some(class);
        while let Some(k) = level {
            for m in k.methods.iter().filter(|m| m.alias_of.is_none()) {
                assert_eq!(
                    o.method_access(m.id),
                    method_access(class, m.id),
                    "{} ({}.{})",
                    class.name,
                    k.name,
                    m.name
                );
                checked += 1;
            }
            level = k.parent;
        }
    }
    assert!(checked > 300, "{checked}");
}

/// Lowering a role by the explicit rule: an operator that becomes a
/// viewer loses Operate, and its locks go.
#[test]
fn operator_to_viewer_releases_locks() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    let grant = Grant::new(Principal::anonymous(), Role::Operator, Via::Tcp);
    let mut op = Peer::connect_as(&mut dev, grant);
    op.call::<_, ()>(&mut dev, gain.ono(), oca_root::SET_LOCK_NO_WRITE, &())
        .unwrap();
    assert!(dev.tree().lock(gain.ono()).1.is_some());
    assert!(dev.set_role(op.session(), Role::Viewer));
    assert!(dev.tree().lock(gain.ono()).1.is_none());
    assert_eq!(Principal::anonymous().id, None);
}

/// The device's own code breaks a lock its holder left behind; an operator
/// cannot lock a block at all (BACKLOG B25).
#[test]
fn an_operator_cannot_lock_the_root_block_and_the_host_breaks_a_lock() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let gain = dev
        .add(root, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap()
        .ono();
    let grant = |role| Grant::new(Principal::new(PrincipalKind::Paired), role, Via::Tls);
    let mut operator = Peer::connect_as(&mut dev, grant(Role::Operator));
    let mut admin = Peer::connect_as(&mut dev, grant(Role::Admin));
    for lock in [
        oca_root::SET_LOCK_NO_WRITE,
        oca_root::SET_LOCK_NO_READ_WRITE,
    ] {
        assert_eq!(
            operator.call::<(), ()>(&mut dev, root.ono(), lock, &()),
            Err(OcaStatus::PermissionDenied)
        );
    }
    let set = |p: &mut Peer, dev: &mut Device| {
        p.call::<(f32,), ()>(dev, gain, oca_gain::SET_GAIN, &(-6.0,))
    };
    operator
        .call::<(), ()>(&mut dev, gain, oca_root::SET_LOCK_NO_READ_WRITE, &())
        .unwrap();
    assert_eq!(set(&mut admin, &mut dev), Err(OcaStatus::Locked));
    assert!(dev.release_lock(gain));
    assert!(!dev.release_lock(gain));
    set(&mut admin, &mut dev).unwrap();
}

/// A rule put before the one in force; and a session's principal changed.
#[test]
fn an_authorizer_is_wrapped_and_a_principal_changes() {
    struct Freeze(Box<dyn Authorizer>);
    impl Authorizer for Freeze {
        fn decide(&self, req: &AuthzRequest<'_>) -> Decision {
            match self.0.decide(req) {
                Decision::Allow if req.need == Need::Operate => Decision::Deny(Refusal::Locked),
                d => d,
            }
        }
    }
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap()
        .ono();
    dev.wrap_authorizer(|before| Box::new(Freeze(before)));
    let mut p = Peer::connect_with(&mut dev, Access::ReadOnly);
    let set = |p: &mut Peer, dev: &mut Device| {
        p.call::<(f32,), ()>(dev, gain, oca_gain::SET_GAIN, &(-6.0,))
    };
    assert_eq!(set(&mut p, &mut dev), Err(OcaStatus::PermissionDenied));
    let paired = Principal::new(PrincipalKind::Paired).with_name("FOH");
    assert!(dev.set_principal(p.session(), paired.clone(), Role::Operator, true));
    assert_eq!(set(&mut p, &mut dev), Err(OcaStatus::Locked));
    assert_eq!(dev.grant(p.session()).unwrap().principal, paired);
}

/// A device that chooses not to have a method the standard does not
/// require of it: DisableNotifications, which silences the device for
/// every controller.
struct NoSilencing;

impl Authorizer for NoSilencing {
    fn decide(&self, req: &AuthzRequest<'_>) -> Decision {
        use anyway_control_model::oca_subscription_manager as sm;
        if req.ono == anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER
            && req.method == sm::DISABLE_NOTIFICATIONS
        {
            Decision::Deny(Refusal::NotImplemented)
        } else {
            RoleAuthorizer.decide(req)
        }
    }
}

/// A method a device is not required to have is still there and answers
/// NotImplemented (AES70-2-2024 B.3.0). `Refusal::NotImplemented` lets a
/// host say so for a method the device core implements: the command is
/// answered 8, nothing runs (notifications stay on for everyone), and the
/// rest of the class is as it was.
#[test]
fn an_authorizer_may_answer_not_implemented_for_a_method_it_does_not_have() {
    use anyway_control_model::oca_subscription_manager as sm;
    use anyway_control_model::{OcaEvent, OcaEventID, OcaNotificationDeliveryMode};
    const SM: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
    assert_eq!(Refusal::NotImplemented.status(), OcaStatus::NotImplemented);
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap();
    dev.set_authorizer(NoSilencing);
    let mut admin = Peer::connect_as(
        &mut dev,
        Grant::new(Principal::local(), Role::Admin, Via::Local),
    );
    let mut other = Peer::connect(&mut dev);
    let event = OcaEvent {
        emitter_o_no: gain.ono(),
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = other
        .call(
            &mut dev,
            SM,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
    assert_eq!(
        admin.call::<_, ()>(&mut dev, SM, sm::DISABLE_NOTIFICATIONS, &()),
        Err(OcaStatus::NotImplemented)
    );
    // Nothing ran: a change still reaches the other session.
    let () = admin
        .call(&mut dev, gain.ono(), oca_gain::SET_GAIN, &(-3.0f32,))
        .unwrap();
    other.poll(&mut dev);
    assert_eq!(other.take_notifications().len(), 1);
    // The other half of the pair is untouched.
    let () = admin
        .call(&mut dev, SM, sm::RE_ENABLE_NOTIFICATIONS, &())
        .unwrap();
}
