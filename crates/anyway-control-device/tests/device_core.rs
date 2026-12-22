// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the device core adds to the device side: the small limits and the
//! admin seat, the reset cause, the firmware manager over a host, the time
//! and media clock managers and agents, the counter set, the identify
//! actuator, the classical filter, the rate-capped meter, the preamp's
//! rules and the lazy saver.

use anyway_control_device::controls::preamp::{
    add_channel, DeviceLock, LazySaver, LowCut, PreampHook, PreampItem, LAZY_SAVE_MS,
};
use anyway_control_device::controls::*;
use anyway_control_device::firmware::{
    ComponentVersion, HeaderError, ImageHeader, IMAGE_HEADER_LEN, MAIN_IMAGE,
};
use anyway_control_device::testing::Peer;
use anyway_control_device::{
    Access, Device, DeviceInfo, DeviceTimeManager, FirmwareHost, FirmwareManager, Grant, Limits,
    MediaClockManager, Principal, Role, Via,
};
use anyway_control_model::{
    object_numbers, oca_counter_set_agent as csa, oca_device_manager,
    oca_device_time_manager as dtm, oca_filter_classical as fc, oca_firmware_manager as fw,
    oca_gain, oca_identification_actuator, oca_level_sensor, oca_media_clock3,
    oca_media_clock_manager as mcm, oca_mute, oca_subscription_manager as sm, oca_switch,
    oca_time_source, oca_worker, OcaClassicalFilterShape, OcaComponent, OcaCounter, OcaCounterSet,
    OcaEvent, OcaEventID, OcaFilterPassband, OcaMediaClockRate, OcaMuteState,
    OcaNotificationDeliveryMode, OcaParameterMask, OcaResetCause, OcaStatus, OcaTime,
    OcaTimeDeliveryMechanism, OcaTimeSourceSyncStatus, OcaVersion, PropertyId,
};
use anyway_control_ocp1::{decode_pdu, Pdu, PropertyChangedRaw};
use std::sync::{Arc, Mutex};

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
            object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
}

fn changes(p: &mut Peer, dev: &mut Device) -> Vec<(PropertyId, Vec<u8>)> {
    p.poll(dev);
    let mut all = Vec::new();
    for pdu in p.take_notifications() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("a new-style notification")
        };
        for n in ns {
            let data = PropertyChangedRaw::parse(n.data).unwrap();
            all.push((data.property, data.value.to_vec()));
        }
    }
    all
}

fn grant(role: Role) -> Grant {
    Grant::new(Principal::anonymous(), role, Via::Tcp)
}

#[test]
fn small_limits_are_the_core_minimum() {
    let l = Limits::small();
    assert_eq!(l.max_sessions, 8);
    assert_eq!(l.read_only_seats(), 4);
    assert_eq!(l.max_subscriptions_per_session, 256);
    assert_eq!(l.max_queued_bytes, 64 * 1024);
    assert_eq!(l.admin_seats, 1);
    assert_eq!(Limits::default().admin_seats, 1);
}

#[test]
fn a_seat_is_kept_for_an_admin() {
    let mut l = Limits::small();
    l.min_idle_evict_ms = 1_000_000;
    let mut dev = Device::new(DeviceInfo::default(), l);
    // Seven operators fill all but the kept seat.
    for _ in 0..7 {
        assert!(dev.connect_as(0, grant(Role::Operator)).is_some());
    }
    // An eighth operator finds the table full (nobody idle long enough).
    assert!(dev.connect_as(1, grant(Role::Operator)).is_none());
    // An admin takes the kept seat.
    let admin = dev.connect_as(2, grant(Role::Admin)).unwrap();
    assert!(admin.evicted.is_none());
    assert_eq!(dev.sessions_open(), 8);
    // With the admin open, nothing more is kept; the table is really full.
    assert!(dev.connect_as(3, grant(Role::Operator)).is_none());
    dev.disconnect(admin.session);
    // The seat is kept again.
    assert!(dev.connect_as(4, grant(Role::Operator)).is_none());
}

#[test]
fn a_full_newcomer_still_takes_an_idle_seat_when_the_kept_one_is_left() {
    let mut l = Limits::small();
    l.min_idle_evict_ms = 10;
    let mut dev = Device::new(DeviceInfo::default(), l);
    for _ in 0..7 {
        dev.connect_as(0, grant(Role::Operator)).unwrap();
    }
    let a = dev.connect_as(100, grant(Role::Operator)).unwrap();
    assert!(a.evicted.is_some(), "an idle operator gave its seat");
    assert_eq!(dev.sessions_open(), 7);
}

