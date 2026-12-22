// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `DeviceManagerHook`: a device maker's say over the device manager's
//! settable items, driven through `testing::Peer`.

// GetEnabled and SetEnabled are deprecated in AES70-2024.
#![allow(deprecated)]

use anyway_control_device::generated::OcaDeviceManager;
use anyway_control_device::testing::Peer;
use anyway_control_device::{Device, DeviceInfo, DeviceManagerHook, Limits, SessionId};
use anyway_control_model::{
    oca_device_manager as dm, oca_subscription_manager as sm, EventId, OcaEvent, OcaEventID,
    OcaNotificationDeliveryMode, OcaStatus, OcaString, PropertyId,
};
use anyway_control_ocp1::{decode_pdu, Decode, Pdu, PropertyChangedRaw};
use std::sync::{Arc, Mutex};

const DM: u32 = anyway_control_model::object_numbers::DEVICE_MANAGER;
const SM: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
const CHANGED: EventId = EventId { level: 1, index: 1 };

/// What the hook was asked, in order: (who asked, item, value).
type Seen = Arc<Mutex<Vec<(Option<SessionId>, &'static str, String)>>>;

/// A hook that records every request and stands for a settings file:
/// `saved` holds the name it last saved. It refuses the name "refuse me"
/// with `PermissionDenied`, stores names in upper case, and accepts every
/// other item.
struct Saving {
    seen: Seen,
    saved: Arc<Mutex<Option<String>>>,
}

impl DeviceManagerHook for Saving {
    fn set_device_name(
        &mut self,
        from: Option<SessionId>,
        name: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.seen.lock().unwrap().push((from, "name", name.clone()));
        if name == "refuse me" {
            return Err(OcaStatus::PermissionDenied);
        }
        let name = name.to_uppercase();
        *self.saved.lock().unwrap() = Some(name.clone());
        Ok(name)
    }

    fn set_device_role(
        &mut self,
        from: Option<SessionId>,
        role: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.seen.lock().unwrap().push((from, "role", role.clone()));
        Ok(role)
    }

    fn set_user_inventory_code(
        &mut self,
        from: Option<SessionId>,
        code: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.seen.lock().unwrap().push((from, "code", code.clone()));
        Ok(code)
    }

    fn set_enabled(&mut self, from: Option<SessionId>, enabled: bool) -> Result<bool, OcaStatus> {
        self.seen
            .lock()
            .unwrap()
            .push((from, "enabled", enabled.to_string()));
        Ok(enabled)
    }

    fn set_message(
        &mut self,
        from: Option<SessionId>,
        text: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.seen
            .lock()
            .unwrap()
            .push((from, "message", text.clone()));
        Ok(text)
    }

    fn set_logging_enabled(
        &mut self,
        from: Option<SessionId>,
        enabled: bool,
    ) -> Result<bool, OcaStatus> {
        self.seen
            .lock()
            .unwrap()
            .push((from, "logging", enabled.to_string()));
        Ok(enabled)
    }
}

/// A hook that answers every item with `status`, counting the calls.
struct Refusing {
    status: OcaStatus,
    calls: Arc<Mutex<usize>>,
}

impl Refusing {
    fn no<T>(&mut self) -> Result<T, OcaStatus> {
        *self.calls.lock().unwrap() += 1;
        Err(self.status)
    }
}

impl DeviceManagerHook for Refusing {
    fn set_device_name(
        &mut self,
        _: Option<SessionId>,
        _: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.no()
    }
    fn set_device_role(
        &mut self,
        _: Option<SessionId>,
        _: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.no()
    }
    fn set_user_inventory_code(
        &mut self,
        _: Option<SessionId>,
        _: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.no()
    }
    fn set_enabled(&mut self, _: Option<SessionId>, _: bool) -> Result<bool, OcaStatus> {
        self.no()
    }
    fn set_message(&mut self, _: Option<SessionId>, _: OcaString) -> Result<OcaString, OcaStatus> {
        self.no()
    }
    fn set_logging_enabled(&mut self, _: Option<SessionId>, _: bool) -> Result<bool, OcaStatus> {
        self.no()
    }
}

/// A hook that accepts every text item but keeps 300 bytes instead.
struct TooLong;

impl DeviceManagerHook for TooLong {
    fn set_device_name(
        &mut self,
        _: Option<SessionId>,
        _: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        Ok("x".repeat(300))
    }
    fn set_device_role(
        &mut self,
        _: Option<SessionId>,
        _: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        Ok("x".repeat(300))
    }
    fn set_user_inventory_code(
        &mut self,
        _: Option<SessionId>,
        _: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        Ok("x".repeat(300))
    }
    fn set_message(&mut self, _: Option<SessionId>, _: OcaString) -> Result<OcaString, OcaStatus> {
        Ok("x".repeat(300))
    }
}

fn info() -> DeviceInfo {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.name = "Amp 1".into();
    info
}

/// A device whose manager has a `Saving` hook; what it has seen and saved.
fn hooked() -> (Device, Seen, Arc<Mutex<Option<String>>>) {
    let mut dev = Device::new(info(), Limits::default());
    let seen = Seen::default();
    let saved = Arc::new(Mutex::new(None));
    let hook = Saving {
        seen: seen.clone(),
        saved: saved.clone(),
    };
    let h = dev.device_manager();
    dev.with(h, |m, _| m.set_hook(hook));
    (dev, seen, saved)
}

/// A session subscribed (new style) to the device manager's PropertyChanged.
fn watcher(dev: &mut Device) -> Peer {
    let mut w = Peer::connect(dev);
    let event = OcaEvent {
        emitter_o_no: DM,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = w
        .call(
            dev,
            SM,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
    w
}

/// The device manager's property changes `w` was sent since it last
/// looked, as (property, value bytes).
fn changes(w: &mut Peer, dev: &mut Device) -> Vec<(PropertyId, Vec<u8>)> {
    w.poll(dev);
    let mut all = Vec::new();
    for pdu in w.take_notifications() {
        if let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu {
            for n in ns {
                assert_eq!((n.emitter, n.event), (DM, CHANGED));
                let raw = PropertyChangedRaw::parse(n.data).unwrap();
                all.push((raw.property, raw.value.to_vec()));
            }
        }
    }
    all
}

fn value<T: Decode>(bytes: &[u8]) -> T {
    T::decode(&mut anyway_control_ocp1::Reader::new(bytes)).unwrap()
}

#[test]
fn hook_sees_set_device_name_and_stores_what_it_returns() {
    let (mut dev, seen, saved) = hooked();
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    let () = p
        .call(
            &mut dev,
            DM,
            dm::SET_DEVICE_NAME,
            &("Stage Left".to_string(),),
        )
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [(Some(p.session()), "name", "Stage Left".to_string())]
    );
    assert_eq!(saved.lock().unwrap().as_deref(), Some("STAGE LEFT"));
    let (name,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_NAME, &()).unwrap();
    assert_eq!(name, "STAGE LEFT");
    let got = changes(&mut w, &mut dev);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, dm::PROP_DEVICE_NAME);
    assert_eq!(value::<String>(&got[0].1), "STAGE LEFT");
}

#[test]
fn hook_refusal_reaches_the_controller_and_changes_nothing() {
    let (mut dev, seen, saved) = hooked();
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    let r: Result<(), OcaStatus> = p.call(
        &mut dev,
        DM,
        dm::SET_DEVICE_NAME,
        &("refuse me".to_string(),),
    );
    assert_eq!(r, Err(OcaStatus::PermissionDenied));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(*saved.lock().unwrap(), None);
    let (name,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_NAME, &()).unwrap();
    assert_eq!(name, "Amp 1");
    assert!(changes(&mut w, &mut dev).is_empty());
}

#[test]
fn too_long_a_name_is_refused_before_the_hook_is_asked() {
    let (mut dev, seen, _) = hooked();
    let mut p = Peer::connect(&mut dev);
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_DEVICE_NAME, &("n".repeat(256),));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn an_unchanged_value_is_not_announced() {
    let (mut dev, seen, _) = hooked();
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    for _ in 0..2 {
        let () = p
            .call(&mut dev, DM, dm::SET_DEVICE_NAME, &("same".to_string(),))
            .unwrap();
    }
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(changes(&mut w, &mut dev).len(), 1);
}

#[test]
fn local_code_goes_through_the_hook_with_no_session() {
    let (mut dev, seen, saved) = hooked();
    let h = dev.device_manager();
    dev.with(h, |m, cx| m.set_device_name(cx, "local".into()))
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [(None, "name", "local".to_string())]);
    assert_eq!(saved.lock().unwrap().as_deref(), Some("LOCAL"));
}

