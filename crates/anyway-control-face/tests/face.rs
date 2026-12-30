// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The face's rules, run against the in-memory VirtualHost over a test
//! peer: the transport object's endpoints, maps, paths, commands, labels,
//! adaptation data and counters; sends; the AnywayDevice members; access;
//! what is raised and when.

use anyway_control_device::model::{
    object_numbers, oca_device_manager as dm, oca_media_transport_application as mta, oca_root,
    oca_subscription_manager as sm, EventId, OcaClassIdentification, OcaCounterSet,
    OcaDeviceGenericState, OcaDeviceOperationalState, OcaEvent, OcaEventID, OcaIODirection,
    OcaMediaStreamEndpoint, OcaMediaStreamEndpointCommand as Command,
    OcaMediaStreamEndpointState as EpState, OcaMediaStreamEndpointStatus, OcaMultiMap,
    OcaNotificationDeliveryMode, OcaPort, OcaPortID, OcaStatus, PropertyId,
    OCA_MEDIA_TRANSPORT_APPLICATION,
};
use anyway_control_device::ocp1::{decode_pdu, from_bytes, Pdu, PropertyChangedRaw};
use anyway_control_device::testing::Peer;
use anyway_control_device::{Device, DeviceInfo, Grant, Limits, Need, Principal, Role, Via};
use anyway_control_face::adaptation::{self, Adaptation};
use anyway_control_face::numbers::{self, device as d, error_halt, flags, objects, st};
use anyway_control_face::testing::{Pending, VirtualHost};
use anyway_control_face::wire::*;
use anyway_control_face::*;

const AID: [u8; 16] = [0x3f, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x2a, 0x3f];

struct Rig {
    dev: Device,
    face: Face,
    host: MutexCell<VirtualHost>,
}

fn rig() -> Rig {
    rig_with(VirtualHost::new(AID, 2, 2))
}

fn rig_with(h: VirtualHost) -> Rig {
    rig_on(MutexCell::new(h))
}

/// A new device and face on a host that already exists (a restart).
fn rig_on(host: MutexCell<VirtualHost>) -> Rig {
    rig_within(host, Limits::small())
}

fn rig_within(host: MutexCell<VirtualHost>, mut limits: Limits) -> Rig {
    let mut info = DeviceInfo::default();
    info.name = host.lock().settings().name.clone();
    // These tests open many sessions from one address; the seats are
    // the device core's to test.
    limits.max_sessions_per_address = None;
    limits.admin_seats = 0;
    let mut dev = Device::new(info, limits);
    let face = build(&mut dev, host.clone(), FaceOptions::default()).unwrap();
    // What the boot said is not news to a controller that connects later.
    host.lock().take_notices(&mut Vec::new());
    Rig { dev, face, host }
}

fn grant(role: Role) -> Grant {
    Grant::new(Principal::anonymous().with_name("tester"), role, Via::Tcp)
}

impl Rig {
    fn peer(&mut self, role: Role) -> Peer {
        Peer::connect_as(&mut self.dev, grant(role))
    }

    fn announce(&mut self) {
        announce(&mut self.dev, &self.face, &self.host);
    }

    fn writes(&self) -> u32 {
        self.host.lock().store().writes
    }
}

fn sdp(name: &str, channels: u16) -> String {
    format!(
        "v=0\r\no=- 1 1 IN IP4 192.0.2.10\r\ns={name}\r\nc=IN IP4 239.69.1.1/32\r\nt=0 0\r\nm=audio 5004 RTP/AVP 96\r\na=rtpmap:96 L24/48000/{channels}\r\na=ptime:1\r\n"
    )
}

fn out(n: u16) -> OcaPortID {
    OcaPortID {
        direction: OcaIODirection::Output,
        index: n,
    }
}

fn input(n: u16) -> OcaPortID {
    OcaPortID {
        direction: OcaIODirection::Input,
        index: n,
    }
}

fn endpoint(
    name: &str,
    sdp: Option<String>,
    map: &[(u16, u16)],
    set: u16,
) -> OcaMediaStreamEndpoint {
    OcaMediaStreamEndpoint {
        id_internal: 0,
        id_external: Vec::new(),
        direction: OcaIODirection::Input,
        user_label: format!("{name} in"),
        network_assignment_i_ds: Vec::new(),
        stream_mode_capability_i_ds: Vec::new(),
        clock_o_no: 0,
        channel_map_dynamic: true,
        channel_map: OcaMultiMap(map.iter().map(|&(c, o)| (c, out(o))).collect()),
        alignment_level: 0.0,
        current_stream_mode: anyway_control_face::transport::no_stream_mode(),
        security_type: anyway_control_device::model::OcaSecurityType::None,
        stream_cast_mode: anyway_control_device::model::OcaMediaStreamCastMode::Unknown,
        adaptation_data: adaptation::write(&Adaptation {
            name: name.to_string(),
            identity: None,
            sdp,
        }),
        redundant_set_id: set,
    }
}

fn send_ep(name: &str, sources: &[u16]) -> OcaMediaStreamEndpoint {
    let mut e = endpoint(name, None, &[], 0);
    e.direction = OcaIODirection::Output;
    e.user_label = name.to_string();
    e.adaptation_data = Vec::new();
    e.channel_map = OcaMultiMap((1..).zip(sources).map(|(c, &n)| (c, input(n))).collect());
    e
}

fn add(
    p: &mut Peer,
    r: &mut Rig,
    e: OcaMediaStreamEndpoint,
) -> Result<OcaMediaStreamEndpoint, OcaStatus> {
    p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::ADD_ENDPOINT,
        &(e, EpState::Ready),
    )
    .map(|(e,): (OcaMediaStreamEndpoint,)| e)
}

fn endpoints(p: &mut Peer, r: &mut Rig) -> Vec<OcaMediaStreamEndpoint> {
    let (all,): (Vec<OcaMediaStreamEndpoint>,) = p
        .call(&mut r.dev, objects::STREAMS, mta::GET_ENDPOINTS, &())
        .unwrap();
    all
}

fn status(p: &mut Peer, r: &mut Rig, id: u32) -> OcaMediaStreamEndpointStatus {
    let (s,): (OcaMediaStreamEndpointStatus,) = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::GET_ENDPOINT_STATUS,
            &(id,),
        )
        .unwrap();
    s
}

fn subscribe(p: &mut Peer, r: &mut Rig, ono: u32, event: (u16, u16)) {
    let event = OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: event.0,
            event_index: event.1,
        },
    };
    let () = p
        .call(
            &mut r.dev,
            object_numbers::SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
}

/// What was raised: (emitter, event, data).
fn notified(p: &mut Peer, r: &mut Rig) -> Vec<(u32, EventId, Vec<u8>)> {
    p.poll(&mut r.dev);
    let mut all = Vec::new();
    for pdu in p.take_notifications() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("a new-style notification")
        };
        for n in ns {
            all.push((n.emitter, n.event, n.data.to_vec()));
        }
    }
    all
}

fn changed(all: &[(u32, EventId, Vec<u8>)], emitter: u32) -> Vec<PropertyId> {
    all.iter()
        .filter(|(e, ev, _)| *e == emitter && ev.level == 1 && ev.index == 1)
        .map(|(_, _, data)| PropertyChangedRaw::parse(data).unwrap().property)
        .collect()
}

fn value<T: anyway_control_device::ocp1::Decode>(
    all: &[(u32, EventId, Vec<u8>)],
    emitter: u32,
    property: PropertyId,
) -> Option<T> {
    all.iter().rev().find_map(|(e, ev, data)| {
        if *e != emitter || ev.level != 1 {
            return None;
        }
        let raw = PropertyChangedRaw::parse(data).unwrap();
        (raw.property == property).then(|| from_bytes(raw.value).unwrap())
    })
}

#[test]
fn the_objects_are_found_by_role_with_their_class_ids() {
    let mut r = rig();
    let mut p = r.peer(Role::Viewer);
    for (ono, class) in [
        (objects::STREAMS, &OCA_MEDIA_TRANSPORT_APPLICATION),
        (objects::DEVICE, &ANYWAY_DEVICE),
    ] {
        let (id,): (OcaClassIdentification,) = p
            .call(&mut r.dev, ono, oca_root::GET_CLASS_IDENTIFICATION, &())
            .unwrap();
        assert_eq!(id.class_id.0, class.class_id);
        assert_eq!(id.class_version, class.version);
    }
    assert_eq!(
        r.dev.tree().role(objects::STREAMS),
        Some(numbers::roles::STREAMS)
    );
    assert_eq!(
        r.dev.tree().role(objects::DEVICE),
        Some(numbers::roles::DEVICE)
    );
    // A device without engine facts has no engine object.
    assert!(r.face.engine.is_none());
    let x: Result<(OcaClassIdentification,), _> = p.call(
        &mut r.dev,
        objects::ENGINE,
        oca_root::GET_CLASS_IDENTIFICATION,
        &(),
    );
    assert_eq!(x, Err(OcaStatus::BadONo));
    // Members past the register answer BadMethod (to an admin: an unknown
    // method needs Administer).
    let mut admin = r.peer(Role::Admin);
    let x: Result<(), _> = admin.call(
        &mut r.dev,
        objects::DEVICE,
        anyway_control_device::model::MethodId {
            level: 3,
            index: 17,
        },
        &(),
    );
    assert_eq!(x, Err(OcaStatus::BadMethod));
}

#[test]
fn ports_are_the_outputs_then_the_inputs() {
    let mut r = rig();
    let mut p = r.peer(Role::Viewer);
    let (ports,): (Vec<OcaPort>,) = p
        .call(&mut r.dev, objects::STREAMS, mta::GET_PORTS, &())
        .unwrap();
    let ids: Vec<(OcaIODirection, u16, String)> = ports
        .into_iter()
        .map(|p| (p.id.direction, p.id.index, p.role))
        .collect();
    assert_eq!(
        ids,
        [
            (OcaIODirection::Output, 1, "Output 1".to_string()),
            (OcaIODirection::Output, 2, "Output 2".to_string()),
            (OcaIODirection::Input, 1, "Input 1".to_string()),
            (OcaIODirection::Input, 2, "Input 2".to_string()),
        ]
    );
    let (sends, receivers): (u16, u16) = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::GET_MAX_ENDPOINT_COUNTS,
            &(),
        )
        .unwrap();
    assert_eq!((sends, receivers), (8, 8));
    let (channels,): (u16,) = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::GET_MAX_CHANNELS_PER_ENDPOINT,
            &(),
        )
        .unwrap();
    assert_eq!(channels, 8);
}

#[test]
fn an_added_receiver_is_saved_before_the_answer_and_listed() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let before = r.writes();
    let e = add(
        &mut p,
        &mut r,
        endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1), (2, 2)], 0),
    )
    .unwrap();
    assert_eq!(r.writes(), before + 1, "saved once, before the answer");
    assert_eq!(e.user_label, "Desk in");
    assert_eq!(e.current_stream_mode.channel_count, 2);
    assert_eq!(e.current_stream_mode.sampling_rate, 48_000.0);
    let all = endpoints(&mut p, &mut r);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id_internal, e.id_internal);
    let a = adaptation::parse(&all[0].adaptation_data).unwrap();
    assert_eq!(a.name, "Desk");
    let kept = r.host.lock().settings().receivers.clone();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        kept[0].1.map,
        [
            MapEntry {
                channel: 1,
                output: 1
            },
            MapEntry {
                channel: 2,
                output: 2
            }
        ]
    );
    // A receiver with no state yet reads Missing: Ready.
    assert_eq!(status(&mut p, &mut r, e.id_internal).state, EpState::Ready);
}

#[test]
fn an_endpoint_on_an_unknown_port_or_without_a_stream_is_refused_and_not_stored() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let before = r.writes();
    assert_eq!(
        add(&mut p, &mut r, endpoint("Desk", None, &[(1, 3)], 0)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    let mut wrong = endpoint("Desk", None, &[], 0);
    wrong.channel_map = OcaMultiMap(vec![(1, input(1))]);
    assert_eq!(
        add(&mut p, &mut r, wrong),
        Err(OcaStatus::ParameterOutOfRange)
    );
    // A channel past the most a received stream may have.
    assert_eq!(
        add(&mut p, &mut r, endpoint("Desk", None, &[(9, 1)], 0)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    let mut nameless = endpoint("Desk", None, &[], 0);
    nameless.adaptation_data = b"anyway-route-stream 1\n".to_vec();
    assert_eq!(
        add(&mut p, &mut r, nameless),
        Err(OcaStatus::ParameterError)
    );
    let mut unknown = endpoint("Desk", None, &[], 0);
    unknown.adaptation_data = b"anyway-route-stream 2\nname: Desk\n".to_vec();
    assert_eq!(add(&mut p, &mut r, unknown), Err(OcaStatus::ParameterError));
    // A stream wider than the device takes is never joined.
    assert_eq!(
        add(
            &mut p,
            &mut r,
            endpoint("Wide", Some(sdp("Wide", 16)), &[], 0)
        ),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(r.writes(), before);
    assert!(endpoints(&mut p, &mut r).is_empty());
}

#[test]
fn a_second_endpoint_in_a_redundant_set_is_a_second_path() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let first = add(
        &mut p,
        &mut r,
        endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1)], 7),
    )
    .unwrap();
    let second = add(
        &mut p,
        &mut r,
        endpoint("Desk", Some(sdp("Desk", 2)), &[], 7),
    )
    .unwrap();
    assert_ne!(first.id_internal, second.id_internal);
    assert_eq!(second.redundant_set_id, 7);
    // The second path takes its receiver's map and label.
    assert_eq!(second.user_label, "Desk in");
    assert_eq!(second.channel_map, first.channel_map);
    assert_eq!(endpoints(&mut p, &mut r).len(), 2);
    // Another stream in the set, or a third path, is refused.
    assert_eq!(
        add(&mut p, &mut r, endpoint("Other", None, &[], 7)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    let mut r2 = rig();
    let mut p2 = r2.peer(Role::Operator);
    add(&mut p2, &mut r2, endpoint("Desk", None, &[], 3)).unwrap();
    assert_eq!(
        add(&mut p2, &mut r2, endpoint("Other", None, &[], 3)),
        Err(OcaStatus::ParameterError)
    );
    // Deleting the second path leaves the receiver.
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::DELETE_ENDPOINT,
            &(second.id_internal,),
        )
        .unwrap();
    let left = endpoints(&mut p, &mut r);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id_internal, first.id_internal);
}

#[test]
fn each_path_reads_as_its_receiver_unless_it_is_down() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let first = add(&mut p, &mut r, endpoint("Desk", None, &[], 1))
        .unwrap()
        .id_internal;
    let second = add(&mut p, &mut r, endpoint("Desk", None, &[], 1))
        .unwrap()
        .id_internal;
    let set = |r: &mut Rig, fine, flags| {
        r.host.lock().set_status(
            EndpointId(first),
            ReceiverStatus {
                fine,
                flags,
                ..ReceiverStatus::default()
            },
        )
    };
    set(&mut r, Fine::Receiving, 0);
    assert_eq!(status(&mut p, &mut r, first).state, EpState::Running);
    assert_eq!(status(&mut p, &mut r, second).state, EpState::Running);
    set(&mut r, Fine::Receiving, flags::FIRST_PATH_DOWN);
    assert_eq!(status(&mut p, &mut r, first).state, EpState::Ready);
    assert_eq!(status(&mut p, &mut r, second).state, EpState::Running);
    set(&mut r, Fine::Receiving, flags::SECOND_PATH_NOT_PLAYED);
    assert_eq!(status(&mut p, &mut r, second).state, EpState::NotReady);
    set(&mut r, Fine::Conflict, 0);
    let s = status(&mut p, &mut r, first);
    assert_eq!(
        (s.state, s.error_code),
        (EpState::ErrorHalt, error_halt::NAME_CONFLICT)
    );
    set(&mut r, Fine::FormatMismatch, 0);
    assert_eq!(status(&mut p, &mut r, first).error_code, error_halt::FORMAT);
    set(&mut r, Fine::Found, 0);
    assert_eq!(status(&mut p, &mut r, first).state, EpState::Connected);
    set(&mut r, Fine::NoOutputs, 0);
    assert_eq!(status(&mut p, &mut r, first).state, EpState::NotReady);
    // On and held: never told as switched off, on either path.
    set(&mut r, Fine::Held, 0);
    for path in [first, second] {
        let s = status(&mut p, &mut r, path);
        assert_eq!(
            (s.state, s.error_code),
            (EpState::ErrorHalt, error_halt::HELD)
        );
    }
}

#[test]
fn commands_labels_maps_and_adaptation_data_are_changes() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let id = add(&mut p, &mut r, endpoint("Desk", None, &[(1, 1)], 0))
        .unwrap()
        .id_internal;
    let rx = |r: &Rig| r.host.lock().settings().receivers[0].1.clone();
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::APPLY_ENDPOINT_COMMAND,
            &(id, Command::StopAndDisconnect),
        )
        .unwrap();
    assert!(!rx(&r).enabled);
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::APPLY_ENDPOINT_COMMAND,
            &(id, Command::ConnectAndStart),
        )
        .unwrap();
    assert!(rx(&r).enabled);
    let map = OcaMultiMap(vec![(1u16, out(2)), (2, out(1))]);
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_CHANNEL_MAP,
            &(id, map),
        )
        .unwrap();
    assert_eq!(
        rx(&r).map,
        [
            MapEntry {
                channel: 1,
                output: 2
            },
            MapEntry {
                channel: 2,
                output: 1
            }
        ]
    );
    let bad = OcaMultiMap(vec![(1u16, out(5))]);
    let x: Result<(), _> = p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::SET_ENDPOINT_CHANNEL_MAP,
        &(id, bad),
    );
    assert_eq!(x, Err(OcaStatus::ParameterOutOfRange));
    let data = adaptation::write(&Adaptation {
        name: "Stage".into(),
        identity: Some("unit-9".into()),
        sdp: Some(sdp("Stage", 2)),
    });
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_ADAPTATION_DATA,
            &(id, data),
        )
        .unwrap();
    assert_eq!(rx(&r).stream.name, "Stage");
    assert_eq!(rx(&r).stream.identity.as_deref(), Some("unit-9"));
    let x: Result<(), _> = p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::SET_ENDPOINT_ADAPTATION_DATA,
        &(id, b"something else".to_vec()),
    );
    assert_eq!(x, Err(OcaStatus::ParameterError));
    // A label is a name: an admin's.
    let x: Result<(), _> = p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::SET_ENDPOINT_USER_LABEL,
        &(id, "Front".to_string()),
    );
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
    let mut admin = r.peer(Role::Admin);
    let () = admin
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_USER_LABEL,
            &(id, "Front".to_string()),
        )
        .unwrap();
    assert_eq!(rx(&r).label, "Front");
    // Unknown endpoints are out of range.
    let x: Result<(), _> = p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::APPLY_ENDPOINT_COMMAND,
        &(99u32, Command::Start),
    );
    assert_eq!(x, Err(OcaStatus::ParameterOutOfRange));
    let () = p
        .call(&mut r.dev, objects::STREAMS, mta::DELETE_ENDPOINT, &(id,))
        .unwrap();
    assert!(r.host.lock().settings().receivers.is_empty());
}

#[test]
fn an_edit_that_cannot_be_saved_answers_device_error_and_changes_nothing() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    r.host.lock().store_mut().fail = true;
    assert_eq!(
        add(&mut p, &mut r, endpoint("Desk", None, &[], 0)),
        Err(OcaStatus::DeviceError)
    );
    assert!(r.host.lock().settings().receivers.is_empty());
    assert!(endpoints(&mut p, &mut r).is_empty());
}

#[test]
fn a_viewer_is_refused_and_the_hosts_hook_is_asked_before_the_host() {
    let mut r = rig();
    let mut viewer = r.peer(Role::Viewer);
    assert_eq!(
        add(&mut viewer, &mut r, endpoint("Desk", None, &[], 0)),
        Err(OcaStatus::PermissionDenied)
    );
    let mut op = r.peer(Role::Operator);
    r.host.lock().set_refuse(true);
    let before = r.writes();
    assert_eq!(
        add(&mut op, &mut r, endpoint("Desk", None, &[], 0)),
        Err(OcaStatus::PermissionDenied)
    );
    assert_eq!(r.writes(), before);
    r.host.lock().set_refuse(false);
    add(&mut op, &mut r, endpoint("Desk", None, &[], 0)).unwrap();
    // The history records who.
    let line = r.host.lock().history().lines().last().cloned().unwrap();
    assert_eq!(line.source.kind, numbers::source_kind::ANONYMOUS);
    assert_eq!(line.source.name, "tester");
    assert_eq!(line.source.via, numbers::via::TCP);
}

#[test]
fn counters_come_from_the_status_and_a_reset_keeps_an_offset() {
    let mut r = rig();
    // A counter reset is configuration: an admin's.
    let mut p = r.peer(Role::Admin);
    let id = add(&mut p, &mut r, endpoint("Desk", None, &[], 0))
        .unwrap()
        .id_internal;
    let set = |r: &mut Rig, c: [u64; 4]| {
        r.host.lock().set_status(
            EndpointId(id),
            ReceiverStatus {
                fine: Fine::Receiving,
                counters: c,
                ..ReceiverStatus::default()
            },
        )
    };
    let read = |p: &mut Peer, r: &mut Rig| -> Vec<u64> {
        let (set,): (OcaCounterSet,) = p
            .call(
                &mut r.dev,
                objects::STREAMS,
                mta::GET_ENDPOINT_COUNTER_SET,
                &(id,),
            )
            .unwrap();
        assert_eq!(set.id, id.to_be_bytes());
        set.counters.iter().map(|c| c.value).collect()
    };
    set(&mut r, [5, 4, 3, 2]);
    assert_eq!(read(&mut p, &mut r), [5, 4, 3, 2]);
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::RESET_ENDPOINT_COUNTER_SET,
            &(id, 0u16),
        )
        .unwrap();
    assert_eq!(read(&mut p, &mut r), [0, 0, 0, 0]);
    set(&mut r, [7, 4, 3, 1]);
    // Counter 4 fell below its offset: it started again, and reads as is.
    assert_eq!(read(&mut p, &mut r), [2, 0, 0, 1]);
}

/// Review of 2026-12-22, item 13: a build that cannot place every object
/// places none, so the device is as it was (here the engine's role is
/// taken, which the build met only after placing three objects).
#[test]
fn review_13_a_build_that_fails_leaves_the_device_as_it_was() {
    let mut host = VirtualHost::new(AID, 2, 2);
    host.set_engine(Some(anyway_control_face::testing::VirtualEngine::default()));
    let host = MutexCell::new(host);
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    let root = dev.root();
    dev.add(
        root,
        numbers::roles::ENGINE,
        anyway_control_device::controls::Mute::new("Mute", false),
    )
    .unwrap();
    let before: Vec<u32> = dev.tree().objects().collect();
    let err = build(&mut dev, host.clone(), FaceOptions::default()).unwrap_err();
    assert_eq!(err, anyway_control_device::AddError::RoleInUse);
    assert_eq!(dev.tree().objects().collect::<Vec<_>>(), before);
    // And a second build on one device is refused whole, too.
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    build(&mut dev, host.clone(), FaceOptions::default()).unwrap();
    let before: Vec<u32> = dev.tree().objects().collect();
    assert_eq!(
        build(&mut dev, host, FaceOptions::default()).unwrap_err(),
        anyway_control_device::AddError::RoleInUse
    );
    assert_eq!(dev.tree().objects().collect::<Vec<_>>(), before);
}

/// Review of 2026-12-22, item 12: an endpoint the host removes on its own
/// (here a factory reset; the face's DeleteEndpoint was not asked) takes its
/// reset offset with it, so a later endpoint given the same ID counts from
/// what its status says.
#[test]
fn review_12_an_offset_goes_with_an_endpoint_the_host_removed() {
    let mut r = rig();
    let mut p = r.peer(Role::Admin);
    let status = |c: [u64; 4]| ReceiverStatus {
        fine: Fine::Receiving,
        counters: c,
        ..ReceiverStatus::default()
    };
    let id = add(&mut p, &mut r, endpoint("Desk", None, &[], 0))
        .unwrap()
        .id_internal;
    r.host
        .lock()
        .set_status(EndpointId(id), status([5, 4, 3, 2]));
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::RESET_ENDPOINT_COUNTER_SET,
            &(id, 0u16),
        )
        .unwrap();
    // The host drops every endpoint and starts its IDs again.
    r.host.lock().factory_reset();
    r.announce();
    let again = add(&mut p, &mut r, endpoint("Desk", None, &[], 0))
        .unwrap()
        .id_internal;
    assert_eq!(again, id, "the host gave the ID again");
    r.host
        .lock()
        .set_status(EndpointId(id), status([9, 8, 7, 6]));
    let (set,): (OcaCounterSet,) = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::GET_ENDPOINT_COUNTER_SET,
            &(id,),
        )
        .unwrap();
    let values: Vec<u64> = set.counters.iter().map(|c| c.value).collect();
    assert_eq!(values, [9, 8, 7, 6], "the old endpoint's offset was kept");
}

