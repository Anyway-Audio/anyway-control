// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Take, the sets, the place, the checks, the report, the clocks
//! heard, Identify, a send's address and its gaps: every layout there and
//! back, hostile bytes, and a device that does none of them.

use anyway_control_device::model::{
    object_numbers, oca_subscription_manager as sm, MethodId, OcaEvent, OcaEventID, OcaIODirection,
    OcaMultiMap, OcaNotificationDeliveryMode, OcaPortID, OcaStatus,
};
use anyway_control_device::ocp1::{
    decode_pdu, encode_pdu, from_bytes, to_bytes, Command, Decode, Encode, Params, Pdu,
};
use anyway_control_device::testing::Peer;
use anyway_control_device::{Device, DeviceInfo, Grant, Limits, Principal, Role, Via};
use anyway_control_face::numbers::{
    self, check, check_result, limits, objects, roles, routes as r, set_flags, set_line,
    take_result,
};
use anyway_control_face::request::{self, Request};
use anyway_control_face::testing::{VirtualEngine, VirtualHost, VirtualRoutes};
use anyway_control_face::wire::*;
use anyway_control_face::{
    announce, build, Change, ChangeSource, Face, FaceOptions, Host, MutexCell, NewSender, Notice,
    SendAt,
};

struct Rig {
    dev: Device,
    face: Face,
    host: MutexCell<VirtualHost>,
}

fn rig(set: impl FnOnce(&mut VirtualHost)) -> Rig {
    let mut h = VirtualHost::new([7; 16], 4, 4);
    h.set_engine(Some(VirtualEngine::default()));
    set(&mut h);
    let host = MutexCell::new(h);
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let face = build(&mut dev, host.clone(), FaceOptions::default()).unwrap();
    Rig { dev, face, host }
}

fn all_on(h: &mut VirtualHost) {
    h.shapes.routes = Some(VirtualRoutes {
        takes: true,
        sets: Some(Vec::new()),
        place: Some(place()),
        place_state: Some(PlaceStateEntry::default()),
        ..Default::default()
    });
}

impl Rig {
    fn peer(&mut self, role: Role) -> Peer {
        let grant = Grant::new(Principal::anonymous(), role, Via::Tcp);
        Peer::connect_as(&mut self.dev, grant)
    }

    fn ask<A: Params>(&mut self, p: &mut Peer, ono: u32, q: &Request<A>) -> Result<A, OcaStatus> {
        let (n, out) = self.raw(p, ono, q.method, q.param_count, &q.params)?;
        Ok(q.answer(n, &out).unwrap())
    }

    fn raw(
        &mut self,
        p: &mut Peer,
        ono: u32,
        method: MethodId,
        count: u8,
        params: &[u8],
    ) -> Result<(u8, Vec<u8>), OcaStatus> {
        let command = Command {
            handle: 0xF000_0000,
            target: ono,
            method,
            param_count: count,
            params,
        };
        let mut pdu = Vec::new();
        let commands = Pdu::Commands {
            response_required: true,
            messages: vec![command],
        };
        encode_pdu(&commands, &mut pdu).unwrap();
        for back in p.send_raw(&mut self.dev, &pdu) {
            if let Pdu::Responses(all) = decode_pdu(&back).unwrap().pdu {
                return match all[0].oca_status().unwrap() {
                    OcaStatus::OK => Ok((all[0].param_count, all[0].params.to_vec())),
                    s => Err(s),
                };
            }
        }
        panic!("no answer")
    }
}

fn key(channel: u16) -> SourceKey {
    SourceKey {
        device_id: [3; 16],
        uid: "a-send".into(),
        name: "Keys".into(),
        origin: "192.0.2.7".into(),
        session_id: 77,
        channel,
    }
}

fn a_take() -> TakeEntry {
    TakeEntry {
        format: FORMAT,
        number: [9; 8],
        set: [0; 16],
        name: "Song 2".into(),
        lines: vec![
            TakeLineEntry {
                output: 1,
                to: key(2),
                asked: true,
                expects: SourceKey::default(),
            },
            TakeLineEntry {
                output: 2,
                ..Default::default()
            },
        ],
    }
}