#[test]
fn hook_opens_the_other_settable_items() {
    let (mut dev, seen, _) = hooked();
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    // Not set yet: as without a hook.
    let r: Result<(String,), _> = p.call(&mut dev, DM, dm::GET_USER_INVENTORY_CODE, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let (e,): (bool,) = p.call(&mut dev, DM, dm::GET_ENABLED, &()).unwrap();
    assert!(e, "true until set");

    let () = p
        .call(&mut dev, DM, dm::SET_DEVICE_ROLE, &("FOH".to_string(),))
        .unwrap();
    let () = p
        .call(
            &mut dev,
            DM,
            dm::SET_USER_INVENTORY_CODE,
            &("INV-7".to_string(),),
        )
        .unwrap();
    let () = p.call(&mut dev, DM, dm::SET_ENABLED, &(false,)).unwrap();
    let () = p
        .call(&mut dev, DM, dm::SET_MESSAGE, &("hello".to_string(),))
        .unwrap();
    assert_eq!(seen.lock().unwrap().len(), 4);

    let (role,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_ROLE, &()).unwrap();
    let (code,): (String,) = p
        .call(&mut dev, DM, dm::GET_USER_INVENTORY_CODE, &())
        .unwrap();
    let (enabled,): (bool,) = p.call(&mut dev, DM, dm::GET_ENABLED, &()).unwrap();
    let (message,): (String,) = p.call(&mut dev, DM, dm::GET_MESSAGE, &()).unwrap();
    assert_eq!(
        (role.as_str(), code.as_str(), enabled, message.as_str()),
        ("FOH", "INV-7", false, "hello")
    );
    let got = changes(&mut w, &mut dev);
    let props: Vec<PropertyId> = got.iter().map(|(p, _)| *p).collect();
    assert_eq!(
        props,
        [
            dm::PROP_DEVICE_ROLE,
            dm::PROP_USER_INVENTORY_CODE,
            dm::PROP_CONTROL_ENABLED,
            dm::PROP_MESSAGE
        ]
    );
    assert!(!value::<bool>(&got[2].1));

    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_MESSAGE, &("m".repeat(256),));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[test]
fn hook_opens_logging_enabled() {
    let (mut dev, seen, _) = hooked();
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    let r: Result<(bool,), _> = p.call(&mut dev, DM, dm::GET_LOGGING_ENABLED, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let () = p
        .call(&mut dev, DM, dm::SET_LOGGING_ENABLED, &(true,))
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [(Some(p.session()), "logging", "true".to_string())]
    );
    let (on,): (bool,) = p.call(&mut dev, DM, dm::GET_LOGGING_ENABLED, &()).unwrap();
    assert!(on);
    let got = changes(&mut w, &mut dev);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, dm::PROP_LOGGING_ENABLED);
    assert!(value::<bool>(&got[0].1));
}