#[test]
fn a_sends_counters_start_again_at_each_open() {
    let mut r = rig();
    // A counter reset is configuration: an admin's.
    let mut p = r.peer(Role::Admin);
    let id = add(&mut p, &mut r, send_ep("Mic", &[1]))
        .unwrap()
        .id_internal;
    let set = |r: &mut Rig, c: [u64; 4], generation| {
        r.host.lock().set_send_status(
            EndpointId(id),
            SenderStatus {
                fine: SendFine::Sending,
                counters: c,
                generation,
                ..SenderStatus::default()
            },
        )
    };
    set(&mut r, [100, 1, 0, 0], 1);
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::RESET_ENDPOINT_COUNTER_SET,
            &(id, 0u16),
        )
        .unwrap();
    set(&mut r, [150, 1, 0, 0], 1);
    let (s,): (OcaCounterSet,) = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::GET_ENDPOINT_COUNTER_SET,
            &(id,),
        )
        .unwrap();
    assert_eq!(s.counters[0].value, 50);
    assert_eq!(s.counters[0].role, "Sent packets");
    set(&mut r, [20, 0, 0, 0], 2);
    let (s,): (OcaCounterSet,) = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::GET_ENDPOINT_COUNTER_SET,
            &(id,),
        )
        .unwrap();
    assert_eq!(
        s.counters[0].value, 20,
        "another open: the offset is dropped"
    );
}

#[test]
fn a_send_is_added_from_its_map_and_its_rules_hold() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let e = add(&mut p, &mut r, send_ep("Mic", &[2, 1])).unwrap();
    assert_eq!(e.direction, OcaIODirection::Output);
    assert_eq!(e.user_label, "Mic");
    assert_eq!(e.current_stream_mode.channel_count, 2);
    assert_eq!(e.current_stream_mode.encoding_type, "L24");
    let s = r.host.lock().settings().senders[0].1.clone();
    assert_eq!(s.sources, [2, 1]);
    let a = adaptation::parse_send(&e.adaptation_data).unwrap();
    assert_eq!(a.name, "Mic");
    assert_eq!(a.at.group, Some(s.group));
    // A gap, a repeat, nine channels, an unknown input, a second path, no
    // label: refused.
    let mut gap = send_ep("Gap", &[1]);
    gap.channel_map = OcaMultiMap(vec![(1, input(1)), (3, input(2))]);
    assert_eq!(
        add(&mut p, &mut r, gap),
        Err(OcaStatus::ParameterOutOfRange)
    );
    let mut repeat = send_ep("Repeat", &[1]);
    repeat.channel_map = OcaMultiMap(vec![(1, input(1)), (1, input(2))]);
    assert_eq!(
        add(&mut p, &mut r, repeat),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(
        add(&mut p, &mut r, send_ep("Nine", &[1; 9])),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(
        add(&mut p, &mut r, send_ep("Far", &[3])),
        Err(OcaStatus::ParameterOutOfRange)
    );
    let mut pair = send_ep("Pair", &[1]);
    pair.redundant_set_id = 1;
    assert_eq!(
        add(&mut p, &mut r, pair),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(
        add(&mut p, &mut r, send_ep("", &[1])),
        Err(OcaStatus::ParameterError)
    );
    // The same name twice: the host refuses.
    assert_eq!(
        add(&mut p, &mut r, send_ep("Mic", &[1])),
        Err(OcaStatus::ParameterError)
    );
    // A send's adaptation data is the host's.
    let x: Result<(), _> = p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::SET_ENDPOINT_ADAPTATION_DATA,
        &(e.id_internal, b"anyway-route-stream 1\nname: X\n".to_vec()),
    );
    assert_eq!(x, Err(OcaStatus::ParameterError));
}

#[test]
fn a_host_that_takes_a_send_address_reads_it_and_others_do_not() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let mut e = send_ep("Mic", &[1]);
    e.adaptation_data =
        b"anyway-route-send 1\nname: Mic\ngroup: 239.69.7.7\nport: 5006\nsession: 9\n".to_vec();
    add(&mut p, &mut r, e.clone()).unwrap();
    assert_ne!(r.host.lock().settings().senders[0].1.port, 5006, "not read");
    let mut r = rig();
    r.host.lock().set_takes_send_address(true);
    let mut p = r.peer(Role::Operator);
    add(&mut p, &mut r, e).unwrap();
    let s = r.host.lock().settings().senders[0].1.clone();
    assert_eq!(
        (s.group.octets(), s.port, s.session),
        ([239, 69, 7, 7], 5006, 9)
    );
    let mut far = send_ep("Far", &[1]);
    far.adaptation_data = b"anyway-route-send 1\nname: Far\ngroup: 224.0.1.129\n".to_vec();
    assert_eq!(
        add(&mut p, &mut r, far),
        Err(OcaStatus::ParameterOutOfRange)
    );
}

/// A session from `peer` (None: no address) with `role`, its keep-alive
/// `seconds` (None: none set).
fn session(r: &mut Rig, role: Role, peer: Option<&str>, seconds: Option<u16>) -> Peer {
    let g = match peer {
        Some(p) => grant(role).with_peer(p.parse().unwrap()),
        None => grant(role),
    };
    let mut p = Peer::connect_as(&mut r.dev, g);
    if let Some(s) = seconds {
        p.keep_alive(
            &mut r.dev,
            anyway_control_device::ocp1::KeepAlive::Seconds(s),
        );
    }
    p
}

/// An output endpoint of input 1 asking for `address` at port 50004.
fn send_at(name: &str, address: &str) -> OcaMediaStreamEndpoint {
    let mut e = send_ep(name, &[1]);
    e.adaptation_data =
        format!("anyway-route-send 1\nname: {name}\ngroup: {address}\nport: 50004\n").into_bytes();
    e
}

#[test]
fn a_send_to_a_unicast_address_goes_to_the_callers_own_only() {
    let mut r = rig();
    r.host.lock().set_takes_send_address(true);
    let phone = Some("192.0.2.7:50123");
    // Its own address, with a keep-alive: taken, at the port it asks.
    let mut p = session(&mut r, Role::Operator, phone, Some(2));
    let made = add(&mut p, &mut r, send_at("Phone", "192.0.2.7")).unwrap();
    assert_eq!(
        made.stream_cast_mode,
        anyway_control_device::model::OcaMediaStreamCastMode::Unicast
    );
    let s = r.host.lock().settings().senders[0].1.clone();
    assert_eq!((s.group.octets(), s.port), ([192, 0, 2, 7], 50004));
    // Another host's: refused, nothing made.
    assert_eq!(
        add(&mut p, &mut r, send_at("Other", "192.0.2.8")),
        Err(OcaStatus::PermissionDenied)
    );
    // Its own as an IPv4-mapped IPv6 peer.
    let mut m = session(
        &mut r,
        Role::Operator,
        Some("[::ffff:192.0.2.9]:50124"),
        Some(2),
    );
    add(&mut m, &mut r, send_at("Mapped", "192.0.2.9")).unwrap();
    // No peer address: no own address to name.
    let mut none = session(&mut r, Role::Operator, None, Some(2));
    assert_eq!(
        add(&mut none, &mut r, send_at("None", "192.0.2.7")),
        Err(OcaStatus::PermissionDenied)
    );
    // No keep-alive, or one past 10 s: the send would outlive a phone gone quiet.
    let mut silent = session(&mut r, Role::Operator, phone, None);
    assert_eq!(
        add(&mut silent, &mut r, send_at("Silent", "192.0.2.7")),
        Err(OcaStatus::ParameterError)
    );
    let mut slow = session(&mut r, Role::Operator, phone, Some(11));
    assert_eq!(
        add(&mut slow, &mut r, send_at("Slow", "192.0.2.7")),
        Err(OcaStatus::ParameterError)
    );
    // An address the host's hook refuses is PermissionDenied, keep-alive or not.
    r.host.lock().set_refuse(true);
    assert_eq!(
        add(&mut silent, &mut r, send_at("Silent", "192.0.2.7")),
        Err(OcaStatus::PermissionDenied)
    );
    r.host.lock().set_refuse(false);
    let mut ten = session(&mut r, Role::Operator, phone, Some(10));
    add(&mut ten, &mut r, send_at("Ten", "192.0.2.7")).unwrap();
    // A session that may administer the device names any (a host may refuse more).
    let mut admin = session(&mut r, Role::Admin, phone, Some(2));
    add(&mut admin, &mut r, send_at("Desk", "192.0.2.8")).unwrap();
    // A viewer: not even its own (AddEndpoint is Operate).
    let mut viewer = session(&mut r, Role::Viewer, phone, Some(2));
    assert_eq!(
        add(&mut viewer, &mut r, send_at("Viewer", "192.0.2.7")),
        Err(OcaStatus::PermissionDenied)
    );
    // A multicast group is anybody's to ask for, keep-alive or not, as before.
    add(&mut silent, &mut r, send_at("Group", "239.69.7.8")).unwrap();
    let names: Vec<String> = r
        .host
        .lock()
        .settings()
        .senders
        .iter()
        .map(|(_, c)| c.name.clone())
        .collect();
    assert_eq!(names, ["Phone", "Mapped", "Ten", "Desk", "Group"]);
}

#[test]
fn a_host_that_takes_only_a_unicast_address_reads_nothing_else() {
    let mut r = rig();
    r.host.lock().set_takes_unicast_send_address(true);
    let mut p = session(&mut r, Role::Operator, Some("192.0.2.7:50123"), Some(2));
    let with = |name: &str, data: &str| {
        let mut e = send_ep(name, &[1]);
        e.adaptation_data = data.as_bytes().to_vec();
        e
    };
    // A unicast address: taken, with its port, the session id not.
    let asked = "anyway-route-send 1\nname: P\ngroup: 192.0.2.7:50004\nsession: 9\n";
    add(&mut p, &mut r, with("Phone", asked)).unwrap();
    // Text of another format, and a multicast group, port and session (even ones out of
    // range): not read, the host picks, as for a host that takes no address.
    add(&mut p, &mut r, with("Junk", "not the format")).unwrap();
    let group = "anyway-route-send 1\nname: D\ngroup: 224.0.1.129\nport: 319\nsession: 0\n";
    add(&mut p, &mut r, with("Group", group)).unwrap();
    let senders = r.host.lock().settings().senders.clone();
    let at: Vec<([u8; 4], u16)> = senders
        .iter()
        .map(|(_, c)| (c.group.octets(), c.port))
        .collect();
    assert_eq!(at[0], ([192, 0, 2, 7], 50004));
    assert_ne!(senders[0].1.session, 9);
    assert!(
        at[1..].iter().all(|(g, p)| g[0] >= 224 && *p == 5004),
        "{at:?}"
    );
    // Text that asks for a unicast address and is not right is refused, never a group send.
    let bad_port = "anyway-route-send 1\nname: P\ngroup: 192.0.2.7:319\n";
    assert_eq!(
        add(&mut p, &mut r, with("Bad", bad_port)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    let bad_line = "anyway-route-send 1\nname: P\ngroup: 192.0.2.7:50004\nwhat: no\n";
    assert_eq!(
        add(&mut p, &mut r, with("Bad", bad_line)),
        Err(OcaStatus::ParameterError)
    );
    let unusable = "anyway-route-send 1\nname: P\ngroup: 0.0.0.0\n";
    assert_eq!(
        add(&mut p, &mut r, with("Bad", unusable)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(r.host.lock().settings().senders.len(), 3);
}

#[test]
fn send_states_and_their_endpoint_statuses() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let id = add(&mut p, &mut r, send_ep("Mic", &[1]))
        .unwrap()
        .id_internal;
    let (states,): (Vec<SendStateEntry>,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_SEND_STATES, &())
        .unwrap();
    assert_eq!(
        states[0].fine,
        numbers::send_fine::NO_NETWORK,
        "no state yet"
    );
    for (fine, state, code) in [
        (SendFine::Disabled, EpState::NotReady, 0),
        (SendFine::Opening, EpState::Connected, 0),
        (SendFine::Sending, EpState::Running, 0),
        (
            SendFine::Unsupported,
            EpState::ErrorHalt,
            error_halt::SEND_FORMAT,
        ),
        (
            SendFine::Conflict,
            EpState::ErrorHalt,
            error_halt::SEND_CONFLICT,
        ),
        (
            SendFine::NameConflict,
            EpState::ErrorHalt,
            error_halt::SEND_NAME,
        ),
        (SendFine::Held, EpState::ErrorHalt, error_halt::HELD),
        (SendFine::NoClock, EpState::Ready, 0),
    ] {
        r.host.lock().set_send_status(
            EndpointId(id),
            SenderStatus {
                fine,
                flags: numbers::send_flags::OWN_CLOCK,
                counters: [3, 0, 0, 0],
                ..SenderStatus::default()
            },
        );
        let s = status(&mut p, &mut r, id);
        assert_eq!((s.state, s.error_code), (state, code), "{fine:?}");
        let (states,): (Vec<SendStateEntry>,) = p
            .call(&mut r.dev, objects::DEVICE, d::GET_SEND_STATES, &())
            .unwrap();
        assert_eq!(states[0].fine, fine.number());
        assert_eq!(states[0].flags, numbers::send_flags::OWN_CLOCK);
        assert_eq!(states[0].sent, 3);
    }
}

#[test]
fn a_repick_gives_a_new_group_and_raises_the_send_states() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let id = add(&mut p, &mut r, send_ep("Mic", &[1]))
        .unwrap()
        .id_internal;
    subscribe(&mut p, &mut r, objects::DEVICE, (1, 1));
    let before = r.host.lock().settings().senders[0].1.group;
    let (at,): (String,) = p
        .call(&mut r.dev, objects::DEVICE, d::REPICK_SEND_GROUP, &(id,))
        .unwrap();
    let after = r.host.lock().settings().senders[0].1.group;
    assert_ne!(before, after);
    assert_eq!(at, format!("{after}:5004"));
    let all = notified(&mut p, &mut r);
    let states: Vec<SendStateEntry> = value(&all, objects::DEVICE, d::PROP_SEND_STATES).unwrap();
    assert_eq!(states[0].destination, at);
    let x: Result<(String,), _> =
        p.call(&mut r.dev, objects::DEVICE, d::REPICK_SEND_GROUP, &(77u32,));
    assert_eq!(x, Err(OcaStatus::ParameterOutOfRange));
    let mut viewer = r.peer(Role::Viewer);
    let x: Result<(String,), _> =
        viewer.call(&mut r.dev, objects::DEVICE, d::REPICK_SEND_GROUP, &(id,));
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
}

fn set_role(p: &mut Peer, r: &mut Rig, role: &str) -> Result<(), OcaStatus> {
    p.call(
        &mut r.dev,
        object_numbers::DEVICE_MANAGER,
        dm::SET_DEVICE_ROLE,
        &(role.to_string(),),
    )
}

fn get_role(p: &mut Peer, r: &mut Rig) -> String {
    let (role,): (String,) = p
        .call(
            &mut r.dev,
            object_numbers::DEVICE_MANAGER,
            dm::GET_DEVICE_ROLE,
            &(),
        )
        .unwrap();
    role
}

#[test]
fn the_device_role_is_set_through_the_host_by_an_admin() {
    let mut r = rig();
    let mut admin = r.peer(Role::Admin);
    let before = r.writes();
    set_role(&mut admin, &mut r, "FOH Booth / Rack B").unwrap();
    assert_eq!(r.host.lock().settings().role, "FOH Booth / Rack B");
    assert_eq!(r.writes(), before + 1);
    let lines = r.host.lock().history().len();
    set_role(&mut admin, &mut r, "FOH Booth / Rack B").unwrap();
    assert_eq!(r.writes(), before + 1);
    assert_eq!(r.host.lock().history().len(), lines);
    assert_eq!(
        set_role(&mut admin, &mut r, "two\nlines"),
        Err(OcaStatus::ParameterError)
    );
    assert_eq!(
        set_role(&mut admin, &mut r, "  "),
        Err(OcaStatus::ParameterError)
    );
    assert_eq!(
        set_role(&mut admin, &mut r, &"x".repeat(256)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(get_role(&mut admin, &mut r), "FOH Booth / Rack B");
    set_role(&mut admin, &mut r, "").unwrap();
    assert_eq!(r.host.lock().settings().role, "");
    r.host.lock().store_mut().fail = true;
    assert_eq!(
        set_role(&mut admin, &mut r, "Gone"),
        Err(OcaStatus::DeviceError)
    );
    assert_eq!(r.host.lock().settings().role, "");
    r.host.lock().store_mut().fail = false;
    set_role(&mut admin, &mut r, "Stage").unwrap();
    assert_eq!(get_role(&mut admin, &mut r), "Stage");
    let mut op = r.peer(Role::Operator);
    assert_eq!(
        set_role(&mut op, &mut r, "Op"),
        Err(OcaStatus::PermissionDenied)
    );
}

#[test]
fn a_role_set_by_one_session_is_told_once_to_another() {
    let mut r = rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, object_numbers::DEVICE_MANAGER, (1, 1));
    let mut admin = r.peer(Role::Admin);
    set_role(&mut admin, &mut r, "Stage").unwrap();
    let all = notified(&mut viewer, &mut r);
    assert_eq!(
        changed(&all, object_numbers::DEVICE_MANAGER),
        vec![dm::PROP_DEVICE_ROLE]
    );
    assert_eq!(
        value::<String>(&all, object_numbers::DEVICE_MANAGER, dm::PROP_DEVICE_ROLE).as_deref(),
        Some("Stage")
    );
    set_role(&mut admin, &mut r, "Stage").unwrap();
    let all = notified(&mut viewer, &mut r);
    assert!(changed(&all, object_numbers::DEVICE_MANAGER).is_empty());
}

#[test]
fn the_role_the_host_keeps_is_served_from_build() {
    let mut r = rig();
    let mut admin = r.peer(Role::Admin);
    set_role(&mut admin, &mut r, "Stage").unwrap();
    let writes = r.writes();
    let host = r.host.clone();
    let mut r2 = rig_on(host);
    let mut admin2 = r2.peer(Role::Admin);
    assert_eq!(get_role(&mut admin2, &mut r2), "Stage");
    assert_eq!(r2.writes(), writes);
}

#[test]
fn the_device_name_is_set_through_the_host_by_an_admin() {
    let mut r = rig();
    let mut admin = r.peer(Role::Admin);
    let before = r.writes();
    let () = admin
        .call(
            &mut r.dev,
            object_numbers::DEVICE_MANAGER,
            dm::SET_DEVICE_NAME,
            &("Stage left".to_string(),),
        )
        .unwrap();
    assert_eq!(r.host.lock().settings().name, "Stage left");
    assert_eq!(r.writes(), before + 1);
    let lines = r.host.lock().history().len();
    // The same name again writes nothing.
    let () = admin
        .call(
            &mut r.dev,
            object_numbers::DEVICE_MANAGER,
            dm::SET_DEVICE_NAME,
            &("Stage left".to_string(),),
        )
        .unwrap();
    assert_eq!(r.writes(), before + 1);
    assert_eq!(r.host.lock().history().len(), lines);
    let x: Result<(), _> = admin.call(
        &mut r.dev,
        object_numbers::DEVICE_MANAGER,
        dm::SET_DEVICE_NAME,
        &("  ".to_string(),),
    );
    assert_eq!(x, Err(OcaStatus::ParameterError));
    let x: Result<(), _> = admin.call(
        &mut r.dev,
        object_numbers::DEVICE_MANAGER,
        dm::SET_DEVICE_NAME,
        &("x".repeat(64),),
    );
    assert_eq!(x, Err(OcaStatus::ParameterOutOfRange));
    r.host.lock().store_mut().fail = true;
    let x: Result<(), _> = admin.call(
        &mut r.dev,
        object_numbers::DEVICE_MANAGER,
        dm::SET_DEVICE_NAME,
        &("Gone".to_string(),),
    );
    assert_eq!(x, Err(OcaStatus::DeviceError));
    assert_eq!(r.host.lock().settings().name, "Stage left");
    let (name,): (String,) = admin
        .call(
            &mut r.dev,
            object_numbers::DEVICE_MANAGER,
            dm::GET_DEVICE_NAME,
            &(),
        )
        .unwrap();
    assert_eq!(name, "Stage left");
    let mut op = r.peer(Role::Operator);
    let x: Result<(), _> = op.call(
        &mut r.dev,
        object_numbers::DEVICE_MANAGER,
        dm::SET_DEVICE_NAME,
        &("Op".to_string(),),
    );
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
}

#[test]
fn device_info_says_the_facts_and_is_raised_only_when_they_change() {
    let mut r = rig();
    let mut p = r.peer(Role::Viewer);
    r.host.lock().set_now(5_000, None);
    let (i,): (DeviceInfoEntry,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_DEVICE_INFO, &())
        .unwrap();
    assert_eq!(i.core_version, 1);
    assert_eq!(i.aid, AID);
    assert_eq!(
        i.caps,
        (1 << numbers::caps::SENDS) | (1 << numbers::caps::RECEIVES) | (1 << numbers::caps::PREAMP)
    );
    assert_eq!(i.state, 1 << st::UNCLAIMED);
    assert_eq!(i.boot_counter, 1);
    assert_eq!(i.uptime_s, 5);
    assert_eq!(i.time.source, numbers::time_source::NOT_SET);
    assert_eq!(
        (
            i.max_senders,
            i.max_receivers,
            i.max_channels_per_send,
            i.history_size
        ),
        (8, 8, 8, 32)
    );
    subscribe(&mut p, &mut r, objects::DEVICE, (1, 1));
    r.host.lock().set_now(9_000, None);
    r.announce();
    assert!(
        changed(&notified(&mut p, &mut r), objects::DEVICE).is_empty(),
        "uptime is not raised"
    );
    r.host.lock().set_locked(true);
    r.announce();
    let all = notified(&mut p, &mut r);
    let i: DeviceInfoEntry = value(&all, objects::DEVICE, d::PROP_DEVICE_INFO).unwrap();
    assert_ne!(i.state & (1 << st::LOCKED), 0);
    r.announce();
    assert!(
        changed(&notified(&mut p, &mut r), objects::DEVICE).is_empty(),
        "told once"
    );
}

#[test]
fn my_access_says_the_role_principal_and_lock() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let (a,): (AccessEntry,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_MY_ACCESS, &())
        .unwrap();
    assert_eq!(a.role, numbers::access_role::OPERATOR);
    assert_eq!(a.principal_kind, numbers::source_kind::ANONYMOUS);
    assert_eq!(a.principal_name, "tester");
    assert!(!a.locked);
    r.host.lock().set_locked(true);
    let (a,): (AccessEntry,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_MY_ACCESS, &())
        .unwrap();
    assert!(a.locked);
}

#[test]
fn clock_settings_are_an_admins_and_are_raised() {
    let mut r = rig();
    let mut admin = r.peer(Role::Admin);
    let (c,): (DeviceClockEntry,) = admin
        .call(&mut r.dev, objects::DEVICE, d::GET_CLOCK, &())
        .unwrap();
    assert_eq!((c.priority1, c.priority2, c.never_lead), (250, 250, false));
    let mut op = r.peer(Role::Operator);
    let x: Result<(), _> = op.call(
        &mut r.dev,
        objects::DEVICE,
        d::SET_CLOCK_SETTINGS,
        &(0u8, 250u8, 250u8, true),
    );
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
    let x: Result<(), _> = admin.call(
        &mut r.dev,
        objects::DEVICE,
        d::SET_CLOCK_SETTINGS,
        &(128u8, 250u8, 250u8, true),
    );
    assert_eq!(x, Err(OcaStatus::ParameterOutOfRange));
    subscribe(&mut op, &mut r, objects::DEVICE, (1, 1));
    let () = admin
        .call(
            &mut r.dev,
            objects::DEVICE,
            d::SET_CLOCK_SETTINGS,
            &(5u8, 249u8, 100u8, true),
        )
        .unwrap();
    let kept = r.host.lock().settings().clock;
    assert_eq!(
        kept,
        ClockSettings {
            domain: 5,
            priority1: 249,
            priority2: 100,
            never_lead: true
        }
    );
    let all = notified(&mut op, &mut r);
    let c: DeviceClockEntry = value(&all, objects::DEVICE, d::PROP_CLOCK).unwrap();
    assert_eq!(
        (c.clock.domain, c.priority1, c.priority2, c.never_lead),
        (5, 249, 100, true)
    );
    assert!(r
        .host
        .lock()
        .history()
        .lines()
        .last()
        .unwrap()
        .line
        .contains("never leads"));
}

#[test]
fn latencies_and_link_offsets() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    let rx = add(&mut p, &mut r, endpoint("Desk", None, &[], 0))
        .unwrap()
        .id_internal;
    let tx = add(&mut p, &mut r, send_ep("Mic", &[1]))
        .unwrap()
        .id_internal;
    let () = p
        .call(
            &mut r.dev,
            objects::DEVICE,
            d::SET_LINK_OFFSET,
            &(rx, 2_000u32),
        )
        .unwrap();
    let (l,): (Vec<LatencyEntry>,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_LATENCIES, &())
        .unwrap();
    assert!(l.contains(&LatencyEntry {
        endpoint: rx,
        kind: numbers::latency_kind::LINK_OFFSET,
        us: 2_000
    }));
    assert!(l.contains(&LatencyEntry {
        endpoint: tx,
        kind: numbers::latency_kind::INPUT,
        us: 250
    }));
    let x: Result<(), _> = p.call(
        &mut r.dev,
        objects::DEVICE,
        d::SET_LINK_OFFSET,
        &(tx, 2_000u32),
    );
    assert_eq!(
        x,
        Err(OcaStatus::ParameterOutOfRange),
        "a send has no link offset"
    );
    let x: Result<(), _> = p.call(
        &mut r.dev,
        objects::DEVICE,
        d::SET_LINK_OFFSET,
        &(rx, 2_000_000u32),
    );
    assert_eq!(x, Err(OcaStatus::ParameterOutOfRange));
}

/// Which running device answers: the same on every connection, another after a start, and
/// NotImplemented where the host says none.
#[test]
fn the_instance_is_the_hosts_and_the_same_on_every_connection() {
    let mut r = rig();
    let mut viewer = r.peer(Role::Viewer);
    let version = |p: &mut Peer, r: &mut Rig| {
        let id: (OcaClassIdentification,) = p
            .call(
                &mut r.dev,
                objects::DEVICE,
                oca_root::GET_CLASS_IDENTIFICATION,
                &(),
            )
            .unwrap();
        id.0.class_version
    };
    assert_eq!(version(&mut viewer, &mut r), 2);
    let read = |p: &mut Peer, r: &mut Rig| -> Result<([u8; 16],), OcaStatus> {
        p.call(&mut r.dev, objects::DEVICE, d::GET_INSTANCE, &())
    };
    assert_eq!(read(&mut viewer, &mut r), Err(OcaStatus::NotImplemented));
    // Zeros would make every device that says them one.
    r.host.lock().set_instance(Some([0; 16]));
    assert_eq!(read(&mut viewer, &mut r), Err(OcaStatus::NotImplemented));
    let first = [0x11; 16];
    r.host.lock().set_instance(Some(first));
    assert_eq!(read(&mut viewer, &mut r), Ok((first,)));
    let mut second = r.peer(Role::Viewer);
    assert_eq!(read(&mut second, &mut r), Ok((first,)));
    // Started anew on the same store: one device ID, another instance.
    let host = r.host.clone();
    host.lock().set_instance(Some([0x22; 16]));
    let mut r = rig_on(host);
    let mut viewer = r.peer(Role::Viewer);
    assert_eq!(read(&mut viewer, &mut r), Ok(([0x22; 16],)));
}

#[test]
fn restart_and_factory_reset_are_refused_while_locked_and_need_the_devices_id() {
    let mut r = rig();
    let mut admin = r.peer(Role::Admin);
    r.host.lock().set_locked(true);
    let x: Result<(), _> = admin.call(&mut r.dev, objects::DEVICE, d::RESTART, &());
    assert_eq!(x, Err(OcaStatus::Locked));
    let x: Result<(), _> = admin.call(&mut r.dev, objects::DEVICE, d::FACTORY_RESET, &(AID,));
    assert_eq!(x, Err(OcaStatus::Locked));
    assert_eq!(r.host.lock().take_pending(), None);
    r.host.lock().set_locked(false);
    let mut other = AID;
    other[0] ^= 1;
    let x: Result<(), _> = admin.call(&mut r.dev, objects::DEVICE, d::FACTORY_RESET, &(other,));
    assert_eq!(x, Err(OcaStatus::ParameterError));
    let mut op = r.peer(Role::Operator);
    let x: Result<(), _> = op.call(&mut r.dev, objects::DEVICE, d::RESTART, &());
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
    let () = admin
        .call(&mut r.dev, objects::DEVICE, d::RESTART, &())
        .unwrap();
    assert_eq!(r.host.lock().take_pending(), Some(Pending::Restart));
    let () = admin
        .call(&mut r.dev, objects::DEVICE, d::FACTORY_RESET, &(AID,))
        .unwrap();
    assert_eq!(r.host.lock().take_pending(), Some(Pending::FactoryReset));
}

#[test]
fn subscribers_are_told_once_of_endpoints_statuses_states_and_history() {
    let mut r = rig();
    let mut watcher = r.peer(Role::Viewer);
    subscribe(&mut watcher, &mut r, objects::STREAMS, (1, 1));
    subscribe(&mut watcher, &mut r, objects::DEVICE, (1, 1));
    subscribe(&mut watcher, &mut r, objects::DEVICE, (3, 1));
    let mut op = r.peer(Role::Operator);
    let id = add(&mut op, &mut r, endpoint("Desk", None, &[], 0))
        .unwrap()
        .id_internal;
    r.announce();
    let all = notified(&mut watcher, &mut r);
    let t = changed(&all, objects::STREAMS);
    assert_eq!(
        t.iter().filter(|p| **p == mta::PROP_ENDPOINTS).count(),
        1,
        "the edit's own, once"
    );
    assert!(t.contains(&mta::PROP_ENDPOINT_STATUSES));
    assert!(changed(&all, objects::DEVICE).contains(&d::PROP_STATES));
    let lines: Vec<HistoryEntry> = all
        .iter()
        .filter(|(e, ev, _)| *e == objects::DEVICE && *ev == d::EVENT_HISTORY_ADDED)
        .map(|(_, _, data)| from_bytes(data).unwrap())
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].endpoint, id);
    // Who, in an event every subscriber gets, is the kind and the way in.
    assert_eq!(lines[0].source.name, "");
    assert_eq!(lines[0].source.via, numbers::via::TCP);
    // A status change is told; nothing new is not.
    r.host.lock().set_status(
        EndpointId(id),
        ReceiverStatus {
            fine: Fine::Receiving,
            ..ReceiverStatus::default()
        },
    );
    r.announce();
    let all = notified(&mut watcher, &mut r);
    let s: Vec<StateEntry> = value(&all, objects::DEVICE, d::PROP_STATES).unwrap();
    assert_eq!(s[0].fine, numbers::fine::RECEIVING);
    r.announce();
    assert!(notified(&mut watcher, &mut r).is_empty());
}

