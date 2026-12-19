// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the device core says of a device's life, run against VirtualHost:
//! phantom power across a restart, a power loss and a preset; lazy saves;
//! the store's fallback order; firmware slots; the power-loss members;
//! the engine's pages.

use std::sync::{Arc, Mutex};

use anyway_control_device::controls::preamp::{add_channel, LowCut, PreampChannel, LAZY_SAVE_MS};
use anyway_control_device::firmware::{ComponentVersion, ImageHeader, MAIN_IMAGE};
use anyway_control_device::model::{
    oca_firmware_manager as fw, oca_gain, oca_switch, OcaComponent, OcaResetCause, OcaStatus,
};
use anyway_control_device::testing::Peer;
use anyway_control_device::{
    Device, DeviceInfo, FirmwareHost, FirmwareManager, Grant, Limits, Principal, Role, Via,
};
use anyway_control_face::numbers::{self, device as d, device_state, objects, st};
use anyway_control_face::testing::{
    owner_signature, virtual_signature, Channel, EnrolError, Hw, Pending, VirtualEngine,
    VirtualFirmware, VirtualHost, OWNER_WINDOW_MS, PAD_SETTLE_MS, PHANTOM_RAMP_MS, VIRTUAL_MODEL,
};
use anyway_control_face::wire::*;
use anyway_control_face::*;

const AID: [u8; 16] = [7; 16];

struct Rig {
    dev: Device,
    host: MutexCell<VirtualHost>,
    ch: PreampChannel,
}

fn grant(role: Role) -> Grant {
    Grant::new(Principal::anonymous().with_name("tester"), role, Via::Tcp)
}

/// A device with the face and preamp channel 1 over `host`, as a boot
/// builds it.
fn boot(host: MutexCell<VirtualHost>) -> Rig {
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    let root = dev.root();
    build(&mut dev, host.clone(), FaceOptions::default()).unwrap();
    let ch = add_channel(&mut dev, root, 1, 0.0..=60.0, host.clone()).unwrap();
    host.lock().set_phantom_ono(1, ch.phantom.ono());
    // The objects show what the host's boot left: nothing is switched.
    let c = host.lock().settings().channels[0].clone();
    dev.with(ch.phantom, |s, cx| s.mirror(cx, c.phantom));
    dev.with(ch.mute, |m, cx| m.mirror(cx, c.mute));
    dev.with(ch.low_cut, |l, cx| {
        l.mirror(
            cx,
            LowCut {
                enabled: c.low_cut,
                hz: c.low_cut_hz,
                order: c.low_cut_order,
            },
        )
    })
    .unwrap();
    Rig { dev, host, ch }
}

fn rig() -> Rig {
    boot(MutexCell::new(VirtualHost::new(AID, 2, 2)))
}

fn phantom(r: &mut Rig, p: &mut Peer, on: bool) {
    let () = p
        .call(
            &mut r.dev,
            r.ch.phantom.ono(),
            oca_switch::SET_POSITION,
            &(u16::from(on),),
        )
        .unwrap();
}

fn set_restore(r: &mut Rig, on: bool) {
    let mut admin = Peer::connect_as(&mut r.dev, grant(Role::Admin));
    let ono = r.ch.phantom.ono();
    let () = admin
        .call(
            &mut r.dev,
            objects::DEVICE,
            d::SET_POWER_LOSS_RESTORE,
            &(ono, on),
        )
        .unwrap();
}

#[test]
fn phantom_survives_a_software_restart_without_a_change() {
    let mut r = rig();
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    phantom(&mut r, &mut op, true);
    assert_eq!(r.host.lock().latch(), [true, false]);
    r.host.lock().take_hardware();
    r.host.lock().restart(OcaResetCause::InternalError);
    // The latch held: the supply never dropped and nothing was switched.
    assert_eq!(r.host.lock().latch(), [true, false]);
    assert!(r.host.lock().settings().channels[0].phantom);
    assert!(r.host.lock().take_hardware().is_empty());
    assert_eq!(r.host.lock().reset_cause(), OcaResetCause::InternalError);
    let host = r.host.clone();
    let mut r = boot(host);
    assert!(r.dev.with(r.ch.phantom, |s, _| s.is_on()));
}

#[test]
fn a_power_loss_clears_phantom_unless_its_restore_flag_is_set() {
    let mut r = rig();
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    phantom(&mut r, &mut op, true);
    r.host.lock().take_hardware();
    r.host.lock().power_loss();
    assert_eq!(r.host.lock().latch(), [false, false]);
    assert!(!r.host.lock().settings().channels[0].phantom);
    assert!(
        r.host.lock().take_hardware().is_empty(),
        "nothing turned on"
    );
    // And the store says off, so the next boot agrees.
    r.host.lock().power_loss();
    assert!(!r.host.lock().settings().channels[0].phantom);
    let host = r.host.clone();
    let mut r = boot(host);
    assert!(!r.dev.with(r.ch.phantom, |s, _| s.is_on()));
}

