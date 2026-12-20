// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Everything this crate writes, checked against the AMWA JSON schemas.

mod support;

use std::net::IpAddr;

use anyway_control_nmos::is04::{Registration, ResourceCore};
use anyway_control_nmos::is05::{
    ActivationResponse, BulkResult, Connection, Constraints, FecMode, IpOrAuto, NmosError,
    PortOrAuto, ReceiverAuto, ReceiverLeg, ReceiverStaged, Response, SenderAuto, SenderLeg,
    SenderStaged, TransportFile,
};
use anyway_control_nmos::is09::{Global, Is04Params, PtpParams, SyslogParams};
use anyway_control_nmos::Uuid;
use serde_json::json;
use support::*;

#[test]
fn the_validator_refuses_what_the_schemas_refuse() {
    // Without this, a validator that passed everything would pass the
    // tests below.
    let mut v = Validator::new(IS04);
    let mut node = serde_json::to_value(&engine().node).unwrap();
    assert!(v.validate("node.json", &node).is_ok());
    node["version"] = json!("1.5");
    assert!(v.validate("node.json", &node).is_err());
    let mut node = serde_json::to_value(&engine().node).unwrap();
    node.as_object_mut().unwrap().remove("clocks");
    assert!(v.validate("node.json", &node).is_err());
    let mut node = serde_json::to_value(&engine().node).unwrap();
    node["api"]["endpoints"][0]["host"] = json!("not a host!");
    assert!(
        v.validate("node.json", &node).is_err(),
        "format assertions are on"
    );
    let mut sender = serde_json::to_value(&engine().senders[0]).unwrap();
    sender["id"] = json!("3B8BE755-08FF-452B-B217-C9151EB21193");
    assert!(v.validate("sender.json", &sender).is_err());
    let mut v5 = Validator::new(IS05_V1_2);
    assert!(v5
        .validate(
            "sender_transport_params_rtp.json",
            &json!({"destination_port": 0})
        )
        .is_err());
    assert!(v5
        .validate("activation-schema.json", &json!({"mode": "activate_now"}))
        .is_err());
}

#[test]
fn is04_resources_meet_the_v1_3_schemas() {
    let e = engine();
    let mut v = Validator::new(IS04);
    v.check("node.json", &e.node);
    v.check("device.json", &e.device);
    for s in &e.sources {
        v.check("source.json", s);
        v.check("source_audio.json", s);
    }
    for f in &e.flows {
        v.check("flow.json", f);
        v.check("flow_audio_raw.json", f);
    }
    for s in &e.senders {
        v.check("sender.json", s);
    }
    for r in &e.receivers {
        v.check("receiver.json", r);
        v.check("receiver_audio.json", r);
    }
    // The Node API's lists.
    v.check("nodes.json", &[&e.node]);
    v.check("devices.json", &[&e.device]);
    v.check("sources.json", &e.sources);
    v.check("flows.json", &e.flows);
    v.check("senders.json", &e.senders);
    v.check("receivers.json", &e.receivers);
}

#[test]
fn registration_bodies_meet_the_schema() {
    let e = engine();
    let mut v = Validator::new(IS04);
    let mut all = vec![Registration::Node(e.node), Registration::Device(e.device)];
    all.extend(e.sources.into_iter().map(Registration::Source));
    all.extend(e.flows.into_iter().map(Registration::Flow));
    all.extend(e.senders.into_iter().map(Registration::Sender));
    all.extend(e.receivers.into_iter().map(Registration::Receiver));
    for r in &all {
        v.check("registrationapi-resource-post-request.json", r);
        let j = serde_json::to_value(r).unwrap();
        assert_eq!(j["type"], json!(r.plural().trim_end_matches('s')));
        assert_eq!(j["data"]["id"], json!(r.core().id.to_string()));
    }
}

