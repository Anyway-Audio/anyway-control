// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The IS-05 staging and activation state machine: every mode, the lock,
//! cancellation, the edge cases, bulk, and versions after activation.

mod support;

use std::net::IpAddr;

use anyway_control_nmos::is05::{
    parse_bulk, ActivationMode, BulkItem, Connection, Constraints, NmosError, Pending, ReceiverLeg,
    ReceiverPatch, ReceiverStaged, SenderPatch, SenderStaged, Staging, TransportFile,
};
use anyway_control_nmos::{TaiTime, Uuid};
use serde_json::{json, Value};
use support::t;

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn sender() -> Connection<SenderStaged> {
    let staged: SenderStaged = serde_json::from_value(json!({
        "receiver_id": null, "master_enable": false,
        "transport_params": [{"source_ip": "192.0.2.10", "destination_ip": "auto", "source_port": "auto", "destination_port": 5004, "rtp_enabled": true}]
    }))
    .unwrap();
    Connection::new(staged, Constraints::rtp_sender(&[&[ip("192.0.2.10")]])).unwrap()
}

fn receiver() -> Connection<ReceiverStaged> {
    let staged: ReceiverStaged = serde_json::from_value(json!({
        "sender_id": null, "master_enable": false,
        "transport_file": {"data": null, "type": null},
        "transport_params": [
            {"source_ip": null, "multicast_ip": null, "interface_ip": "auto", "destination_port": 5004, "rtp_enabled": true},
            {"source_ip": null, "multicast_ip": null, "interface_ip": "auto", "destination_port": 5004, "rtp_enabled": false}
        ]
    }))
    .unwrap();
    Connection::new(
        staged,
        Constraints::rtp_receiver(&[&[ip("192.0.2.20")], &[ip("198.51.100.20")]]),
    )
    .unwrap()
}

fn sp(v: Value) -> SenderPatch {
    serde_json::from_value(v).unwrap()
}

fn rp(v: Value) -> ReceiverPatch {
    serde_json::from_value(v).unwrap()
}

const NOW: TaiTime = match TaiTime::new(1_800_000_000, 250_000_000) {
    Some(t) => t,
    None => panic!(),
};

#[test]
fn staging_alone_changes_only_staged() {
    let mut s = sender();
    let r = s.patch(&sp(json!({"master_enable": true, "transport_params": [{"destination_ip": "239.69.1.2"}]})), NOW).unwrap();
    assert_eq!(r, Staging::Staged);
    assert_eq!(r.status(), 200);
    let body = serde_json::to_value(s.staged_response()).unwrap();
    assert_eq!(body["master_enable"], json!(true));
    assert_eq!(
        body["transport_params"][0]["destination_ip"],
        json!("239.69.1.2")
    );
    // A key not in the patch is unchanged.
    assert_eq!(body["transport_params"][0]["destination_port"], json!(5004));
    assert_eq!(
        body["activation"],
        json!({"mode": null, "requested_time": null, "activation_time": null})
    );
    assert!(!s.locked());
}

#[test]
fn immediate_returns_the_parameters_to_apply() {
    let mut s = sender();
    let r = s.patch(&sp(json!({"master_enable": true, "activation": {"mode": "activate_immediate", "requested_time": null}})), NOW).unwrap();
    let Staging::Immediate(params) = r else {
        panic!("{r:?}")
    };
    assert!(params.master_enable);
    assert_eq!(Staging::Immediate(params).status(), 200);
    // The caller applies, then answers with the time it took effect.
    let applied = t(1_800_000_000, 260_000_000);
    let body = serde_json::to_value(s.immediate_response(applied)).unwrap();
    assert_eq!(
        body["activation"],
        json!({"mode": "activate_immediate", "requested_time": null, "activation_time": "1800000000:260000000"})
    );
    // A later GET shows no activation, and nothing is locked.
    assert_eq!(
        serde_json::to_value(s.staged_response()).unwrap()["activation"]["mode"],
        Value::Null
    );
    assert!(!s.locked());
    assert!(s.take_due(TaiTime::new(u64::MAX, 0).unwrap()).is_none());
}