#[test]
fn the_restore_flag_turns_phantom_on_again_with_the_mute_and_the_ramp() {
    let mut r = rig();
    set_restore(&mut r, true);
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    phantom(&mut r, &mut op, true);
    r.host.lock().take_hardware();
    r.host.lock().power_loss();
    assert_eq!(
        r.host.lock().take_hardware(),
        [Hw::Mute(1, true), Hw::Phantom(1, true), Hw::Ramp(1)]
    );
    // The send unmutes when the ramp has ended, not before.
    r.host.lock().tick(PHANTOM_RAMP_MS - 1);
    assert!(r.host.lock().take_hardware().is_empty());
    r.host.lock().tick(PHANTOM_RAMP_MS);
    assert_eq!(r.host.lock().take_hardware(), [Hw::Mute(1, false)]);
    assert_eq!(r.host.lock().latch(), [true, false]);
    let line = r.host.lock().history().lines().last().cloned().unwrap();
    assert!(line.line.contains("restored after a power loss"));
    assert_eq!(line.source.kind, numbers::source_kind::DEVICE);
    // The flag does not turn on a channel that was off.
    r.host.lock().store_mut();
    let mut r = boot(r.host.clone());
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    phantom(&mut r, &mut op, false);
    r.host.lock().take_hardware();
    r.host.lock().power_loss();
    assert!(r.host.lock().take_hardware().is_empty());
}

#[test]
fn the_restore_flag_is_an_admins_and_is_listed() {
    let mut r = rig();
    let ono = r.ch.phantom.ono();
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    let x: Result<(), _> = op.call(
        &mut r.dev,
        objects::DEVICE,
        d::SET_POWER_LOSS_RESTORE,
        &(ono, true),
    );
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
    let mut admin = Peer::connect_as(&mut r.dev, grant(Role::Admin));
    let x: Result<(), _> = admin.call(
        &mut r.dev,
        objects::DEVICE,
        d::SET_POWER_LOSS_RESTORE,
        &(r.ch.gain.ono(), true),
    );
    assert_eq!(
        x,
        Err(OcaStatus::ParameterOutOfRange),
        "not a phantom switch"
    );
    let () = admin
        .call(
            &mut r.dev,
            objects::DEVICE,
            d::SET_POWER_LOSS_RESTORE,
            &(ono, true),
        )
        .unwrap();
    let (list,): (Vec<PowerLossEntry>,) = op
        .call(&mut r.dev, objects::DEVICE, d::GET_POWER_LOSS_RESTORE, &())
        .unwrap();
    assert_eq!(list, [PowerLossEntry { ono, restore: true }]);
    assert!(r.host.lock().settings().channels[0].restore);
}

#[test]
fn a_preset_never_turns_phantom_on() {
    let mut r = rig();
    let preset = [
        Channel {
            phantom: true,
            gain_db: 30.0,
            ..Channel::default()
        },
        Channel::default(),
    ];
    assert_eq!(r.host.lock().recall_preset(&preset), 1);
    assert!(!r.host.lock().settings().channels[0].phantom);
    assert_eq!(r.host.lock().settings().channels[0].gain_db, 30.0);
    assert!(r.host.lock().take_hardware().is_empty());
    // It may turn it off, with the mute around it.
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    phantom(&mut r, &mut op, true);
    r.host.lock().take_hardware();
    r.host.lock().recall_preset(&[Channel::default()]);
    assert_eq!(
        r.host.lock().take_hardware(),
        [Hw::Mute(1, true), Hw::Phantom(1, false)]
    );
    // A pad change too is made with the send muted.
    r.host.lock().tick(PHANTOM_RAMP_MS);
    r.host.lock().take_hardware();
    r.host.lock().recall_preset(&[Channel {
        pad: true,
        ..Channel::default()
    }]);
    assert_eq!(
        r.host.lock().take_hardware(),
        [Hw::Mute(1, true), Hw::Pad(1, true)]
    );
    r.host.lock().tick(PHANTOM_RAMP_MS + PAD_SETTLE_MS);
    assert_eq!(r.host.lock().take_hardware(), [Hw::Mute(1, false)]);
}