/// A manager locked by one session refuses another's set before the hook
/// is asked.
#[test]
fn a_locked_manager_refuses_before_the_hook() {
    let (mut dev, seen, _) = hooked();
    dev.set_lockable(DM, true);
    let mut owner = Peer::connect(&mut dev);
    let () = owner
        .call(
            &mut dev,
            DM,
            anyway_control_model::oca_root::SET_LOCK_NO_WRITE,
            &(),
        )
        .unwrap();
    let mut other = Peer::connect(&mut dev);
    let r: Result<(), OcaStatus> =
        other.call(&mut dev, DM, dm::SET_DEVICE_NAME, &("x".to_string(),));
    assert_eq!(r, Err(OcaStatus::Locked));
    let r: Result<(), OcaStatus> = other.call(&mut dev, DM, dm::SET_LOGGING_ENABLED, &(true,));
    assert_eq!(r, Err(OcaStatus::Locked));
    assert!(seen.lock().unwrap().is_empty());
    // The lock's owner still gets through.
    let () = owner
        .call(&mut dev, DM, dm::SET_DEVICE_NAME, &("x".to_string(),))
        .unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// The hook's refusal of each item reaches the controller; nothing is kept
/// or announced. SetResetKey is not the hook's: still NotImplemented.
#[test]
fn hook_refuses_every_item() {
    let mut dev = Device::new(info(), Limits::default());
    let calls = Arc::new(Mutex::new(0));
    let hook = Refusing {
        status: OcaStatus::PermissionDenied,
        calls: calls.clone(),
    };
    let h = dev.device_manager();
    dev.with(h, |m, _| m.set_hook(hook));
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    let text = ("v".to_string(),);
    for method in [
        dm::SET_DEVICE_NAME,
        dm::SET_DEVICE_ROLE,
        dm::SET_USER_INVENTORY_CODE,
        dm::SET_MESSAGE,
    ] {
        let r: Result<(), OcaStatus> = p.call(&mut dev, DM, method, &text);
        assert_eq!(r, Err(OcaStatus::PermissionDenied), "{method:?}");
    }
    for method in [dm::SET_ENABLED, dm::SET_LOGGING_ENABLED] {
        let r: Result<(), OcaStatus> = p.call(&mut dev, DM, method, &(true,));
        assert_eq!(r, Err(OcaStatus::PermissionDenied), "{method:?}");
    }
    assert_eq!(*calls.lock().unwrap(), 6);
    let r: Result<(), OcaStatus> = p.call(
        &mut dev,
        DM,
        dm::SET_RESET_KEY,
        &([0u8; 16], anyway_control_model::OcaNetworkAddress::new()),
    );
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    assert_eq!(*calls.lock().unwrap(), 6);
    let (name,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_NAME, &()).unwrap();
    let (role,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_ROLE, &()).unwrap();
    assert_eq!((name.as_str(), role.as_str()), ("Amp 1", ""));
    assert!(changes(&mut w, &mut dev).is_empty());
}

/// A hook that "refuses" with OK would answer success and keep nothing:
/// the controller is answered DeviceError instead.
#[test]
fn a_refusal_with_ok_is_a_device_error() {
    let mut dev = Device::new(info(), Limits::default());
    let calls = Arc::new(Mutex::new(0));
    let hook = Refusing {
        status: OcaStatus::OK,
        calls,
    };
    let h = dev.device_manager();
    dev.with(h, |m, _| m.set_hook(hook));
    let mut p = Peer::connect(&mut dev);
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_DEVICE_NAME, &("v".to_string(),));
    assert_eq!(r, Err(OcaStatus::DeviceError));
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_LOGGING_ENABLED, &(true,));
    assert_eq!(r, Err(OcaStatus::DeviceError));
}