fn a_set() -> SetEntry {
    SetEntry {
        format: FORMAT,
        id: [1; 16],
        edit: [2; 16],
        earlier: vec![[4; 16]],
        name: "Monday é".into(),
        saved_by: "FOH".into(),
        sends: vec![SetSendEntry {
            device_id: [3; 16],
            device_name: "Stagebox A".into(),
            uid: "a-send".into(),
            name: "Keys".into(),
            origin: "192.0.2.7".into(),
            session_id: 77,
            channels: vec!["Left".into(), "Right".into()],
        }],
        devices: vec![SetDeviceEntry {
            device_id: [0; 16],
            name: "Monitors".into(),
            location: "Rack 2".into(),
            outputs: vec![SetOutputEntry {
                number: 257,
                name: "Phones".into(),
            }],
            lines: vec![
                SetLine::Route {
                    output: 1,
                    source: Some((0, 2)),
                }
                .entry(),
                SetLine::Route {
                    output: 2,
                    source: None,
                }
                .entry(),
                SetLine::Undo {
                    output: 257,
                    source: None,
                    made: Some((0, 1)),
                }
                .entry(),
                SetLineEntry {
                    kind: 200,
                    data: vec![1, 2, 3],
                },
            ],
        }],
        ..Default::default()
    }
}

fn place() -> PlaceEntry {
    PlaceEntry {
        format: FORMAT,
        device_id: [5; 16],
        number: 3,
        version: "1.0.0".into(),
        patch: anyway_control_device::model::OcaLongBlob(b"version = 6\n".to_vec()),
        labels: anyway_control_device::model::OcaLongBlob(Vec::new()),
    }
}

/// There and back; every cut and every byte turned over reads as
/// something or as an error, and what reads encodes again.
fn round<T: Encode + Decode + PartialEq + std::fmt::Debug>(v: &T) {
    let bytes = to_bytes(v).unwrap();
    assert_eq!(&from_bytes::<T>(&bytes).unwrap(), v);
    for n in 0..bytes.len() {
        assert!(from_bytes::<T>(&bytes[..n]).is_err(), "cut at {n}");
        for turn in [0xFF, 0x80, 0x01] {
            let mut other = bytes.clone();
            other[n] ^= turn;
            if let Ok(v) = from_bytes::<T>(&other) {
                to_bytes(&v).unwrap();
            }
        }
    }
}

fn a_check() -> CheckEntry {
    CheckEntry {
        kind: check::CABLE,
        result: check_result::WARN,
        endpoint: 0,
        age: 4,
        text: "The cable runs at 100 Mbit/s.".into(),
        parts: vec![PartEntry::default()],
    }
}

#[test]
fn every_layout_reads_back_and_hostile_bytes_are_refused() {
    // The seeds of the fuzz target `shapes`.
    if let Some(dir) = std::env::var_os("ANYWAY_WRITE_SEEDS") {
        let seed = |name: &str, which: u8, bytes: Vec<u8>| {
            let path = std::path::Path::new(&dir).join(name);
            std::fs::write(path, [vec![which], bytes].concat()).unwrap();
        };
        seed("take", 0, to_bytes(&a_take()).unwrap());
        seed("set", 1, to_bytes(&a_set()).unwrap());
        seed("place", 2, to_bytes(&place()).unwrap());
        seed("checks", 4, to_bytes(&vec![a_check()]).unwrap());
    }
    round(&a_take());
    round(&TakeAnswerEntry {
        format: FORMAT,
        applied: true,
        undo: [8; 16],
        results: vec![TakeResultEntry {
            output: 1,
            result: take_result::DONE,
            matched: 1,
        }],
    });
    round(&a_set());
    round(&a_set().head());
    round(&place());
    round(&PlaceStateEntry {
        device_id: [1; 16],
        number: 2,
        state: 1,
        other: "192.0.2.1".into(),
    });
    round(&a_check());
    round(&ReportEntry {
        format: FORMAT,
        cut: true,
        text: anyway_control_device::model::OcaLongBlob(b"name-1".to_vec()),
        codes: vec![ReportCodeEntry {
            code: "name-1".into(),
            value: "Stagebox A".into(),
        }],
    });
    round(&ClockHeardEntry {
        address: "192.0.2.9".into(),
        answered: true,
        ..Default::default()
    });
}