#[test]
fn gain_changes_within_two_seconds_are_one_write() {
    let mut r = rig();
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    let before = r.host.lock().store().writes;
    for (n, at) in [(10.0f32, 0u64), (12.0, 400), (20.0, 900), (24.5, 1_900)] {
        r.host.lock().set_now(at, None);
        let () = op
            .call(&mut r.dev, r.ch.gain.ono(), oca_gain::SET_GAIN, &(n,))
            .unwrap();
        assert!(!r.host.lock().tick(at), "not due at {at} ms");
    }
    assert_eq!(r.host.lock().store().writes, before);
    assert!(r.host.lock().tick(LAZY_SAVE_MS));
    assert_eq!(r.host.lock().store().writes, before + 1);
    assert!(!r.host.lock().tick(LAZY_SAVE_MS + 5_000));
    assert_eq!(r.host.lock().settings().channels[0].gain_db, 24.5);
    // The gain takes the half-dB step.
    let () = op
        .call(&mut r.dev, r.ch.gain.ono(), oca_gain::SET_GAIN, &(20.2f32,))
        .unwrap();
    assert_eq!(r.host.lock().settings().channels[0].gain_db, 20.0);
}

#[test]
fn a_restart_writes_what_waited_and_a_power_loss_loses_it() {
    let mut r = rig();
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    let () = op
        .call(&mut r.dev, r.ch.gain.ono(), oca_gain::SET_GAIN, &(30.0f32,))
        .unwrap();
    let before = r.host.lock().store().writes;
    r.host.lock().restart(OcaResetCause::ExternalRequest);
    assert_eq!(r.host.lock().store().writes, before + 1);
    assert_eq!(r.host.lock().settings().channels[0].gain_db, 30.0);
    let () = op
        .call(&mut r.dev, r.ch.gain.ono(), oca_gain::SET_GAIN, &(40.0f32,))
        .unwrap();
    r.host.lock().power_loss();
    assert_eq!(
        r.host.lock().settings().channels[0].gain_db,
        30.0,
        "the last 2 s lost"
    );
}

fn rename(host: &MutexCell<VirtualHost>, name: &str) {
    let mut h = host.lock();
    let now = h.now();
    h.apply(now, &ChangeSource::device(), Change::Rename(name.into()))
        .unwrap();
}

#[test]
fn the_newest_valid_copy_wins_then_the_other_then_factory_settings() {
    let host = MutexCell::new(VirtualHost::new(AID, 2, 2));
    rename(&host, "First");
    rename(&host, "Second");
    host.lock().power_loss();
    assert_eq!(host.lock().settings().name, "Second");
    assert_eq!(host.lock().info().state & (1 << st::STORE_FELL_BACK), 0);
    assert!(host.lock().device_states().is_empty());
    // The newest copy's checksum is bad: the older one.
    host.lock().store_mut().damage(true);
    host.lock().power_loss();
    assert_eq!(host.lock().settings().name, "First");
    assert_ne!(host.lock().info().state & (1 << st::STORE_FELL_BACK), 0);
    assert_eq!(
        host.lock().device_states()[0].code,
        device_state::STORE_OLDER_COPY
    );
    // A copy of another schema does not read either.
    rename(&host, "Third");
    rename(&host, "Fourth");
    host.lock().store_mut().set_schema(true, 99);
    host.lock().power_loss();
    assert_eq!(host.lock().settings().name, "Third");
    // Neither reads: factory settings, said by bit 3 and device state 4.
    host.lock().store_mut().damage(true);
    host.lock().store_mut().damage(false);
    host.lock().power_loss();
    assert_eq!(
        host.lock().settings().name,
        anyway_control_face::testing::default_name(&AID)
    );
    assert_ne!(host.lock().info().state & (1 << st::STORE_FELL_BACK), 0);
    assert_eq!(
        host.lock().device_states()[0].code,
        device_state::STORE_FACTORY
    );
    // A good write and boot clear it.
    rename(&host, "Fifth");
    host.lock().power_loss();
    assert_eq!(host.lock().settings().name, "Fifth");
    assert_eq!(host.lock().info().state & (1 << st::STORE_FELL_BACK), 0);
    assert!(host.lock().device_states().is_empty());
    // The face says it in the device states.
    rename(&host, "Sixth");
    host.lock().store_mut().damage(true);
    host.lock().power_loss();
    let mut r = boot(host);
    let mut p = Peer::connect_as(&mut r.dev, grant(Role::Viewer));
    let (states,): (Vec<DeviceStateEntry>,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_DEVICE_STATES, &())
        .unwrap();
    assert_eq!(states[0].code, device_state::STORE_OLDER_COPY);
}