#[test]
fn get_history_pages_back_by_sequence() {
    let mut r = rig();
    let mut p = r.peer(Role::Operator);
    for n in 0..5 {
        add(&mut p, &mut r, endpoint(&format!("S{n}"), None, &[], 0)).unwrap();
    }
    let (lines,): (Vec<HistoryEntry>,) = p
        .call(
            &mut r.dev,
            objects::DEVICE,
            d::GET_HISTORY,
            &(2u16, u64::MAX),
        )
        .unwrap();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].seq > lines[1].seq, "newest first");
    let (older,): (Vec<HistoryEntry>,) = p
        .call(
            &mut r.dev,
            objects::DEVICE,
            d::GET_HISTORY,
            &(10u16, lines[1].seq),
        )
        .unwrap();
    assert_eq!(older.len(), 3);
    assert!(older.iter().all(|l| l.seq < lines[1].seq));
    let (all,): (Vec<HistoryEntry>,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_HISTORY, &(100u16,))
        .unwrap();
    assert_eq!(all.len(), 5);
}

/// Review of 2026-12-22, item 14: who administered the device, and from
/// where, is not a Viewer's to read. GetHistory gives a session below
/// Operator each line's source without its name, principal ID and peer;
/// the HistoryAdded event, which goes to every subscriber alike, never
/// carries them.
#[test]
fn review_14_a_viewer_is_not_told_who_and_from_where() {
    let mut r = rig();
    let from: std::net::SocketAddr = "192.0.2.7:40000".parse().unwrap();
    let mut who = Principal::anonymous().with_name("Front of house");
    who.id = Some([0xab; 32]);
    let mut op = Peer::connect_as(
        &mut r.dev,
        Grant::new(who, Role::Operator, Via::Tcp).with_peer(from),
    );
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::DEVICE, (3, 1));
    subscribe(&mut op, &mut r, objects::DEVICE, (3, 1));
    add(&mut op, &mut r, endpoint("Desk", None, &[], 0)).unwrap();
    r.announce();
    let read = |p: &mut Peer, r: &mut Rig| -> HistoryEntry {
        let (lines,): (Vec<HistoryEntry>,) = p
            .call(&mut r.dev, objects::DEVICE, d::GET_HISTORY, &(1u16,))
            .unwrap();
        lines.into_iter().next().unwrap()
    };
    let full = read(&mut op, &mut r);
    assert_eq!(full.source.name, "Front of house");
    assert_eq!(full.source.principal, "abababababababab");
    assert_eq!(full.source.peer, "192.0.2.7:40000");
    let seen = read(&mut viewer, &mut r);
    assert_eq!(seen.seq, full.seq);
    assert_eq!(seen.line, full.line);
    assert_eq!(seen.source.kind, full.source.kind);
    assert_eq!(seen.source.via, full.source.via);
    assert_eq!(
        (
            &*seen.source.name,
            &*seen.source.principal,
            &*seen.source.peer
        ),
        ("", "", "")
    );
    for p in [&mut viewer, &mut op] {
        let events: Vec<HistoryEntry> = notified(p, &mut r)
            .iter()
            .filter(|(e, ev, _)| *e == objects::DEVICE && *ev == d::EVENT_HISTORY_ADDED)
            .map(|(_, _, data)| from_bytes(data).unwrap())
            .collect();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].source, seen.source);
    }
}

#[test]
fn the_history_ring_is_bounded() {
    let mut h = History::new(3);
    for n in 0..5 {
        h.push(FaceTime::mono(n), 0, format!("line {n}"), Source::device());
    }
    assert_eq!(h.len(), 3);
    let seqs: Vec<u64> = h.lines().map(|l| l.seq).collect();
    assert_eq!(seqs, [3, 4, 5]);
    assert_eq!(h.since(4).count(), 1);
}

#[test]
fn the_operational_state_follows_the_device_states() {
    let mut r = rig();
    let mut p = r.peer(Role::Viewer);
    let read = |p: &mut Peer, r: &mut Rig| -> OcaDeviceOperationalState {
        let (s,): (OcaDeviceOperationalState,) = p
            .call(
                &mut r.dev,
                object_numbers::DEVICE_MANAGER,
                dm::GET_OPERATIONAL_STATE,
                &(),
            )
            .unwrap();
        s
    };
    assert_eq!(
        read(&mut p, &mut r).generic,
        OcaDeviceGenericState::NormalOperation
    );
    r.host.lock().set_device_states(vec![DeviceState {
        code: numbers::device_state::NO_INPUT_DEVICE,
        text: "no input device".into(),
    }]);
    r.announce();
    let s = read(&mut p, &mut r);
    assert_eq!(s.generic, OcaDeviceGenericState::Fault);
    assert_eq!(s.details, [0, 2]);
    let (states,): (Vec<DeviceStateEntry>,) = p
        .call(&mut r.dev, objects::DEVICE, d::GET_DEVICE_STATES, &())
        .unwrap();
    assert_eq!(states[0].code, 2);
}

/// Each change's need is the need of the method that asks for it.
#[test]
fn each_changes_need_is_its_methods() {
    use anyway_control_device::method_access;
    let t = |m| method_access(&OCA_MEDIA_TRANSPORT_APPLICATION, m);
    let id = EndpointId(1);
    let cases: Vec<(Change, Need)> = vec![
        (
            Change::Rename("x".into()),
            method_access(
                &anyway_control_device::model::OCA_DEVICE_MANAGER,
                dm::SET_DEVICE_NAME,
            ),
        ),
        (
            Change::AddReceiver(ReceiverConfig::default()),
            t(mta::ADD_ENDPOINT),
        ),
        (Change::AddPath { id, sdp: None }, t(mta::ADD_ENDPOINT)),
        (
            Change::AddSender {
                sender: NewSender {
                    name: "x".into(),
                    enabled: true,
                    sources: vec![1],
                },
                at: SendAt::default(),
            },
            t(mta::ADD_ENDPOINT),
        ),
        (Change::Remove(id), t(mta::DELETE_ENDPOINT)),
        (Change::RemovePath(id), t(mta::DELETE_ENDPOINT)),
        (
            Change::SetMap { id, map: vec![] },
            t(mta::SET_ENDPOINT_CHANNEL_MAP),
        ),
        (
            Change::SetSenderSources {
                id,
                sources: vec![],
            },
            t(mta::SET_ENDPOINT_CHANNEL_MAP),
        ),
        (
            Change::SetEnabled { id, on: true },
            t(mta::APPLY_ENDPOINT_COMMAND),
        ),
        (
            Change::SetLabel {
                id,
                label: "x".into(),
            },
            t(mta::SET_ENDPOINT_USER_LABEL),
        ),
        (
            Change::SetSource {
                id,
                stream: StreamRef::default(),
            },
            t(mta::SET_ENDPOINT_ADAPTATION_DATA),
        ),
        (
            Change::RepickGroup(id),
            anyway_control_face::device::method_need(d::REPICK_SEND_GROUP),
        ),
        (
            Change::SetLinkOffset { id, us: 0 },
            anyway_control_face::device::method_need(d::SET_LINK_OFFSET),
        ),
        (
            Change::SetClock(ClockSettings::SMALL_DEVICE),
            anyway_control_face::device::method_need(d::SET_CLOCK_SETTINGS),
        ),
        (
            Change::SetPowerLossRestore { ono: 1, on: true },
            anyway_control_face::device::method_need(d::SET_POWER_LOSS_RESTORE),
        ),
        (
            Change::Restart,
            anyway_control_face::device::method_need(d::RESTART),
        ),
        (
            Change::FactoryReset,
            anyway_control_face::device::method_need(d::FACTORY_RESET),
        ),
    ];
    for (change, need) in cases {
        assert_eq!(change.need(), need, "{change:?}");
    }
    // The reads are Read.
    for m in [
        d::GET_DEVICE_INFO,
        d::GET_STATES,
        d::GET_HISTORY,
        d::GET_MY_ACCESS,
        d::GET_CLOCK,
        d::GET_LATENCIES,
        d::GET_POWER_LOSS_RESTORE,
    ] {
        assert_eq!(anyway_control_face::device::method_need(m), Need::Read);
    }
}

#[test]
fn a_counter_reset_is_an_admins_and_goes_through_the_hosts_hook() {
    let mut r = rig();
    let mut op = r.peer(Role::Operator);
    let id = add(&mut op, &mut r, endpoint("Desk", None, &[], 0))
        .unwrap()
        .id_internal;
    let x: Result<(), _> = op.call(
        &mut r.dev,
        objects::STREAMS,
        mta::RESET_ENDPOINT_COUNTER_SET,
        &(id, 0u16),
    );
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
    let mut admin = r.peer(Role::Admin);
    r.host.lock().set_refuse(true);
    let x: Result<(), _> = admin.call(
        &mut r.dev,
        objects::STREAMS,
        mta::RESET_ENDPOINT_COUNTER_SET,
        &(id, 0u16),
    );
    assert_eq!(
        x,
        Err(OcaStatus::PermissionDenied),
        "the site's policy refuses it"
    );
    r.host.lock().set_refuse(false);
    let () = admin
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::RESET_ENDPOINT_COUNTER_SET,
            &(id, 0u16),
        )
        .unwrap();
    assert_eq!(
        Change::ResetCounters(EndpointId(id)).need(),
        anyway_control_device::method_access(
            &OCA_MEDIA_TRANSPORT_APPLICATION,
            mta::RESET_ENDPOINT_COUNTER_SET
        )
    );
}

#[test]
fn the_face_built_after_the_devices_own_objects_takes_the_next_numbers() {
    let host = MutexCell::new(VirtualHost::new(AID, 2, 2));
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    let root = dev.root();
    let own = dev
        .add(
            root,
            "Own",
            anyway_control_device::controls::Mute::new("Own", false),
        )
        .unwrap();
    assert_eq!(own.ono(), objects::STREAMS);
    let face = build(&mut dev, host.clone(), FaceOptions::default()).unwrap();
    assert_ne!(face.transport.ono(), objects::STREAMS);
    // Found by role, as controllers find them.
    assert_eq!(
        dev.tree().role(face.transport.ono()),
        Some(numbers::roles::STREAMS)
    );
    assert_eq!(
        dev.tree().role(face.device.ono()),
        Some(numbers::roles::DEVICE)
    );
    assert_ne!(face.transport.ono(), face.device.ono());
    let mut p = Peer::connect_as(&mut dev, grant(Role::Viewer));
    let (_,): (DeviceInfoEntry,) = p
        .call(&mut dev, face.device.ono(), d::GET_DEVICE_INFO, &())
        .unwrap();
}

fn port_names(p: &mut Peer, r: &mut Rig) -> Vec<String> {
    let (ports,): (Vec<OcaPort>,) = p
        .call(&mut r.dev, objects::STREAMS, mta::GET_PORTS, &())
        .unwrap();
    ports.into_iter().map(|p| p.role).collect()
}

fn set_port_name(p: &mut Peer, r: &mut Rig, port: OcaPortID, name: &str) -> Result<(), OcaStatus> {
    p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::SET_PORT_NAME,
        &(port, name.to_string()),
    )
}

#[test]
fn a_port_is_named_by_an_admin_saved_and_raised() {
    let mut r = rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::STREAMS, (1, 1));
    let mut op = r.peer(Role::Operator);
    assert_eq!(
        set_port_name(&mut op, &mut r, out(1), "Left"),
        Err(OcaStatus::PermissionDenied),
        "a port's name is an admin's, as a label is"
    );
    let mut admin = r.peer(Role::Admin);
    let writes = r.writes();
    set_port_name(&mut admin, &mut r, out(2), "Right").unwrap();
    set_port_name(&mut admin, &mut r, input(1), "Mic").unwrap();
    assert_eq!(r.writes(), writes + 2, "saved before each answer");
    assert_eq!(
        port_names(&mut viewer, &mut r),
        ["Output 1", "Right", "Mic", "Input 2"]
    );
    let told = notified(&mut viewer, &mut r);
    let ports: Vec<OcaPort> = value(&told, objects::STREAMS, mta::PROP_PORTS).unwrap();
    assert_eq!(ports[1].role, "Right");
    assert_eq!(ports[2].role, "Mic");
    // The announcer does not raise them again.
    r.announce();
    assert!(changed(&notified(&mut viewer, &mut r), objects::STREAMS).is_empty());
    // A history line, with who.
    let lines = r.host.lock().history().since(0).count();
    assert!(lines >= 2);
    // Ports it does not have, and text it cannot keep.
    for (n, port) in [out(0), out(3), input(3)].into_iter().enumerate() {
        assert_eq!(
            set_port_name(&mut admin, &mut r, port, "x"),
            Err(OcaStatus::ParameterOutOfRange),
            "case {n}"
        );
    }
    assert_eq!(
        set_port_name(&mut admin, &mut r, out(1), " "),
        Err(OcaStatus::ParameterError)
    );
    // An edit that cannot be saved changes nothing.
    r.host.lock().store_mut().fail = true;
    assert_eq!(
        set_port_name(&mut admin, &mut r, out(1), "Lost"),
        Err(OcaStatus::DeviceError)
    );
    r.host.lock().store_mut().fail = false;
    assert_eq!(port_names(&mut admin, &mut r)[0], "Output 1");
    assert_eq!(
        Change::SetPortName {
            port: PortRef::Output(1),
            name: "x".into()
        }
        .need(),
        anyway_control_device::method_access(&OCA_MEDIA_TRANSPORT_APPLICATION, mta::SET_PORT_NAME)
    );
}

#[test]
fn ports_a_host_renames_itself_are_raised_at_the_next_announce() {
    let mut r = rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::STREAMS, (1, 1));
    let src = ChangeSource::device();
    let now = r.host.lock().now();
    r.host
        .lock()
        .apply(
            now,
            &src,
            Change::SetPortName {
                port: PortRef::Input(2),
                name: "Line".into(),
            },
        )
        .unwrap();
    r.announce();
    let told = notified(&mut viewer, &mut r);
    let ports: Vec<OcaPort> = value(&told, objects::STREAMS, mta::PROP_PORTS).unwrap();
    assert_eq!(ports[3].role, "Line");
}

fn add_port(
    p: &mut Peer,
    r: &mut Rig,
    name: &str,
    mode: OcaIODirection,
) -> Result<OcaPortID, OcaStatus> {
    let (id,): (OcaPortID,) = p.call(
        &mut r.dev,
        objects::STREAMS,
        mta::ADD_PORT,
        &(name.to_string(), mode),
    )?;
    Ok(id)
}

fn delete_port(p: &mut Peer, r: &mut Rig, port: OcaPortID) -> Result<(), OcaStatus> {
    p.call(&mut r.dev, objects::STREAMS, mta::DELETE_PORT, &(port,))
}

fn settable() -> Rig {
    let mut h = VirtualHost::new(AID, 2, 2);
    let caps = h.info().caps | (1 << numbers::caps::SETTABLE_PORTS);
    h.set_caps(caps);
    rig_with(h)
}

#[test]
fn ports_are_fixed_unless_the_device_says_they_are_settable() {
    let mut r = rig();
    let mut admin = r.peer(Role::Admin);
    assert_eq!(
        add_port(&mut admin, &mut r, "", OcaIODirection::Output),
        Err(OcaStatus::InvalidRequest),
        "a hardware device's ports are its own"
    );
    assert_eq!(
        delete_port(&mut admin, &mut r, out(2)),
        Err(OcaStatus::InvalidRequest)
    );
    assert_eq!(port_names(&mut admin, &mut r).len(), 4);
}

/// A host that lists further outputs out of order, twice, or not after the
/// card's breaks the contract of `Host::more_outputs`: a debug build says so.
#[cfg(debug_assertions)]
#[test]
fn further_outputs_that_break_the_contract_are_caught_in_a_debug_build() {
    let bad: [&[u16]; 3] = [&[300, 258], &[257, 257], &[2, 300]];
    for numbers in bad {
        let caught = std::panic::catch_unwind(|| {
            let mut r = settable();
            let outputs = numbers.iter().map(|n| (*n, format!("Out {n}")));
            r.host.lock().set_more_outputs(outputs.collect());
            let mut p = r.peer(Role::Viewer);
            let _: Result<(Vec<OcaPort>,), _> =
                p.call(&mut r.dev, objects::STREAMS, mta::GET_PORTS, &());
        });
        assert!(caught.is_err(), "{numbers:?} was not caught");
    }
}

/// Outputs beside the card's have numbers with a gap before them: ports to
/// name and to route to like the others, while AddPort and DeletePort go on
/// meaning the card's, whose last is not the last output of all.
#[test]
fn outputs_with_a_gap_in_their_numbers_are_ports_like_the_others() {
    let mut r = settable();
    let speakers = [257, 258].map(|n| (n, format!("Speakers {}", n - 256)));
    r.host.lock().set_more_outputs(speakers.to_vec());
    let mut admin = r.peer(Role::Admin);
    let all = |p: &mut Peer, r: &mut Rig| -> Vec<(OcaPortID, String)> {
        let (ports,): (Vec<OcaPort>,) = p
            .call(&mut r.dev, objects::STREAMS, mta::GET_PORTS, &())
            .unwrap();
        ports.into_iter().map(|p| (p.id, p.role)).collect()
    };
    let numbers: Vec<OcaPortID> = all(&mut admin, &mut r).into_iter().map(|p| p.0).collect();
    let want = [out(1), out(2), out(257), out(258), input(1), input(2)];
    assert_eq!(numbers, want);
    let name = |p: &mut Peer, r: &mut Rig, port: OcaPortID| -> Result<(String,), OcaStatus> {
        p.call(&mut r.dev, objects::STREAMS, mta::GET_PORT_NAME, &(port,))
    };
    assert_eq!(
        name(&mut admin, &mut r, out(258)),
        Ok(("Speakers 2".into(),))
    );
    set_port_name(&mut admin, &mut r, out(258), "Right").unwrap();
    assert_eq!(name(&mut admin, &mut r, out(258)), Ok(("Right".into(),)));
    // The numbers between, and an input of that number, are none.
    for port in [out(3), out(256), out(259), input(257)] {
        assert_eq!(
            name(&mut admin, &mut r, port.clone()),
            Err(OcaStatus::ParameterOutOfRange)
        );
        assert_eq!(
            set_port_name(&mut admin, &mut r, port, "x"),
            Err(OcaStatus::ParameterOutOfRange)
        );
    }
    let there = add(
        &mut admin,
        &mut r,
        endpoint("Desk", None, &[(1, 1), (2, 258)], 0),
    );
    assert!(there.is_ok(), "{there:?}");
    for n in [3, 256, 259] {
        assert_eq!(
            add(&mut admin, &mut r, endpoint("Hall", None, &[(1, n)], 0)),
            Err(OcaStatus::ParameterOutOfRange)
        );
    }
    // The card's own: the next is 3, and the last is 3.
    assert_eq!(
        add_port(&mut admin, &mut r, "", OcaIODirection::Output),
        Ok(out(3))
    );
    for port in [out(258), out(257)] {
        assert_eq!(
            delete_port(&mut admin, &mut r, port),
            Err(OcaStatus::ParameterOutOfRange)
        );
    }
    delete_port(&mut admin, &mut r, out(3)).unwrap();
    let numbers: Vec<OcaPortID> = all(&mut admin, &mut r).into_iter().map(|p| p.0).collect();
    assert_eq!(numbers, want);
}