#[test]
fn the_reset_cause_is_the_hosts() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let mut p = Peer::connect(&mut dev);
    let dm = object_numbers::DEVICE_MANAGER;
    let cause: OcaResetCause = p
        .call(&mut dev, dm, oca_device_manager::GET_RESET_CAUSE, &())
        .map(|(c,)| c)
        .unwrap();
    assert_eq!(cause, OcaResetCause::PowerOn);
    let m = dev.device_manager();
    dev.with(m, |m, _| m.set_reset_cause(OcaResetCause::Upgrade));
    let (cause,): (OcaResetCause,) = p
        .call(&mut dev, dm, oca_device_manager::GET_RESET_CAUSE, &())
        .unwrap();
    assert_eq!(cause, OcaResetCause::Upgrade);
}

/// A firmware host that records what it is asked and verifies one
/// signature.
#[derive(Clone, Default)]
struct Flash {
    log: Arc<Mutex<Vec<String>>>,
    locked: Arc<Mutex<bool>>,
    hosted: bool,
    image: Arc<Mutex<Vec<u8>>>,
}

const MODEL: [u8; 4] = *b"TEST";

/// An image of `body`, with its header.
fn image(body: &[u8]) -> Vec<u8> {
    let mut img = ImageHeader {
        model_code: MODEL,
        version: ComponentVersion::new(MAIN_IMAGE, 2, 0, 0),
        length: body.len() as u32,
        digest: [0; 32],
    }
    .to_bytes()
    .to_vec();
    img.extend_from_slice(body);
    img
}

impl FirmwareHost for Flash {
    fn versions(&self) -> Vec<ComponentVersion> {
        vec![ComponentVersion::new(MAIN_IMAGE, 1, 2, 3)]
    }
    fn model_code(&self) -> [u8; 4] {
        MODEL
    }
    fn locked(&self) -> bool {
        *self.locked.lock().unwrap()
    }
    fn hosted(&self) -> bool {
        self.hosted
    }
    fn start(&mut self) -> Result<(), OcaStatus> {
        self.log.lock().unwrap().push("start".into());
        self.image.lock().unwrap().clear();
        Ok(())
    }
    fn begin(&mut self, component: u16) -> Result<(), OcaStatus> {
        if component != MAIN_IMAGE {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        self.log.lock().unwrap().push(format!("begin {component}"));
        Ok(())
    }
    fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), OcaStatus> {
        let mut img = self.image.lock().unwrap();
        assert_eq!(offset as usize, img.len());
        img.extend_from_slice(data);
        Ok(())
    }
    fn verify(&mut self, signature: &[u8]) -> Result<(), OcaStatus> {
        if signature != b"good" {
            return Err(OcaStatus::ProcessingFailed);
        }
        self.log.lock().unwrap().push("verified".into());
        Ok(())
    }
    fn end(&mut self) -> Result<(), OcaStatus> {
        self.log.lock().unwrap().push("reboot on trial".into());
        Ok(())
    }
    fn abandon(&mut self) {
        self.log.lock().unwrap().push("abandon".into());
    }
}

fn firmware_device(flash: Flash) -> (Device, Peer) {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    dev.add_at(
        root,
        object_numbers::FIRMWARE_MANAGER,
        "FirmwareManager",
        FirmwareManager::new(flash).with_max_chunk(64),
    )
    .unwrap();
    let p = Peer::connect(&mut dev);
    (dev, p)
}

const FWM: u32 = object_numbers::FIRMWARE_MANAGER;
fn main_component() -> OcaComponent {
    OcaComponent::try_from(MAIN_IMAGE).unwrap()
}

#[test]
fn an_update_runs_in_order_and_ends_on_trial() {
    let flash = Flash::default();
    let (mut dev, mut p) = firmware_device(flash.clone());
    let (versions,): (Vec<OcaVersion>,) = p
        .call(&mut dev, FWM, fw::GET_COMPONENT_VERSIONS, &())
        .unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(
        (versions[0].major, versions[0].minor, versions[0].build),
        (1, 2, 3)
    );
    // Out of order: nothing started.
    let r: Result<(), _> = p.call(
        &mut dev,
        FWM,
        fw::BEGIN_ACTIVE_IMAGE_UPDATE,
        &(main_component(),),
    );
    assert_eq!(r, Err(OcaStatus::InvalidRequest));
    let () = p
        .call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &())
        .unwrap();
    let () = p
        .call(
            &mut dev,
            FWM,
            fw::BEGIN_ACTIVE_IMAGE_UPDATE,
            &(main_component(),),
        )
        .unwrap();
    let img = image(b"abcdef");
    let () = p
        .call(
            &mut dev,
            FWM,
            fw::ADD_IMAGE_DATA,
            &(7u32, img[..64].to_vec()),
        )
        .unwrap();
    // A chunk past the limit, and an ID out of sequence.
    let r: Result<(), _> = p.call(&mut dev, FWM, fw::ADD_IMAGE_DATA, &(8u32, vec![0u8; 65]));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    let r: Result<(), _> = p.call(
        &mut dev,
        FWM,
        fw::ADD_IMAGE_DATA,
        &(9u32, img[64..].to_vec()),
    );
    assert_eq!(r, Err(OcaStatus::InvalidRequest));
    // Past the body the header states.
    let r: Result<(), _> = p.call(&mut dev, FWM, fw::ADD_IMAGE_DATA, &(8u32, b"efg".to_vec()));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    let () = p
        .call(
            &mut dev,
            FWM,
            fw::ADD_IMAGE_DATA,
            &(8u32, img[64..].to_vec()),
        )
        .unwrap();
    // Not verified: the component cannot end.
    let r: Result<(), _> = p.call(&mut dev, FWM, fw::END_ACTIVE_IMAGE_UPDATE, &());
    assert_eq!(r, Err(OcaStatus::InvalidRequest));
    let r: Result<(), _> = p.call(&mut dev, FWM, fw::VERIFY_IMAGE, &(b"bad".to_vec(),));
    assert_eq!(r, Err(OcaStatus::ProcessingFailed));
    let () = p
        .call(&mut dev, FWM, fw::VERIFY_IMAGE, &(b"good".to_vec(),))
        .unwrap();
    let () = p
        .call(&mut dev, FWM, fw::END_ACTIVE_IMAGE_UPDATE, &())
        .unwrap();
    let () = p.call(&mut dev, FWM, fw::END_UPDATE_PROCESS, &()).unwrap();
    assert_eq!(*flash.image.lock().unwrap(), img);
    assert_eq!(
        *flash.log.lock().unwrap(),
        ["start", "begin 1", "verified", "reboot on trial"]
    );
}