#[test]
fn a_factory_reset_keeps_the_device_id_and_clears_the_restore_flags() {
    let mut r = rig();
    set_restore(&mut r, true);
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    phantom(&mut r, &mut op, true);
    rename(&r.host, "Stage");
    let mut admin = Peer::connect_as(&mut r.dev, grant(Role::Admin));
    let () = admin
        .call(&mut r.dev, objects::DEVICE, d::FACTORY_RESET, &(AID,))
        .unwrap();
    // The answer first, then the reset.
    assert_eq!(r.host.lock().take_pending(), Some(Pending::FactoryReset));
    r.host.lock().take_hardware();
    r.host.lock().factory_reset();
    let h = r.host.lock();
    assert_eq!(h.info().aid, AID);
    assert_eq!(
        h.settings().name,
        anyway_control_face::testing::default_name(&AID)
    );
    assert!(!h.settings().channels[0].restore);
    assert!(!h.settings().channels[0].phantom);
    assert_eq!(h.latch(), [false, false]);
    assert_eq!(h.reset_cause(), OcaResetCause::ExternalRequest);
}

#[test]
fn a_restart_asked_for_counts_and_says_why() {
    let mut r = rig();
    let mut admin = Peer::connect_as(&mut r.dev, grant(Role::Admin));
    let () = admin
        .call(&mut r.dev, objects::DEVICE, d::RESTART, &())
        .unwrap();
    assert_eq!(r.host.lock().take_pending(), Some(Pending::Restart));
    r.host.lock().restart(OcaResetCause::ExternalRequest);
    let (i,): (DeviceInfoEntry,) = admin
        .call(&mut r.dev, objects::DEVICE, d::GET_DEVICE_INFO, &())
        .unwrap();
    assert_eq!((i.boot_counter, i.restart_count), (2, 1));
}

/// The firmware slots, shared with the test.
#[derive(Clone)]
struct Slots(Arc<Mutex<VirtualFirmware>>);

impl FirmwareHost for Slots {
    fn versions(&self) -> Vec<ComponentVersion> {
        self.0.lock().unwrap().versions()
    }
    fn model_code(&self) -> [u8; 4] {
        self.0.lock().unwrap().model_code()
    }
    fn locked(&self) -> bool {
        FirmwareHost::locked(&*self.0.lock().unwrap())
    }
    fn hosted(&self) -> bool {
        FirmwareHost::hosted(&*self.0.lock().unwrap())
    }
    fn start(&mut self) -> Result<(), OcaStatus> {
        self.0.lock().unwrap().start()
    }
    fn begin(&mut self, component: u16) -> Result<(), OcaStatus> {
        self.0.lock().unwrap().begin(component)
    }
    fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), OcaStatus> {
        self.0.lock().unwrap().write(offset, data)
    }
    fn verify(&mut self, signature: &[u8]) -> Result<(), OcaStatus> {
        self.0.lock().unwrap().verify(signature)
    }
    fn finish(&mut self) -> Result<(), OcaStatus> {
        self.0.lock().unwrap().finish()
    }
    fn end(&mut self) -> Result<(), OcaStatus> {
        self.0.lock().unwrap().end()
    }
    fn abandon(&mut self) {
        self.0.lock().unwrap().abandon()
    }
}

const FWM: u32 = anyway_control_device::model::object_numbers::FIRMWARE_MANAGER;

fn version(major: u32) -> ComponentVersion {
    ComponentVersion {
        component: MAIN_IMAGE,
        major,
        minor: 0,
        build: 0,
    }
}

fn image(major: u32) -> Vec<u8> {
    let body = vec![0x5a; 100];
    let mut image = ImageHeader {
        model_code: VIRTUAL_MODEL,
        version: version(major),
        length: body.len() as u32,
        digest: [0; 32],
    }
    .to_bytes()
    .to_vec();
    image.extend_from_slice(&body);
    image
}

fn firmware(slots: &Slots) -> (Device, Peer) {
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    let root = dev.root();
    dev.add_at(
        root,
        FWM,
        "FirmwareManager",
        FirmwareManager::new(slots.clone()),
    )
    .unwrap();
    let p = Peer::connect_as(&mut dev, grant(Role::Admin));
    (dev, p)
}

/// Sends `image` with `signature`; the answer of VerifyImage.
fn update(dev: &mut Device, p: &mut Peer, image: &[u8], signature: &[u8]) -> Result<(), OcaStatus> {
    let () = p.call(dev, FWM, fw::START_UPDATE_PROCESS, &())?;
    let main = OcaComponent::try_from(MAIN_IMAGE).unwrap();
    let () = p.call(dev, FWM, fw::BEGIN_ACTIVE_IMAGE_UPDATE, &(main,))?;
    for (n, chunk) in image.chunks(64).enumerate() {
        let () = p.call(
            dev,
            FWM,
            fw::ADD_IMAGE_DATA,
            &(n as u32 + 1, chunk.to_vec()),
        )?;
    }
    let () = p.call(dev, FWM, fw::VERIFY_IMAGE, &(signature.to_vec(),))?;
    let () = p.call(dev, FWM, fw::END_ACTIVE_IMAGE_UPDATE, &())?;
    p.call(dev, FWM, fw::END_UPDATE_PROCESS, &())
}

