// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Row C7 (AES70-1-2024, the compatibility rules of its introduction): a
//! controller acts at the version of the device it meets. The client reads
//! what the device says its version is (`GetOcaVersion` and the class
//! versions of the device manager and the subscription manager) and uses
//! the methods that version has: an older device is not first asked for
//! what AES70-2024 added, and a newer one is left alone outside what the
//! client's own model knows.

#![allow(deprecated)]

mod support;

use anyway_control_client::mirror::{MirrorLimits, MirrorState};
use anyway_control_client::{
    Connection, DeviceVersion, Error, Event, Identity, IdentityAnswer, IdentityRead,
    IdentityReader, Limits, Style, VersionRead, VersionReader,
};
use anyway_control_model::{
    oca_device_manager as dm, oca_root, oca_subscription_manager as sm, OcaClassID,
    OcaClassIdentification, OcaModelDescription, OcaStatus, OCA_DEVICE_MANAGER,
    OCA_SUBSCRIPTION_MANAGER, OCA_VERSION,
};
use support::mirror::{amp, base, one, refuse, Reply, Rig, Scripted, PROPERTY_CHANGED};
use support::{Script, Sent};

const DEVICE_MANAGER: u32 = 1;
const SUBSCRIPTION_MANAGER: u32 = 4;

fn version(oca: Option<u16>, manager: Option<u16>, subscriptions: Option<u16>) -> DeviceVersion {
    let mut v = DeviceVersion::default();
    v.oca_version = oca;
    v.device_manager = manager;
    v.subscription_manager = subscriptions;
    v
}

fn class(id: &[u16], version: u16) -> Reply {
    one(&OcaClassIdentification {
        class_id: OcaClassID(id.to_vec()),
        class_version: version,
    })
}

/// What a device of AES70-2018 answers to the version reads and to the
/// identity it has; `None` for anything else.
fn older(c: &Sent) -> Option<Reply> {
    Some(match (c.target, c.method) {
        (DEVICE_MANAGER, dm::GET_OCA_VERSION) => one(&2u16),
        (DEVICE_MANAGER, oca_root::GET_CLASS_IDENTIFICATION) => {
            class(OCA_DEVICE_MANAGER.class_id, 2)
        }
        (SUBSCRIPTION_MANAGER, oca_root::GET_CLASS_IDENTIFICATION) => {
            class(OCA_SUBSCRIPTION_MANAGER.class_id, 2)
        }
        (DEVICE_MANAGER, dm::GET_MODEL_DESCRIPTION) => one(&OcaModelDescription {
            manufacturer: String::from("Maker"),
            name: String::from("Old Box"),
            version: String::from("1.2"),
        }),
        (DEVICE_MANAGER, dm::GET_SERIAL_NUMBER) => one(&String::from("0007")),
        (DEVICE_MANAGER, dm::GET_DEVICE_NAME) => one(&String::from("Rack 3")),
        _ => return None,
    })
}

/// Answers the commands `conn` sent with `respond` and returns its events.
fn round(
    conn: &mut Connection,
    script: &mut Script,
    mut respond: impl FnMut(&Sent) -> Reply,
) -> (Vec<Sent>, Vec<Event>) {
    let sent = script.read(conn);
    for s in &sent {
        let (status, count, params) = respond(s);
        conn.receive(&Script::answer(s.handle, status, count, &params), 0);
    }
    let events = std::iter::from_fn(|| conn.poll_event()).collect();
    (sent, events)
}

/// C7: the version is three reads, `GetOcaVersion` (3.1) of the device
/// manager and `GetClassIdentification` (1.1) of the device manager and of
/// the subscription manager; a read the device refuses leaves its part
/// unknown.
#[test]
fn c7_the_version_is_three_reads_and_a_refusal_leaves_its_part_unknown() {
    let mut conn = Connection::new(Limits::default(), 0);
    let mut script = Script::new();
    let mut reader = VersionReader::default();
    assert!(!reader.is_done());
    let mut tokens = Vec::new();
    for r in VersionRead::ALL {
        tokens.push((r, conn.send(r.call(), 0).unwrap()));
    }
    let (sent, events) = round(&mut conn, &mut script, |c| match (c.target, c.method) {
        (DEVICE_MANAGER, dm::GET_OCA_VERSION) => refuse(OcaStatus::NotImplemented),
        _ => older(c).unwrap(),
    });
    let asked: Vec<_> = sent.iter().map(|c| (c.target, c.method)).collect();
    assert_eq!(
        asked,
        [
            (DEVICE_MANAGER, dm::GET_OCA_VERSION),
            (DEVICE_MANAGER, oca_root::GET_CLASS_IDENTIFICATION),
            (SUBSCRIPTION_MANAGER, oca_root::GET_CLASS_IDENTIFICATION),
        ]
    );
    for e in events {
        let Event::Answer { id, result } = e else {
            panic!("{e:?}");
        };
        let at = tokens.iter().position(|(_, t)| t.id() == id).unwrap();
        let (r, t) = tokens.remove(at);
        reader.take(r, t.finish(result));
    }
    assert!(reader.is_done());
    assert_eq!(reader.version(), version(None, Some(2), Some(2)));
}