#[test]
fn a_sets_lines_read_back_and_an_unknown_kind_is_kept() {
    let s = a_set();
    let lines = &s.devices[0].lines;
    assert_eq!(
        lines[2].read(),
        Some(SetLine::Undo {
            output: 257,
            source: None,
            made: Some((0, 1))
        })
    );
    assert_eq!(lines[3].read(), None);
    // A later version's longer line of a kind known: what is known is read.
    let mut longer = lines[0].clone();
    longer.data.extend([1, 2, 3]);
    assert_eq!(longer.read(), lines[0].read());
    let mut short = lines[0].clone();
    short.data.pop();
    assert_eq!(short.read(), None);
    assert_eq!(s.line_count(), 4);
}

#[test]
fn kept_bytes_say_whether_they_are_damaged_or_a_later_programs() {
    let mut bytes = to_bytes(&a_set()).unwrap();
    assert_eq!(from_kept::<SetEntry>(&bytes), Ok(a_set()));
    bytes.push(0);
    assert_eq!(from_kept::<SetEntry>(&bytes), Err(KeptError::Damaged));
    bytes[0] = 2;
    assert_eq!(from_kept::<SetEntry>(&bytes), Err(KeptError::Newer(2)));
    bytes[0] = 0;
    assert_eq!(from_kept::<SetEntry>(&bytes), Err(KeptError::Damaged));
    assert_eq!(from_kept::<SetEntry>(&[]), Err(KeptError::Damaged));
}

#[test]
fn what_a_set_may_not_hold() {
    use anyway_control_face::routes::check_set;
    type Spoil = fn(&mut SetEntry);
    assert_eq!(check_set(&a_set()), Ok(()));
    let bad: [(Spoil, OcaStatus); 17] = [
        (|s| s.format = 2, OcaStatus::ParameterOutOfRange),
        (|s| s.id = [0; 16], OcaStatus::ParameterError),
        (|s| s.edit = [0; 16], OcaStatus::ParameterError),
        (|s| s.earlier.push(s.edit), OcaStatus::ParameterError),
        (
            |s| s.earlier = vec![[7; 16]; 9],
            OcaStatus::ParameterOutOfRange,
        ),
        (|s| s.name = " ".into(), OcaStatus::ParameterError),
        (|s| s.name = "a\nb".into(), OcaStatus::ParameterError),
        (|s| s.name = "é".repeat(65), OcaStatus::ParameterOutOfRange),
        (|s| s.flags = set_flags::DELETED, OcaStatus::ParameterError),
        (|s| s.sends.clear(), OcaStatus::ParameterError),
        (
            |s| s.sends[0].channels[0] = "\0".into(),
            OcaStatus::ParameterError,
        ),
        (|s| s.devices[0].name.clear(), OcaStatus::ParameterError),
        (
            |s| {
                s.devices[0].device_id = [6; 16];
                s.devices.push(s.devices[0].clone());
            },
            OcaStatus::ParameterError,
        ),
        (
            |s| s.devices[0].outputs[0].number = 0,
            OcaStatus::ParameterError,
        ),
        (
            |s| {
                let again = s.devices[0].lines[0].clone();
                s.devices[0].lines.push(again);
            },
            OcaStatus::ParameterError,
        ),
        (
            |s| s.devices[0].lines[0].data.truncate(3),
            OcaStatus::ParameterError,
        ),
        (
            |s| {
                let line = SetLineEntry {
                    kind: 200,
                    data: Vec::new(),
                };
                s.devices[0].lines = vec![line; limits::SET_LINES + 1];
            },
            OcaStatus::ParameterOutOfRange,
        ),
    ];
    for (i, (spoil, status)) in bad.iter().enumerate() {
        let mut s = a_set();
        spoil(&mut s);
        assert_eq!(check_set(&s), Err(*status), "case {i}");
    }
    let mark = SetEntry {
        flags: set_flags::DELETED,
        name: String::new(),
        sends: Vec::new(),
        devices: Vec::new(),
        ..a_set()
    };
    assert_eq!(check_set(&mark), Ok(()));
}