#[test]
fn an_image_that_does_not_verify_changes_nothing() {
    let slots = Slots(Arc::new(Mutex::new(VirtualFirmware::new(version(1)))));
    let (mut dev, mut p) = firmware(&slots);
    let img = image(2);
    let mut bad = virtual_signature(&img);
    bad[0] ^= 1;
    assert_eq!(
        update(&mut dev, &mut p, &img, &bad),
        Err(OcaStatus::ProcessingFailed)
    );
    let mut short = img.clone();
    short.pop();
    assert_eq!(
        update(&mut dev, &mut p, &short, &virtual_signature(&short)),
        Err(OcaStatus::ProcessingFailed),
        "the header's length"
    );
    let s = slots.0.lock().unwrap();
    assert!(!s.reboot_asked());
    assert_eq!(s.running(), version(1));
}

#[test]
fn new_firmware_on_trial_reverts_unless_it_confirms() {
    let slots = Slots(Arc::new(Mutex::new(VirtualFirmware::new(version(1)))));
    let (mut dev, mut p) = firmware(&slots);
    let img = image(2);
    update(&mut dev, &mut p, &img, &virtual_signature(&img)).unwrap();
    let mut s = slots.0.lock().unwrap();
    assert!(s.reboot_asked());
    assert_eq!(s.boot(), OcaResetCause::Upgrade);
    assert_eq!(s.running(), version(2));
    assert!(s.on_trial());
    assert_ne!(s.state_bits() & (1 << st::FIRMWARE_TRIAL), 0);
    // No confirmation: the watchdog's boot returns to the old slot.
    assert_eq!(s.boot(), OcaResetCause::InternalError);
    assert_eq!(s.running(), version(1));
    assert!(s.reverted());
    assert_ne!(s.state_bits() & (1 << st::FAILSAFE), 0);
}

#[test]
fn confirmed_firmware_sticks() {
    let slots = Slots(Arc::new(Mutex::new(VirtualFirmware::new(version(1)))));
    let (mut dev, mut p) = firmware(&slots);
    let img = image(3);
    update(&mut dev, &mut p, &img, &virtual_signature(&img)).unwrap();
    let mut s = slots.0.lock().unwrap();
    s.boot();
    s.confirm();
    assert_eq!(s.state_bits(), 0);
    assert_eq!(s.boot(), OcaResetCause::PowerOn);
    assert_eq!(s.running(), version(3));
}

#[test]
fn firmware_is_refused_while_locked() {
    let slots = Slots(Arc::new(Mutex::new(VirtualFirmware::new(version(1)))));
    slots.0.lock().unwrap().locked = true;
    let (mut dev, mut p) = firmware(&slots);
    let img = image(2);
    assert_eq!(
        update(&mut dev, &mut p, &img, &virtual_signature(&img)),
        Err(OcaStatus::Locked)
    );
    assert_eq!(slots.0.lock().unwrap().running(), version(1));
}

fn stream(n: u32) -> StreamSeenEntry {
    StreamSeenEntry {
        name: format!("Stream {n}"),
        channels: 2,
        ..StreamSeenEntry::default()
    }
}

#[test]
fn the_engine_serves_pages_and_raises_only_the_generation() {
    let mut h = VirtualHost::new(AID, 2, 2);
    h.set_engine(Some(VirtualEngine {
        streams_seen: (0..100).map(stream).collect(),
        streams_generation: 1,
        web_url: "http://engine.local:8080/".into(),
        ..VirtualEngine::default()
    }));
    let host = MutexCell::new(h);
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    let face = build(&mut dev, host.clone(), FaceOptions::default()).unwrap();
    assert!(face.engine.is_some());
    let mut p = Peer::connect_as(&mut dev, grant(Role::Viewer));
    let g = numbers::engine::GET_STREAMS_SEEN;
    let (total, generation, page): (u32, u32, Vec<StreamSeenEntry>) = p
        .call(&mut dev, objects::ENGINE, g, &(0u32, 1000u16))
        .unwrap();
    assert_eq!(
        (total, generation, page.len()),
        (100, 1, 64),
        "a page is at most 64"
    );
    let (_, _, rest): (u32, u32, Vec<StreamSeenEntry>) = p
        .call(&mut dev, objects::ENGINE, g, &(64u32, 64u16))
        .unwrap();
    assert_eq!(rest.len(), 36);
    assert_eq!(rest[0].name, "Stream 64");
    let (url,): (String,) = p
        .call(&mut dev, objects::ENGINE, numbers::engine::GET_WEB_URL, &())
        .unwrap();
    assert_eq!(url, "http://engine.local:8080/");
    let (info,): (DeviceInfoEntry,) = p
        .call(&mut dev, objects::DEVICE, d::GET_DEVICE_INFO, &())
        .unwrap();
    assert_ne!(info.caps & (1 << numbers::caps::ENGINE_FACTS), 0);
}