#[test]
fn an_update_is_refused_while_locked_and_for_a_hosted_program() {
    let flash = Flash::default();
    *flash.locked.lock().unwrap() = true;
    let (mut dev, mut p) = firmware_device(flash.clone());
    let r: Result<(), _> = p.call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &());
    assert_eq!(r, Err(OcaStatus::Locked));
    // Versions are still read.
    let r: Result<(Vec<OcaVersion>,), _> = p.call(&mut dev, FWM, fw::GET_COMPONENT_VERSIONS, &());
    assert!(r.is_ok());
    let hosted = Flash {
        hosted: true,
        ..Flash::default()
    };
    let (mut dev, mut p) = firmware_device(hosted);
    let r: Result<(), _> = p.call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
}

#[test]
fn an_update_needs_an_admin() {
    let (mut dev, _) = firmware_device(Flash::default());
    let mut viewer = Peer::connect_with(&mut dev, Access::ReadOnly);
    let r: Result<(), _> = viewer.call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &());
    assert_eq!(r, Err(OcaStatus::PermissionDenied));
    let mut op = Peer::connect_as(&mut dev, grant(Role::Operator));
    let r: Result<(), _> = op.call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &());
    assert_eq!(r, Err(OcaStatus::PermissionDenied));
}

#[test]
fn a_new_start_abandons_the_open_process() {
    let flash = Flash::default();
    let (mut dev, mut p) = firmware_device(flash.clone());
    let () = p
        .call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &())
        .unwrap();
    let () = p
        .call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &())
        .unwrap();
    assert_eq!(*flash.log.lock().unwrap(), ["start", "abandon", "start"]);
}

/// Starts an update of component 1 and sends `img` in chunks of 64.
fn send(dev: &mut Device, p: &mut Peer, img: &[u8]) {
    send_in(dev, p, img, 64).unwrap();
}

/// Starts an update and sends `img` in chunks of `size`: the first refusal.
fn send_in(dev: &mut Device, p: &mut Peer, img: &[u8], size: usize) -> Result<(), OcaStatus> {
    let () = p.call(dev, FWM, fw::START_UPDATE_PROCESS, &()).unwrap();
    let () = p
        .call(
            dev,
            FWM,
            fw::BEGIN_ACTIVE_IMAGE_UPDATE,
            &(main_component(),),
        )
        .unwrap();
    for (n, c) in img.chunks(size).enumerate() {
        let () = p.call(dev, FWM, fw::ADD_IMAGE_DATA, &(n as u32, c.to_vec()))?;
    }
    Ok(())
}

#[test]
fn the_manager_checks_the_header_before_the_host() {
    let flash = Flash::default();
    let (mut dev, mut p) = firmware_device(flash.clone());
    let verify = |dev: &mut Device, p: &mut Peer| -> Result<(), OcaStatus> {
        p.call(dev, FWM, fw::VERIFY_IMAGE, &(b"good".to_vec(),))
    };
    // No header at all.
    send(&mut dev, &mut p, b"plain bytes");
    assert_eq!(verify(&mut dev, &mut p), Err(OcaStatus::ProcessingFailed));
    // Another model: refused with the chunk that completes the header.
    let mut other = image(b"body");
    other[6..10].copy_from_slice(b"ELSE");
    assert_eq!(
        send_in(&mut dev, &mut p, &other, 64),
        Err(OcaStatus::ProcessingFailed)
    );
    assert!(flash.image.lock().unwrap().is_empty(), "nothing written");
    // Another component than the one begun.
    let mut comp = image(b"body");
    comp[10..12].copy_from_slice(&2u16.to_be_bytes());
    assert_eq!(
        send_in(&mut dev, &mut p, &comp, 64),
        Err(OcaStatus::ProcessingFailed)
    );
    // Shorter than the header says.
    let img = image(b"body");
    send(&mut dev, &mut p, &img[..img.len() - 1]);
    assert_eq!(verify(&mut dev, &mut p), Err(OcaStatus::ProcessingFailed));
    assert!(
        !flash.log.lock().unwrap().iter().any(|l| l == "verified"),
        "the host was never asked"
    );
    send(&mut dev, &mut p, &img);
    verify(&mut dev, &mut p).unwrap();
}