#[test]
fn a_device_that_does_none_of_it_says_so() {
    let mut r = rig(|_| {});
    let mut p = r.peer(Role::Admin);
    assert!(r.face.routes.is_none() && r.face.identify.is_none());
    let none = Err(OcaStatus::NotImplemented);
    assert_eq!(r.ask(&mut p, objects::DEVICE, &request::get_checks()), none);
    let report = r.ask(&mut p, objects::DEVICE, &request::get_report());
    assert_eq!(report, Err(OcaStatus::NotImplemented));
    let clocks = request::get_clocks_heard(0, 64).unwrap();
    let heard = r.ask(&mut p, objects::ENGINE, &clocks);
    assert_eq!(heard, Err(OcaStatus::NotImplemented));

    // With the object, and nothing behind it: never OK, whatever is sent.
    let mut r = rig(|h| h.shapes.routes = Some(VirtualRoutes::default()));
    let mut p = r.peer(Role::Admin);
    for method in 2..=9 {
        let id = MethodId {
            level: 3,
            index: method,
        };
        let got = r.raw(&mut p, objects::ROUTES, id, 0, &[]);
        assert_eq!(got.unwrap_err(), OcaStatus::NotImplemented, "3.{method}");
    }
    let id = MethodId {
        level: 3,
        index: 10,
    };
    let got = r.raw(&mut p, objects::ROUTES, id, 0, &[]);
    assert_eq!(got.unwrap_err(), OcaStatus::BadMethod);
}

#[test]
fn who_may_do_what() {
    let mut rg = rig(|h| {
        all_on(h);
        h.shapes.report = Some(ReportEntry::default());
    });
    let (mut viewer, mut operator) = (rg.peer(Role::Viewer), rg.peer(Role::Operator));
    let denied = OcaStatus::PermissionDenied;
    let take = request::take(&a_take()).unwrap();
    let put = request::put_set(&a_set()).unwrap();
    let places = request::take_place(&place(), 0).unwrap();
    let plays = request::set_place_plays(true).unwrap();
    let ono = objects::ROUTES;
    assert_eq!(rg.ask(&mut viewer, ono, &take).unwrap_err(), denied);
    assert_eq!(rg.ask(&mut viewer, ono, &put).unwrap_err(), denied);
    let report = request::get_report();
    let got = rg.ask(&mut viewer, objects::DEVICE, &report);
    assert_eq!(got.unwrap_err(), denied);
    rg.ask(&mut operator, objects::DEVICE, &report).unwrap();
    let got = rg.ask(&mut operator, ono, &request::get_place());
    assert_eq!(got.unwrap_err(), denied);
    assert_eq!(rg.ask(&mut operator, ono, &places).unwrap_err(), denied);
    assert_eq!(rg.ask(&mut operator, ono, &plays).unwrap_err(), denied);
    rg.ask(&mut viewer, ono, &request::get_sets()).unwrap();
    // The proof of who answers is there for everybody.
    rg.ask(&mut viewer, ono, &request::get_place_state())
        .unwrap();
    rg.ask(&mut operator, ono, &put).unwrap();
    // A protected set is an administrator's, to make and to change.
    let protected = SetEntry {
        flags: set_flags::PROTECTED,
        edit: [3; 16],
        earlier: vec![[2; 16]],
        ..a_set()
    };
    let put = request::put_set(&protected).unwrap();
    assert_eq!(rg.ask(&mut operator, ono, &put).unwrap_err(), denied);
    let mut admin = rg.peer(Role::Admin);
    rg.ask(&mut admin, ono, &put).unwrap();
    let open = SetEntry {
        flags: 0,
        edit: [6; 16],
        earlier: vec![[3; 16]],
        ..a_set()
    };
    let put = request::put_set(&open).unwrap();
    assert_eq!(rg.ask(&mut operator, ono, &put).unwrap_err(), denied);
}