#[test]
fn the_host_unmutes_a_phantom_change_when_its_ramp_ends() {
    let mut r = rig();
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    r.host.lock().set_now(1_000, None);
    phantom(&mut r, &mut op, true);
    // Answered at once, the send still muted while +48 V ramps.
    assert_eq!(
        r.host.lock().take_hardware(),
        [Hw::Mute(1, true), Hw::Phantom(1, true), Hw::Ramp(1)]
    );
    r.host.lock().tick(1_000 + PHANTOM_RAMP_MS / 2);
    assert!(r.host.lock().take_hardware().is_empty(), "mid-ramp: muted");
    r.host.lock().tick(1_000 + PHANTOM_RAMP_MS);
    assert_eq!(r.host.lock().take_hardware(), [Hw::Mute(1, false)]);
    // Turning it off ramps down the same way; a pad settles sooner.
    phantom(&mut r, &mut op, false);
    let () = op
        .call(
            &mut r.dev,
            r.ch.pad.ono(),
            oca_switch::SET_POSITION,
            &(1u16,),
        )
        .unwrap();
    r.host.lock().take_hardware();
    let t = 1_000 + PHANTOM_RAMP_MS;
    r.host.lock().tick(t + PAD_SETTLE_MS);
    assert!(
        r.host.lock().take_hardware().is_empty(),
        "the ramp is longer"
    );
    r.host.lock().tick(t + PHANTOM_RAMP_MS);
    assert_eq!(r.host.lock().take_hardware(), [Hw::Mute(1, false)]);
}

fn low_cut(r: &mut Rig, p: &mut Peer, hz: f32) {
    let () = p
        .call(
            &mut r.dev,
            r.ch.low_cut.ono(),
            anyway_control_device::model::oca_filter_classical::SET_FREQUENCY,
            &(hz,),
        )
        .unwrap();
}

#[test]
fn mute_and_low_cut_survive_a_restart_and_a_power_loss() {
    let mut r = rig();
    let mut admin = Peer::connect_as(&mut r.dev, grant(Role::Admin));
    let () = admin
        .call(
            &mut r.dev,
            r.ch.mute.ono(),
            anyway_control_device::model::oca_mute::SET_STATE,
            &(anyway_control_device::model::OcaMuteState::Muted,),
        )
        .unwrap();
    let () = admin
        .call(
            &mut r.dev,
            r.ch.low_cut.ono(),
            anyway_control_device::model::oca_worker::SET_ENABLED,
            &(true,),
        )
        .unwrap();
    low_cut(&mut r, &mut admin, 150.0);
    // The mute and the switch were written before the answers; the
    // frequency waits, and a restart writes it.
    r.host.lock().restart(OcaResetCause::ExternalRequest);
    r.host.lock().power_loss();
    let c = r.host.lock().settings().channels[0].clone();
    assert!(c.mute);
    assert!(c.low_cut);
    assert_eq!(c.low_cut_hz, 150.0);
    let mut r = boot(r.host.clone());
    assert!(r.dev.with(r.ch.mute, |m, _| m.is_muted()));
    assert_eq!(
        r.dev.with(r.ch.low_cut, |l, _| l.get()),
        LowCut {
            enabled: true,
            hz: 150.0,
            order: 2
        }
    );
    // A frequency changed within the last 2 s is lost to a power loss.
    let mut admin = Peer::connect_as(&mut r.dev, grant(Role::Admin));
    low_cut(&mut r, &mut admin, 300.0);
    r.host.lock().power_loss();
    assert_eq!(r.host.lock().settings().channels[0].low_cut_hz, 150.0);
}