/// C7, rule 1: what each version means. `AddSubscription2` came with
/// version 3 of the subscription manager and `GetProduct` and
/// `GetManufacturer` with version 3 of the device manager (the marks of
/// AES70-2-2024 Annex A); an unknown version decides nothing.
#[test]
fn c7_what_a_version_says_about_the_methods_a_device_has() {
    let unknown = DeviceVersion::default();
    assert_eq!(unknown.subscription_style(), None);
    assert_eq!(unknown.has_product(), None);
    assert!(!unknown.is_newer());

    let old = version(Some(2), Some(2), Some(2));
    assert_eq!(old.subscription_style(), Some(Style::Old));
    assert_eq!(old.has_product(), Some(false));
    assert!(!old.is_newer());

    let ours = version(
        Some(OCA_VERSION),
        Some(OCA_DEVICE_MANAGER.version),
        Some(OCA_SUBSCRIPTION_MANAGER.version),
    );
    assert_eq!(ours.subscription_style(), Some(Style::New));
    assert_eq!(ours.has_product(), Some(true));
    assert!(!ours.is_newer());

    // Rule 2: a newer device has all the client's model has.
    for newer in [
        version(Some(OCA_VERSION + 1), None, None),
        version(None, Some(OCA_DEVICE_MANAGER.version + 1), None),
        version(None, None, Some(OCA_SUBSCRIPTION_MANAGER.version + 1)),
    ] {
        assert!(newer.is_newer(), "{newer:?}");
    }
    let newer = version(Some(9), Some(9), Some(9));
    assert_eq!(newer.subscription_style(), Some(Style::New));
    assert_eq!(newer.has_product(), Some(true));
}

/// C7, rule 1: told the device is older, the connection's first subscribe
/// is `AddSubscription` (3.1), not a probe with `AddSubscription2` (3.8).
#[test]
fn c7_an_older_device_is_subscribed_the_old_way_at_once() {
    let mut conn = Connection::new(Limits::default(), 0);
    let mut script = Script::new();
    conn.assume_version(&version(Some(2), Some(2), Some(2)));
    assert_eq!(
        conn.style(),
        None,
        "a subscribe settles it, not the version"
    );
    let id = conn.subscribe(4096, PROPERTY_CHANGED, 0).unwrap();
    let (sent, events) = round(&mut conn, &mut script, |_| (0, 0, Vec::new()));
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].target, sent[0].method),
        (SUBSCRIPTION_MANAGER, sm::ADD_SUBSCRIPTION)
    );
    assert!(matches!(
        &events[..],
        [Event::Answer { id: i, result: Ok(_) }] if *i == id
    ));
    assert_eq!(conn.style(), Some(Style::Old));
}

