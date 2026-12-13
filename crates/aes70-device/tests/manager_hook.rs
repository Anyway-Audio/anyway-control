// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `DeviceManagerHook`: a device maker's say over the device manager's
//! settable items, driven through `testing::Peer`.

// GetEnabled and SetEnabled are deprecated in AES70-2024.
#![allow(deprecated)]

use aes70_device::generated::OcaDeviceManager;
use aes70_device::testing::Peer;
use aes70_device::{Device, DeviceInfo, DeviceManagerHook, Limits, SessionId};
use aes70_model::{
    oca_device_manager as dm, oca_subscription_manager as sm, EventId, OcaEvent, OcaEventID,
    OcaNotificationDeliveryMode, OcaStatus, OcaString, PropertyId,
};
use aes70_ocp1::{decode_pdu, Decode, Pdu, PropertyChangedRaw};
use std::sync::{Arc, Mutex};

const DM: u32 = aes70_model::object_numbers::DEVICE_MANAGER;
const SM: u32 = aes70_model::object_numbers::SUBSCRIPTION_MANAGER;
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
}

fn info() -> DeviceInfo {
    DeviceInfo {
        model: "Virtual Amp".into(),
        name: "Amp 1".into(),
        ..DeviceInfo::default()
    }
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
    T::decode(&mut aes70_ocp1::Reader::new(bytes)).unwrap()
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
    let r: Result<(bool,), _> = p.call(&mut dev, DM, dm::GET_ENABLED, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));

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
    let (role,): (String,) = p.call(&mut dev, DM, dm::GET_DEVICE_ROLE, &()).unwrap();
    let (message,): (String,) = p.call(&mut dev, DM, dm::GET_MESSAGE, &()).unwrap();
    assert_eq!((role.as_str(), message.as_str()), ("", ""));
    let r: Result<(String,), _> = p.call(&mut dev, DM, dm::GET_USER_INVENTORY_CODE, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let r: Result<(bool,), _> = p.call(&mut dev, DM, dm::GET_ENABLED, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    assert!(changes(&mut w, &mut dev).is_empty());
}