#[test]
fn reactivating_the_same_parameters_is_an_activation() {
    // IS-05 "Re-Activating": an explicit activation re-applies even when
    // nothing changed; the state machine says so every time.
    let mut s = sender();
    let act = sp(json!({"activation": {"mode": "activate_immediate"}}));
    assert!(matches!(s.patch(&act, NOW).unwrap(), Staging::Immediate(_)));
    assert!(matches!(s.patch(&act, NOW).unwrap(), Staging::Immediate(_)));
    // And each bumps the IS-04 version, even at the same instant.
    let v1 = TaiTime::ZERO.next_version(NOW);
    let v2 = v1.next_version(NOW);
    assert!(v2 > v1);
}

#[test]
fn scheduled_absolute_locks_until_due() {
    let mut s = sender();
    let at = t(1_800_000_010, 0);
    let r = s
        .patch(&sp(json!({"master_enable": true, "activation": {"mode": "activate_scheduled_absolute", "requested_time": "1800000010:0"}})), NOW)
        .unwrap();
    let expect = Pending {
        mode: ActivationMode::ScheduledAbsolute,
        requested_time: at,
        activation_time: at,
    };
    assert_eq!(r, Staging::Scheduled(expect));
    assert_eq!(r.status(), 202);
    assert!(s.locked());
    assert_eq!(s.deadline(), Some(at));
    let body = serde_json::to_value(s.staged_response()).unwrap();
    assert_eq!(
        body["activation"],
        json!({"mode": "activate_scheduled_absolute", "requested_time": "1800000010:0", "activation_time": "1800000010:0"})
    );

    // Locked: staging, immediate activation and another schedule are 423.
    for p in [
        json!({"master_enable": false}),
        json!({}),
        json!({"activation": {"mode": "activate_immediate"}}),
        json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "1:0"}}),
    ] {
        let e = s.patch(&sp(p.clone()), NOW).unwrap_err();
        assert_eq!(e.code, 423, "{p}");
    }
    // A 423 changed nothing.
    assert!(s.staged().master_enable);

    // Not due a nanosecond early; due at the time; then unlocked.
    assert!(s.take_due(t(1_800_000_009, 999_999_999)).is_none());
    let (params, p) = s.take_due(at).unwrap();
    assert!(params.master_enable);
    assert_eq!(p, expect);
    assert!(!s.locked());
    assert!(s.take_due(at).is_none(), "fires once");
    assert_eq!(
        serde_json::to_value(s.staged_response()).unwrap()["activation"]["mode"],
        Value::Null
    );
}

#[test]
fn scheduled_absolute_in_the_past_is_due_at_once() {
    let mut s = sender();
    let past = t(1_700_000_000, 0);
    let r = s.patch(&sp(json!({"activation": {"mode": "activate_scheduled_absolute", "requested_time": "1700000000:0"}})), NOW).unwrap();
    assert_eq!(r.status(), 202);
    assert_eq!(s.deadline(), Some(past));
    assert!(s.take_due(NOW).is_some());
}

#[test]
fn scheduled_relative_is_from_the_time_of_the_request() {
    let mut s = sender();
    let r = s.patch(&sp(json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "2:900000000"}})), NOW).unwrap();
    let Staging::Scheduled(p) = r else { panic!() };
    assert_eq!(p.requested_time, t(2, 900_000_000));
    assert_eq!(p.activation_time, t(1_800_000_003, 150_000_000));
    // Zero: due at once.
    let mut s = sender();
    s.patch(
        &sp(
            json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "0:0"}}),
        ),
        NOW,
    )
    .unwrap();
    assert!(s.take_due(NOW).is_some());
    // An interval that overflows the TAI time is refused.
    let mut s = sender();
    let e = s
        .patch(&sp(json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "18446744073709551615:0"}})), NOW)
        .unwrap_err();
    assert_eq!(e.code, 400);
    assert!(!s.locked());
}

#[test]
fn cancel_unlocks_and_stages_in_the_same_request() {
    let mut s = sender();
    s.patch(&sp(json!({"master_enable": true, "activation": {"mode": "activate_scheduled_relative", "requested_time": "5:0"}})), NOW).unwrap();
    assert!(s.locked());
    let r = s
        .patch(
            &sp(json!({"master_enable": false, "activation": {"mode": null}})),
            NOW,
        )
        .unwrap();
    assert_eq!(r, Staging::Staged);
    assert!(!s.locked());
    assert!(!s.staged().master_enable);
    assert!(
        s.take_due(t(u64::MAX, 0)).is_none(),
        "the cancelled activation never fires"
    );
    // Cancelling with nothing pending is a plain stage.
    assert_eq!(
        s.patch(
            &sp(json!({"activation": {"mode": null, "requested_time": null}})),
            NOW
        )
        .unwrap(),
        Staging::Staged
    );
}