/// C7: the version is a hint, not a verdict. A device that says it is
/// older and refuses the old method is asked once in the new style, which
/// then holds for good; a second refusal is the subscribe's answer.
#[test]
fn c7_a_device_that_refuses_the_old_way_is_asked_the_new_way_once() {
    let mut conn = Connection::new(Limits::default(), 0);
    let mut script = Script::new();
    conn.assume_version(&version(None, None, Some(2)));
    conn.subscribe(4096, PROPERTY_CHANGED, 0).unwrap();
    let (sent, events) = round(&mut conn, &mut script, |_| {
        refuse(OcaStatus::NotImplemented)
    });
    assert_eq!(sent[0].method, sm::ADD_SUBSCRIPTION);
    assert!(events.is_empty(), "{events:?}");
    let (sent, events) = round(&mut conn, &mut script, |_| (0, 0, Vec::new()));
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, sm::ADD_SUBSCRIPTION2);
    assert!(matches!(&events[..], [Event::Answer { result: Ok(_), .. }]));
    assert_eq!(conn.style(), Some(Style::New));

    // Refused both ways: no third try.
    let mut conn = Connection::new(Limits::default(), 0);
    let mut script = Script::new();
    conn.assume_version(&version(None, None, Some(2)));
    conn.subscribe(4096, PROPERTY_CHANGED, 0).unwrap();
    let mut methods = Vec::new();
    let mut answers = Vec::new();
    loop {
        let (sent, events) = round(&mut conn, &mut script, |_| refuse(OcaStatus::BadMethod));
        if sent.is_empty() && events.is_empty() {
            break;
        }
        methods.extend(sent.iter().map(|c| c.method));
        answers.extend(events);
    }
    assert_eq!(methods, [sm::ADD_SUBSCRIPTION, sm::ADD_SUBSCRIPTION2]);
    assert!(matches!(
        &answers[..],
        [Event::Answer {
            result: Err(Error::Status(OcaStatus::BadMethod)),
            ..
        }]
    ));
}

/// C7: a device of the client's own version, of a newer one, or of no
/// known version is subscribed as before, `AddSubscription2` first; and a
/// version given after the style is settled changes nothing.
#[test]
fn c7_a_current_newer_or_unknown_version_subscribes_the_new_way() {
    for v in [
        DeviceVersion::default(),
        version(Some(3), Some(3), Some(4)),
        version(Some(4), Some(5), Some(6)),
    ] {
        let mut conn = Connection::new(Limits::default(), 0);
        let mut script = Script::new();
        conn.assume_version(&v);
        conn.subscribe(4096, PROPERTY_CHANGED, 0).unwrap();
        let (sent, _) = round(&mut conn, &mut script, |_| (0, 0, Vec::new()));
        assert_eq!(sent[0].method, sm::ADD_SUBSCRIPTION2, "{v:?}");
        assert_eq!(conn.style(), Some(Style::New));
        conn.assume_version(&version(None, None, Some(2)));
        conn.subscribe(4097, PROPERTY_CHANGED, 0).unwrap();
        let (sent, _) = round(&mut conn, &mut script, |_| (0, 0, Vec::new()));
        assert_eq!(sent[0].method, sm::ADD_SUBSCRIPTION2, "settled");
    }
}

/// C7, rule 1: told the device manager is older than version 3, the
/// identity is read without `GetProduct` and `GetManufacturer`, from
/// `GetModelDescription` at once.
#[test]
fn c7_the_identity_of_an_older_device_is_read_without_get_product() {
    let mut reader = IdentityReader::default();
    assert!(IdentityRead::FIRST.iter().all(|&r| reader.wants(r)));
    assert!(!reader.wants(IdentityRead::ModelDescription));
    reader.assume_version(&version(Some(2), Some(2), Some(2)));
    assert!(!reader.wants(IdentityRead::Product));
    assert!(!reader.wants(IdentityRead::Manufacturer));
    assert!(reader.wants(IdentityRead::Serial));
    assert!(reader.wants(IdentityRead::Name));
    assert!(reader.wants(IdentityRead::ModelDescription));
    assert!(reader.needs_fallback());
    reader.take(
        IdentityRead::Serial,
        Ok(IdentityAnswer::Text(String::from("0007"))),
    );
    reader.take(
        IdentityRead::Name,
        Ok(IdentityAnswer::Text(String::from("Rack 3"))),
    );
    assert!(!reader.is_done());
    reader.take(
        IdentityRead::ModelDescription,
        Ok(IdentityAnswer::ModelDescription(OcaModelDescription {
            manufacturer: String::from("Maker"),
            name: String::from("Old Box"),
            version: String::from("1.2"),
        })),
    );
    assert!(reader.is_done());
    assert_eq!(reader.identity(), &old_box());

    // A current version changes nothing.
    let mut reader = IdentityReader::default();
    reader.assume_version(&version(Some(3), Some(3), Some(4)));
    assert!(IdentityRead::FIRST.iter().all(|&r| reader.wants(r)));
    assert!(!reader.needs_fallback());
}