/// Text past 255 bytes returned by the hook is not cut: the command is
/// answered DeviceError and nothing is kept or announced.
#[test]
fn too_long_a_value_from_the_hook_is_a_device_error() {
    let mut dev = Device::new(info(), Limits::default());
    let h = dev.device_manager();
    dev.with(h, |m, _| m.set_hook(TooLong));
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    for method in [
        dm::SET_DEVICE_NAME,
        dm::SET_DEVICE_ROLE,
        dm::SET_USER_INVENTORY_CODE,
        dm::SET_MESSAGE,
    ] {
        let r: Result<(), OcaStatus> = p.call(&mut dev, DM, method, &("v".to_string(),));
        assert_eq!(r, Err(OcaStatus::DeviceError), "{method:?}");
    }
    let (name,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_NAME, &()).unwrap();
    assert_eq!(name, "Amp 1");
    let r: Result<(String,), _> = p.call(&mut dev, DM, dm::GET_USER_INVENTORY_CODE, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    assert!(changes(&mut w, &mut dev).is_empty());
}

/// clear_hook: setters answer as without a hook, kept values stay;
/// set_hook again replaces the hook.
#[test]
fn clear_and_replace_the_hook() {
    let (mut dev, seen, _) = hooked();
    let mut p = Peer::connect(&mut dev);
    let () = p
        .call(&mut dev, DM, dm::SET_DEVICE_ROLE, &("FOH".to_string(),))
        .unwrap();
    let h = dev.device_manager();
    dev.with(h, |m, _| m.clear_hook());
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_DEVICE_ROLE, &("x".to_string(),));
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let (role,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_ROLE, &()).unwrap();
    assert_eq!(role, "FOH");
    let () = p
        .call(&mut dev, DM, dm::SET_DEVICE_NAME, &("plain".to_string(),))
        .unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    let calls = Arc::new(Mutex::new(0));
    let hook = Refusing {
        status: OcaStatus::Busy,
        calls: calls.clone(),
    };
    dev.with(h, |m, _| m.set_hook(hook));
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_DEVICE_NAME, &("y".to_string(),));
    assert_eq!(r, Err(OcaStatus::Busy));
    assert_eq!((seen.lock().unwrap().len(), *calls.lock().unwrap()), (1, 1));
}