#[test]
fn a_time_that_goes_back_does_not_fire() {
    // The caller's clock (PTP lock lost, a step back): take_due only ever
    // compares the time it is given.
    let mut s = sender();
    s.patch(
        &sp(
            json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "1:0"}}),
        ),
        NOW,
    )
    .unwrap();
    assert!(s.take_due(t(1_000_000_000, 0)).is_none());
    assert!(s.locked());
    // The caller drops an activation that can no longer happen.
    let staged = s.staged().clone();
    s.reset(staged).unwrap();
    assert!(!s.locked());
}

#[test]
fn refusals_change_nothing() {
    let mut s = sender();
    let before = serde_json::to_value(s.staged_response()).unwrap();
    for (p, code) in [
        // A scheduled mode with no time.
        (
            json!({"master_enable": true, "activation": {"mode": "activate_scheduled_absolute"}}),
            400,
        ),
        (
            json!({"master_enable": true, "activation": {"mode": "activate_scheduled_relative", "requested_time": null}}),
            400,
        ),
        // Two legs on a one-leg Sender, or none.
        (
            json!({"master_enable": true, "transport_params": [{}, {}]}),
            400,
        ),
        (json!({"master_enable": true, "transport_params": []}), 400),
        // A parameter it does not have, valid in the schema.
        (
            json!({"master_enable": true, "transport_params": [{"fec_enabled": true}]}),
            400,
        ),
        (
            json!({"master_enable": true, "transport_params": [{"ext_unknown": 1}]}),
            400,
        ),
        // An interface it does not have.
        (
            json!({"master_enable": true, "transport_params": [{"source_ip": "192.0.2.99"}]}),
            400,
        ),
        // Out of the schema.
        (
            json!({"master_enable": true, "transport_params": [{"destination_port": 0}]}),
            400,
        ),
    ] {
        let e = s.patch(&sp(p.clone()), NOW).unwrap_err();
        assert_eq!(e.code, code, "{p}");
        assert_eq!(
            serde_json::to_value(s.staged_response()).unwrap(),
            before,
            "{p}"
        );
    }
    // auto is allowed where the schema allows it, whatever the enum.
    s.patch(
        &sp(json!({"transport_params": [{"source_ip": "auto"}]})),
        NOW,
    )
    .unwrap();
}