#[test]
fn a_take_is_checked_and_answered_and_the_same_again() {
    let mut rg = rig(all_on);
    let mut p = rg.peer(Role::Operator);
    let ono = objects::ROUTES;
    let q = request::take(&a_take()).unwrap();
    let (a,) = rg.ask(&mut p, ono, &q).unwrap();
    assert!(a.applied && a.results.len() == 2);
    assert_eq!(rg.ask(&mut p, ono, &q).unwrap(), (a,));
    let taken = |rg: &Rig| rg.host.lock().shapes.routes.as_ref().unwrap().taken.len();
    assert_eq!(taken(&rg), 1);

    type Spoil = fn(&mut TakeEntry);
    let bad: [(Spoil, OcaStatus); 9] = [
        (|t| t.format = 2, OcaStatus::ParameterOutOfRange),
        (|t| t.format = 0, OcaStatus::ParameterOutOfRange),
        (|t| t.number = [0; 8], OcaStatus::ParameterError),
        (|t| t.lines.clear(), OcaStatus::ParameterError),
        (|t| t.lines[1].output = 1, OcaStatus::ParameterError),
        (|t| t.lines[1].output = 0, OcaStatus::ParameterError),
        (|t| t.lines[0].to.channel = 0, OcaStatus::ParameterError),
        (
            |t| t.lines[0].to.name = "\n".into(),
            OcaStatus::ParameterError,
        ),
        (
            |t| {
                t.lines = (1..=limits::TAKE_LINES as u16 + 1)
                    .map(|output| TakeLineEntry {
                        output,
                        ..Default::default()
                    })
                    .collect();
            },
            OcaStatus::ParameterOutOfRange,
        ),
    ];
    for (i, (spoil, status)) in bad.iter().enumerate() {
        let mut t = a_take();
        spoil(&mut t);
        let got = rg.ask(&mut p, ono, &request::take(&t).unwrap());
        assert_eq!(got.unwrap_err(), *status, "case {i}");
    }
    for n in 0..q.params.len() {
        assert!(rg.raw(&mut p, ono, r::TAKE, 1, &q.params[..n]).is_err());
    }
    assert_eq!(taken(&rg), 1);
}

#[test]
fn a_set_is_kept_told_and_not_written_over_from_another_edit() {
    let mut rg = rig(all_on);
    let mut p = rg.peer(Role::Operator);
    let ono = objects::ROUTES;
    let put = |s: &SetEntry| request::put_set(s).unwrap();
    rg.ask(&mut p, ono, &put(&a_set())).unwrap();
    let (n, heads) = rg.ask(&mut p, ono, &request::get_sets()).unwrap();
    assert_eq!((n, heads), (1, vec![a_set().head()]));
    let got = rg.ask(&mut p, ono, &request::get_set(&[1; 16]).unwrap());
    assert_eq!(got.unwrap(), (a_set(),));
    let got = rg.ask(&mut p, ono, &request::get_set(&[2; 16]).unwrap());
    assert_eq!(got.unwrap_err(), OcaStatus::ParameterOutOfRange);
    // The answer was lost: the same again is OK and changes nothing.
    rg.ask(&mut p, ono, &put(&a_set())).unwrap();
    let other = SetEntry {
        edit: [9; 16],
        ..a_set()
    };
    let got = rg.ask(&mut p, ono, &put(&other));
    assert_eq!(got.unwrap_err(), OcaStatus::InvalidRequest);
    let next = SetEntry {
        earlier: vec![[2; 16], [4; 16]],
        ..other
    };
    rg.ask(&mut p, ono, &put(&next)).unwrap();
    assert_eq!(rg.ask(&mut p, ono, &request::get_sets()).unwrap().0, 2);
    // Only an engine makes one for Undo.
    let undo = SetEntry {
        id: [8; 16],
        flags: set_flags::UNDO,
        ..a_set()
    };
    let got = rg.ask(&mut p, ono, &put(&undo));
    assert_eq!(got.unwrap_err(), OcaStatus::ParameterError);
}

#[test]
fn a_place_is_given_taken_and_silenced() {
    let mut rg = rig(all_on);
    let mut p = rg.peer(Role::Admin);
    let ono = objects::ROUTES;
    let (given,) = rg.ask(&mut p, ono, &request::get_place()).unwrap();
    assert_eq!(given, place());
    rg.ask(&mut p, ono, &request::take_place(&given, 9).unwrap())
        .unwrap();
    let (state,) = rg.ask(&mut p, ono, &request::get_place_state()).unwrap();
    assert_eq!((state.device_id, state.number), (place().device_id, 10));
    // No room for one more.
    let q = request::take_place(&given, limits::PLACE_NUMBER).unwrap();
    let got = rg.ask(&mut p, ono, &q);
    assert_eq!(got.unwrap_err(), OcaStatus::ParameterOutOfRange);
    let mut not_text = given;
    not_text.patch.0 = vec![0xFF];
    let got = rg.ask(&mut p, ono, &request::take_place(&not_text, 0).unwrap());
    assert_eq!(got.unwrap_err(), OcaStatus::ParameterError);
}

