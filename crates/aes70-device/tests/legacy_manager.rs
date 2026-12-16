// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The device manager's methods that AES70-2-2018 required of a device
//! (its B.4.3) and AES70-2-2024 deprecates, answered with real values so
//! that an older controller works: `testing::Peer` against a device.

// The methods are deprecated in AES70-2024.
#![allow(deprecated)]

use aes70_device::testing::Peer;
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_model::{
    oca_device_manager as dm, OcaDeviceGenericState, OcaDeviceOperationalState, OcaDeviceState,
    OcaModelDescription, OcaModelGUID, OcaStatus,
};

const DM: u32 = aes70_model::object_numbers::DEVICE_MANAGER;

fn device() -> Device {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Example Audio".into();
    info.version = "1.2.3".into();
    info.organization_id = [0x00, 0x1b, 0x21];
    info.model_code = [0xde, 0xad, 0xbe, 0xef];
    Device::new(info, Limits::default())
}

#[test]
fn model_description_is_the_identity() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let (d,): (OcaModelDescription,) = p
        .call(&mut dev, DM, dm::GET_MODEL_DESCRIPTION, &())
        .unwrap();
    assert_eq!(
        d,
        OcaModelDescription {
            manufacturer: "Example Audio".into(),
            name: "Virtual Amp".into(),
            version: "1.2.3".into(),
        }
    );
}

#[test]
fn model_guid_is_the_codes() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let (g,): (OcaModelGUID,) = p.call(&mut dev, DM, dm::GET_MODEL_GUID, &()).unwrap();
    assert_eq!(
        g,
        OcaModelGUID {
            reserved: [0],
            mfr_code: [0x00, 0x1b, 0x21],
            model_code: [0xde, 0xad, 0xbe, 0xef],
        }
    );
}

#[test]
fn device_revision_id_is_the_version() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let (v,): (String,) = p
        .call(&mut dev, DM, dm::GET_DEVICE_REVISION_ID, &())
        .unwrap();
    assert_eq!(v, "1.2.3");
}

#[test]
fn enabled_is_true_and_set_enabled_is_still_the_hooks() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let (e,): (bool,) = p.call(&mut dev, DM, dm::GET_ENABLED, &()).unwrap();
    assert!(e);
    let r: Result<(), OcaStatus> = p.call(&mut dev, DM, dm::SET_ENABLED, &(false,));
    assert_eq!(r, Err(OcaStatus::NotImplemented));
}

#[test]
fn state_follows_the_operational_state() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let state = |p: &mut Peer, dev: &mut Device| {
        let (s,): (OcaDeviceState,) = p.call(dev, DM, dm::GET_STATE, &()).unwrap();
        s
    };
    assert_eq!(state(&mut p, &mut dev), OcaDeviceState::Operational);
    for (generic, want) in [
        (
            OcaDeviceGenericState::Initializaing,
            OcaDeviceState::Initializing,
        ),
        (OcaDeviceGenericState::Updating, OcaDeviceState::Updating),
        (OcaDeviceGenericState::Fault, OcaDeviceState::Error),
        (
            OcaDeviceGenericState::NormalOperation,
            OcaDeviceState::Operational,
        ),
    ] {
        let h = dev.device_manager();
        dev.with(h, |m, cx| {
            m.set_operational_state(
                cx,
                OcaDeviceOperationalState {
                    generic,
                    details: Vec::new(),
                },
            )
        });
        assert_eq!(state(&mut p, &mut dev), want);
    }
}