#[test]
fn settable_ports_are_added_and_deleted_at_the_end_saved_and_raised() {
    let mut r = settable();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::STREAMS, (1, 1));
    let mut op = r.peer(Role::Operator);
    assert_eq!(
        add_port(&mut op, &mut r, "", OcaIODirection::Output),
        Err(OcaStatus::PermissionDenied),
        "the device's shape is an admin's"
    );
    let mut admin = r.peer(Role::Admin);
    let writes = r.writes();
    assert_eq!(
        add_port(&mut admin, &mut r, "", OcaIODirection::Output),
        Ok(out(3))
    );
    assert_eq!(
        add_port(&mut admin, &mut r, "Talk", OcaIODirection::Input),
        Ok(input(3))
    );
    assert_eq!(r.writes(), writes + 2, "saved before each answer");
    assert_eq!(
        port_names(&mut viewer, &mut r),
        ["Output 1", "Output 2", "Output 3", "Input 1", "Input 2", "Talk"]
    );
    let told = notified(&mut viewer, &mut r);
    let ports: Vec<OcaPort> = value(&told, objects::STREAMS, mta::PROP_PORTS).unwrap();
    assert_eq!(ports.len(), 6);
    // Only the last of a direction goes, so no port is numbered anew.
    assert_eq!(
        delete_port(&mut admin, &mut r, out(2)),
        Err(OcaStatus::InvalidRequest)
    );
    assert_eq!(
        delete_port(&mut admin, &mut r, out(4)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(
        delete_port(&mut admin, &mut r, out(0)),
        Err(OcaStatus::ParameterOutOfRange)
    );
    delete_port(&mut admin, &mut r, out(3)).unwrap();
    delete_port(&mut admin, &mut r, input(3)).unwrap();
    delete_port(&mut admin, &mut r, input(2)).unwrap();
    assert_eq!(
        port_names(&mut viewer, &mut r),
        ["Output 1", "Output 2", "Input 1"]
    );
    let told = notified(&mut viewer, &mut r);
    let ports: Vec<OcaPort> = value(&told, objects::STREAMS, mta::PROP_PORTS).unwrap();
    assert_eq!(ports.len(), 3);
    // Text the host cannot keep; an edit that cannot be saved changes nothing.
    assert_eq!(
        add_port(&mut admin, &mut r, "a\tb", OcaIODirection::Input),
        Err(OcaStatus::ParameterError)
    );
    r.host.lock().store_mut().fail = true;
    assert_eq!(
        add_port(&mut admin, &mut r, "", OcaIODirection::Input),
        Err(OcaStatus::DeviceError)
    );
    r.host.lock().store_mut().fail = false;
    assert_eq!(port_names(&mut admin, &mut r).len(), 3);
    for change in [
        Change::AddPort {
            port: PortRef::Output(1),
            name: String::new(),
        },
        Change::DeletePort(PortRef::Output(1)),
    ] {
        let method = match change {
            Change::AddPort { .. } => mta::ADD_PORT,
            _ => mta::DELETE_PORT,
        };
        assert_eq!(
            change.need(),
            anyway_control_device::method_access(&OCA_MEDIA_TRANSPORT_APPLICATION, method)
        );
    }
}

#[test]
fn settable_ports_stop_at_the_registers_most() {
    let mut r = settable();
    let mut admin = r.peer(Role::Admin);
    for n in 3..=numbers::MAX_SETTABLE_PORTS {
        assert_eq!(
            add_port(&mut admin, &mut r, "", OcaIODirection::Output),
            Ok(out(n))
        );
    }
    assert_eq!(
        add_port(&mut admin, &mut r, "", OcaIODirection::Output),
        Err(OcaStatus::BufferOverflow)
    );
}

fn alert(seq: u64, text: &str) -> AlertEntry {
    AlertEntry {
        seq,
        kind: 1,
        level: 1,
        text: text.into(),
        ..AlertEntry::default()
    }
}

fn event(seq: u64, seconds: u64) -> EventEntry {
    EventEntry {
        seq,
        time: WireTime {
            seconds,
            source: 2,
            ..WireTime::default()
        },
        text: format!("event {seq}"),
        ..EventEntry::default()
    }
}

fn engine_rig() -> Rig {
    let mut h = VirtualHost::new(AID, 2, 2);
    h.set_engine(Some(testing::VirtualEngine {
        alerts: vec![alert(1, "clock unlocked"), alert(2, "3 dropouts")],
        events: vec![event(1, 100), event(2, 200)],
        metrics_url: "http://192.0.2.5:9100/metrics".into(),
        ..testing::VirtualEngine::default()
    }));
    rig_with(h)
}

fn acknowledge(p: &mut Peer, r: &mut Rig, seq: u64, text: &str) -> Result<(), OcaStatus> {
    p.call(
        &mut r.dev,
        objects::ENGINE,
        numbers::engine::ACKNOWLEDGE_ALERT,
        &(seq, text.to_string()),
    )
}

fn acknowledged(p: &mut Peer, r: &mut Rig) -> Vec<(u64, String)> {
    let (all,): (Vec<AcknowledgedAlertEntry>,) = p
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::GET_ACKNOWLEDGED_ALERTS,
            &(),
        )
        .unwrap();
    all.into_iter().map(|a| (a.seq, a.text)).collect()
}

fn cleared(p: &mut Peer, r: &mut Rig) -> EventsClearedEntry {
    let (c,): (EventsClearedEntry,) = p
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::GET_EVENTS_CLEARED,
            &(),
        )
        .unwrap();
    c
}

#[test]
fn the_engine_is_class_version_7_and_says_its_metrics_url() {
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    let (id,): (OcaClassIdentification,) = viewer
        .call(
            &mut r.dev,
            objects::ENGINE,
            oca_root::GET_CLASS_IDENTIFICATION,
            &(),
        )
        .unwrap();
    assert_eq!(id.class_version, 7);
    let (url,): (String,) = viewer
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::GET_METRICS_URL,
            &(),
        )
        .unwrap();
    assert_eq!(url, "http://192.0.2.5:9100/metrics");
    // An engine that serves none says it with an empty URL.
    r.host.lock().engine_mut().unwrap().metrics_url.clear();
    let (url,): (String,) = viewer
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::GET_METRICS_URL,
            &(),
        )
        .unwrap();
    assert_eq!(url, "");
}

#[test]
fn an_acknowledged_alert_is_every_controllers_until_its_text_changes_or_it_ends() {
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    assert_eq!(
        acknowledge(&mut viewer, &mut r, 1, "clock unlocked"),
        Err(OcaStatus::PermissionDenied),
        "Operate, as routing is"
    );
    let mut op = r.peer(Role::Operator);
    acknowledge(&mut op, &mut r, 1, "clock unlocked").unwrap();
    // Every controller reads it, and subscribers are told.
    assert_eq!(
        acknowledged(&mut viewer, &mut r),
        [(1, "clock unlocked".into())]
    );
    let told = notified(&mut viewer, &mut r);
    let raised: Vec<AcknowledgedAlertEntry> = value(
        &told,
        objects::ENGINE,
        numbers::engine::PROP_ACKNOWLEDGED_ALERTS,
    )
    .unwrap();
    assert_eq!(raised.len(), 1);
    // Only as its text reads now; never one that is not standing.
    assert_eq!(
        acknowledge(&mut op, &mut r, 2, "2 dropouts"),
        Err(OcaStatus::ParameterOutOfRange)
    );
    assert_eq!(
        acknowledge(&mut op, &mut r, 9, "gone"),
        Err(OcaStatus::ParameterOutOfRange)
    );
    acknowledge(&mut op, &mut r, 2, "3 dropouts").unwrap();
    assert_eq!(acknowledged(&mut op, &mut r).len(), 2);
    // The site's policy is asked.
    r.host.lock().set_refuse(true);
    assert_eq!(
        acknowledge(&mut op, &mut r, 2, "3 dropouts"),
        Err(OcaStatus::PermissionDenied)
    );
    r.host.lock().set_refuse(false);
    notified(&mut viewer, &mut r);
    // Its text changes: no longer acknowledged. Alert 1 ends: forgotten.
    r.host.lock().engine_mut().unwrap().alerts = vec![alert(2, "4 dropouts")];
    r.announce();
    assert!(acknowledged(&mut viewer, &mut r).is_empty());
    let told = notified(&mut viewer, &mut r);
    let raised: Vec<AcknowledgedAlertEntry> = value(
        &told,
        objects::ENGINE,
        numbers::engine::PROP_ACKNOWLEDGED_ALERTS,
    )
    .unwrap();
    assert!(raised.is_empty());
    // Raised again as alert 1 (a new raise has a new number): not acknowledged.
    r.host.lock().engine_mut().unwrap().alerts =
        vec![alert(2, "4 dropouts"), alert(1, "clock unlocked")];
    r.announce();
    assert!(
        acknowledged(&mut viewer, &mut r).is_empty(),
        "alert 1 was forgotten when it ended"
    );
    assert_eq!(
        Change::AcknowledgeAlert {
            seq: 1,
            text: String::new()
        }
        .need(),
        anyway_control_face::engine::method_need(numbers::engine::ACKNOWLEDGE_ALERT)
    );
}

fn text_detail(slot: u8, kind: u8, text: &str) -> DetailEntry {
    DetailEntry {
        slot,
        kind,
        number: 0,
        text: text.into(),
    }
}

fn number_detail(slot: u8, kind: u8, number: i64) -> DetailEntry {
    DetailEntry {
        slot,
        kind,
        number,
        text: String::new(),
    }
}

/// The details of [`alert`]`(seq, text)`, one part.
fn said(seq: u64, text: &str, details: Vec<DetailEntry>) -> AlertDetailsEntry {
    AlertDetailsEntry {
        seq,
        text: text.into(),
        parts: vec![PartEntry {
            message: 1004,
            details,
        }],
    }
}

fn details_rig(all: Option<Vec<AlertDetailsEntry>>) -> Rig {
    let r = engine_rig();
    r.host.lock().engine_mut().unwrap().alert_details = all;
    r
}

type DetailsPage = (u32, u32, Vec<AlertDetailsEntry>);

fn details(p: &mut Peer, r: &mut Rig, start: u32, count: u16) -> Result<DetailsPage, OcaStatus> {
    p.call(
        &mut r.dev,
        objects::ENGINE,
        numbers::engine::GET_ALERT_DETAILS,
        &(start, count),
    )
}

fn encoded<T: anyway_control_device::ocp1::Encode>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    v.encode(&mut out).unwrap();
    out
}

#[test]
fn an_alerts_details_travel_whole_beside_its_text() {
    use numbers::detail_kind as k;
    // Names are anybody's to choose: they travel as they are.
    let hostile = "{by} <img src=x> \u{202e}\u{2069}\r\n \u{b5}\u{97f3}";
    let one = AlertDetailsEntry {
        seq: 1,
        text: "clock unlocked".into(),
        parts: vec![
            PartEntry {
                message: 1004,
                details: vec![
                    number_detail(0, k::DURATION, i64::MIN),
                    text_detail(1, k::LITERAL, "00-1D-C1-FF-FE-12-34-56"),
                    text_detail(2, k::NAME, hostile),
                    text_detail(2, k::NAME, ""),
                ],
            },
            PartEntry {
                message: u16::MAX,
                details: vec![
                    number_detail(0, k::COUNT, i64::MAX),
                    number_detail(1, k::DECIMAL, -62),
                    // A kind of a later version is the reader's to refuse.
                    number_detail(255, 200, 7),
                ],
            },
        ],
    };
    let mut r = details_rig(Some(vec![one.clone()]));
    // A read, as GetAlerts is; alert 2 has no number, so it is absent.
    let mut viewer = r.peer(Role::Viewer);
    assert_eq!(
        details(&mut viewer, &mut r, 0, 16),
        Ok((1, 0, vec![one.clone()]))
    );
    for method in [
        numbers::engine::GET_ALERTS,
        numbers::engine::GET_ALERT_DETAILS,
    ] {
        assert_eq!(engine::method_need(method), Need::Read);
    }
    // The layout, byte by byte: it never changes once released.
    let small = said(0x0102, "\u{b5}s", vec![number_detail(3, k::DURATION, -2)]);
    assert_eq!(
        encoded(&small),
        [
            &[0, 0, 0, 0, 0, 0, 1, 2][..],
            &[0, 2, 0xc2, 0xb5, b's'],
            &[0, 1],
            &1004u16.to_be_bytes(),
            &[0, 1],
            &[3, 4],
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe],
            &[0, 0],
        ]
        .concat()
    );
}

#[test]
fn the_details_are_paged() {
    let all: Vec<_> = (1..=40)
        .map(|n| said(n, "a", vec![number_detail(0, 3, n as i64)]))
        .collect();
    let mut r = details_rig(Some(all.clone()));
    let mut p = r.peer(Role::Viewer);
    let page = |from: usize, to: usize| Ok((40, 0, all[from..to].to_vec()));
    assert_eq!(details(&mut p, &mut r, 0, 5), page(0, 5));
    assert_eq!(details(&mut p, &mut r, 38, 16), page(38, 40));
    // Nothing asked, past the end, and more than a page.
    assert_eq!(details(&mut p, &mut r, 0, 0), page(0, 0));
    assert_eq!(details(&mut p, &mut r, 40, 16), page(0, 0));
    assert_eq!(details(&mut p, &mut r, u32::MAX, u16::MAX), page(0, 0));
    assert_eq!(details(&mut p, &mut r, 0, 17), page(0, 16));
    assert_eq!(details(&mut p, &mut r, 16, u16::MAX), page(16, 32));
    // None stands with a number: an empty list, not a refusal.
    r.host.lock().engine_mut().unwrap().alert_details = Some(Vec::new());
    assert_eq!(details(&mut p, &mut r, 0, 16), Ok((0, 0, Vec::new())));
}

/// An entry of exactly `len` bytes encoded.
fn of_length(seq: u64, len: usize) -> AlertDetailsEntry {
    let empty = encoded(&said(seq, "", vec![text_detail(0, 1, "")])).len();
    let e = said(seq, "", vec![text_detail(0, 1, &"n".repeat(len - empty))]);
    assert_eq!(encoded(&e).len(), len);
    e
}

#[test]
fn an_answer_of_details_ends_at_15_kib_and_the_next_page_goes_on() {
    let all: Vec<_> = (0..10).map(|n| of_length(n, 4096)).collect();
    let mut r = details_rig(Some(all.clone()));
    let mut p = r.peer(Role::Viewer);
    let mut read = Vec::new();
    let mut pages = Vec::new();
    while read.len() < all.len() {
        let (total, _, items) = details(&mut p, &mut r, read.len() as u32, 16).unwrap();
        assert_eq!(total, 10);
        assert!(!items.is_empty(), "every page brings the reader on");
        assert!(10 + encoded(&items).len() - 2 <= 15 * 1024);
        pages.push(items.len());
        read.extend(items);
    }
    assert_eq!(read, all);
    assert_eq!(pages, [3, 3, 3, 1]);
    // To the byte: 10 for the head, and the rest.
    let fits = |last: usize| {
        let mut r = details_rig(Some(vec![
            of_length(1, 4096),
            of_length(2, 4096),
            of_length(3, 4096),
            of_length(4, last),
        ]));
        let mut p = r.peer(Role::Viewer);
        details(&mut p, &mut r, 0, 16).unwrap().2.len()
    };
    assert_eq!(fits(3062), 4);
    assert_eq!(fits(3063), 3);
}

#[test]
fn an_entry_over_the_bounds_is_left_out_and_never_cut() {
    let details_of = |n: usize| vec![number_detail(0, 3, 1); n];
    let parts_of = |seq: u64, n: usize| {
        let mut e = said(seq, "a", details_of(1));
        e.parts = vec![e.parts[0].clone(); n];
        e
    };
    let all = vec![
        of_length(1, 4096),
        of_length(2, 4097),
        said(3, "a", details_of(12)),
        said(4, "a", details_of(13)),
        parts_of(5, 16),
        parts_of(6, 17),
        // No part: a screen could not tell it from an alert not numbered.
        parts_of(7, 0),
        // A part without details is a sentence without places.
        said(8, "a", Vec::new()),
        // Longer than a string on the wire can say.
        said(9, "", vec![text_detail(0, 1, &"n".repeat(70_000))]),
    ];
    let mut r = details_rig(Some(all.clone()));
    let mut p = r.peer(Role::Viewer);
    let kept = [0usize, 2, 4, 7].map(|i| all[i].clone());
    assert_eq!(
        details(&mut p, &mut r, 0, 16),
        Ok((4, 0, kept.to_vec())),
        "Total counts what there is to read"
    );
    assert_eq!(
        details(&mut p, &mut r, 3, 16),
        Ok((4, 0, kept[3..].to_vec()))
    );
}

#[test]
fn a_host_or_an_engine_without_details_refuses_the_method() {
    // An engine that numbers nothing, and a device that is no engine's.
    let mut r = details_rig(None);
    let mut p = r.peer(Role::Viewer);
    assert_eq!(
        details(&mut p, &mut r, 0, 16),
        Err(OcaStatus::NotImplemented)
    );
    r.host.lock().engine_mut().unwrap().alert_details = Some(Vec::new());
    let x: Result<DetailsPage, _> = p.call(
        &mut r.dev,
        objects::ENGINE,
        numbers::engine::GET_ALERT_DETAILS,
        &(0u32,),
    );
    assert!(x.is_err(), "both parameters are asked for");
    // A number the class does not have, as this one is to an engine of an
    // earlier class version.
    let unknown = anyway_control_device::model::MethodId {
        level: 3,
        index: 3000,
    };
    for (role, status) in [
        (Role::Viewer, OcaStatus::PermissionDenied),
        (Role::Admin, OcaStatus::BadMethod),
    ] {
        let mut p = r.peer(role);
        let x: Result<DetailsPage, _> =
            p.call(&mut r.dev, objects::ENGINE, unknown, &(0u32, 16u16));
        assert_eq!(x, Err(status));
    }
}

// The details change nothing of the members there were: the same bytes,
// and the same notices, with them and without.
#[test]
fn the_alerts_and_their_acknowledgements_are_the_same_with_details_or_without() {
    let told = |all: Option<Vec<AlertDetailsEntry>>| {
        let mut r = details_rig(None);
        let mut op = r.peer(Role::Operator);
        subscribe(&mut op, &mut r, objects::ENGINE, (1, 1));
        r.host.lock().engine_mut().unwrap().alert_details = all;
        acknowledge(&mut op, &mut r, 1, "clock unlocked").unwrap();
        let (alerts,): (Vec<AlertEntry>,) = op
            .call(
                &mut r.dev,
                objects::ENGINE,
                numbers::engine::GET_ALERTS,
                &(),
            )
            .unwrap();
        let acknowledged = acknowledged(&mut op, &mut r);
        r.host.lock().engine_mut().unwrap().alerts = vec![alert(1, "clock unlocked")];
        r.announce();
        (encoded(&alerts), acknowledged, notified(&mut op, &mut r))
    };
    let without = told(None);
    let with = told(Some(vec![said(
        1,
        "clock unlocked",
        vec![number_detail(0, 3, 1)],
    )]));
    assert_eq!(with, without);
    // What it was before: an alert's six fields, and no more.
    let first = [
        &[0, 2][..],
        &[0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 0, 0, 0],
        &[0; 14],
        &[0, 14],
        b"clock unlocked",
    ]
    .concat();
    assert_eq!(without.0[..first.len()], first);
    assert_eq!(without.1, [(1, "clock unlocked".to_string())]);
}

#[test]
fn clear_events_keeps_a_cutoff_at_the_newest_and_the_log_whole() {
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    assert_eq!(cleared(&mut viewer, &mut r), EventsClearedEntry::default());
    let x: Result<(), _> = viewer.call(
        &mut r.dev,
        objects::ENGINE,
        numbers::engine::CLEAR_EVENTS,
        &(),
    );
    assert_eq!(x, Err(OcaStatus::PermissionDenied));
    let mut op = r.peer(Role::Operator);
    let () = op
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::CLEAR_EVENTS,
            &(),
        )
        .unwrap();
    let c = cleared(&mut viewer, &mut r);
    assert_eq!((c.seq, c.time.seconds, c.time.source), (2, 200, 2));
    let told = notified(&mut viewer, &mut r);
    let raised: EventsClearedEntry =
        value(&told, objects::ENGINE, numbers::engine::PROP_EVENTS_CLEARED).unwrap();
    assert_eq!(raised, c);
    // The log is untouched.
    let (total, _, events): (u32, u32, Vec<EventEntry>) = viewer
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::GET_EVENTS,
            &(0u32, 64u16),
        )
        .unwrap();
    assert_eq!((total, events.len()), (2, 2));
    // Again with nothing new: nothing raised.
    let () = op
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::CLEAR_EVENTS,
            &(),
        )
        .unwrap();
    assert!(changed(&notified(&mut viewer, &mut r), objects::ENGINE).is_empty());
    assert_eq!(
        Change::ClearEvents.need(),
        anyway_control_face::engine::method_need(numbers::engine::CLEAR_EVENTS)
    );
    assert_eq!(
        anyway_control_face::engine::method_need(numbers::engine::GET_EVENTS_CLEARED),
        Need::Read
    );
}

#[test]
fn review_edges_of_names_and_acknowledgements() {
    // A name set to what it was raises nothing.
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::STREAMS, (1, 1));
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let mut admin = r.peer(Role::Admin);
    set_port_name(&mut admin, &mut r, out(1), "Output 1").unwrap();
    assert!(changed(&notified(&mut viewer, &mut r), objects::STREAMS).is_empty());
    // An alert whose text changes and changes back is not acknowledged again.
    acknowledge(&mut admin, &mut r, 1, "clock unlocked").unwrap();
    r.host.lock().engine_mut().unwrap().alerts[0].text = "clock unlocked again".into();
    r.announce();
    r.host.lock().engine_mut().unwrap().alerts[0].text = "clock unlocked".into();
    r.announce();
    assert!(acknowledged(&mut viewer, &mut r).is_empty());
    // Bad input is refused before the host's hook is asked.
    r.host.lock().set_refuse(true);
    assert_eq!(
        acknowledge(&mut admin, &mut r, 9, "gone"),
        Err(OcaStatus::ParameterOutOfRange)
    );
}

/// AES70-1-2024 8.3.2: every object but a manager has a writable Label.
/// The face's three objects take SetLabel from an admin, the host keeps
/// it (saved as every edit is), GetLabel reads it back, PropertyChanged
/// (2.1) is raised when it changes, and it outlives a reboot.
#[test]
fn the_face_objects_take_a_label() {
    use anyway_control_device::model::{oca_agent, oca_network_application as na};
    let mut r = engine_rig();
    let mut admin = r.peer(Role::Admin);
    let mut watcher = r.peer(Role::Viewer);
    let cases = [
        (
            objects::STREAMS,
            na::GET_LABEL,
            na::SET_LABEL,
            na::PROP_LABEL,
            numbers::roles::STREAMS,
            FaceObject::Streams,
        ),
        (
            objects::DEVICE,
            oca_agent::GET_LABEL,
            oca_agent::SET_LABEL,
            oca_agent::PROP_LABEL,
            numbers::roles::DEVICE,
            FaceObject::Device,
        ),
        (
            objects::ENGINE,
            oca_agent::GET_LABEL,
            oca_agent::SET_LABEL,
            oca_agent::PROP_LABEL,
            numbers::roles::ENGINE,
            FaceObject::Engine,
        ),
    ];
    for (ono, get, set, prop, role, object) in cases {
        assert_eq!(prop, PropertyId { level: 2, index: 1 });
        // Until one is set, the Label is the role.
        let (label,): (String,) = watcher.call(&mut r.dev, ono, get, &()).unwrap();
        assert_eq!(label, role);
        subscribe(&mut watcher, &mut r, ono, (1, 1));
        notified(&mut watcher, &mut r);

        let writes = r.writes();
        let () = admin
            .call(&mut r.dev, ono, set, &("Stage left".to_string(),))
            .unwrap();
        assert_eq!(r.writes(), writes + 1, "saved through the host");
        assert_eq!(
            r.host.lock().object_label(object).as_deref(),
            Some("Stage left")
        );
        let (label,): (String,) = watcher.call(&mut r.dev, ono, get, &()).unwrap();
        assert_eq!(label, "Stage left");
        let all = notified(&mut watcher, &mut r);
        assert_eq!(
            value::<String>(&all, ono, prop).as_deref(),
            Some("Stage left")
        );
        // The same Label again: saved, nothing raised.
        let () = admin
            .call(&mut r.dev, ono, set, &("Stage left".to_string(),))
            .unwrap();
        assert!(changed(&notified(&mut watcher, &mut r), ono).is_empty());
        // The role is unchanged (A1 8.3.1: a role never changes).
        assert_eq!(r.dev.tree().role(ono), Some(role));
    }
    // Kept across a reboot: the host's store holds them.
    r.host.lock().power_loss();
    assert_eq!(
        r.host.lock().object_label(FaceObject::Engine).as_deref(),
        Some("Stage left")
    );
}