#[test]
fn a_bad_header_stops_the_chunk_stream_before_verify() {
    let flash = Flash::default();
    let (mut dev, mut p) = firmware_device(flash.clone());
    let mut bad = image(&[9u8; 40]);
    bad[..4].copy_from_slice(b"XXXX");
    // 30 bytes: the header is not complete yet, and the chunk is taken.
    assert_eq!(send_in(&mut dev, &mut p, &bad[..30], 30), Ok(()));
    assert_eq!(flash.image.lock().unwrap().len(), 30);
    // The chunk that completes it is refused before the host sees it.
    let add = |dev: &mut Device, p: &mut Peer, id: u32, c: &[u8]| -> Result<(), OcaStatus> {
        p.call(dev, FWM, fw::ADD_IMAGE_DATA, &(id, c.to_vec()))
    };
    assert_eq!(
        add(&mut dev, &mut p, 1, &bad[30..60]),
        Err(OcaStatus::ProcessingFailed)
    );
    assert_eq!(flash.image.lock().unwrap().len(), 30, "not written");
    // And so is every later try.
    assert_eq!(
        add(&mut dev, &mut p, 1, &bad[30..90]),
        Err(OcaStatus::ProcessingFailed)
    );
    assert_eq!(flash.image.lock().unwrap().len(), 30);
}

#[test]
fn an_update_belongs_to_its_session() {
    let flash = Flash::default();
    let (mut dev, mut p) = firmware_device(flash.clone());
    let mut other = Peer::connect_as(&mut dev, grant(Role::Admin));
    send(&mut dev, &mut p, &image(b"body"));
    let r: Result<(), _> = other.call(&mut dev, FWM, fw::VERIFY_IMAGE, &(b"good".to_vec(),));
    assert_eq!(r, Err(OcaStatus::InvalidRequest));
    let r: Result<(), _> = other.call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &());
    assert_eq!(r, Err(OcaStatus::InvalidRequest), "nor take it over");
    // Its session closes: the process is abandoned, and another may start.
    dev.disconnect(p.session());
    assert_eq!(flash.log.lock().unwrap().last().unwrap(), "abandon");
    let () = other
        .call(&mut dev, FWM, fw::START_UPDATE_PROCESS, &())
        .unwrap();
}

#[test]
fn an_image_header_reads_back() {
    let h = ImageHeader {
        model_code: *b"MIC1",
        version: ComponentVersion::new(MAIN_IMAGE, 1, 0, 42),
        length: 123_456,
        digest: [7; 32],
    };
    let b = h.to_bytes();
    assert_eq!(b.len(), IMAGE_HEADER_LEN);
    assert_eq!(&b[..4], b"AWFW");
    assert_eq!(ImageHeader::parse(&b), Ok(h));
    assert_eq!(ImageHeader::parse(&b[..10]), Err(HeaderError::Short));
    let mut bad = b;
    bad[0] = b'X';
    assert_eq!(ImageHeader::parse(&bad), Err(HeaderError::Magic));
    let mut v2 = b;
    v2[5] = 2;
    assert_eq!(ImageHeader::parse(&v2), Err(HeaderError::Version(2)));
}