fn old_box() -> Identity {
    Identity {
        name: String::from("Rack 3"),
        model: String::from("Old Box"),
        manufacturer: String::from("Maker"),
        serial: String::from("0007"),
        version: String::from("1.2"),
    }
}

/// C7, rule 1, end to end: the mirror reads the version before anything
/// else, and an AES70-2018 device then never sees a method AES70-2024
/// added: no `AddSubscription2`, no `GetProduct`, no `GetManufacturer`.
#[test]
fn c7_the_mirror_reads_the_version_first_and_acts_at_an_older_devices_version() {
    let mut s = Scripted::new(MirrorLimits::default());
    assert_eq!(s.mirror.device_version(), None);
    let first: Vec<_> = s
        .script
        .read(&mut s.conn)
        .iter()
        .map(|c| (c.target, c.method))
        .collect();
    assert_eq!(
        first,
        [
            (DEVICE_MANAGER, dm::GET_OCA_VERSION),
            (DEVICE_MANAGER, oca_root::GET_CLASS_IDENTIFICATION),
            (SUBSCRIPTION_MANAGER, oca_root::GET_CLASS_IDENTIFICATION),
        ],
        "nothing else until the version is known"
    );
    for c in s.script.commands.clone() {
        let (status, count, params) = older(&c).unwrap();
        s.conn
            .receive(&Script::answer(c.handle, status, count, &params), 0);
    }
    while let Some(e) = s.conn.poll_event() {
        s.mirror.handle(&mut s.conn, &e, 0);
    }
    s.serve(|c| match (c.target, c.method) {
        (SUBSCRIPTION_MANAGER, sm::ADD_SUBSCRIPTION2)
        | (DEVICE_MANAGER, dm::GET_PRODUCT | dm::GET_MANUFACTURER) => {
            panic!("an AES70-2018 device was sent {:?}", c.method)
        }
        _ => older(c).unwrap_or_else(|| base(c)),
    });
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(
        s.mirror.device_version(),
        Some(version(Some(2), Some(2), Some(2)))
    );
    assert_eq!(s.conn.style(), Some(Style::Old));
    assert_eq!(s.mirror.identity(), &old_box());
    assert!(s
        .script
        .commands
        .iter()
        .any(|c| (c.target, c.method) == (SUBSCRIPTION_MANAGER, sm::ADD_SUBSCRIPTION)));
}

/// C7 against the device library, which is AES70-2024: the version reads
/// come first, say so, and the new style is used; after a loss the version
/// is read again on the new connection, before anything else.
#[test]
fn c7_the_mirror_reads_a_current_devices_version_on_each_connection() {
    let (dev, _) = amp();
    let mut rig = Rig::live(dev, MirrorLimits::default());
    let reads = [
        (DEVICE_MANAGER, dm::GET_OCA_VERSION),
        (DEVICE_MANAGER, oca_root::GET_CLASS_IDENTIFICATION),
        (SUBSCRIPTION_MANAGER, oca_root::GET_CLASS_IDENTIFICATION),
    ];
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert_eq!(rig.sent[..3], reads);
    let ours = version(
        Some(OCA_VERSION),
        Some(OCA_DEVICE_MANAGER.version),
        Some(OCA_SUBSCRIPTION_MANAGER.version),
    );
    assert_eq!(rig.mirror.device_version(), Some(ours));
    assert_eq!(rig.link.conn.style(), Some(Style::New));
    assert!(!rig.sent.iter().any(|&c| {
        c == (SUBSCRIPTION_MANAGER, sm::ADD_SUBSCRIPTION)
            || c == (DEVICE_MANAGER, dm::GET_MODEL_DESCRIPTION)
    }));

    rig.lose();
    rig.reconnect();
    rig.sent.clear();
    rig.start();
    rig.pump();
    assert_eq!(rig.mirror.state(), MirrorState::Live);
    assert_eq!(rig.sent[..3], reads);
    assert_eq!(rig.mirror.device_version(), Some(ours));
}

/// C7: a device that answers none of the version reads is still mirrored,
/// as a device of unknown version (the new style first, with the fallback
/// the connection always had).
#[test]
fn c7_a_device_that_refuses_the_version_reads_is_mirrored_as_before() {
    let mut s = Scripted::new(MirrorLimits::default());
    s.serve(base);
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert_eq!(s.mirror.device_version(), Some(DeviceVersion::default()));
    assert_eq!(s.conn.style(), Some(Style::New));
}