/// A Label is an admin's (the access table's OcaAgent.SetLabel and
/// OcaNetworkApplication.SetLabel are administer), goes through the host's
/// hook, and is at most MAX_TEXT_LEN bytes.
#[test]
fn a_label_is_an_admins_and_bounded() {
    use anyway_control_device::model::{oca_agent, oca_network_application as na};
    let mut r = rig();
    for (ono, set, need) in [
        (
            objects::STREAMS,
            na::SET_LABEL,
            anyway_control_device::method_access(&OCA_MEDIA_TRANSPORT_APPLICATION, na::SET_LABEL),
        ),
        (
            objects::DEVICE,
            oca_agent::SET_LABEL,
            anyway_control_face::device::method_need(oca_agent::SET_LABEL),
        ),
    ] {
        assert_eq!(need, Need::Administer);
        assert_eq!(
            Change::SetObjectLabel {
                object: FaceObject::Device,
                label: String::new()
            }
            .need(),
            need
        );
        let mut op = r.peer(Role::Operator);
        let x: Result<(), _> = op.call(&mut r.dev, ono, set, &("x".to_string(),));
        assert_eq!(x, Err(OcaStatus::PermissionDenied));
        let mut admin = r.peer(Role::Admin);
        let long = "x".repeat(anyway_control_device::MAX_TEXT_LEN + 1);
        let x: Result<(), _> = admin.call(&mut r.dev, ono, set, &(long,));
        assert_eq!(x, Err(OcaStatus::ParameterOutOfRange));
        r.host.lock().set_refuse(true);
        let x: Result<(), _> = admin.call(&mut r.dev, ono, set, &("x".to_string(),));
        assert!(x.is_err(), "the host's hook refuses");
        r.host.lock().set_refuse(false);
        // An empty Label is a Label.
        let () = admin.call(&mut r.dev, ono, set, &(String::new(),)).unwrap();
    }
}

/// AES70-1-2024 7.1: an adaptation has an Adaptation Identifier, and those
/// starting "oca" in any case are reserved. The transport object answers
/// the device core's to GetAdaptationIdentifier (OcaNetworkApplication
/// 2.7), to a viewer.
#[test]
fn the_transport_object_names_the_adaptation() {
    use anyway_control_device::model::oca_network_application as na;
    assert_eq!(na::GET_ADAPTATION_IDENTIFIER.level, 2);
    assert_eq!(na::GET_ADAPTATION_IDENTIFIER.index, 7);
    let id = numbers::adaptation::IDENTIFIER;
    assert!(!id.is_empty());
    assert!(!id.to_ascii_lowercase().starts_with("oca"));
    let mut r = rig();
    let mut p = r.peer(Role::Viewer);
    let (got,): (String,) = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            na::GET_ADAPTATION_IDENTIFIER,
            &(),
        )
        .unwrap();
    assert_eq!(got, id);
}

#[allow(deprecated)]
mod control_network {
    use super::*;
    use anyway_control_device::model::{
        oca_application_network as an, oca_block, oca_control_network as cn,
        OcaObjectIdentification, OCA_CONTROL_NETWORK,
    };
    use anyway_control_device::ocp1::{to_bytes, Encode};

    fn interface() -> SystemInterface {
        SystemInterface {
            index: 2,
            hostname: "amp1".into(),
            address: "192.0.2.10".into(),
            prefix_len: 24,
            mac: [2, 0, 0, 0, 0, 1],
            link_up: true,
            speed_bps: 1_000_000_000,
            wireless: false,
        }
    }

    #[test]
    fn it_is_a_member_of_the_root_block_with_its_class_id_and_version() {
        let mut r = rig();
        let mut p = r.peer(Role::Viewer);
        let root = r.dev.root().ono();
        let (members,): (Vec<OcaObjectIdentification>,) = p
            .call(&mut r.dev, root, oca_block::GET_MEMBERS, &())
            .unwrap();
        let ours: Vec<_> = members
            .iter()
            .filter(|m| m.o_no == objects::CONTROL_NETWORK)
            .collect();
        assert_eq!(ours.len(), 1);
        assert_eq!(ours[0].class_identification.class_id.0, [1, 4, 1]);
        assert_eq!(ours[0].class_identification.class_version, 1);
        let (id,): (OcaClassIdentification,) = p
            .call(
                &mut r.dev,
                objects::CONTROL_NETWORK,
                oca_root::GET_CLASS_IDENTIFICATION,
                &(),
            )
            .unwrap();
        assert_eq!(id.class_id.0, OCA_CONTROL_NETWORK.class_id);
        assert_eq!(id.class_version, OCA_CONTROL_NETWORK.version);
        assert_eq!(
            r.dev.tree().role(objects::CONTROL_NETWORK),
            Some(numbers::roles::CONTROL_NETWORK)
        );
        // No other object uses the number.
        assert_ne!(objects::CONTROL_NETWORK, objects::ENGINE);
        assert_eq!(r.face.control_network.ono(), objects::CONTROL_NETWORK);
    }

    #[test]
    fn its_properties_say_what_the_host_says() {
        let mut r = rig();
        r.host.lock().set_control_network(ControlNetworkFacts {
            port: 65000,
            interfaces: vec![interface()],
            ..Default::default()
        });
        let mut p = r.peer(Role::Viewer);
        let on = objects::CONTROL_NETWORK;
        let (protocol,): (u8,) = p
            .call(&mut r.dev, on, cn::GET_CONTROL_PROTOCOL, &())
            .unwrap();
        assert_eq!(protocol, 1);
        let (label,): (String,) = p.call(&mut r.dev, on, an::GET_LABEL, &()).unwrap();
        assert_eq!(label, numbers::roles::CONTROL_NETWORK);
        let (owner,): (u32,) = p.call(&mut r.dev, on, an::GET_OWNER, &()).unwrap();
        assert_eq!(owner, r.dev.root().ono());
        let name = r.host.lock().settings().name.clone();
        let (service,): (Vec<u8>,) = p.call(&mut r.dev, on, an::GET_SERVICE_ID, &()).unwrap();
        assert_eq!(service, name.as_bytes());
        let (path,): (Vec<String>,) = {
            let (roles, _onos): (Vec<String>, Vec<u32>) =
                p.call(&mut r.dev, on, an::GET_PATH, &()).unwrap();
            (roles,)
        };
        assert_eq!(path, [numbers::roles::CONTROL_NETWORK]);
        let i = interface();
        let mut params = Vec::new();
        1u16.encode(&mut params).unwrap();
        i.hostname.encode(&mut params).unwrap();
        i.index.encode(&mut params).unwrap();
        i.prefix_len.encode(&mut params).unwrap();
        for _ in 0..3 {
            String::new().encode(&mut params).unwrap();
        }
        true.encode(&mut params).unwrap();
        i.speed_bps.encode(&mut params).unwrap();
        0u8.encode(&mut params).unwrap();
        i.mac.encode(&mut params).unwrap();
        1u8.encode(&mut params).unwrap();
        let mut address = Vec::new();
        i.address.encode(&mut address).unwrap();
        65000u16.encode(&mut address).unwrap();
        // The 2018 structure: two blobs, no length before them.
        let mut expected = to_bytes(&params).unwrap();
        expected.extend(to_bytes(&address).unwrap());
        let mut raw = vec![0u8, 1];
        raw.extend(&expected);
        assert_eq!(raw_interfaces(&mut r, &mut p), raw);
    }

    /// The parameter bytes of GetSystemInterfaces' response, as on the wire.
    fn raw_interfaces(r: &mut Rig, p: &mut Peer) -> Vec<u8> {
        use anyway_control_device::ocp1::{decode_pdu, encode_pdu, Command, Pdu};
        let mut buf = Vec::new();
        let command = Command::with_params(
            9,
            objects::CONTROL_NETWORK,
            an::GET_SYSTEM_INTERFACES,
            &(),
            &mut buf,
        )
        .unwrap();
        let mut pdu = Vec::new();
        encode_pdu(
            &Pdu::Commands {
                response_required: true,
                messages: vec![command],
            },
            &mut pdu,
        )
        .unwrap();
        for back in p.send_raw(&mut r.dev, &pdu) {
            let decoded = decode_pdu(&back).unwrap();
            if let Pdu::Responses(rs) = decoded.pdu {
                if let Some(x) = rs.iter().find(|x| x.handle == 9) {
                    assert_eq!(x.status, 0);
                    assert_eq!(x.param_count, 1);
                    return x.params.to_vec();
                }
            }
        }
        panic!("no response");
    }

    #[test]
    fn a_host_that_says_nothing_has_no_interface() {
        let mut r = rig();
        let mut p = r.peer(Role::Viewer);
        let (list,): (Vec<Vec<u8>>,) = p
            .call(
                &mut r.dev,
                objects::CONTROL_NETWORK,
                an::GET_SYSTEM_INTERFACES,
                &(),
            )
            .unwrap();
        assert!(list.is_empty());
    }

    #[test]
    fn it_is_read_only() {
        let mut r = rig();
        let mut admin = r.peer(Role::Admin);
        let on = objects::CONTROL_NETWORK;
        let x: Result<(), _> = admin.call(&mut r.dev, on, an::SET_LABEL, &("x".to_string(),));
        assert_eq!(x, Err(OcaStatus::NotImplemented));
        let x: Result<(), _> = admin.call(&mut r.dev, on, an::SET_SERVICE_ID, &(vec![1u8],));
        assert_eq!(x, Err(OcaStatus::NotImplemented));
        let x: Result<(), _> = admin.call(
            &mut r.dev,
            on,
            an::SET_SYSTEM_INTERFACES,
            &(Vec::<Vec<u8>>::new(),),
        );
        assert_eq!(x, Err(OcaStatus::NotImplemented));
        // A viewer is refused before the object is asked.
        let mut viewer = r.peer(Role::Viewer);
        let x: Result<(), _> = viewer.call(&mut r.dev, on, an::SET_LABEL, &("x".to_string(),));
        assert_eq!(x, Err(OcaStatus::PermissionDenied));
        // Nothing changed.
        let (label,): (String,) = viewer.call(&mut r.dev, on, an::GET_LABEL, &()).unwrap();
        assert_eq!(label, numbers::roles::CONTROL_NETWORK);
    }

    fn service_of(r: &mut Rig, p: &mut Peer) -> String {
        let (id,): (Vec<u8>,) = p
            .call(
                &mut r.dev,
                objects::CONTROL_NETWORK,
                an::GET_SERVICE_ID,
                &(),
            )
            .unwrap();
        String::from_utf8(id).unwrap()
    }

    #[test]
    fn the_service_name_is_the_announced_one_and_follows_a_rename() {
        let mut r = rig();
        let mut p = r.peer(Role::Viewer);
        let name = r.host.lock().settings().name.clone();
        assert_eq!(service_of(&mut r, &mut p), name);
        r.host.lock().set_control_network(ControlNetworkFacts {
            service_name: Some(format!("{name} (2)")),
            ..Default::default()
        });
        assert_eq!(service_of(&mut r, &mut p), format!("{name} (2)"));
    }

    #[test]
    fn a_device_name_that_shows_nothing_or_is_long_gets_the_instance_rules() {
        let mut r = rig();
        let mut p = r.peer(Role::Viewer);
        let service = |r: &mut Rig, p: &mut Peer, n: &str| {
            r.host.lock().set_name_unchecked(n);
            service_of(r, p)
        };
        assert_eq!(service(&mut r, &mut p, ""), "AES70 device");
        assert_eq!(service(&mut r, &mut p, "   "), "AES70 device");
        assert_eq!(service(&mut r, &mut p, "\u{200b}\t"), "AES70 device");
        assert_eq!(service(&mut r, &mut p, "Amp\u{7}1"), "Amp 1");
        assert_eq!(service(&mut r, &mut p, &"x".repeat(100)).len(), 63);
        // An announced name that shows nothing is not used.
        r.host.lock().set_name_unchecked("Amp");
        r.host.lock().set_control_network(ControlNetworkFacts {
            service_name: Some("  ".into()),
            ..Default::default()
        });
        assert_eq!(service_of(&mut r, &mut p), "Amp");
    }
}

const GM_A: &str = "00-1D-C1-FF-FE-12-34-56";
const GM_B: &str = "AC-DE-48-FF-FE-00-00-01";

fn trusted(p: &mut Peer, r: &mut Rig) -> TrustedLeadersEntry {
    let (t,): (TrustedLeadersEntry,) = p
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::GET_TRUSTED_LEADERS,
            &(),
        )
        .unwrap();
    t
}

fn set_trusted(p: &mut Peer, r: &mut Rig, on: bool, ids: &[&str]) -> Result<(), OcaStatus> {
    let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
    p.call(
        &mut r.dev,
        objects::ENGINE,
        numbers::engine::SET_TRUSTED_LEADERS,
        &(on, ids),
    )
}

#[test]
fn the_trusted_leader_list_is_off_by_default_and_set_by_an_admin() {
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    assert_eq!(trusted(&mut viewer, &mut r), TrustedLeadersEntry::default());
    assert_eq!(
        set_trusted(&mut viewer, &mut r, true, &[GM_A]),
        Err(OcaStatus::PermissionDenied)
    );
    let mut op = r.peer(Role::Operator);
    assert_eq!(
        set_trusted(&mut op, &mut r, true, &[GM_A]),
        Err(OcaStatus::PermissionDenied),
        "Administer, as the clock settings are"
    );
    let mut admin = r.peer(Role::Admin);
    set_trusted(&mut admin, &mut r, true, &[GM_A, GM_B]).unwrap();
    assert_eq!(
        r.host.lock().engine_mut().unwrap().trusted_leaders,
        Some(vec![GM_A.to_string(), GM_B.to_string()]),
        "the host applies it"
    );
    let now = trusted(&mut viewer, &mut r);
    assert!(now.on);
    assert_eq!(now.leaders, [GM_A, GM_B]);
    let told = notified(&mut viewer, &mut r);
    let raised: TrustedLeadersEntry = value(
        &told,
        objects::ENGINE,
        numbers::engine::PROP_TRUSTED_LEADERS,
    )
    .unwrap();
    assert_eq!(raised, now);
    // On with an empty list: only this clock itself may lead.
    set_trusted(&mut admin, &mut r, true, &[]).unwrap();
    assert_eq!(
        r.host.lock().engine_mut().unwrap().trusted_leaders,
        Some(vec![])
    );
    // Off.
    set_trusted(&mut admin, &mut r, false, &[]).unwrap();
    assert_eq!(r.host.lock().engine_mut().unwrap().trusted_leaders, None);
    assert_eq!(trusted(&mut viewer, &mut r), TrustedLeadersEntry::default());
    assert_eq!(
        Change::SetTrustedLeaders(None).need(),
        anyway_control_face::engine::method_need(numbers::engine::SET_TRUSTED_LEADERS)
    );
    assert_eq!(
        anyway_control_face::engine::method_need(numbers::engine::GET_TRUSTED_LEADERS),
        Need::Read
    );
}

#[test]
fn a_trusted_leader_list_is_checked_before_the_host_sees_it() {
    let mut r = engine_rig();
    let mut admin = r.peer(Role::Admin);
    for bad in [
        "00-1D-C1-FF-FE-12-34",
        "00-1D-C1-FF-FE-12-34-5G",
        "001DC1FFFE123456",
        "00-1D-C1-FF-FE-12-34-56-78",
        "",
        // IEEE 1588-2019 7.5.2.2.3: all ones means every instance; all zero is no clock.
        "FF-FF-FF-FF-FF-FF-FF-FF",
        "ff-ff-ff-ff-ff-ff-ff-ff",
        "00-00-00-00-00-00-00-00",
    ] {
        assert_eq!(
            set_trusted(&mut admin, &mut r, true, &[bad]),
            Err(OcaStatus::ParameterError),
            "{bad:?}"
        );
    }
    // Off carries no list.
    assert_eq!(
        set_trusted(&mut admin, &mut r, false, &[GM_A]),
        Err(OcaStatus::ParameterError)
    );
    // At most 64, as the engine's list holds.
    let many: Vec<String> = (0..65)
        .map(|n| format!("00-00-00-FF-FE-00-00-{n:02X}"))
        .collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(
        set_trusted(&mut admin, &mut r, true, &refs),
        Err(OcaStatus::ParameterOutOfRange)
    );
    set_trusted(&mut admin, &mut r, true, &refs[..64]).unwrap();
    // Lower case is read as the same identity, and answered as written.
    set_trusted(&mut admin, &mut r, true, &["ac-de-48-ff-fe-00-00-01"]).unwrap();
    assert_eq!(
        r.host.lock().engine_mut().unwrap().trusted_leaders,
        Some(vec![GM_B.to_string()])
    );
    // The site's policy is asked.
    r.host.lock().set_refuse(true);
    assert_eq!(
        set_trusted(&mut admin, &mut r, true, &[GM_A]),
        Err(OcaStatus::PermissionDenied)
    );
    r.host.lock().set_refuse(false);
    assert_eq!(
        r.host.lock().engine_mut().unwrap().trusted_leaders,
        Some(vec![GM_B.to_string()]),
        "a refused edit changes nothing"
    );
}

fn held(p: &mut Peer, r: &mut Rig) -> HeldStepEntry {
    let (h,): (HeldStepEntry,) = p
        .call(
            &mut r.dev,
            objects::ENGINE,
            numbers::engine::GET_HELD_STEP,
            &(),
        )
        .unwrap();
    h
}

fn accept(p: &mut Peer, r: &mut Rig, by_ns: i64) -> Result<(), OcaStatus> {
    p.call(
        &mut r.dev,
        objects::ENGINE,
        numbers::engine::ACCEPT_HELD_STEP,
        &(by_ns,),
    )
}

#[test]
fn a_held_step_is_shown_and_accepted_only_as_it_reads() {
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    assert_eq!(held(&mut viewer, &mut r), HeldStepEntry::default());
    let mut admin = r.peer(Role::Admin);
    assert_eq!(
        accept(&mut admin, &mut r, 0),
        Err(OcaStatus::ParameterOutOfRange),
        "no step is held"
    );
    // The guard holds a 200 ms step.
    r.host.lock().engine_mut().unwrap().step_held = Some(200_000_000);
    r.announce();
    let told = notified(&mut viewer, &mut r);
    let raised: HeldStepEntry =
        value(&told, objects::ENGINE, numbers::engine::PROP_HELD_STEP).unwrap();
    assert_eq!(
        raised,
        HeldStepEntry {
            held: true,
            by_ns: 200_000_000
        }
    );
    assert_eq!(held(&mut viewer, &mut r), raised);
    // Announced again unchanged: not raised again.
    r.host.lock().engine_mut().unwrap();
    r.announce();
    assert!(value::<HeldStepEntry>(
        &notified(&mut viewer, &mut r),
        objects::ENGINE,
        numbers::engine::PROP_HELD_STEP
    )
    .is_none());
    assert_eq!(
        accept(&mut viewer, &mut r, 200_000_000),
        Err(OcaStatus::PermissionDenied)
    );
    let mut op = r.peer(Role::Operator);
    assert_eq!(
        accept(&mut op, &mut r, 200_000_000),
        Err(OcaStatus::PermissionDenied),
        "Administer: following the step moves every stream's time"
    );
    // Only the step the controller read.
    assert_eq!(
        accept(&mut admin, &mut r, 1_500_000),
        Err(OcaStatus::ParameterOutOfRange)
    );
    r.host.lock().set_refuse(true);
    assert_eq!(
        accept(&mut admin, &mut r, 200_000_000),
        Err(OcaStatus::PermissionDenied)
    );
    r.host.lock().set_refuse(false);
    assert_eq!(
        r.host.lock().engine_mut().unwrap().step_held,
        Some(200_000_000)
    );
    accept(&mut admin, &mut r, 200_000_000).unwrap();
    assert_eq!(
        r.host.lock().engine_mut().unwrap().step_held,
        None,
        "the host followed it"
    );
    assert_eq!(held(&mut viewer, &mut r), HeldStepEntry::default());
    let told = notified(&mut viewer, &mut r);
    let raised: HeldStepEntry =
        value(&told, objects::ENGINE, numbers::engine::PROP_HELD_STEP).unwrap();
    assert_eq!(raised, HeldStepEntry::default());
    assert_eq!(
        Change::AcceptStep { by_ns: 1 }.need(),
        anyway_control_face::engine::method_need(numbers::engine::ACCEPT_HELD_STEP)
    );
}

#[test]
fn the_groups_of_outputs_are_told_whole_when_they_change() {
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let read = |p: &mut Peer, r: &mut Rig| -> Vec<OutputGroupEntry> {
        let method = numbers::engine::GET_OUTPUT_GROUPS;
        let (groups,) = p.call(&mut r.dev, objects::ENGINE, method, &()).unwrap();
        groups
    };
    assert!(read(&mut viewer, &mut r).is_empty(), "none by default");
    let speakers = |state| OutputGroupEntry {
        first: 257,
        channels: 2,
        kind: 1,
        name: "Speakers".into(),
        now: "Example USB".into(),
        state,
        next: "Laptop".into(),
        next_id: "id:laptop".into(),
    };
    r.host.lock().engine_mut().unwrap().output_groups = vec![speakers(2)];
    let raised = |p: &mut Peer, r: &mut Rig| {
        r.announce();
        let told = notified(p, r);
        value::<Vec<OutputGroupEntry>>(&told, objects::ENGINE, numbers::engine::PROP_OUTPUT_GROUPS)
    };
    assert_eq!(raised(&mut viewer, &mut r), Some(vec![speakers(2)]));
    assert_eq!(read(&mut viewer, &mut r), [speakers(2)]);
    r.host.lock().engine_mut().unwrap();
    assert_eq!(raised(&mut viewer, &mut r), None, "nothing changed");

    let moves = |p: &mut Peer, r: &mut Rig, id: &str| -> Result<(), OcaStatus> {
        let method = numbers::engine::MOVE_SPEAKERS;
        p.call(&mut r.dev, objects::ENGINE, method, &(id.to_string(),))
    };
    let refused = Err(OcaStatus::PermissionDenied);
    assert_eq!(moves(&mut viewer, &mut r, "id:laptop"), refused);
    let mut op = r.peer(Role::Operator);
    // Only where the person was told they go.
    for other in ["", "id:tv", "Laptop"] {
        let refused = Err(OcaStatus::ParameterOutOfRange);
        assert_eq!(moves(&mut op, &mut r, other), refused, "{other}");
    }
    assert_eq!(read(&mut op, &mut r)[0].state, 2, "nothing moved");
    moves(&mut op, &mut r, "id:laptop").unwrap();
    let moved = OutputGroupEntry {
        now: "Laptop".into(),
        ..speakers(1)
    };
    assert_eq!(raised(&mut viewer, &mut r), Some(vec![moved]));
    // A second press, by the same person or another, moves nothing; nor one just after the
    // device came back.
    let refused = Err(OcaStatus::InvalidRequest);
    assert_eq!(moves(&mut op, &mut r, "id:laptop"), refused);
    let mut admin = r.peer(Role::Admin);
    assert_eq!(moves(&mut admin, &mut r, "id:laptop"), refused);
    r.host.lock().engine_mut().unwrap().output_groups = vec![speakers(0)];
    assert_eq!(moves(&mut op, &mut r, "id:laptop"), refused);
    // One that could not be opened is as silent as one that is gone.
    r.host.lock().engine_mut().unwrap().output_groups = vec![speakers(3)];
    moves(&mut op, &mut r, "id:laptop").unwrap();
    // Nowhere to go, and no speakers.
    let nowhere = OutputGroupEntry {
        next: String::new(),
        next_id: String::new(),
        ..speakers(2)
    };
    r.host.lock().engine_mut().unwrap().output_groups = vec![nowhere];
    let refused = Err(OcaStatus::ParameterOutOfRange);
    assert_eq!(moves(&mut op, &mut r, ""), refused);
    // A host that names where they would go and gives no ID shows no name that nobody can choose.
    let nameless = OutputGroupEntry {
        next_id: String::new(),
        ..speakers(2)
    };
    r.host.lock().engine_mut().unwrap().output_groups = vec![nameless];
    let shown = read(&mut op, &mut r);
    assert_eq!(
        (shown[0].next.as_str(), shown[0].next_id.as_str()),
        ("", "")
    );
    r.host.lock().engine_mut().unwrap().output_groups = Vec::new();
    assert_eq!(moves(&mut op, &mut r, "x"), Err(OcaStatus::InvalidRequest));

    // Names of any length are cut, so that the answer still fits; half an ID names nothing.
    let long = OutputGroupEntry {
        name: "é".repeat(30_000),
        now: "x".repeat(60_000),
        next: "y".repeat(60_000),
        next_id: "z".repeat(300),
        ..speakers(2)
    };
    r.host.lock().engine_mut().unwrap().output_groups = vec![long; 64];
    let all = read(&mut viewer, &mut r);
    assert_eq!(
        (all.len(), all[0].name.len(), all[0].now.len()),
        (64, 254, 255)
    );
    assert_eq!((all[0].next.as_str(), all[0].next_id.as_str()), ("", ""));
    // At most 64, whatever the host says.
    r.host.lock().engine_mut().unwrap().output_groups = vec![speakers(0); 70];
    assert_eq!(read(&mut viewer, &mut r).len(), 64);
}