#[test]
fn edge_values_meet_the_schemas() {
    let mut e = engine();
    let mut v = Validator::new(IS04);
    // Nulls where the schemas allow them, empty arrays, an empty label.
    e.node.interfaces[0].chassis_id = Some("02-00-00-00-00-01".into());
    e.node.hostname = None;
    e.node.services.clear();
    e.node.core.label = String::new();
    e.senders[0].flow_id = None;
    e.senders[0].manifest_href = None;
    e.senders[0].interface_bindings.clear();
    e.sources[0].clock_name = None;
    e.receivers[0].caps.media_types = None;
    e.flows[0].sample_rate.denominator = None;
    e.node.core.version = t(0, 0);
    e.device.core.version = t(u64::MAX, 999_999_999);
    v.check("node.json", &e.node);
    v.check("device.json", &e.device);
    v.check("sender.json", &e.senders[0]);
    v.check("source.json", &e.sources[0]);
    v.check("flow.json", &e.flows[0]);
    v.check("receiver.json", &e.receivers[0]);
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn sender_staged(legs: usize) -> SenderStaged {
    SenderStaged {
        receiver_id: None,
        master_enable: true,
        transport_params: (0..legs)
            .map(|i| SenderLeg {
                source_ip: Some(IpOrAuto::Ip(ip(&format!("192.0.2.{}", 10 + i)))),
                destination_ip: Some(IpOrAuto::Auto),
                source_port: Some(PortOrAuto::Auto),
                destination_port: Some(PortOrAuto::Port(5004)),
                rtp_enabled: Some(true),
                ..SenderLeg::default()
            })
            .collect(),
    }
}

fn receiver_staged(legs: usize) -> ReceiverStaged {
    ReceiverStaged {
        sender_id: Some(Uuid::new_v4([3; 16])),
        master_enable: true,
        transport_file: TransportFile::sdp(
            "v=0\r\no=- 1 1 IN IP4 192.0.2.30\r\ns=Send 1\r\nt=0 0\r\n",
        ),
        transport_params: (0..legs)
            .map(|i| ReceiverLeg {
                source_ip: Some(if i == 0 { Some(ip("192.0.2.30")) } else { None }),
                multicast_ip: Some(Some(ip("239.69.1.2"))),
                interface_ip: Some(IpOrAuto::Auto),
                destination_port: Some(PortOrAuto::Port(5004)),
                rtp_enabled: Some(i == 0),
                ..ReceiverLeg::default()
            })
            .collect(),
    }
}

#[test]
fn is05_resources_meet_both_versions_schemas() {
    for set in IS05 {
        let mut v = Validator::new(set);
        for legs in [1, 2] {
            let ifaces: Vec<Vec<IpAddr>> = (0..legs)
                .map(|i| vec![ip(&format!("192.0.2.{}", 10 + i))])
                .collect();
            let refs: Vec<&[IpAddr]> = ifaces.iter().map(Vec::as_slice).collect();

            let sc = Constraints::rtp_sender(&refs);
            v.check("constraints-schema.json", &sc);
            for leg in &sc.0 {
                v.check("constraints-schema-rtp.json", leg);
            }
            let mc = Constraints::rtp_mcast_sender(&refs);
            v.check("constraints-schema.json", &mc);
            for leg in &mc.0 {
                v.check("constraints-schema-rtp.json", leg);
            }
            let rc = Constraints::rtp_receiver(&refs);
            v.check("constraints-schema.json", &rc);
            for leg in &rc.0 {
                v.check("constraints-schema-rtp.json", leg);
            }

            let s = Connection::new(sender_staged(legs), sc).unwrap();
            v.check("sender-response-schema.json", &s.staged_response());
            v.check(
                "sender-response-schema.json",
                &s.immediate_response(t(1_800_000_000, 5)),
            );
            let active = Response {
                params: SenderStaged {
                    transport_params: s
                        .staged()
                        .transport_params
                        .iter()
                        .map(|l| {
                            l.resolve(&SenderAuto {
                                source_ip: ip("192.0.2.10"),
                                destination_ip: ip("239.69.1.2"),
                            })
                            .unwrap()
                        })
                        .collect(),
                    ..s.staged().clone()
                },
                activation: ActivationResponse::immediate(t(1_800_000_000, 5)),
            };
            v.check("sender-response-schema.json", &active);
            for leg in &active.params.transport_params {
                v.check("sender_transport_params_rtp.json", leg);
            }

            let r = Connection::new(receiver_staged(legs), rc).unwrap();
            v.check("receiver-response-schema.json", &r.staged_response());
            v.check(
                "receiver-response-schema.json",
                &r.immediate_response(t(1, 0)),
            );
            for leg in &r.staged().transport_params {
                v.check("receiver_transport_params_rtp.json", leg);
            }
            // /active, every auto resolved.
            let auto = ReceiverAuto {
                interface_ip: ip("192.0.2.20"),
                fec_mode: FecMode::TwoD,
            };
            let mut legs_with_rtcp = r.staged().transport_params.clone();
            for l in &mut legs_with_rtcp {
                l.rtcp_destination_ip = Some(IpOrAuto::Auto);
                l.rtcp_destination_port = Some(PortOrAuto::Auto);
                l.destination_port = Some(PortOrAuto::Auto);
            }
            let active = Response {
                params: ReceiverStaged {
                    transport_params: legs_with_rtcp
                        .iter()
                        .map(|l| l.resolve(&auto).unwrap())
                        .collect(),
                    ..r.staged().clone()
                },
                activation: ActivationResponse::immediate(t(1, 0)),
            };
            v.check("receiver-response-schema.json", &active);
            for leg in &active.params.transport_params {
                v.check("receiver_transport_params_rtp.json", leg);
                let j = serde_json::to_value(leg).unwrap();
                assert!(!j.to_string().contains("auto"), "{j}");
            }
        }
        // A pending activation, as /staged shows it.
        let mut s = Connection::new(
            sender_staged(1),
            Constraints::rtp_sender(&[&[ip("192.0.2.10")]]),
        )
        .unwrap();
        let patch = serde_json::from_value(json!({"activation": {"mode": "activate_scheduled_relative", "requested_time": "2:500"}})).unwrap();
        s.patch(&patch, t(10, 0)).unwrap();
        v.check("sender-response-schema.json", &s.staged_response());
        v.check(
            "activation-response-schema.json",
            &s.staged_response().activation,
        );
        v.check("activation-response-schema.json", &ActivationResponse::NONE);

        // Every patch body this crate can write.
        v.check("sender-stage-schema.json", &patch_of_sender());
        v.check("receiver-stage-schema.json", &patch_of_receiver());

        // Errors and bulk answers.
        v.check("error.json", &NmosError::locked());
        v.check("error.json", &NmosError::bad_request("x").with_debug("y"));
        let bulk = vec![
            BulkResult::of(Uuid::new_v4([1; 16]), Ok(200)),
            BulkResult::of(Uuid::new_v4([2; 16]), Ok(202)),
            BulkResult::of(Uuid::new_v4([3; 16]), Err(NmosError::locked())),
            BulkResult::of(
                Uuid::new_v4([4; 16]),
                Err(NmosError::bad_request("x").with_debug("trace")),
            ),
        ];
        v.check("bulk-response-schema.json", &bulk);
    }
}

fn patch_of_sender() -> anyway_control_nmos::is05::SenderPatch {
    serde_json::from_value(json!({
        "receiver_id": null, "master_enable": true,
        "activation": {"mode": "activate_scheduled_absolute", "requested_time": "1800000000:0"},
        "transport_params": [{"destination_ip": "239.69.1.2", "destination_port": 5004}, {}]
    }))
    .unwrap()
}

fn patch_of_receiver() -> anyway_control_nmos::is05::ReceiverPatch {
    serde_json::from_value(json!({
        "sender_id": "3b8be755-08ff-452b-b217-c9151eb21193",
        "activation": {"mode": null, "requested_time": null},
        "transport_file": {"data": null, "type": null},
        "transport_params": [{"multicast_ip": null, "source_ip": null, "ext_vendor_x": 1}]
    }))
    .unwrap()
}

#[test]
fn is09_global_meets_the_schema() {
    let mut v = Validator::new(IS09);
    let g = Global {
        core: ResourceCore::new(Uuid::new_v4([9; 16]), t(1_800_000_000, 0), "Plant"),
        is04: Is04Params {
            heartbeat_interval: 5,
        },
        ptp: PtpParams {
            announce_receipt_timeout: 3,
            domain_number: 127,
        },
        syslogv2: Some(SyslogParams {
            hostname: Some("syslog.example.com".into()),
            port: Some(6514),
        }),
        syslog: None,
    };
    v.check("global.json", &g);
}