/// Local code on a device with no hook: the other setters answer
/// NotImplemented, whatever the length.
#[test]
fn local_code_without_a_hook() {
    let mut dev = Device::new(info(), Limits::default());
    let h = dev.device_manager();
    let long = "x".repeat(300);
    assert_eq!(
        dev.with(h, |m, cx| m.set_device_role(cx, long.clone())),
        Err(OcaStatus::NotImplemented)
    );
    assert_eq!(
        dev.with(h, |m, cx| m.set_message(cx, long.clone())),
        Err(OcaStatus::NotImplemented)
    );
    assert_eq!(
        dev.with(h, |m, cx| m.set_user_inventory_code(cx, long.clone())),
        Err(OcaStatus::NotImplemented)
    );
    assert_eq!(
        dev.with(h, |m, cx| m.set_logging_enabled(cx, true)),
        Err(OcaStatus::NotImplemented)
    );
    assert_eq!(
        dev.with(h, |m, cx| m.set_device_name(cx, long)),
        Err(OcaStatus::ParameterOutOfRange)
    );
}

/// Without a hook the manager behaves as before hooks existed.
#[test]
fn without_a_hook_nothing_changes() {
    let mut dev = Device::new(info(), Limits::default());
    let mut w = watcher(&mut dev);
    let mut p = Peer::connect(&mut dev);
    let () = p
        .call(&mut dev, DM, dm::SET_DEVICE_NAME, &("Renamed".to_string(),))
        .unwrap();
    let (name,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_NAME, &()).unwrap();
    assert_eq!(name, "Renamed");
    assert_eq!(changes(&mut w, &mut dev).len(), 1);
    for (method, long) in [
        (dm::SET_DEVICE_ROLE, false),
        (dm::SET_USER_INVENTORY_CODE, false),
        (dm::SET_MESSAGE, false),
        (dm::SET_DEVICE_ROLE, true),
        (dm::SET_MESSAGE, true),
    ] {
        let text = if long {
            "x".repeat(300)
        } else {
            "x".to_string()
        };
        let r: Result<(), OcaStatus> = p.call(&mut dev, DM, method, &(text,));
        assert_eq!(r, Err(OcaStatus::NotImplemented), "{method:?}");
    }
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_ENABLED, &(true,));
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_LOGGING_ENABLED, &(true,));
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let r: Result<(bool,), _> = p.call(&mut dev, DM, dm::GET_LOGGING_ENABLED, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let (role,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_ROLE, &()).unwrap();
    let (message,): (String,) = p.call(&mut dev, DM, dm::GET_MESSAGE, &()).unwrap();
    assert_eq!((role.as_str(), message.as_str()), ("", ""));
    let r: Result<(String,), _> = p.call(&mut dev, DM, dm::GET_USER_INVENTORY_CODE, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let (e,): (bool,) = p.call(&mut dev, DM, dm::GET_ENABLED, &()).unwrap();
    assert!(e);
    assert!(changes(&mut w, &mut dev).is_empty());
}

/// A hook that overrides only `set_device_role_granted`, and records the
/// role of the grant it was given.
struct GrantedRole(Arc<Mutex<Vec<Option<anyway_control_device::Role>>>>);

impl DeviceManagerHook for GrantedRole {
    fn set_device_role_granted(
        &mut self,
        _from: Option<SessionId>,
        grant: Option<&anyway_control_device::Grant>,
        role: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        self.0.lock().unwrap().push(grant.map(|g| g.role));
        Ok(role)
    }
}

#[test]
fn the_role_hook_is_told_the_callers_grant() {
    let mut dev = Device::new(info(), Limits::default());
    let told = Arc::new(Mutex::new(Vec::new()));
    let h = dev.device_manager();
    dev.with(h, |m, _| m.set_hook(GrantedRole(told.clone())));
    let mut p = Peer::connect_with(&mut dev, anyway_control_device::Access::Full);
    let () = p
        .call(
            &mut dev,
            DM,
            dm::SET_DEVICE_ROLE,
            &("FOH Booth / Rack B".to_string(),),
        )
        .unwrap();
    let (role,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_ROLE, &()).unwrap();
    assert_eq!(role, "FOH Booth / Rack B");
    dev.with(h, |m, cx| m.set_device_role(cx, "Stage".into()))
        .unwrap();
    assert_eq!(
        *told.lock().unwrap(),
        [Some(anyway_control_device::Role::Admin), None]
    );
}