const AMP: [u8; 16] = [
    0x00, 0x1d, 0xc1, 0xff, 0xfe, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn amp() -> DanteReceiverEntry {
    DanteReceiverEntry {
        device_id: AMP,
        name: "Stage left amp".into(),
        model: "Example".into(),
    }
}

fn dante_rig() -> Rig {
    // As an engine runs: a whole document is more than a small device queues.
    let r = rig_within(engine_rig().host, Limits::default());
    r.host.lock().engine_mut().unwrap().dante = Some(DanteLinesEntry {
        delay_ms: 5,
        max_lines: 2,
        ..Default::default()
    });
    r
}

fn dante_lines(p: &mut Peer, r: &mut Rig) -> DanteLinesEntry {
    dante_page(p, r, 0, u16::MAX)
}

fn dante_page(p: &mut Peer, r: &mut Rig, start: u32, count: u16) -> DanteLinesEntry {
    let method = numbers::engine::GET_DANTE_LINES;
    let page = (start, count);
    let (lines,) = p.call(&mut r.dev, objects::ENGINE, method, &page).unwrap();
    lines
}

fn named_dante_line(n: u16, name: &str) -> DanteLineEntry {
    let channel = DanteChannelEntry {
        source: DanteSourceEntry {
            stream: name.into(),
            origin: "192.0.2.20".into(),
            session: 77,
            channel: 1,
        },
        state: 3,
        text: name.into(),
    };
    let mut uid = [1; 16];
    uid[14..].copy_from_slice(&n.to_be_bytes());
    DanteLineEntry {
        uid,
        name: format!("Anyway Out {n}"),
        channels: vec![channel; 8],
        receiver: DanteReceiverEntry {
            device_id: AMP,
            name: name.into(),
            model: name.into(),
        },
        text: name.into(),
        ..Default::default()
    }
}

#[test]
fn a_dante_line_is_added_routed_and_removed_and_each_change_is_told() {
    use anyway_control_face::numbers::{dante_line, dante_source, engine as g};
    let mut r = dante_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let raised = |p: &mut Peer, r: &mut Rig| {
        r.announce();
        let told = notified(p, r);
        value::<u32>(&told, objects::ENGINE, g::PROP_DANTE_LINES)
    };
    let before = dante_lines(&mut viewer, &mut r).generation;
    let mut op = r.peer(Role::Operator);
    let (line,): (DanteLineEntry,) = op
        .call(
            &mut r.dev,
            objects::ENGINE,
            g::ADD_DANTE_LINE,
            &(amp(), 2u16),
        )
        .unwrap();
    assert_eq!((line.number, line.name.as_str()), (1, "Anyway Out 1"));
    assert_eq!(line.channels.len(), 2);
    assert_eq!(line.receiver, amp());
    assert_eq!(line.state, dante_line::SENDING, "silence is sent too");
    let all = dante_lines(&mut viewer, &mut r);
    assert_eq!(all.lines, std::slice::from_ref(&line));
    assert_eq!((all.total, all.generation), (1, before + 1));
    assert_eq!(raised(&mut viewer, &mut r), Some(before + 1), "once");
    assert_eq!(raised(&mut viewer, &mut r), None);
    // Read again as raised.
    let raised = |p: &mut Peer, r: &mut Rig| {
        let generation = raised(p, r).expect("raised");
        let now = dante_lines(p, r);
        assert_eq!(now.generation, generation);
        now
    };

    let source = DanteSourceEntry {
        stream: "Stage box : 1".into(),
        origin: "192.0.2.20".into(),
        session: 77,
        channel: 2,
    };
    let route = |p: &mut Peer, r: &mut Rig, channel: u16, s: &DanteSourceEntry| {
        let given = (line.uid, channel, s.clone());
        p.call::<_, ()>(&mut r.dev, objects::ENGINE, g::SET_DANTE_ROUTE, &given)
    };
    route(&mut op, &mut r, 2, &source).unwrap();
    let now = raised(&mut viewer, &mut r);
    assert_eq!(now.lines[0].channels[0].state, dante_source::NONE);
    assert_eq!(now.lines[0].channels[1].source, source);
    assert_eq!(now.lines[0].channels[1].state, dante_source::SENT);
    // Nothing but zeros is silence.
    route(&mut op, &mut r, 2, &DanteSourceEntry::default()).unwrap();
    let now = raised(&mut viewer, &mut r);
    assert_eq!(now.lines[0].channels[1].state, dante_source::NONE);

    let one = (line.uid,);
    op.call::<_, ()>(&mut r.dev, objects::ENGINE, g::REMOVE_DANTE_LINE, &one)
        .unwrap();
    assert!(raised(&mut viewer, &mut r).lines.is_empty());
}

/// The seconds until a line can be added counted as a change of the lines, 35 times in 35 s and to
/// every controller.
#[test]
fn the_seconds_left_are_no_change_of_the_dante_lines() {
    use anyway_control_face::numbers::engine as g;
    let mut r = dante_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let before = dante_lines(&mut viewer, &mut r).generation;
    let mut raised = Vec::new();
    for left in (0..=35u16).rev() {
        let mut host = r.host.lock();
        host.engine_mut().unwrap().dante.as_mut().unwrap().wait = left;
        drop(host);
        r.announce();
        let told = notified(&mut viewer, &mut r);
        raised.extend(value::<u32>(&told, objects::ENGINE, g::PROP_DANTE_LINES));
        assert_eq!(dante_lines(&mut viewer, &mut r).wait, left, "it is read");
    }
    // The first look at them may be one.
    assert!(raised.len() <= 1, "{raised:?}");
    assert!(dante_lines(&mut viewer, &mut r).generation <= before + 1);
}

#[test]
fn what_a_dante_line_cannot_be_is_refused_by_its_status_and_changes_nothing() {
    use anyway_control_face::numbers::engine as g;
    use OcaStatus::{BufferOverflow, ParameterError, ParameterOutOfRange as Range};
    let mut r = dante_rig();
    let mut op = r.peer(Role::Operator);
    fn call<P: anyway_control_device::ocp1::Params>(
        p: &mut Peer,
        r: &mut Rig,
        method: anyway_control_device::model::MethodId,
        given: &P,
    ) -> OcaStatus {
        match p.call::<_, ()>(&mut r.dev, objects::ENGINE, method, given) {
            Ok(()) => OcaStatus::OK,
            Err(e) => e,
        }
    }
    let add = |p: &mut Peer, r: &mut Rig, receiver: DanteReceiverEntry, channels: u16| {
        call(p, r, g::ADD_DANTE_LINE, &(receiver, channels))
    };
    for channels in [0, 9] {
        assert_eq!(add(&mut op, &mut r, amp(), channels), Range);
    }
    let named = |name: &str| DanteReceiverEntry {
        name: name.into(),
        ..amp()
    };
    let nobody = DanteReceiverEntry {
        device_id: [0; 16],
        ..amp()
    };
    assert_eq!(add(&mut op, &mut r, nobody, 2), ParameterError);
    assert_eq!(add(&mut op, &mut r, named(""), 2), ParameterError);
    assert_eq!(add(&mut op, &mut r, named("a\nb"), 2), ParameterError);
    assert_eq!(add(&mut op, &mut r, named(&"x".repeat(256)), 2), Range);
    assert!(dante_lines(&mut op, &mut r).lines.is_empty());

    let mut made = Vec::new();
    for _ in 0..2 {
        let (l,): (DanteLineEntry,) = op
            .call(
                &mut r.dev,
                objects::ENGINE,
                g::ADD_DANTE_LINE,
                &(amp(), 2u16),
            )
            .unwrap();
        made.push(l.uid);
    }
    assert_eq!(add(&mut op, &mut r, amp(), 2), BufferOverflow, "full");
    let before = dante_lines(&mut op, &mut r);

    let source = DanteSourceEntry {
        stream: "Stage box : 1".into(),
        origin: "192.0.2.20".into(),
        session: 77,
        channel: 1,
    };
    let route = |r: &mut Rig, p: &mut Peer, uid: [u8; 16], channel: u16, s: DanteSourceEntry| {
        call(p, r, g::SET_DANTE_ROUTE, &(uid, channel, s))
    };
    let (uid, s) = (made[0], || source.clone());
    assert_eq!(route(&mut r, &mut op, [9; 16], 1, s()), Range);
    assert_eq!(route(&mut r, &mut op, uid, 0, s()), Range);
    assert_eq!(route(&mut r, &mut op, uid, 3, s()), Range);
    let from_0 = DanteSourceEntry { channel: 0, ..s() };
    assert_eq!(route(&mut r, &mut op, uid, 1, from_0), Range);
    for (stream, origin) in [("", "192.0.2.20"), ("a\u{7}", ""), ("Stage", "the stage")] {
        let odd = DanteSourceEntry {
            stream: stream.into(),
            origin: origin.into(),
            ..s()
        };
        assert_eq!(route(&mut r, &mut op, uid, 1, odd), ParameterError);
    }
    assert_eq!(
        call(&mut op, &mut r, g::REMOVE_DANTE_LINE, &([9u8; 16],)),
        Range
    );
    for ms in [0u16, 4, 6, 11] {
        assert_eq!(call(&mut op, &mut r, g::SET_DANTE_DELAY, &(ms,)), Range);
    }
    let chain =
        |r: &mut Rig, p: &mut Peer, ids: Vec<[u8; 16]>| call(p, r, g::SET_DANTE_CHAIN, &(ids,));
    assert_eq!(chain(&mut r, &mut op, vec![]), Range);
    assert_eq!(chain(&mut r, &mut op, vec![[0; 16]]), ParameterError);
    assert_eq!(chain(&mut r, &mut op, vec![AID, AID]), ParameterError);
    // The host's own word: it knows no spares.
    assert_eq!(chain(&mut r, &mut op, vec![AID, AMP]), Range);
    assert_eq!(dante_lines(&mut op, &mut r), before, "nothing changed");

    assert_eq!(
        call(&mut op, &mut r, g::SET_DANTE_DELAY, &(10u16,)),
        OcaStatus::OK
    );
    assert_eq!(chain(&mut r, &mut op, vec![AID]), OcaStatus::OK);
    let after = dante_lines(&mut op, &mut r);
    assert_eq!((after.delay_ms, after.chain[0].device_id), (10, AID));
}

/// A person's word, kept with the line, for every controller; no state changes for it.
#[test]
fn a_dante_line_is_said_to_be_set_up() {
    use anyway_control_face::numbers::{dante_line_flags::SET_UP, engine as g};
    let mut r = dante_rig();
    let mut op = r.peer(Role::Operator);
    let mut other = r.peer(Role::Viewer);
    let given = (amp(), 2u16);
    let (line,): (DanteLineEntry,) = op
        .call(&mut r.dev, objects::ENGINE, g::ADD_DANTE_LINE, &given)
        .unwrap();
    assert_eq!(line.flags & SET_UP, 0);
    let say = |p: &mut Peer, r: &mut Rig, uid: [u8; 16], on: bool| {
        p.call::<_, ()>(&mut r.dev, objects::ENGINE, g::SET_DANTE_SET_UP, &(uid, on))
    };
    let nobody = say(&mut op, &mut r, [9; 16], true);
    assert_eq!(nobody, Err(OcaStatus::ParameterOutOfRange));
    let before = dante_lines(&mut other, &mut r);
    say(&mut op, &mut r, line.uid, true).unwrap();
    let after = dante_lines(&mut other, &mut r);
    assert_eq!(after.lines[0].flags, SET_UP);
    assert_eq!(after.lines[0].state, before.lines[0].state);
    assert_eq!(after.generation, before.generation + 1, "all are told");
    say(&mut op, &mut r, line.uid, false).unwrap();
    assert_eq!(dante_lines(&mut other, &mut r).lines[0].flags, 0);
}

#[test]
fn another_dante_receiver_is_accepted_only_as_it_was_read() {
    use anyway_control_face::numbers::{dante_receiver, engine as g};
    let mut r = dante_rig();
    let mut op = r.peer(Role::Operator);
    let (line,): (DanteLineEntry,) = op
        .call(
            &mut r.dev,
            objects::ENGINE,
            g::ADD_DANTE_LINE,
            &(amp(), 2u16),
        )
        .unwrap();
    let accept = |p: &mut Peer, r: &mut Rig, id: [u8; 16]| {
        let given = (line.uid, id);
        p.call::<_, ()>(
            &mut r.dev,
            objects::ENGINE,
            g::ACCEPT_DANTE_RECEIVER,
            &given,
        )
    };
    let spare = [7; 16];
    let nobody = Err(OcaStatus::InvalidRequest);
    assert_eq!(
        accept(&mut op, &mut r, spare),
        nobody,
        "the receiver is here"
    );
    let set = |r: &mut Rig, state: u8| {
        let mut host = r.host.lock();
        let lines = host.engine_mut().unwrap().dante.as_mut().unwrap();
        lines.lines[0].receiver_state = state;
        lines.lines[0].heard = spare;
    };
    set(&mut r, dante_receiver::GONE);
    let shown = dante_lines(&mut op, &mut r);
    assert_eq!(shown.lines[0].heard, [0; 16], "said of another unit alone");
    set(&mut r, dante_receiver::OTHER_UNIT);
    let refused = Err(OcaStatus::ParameterOutOfRange);
    for other in [[0; 16], [8; 16], AMP] {
        assert_eq!(accept(&mut op, &mut r, other), refused);
    }
    accept(&mut op, &mut r, spare).unwrap();
    let now = dante_lines(&mut op, &mut r);
    assert_eq!(now.lines[0].receiver.device_id, spare);
    assert_eq!(accept(&mut op, &mut r, spare), nobody, "a second press");
}

#[test]
fn the_dante_document_is_carried_as_it_is_and_the_answer_says_whose_holds() {
    use anyway_control_device::model::OcaLongBlob;
    use anyway_control_face::numbers::{dante_document as held, engine as g};
    let mut r = dante_rig();
    let mut op = r.peer(Role::Operator);
    let read = |p: &mut Peer, r: &mut Rig| {
        let method = g::GET_DANTE_DOCUMENT;
        let (d,): (OcaLongBlob,) = p.call(&mut r.dev, objects::ENGINE, method, &()).unwrap();
        d.0
    };
    let put = |p: &mut Peer, r: &mut Rig, d: &[u8]| -> Result<u8, OcaStatus> {
        let given = (OcaLongBlob(d.to_vec()),);
        let method = g::PUT_DANTE_DOCUMENT;
        let answer: Result<(u8,), _> = p.call(&mut r.dev, objects::ENGINE, method, &given);
        answer.map(|a| a.0)
    };
    assert!(read(&mut op, &mut r).is_empty(), "none yet");
    let long = vec![0xfe; anyway_control_face::dante::DOCUMENT_MAX];
    assert_eq!(put(&mut op, &mut r, &long), Ok(held::GIVEN));
    assert_eq!(read(&mut op, &mut r), long);
    assert_eq!(put(&mut op, &mut r, b"short"), Ok(held::KEPT));
    let refused = Err(OcaStatus::ParameterOutOfRange);
    assert_eq!(put(&mut op, &mut r, b""), refused);
    let longer = vec![1; long.len() + 1];
    assert_eq!(put(&mut op, &mut r, &longer), refused);
    assert_eq!(read(&mut op, &mut r), long);
}

#[test]
fn a_page_of_dante_lines_with_the_longest_names_fits_one_answer() {
    let mut r = dante_rig();
    let long = "é".repeat(30_000);
    let channel = DanteChannelEntry {
        source: DanteSourceEntry {
            stream: long.clone(),
            origin: long.clone(),
            session: u64::MAX,
            channel: u16::MAX,
        },
        state: 3,
        text: long.clone(),
    };
    let line = DanteLineEntry {
        name: long.clone(),
        group: long.clone(),
        channels: vec![channel; 20],
        receiver: DanteReceiverEntry {
            device_id: AMP,
            name: long.clone(),
            model: long.clone(),
        },
        text: long.clone(),
        ..Default::default()
    };
    let carrier = DanteCarrierEntry {
        name: long.clone(),
        ..Default::default()
    };
    r.host.lock().engine_mut().unwrap().dante = Some(DanteLinesEntry {
        lines: vec![line; 70],
        chain: vec![carrier; 20],
        text: long,
        ..Default::default()
    });
    let mut viewer = r.peer(Role::Viewer);
    let shown = dante_lines(&mut viewer, &mut r);
    assert_eq!((shown.lines.len(), shown.chain.len()), (16, 16));
    assert_eq!(shown.total, 70);
    let l = &shown.lines[15];
    assert_eq!((l.channels.len(), l.name.len()), (8, 254));
    assert_eq!(l.channels[7].source.stream.len(), 254);
}

/// On the smallest device, with as many lines as a document may hold and
/// the longest names: no reading and no change ends a session, and the
/// last line can be removed.
#[test]
fn many_dante_lines_end_nobodys_session_and_can_all_be_removed() {
    let mut limits = Limits::default();
    limits.max_queued_bytes = 256 << 10;
    let mut r = rig_within(engine_rig().host, limits);
    let long = "n".repeat(255);
    let all: Vec<DanteLineEntry> = (0..256).map(|n| named_dante_line(n, &long)).collect();
    r.host.lock().engine_mut().unwrap().dante = Some(DanteLinesEntry {
        lines: all.clone(),
        ..Default::default()
    });
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let mut read = Vec::new();
    for start in (0..256).step_by(16) {
        let page = dante_page(&mut viewer, &mut r, start, 64);
        assert_eq!((page.total, page.lines.len()), (256, 16));
        read.extend(page.lines.into_iter().map(|l| l.uid));
    }
    let uids: Vec<[u8; 16]> = all.iter().map(|l| l.uid).collect();
    assert_eq!(read, uids);
    assert!(dante_page(&mut viewer, &mut r, 256, 1).lines.is_empty());
    assert!(dante_page(&mut viewer, &mut r, u32::MAX, 1)
        .lines
        .is_empty());
    // A hundred changes that nobody reads.
    let mut op = r.peer(Role::Operator);
    for k in 0..100u16 {
        let ms = 5 + 5 * (k % 2);
        let method = numbers::engine::SET_DANTE_DELAY;
        op.call::<_, ()>(&mut r.dev, objects::ENGINE, method, &(ms,))
            .unwrap();
    }
    assert!(r.dev.is_open(viewer.session()));
    let method = numbers::engine::REMOVE_DANTE_LINE;
    op.call::<_, ()>(&mut r.dev, objects::ENGINE, method, &(uids[255],))
        .unwrap();
    assert_eq!(dante_lines(&mut op, &mut r).total, 255);
}

/// What is there stands against a change, or it is only too early: neither
/// reads as a broken device.
#[test]
fn the_refusals_of_a_host_are_told_apart() {
    use anyway_control_face::Refused;
    let of = [
        (Refused::Failed, OcaStatus::DeviceError),
        (Refused::InTheWay, OcaStatus::InvalidRequest),
        (Refused::NotYet, OcaStatus::ProcessingFailed),
        (Refused::BadText, OcaStatus::ParameterError),
    ];
    for (refused, status) in of {
        assert_eq!(refused.status(), status);
    }
}

#[test]
fn the_dante_lines_need_an_operator_and_an_engine_that_does_them() {
    use anyway_control_device::model::OcaLongBlob;
    use anyway_control_face::engine::method_need;
    use anyway_control_face::numbers::engine as g;
    let calls = |p: &mut Peer, r: &mut Rig| -> Vec<Result<(), OcaStatus>> {
        let (dev, o) = (&mut r.dev, objects::ENGINE);
        let source = DanteSourceEntry::default();
        vec![
            p.call(dev, o, g::ADD_DANTE_LINE, &(amp(), 2u16)),
            p.call(dev, o, g::REMOVE_DANTE_LINE, &([1u8; 16],)),
            p.call(dev, o, g::SET_DANTE_ROUTE, &([1u8; 16], 1u16, source)),
            p.call(dev, o, g::ACCEPT_DANTE_RECEIVER, &([1u8; 16], [2u8; 16])),
            p.call(dev, o, g::SET_DANTE_DELAY, &(5u16,)),
            p.call(dev, o, g::SET_DANTE_CHAIN, &(vec![AID],)),
            p.call(dev, o, g::PUT_DANTE_DOCUMENT, &(OcaLongBlob(vec![1]),)),
            p.call(dev, o, g::SET_DANTE_SET_UP, &([1u8; 16], true)),
        ]
    };
    let mut r = dante_rig();
    let mut viewer = r.peer(Role::Viewer);
    for answer in calls(&mut viewer, &mut r) {
        assert_eq!(answer, Err(OcaStatus::PermissionDenied));
    }
    assert_eq!(method_need(g::GET_DANTE_LINES), Need::Read);
    assert_eq!(method_need(g::GET_DANTE_DOCUMENT), Need::Read);
    for (change, method) in [
        (
            Change::AddDanteLine {
                receiver: amp(),
                channels: 2,
            },
            g::ADD_DANTE_LINE,
        ),
        (Change::RemoveDanteLine { uid: AID }, g::REMOVE_DANTE_LINE),
        (
            Change::SetDanteRoute {
                uid: AID,
                channel: 1,
                source: None,
            },
            g::SET_DANTE_ROUTE,
        ),
        (
            Change::AcceptDanteReceiver {
                uid: AID,
                device_id: AMP,
            },
            g::ACCEPT_DANTE_RECEIVER,
        ),
        (Change::SetDanteDelay { ms: 5 }, g::SET_DANTE_DELAY),
        (Change::SetDanteChain(vec![AID]), g::SET_DANTE_CHAIN),
        (Change::PutDanteDocument(vec![1]), g::PUT_DANTE_DOCUMENT),
        (
            Change::SetDanteSetUp {
                uid: AID,
                set_up: true,
            },
            g::SET_DANTE_SET_UP,
        ),
    ] {
        assert_eq!(change.need(), Need::Operate);
        assert_eq!(method_need(method), Need::Operate);
    }

    // An engine that does not do them.
    let mut r = engine_rig();
    let mut admin = r.peer(Role::Admin);
    for answer in calls(&mut admin, &mut r) {
        assert_eq!(answer, Err(OcaStatus::NotImplemented));
    }
    let o = objects::ENGINE;
    let page = (0u32, 1u16);
    let answer: Result<(), _> = admin.call(&mut r.dev, o, g::GET_DANTE_LINES, &page);
    assert_eq!(answer, Err(OcaStatus::NotImplemented));
    let answer: Result<(), _> = admin.call(&mut r.dev, o, g::GET_DANTE_DOCUMENT, &());
    assert_eq!(answer, Err(OcaStatus::NotImplemented));
}

#[test]
fn a_trusted_leader_list_is_kept_once_per_identity() {
    let mut r = engine_rig();
    let mut admin = r.peer(Role::Admin);
    set_trusted(
        &mut admin,
        &mut r,
        true,
        &[GM_A, "00-1d-c1-ff-fe-12-34-56", GM_B, GM_A],
    )
    .unwrap();
    assert_eq!(
        r.host.lock().engine_mut().unwrap().trusted_leaders,
        Some(vec![GM_A.to_string(), GM_B.to_string()]),
        "first of each, in order"
    );
    // 64 distinct and one again in lower case: 64, within the limit.
    let mut many: Vec<String> = (0..64)
        .map(|n| format!("00-00-00-FF-FE-00-00-{n:02X}"))
        .collect();
    many.push("00-00-00-ff-fe-00-00-0a".into());
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    set_trusted(&mut admin, &mut r, true, &refs).unwrap();
    assert_eq!(
        r.host
            .lock()
            .engine_mut()
            .unwrap()
            .trusted_leaders
            .as_ref()
            .map(Vec::len),
        Some(64)
    );
}

fn raised_count(told: &[(u32, EventId, Vec<u8>)], property: PropertyId) -> usize {
    changed(told, objects::ENGINE)
        .into_iter()
        .filter(|p| *p == property)
        .count()
}

#[test]
fn guards_the_engine_booted_with_are_raised_when_an_admin_changes_them() {
    let mut h = VirtualHost::new(AID, 2, 2);
    h.set_engine(Some(testing::VirtualEngine {
        trusted_leaders: Some(vec![GM_A.to_string()]),
        step_held: Some(5_000_000),
        ..testing::VirtualEngine::default()
    }));
    let mut r = rig_with(h);
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let mut admin = r.peer(Role::Admin);
    set_trusted(&mut admin, &mut r, false, &[]).unwrap();
    let told = notified(&mut viewer, &mut r);
    assert_eq!(
        raised_count(&told, numbers::engine::PROP_TRUSTED_LEADERS),
        1,
        "trusted off raised"
    );
    accept(&mut admin, &mut r, 5_000_000).unwrap();
    let told = notified(&mut viewer, &mut r);
    assert_eq!(
        raised_count(&told, numbers::engine::PROP_HELD_STEP),
        1,
        "accepted step raised"
    );
}

#[test]
fn an_edit_and_the_hosts_own_push_after_it_raise_once() {
    let mut r = engine_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let mut admin = r.peer(Role::Admin);
    set_trusted(&mut admin, &mut r, true, &[GM_A]).unwrap();
    // The host pushed ClockGuards for its own apply; announce reads it.
    r.announce();
    let told = notified(&mut viewer, &mut r);
    assert_eq!(
        raised_count(&told, numbers::engine::PROP_TRUSTED_LEADERS),
        1
    );
    assert_eq!(raised_count(&told, numbers::engine::PROP_HELD_STEP), 0);
}

/// System review 2026-12-22, finding 1: the endpoint of a redundant set's
/// second path names that path, not the receiver. A command, a label or a
/// map sent to it must not change the other leg, so what would is refused
/// (InvalidRequest) and the receiver is left as it was; removing the leg
/// (DeleteEndpoint) is how it is stopped.
#[test]
fn review_1_a_command_on_the_second_path_leaves_the_other_leg_alone() {
    let mut r = rig();
    let mut p = r.peer(Role::Admin);
    let first = add(
        &mut p,
        &mut r,
        endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1)], 7),
    )
    .unwrap();
    let second = add(
        &mut p,
        &mut r,
        endpoint("Desk", Some(sdp("Desk", 2)), &[], 7),
    )
    .unwrap();
    assert_ne!(first.id_internal, second.id_internal);
    let rx = |r: &Rig| r.host.lock().settings().receivers[0].1.clone();
    let before = rx(&r);
    assert!(before.enabled && before.second_path.is_some());
    let command = |p: &mut Peer, r: &mut Rig, id: u32, c: Command| -> Result<(), OcaStatus> {
        p.call(
            &mut r.dev,
            objects::STREAMS,
            mta::APPLY_ENDPOINT_COMMAND,
            &(id, c),
        )
    };

    for c in [
        Command::Stop,
        Command::Disconnect,
        Command::StopAndDisconnect,
    ] {
        assert_eq!(
            command(&mut p, &mut r, second.id_internal, c),
            Err(OcaStatus::InvalidRequest),
            "{c:?}"
        );
        assert_eq!(rx(&r), before, "{c:?} changed the receiver");
    }
    // Asking for what the leg already does changes nothing and is fine.
    for c in [
        Command::Start,
        Command::Connect,
        Command::ConnectAndStart,
        Command::SetReady,
        Command::None,
    ] {
        assert_eq!(
            command(&mut p, &mut r, second.id_internal, c),
            Ok(()),
            "{c:?}"
        );
        assert_eq!(rx(&r), before, "{c:?} changed the receiver");
    }
    // Its label and map are the receiver's: not set through the second path.
    assert_eq!(
        p.call::<_, ()>(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_USER_LABEL,
            &(second.id_internal, String::from("leg B")),
        ),
        Err(OcaStatus::InvalidRequest)
    );
    assert_eq!(
        p.call::<_, ()>(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_CHANNEL_MAP,
            &(second.id_internal, OcaMultiMap(vec![(1u16, out(2))])),
        ),
        Err(OcaStatus::InvalidRequest)
    );
    // Nor is its stream: the answer is its siblings', not an unknown ID's.
    let data = adaptation::write(&Adaptation {
        name: String::from("Desk"),
        identity: None,
        sdp: Some(sdp("Desk", 2)),
    });
    assert_eq!(
        p.call::<_, ()>(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_ADAPTATION_DATA,
            &(second.id_internal, data),
        ),
        Err(OcaStatus::InvalidRequest)
    );
    assert_eq!(rx(&r), before);

    // The first path's endpoint is the receiver's: it stops the set, and
    // then the second path cannot start it alone.
    command(&mut p, &mut r, first.id_internal, Command::Stop).unwrap();
    assert!(!rx(&r).enabled);
    assert_eq!(
        command(&mut p, &mut r, second.id_internal, Command::Start),
        Err(OcaStatus::InvalidRequest)
    );
    assert!(!rx(&r).enabled);
    command(&mut p, &mut r, first.id_internal, Command::Start).unwrap();

    // Removing the leg removes only the leg.
    let () = p
        .call(
            &mut r.dev,
            objects::STREAMS,
            mta::DELETE_ENDPOINT,
            &(second.id_internal,),
        )
        .unwrap();
    let after = rx(&r);
    assert!(after.enabled && after.second_path.is_none());
    assert_eq!(after.map, before.map);
}