#[test]
fn the_time_and_clock_managers_list_their_agents() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let ptp = dev
        .add(root, "PTP", TimeSource::ptp("PTP", "domain 0"))
        .unwrap();
    let clock = dev
        .add(
            root,
            "Media clock",
            MediaClock3::new("Media clock", rate_48k(), ptp.ono()),
        )
        .unwrap();
    let tai = OcaTime {
        negative: false,
        seconds: 1_800_000_000,
        nanoseconds: 5,
    };
    dev.add_at(
        root,
        object_numbers::DEVICE_TIME_MANAGER,
        "DeviceTimeManager",
        DeviceTimeManager::new(vec![ptp.ono()], move || tai.clone()),
    )
    .unwrap();
    dev.add_at(
        root,
        object_numbers::MEDIA_CLOCK_MANAGER,
        "MediaClockManager",
        MediaClockManager::new(vec![clock.ono()]),
    )
    .unwrap();
    let mut p = Peer::connect(&mut dev);
    let tm = object_numbers::DEVICE_TIME_MANAGER;
    let (sources,): (Vec<u32>,) = p.call(&mut dev, tm, dtm::GET_TIME_SOURCES, &()).unwrap();
    assert_eq!(sources, [ptp.ono()]);
    let (now,): (OcaTime,) = p.call(&mut dev, tm, dtm::GET_DEVICE_TIME, &()).unwrap();
    assert_eq!(now.seconds, 1_800_000_000);
    let r: Result<(), _> = p.call(
        &mut dev,
        tm,
        dtm::SET_CURRENT_DEVICE_TIME_SOURCE,
        &(9999u32,),
    );
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    let (clocks,): (Vec<u32>,) = p
        .call(
            &mut dev,
            object_numbers::MEDIA_CLOCK_MANAGER,
            mcm::GET_CLOCK3S,
            &(),
        )
        .unwrap();
    assert_eq!(clocks, [clock.ono()]);
    let (rate, source): (OcaMediaClockRate, u32) = p
        .call(
            &mut dev,
            clock.ono(),
            oca_media_clock3::GET_CURRENT_RATE,
            &(),
        )
        .unwrap();
    assert_eq!((rate.nominal_rate, source), (48_000.0, ptp.ono()));
    let (mech,): (OcaTimeDeliveryMechanism,) = p
        .call(
            &mut dev,
            ptp.ono(),
            oca_time_source::GET_TIME_DELIVERY_MECHANISM,
            &(),
        )
        .unwrap();
    assert_eq!(mech, OcaTimeDeliveryMechanism::IEEE1588_2019);
    subscribe(&mut p, &mut dev, ptp.ono());
    dev.with(ptp, |t, cx| {
        t.set_sync_status(cx, OcaTimeSourceSyncStatus::Synchronized)
    });
    let got = changes(&mut p, &mut dev);
    assert_eq!(got, [(oca_time_source::PROP_SYNC_STATUS, vec![3])]);
    let (sync,): (OcaTimeSourceSyncStatus,) = p
        .call(&mut dev, ptp.ono(), oca_time_source::GET_SYNC_STATUS, &())
        .unwrap();
    assert_eq!(sync, OcaTimeSourceSyncStatus::Synchronized);
}

#[test]
fn counters_count_and_reset() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let c = dev
        .add(
            root,
            "Counters",
            CounterSetAgent::new("Counters", vec![1], &["PTP announces", "Link changes"]),
        )
        .unwrap();
    dev.with(c, |c, _| {
        c.add(1, 5);
        c.add(2, 1);
        c.add(99, 1);
    });
    let mut p = Peer::connect(&mut dev);
    let (set,): (OcaCounterSet,) = p
        .call(&mut dev, c.ono(), csa::GET_COUNTER_SET, &())
        .unwrap();
    assert_eq!(set.counters.len(), 2);
    assert_eq!(
        (set.counters[0].value, set.counters[0].role.as_str()),
        (5, "PTP announces")
    );
    let () = p
        .call(&mut dev, c.ono(), csa::RESET_COUNTER, &(1u16,))
        .unwrap();
    let (one,): (OcaCounter,) = p
        .call(&mut dev, c.ono(), csa::GET_COUNTER, &(1u16,))
        .unwrap();
    assert_eq!(one.value, 0);
    let r: Result<(OcaCounter,), _> = p.call(&mut dev, c.ono(), csa::GET_COUNTER, &(3u16,));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
}

#[test]
fn identify_is_an_operators_change() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let id = dev
        .add(root, "Identify", IdentificationActuator::new("Identify"))
        .unwrap();
    let mut op = Peer::connect_as(&mut dev, grant(Role::Operator));
    let () = op
        .call(
            &mut dev,
            id.ono(),
            oca_identification_actuator::SET_ACTIVE,
            &(true,),
        )
        .unwrap();
    assert!(dev.with(id, |i, _| i.active()));
    let mut viewer = Peer::connect_with(&mut dev, Access::ReadOnly);
    let r: Result<(), _> = viewer.call(
        &mut dev,
        id.ono(),
        oca_identification_actuator::SET_ACTIVE,
        &(false,),
    );
    assert_eq!(r, Err(OcaStatus::PermissionDenied));
}