#[test]
fn patch_bodies_are_read_strictly() {
    for bad in [
        json!({"master_enable": "yes"}),
        json!({"unknown": 1}),
        json!({"activation": {}}),
        json!({"activation": {"mode": "activate_now"}}),
        json!({"activation": {"mode": null, "extra": 1}}),
        json!({"activation": {"mode": "activate_scheduled_absolute", "requested_time": "1.5"}}),
        json!({"receiver_id": "not-a-uuid"}),
    ] {
        assert!(
            serde_json::from_value::<SenderPatch>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    assert!(
        serde_json::from_value::<ReceiverPatch>(json!({"transport_file": {"data": "v=0"}}))
            .is_err()
    );
}

#[test]
fn receiver_transport_file_rules() {
    let mut r = receiver();
    // Data without a type, or a type without data: 400.
    for f in [
        json!({"data": "v=0\r\n", "type": null}),
        json!({"data": null, "type": "application/sdp"}),
    ] {
        let e = r.patch(&rp(json!({"transport_file": f})), NOW).unwrap_err();
        assert_eq!(e.code, 400);
    }
    // The caller reads the SDP and fills the parameters; the patch's own
    // keys win (IS-05 "Staged Requests Precedence").
    let mut p = rp(json!({
        "sender_id": "3b8be755-08ff-452b-b217-c9151eb21193",
        "transport_file": {"data": "v=0\r\n", "type": "application/sdp"},
        "transport_params": [{"multicast_ip": "239.69.9.9"}, {}]
    }));
    let from_sdp: Vec<ReceiverLeg> = serde_json::from_value(json!([
        {"multicast_ip": "239.69.1.2", "source_ip": "192.0.2.30", "destination_port": 5004, "rtp_enabled": true},
        {"rtp_enabled": false}
    ]))
    .unwrap();
    p.fill_from_transport_file(from_sdp);
    r.patch(&p, NOW).unwrap();
    let body = serde_json::to_value(r.staged_response()).unwrap();
    assert_eq!(
        body["transport_params"][0]["multicast_ip"],
        json!("239.69.9.9")
    );
    assert_eq!(
        body["transport_params"][0]["source_ip"],
        json!("192.0.2.30")
    );
    assert_eq!(body["transport_params"][1]["rtp_enabled"], json!(false));
    assert_eq!(body["transport_file"]["type"], json!("application/sdp"));
    assert_eq!(
        body["sender_id"],
        json!("3b8be755-08ff-452b-b217-c9151eb21193")
    );
    // Clearing the file leaves the parameters.
    r.patch(
        &rp(json!({"transport_file": {"data": null, "type": null}})),
        NOW,
    )
    .unwrap();
    assert_eq!(r.staged().transport_file, TransportFile::default());
    assert_eq!(
        serde_json::to_value(r.staged_response()).unwrap()["transport_params"][0]["multicast_ip"],
        json!("239.69.9.9")
    );
    // sender_id set to null.
    r.patch(&rp(json!({"sender_id": null})), NOW).unwrap();
    assert_eq!(r.staged().sender_id, None);
}

#[test]
fn bulk_runs_each_element_with_its_own_result() {
    let a: Uuid = "0a174530-e3cf-11e6-bf01-fe55135034f3".parse().unwrap();
    let b: Uuid = "7a3ebebe-0405-11e7-93ae-92361f002671".parse().unwrap();
    let missing: Uuid = "7a3ec21a-0405-11e7-93ae-92361f002671".parse().unwrap();
    let body = json!([
        {"id": a, "params": {"master_enable": true}},
        {"id": b, "params": {"activation": {"mode": "activate_scheduled_relative", "requested_time": "1:0"}}},
        {"id": missing, "params": {}},
        {"id": a, "params": {"master_enable": "no"}},
        {"id": a, "params": {"master_enable": false}},
        {"id": b, "params": {"master_enable": false}}
    ]);
    let items = parse_bulk(body.to_string().as_bytes()).unwrap();
    let mut sa = sender();
    let mut sb = sender();
    let out = BulkItem::run_all(items, |id, params| {
        let patch: SenderPatch =
            serde_json::from_value(params).map_err(|e| NmosError::bad_request(e.to_string()))?;
        let c = if id == a {
            &mut sa
        } else if id == b {
            &mut sb
        } else {
            return Err(NmosError::not_found("no such sender"));
        };
        c.patch(&patch, NOW).map(|s| s.status())
    });
    let codes: Vec<u16> = out.iter().map(|r| r.code).collect();
    assert_eq!(codes, [200, 202, 404, 400, 200, 423]);
    // The same ID twice: in order, the last wins.
    assert!(!sa.staged().master_enable);
    assert!(out[3].error.is_some());
    assert!(out[0].error.is_none());
    let j = serde_json::to_value(&out).unwrap();
    assert_eq!(j[0], json!({"id": a, "code": 200}));
    assert_eq!(j[2]["debug"], Value::Null);
}

#[test]
fn bulk_bodies_refused_whole() {
    for bad in [
        json!({"id": "0a174530-e3cf-11e6-bf01-fe55135034f3"}),
        json!([{"id": "0a174530-e3cf-11e6-bf01-fe55135034f3"}]),
        json!([{"params": {}}]),
        json!([{"id": "nope", "params": {}}]),
        json!([{"id": "0a174530-e3cf-11e6-bf01-fe55135034f3", "params": []}]),
        json!([{"id": "0a174530-e3cf-11e6-bf01-fe55135034f3", "params": {}, "x": 1}]),
    ] {
        assert_eq!(
            parse_bulk(bad.to_string().as_bytes()).unwrap_err().code,
            400,
            "{bad}"
        );
    }
    assert_eq!(parse_bulk(b"[1,").unwrap_err().code, 400);
    assert!(parse_bulk(b"[]").unwrap().is_empty());
}

#[test]
fn a_connection_refuses_initial_parameters_outside_its_constraints() {
    let staged: SenderStaged = serde_json::from_value(json!({
        "receiver_id": null, "master_enable": false,
        "transport_params": [{"fec_enabled": false}]
    }))
    .unwrap();
    assert!(Connection::new(staged, Constraints::rtp_sender(&[&[ip("192.0.2.10")]])).is_err());
}