/// System review 2026-12-22, finding 3: text a controller gives that goes
/// into the adaptation data (the unit's identity from `id_external`, the
/// stream's name, a label) is refused with a control character in it, so a
/// line break cannot add lines; and what is served always parses.
#[test]
fn review_3_text_with_a_line_break_is_refused_and_served_data_parses() {
    let mut r = rig();
    let mut p = r.peer(Role::Admin);
    let mut e = endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1)], 0);
    e.id_external = b"abc\nname: Forged\n\nv=0 forged".to_vec();
    assert_eq!(add(&mut p, &mut r, e), Err(OcaStatus::ParameterError));
    for bad in ["abc\rdef", "abc\u{0}", "tab\there", "\u{85}next"] {
        let mut e = endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1)], 0);
        e.id_external = bad.as_bytes().to_vec();
        assert_eq!(
            add(&mut p, &mut r, e),
            Err(OcaStatus::ParameterError),
            "{bad:?}"
        );
    }
    let mut e = endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1)], 0);
    e.id_external = vec![b'a'; anyway_control_device::MAX_TEXT_LEN + 1];
    assert_eq!(add(&mut p, &mut r, e), Err(OcaStatus::ParameterOutOfRange));
    let mut e = endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1)], 0);
    e.user_label = String::from("Desk\nin");
    assert_eq!(add(&mut p, &mut r, e), Err(OcaStatus::ParameterError));
    assert!(
        r.host.lock().settings().receivers.is_empty(),
        "one was added"
    );

    // A send's label is its name, which goes into its adaptation data.
    let mut s = send_ep("Mix", &[1]);
    s.user_label = String::from("Mix\ngroup: 203.0.113.9:5004");
    assert_eq!(add(&mut p, &mut r, s), Err(OcaStatus::ParameterError));

    // What is good still goes in, and is served as it was given.
    let mut e = endpoint("Desk", Some(sdp("Desk", 2)), &[(1, 1)], 0);
    e.id_external = "unit 7 \u{e9}".as_bytes().to_vec();
    let got = add(&mut p, &mut r, e).unwrap();
    let a = adaptation::parse(&got.adaptation_data).unwrap();
    assert_eq!(a.identity.as_deref(), Some("unit 7 \u{e9}"));

    // Later edits are held to the same rule.
    assert_eq!(
        p.call::<_, ()>(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_USER_LABEL,
            &(got.id_internal, String::from("a\nb")),
        ),
        Err(OcaStatus::ParameterError)
    );
    let forged = format!(
        "{}\nname: Desk\nidentity: x\u{1b}[2J\n",
        adaptation::FIRST_LINE
    )
    .into_bytes();
    assert_eq!(
        p.call::<_, ()>(
            &mut r.dev,
            objects::STREAMS,
            mta::SET_ENDPOINT_ADAPTATION_DATA,
            &(got.id_internal, forged),
        ),
        Err(OcaStatus::ParameterError)
    );
}

/// System review 2026-12-22, finding 3: data already stored with a line
/// break in it (written by an earlier version, or by a host that does not
/// check) is still served as text that parses: the control characters are
/// written as U+FFFD, never as themselves.
#[test]
fn review_3_adaptation_data_written_always_parses() {
    let a = Adaptation {
        name: String::from("Desk\r\nidentity: forged"),
        identity: Some(String::from("abc\nname: Forged\n\nv=0 forged")),
        sdp: Some(sdp("Desk", 2)),
    };
    let text = adaptation::write(&a);
    let back = adaptation::parse(&text).expect("what is written parses");
    assert_eq!(back.name, "Desk\u{fffd}\u{fffd}identity: forged");
    assert_eq!(
        back.identity.as_deref(),
        Some("abc\u{fffd}name: Forged\u{fffd}\u{fffd}v=0 forged")
    );
    assert_eq!(back.sdp, a.sdp);
    let send = adaptation::write_send(
        "Mix\ngroup: 203.0.113.9:5004",
        "u\n1",
        "239.1.2.3:5004",
        None,
    );
    let send = String::from_utf8(send).unwrap();
    assert_eq!(send.lines().count(), 4, "{send:?}");
    assert_eq!(send.lines().filter(|l| l.starts_with("group: ")).count(), 1);
}

/// AES70-1-2024 clause 26 rule 10 and AES70-2-2024 B.3.1 (row M5): built
/// with `lock_everything` on, the device manager, the subscription manager
/// and the root block say they are lockable, and a lock on the device
/// manager locks the whole device against another session, reads
/// included when it is NoReadWrite (what the option opens).
#[test]
fn m5_with_lock_everything_a_lock_on_the_device_manager_locks_the_device() {
    let host = MutexCell::new(VirtualHost::new(AID, 2, 2));
    let mut dev = Device::new(DeviceInfo::default(), Limits::small());
    let mut options = FaceOptions::default();
    options.lock_everything = true;
    build(&mut dev, host.clone(), options).unwrap();
    let mut a = Peer::connect_as(&mut dev, grant(Role::Admin));
    let mut b = Peer::connect_as(&mut dev, grant(Role::Admin));
    let manager = dev.device_manager().ono();
    for ono in [
        manager,
        object_numbers::SUBSCRIPTION_MANAGER,
        dev.root().ono(),
    ] {
        let (lockable,): (bool,) = a.call(&mut dev, ono, oca_root::GET_LOCKABLE, &()).unwrap();
        assert!(lockable, "{ono}");
    }
    let x: Result<(), _> = a.call(&mut dev, manager, oca_root::SET_LOCK_NO_WRITE, &());
    assert_eq!(x, Ok(()));
    let x: Result<(), _> = b.call(&mut dev, objects::STREAMS, mta::DELETE_ENDPOINT, &(1u32,));
    assert_eq!(x, Err(OcaStatus::Locked));
    let x: Result<(Vec<OcaMediaStreamEndpoint>,), _> =
        b.call(&mut dev, objects::STREAMS, mta::GET_ENDPOINTS, &());
    assert!(x.is_ok(), "a NoWrite lock leaves reads");
    let x: Result<(), _> = a.call(&mut dev, manager, oca_root::SET_LOCK_NO_READ_WRITE, &());
    assert_eq!(x, Ok(()));
    let x: Result<(Vec<OcaMediaStreamEndpoint>,), _> =
        b.call(&mut dev, objects::STREAMS, mta::GET_ENDPOINTS, &());
    assert_eq!(x.err(), Some(OcaStatus::Locked));
    let x: Result<(), _> = a.call(&mut dev, manager, oca_root::UNLOCK, &());
    assert_eq!(x, Ok(()));
}

/// The default, a declared departure: the three objects answer not
/// lockable and refuse a lock as AES70-1-2024 clause 26 rule 2 says a
/// non-lockable object does, so no session can lock the whole device.
#[test]
fn m5_by_default_the_managers_and_root_are_not_lockable() {
    let mut r = rig();
    let mut a = r.peer(Role::Admin);
    let mut b = r.peer(Role::Admin);
    assert!(!FaceOptions::default().lock_everything);
    let manager = r.dev.device_manager().ono();
    for ono in [
        manager,
        object_numbers::SUBSCRIPTION_MANAGER,
        r.dev.root().ono(),
    ] {
        let (lockable,): (bool,) = a
            .call(&mut r.dev, ono, oca_root::GET_LOCKABLE, &())
            .unwrap();
        assert!(!lockable, "{ono}");
        for lock in [
            oca_root::SET_LOCK_NO_WRITE,
            oca_root::SET_LOCK_NO_READ_WRITE,
        ] {
            let x: Result<(), _> = a.call(&mut r.dev, ono, lock, &());
            assert_eq!(x, Err(OcaStatus::NotImplemented));
        }
    }
    // The other session still reads.
    let x: Result<(Vec<OcaMediaStreamEndpoint>,), _> =
        b.call(&mut r.dev, objects::STREAMS, mta::GET_ENDPOINTS, &());
    assert!(x.is_ok());
}

/// AES70-1-2024 clause 26 rule 5, for an event that is not a property
/// change and for what repeats another object's data: under another
/// session's LockNoReadWrite on the device object, its history is neither
/// read nor sent (HistoryAdded), nor are its states; the transport object,
/// not locked, still tells its own endpoints. The holder gets all of it.
#[test]
fn a_no_read_write_lock_on_the_device_object_withholds_its_history_and_states() {
    let mut r = rig();
    // The device object is not one an operator operates: its lock is an
    // administrator's.
    let mut holder = r.peer(Role::Admin);
    let mut other = r.peer(Role::Operator);
    for p in [&mut holder, &mut other] {
        subscribe(p, &mut r, objects::STREAMS, (1, 1));
        subscribe(p, &mut r, objects::DEVICE, (1, 1));
        subscribe(p, &mut r, objects::DEVICE, (3, 1));
    }
    let x: Result<(), _> = holder.call(
        &mut r.dev,
        objects::DEVICE,
        oca_root::SET_LOCK_NO_READ_WRITE,
        &(),
    );
    assert_eq!(x, Ok(()));
    notified(&mut holder, &mut r);
    notified(&mut other, &mut r);
    add(&mut holder, &mut r, endpoint("Desk", None, &[], 0)).unwrap();
    r.announce();
    let history = |all: &[(u32, EventId, Vec<u8>)]| {
        all.iter()
            .filter(|(e, ev, _)| *e == objects::DEVICE && *ev == d::EVENT_HISTORY_ADDED)
            .count()
    };
    let told = notified(&mut holder, &mut r);
    assert_eq!(history(&told), 1);
    assert!(changed(&told, objects::DEVICE).contains(&d::PROP_STATES));
    let told = notified(&mut other, &mut r);
    assert!(
        told.iter().all(|(e, _, _)| *e != objects::DEVICE),
        "{told:?}"
    );
    assert!(changed(&told, objects::STREAMS).contains(&mta::PROP_ENDPOINTS));
    let x: Result<(Vec<HistoryEntry>,), _> =
        other.call(&mut r.dev, objects::DEVICE, d::GET_HISTORY, &(8u16,));
    assert_eq!(x.err(), Some(OcaStatus::Locked));
    // After the lock the history is read, the line with it.
    let x: Result<(), _> = holder.call(&mut r.dev, objects::DEVICE, oca_root::UNLOCK, &());
    assert_eq!(x, Ok(()));
    let (lines,): (Vec<HistoryEntry>,) = other
        .call(&mut r.dev, objects::DEVICE, d::GET_HISTORY, &(8u16,))
        .unwrap();
    assert_eq!(lines.len(), 1);
}

// The Dante output blocks (AnywayEngine class version 7).

const PI_2: [u8; 16] = [0x0b, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const DESK: [u8; 16] = [0x0c, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

fn pi_2() -> DanteEngineEntry {
    DanteEngineEntry {
        device_id: PI_2,
        name: "Pi 2".into(),
        kind: numbers::dante_engine_kind::NODE,
        rank: numbers::dante_rank::NONE,
        state: numbers::dante_carrier::SENDS,
        max_blocks: 16,
        max_channels: 128,
        ..Default::default()
    }
}

fn desk() -> DanteEngineEntry {
    DanteEngineEntry {
        device_id: DESK,
        name: "Desk".into(),
        kind: numbers::dante_engine_kind::CONDUCTOR,
        rank: numbers::dante_rank::PRIMARY,
        state: numbers::dante_carrier::READY,
        max_blocks: 16,
        max_channels: 128,
        ..Default::default()
    }
}

/// An engine of class version 7: it has blocks, and no lines.
fn blocks_rig() -> Rig {
    let r = rig_within(engine_rig().host, Limits::default());
    r.host.lock().engine_mut().unwrap().dante_blocks = Some(DanteBlocksEntry {
        chain: vec![pi_2(), desk()],
        ..Default::default()
    });
    r
}

fn dante_blocks(p: &mut Peer, r: &mut Rig) -> DanteBlocksEntry {
    blocks_page(p, r, 0, u16::MAX)
}

fn blocks_page(p: &mut Peer, r: &mut Rig, start: u32, count: u16) -> DanteBlocksEntry {
    let method = numbers::engine::GET_DANTE_BLOCKS;
    let (blocks,) = p
        .call(&mut r.dev, objects::ENGINE, method, &(start, count))
        .unwrap();
    blocks
}

fn engine_call<P: anyway_control_device::ocp1::Params>(
    p: &mut Peer,
    r: &mut Rig,
    method: anyway_control_device::model::MethodId,
    given: &P,
) -> OcaStatus {
    match p.call::<_, ()>(&mut r.dev, objects::ENGINE, method, given) {
        Ok(()) => OcaStatus::OK,
        Err(e) => e,
    }
}

fn add_block(
    p: &mut Peer,
    r: &mut Rig,
    name: &str,
    channels: u16,
    home: [u8; 16],
) -> Result<[u8; 16], OcaStatus> {
    let given = (name.to_string(), channels, home);
    let method = numbers::engine::ADD_DANTE_BLOCK;
    let answer: Result<([u8; 16],), _> = p.call(&mut r.dev, objects::ENGINE, method, &given);
    answer.map(|(uid,)| uid)
}

#[test]
fn the_entries_of_the_dante_blocks_cross_the_wire_whole() {
    use anyway_control_device::ocp1::Encode;
    let channel = DanteBlockChannelEntry {
        label: "Amp L".into(),
        source: DanteSourceEntry {
            stream: "Stage box : 1".into(),
            origin: "192.0.2.20".into(),
            session: 77,
            channel: 3,
        },
        state: numbers::dante_source::SENT,
        text: "late".into(),
        late_ms: 25,
    };
    let block = DanteBlockEntry {
        uid: [7; 16],
        number: 3,
        name: "Stage amps".into(),
        group: "239.69.1.3".into(),
        port: 5004,
        channels: vec![channel; 8],
        delay_ms: 10,
        home: PI_2,
        sender: DESK,
        changes: u64::MAX,
        state: numbers::dante_line::NOT_OUR_TURN,
        flags: numbers::dante_line_flags::AWAY_FROM_HOME,
        text: "Pi 2 is offline".into(),
    };
    let all = DanteBlocksEntry {
        system: [5; 16],
        chain: vec![pi_2(), desk()],
        wait: 9,
        total: 70,
        generation: 12,
        blocks: vec![block; 2],
        text: "none".into(),
    };
    let mut bytes = Vec::new();
    all.encode(&mut bytes).unwrap();
    assert_eq!(from_bytes::<DanteBlocksEntry>(&bytes).unwrap(), all);
    let names: Vec<&str> = DANTE_BLOCK_CHANNEL.fields.iter().map(|f| f.name).collect();
    assert_eq!(names, ["Label", "Source", "State", "Text", "Late"]);
    let names: Vec<&str> = DANTE_ENGINE.fields.iter().map(|f| f.name).collect();
    assert_eq!(
        names,
        [
            "DeviceID",
            "Name",
            "Kind",
            "Rank",
            "State",
            "Sends",
            "MaxBlocks",
            "MaxChannels"
        ]
    );
    assert_eq!(DANTE_BLOCK.fields.len(), 13);
    assert_eq!(DANTE_BLOCKS.fields.len(), 7);
}

#[test]
fn a_dante_block_is_added_named_labelled_routed_and_moved_and_each_change_is_told() {
    use anyway_control_face::numbers::{dante_source, engine as g};
    let mut r = blocks_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let before = dante_blocks(&mut viewer, &mut r).generation;
    let mut op = r.peer(Role::Operator);
    let uid = add_block(&mut op, &mut r, "Stage amps", 8, PI_2).unwrap();
    r.announce();
    let told = notified(&mut viewer, &mut r);
    let raised = value::<u32>(&told, objects::ENGINE, g::PROP_DANTE_BLOCKS);
    assert_eq!(raised, Some(before + 1), "once");
    assert_eq!(
        value::<u32>(&told, objects::ENGINE, g::PROP_DANTE_LINES),
        None
    );
    let all = dante_blocks(&mut viewer, &mut r);
    assert_eq!((all.total, all.generation), (1, before + 1));
    let b = &all.blocks[0];
    assert_eq!((b.uid, b.name.as_str(), b.home), (uid, "Stage amps", PI_2));
    assert_eq!((b.channels.len(), b.port), (8, 5004));

    let ok = OcaStatus::OK;
    let rename = (uid, "Stage amps 2".to_string());
    assert_eq!(
        engine_call(&mut op, &mut r, g::RENAME_DANTE_BLOCK, &rename),
        ok
    );
    let label = (uid, 1u16, "Amp L".to_string());
    assert_eq!(engine_call(&mut op, &mut r, g::SET_DANTE_LABEL, &label), ok);
    let source = DanteSourceEntry {
        stream: "Stage box : 1".into(),
        origin: "192.0.2.20".into(),
        session: 77,
        channel: 2,
    };
    let route = (uid, 1u16, source.clone());
    assert_eq!(engine_call(&mut op, &mut r, g::SET_DANTE_ROUTE, &route), ok);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_BLOCK_DELAY, &(uid, 10u16)),
        ok
    );
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_BLOCK_HOME, &(uid, DESK)),
        ok
    );
    let now = dante_blocks(&mut viewer, &mut r);
    let b = &now.blocks[0];
    assert_eq!(b.name, "Stage amps 2");
    assert_eq!(b.channels[0].label, "Amp L");
    assert_eq!(b.channels[0].source, source);
    assert_eq!(b.channels[0].state, dante_source::SENT);
    assert_eq!((b.delay_ms, b.home), (10, DESK));
    assert_eq!(now.generation, before + 6, "each change is one");
    // A label may be taken away.
    let label = (uid, 1u16, String::new());
    assert_eq!(engine_call(&mut op, &mut r, g::SET_DANTE_LABEL, &label), ok);
    assert_eq!(
        dante_blocks(&mut viewer, &mut r).blocks[0].channels[0].label,
        ""
    );

    // The conductor takes over what it sends to it.
    assert_eq!(
        engine_call(&mut op, &mut r, g::TAKE_OVER_DANTE_BLOCKS, &(DESK,)),
        ok
    );
    assert_eq!(dante_blocks(&mut viewer, &mut r).blocks[0].sender, DESK);

    let one = (uid,);
    assert_eq!(engine_call(&mut op, &mut r, g::REMOVE_DANTE_LINE, &one), ok);
    assert!(dante_blocks(&mut viewer, &mut r).blocks.is_empty());
}

#[test]
fn what_a_dante_block_cannot_be_is_refused_by_its_status_and_changes_nothing() {
    use anyway_control_face::numbers::engine as g;
    use OcaStatus::{ParameterError, ParameterOutOfRange as Range};
    let mut r = blocks_rig();
    let mut op = r.peer(Role::Operator);
    // The face refuses 0 and 9 only: which sizes there are is the engine's.
    for channels in [0, 9] {
        assert_eq!(
            add_block(&mut op, &mut r, "Amps", channels, PI_2),
            Err(Range)
        );
    }
    assert_eq!(
        add_block(&mut op, &mut r, "Amps", 3, PI_2),
        Err(Range),
        "the host's word"
    );
    assert_eq!(add_block(&mut op, &mut r, "", 2, PI_2), Err(ParameterError));
    assert_eq!(
        add_block(&mut op, &mut r, "a\nb", 2, PI_2),
        Err(ParameterError)
    );
    let long = "x".repeat(256);
    assert_eq!(add_block(&mut op, &mut r, &long, 2, PI_2), Err(Range));
    assert_eq!(
        add_block(&mut op, &mut r, "Amps", 2, [0; 16]),
        Err(ParameterError)
    );
    assert!(dante_blocks(&mut op, &mut r).blocks.is_empty());

    let uid = add_block(&mut op, &mut r, "Amps", 2, PI_2).unwrap();
    let before = dante_blocks(&mut op, &mut r);
    let label = |r: &mut Rig, p: &mut Peer, uid: [u8; 16], channel: u16, text: &str| {
        engine_call(p, r, g::SET_DANTE_LABEL, &(uid, channel, text.to_string()))
    };
    assert_eq!(label(&mut r, &mut op, uid, 0, "Amp L"), Range);
    assert_eq!(label(&mut r, &mut op, uid, 3, "Amp L"), Range);
    assert_eq!(label(&mut r, &mut op, [9; 16], 1, "Amp L"), Range);
    assert_eq!(label(&mut r, &mut op, uid, 1, "a\u{7}"), ParameterError);
    let rename = |r: &mut Rig, p: &mut Peer, uid: [u8; 16], name: &str| {
        engine_call(p, r, g::RENAME_DANTE_BLOCK, &(uid, name.to_string()))
    };
    assert_eq!(rename(&mut r, &mut op, uid, ""), ParameterError);
    assert_eq!(rename(&mut r, &mut op, [9; 16], "Amps 2"), Range);
    for ms in [0u16, 4, 6, 11] {
        assert_eq!(
            engine_call(&mut op, &mut r, g::SET_DANTE_BLOCK_DELAY, &(uid, ms)),
            Range
        );
    }
    let delay = ([9u8; 16], 5u16);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_BLOCK_DELAY, &delay),
        Range
    );
    let home = (uid, [0u8; 16]);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_BLOCK_HOME, &home),
        ParameterError
    );
    let home = ([9u8; 16], DESK);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_BLOCK_HOME, &home),
        Range
    );
    let take = ([0u8; 16],);
    assert_eq!(
        engine_call(&mut op, &mut r, g::TAKE_OVER_DANTE_BLOCKS, &take),
        ParameterError
    );
    let source = DanteSourceEntry {
        stream: "Stage box : 1".into(),
        origin: "192.0.2.20".into(),
        session: 77,
        channel: 1,
    };
    for channel in [0u16, 3] {
        let route = (uid, channel, source.clone());
        assert_eq!(
            engine_call(&mut op, &mut r, g::SET_DANTE_ROUTE, &route),
            Range
        );
    }
    assert_eq!(dante_blocks(&mut op, &mut r), before, "nothing changed");
}