#[test]
fn a_filters_set_multiple_is_all_or_none() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let f = dev
        .add(root, "Low cut", FilterClassical::low_cut("Low cut", true))
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    let set = |p: &mut Peer, dev: &mut Device, mask: u16, hz: f32, order: u16| -> Result<(), _> {
        p.call(
            dev,
            f.ono(),
            fc::SET_MULTIPLE,
            &(
                OcaParameterMask(mask),
                hz,
                OcaFilterPassband::HiPass,
                OcaClassicalFilterShape::Butterworth,
                order,
                0.0f32,
            ),
        )
    };
    assert_eq!(
        set(&mut p, &mut dev, 0b1001, 120.0, 9),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(dev.with(f, |f, _| (f.frequency(), f.order())), (80.0, 2));
    assert_eq!(set(&mut p, &mut dev, 0b1001, 120.0, 4), Ok(()));
    assert_eq!(dev.with(f, |f, _| (f.frequency(), f.order())), (120.0, 4));
    // Bits not given are not set.
    assert_eq!(set(&mut p, &mut dev, 0b0001, 100.0, 1), Ok(()));
    assert_eq!(dev.with(f, |f, _| (f.frequency(), f.order())), (100.0, 4));
    let (hz, min, max): (f32, f32, f32) =
        p.call(&mut dev, f.ono(), fc::GET_FREQUENCY, &()).unwrap();
    assert_eq!((hz, min, max), (100.0, 20.0, 500.0));
}

#[test]
fn a_meter_tells_its_peak_at_most_ten_times_a_second() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let m = dev
        .add(root, "Meter", AudioLevelSensor::new("Meter", -96.0..=0.0))
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, m.ono());
    // 1000 readings over one second: a reading every millisecond.
    for ms in 0..1000u64 {
        let level = if ms == 450 { -1.0 } else { -40.0 };
        dev.with(m, |m, cx| m.set_reading(cx, ms, level));
    }
    let got = changes(&mut p, &mut dev);
    assert_eq!(got.len(), 10, "one every 100 ms");
    assert!(got
        .iter()
        .all(|(id, _)| *id == oca_level_sensor::PROP_READING));
    // The short peak at 450 ms is in the one told at 500 ms.
    let values: Vec<f32> = got
        .iter()
        .map(|(_, v)| f32::from_be_bytes([v[0], v[1], v[2], v[3]]))
        .collect();
    assert_eq!(values[5], -1.0);
    assert!(values.iter().filter(|v| **v == -1.0).count() == 1);
    // The last was told at 900 ms, so 1000 ms is told at once; 1050 ms is
    // held, and told by tick once its interval passes.
    dev.with(m, |m, cx| m.set_reading(cx, 1000, -3.0));
    assert_eq!(changes(&mut p, &mut dev).len(), 1, "told at 1000 ms");
    dev.with(m, |m, cx| m.set_reading(cx, 1050, -3.0));
    assert!(changes(&mut p, &mut dev).is_empty());
    dev.with(m, |m, cx| m.tick(cx, 1099));
    assert!(changes(&mut p, &mut dev).is_empty());
    dev.with(m, |m, cx| m.tick(cx, 1100));
    assert_eq!(changes(&mut p, &mut dev).len(), 1);
}

/// A preamp's hardware and store, recorded.
#[derive(Clone, Default)]
struct Bench {
    inner: Arc<Mutex<BenchState>>,
}

#[derive(Default)]
struct BenchState {
    lock: DeviceLock,
    log: Vec<String>,
    fail_save: bool,
    lazy: Vec<PreampItem>,
}

impl PreampHook for Bench {
    fn device_lock(&self) -> DeviceLock {
        self.inner.lock().unwrap().lock
    }
    fn mute_send(&mut self, ch: u16) {
        self.inner.lock().unwrap().log.push(format!("mute {ch}"));
    }
    fn set_mute(&mut self, ch: u16, muted: bool) -> Result<(), OcaStatus> {
        self.inner
            .lock()
            .unwrap()
            .log
            .push(format!("channel mute {ch} {muted}"));
        Ok(())
    }
    fn set_low_cut(&mut self, ch: u16, lc: LowCut) -> Result<(), OcaStatus> {
        self.inner.lock().unwrap().log.push(format!(
            "low cut {ch} {} {} {}",
            lc.enabled, lc.hz, lc.order
        ));
        Ok(())
    }
    fn set_pad(&mut self, ch: u16, on: bool) -> Result<(), OcaStatus> {
        self.inner
            .lock()
            .unwrap()
            .log
            .push(format!("pad {ch} {on}"));
        Ok(())
    }
    fn set_phantom(&mut self, ch: u16, on: bool) -> Result<(), OcaStatus> {
        self.inner
            .lock()
            .unwrap()
            .log
            .push(format!("phantom {ch} {on}"));
        Ok(())
    }
    fn set_gain(&mut self, _ch: u16, db: f32) -> Result<f32, OcaStatus> {
        // 3 dB steps.
        Ok((db / 3.0).round() * 3.0)
    }
    fn save(&mut self, ch: u16, item: PreampItem) -> Result<(), OcaStatus> {
        let mut s = self.inner.lock().unwrap();
        if s.fail_save {
            return Err(OcaStatus::DeviceError);
        }
        s.log.push(format!("save {ch} {item:?}"));
        Ok(())
    }
    fn save_lazy(&mut self, _ch: u16, item: PreampItem) {
        self.inner.lock().unwrap().lazy.push(item);
    }
}