#[test]
fn low_cut_frequency_changes_within_two_seconds_are_one_write() {
    let mut r = rig();
    let mut op = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    let before = r.host.lock().store().writes;
    for (hz, at) in [
        (100.0f32, 0u64),
        (120.0, 500),
        (140.0, 1_000),
        (160.0, 1_999),
    ] {
        r.host.lock().set_now(at, None);
        low_cut(&mut r, &mut op, hz);
        assert!(!r.host.lock().tick(at));
    }
    assert!(r.host.lock().tick(LAZY_SAVE_MS));
    assert_eq!(r.host.lock().store().writes, before + 1);
    assert_eq!(r.host.lock().settings().channels[0].low_cut_hz, 160.0);
}

#[test]
fn an_owner_image_is_taken_only_after_a_press_and_shows_as_unofficial() {
    let slots = Slots(Arc::new(Mutex::new(VirtualFirmware::new(version(1)))));
    let (mut dev, mut p) = firmware(&slots);
    let key = *b"mine";
    let img = image(5);
    let signed = owner_signature(&key, &img);
    // No key enrolled: refused.
    assert_eq!(
        update(&mut dev, &mut p, &img, &signed),
        Err(OcaStatus::ProcessingFailed)
    );
    // No press: the key cannot be enrolled.
    assert_eq!(
        slots.0.lock().unwrap().enrol_owner(key, 0),
        Err(EnrolError::NoPress)
    );
    // A press opens the window (bit 6) for 30 s, and then it closes.
    slots.0.lock().unwrap().press(0);
    assert_eq!(
        slots.0.lock().unwrap().enrol_owner(key, OWNER_WINDOW_MS),
        Err(EnrolError::NoPress),
        "30 s later"
    );
    assert_eq!(
        slots.0.lock().unwrap().state_bits() & (1 << st::OWNER_INSTALL_OPEN),
        0
    );
    // A press again: an enrolment within the window closes it.
    slots.0.lock().unwrap().press(100_000);
    assert_ne!(
        slots.0.lock().unwrap().state_bits() & (1 << st::OWNER_INSTALL_OPEN),
        0
    );
    slots
        .0
        .lock()
        .unwrap()
        .enrol_owner(key, 100_000 + OWNER_WINDOW_MS - 1)
        .unwrap();
    assert_eq!(
        slots.0.lock().unwrap().state_bits() & (1 << st::OWNER_INSTALL_OPEN),
        0
    );
    update(&mut dev, &mut p, &img, &signed).unwrap();
    let bits = {
        let mut s = slots.0.lock().unwrap();
        s.boot();
        s.confirm();
        assert_eq!(s.running(), version(5));
        assert!(s.unofficial());
        s.state_bits()
    };
    assert_ne!(bits & (1 << st::UNOFFICIAL_FIRMWARE), 0);
    // The device announces it: st bit 5 in GetDeviceInfo.
    let mut r = rig();
    r.host.lock().set_firmware_bits(bits);
    let mut v = Peer::connect_as(&mut r.dev, grant(Role::Viewer));
    let (i,): (DeviceInfoEntry,) = v
        .call(&mut r.dev, objects::DEVICE, d::GET_DEVICE_INFO, &())
        .unwrap();
    assert_ne!(i.state & (1 << st::UNOFFICIAL_FIRMWARE), 0);
    // An image by the release key makes it official again.
    let img = image(6);
    update(&mut dev, &mut p, &img, &virtual_signature(&img)).unwrap();
    let mut s = slots.0.lock().unwrap();
    s.boot();
    s.confirm();
    assert!(!s.unofficial());
    assert_eq!(s.state_bits() & (1 << st::UNOFFICIAL_FIRMWARE), 0);
}

/// Firmware slots that tell the host while an update is under way.
#[derive(Clone)]
struct Telling {
    slots: Slots,
    host: MutexCell<VirtualHost>,
}

impl FirmwareHost for Telling {
    fn versions(&self) -> Vec<ComponentVersion> {
        self.slots.versions()
    }
    fn model_code(&self) -> [u8; 4] {
        VIRTUAL_MODEL
    }
    fn start(&mut self) -> Result<(), OcaStatus> {
        self.slots.start()?;
        self.host.lock().set_updating(true);
        Ok(())
    }
    fn begin(&mut self, component: u16) -> Result<(), OcaStatus> {
        self.slots.begin(component)
    }
    fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), OcaStatus> {
        self.slots.write(offset, data)
    }
    fn verify(&mut self, signature: &[u8]) -> Result<(), OcaStatus> {
        self.slots.verify(signature)
    }
    fn finish(&mut self) -> Result<(), OcaStatus> {
        self.slots.finish()
    }
    fn end(&mut self) -> Result<(), OcaStatus> {
        self.slots.end()?;
        self.host.lock().set_updating(false);
        Ok(())
    }
    fn abandon(&mut self) {
        self.slots.abandon();
        self.host.lock().set_updating(false);
    }
}