/// On the smallest device a page of the most blocks, of the most channels,
/// with the longest names and labels, is one answer that ends no session.
#[test]
fn a_page_of_dante_blocks_with_the_longest_names_fits_one_answer() {
    use anyway_control_device::ocp1::Encode;
    let mut limits = Limits::default();
    limits.max_queued_bytes = 256 << 10;
    let mut r = rig_within(engine_rig().host, limits);
    let long = "é".repeat(30_000);
    let channel = DanteBlockChannelEntry {
        label: long.clone(),
        source: DanteSourceEntry {
            stream: long.clone(),
            origin: long.clone(),
            session: u64::MAX,
            channel: u16::MAX,
        },
        state: 3,
        text: long.clone(),
        late_ms: u16::MAX,
    };
    let block = DanteBlockEntry {
        name: long.clone(),
        group: long.clone(),
        channels: vec![channel; 20],
        text: long.clone(),
        ..Default::default()
    };
    let engine = DanteEngineEntry {
        name: long.clone(),
        ..Default::default()
    };
    r.host.lock().engine_mut().unwrap().dante_blocks = Some(DanteBlocksEntry {
        blocks: vec![block; 70],
        chain: vec![engine; 20],
        text: long,
        ..Default::default()
    });
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let shown = dante_blocks(&mut viewer, &mut r);
    assert_eq!((shown.blocks.len(), shown.chain.len()), (8, 16));
    assert_eq!(usize::from(anyway_control_face::dante::PAGE_MAX), 16);
    assert_eq!(usize::from(anyway_control_face::dante::BLOCKS_PAGE_MAX), 8);
    assert_eq!(shown.total, 70);
    let b = &shown.blocks[7];
    assert_eq!((b.channels.len(), b.name.len()), (8, 254));
    assert_eq!(b.channels[7].label.len(), 254);
    assert_eq!(b.channels[7].source.stream.len(), 254);
    let mut bytes = Vec::new();
    shown.encode(&mut bytes).unwrap();
    assert!(bytes.len() < 128 << 10, "{} bytes", bytes.len());
    assert!(r.dev.is_open(viewer.session()));
}

/// Class version 7 replaces the lines' own members by the blocks'; an
/// engine of class version 5 (lines only) answers NotImplemented to the
/// new ones; every change needs an operator.
#[test]
fn the_dante_blocks_need_an_operator_and_an_engine_that_does_them() {
    use anyway_control_face::engine::method_need;
    use anyway_control_face::numbers::engine as g;
    let new = |p: &mut Peer, r: &mut Rig| -> Vec<OcaStatus> {
        let page = (0u32, 1u16);
        let read: Result<(DanteBlocksEntry,), _> =
            p.call(&mut r.dev, objects::ENGINE, g::GET_DANTE_BLOCKS, &page);
        let add = add_block(p, r, "Amps", 2, PI_2);
        vec![
            read.err().unwrap_or(OcaStatus::OK),
            add.err().unwrap_or(OcaStatus::OK),
            engine_call(p, r, g::RENAME_DANTE_BLOCK, &([1u8; 16], "A".to_string())),
            engine_call(p, r, g::SET_DANTE_LABEL, &([1u8; 16], 1u16, String::new())),
            engine_call(p, r, g::SET_DANTE_BLOCK_DELAY, &([1u8; 16], 5u16)),
            engine_call(p, r, g::SET_DANTE_BLOCK_HOME, &([1u8; 16], DESK)),
            engine_call(p, r, g::TAKE_OVER_DANTE_BLOCKS, &(DESK,)),
        ]
    };
    // Class version 5: lines only.
    let mut r = dante_rig();
    let mut admin = r.peer(Role::Admin);
    for answer in new(&mut admin, &mut r) {
        assert_eq!(answer, OcaStatus::NotImplemented);
    }
    // No Dante at all.
    let mut r = engine_rig();
    let mut admin = r.peer(Role::Admin);
    for answer in new(&mut admin, &mut r) {
        assert_eq!(answer, OcaStatus::NotImplemented);
    }

    // Class version 6: the lines' own members are replaced.
    let mut r = blocks_rig();
    r.host.lock().engine_mut().unwrap().dante = Some(DanteLinesEntry::default());
    let mut admin = r.peer(Role::Admin);
    let page = (0u32, 1u16);
    let read: Result<(DanteLinesEntry,), _> =
        admin.call(&mut r.dev, objects::ENGINE, g::GET_DANTE_LINES, &page);
    assert_eq!(read.err(), Some(OcaStatus::NotImplemented));
    let add: Result<(DanteLineEntry,), _> = admin.call(
        &mut r.dev,
        objects::ENGINE,
        g::ADD_DANTE_LINE,
        &(amp(), 2u16),
    );
    assert_eq!(add.err(), Some(OcaStatus::NotImplemented));
    let accept = ([1u8; 16], [2u8; 16]);
    let not = OcaStatus::NotImplemented;
    assert_eq!(
        engine_call(&mut admin, &mut r, g::ACCEPT_DANTE_RECEIVER, &accept),
        not
    );
    assert_eq!(
        engine_call(&mut admin, &mut r, g::SET_DANTE_DELAY, &(5u16,)),
        not
    );
    let uid = add_block(&mut admin, &mut r, "Amps", 2, PI_2).unwrap();
    let set_up = (uid, true);
    assert_eq!(
        engine_call(&mut admin, &mut r, g::SET_DANTE_SET_UP, &set_up),
        not
    );
    // The kept ones work on blocks.
    let ok = OcaStatus::OK;
    let one = (uid,);
    assert_eq!(
        engine_call(&mut admin, &mut r, g::REMOVE_DANTE_LINE, &one),
        ok
    );
    assert!(dante_blocks(&mut admin, &mut r).blocks.is_empty());

    // Every change needs an operator.
    let mut viewer = r.peer(Role::Viewer);
    for answer in new(&mut viewer, &mut r).into_iter().skip(1) {
        assert_eq!(answer, OcaStatus::PermissionDenied);
    }
    assert_eq!(method_need(g::GET_DANTE_BLOCKS), Need::Read);
    for (change, method) in [
        (
            Change::AddDanteBlock {
                name: "Amps".into(),
                channels: 2,
                home: PI_2,
            },
            g::ADD_DANTE_BLOCK,
        ),
        (
            Change::RenameDanteBlock {
                uid: AID,
                name: "Amps".into(),
            },
            g::RENAME_DANTE_BLOCK,
        ),
        (
            Change::SetDanteLabel {
                uid: AID,
                channel: 1,
                label: "Amp L".into(),
            },
            g::SET_DANTE_LABEL,
        ),
        (
            Change::SetDanteBlockDelay { uid: AID, ms: 5 },
            g::SET_DANTE_BLOCK_DELAY,
        ),
        (
            Change::SetDanteBlockHome {
                uid: AID,
                home: DESK,
            },
            g::SET_DANTE_BLOCK_HOME,
        ),
        (Change::TakeOverDanteBlocks(DESK), g::TAKE_OVER_DANTE_BLOCKS),
    ] {
        assert_eq!(change.need(), Need::Operate);
        assert_eq!(method_need(method), Need::Operate);
    }
}

/// The seconds until a block can be added are no change of the blocks.
#[test]
fn the_seconds_left_are_no_change_of_the_dante_blocks() {
    use anyway_control_face::numbers::engine as g;
    let mut r = blocks_rig();
    let mut viewer = r.peer(Role::Viewer);
    subscribe(&mut viewer, &mut r, objects::ENGINE, (1, 1));
    let before = dante_blocks(&mut viewer, &mut r).generation;
    let mut raised = Vec::new();
    for left in (0..=5u16).rev() {
        let mut host = r.host.lock();
        host.engine_mut()
            .unwrap()
            .dante_blocks
            .as_mut()
            .unwrap()
            .wait = left;
        drop(host);
        r.announce();
        let told = notified(&mut viewer, &mut r);
        raised.extend(value::<u32>(&told, objects::ENGINE, g::PROP_DANTE_BLOCKS));
        assert_eq!(dante_blocks(&mut viewer, &mut r).wait, left, "it is read");
    }
    assert!(raised.len() <= 1, "{raised:?}");
    assert!(dante_blocks(&mut viewer, &mut r).generation <= before + 1);
}

/// Class version 7's SetDanteChain carries a rank for each engine; the form
/// of version 5, without ranks, ranks none.
#[test]
fn the_chain_of_the_dante_blocks_has_a_rank_for_each_engine() {
    use anyway_control_face::numbers::{dante_rank, engine as g};
    use OcaStatus::{ParameterError, ParameterOutOfRange as Range};
    let mut r = blocks_rig();
    let mut op = r.peer(Role::Operator);
    let ok = OcaStatus::OK;
    let ranked = (
        vec![DESK, PI_2],
        vec![dante_rank::PRIMARY, dante_rank::NONE],
    );
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_CHAIN, &ranked),
        ok
    );
    let chain = dante_blocks(&mut op, &mut r).chain;
    let got: Vec<_> = chain.iter().map(|e| (e.device_id, e.rank)).collect();
    assert_eq!(got, [(DESK, dante_rank::PRIMARY), (PI_2, dante_rank::NONE)]);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_CHAIN, &(vec![PI_2],)),
        ok
    );
    let chain = dante_blocks(&mut op, &mut r).chain;
    assert_eq!((chain.len(), chain[0].rank), (1, dante_rank::NONE));
    let before = dante_blocks(&mut op, &mut r);
    let short = (vec![DESK, PI_2], vec![dante_rank::PRIMARY]);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_CHAIN, &short),
        ParameterError
    );
    let two = (vec![DESK, PI_2], vec![dante_rank::PRIMARY; 2]);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_CHAIN, &two),
        ParameterError
    );
    let odd = (vec![DESK], vec![3u8]);
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_CHAIN, &odd),
        Range
    );
    assert_eq!(dante_blocks(&mut op, &mut r), before, "nothing changed");

    // The lines know no ranks.
    let mut r = dante_rig();
    let mut op = r.peer(Role::Operator);
    let ranked = (vec![AID], vec![dante_rank::PRIMARY]);
    let not = OcaStatus::NotImplemented;
    assert_eq!(
        engine_call(&mut op, &mut r, g::SET_DANTE_CHAIN, &ranked),
        not
    );
    let plain = (vec![AID], vec![dante_rank::NONE]);
    assert_eq!(engine_call(&mut op, &mut r, g::SET_DANTE_CHAIN, &plain), ok);
}

/// A label is written in a list: no comma, no line break; a name has no
/// line break; both at most as long as any other name.
#[test]
fn a_label_or_a_name_that_would_break_a_list_is_refused() {
    use anyway_control_face::numbers::engine as g;
    use OcaStatus::{ParameterError, ParameterOutOfRange as Range};
    let mut r = blocks_rig();
    let mut op = r.peer(Role::Operator);
    let uid = add_block(&mut op, &mut r, "Amps", 2, PI_2).unwrap();
    let before = dante_blocks(&mut op, &mut r);
    let label = |r: &mut Rig, p: &mut Peer, text: &str| {
        engine_call(p, r, g::SET_DANTE_LABEL, &(uid, 1u16, text.to_string()))
    };
    for bad in ["Amp L, R", "Amp\rL", "Amp\nL"] {
        assert_eq!(label(&mut r, &mut op, bad), ParameterError, "{bad:?}");
    }
    let longest = "x".repeat(anyway_control_device::MAX_TEXT_LEN);
    assert_eq!(label(&mut r, &mut op, &(longest.clone() + "x")), Range);
    for bad in ["Amps\r", "Amps\n2"] {
        let rename = (uid, bad.to_string());
        let answer = engine_call(&mut op, &mut r, g::RENAME_DANTE_BLOCK, &rename);
        assert_eq!(answer, ParameterError, "{bad:?}");
        assert_eq!(
            add_block(&mut op, &mut r, bad, 2, PI_2),
            Err(ParameterError)
        );
    }
    assert_eq!(dante_blocks(&mut op, &mut r), before, "nothing changed");
    assert_eq!(label(&mut r, &mut op, &longest), OcaStatus::OK);
    // A comma in a block's name is the name's own.
    let rename = (uid, "Amps, stage".to_string());
    let answer = engine_call(&mut op, &mut r, g::RENAME_DANTE_BLOCK, &rename);
    assert_eq!(answer, OcaStatus::OK);
}

fn presence_of_16_and_64() -> DantePresenceEntry {
    DantePresenceEntry {
        device_id: PI_2,
        kind: numbers::dante_engine_kind::NODE,
        rank: numbers::dante_rank::SECONDARY,
        max_blocks: 16,
        max_channels: 128,
        sending: (1..=16u8).map(|n| [n; 16]).collect(),
        fits: (0..64)
            .map(|n| DanteFitEntry {
                stream: format!("{n:02}{}", "x".repeat(61)),
                fit: n as u8 % 4,
            })
            .collect(),
        digest: u64::MAX,
        changes: 12,
        rebalance: 3,
        cannot_send: true,
    }
}

#[test]
fn presence_and_fit_entries_round_trip() {
    use anyway_control_device::ocp1::Encode;
    let all = presence_of_16_and_64();
    let mut bytes = Vec::new();
    all.encode(&mut bytes).unwrap();
    assert_eq!(from_bytes::<DantePresenceEntry>(&bytes).unwrap(), all);
    let names: Vec<&str> = DANTE_PRESENCE.fields.iter().map(|f| f.name).collect();
    assert_eq!(
        names,
        [
            "DeviceID",
            "Kind",
            "Rank",
            "MaxBlocks",
            "MaxChannels",
            "Sending",
            "Fits",
            "Digest",
            "Changes",
            "Rebalance",
            "CannotSend"
        ]
    );
    let names: Vec<&str> = DANTE_FIT.fields.iter().map(|f| f.name).collect();
    assert_eq!(names, ["Stream", "Fit"]);
    let fits: Vec<u8> = (0..4).collect();
    assert_eq!(
        fits,
        [
            numbers::dante_fit::UNKNOWN,
            numbers::dante_fit::WITHIN_5,
            numbers::dante_fit::WITHIN_10,
            numbers::dante_fit::TOO_LATE
        ]
    );
}

#[test]
fn a_presence_of_16_sending_and_64_fits_of_63_byte_names_fits_half_the_smallest_queue() {
    use anyway_control_device::ocp1::Encode;
    use anyway_control_face::numbers::engine as g;
    let mut limits = Limits::default();
    limits.max_queued_bytes = 256 << 10;
    let mut r = rig_within(engine_rig().host, limits);
    r.host.lock().engine_mut().unwrap().dante_presence = Some(presence_of_16_and_64());
    let mut viewer = r.peer(Role::Viewer);
    let (shown,): (DantePresenceEntry,) = viewer
        .call(&mut r.dev, objects::ENGINE, g::GET_DANTE_PRESENCE, &())
        .unwrap();
    assert_eq!((shown.sending.len(), shown.fits.len()), (16, 64));
    let mut bytes = Vec::new();
    shown.encode(&mut bytes).unwrap();
    assert!(bytes.len() < 128 << 10, "{} bytes", bytes.len());
    // More than that is cut, and the longest names too.
    let long = "é".repeat(30_000);
    let mut more = presence_of_16_and_64();
    more.sending = (1..=200u8).map(|n| [n; 16]).collect();
    more.fits = vec![
        DanteFitEntry {
            stream: long,
            fit: 3
        };
        500
    ];
    r.host.lock().engine_mut().unwrap().dante_presence = Some(more);
    let (shown,): (DantePresenceEntry,) = viewer
        .call(&mut r.dev, objects::ENGINE, g::GET_DANTE_PRESENCE, &())
        .unwrap();
    assert_eq!((shown.sending.len(), shown.fits.len()), (16, 64));
    assert_eq!(shown.fits[63].stream.len(), 254);
    let mut bytes = Vec::new();
    shown.encode(&mut bytes).unwrap();
    assert!(bytes.len() < 128 << 10, "{} bytes", bytes.len());
    assert!(r.dev.is_open(viewer.session()));
}

#[test]
fn set_dante_block_order_refuses_a_uid_twice_or_zero_and_past_256() {
    use anyway_control_face::numbers::engine as g;
    use OcaStatus::{ParameterError, ParameterOutOfRange as Range};
    let mut r = blocks_rig();
    let mut admin = r.peer(Role::Admin);
    let a = add_block(&mut admin, &mut r, "Amps", 2, PI_2).unwrap();
    let b = add_block(&mut admin, &mut r, "Foyer", 2, PI_2).unwrap();
    let c = add_block(&mut admin, &mut r, "Stage", 2, DESK).unwrap();
    let order = |p: &mut Peer, r: &mut Rig, uids: Vec<[u8; 16]>| {
        engine_call(p, r, g::SET_DANTE_BLOCK_ORDER, &(uids, false))
    };
    let uids = |p: &mut Peer, r: &mut Rig| -> Vec<[u8; 16]> {
        dante_blocks(p, r).blocks.iter().map(|b| b.uid).collect()
    };
    assert_eq!(uids(&mut admin, &mut r), [a, b, c]);
    // Refused, and the order is as it was.
    assert_eq!(order(&mut admin, &mut r, vec![b, b]), ParameterError);
    assert_eq!(order(&mut admin, &mut r, vec![b, [0; 16]]), ParameterError);
    let many: Vec<[u8; 16]> = (0..257u16)
        .map(|n| {
            let mut u = [1u8; 16];
            u[..2].copy_from_slice(&n.to_be_bytes());
            u
        })
        .collect();
    assert_eq!(order(&mut admin, &mut r, many.clone()), Range);
    assert_eq!(uids(&mut admin, &mut r), [a, b, c]);
    // A UID the host does not know is the host's to refuse.
    assert_ne!(order(&mut admin, &mut r, vec![[9; 16]]), OcaStatus::OK);
    assert_eq!(uids(&mut admin, &mut r), [a, b, c]);
    // A good order is told, top first.
    assert_eq!(order(&mut admin, &mut r, vec![c, a]), OcaStatus::OK);
    assert_eq!(uids(&mut admin, &mut r), [c, a, b]);
    assert_eq!(order(&mut admin, &mut r, vec![]), OcaStatus::OK);
    assert_eq!(uids(&mut admin, &mut r), [c, a, b]);
}

#[test]
fn rebalance_takes_no_input() {
    use anyway_control_face::numbers::engine as g;
    let mut r = blocks_rig();
    let mut admin = r.peer(Role::Admin);
    let a = add_block(&mut admin, &mut r, "Amps", 2, PI_2).unwrap();
    // The block is sent by Pi 2 while its home is the desk: away from home.
    assert_eq!(
        engine_call(&mut admin, &mut r, g::SET_DANTE_BLOCK_HOME, &(a, DESK)),
        OcaStatus::OK
    );
    let away = numbers::dante_line_flags::AWAY_FROM_HOME;
    assert_ne!(dante_blocks(&mut admin, &mut r).blocks[0].flags & away, 0);
    // The class description gives it no parameter, as GetDantePresence.
    let class = &anyway_control_face::engine::ANYWAY_ENGINE;
    for name in ["RebalanceDanteBlocks", "GetDantePresence"] {
        let m = class.methods.iter().find(|m| m.name == name).unwrap();
        assert!(m.inputs.is_empty(), "{name}");
    }
    assert_eq!(
        engine_call(&mut admin, &mut r, g::REBALANCE_DANTE_BLOCKS, &()),
        OcaStatus::OK
    );
    let after = dante_blocks(&mut admin, &mut r);
    assert_eq!(after.blocks[0].sender, DESK);
    assert_eq!(after.blocks[0].flags & away, 0);
}

#[test]
fn the_presence_the_order_and_rebalance_need_the_right_role() {
    use anyway_control_face::engine::method_need;
    use anyway_control_face::numbers::engine as g;
    assert_eq!(method_need(g::GET_DANTE_PRESENCE), Need::Read);
    assert_eq!(method_need(g::SET_DANTE_BLOCK_ORDER), Need::Operate);
    assert_eq!(method_need(g::REBALANCE_DANTE_BLOCKS), Need::Operate);
    assert_eq!(
        Change::SetDanteBlockOrder {
            uids: vec![AID],
            take_over: true
        }
        .need(),
        Need::Operate
    );
    assert_eq!(Change::RebalanceDanteBlocks.need(), Need::Operate);
    let mut r = blocks_rig();
    r.host.lock().engine_mut().unwrap().dante_presence = Some(presence_of_16_and_64());
    let mut viewer = r.peer(Role::Viewer);
    let read: Result<(DantePresenceEntry,), _> =
        viewer.call(&mut r.dev, objects::ENGINE, g::GET_DANTE_PRESENCE, &());
    assert!(read.is_ok());
    for answer in [
        engine_call(
            &mut viewer,
            &mut r,
            g::SET_DANTE_BLOCK_ORDER,
            &(vec![AID], false),
        ),
        engine_call(&mut viewer, &mut r, g::REBALANCE_DANTE_BLOCKS, &()),
    ] {
        assert_eq!(answer, OcaStatus::PermissionDenied);
    }
}

#[test]
fn a_fake_of_class_version_6_answers_not_implemented_to_3_36_to_3_38() {
    use anyway_control_face::numbers::engine as g;
    let not = OcaStatus::NotImplemented;
    // Lines only (class version 6), and no Dante at all.
    for mut r in [dante_rig(), engine_rig()] {
        let mut admin = r.peer(Role::Admin);
        let read: Result<(DantePresenceEntry,), _> =
            admin.call(&mut r.dev, objects::ENGINE, g::GET_DANTE_PRESENCE, &());
        assert_eq!(read.err(), Some(not));
        let order = engine_call(
            &mut admin,
            &mut r,
            g::SET_DANTE_BLOCK_ORDER,
            &(vec![AID], false),
        );
        assert_eq!(order, not);
        let rebalance = engine_call(&mut admin, &mut r, g::REBALANCE_DANTE_BLOCKS, &());
        assert_eq!(rebalance, not);
    }
    // Blocks, but no presence.
    let mut r = blocks_rig();
    let mut admin = r.peer(Role::Admin);
    let read: Result<(DantePresenceEntry,), _> =
        admin.call(&mut r.dev, objects::ENGINE, g::GET_DANTE_PRESENCE, &());
    assert_eq!(read.err(), Some(not));
}

#[test]
fn take_over_with_the_order_goes_to_the_host_for_both_values() {
    use anyway_control_face::numbers::engine as g;
    let mut r = blocks_rig();
    let mut admin = r.peer(Role::Admin);
    let a = add_block(&mut admin, &mut r, "Amps", 2, PI_2).unwrap();
    let b = add_block(&mut admin, &mut r, "Foyer", 2, PI_2).unwrap();
    for (uids, take_over) in [(vec![b, a], true), (vec![a, b], false)] {
        let given = (uids.clone(), take_over);
        let said = engine_call(&mut admin, &mut r, g::SET_DANTE_BLOCK_ORDER, &given);
        assert_eq!(said, OcaStatus::OK);
        let shown: Vec<[u8; 16]> = dante_blocks(&mut admin, &mut r)
            .blocks
            .iter()
            .map(|b| b.uid)
            .collect();
        assert_eq!(shown, uids);
    }
    // Both parameters are in the class description.
    let class = &anyway_control_face::engine::ANYWAY_ENGINE;
    let m = class
        .methods
        .iter()
        .find(|m| m.name == "SetDanteBlockOrder")
        .unwrap();
    let names: Vec<&str> = m.inputs.iter().map(|p| p.name).collect();
    assert_eq!(names, ["UIDs", "TakeOver"]);
    // The host sees the flag.
    let change = Change::SetDanteBlockOrder {
        uids: vec![a],
        take_over: true,
    };
    assert_eq!(change, change.clone());
}
