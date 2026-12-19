// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The AMWA examples: each is valid against its schema (so the fixtures are
//! sound), and each one this crate has a type for reads and writes back
//! unchanged.

mod support;

use anyway_control_nmos::is04::{Device, Flow, Node, Receiver, Registration, Sender, Source};
use anyway_control_nmos::is05::{
    parse_bulk, BulkResult, Constraints, NmosError, ReceiverPatch, ReceiverStaged, Response,
    SenderPatch, SenderStaged,
};
use anyway_control_nmos::is09::Global;
use serde_json::Value;
use support::*;

fn audio(v: &Value) -> bool {
    v["format"] == "urn:x-nmos:format:audio"
}

#[test]
fn is04_examples_round_trip() {
    let mut v = Validator::new(IS04);
    let node = example(IS04, "nodeapi-self-get-200.json");
    v.validate("node.json", &node).unwrap();
    round_trip::<Node>("node", &node);

    let device = example(IS04, "nodeapi-deviceid-get-200.json");
    v.validate("device.json", &device).unwrap();
    round_trip::<Device>("device", &device);
    for d in example(IS04, "nodeapi-devices-get-200.json")
        .as_array()
        .unwrap()
    {
        v.validate("device.json", d).unwrap();
        round_trip::<Device>("devices[]", d);
    }

    let sender = example(IS04, "nodeapi-senderid-get-200.json");
    v.validate("sender.json", &sender).unwrap();
    round_trip::<Sender>("sender", &sender);
    for s in example(IS04, "nodeapi-senders-get-200.json")
        .as_array()
        .unwrap()
    {
        v.validate("sender.json", s).unwrap();
        round_trip::<Sender>("senders[]", s);
    }

    let mut n = 0;
    for s in example(IS04, "nodeapi-sources-get-200.json")
        .as_array()
        .unwrap()
    {
        v.validate("source.json", s).unwrap();
        if audio(s) {
            round_trip::<Source>("sources[]", s);
            n += 1;
        } else {
            // Not an audio Source: refused, not misread.
            assert!(serde_json::from_value::<Source>(s.clone()).is_err());
        }
    }
    assert!(n > 0);

    let mut n = 0;
    for f in example(IS04, "queryapi-flows-get-200.json")
        .as_array()
        .unwrap()
    {
        v.validate("flow.json", f).unwrap();
        if audio(f)
            && f.get("media_type")
                .is_some_and(|m| m.as_str().is_some_and(|m| m.starts_with("audio/L")))
        {
            round_trip::<Flow>("flows[]", f);
            n += 1;
        }
    }
    assert!(n > 0);

    let mut n = 0;
    for r in example(IS04, "queryapi-receivers-get-200.json")
        .as_array()
        .unwrap()
    {
        v.validate("receiver.json", r).unwrap();
        if audio(r) {
            round_trip::<Receiver>("receivers[]", r);
            n += 1;
        } else {
            assert!(serde_json::from_value::<Receiver>(r.clone()).is_err());
        }
    }
    assert!(n > 0);

    let reg = example(IS04, "registrationapi-resource-post-request.json");
    v.validate("registrationapi-resource-post-request.json", &reg)
        .unwrap();
    round_trip::<Registration>("registration", &reg);
}

fn rtp(name: &str) -> bool {
    !(name.contains("mqtt") || name.contains("websocket"))
}

#[test]
fn is05_examples_round_trip() {
    for set in IS05 {
        let mut v = Validator::new(set);
        let mut seen = 0;
        for name in examples(set) {
            let ex = example(set, &name);
            let what = format!("{set} {name}");
            let schema = match name.as_str() {
                n if n.starts_with("sender-patch") => Some("sender-stage-schema.json"),
                n if n.starts_with("receiver-patch") => Some("receiver-stage-schema.json"),
                n if n.starts_with("sender-") && n.contains("constraints") => {
                    Some("constraints-schema.json")
                }
                n if n.starts_with("receiver-") && n.contains("constraints") => {
                    Some("constraints-schema.json")
                }
                n if n.starts_with("sender-") && !n.contains("resource") => {
                    Some("sender-response-schema.json")
                }
                n if n.starts_with("receiver-") && !n.contains("resource") => {
                    Some("receiver-response-schema.json")
                }
                "bulk-sender-post.json" => Some("bulk-sender-post-schema.json"),
                "bulk-receiver-post.json" => Some("bulk-receiver-post-schema.json"),
                "bulk-post-confirm.json" => Some("bulk-response-schema.json"),
                "bulk-post-fail.json" | "stage-error.json" | "stage-fail.json" => {
                    Some("error.json")
                }
                _ => None,
            };
            if let Some(schema) = schema {
                v.validate(schema, &ex)
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
            }
            if !rtp(&name) {
                continue;
            }
            match schema {
                Some("sender-stage-schema.json") => {
                    round_trip::<SenderPatch>(&what, &ex);
                }
                Some("receiver-stage-schema.json") => {
                    round_trip::<ReceiverPatch>(&what, &ex);
                }
                Some("sender-response-schema.json") => {
                    round_trip::<Response<SenderStaged>>(&what, &ex);
                }
                Some("receiver-response-schema.json") => {
                    round_trip::<Response<ReceiverStaged>>(&what, &ex);
                }
                Some("constraints-schema.json") => {
                    round_trip::<Constraints>(&what, &ex);
                }
                Some("bulk-response-schema.json") => {
                    round_trip::<Vec<BulkResult>>(&what, &ex);
                }
                Some("error.json") => {
                    round_trip::<NmosError>(&what, &ex);
                }
                Some("bulk-sender-post-schema.json") => {
                    for item in parse_bulk(ex.to_string().as_bytes()).unwrap() {
                        round_trip::<SenderPatch>(&what, &item.params);
                    }
                }
                Some("bulk-receiver-post-schema.json") => {
                    for item in parse_bulk(ex.to_string().as_bytes()).unwrap() {
                        round_trip::<ReceiverPatch>(&what, &item.params);
                    }
                }
                _ => continue,
            }
            seen += 1;
        }
        assert!(seen >= 35, "{set}: only {seen} examples read");
    }
}

#[test]
fn is09_example_round_trips() {
    let mut v = Validator::new(IS09);
    let g = example(IS09, "global-get-200.json");
    v.validate("global.json", &g).unwrap();
    let read: Global = round_trip("global", &g);
    read.check().unwrap();
    assert_eq!(read.ptp.domain_number, 57);
    assert_eq!(read.heartbeat_interval().as_secs(), 8);
}