fn preamp() -> (
    Device,
    Bench,
    anyway_control_device::controls::preamp::PreampChannel,
) {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let bench = Bench::default();
    let root = dev.root();
    let ch = add_channel(&mut dev, root, 1, 0.0..=60.0, bench.clone()).unwrap();
    (dev, bench, ch)
}

#[test]
fn phantom_is_switched_with_the_send_muted_and_saved_before_the_answer() {
    let (mut dev, bench, ch) = preamp();
    let mut op = Peer::connect_as(&mut dev, grant(Role::Operator));
    let () = op
        .call(
            &mut dev,
            ch.phantom.ono(),
            oca_switch::SET_POSITION,
            &(1u16,),
        )
        .unwrap();
    assert_eq!(
        bench.inner.lock().unwrap().log,
        // The unmute is the host's, when the ramp has ended.
        ["mute 1", "phantom 1 true", "save 1 Phantom(true)"]
    );
    assert!(dev.with(ch.phantom, |s, _| s.is_on()));
    let (names,): (Vec<String>,) = op
        .call(
            &mut dev,
            ch.phantom.ono(),
            oca_switch::GET_POSITION_NAMES,
            &(),
        )
        .unwrap();
    assert_eq!(names, ["Off", "+48 V"]);
}

#[test]
fn while_locked_only_the_lock_holder_changes_phantom() {
    let (mut dev, bench, ch) = preamp();
    let set = |dev: &mut Device, p: &mut Peer, pos: u16| -> Result<(), OcaStatus> {
        p.call(dev, ch.phantom.ono(), oca_switch::SET_POSITION, &(pos,))
    };
    let mut holder = Peer::connect_as(&mut dev, grant(Role::Operator));
    let mut admin = Peer::connect_as(&mut dev, grant(Role::Admin));
    let mut viewer = Peer::connect_as(&mut dev, grant(Role::Viewer));
    bench.inner.lock().unwrap().lock = DeviceLock::Session(holder.session());
    // Another session, an admin too, is refused, on or off.
    assert_eq!(set(&mut dev, &mut admin, 1), Err(OcaStatus::Locked));
    assert!(
        bench.inner.lock().unwrap().log.is_empty(),
        "nothing switched"
    );
    // The holder, with the switch's role (Operate), may, on and off.
    set(&mut dev, &mut holder, 1).unwrap();
    assert_eq!(set(&mut dev, &mut admin, 0), Err(OcaStatus::Locked));
    set(&mut dev, &mut holder, 0).unwrap();
    // A holder without the role is refused by the role check first.
    bench.inner.lock().unwrap().lock = DeviceLock::Session(viewer.session());
    assert_eq!(
        set(&mut dev, &mut viewer, 1),
        Err(OcaStatus::PermissionDenied)
    );
    // A lock held on the unit refuses every session.
    bench.inner.lock().unwrap().lock = DeviceLock::Unit;
    assert_eq!(set(&mut dev, &mut holder, 1), Err(OcaStatus::Locked));
    assert_eq!(set(&mut dev, &mut admin, 1), Err(OcaStatus::Locked));
    // Unlocked: any operator.
    bench.inner.lock().unwrap().lock = DeviceLock::Off;
    set(&mut dev, &mut admin, 1).unwrap();
    assert!(dev.with(ch.phantom, |s, _| s.is_on()));
}

#[test]
fn no_automatic_actor_turns_phantom_on() {
    let (mut dev, bench, ch) = preamp();
    // A preset (the device's own code) may not turn it on.
    let r = dev.with(ch.phantom, |s, cx| s.set_automatic(cx, true));
    assert_eq!(r, Err(OcaStatus::PermissionDenied));
    assert!(!dev.with(ch.phantom, |s, _| s.is_on()));
    // Nor may local code through the class method.
    let r = dev.with(ch.phantom, |s, cx| {
        anyway_control_device::generated::OcaSwitch::set_position(s, cx, 1)
    });
    assert_eq!(r, Err(OcaStatus::PermissionDenied));
    // The installer's restore may, with the mute around it.
    dev.with(ch.phantom, |s, cx| s.restore_after_power_loss(cx))
        .unwrap();
    assert!(dev.with(ch.phantom, |s, _| s.is_on()));
    assert_eq!(bench.inner.lock().unwrap().log[0], "mute 1");
    // And an automatic actor may turn it off.
    dev.with(ch.phantom, |s, cx| s.set_automatic(cx, false))
        .unwrap();
    assert!(!dev.with(ch.phantom, |s, _| s.is_on()));
}

#[test]
fn a_failed_save_undoes_the_switch() {
    let (mut dev, bench, ch) = preamp();
    bench.inner.lock().unwrap().fail_save = true;
    let mut op = Peer::connect_as(&mut dev, grant(Role::Operator));
    let r: Result<(), _> = op.call(&mut dev, ch.pad.ono(), oca_switch::SET_POSITION, &(1u16,));
    assert_eq!(r, Err(OcaStatus::DeviceError));
    assert!(!dev.with(ch.pad, |s, _| s.is_on()));
    assert_eq!(
        bench.inner.lock().unwrap().log,
        ["mute 1", "pad 1 true", "pad 1 false"]
    );
}