#[test]
fn the_operational_state_reads_updating_during_an_update() {
    use anyway_control_device::model::{
        object_numbers, oca_device_manager as dm, OcaDeviceGenericState, OcaDeviceOperationalState,
    };
    let host = MutexCell::new(VirtualHost::new(AID, 2, 2));
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    let face = build(&mut dev, host.clone(), FaceOptions::default()).unwrap();
    let slots = Slots(Arc::new(Mutex::new(VirtualFirmware::new(version(1)))));
    let root = dev.root();
    dev.add_at(
        root,
        FWM,
        "FirmwareManager",
        FirmwareManager::new(Telling {
            slots,
            host: host.clone(),
        }),
    )
    .unwrap();
    let mut p = Peer::connect_as(&mut dev, grant(Role::Admin));
    let state = |dev: &mut Device, p: &mut Peer| -> OcaDeviceGenericState {
        let (s,): (OcaDeviceOperationalState,) = p
            .call(
                dev,
                object_numbers::DEVICE_MANAGER,
                dm::GET_OPERATIONAL_STATE,
                &(),
            )
            .unwrap();
        s.generic
    };
    assert_eq!(
        state(&mut dev, &mut p),
        OcaDeviceGenericState::NormalOperation
    );
    let () = p
        .call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &())
        .unwrap();
    announce(&mut dev, &face, &host);
    assert_eq!(state(&mut dev, &mut p), OcaDeviceGenericState::Updating);
    // A device state that comes meanwhile does not end it.
    host.lock().set_device_states(vec![DeviceState {
        code: numbers::device_state::NO_INPUT_DEVICE,
        text: "no input device".into(),
    }]);
    announce(&mut dev, &face, &host);
    assert_eq!(state(&mut dev, &mut p), OcaDeviceGenericState::Updating);
    let img = image(2);
    let main = OcaComponent::try_from(MAIN_IMAGE).unwrap();
    let () = p
        .call(&mut dev, FWM, fw::BEGIN_ACTIVE_IMAGE_UPDATE, &(main,))
        .unwrap();
    for (n, c) in img.chunks(64).enumerate() {
        let () = p
            .call(&mut dev, FWM, fw::ADD_IMAGE_DATA, &(n as u32, c.to_vec()))
            .unwrap();
    }
    let () = p
        .call(
            &mut dev,
            FWM,
            fw::VERIFY_IMAGE,
            &(virtual_signature(&img).to_vec(),),
        )
        .unwrap();
    let () = p
        .call(&mut dev, FWM, fw::END_ACTIVE_IMAGE_UPDATE, &())
        .unwrap();
    let () = p.call(&mut dev, FWM, fw::END_UPDATE_PROCESS, &()).unwrap();
    announce(&mut dev, &face, &host);
    assert_eq!(state(&mut dev, &mut p), OcaDeviceGenericState::Fault);
}

#[test]
fn a_factory_reset_clears_the_owner_key() {
    let slots = Slots(Arc::new(Mutex::new(VirtualFirmware::new(version(1)))));
    let (mut dev, mut p) = firmware(&slots);
    let key = *b"mine";
    slots.0.lock().unwrap().press(0);
    slots.0.lock().unwrap().enrol_owner(key, 1).unwrap();
    assert!(slots.0.lock().unwrap().owner_enrolled());
    slots.0.lock().unwrap().factory_reset();
    assert!(!slots.0.lock().unwrap().owner_enrolled());
    // The old owner's image is refused until a new press enrols a key.
    let img = image(3);
    assert_eq!(
        update(&mut dev, &mut p, &img, &owner_signature(&key, &img)),
        Err(OcaStatus::ProcessingFailed)
    );
}

#[test]
fn while_locked_only_the_lock_holder_changes_phantom_on_the_virtual_device() {
    let mut r = rig();
    let mut holder = Peer::connect_as(&mut r.dev, grant(Role::Operator));
    let mut other = Peer::connect_as(&mut r.dev, grant(Role::Admin));
    r.host.lock().lock_for(holder.session());
    let x: Result<(), _> = other.call(
        &mut r.dev,
        r.ch.phantom.ono(),
        oca_switch::SET_POSITION,
        &(1u16,),
    );
    assert_eq!(x, Err(OcaStatus::Locked));
    phantom(&mut r, &mut holder, true);
    assert!(r.host.lock().settings().channels[0].phantom);
    r.host.lock().set_locked(true);
    let x: Result<(), _> = holder.call(
        &mut r.dev,
        r.ch.phantom.ono(),
        oca_switch::SET_POSITION,
        &(0u16,),
    );
    assert_eq!(x, Err(OcaStatus::Locked), "held on the unit");
}