#[test]
fn checks_are_raised_for_what_they_say_and_not_for_their_age() {
    let mut rg = rig(|h| h.shapes.checks = Some(vec![a_check()]));
    let mut p = rg.peer(Role::Viewer);
    let (checks,) = rg
        .ask(&mut p, objects::DEVICE, &request::get_checks())
        .unwrap();
    assert_eq!(checks, vec![a_check()]);
    let event = OcaEvent {
        emitter_o_no: objects::DEVICE,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let how = (event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new());
    let manager = object_numbers::SUBSCRIPTION_MANAGER;
    let () = p
        .call(&mut rg.dev, manager, sm::ADD_SUBSCRIPTION2, &how)
        .unwrap();
    let mut raised = |rg: &mut Rig, check: CheckEntry| {
        rg.host.lock().shapes.checks = Some(vec![check; 65]);
        rg.host.lock().notify(Notice::Checks);
        announce(&mut rg.dev, &rg.face, &rg.host);
        p.poll(&mut rg.dev);
        p.take_notifications().len()
    };
    assert_eq!(raised(&mut rg, a_check()), 1, "64 now");
    let older = CheckEntry {
        age: 5,
        ..a_check()
    };
    assert_eq!(raised(&mut rg, older), 0);
    let good = CheckEntry {
        result: check_result::GOOD,
        ..a_check()
    };
    assert_eq!(raised(&mut rg, good), 1);
}

#[test]
fn a_check_nobody_made_or_an_old_one_is_not_checked() {
    assert_eq!(CheckEntry::default().result, check_result::NOT_CHECKED);
    let good = check_result::GOOD;
    assert_eq!(check::result(check::CLOCK, good, 10), good);
    assert_eq!(check::result(check::CLOCK, good, 11), 0);
    assert_eq!(check::result(check::CLOCK, 4, 0), 0);
    assert_eq!(check::result(1, good, 100_000), good);
}

#[test]
fn identify_is_the_standards_and_the_devices_code_ends_it() {
    let mut rg = rig(|h| h.shapes.identify = Some("Screen".into()));
    let handle = rg.face.identify.expect("the object");
    assert_eq!(handle.ono(), objects::IDENTIFY);
    assert_eq!(rg.dev.tree().role(objects::IDENTIFY), Some(roles::IDENTIFY));
    assert!(!rg.dev.with(handle, |i, _| i.active()));
}

fn map(entries: &[(u16, u16)]) -> OcaMultiMap<u16, OcaPortID> {
    let port = |index| OcaPortID {
        direction: OcaIODirection::Input,
        index,
    };
    OcaMultiMap(entries.iter().map(|&(ch, n)| (ch, port(n))).collect())
}

fn a_send(rg: &mut Rig) -> u32 {
    let change = Change::AddSender {
        sender: NewSender {
            name: "Keys".into(),
            enabled: true,
            sources: vec![1, 2, 3],
        },
        at: SendAt::default(),
    };
    let src = ChangeSource::device();
    let mut h = rg.host.lock();
    let now = h.now();
    match h.apply(now, &src, change).unwrap() {
        anyway_control_face::Applied::Endpoint(id) => id.0,
        other => panic!("{other:?}"),
    }
}

fn sources(rg: &Rig) -> Vec<u16> {
    let mut all = Vec::new();
    rg.host
        .lock()
        .senders(&mut |_, c, _| all = c.sources.clone());
    all
}

#[test]
fn a_channel_goes_out_of_a_send_and_the_others_keep_their_numbers() {
    use anyway_control_device::model::oca_media_transport_application as t;
    for gaps in [false, true] {
        let mut rg = rig(|h| {
            h.shapes.send_gaps = gaps;
            all_on(h);
        });
        let id = a_send(&mut rg);
        let mut p = rg.peer(Role::Operator);
        let clear = to_bytes(&(id)).unwrap();
        let mut params = clear.clone();
        map(&[]).encode(&mut params).unwrap();
        map(&[(1, 1)]).encode(&mut params).unwrap();
        let m = r::CHANGE_ENDPOINT_CHANNEL_MAP;
        let got = rg.raw(&mut p, objects::ROUTES, m, 3, &params);
        let mut whole = clear;
        map(&[(3, 3)]).encode(&mut whole).unwrap();
        if gaps {
            got.unwrap();
            assert_eq!(sources(&rg), [0, 2, 3]);
            let m = t::SET_ENDPOINT_CHANNEL_MAP;
            rg.raw(&mut p, objects::STREAMS, m, 2, &whole).unwrap();
            assert_eq!(sources(&rg), [0, 0, 3]);
        } else {
            assert_eq!(got.unwrap_err(), OcaStatus::ParameterOutOfRange);
            assert_eq!(sources(&rg), [1, 2, 3]);
        }
    }
}

#[test]
fn a_send_moves_only_on_a_host_that_moves_sends_and_only_to_multicast() {
    use anyway_control_device::model::oca_media_transport_application as t;
    let text = |rest: &str| format!("anyway-route-send 1\nname: Keys\n{rest}\n").into_bytes();
    let mut rg = rig(|_| {});
    let id = a_send(&mut rg);
    let mut p = rg.peer(Role::Operator);
    let mut to = |rg: &mut Rig, data: Vec<u8>| {
        let mut params = to_bytes(&id).unwrap();
        data.encode(&mut params).unwrap();
        let m = t::SET_ENDPOINT_ADAPTATION_DATA;
        rg.raw(&mut p, objects::STREAMS, m, 2, &params).map(|_| ())
    };
    let good = text("group: 239.1.2.3\nport: 5006");
    assert_eq!(to(&mut rg, good.clone()), Err(OcaStatus::ParameterError));
    rg.host.lock().shapes.moves_sends = true;
    assert_eq!(to(&mut rg, good), Ok(()));
    let mut at = String::new();
    rg.host
        .lock()
        .senders(&mut |_, c, _| at = format!("{}:{}", c.group, c.port));
    assert_eq!(at, "239.1.2.3:5006");
    for (bad, status) in [
        (text(""), OcaStatus::ParameterError),
        (
            text("group: 239.1.2.4\nsession: 5"),
            OcaStatus::ParameterError,
        ),
        (text("group: 192.0.2.1"), OcaStatus::ParameterOutOfRange),
        (text("group: 224.0.0.1"), OcaStatus::ParameterOutOfRange),
        (Vec::new(), OcaStatus::ParameterError),
        (
            b"anyway-route-send 1\nname: Other\ngroup: 239.1.2.4\n".to_vec(),
            OcaStatus::ParameterError,
        ),
    ] {
        assert_eq!(to(&mut rg, bad), Err(status));
    }
}

#[test]
fn the_largest_messages() {
    let long = "n".repeat(63);
    let source = SourceKey {
        uid: "u".repeat(36),
        name: long.clone(),
        origin: "2001:db8:1111:2222:3333:4444:5555:6666".into(),
        ..key(1)
    };
    let mut take = a_take();
    take.lines = (1..=64)
        .map(|output| TakeLineEntry {
            output,
            to: source.clone(),
            asked: true,
            expects: source.clone(),
        })
        .collect();
    let small = to_bytes(&take).unwrap().len();
    let one = take.lines[0].clone();
    take.lines = vec![one; limits::TAKE_LINES];
    let large = to_bytes(&take).unwrap().len();
    println!(
        "Take: 64 lines {small} bytes, {} lines {large}",
        limits::TAKE_LINES
    );
    let head = SetHeadEntry {
        name: "é".repeat(64),
        saved_by: long,
        ..a_set().head()
    };
    let list = to_bytes(&vec![head; 2 * limits::SETS + limits::UNDOS_KEPT]).unwrap();
    println!("GetSets, full: {} bytes", list.len());
    assert!(large <= limits::SET_BYTES && list.len() < 64 * 1024);
    assert_eq!(set_line::NOTHING, u16::MAX);
}

fn part(message: u16, name: &str) -> PartEntry {
    PartEntry {
        message,
        details: vec![DetailEntry {
            slot: 0,
            kind: numbers::detail_kind::NAME,
            number: 0,
            text: name.into(),
        }],
    }
}

#[test]
fn a_text_says_what_it_is_by_number() {
    let long = |n: usize| part(1300, &"x".repeat(n));
    let mut known = std::collections::BTreeMap::from([
        ("added".to_string(), vec![part(1300, "Desk")]),
        ("too long".to_string(), vec![long(4096)]),
        ("many".to_string(), vec![part(1, "a"); 17]),
    ]);
    for i in 0..16 {
        known.insert(format!("big {i}"), vec![long(4000)]);
    }
    let mut r = rig(|h| h.shapes.texts = Some(known));
    let mut p = r.peer(Role::Viewer);
    let mut ask = |texts: &[String]| {
        let (all,) = r
            .ask(
                &mut p,
                objects::DEVICE,
                &request::get_text_details(texts).unwrap(),
            )
            .unwrap();
        all.into_iter().map(|e| e.parts).collect::<Vec<_>>()
    };
    // In the order asked, and nothing for what it does not know, or what is past the bounds.
    let asked = ["other", "added", "too long", "many"].map(String::from);
    let none = Vec::new();
    let want = [none.clone(), vec![part(1300, "Desk")], none.clone(), none];
    assert_eq!(ask(&asked), want);
    assert!(ask(&[]).is_empty());
    assert_eq!(ask(&vec!["other".to_string(); 99]).len(), 16);
    // Full: the rest is asked again, and every answer has something.
    let big: Vec<String> = (0..16).map(|i| format!("big {i}")).collect();
    assert_eq!(ask(&big).len(), 3);
    assert_eq!(ask(&big[3..]).len(), 3);

    let mut r = rig(|_| {});
    let mut p = r.peer(Role::Viewer);
    let none = r.ask(
        &mut p,
        objects::DEVICE,
        &request::get_text_details(&asked).unwrap(),
    );
    assert_eq!(none, Err(OcaStatus::NotImplemented));
}

#[test]
fn a_session_learns_why_its_command_was_refused() {
    let reason = ReasonEntry {
        text: "the patch file decides".into(),
        parts: vec![part(1023, "a")],
    };
    let mut r = rig(|h| h.shapes.reason = Some(reason.clone()));
    let (mut p, mut other) = (r.peer(Role::Admin), r.peer(Role::Admin));
    let none = Ok((RefusalEntry::default(),));
    assert_eq!(
        r.ask(&mut p, objects::DEVICE, &request::get_refusal()),
        none
    );
    // Refused by the face, and the host says why.
    let m = numbers::device::SET_LINK_OFFSET;
    let params = [9999u32.to_be_bytes(), 1000u32.to_be_bytes()].concat();
    let status = r.raw(&mut p, objects::DEVICE, m, 2, &params).unwrap_err();
    let want = RefusalEntry {
        ono: objects::DEVICE,
        level: 3,
        index: 11,
        status: status as u8,
        reason: reason.clone(),
    };
    for _ in 0..2 {
        let said = r.ask(&mut p, objects::DEVICE, &request::get_refusal());
        assert_eq!(said, Ok((want.clone(),)));
    }
    // The other session's business it is not.
    assert_eq!(
        r.ask(&mut other, objects::DEVICE, &request::get_refusal()),
        none
    );
    // No object there: the status alone, and not the reason of before.
    let status = r.raw(&mut p, 60_000, m, 0, &[]).unwrap_err();
    let want = RefusalEntry {
        ono: 60_000,
        status: status as u8,
        reason: ReasonEntry::default(),
        ..want
    };
    let said = r.ask(&mut p, objects::DEVICE, &request::get_refusal());
    assert_eq!(said, Ok((want,)));
    // The layout, byte by byte: it never changes once released.
    let small = RefusalEntry {
        ono: 0x0102_0304,
        level: 3,
        index: 7,
        status: 9,
        reason: ReasonEntry {
            text: "no".into(),
            parts: vec![PartEntry {
                message: 1004,
                details: Vec::new(),
            }],
        },
    };
    let bytes = [
        1, 2, 3, 4, 0, 3, 0, 7, 9, 0, 2, b'n', b'o', 0, 1, 3, 236, 0, 0,
    ];
    assert_eq!(to_bytes(&small).unwrap(), bytes);
    let entry = TextDetailsEntry {
        parts: small.reason.parts.clone(),
    };
    assert_eq!(to_bytes(&entry).unwrap(), [0, 1, 3, 236, 0, 0]);
}