#[test]
fn the_mute_and_the_low_cut_switch_are_saved_before_the_answer() {
    let (mut dev, bench, ch) = preamp();
    let mut op = Peer::connect_as(&mut dev, grant(Role::Operator));
    let () = op
        .call(
            &mut dev,
            ch.mute.ono(),
            oca_mute::SET_STATE,
            &(OcaMuteState::Muted,),
        )
        .unwrap();
    assert!(dev.with(ch.mute, |m, _| m.is_muted()));
    // The low cut's on/off is an operator's, like its frequency.
    let () = op
        .call(
            &mut dev,
            ch.low_cut.ono(),
            oca_worker::SET_ENABLED,
            &(true,),
        )
        .unwrap();
    assert!(dev.with(ch.low_cut, |l, _| l.get().enabled));
    assert_eq!(
        bench.inner.lock().unwrap().log,
        [
            "channel mute 1 true",
            "save 1 Mute(true)",
            "low cut 1 true 80 2",
            "save 1 LowCut(true)"
        ]
    );
    // The frequency and the order are saved lazily.
    let () = op
        .call(&mut dev, ch.low_cut.ono(), fc::SET_FREQUENCY, &(120.0f32,))
        .unwrap();
    let () = op
        .call(&mut dev, ch.low_cut.ono(), fc::SET_ORDER, &(4u16,))
        .unwrap();
    assert_eq!(
        bench.inner.lock().unwrap().lazy,
        [
            PreampItem::LowCutFrequency(120.0),
            PreampItem::LowCutOrder(4)
        ]
    );
    let r: Result<(), _> = op.call(&mut dev, ch.low_cut.ono(), fc::SET_FREQUENCY, &(10.0f32,));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    // A failed save switches back.
    bench.inner.lock().unwrap().fail_save = true;
    let r: Result<(), _> = op.call(
        &mut dev,
        ch.mute.ono(),
        oca_mute::SET_STATE,
        &(OcaMuteState::Unmuted,),
    );
    assert_eq!(r, Err(OcaStatus::DeviceError));
    assert!(dev.with(ch.mute, |m, _| m.is_muted()));
    assert_eq!(
        bench.inner.lock().unwrap().log.last().unwrap(),
        "channel mute 1 true"
    );
}

#[test]
fn a_stepped_gain_reports_the_step_taken_and_saves_lazily() {
    let (mut dev, bench, ch) = preamp();
    let mut op = Peer::connect_as(&mut dev, grant(Role::Operator));
    subscribe(&mut op, &mut dev, ch.gain.ono());
    let () = op
        .call(&mut dev, ch.gain.ono(), oca_gain::SET_GAIN, &(10.0f32,))
        .unwrap();
    let got = changes(&mut op, &mut dev);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].1, 9.0f32.to_be_bytes());
    assert_eq!(dev.with(ch.gain, |g, _| g.get()), 9.0);
    assert_eq!(bench.inner.lock().unwrap().lazy, [PreampItem::Gain(9.0)]);
    let r: Result<(), _> = op.call(&mut dev, ch.gain.ono(), oca_gain::SET_GAIN, &(61.0f32,));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
}

#[test]
fn the_channel_block_holds_the_figure_19_objects() {
    let (dev, _, ch) = preamp();
    let tree = dev.tree();
    assert_eq!(tree.role(ch.block.ono()), Some("Input 1"));
    for (h, role) in [
        (ch.gain.ono(), "Gain"),
        (ch.pad.ono(), "Pad"),
        (ch.phantom.ono(), "Phantom"),
        (ch.low_cut.ono(), "Low cut"),
        (ch.meter.ono(), "Meter"),
        (ch.mute.ono(), "Mute"),
    ] {
        assert_eq!(tree.role(h), Some(role));
        assert_eq!(tree.parent(h), Some(ch.block.ono()));
    }
    let _ = fc::GET_FREQUENCY;
}

#[test]
fn a_lazy_save_waits_at_most_two_seconds_and_writes_once() {
    let mut lazy = LazySaver::new();
    // Twenty changes of one gain within 1.9 s: nothing due yet.
    for i in 0..20 {
        lazy.note(1u16, 100 + i * 95);
    }
    assert!(lazy.due(1999).is_empty());
    assert_eq!(lazy.next_due(), Some(100 + LAZY_SAVE_MS));
    // Due 2 s after the first change not written: one write.
    assert_eq!(lazy.due(2100), [1]);
    assert!(lazy.due(2200).is_empty());
    // A restart flushes what is pending.
    lazy.note(1, 3000);
    lazy.note(2, 3001);
    assert_eq!(lazy.flush(), [1, 2]);
    assert!(lazy.is_empty());
}
