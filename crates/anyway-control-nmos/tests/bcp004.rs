// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! BCP-004-01 against AMWA's own schemas and examples.

mod support;

use anyway_control_nmos::bcp004::{
    constraint_sets, evaluate, set_constraint_sets, ConstraintSet, ParamValue, StreamParams,
    Verdict, CHANNEL_COUNT, PACKET_TIME,
};
use anyway_control_nmos::is04::{Rational, Receiver};
use anyway_control_nmos::TaiTime;
use serde_json::json;
use support::*;

fn sets() -> Vec<ConstraintSet> {
    vec![
        ConstraintSet::labelled("Stereo, 1 ms")
            .media_types(&["audio/L24", "audio/L16"])
            .channel_count(1, 2)
            .sample_rates(&[48000])
            .sample_depths(&[16, 24])
            .packet_times(&[1.0]),
        ConstraintSet {
            preference: -20,
            enabled: false,
            ..ConstraintSet::labelled("Stereo, 125 us")
        }
        .channel_count(1, 2)
        .sample_rates(&[48000, 96000])
        .packet_times(&[0.125]),
    ]
}

#[test]
fn what_we_write_is_valid_by_amwa_schemas() {
    let mut receiver = engine().receivers[0].clone();
    let version = TaiTime::new(1_800_000_000, 0).unwrap();
    set_constraint_sets(&mut receiver.caps, &sets(), version).unwrap();
    let v = serde_json::to_value(&receiver).unwrap();
    // The Receiver is still an IS-04 Receiver, and its caps are BCP-004-01's.
    Validator::new(IS04).check("receiver.json", &v);
    let mut bcp = Validator::new(BCP004);
    bcp.check("receiver_constraint_sets.json", &v);
    bcp.check("constraint_sets.json", &v["caps"]["constraint_sets"]);
    // The validator does refuse: a preference out of range, an empty set.
    let mut bad = v.clone();
    bad["caps"]["constraint_sets"][0]["urn:x-nmos:cap:meta:preference"] = json!(101);
    assert!(bcp.validate("receiver_constraint_sets.json", &bad).is_err());
    let mut bad = v.clone();
    bad["caps"]["constraint_sets"][0] = json!({});
    assert!(bcp.validate("receiver_constraint_sets.json", &bad).is_err());
    let mut bad = v.clone();
    bad["caps"].as_object_mut().unwrap().remove("version");
    assert!(bcp.validate("receiver_constraint_sets.json", &bad).is_err());
    // And it reads back as it was written.
    let back: Receiver = serde_json::from_value(v).unwrap();
    assert_eq!(
        constraint_sets(&back.caps),
        Ok(Some((sets(), Some(version))))
    );
}

#[test]
fn amwa_examples_are_read_and_written_back() {
    for file in examples(BCP004) {
        let example = example(BCP004, &file);
        let listed = example["caps"]["constraint_sets"].as_array().unwrap();
        for set in listed {
            let read = ConstraintSet::from_json(set);
            // Every constraint of AMWA's own examples is understood.
            assert!(!read.malformed, "{file}");
            for (urn, c) in &read.constraints {
                assert_eq!(c.not_understood, None, "{file}: {urn}");
            }
            // Written back, it reads as the same set, and is valid.
            let written = read.to_json();
            assert_eq!(ConstraintSet::from_json(&written), read, "{file}");
            Validator::new(BCP004).check("constraint_set.json", &written);
        }
    }
}

#[test]
fn amwa_level_bx_example_takes_what_it_says() {
    let example = example(BCP004, "receiver-audio-level-bx.json");
    let sets: Vec<ConstraintSet> = example["caps"]["constraint_sets"]
        .as_array()
        .unwrap()
        .iter()
        .map(ConstraintSet::from_json)
        .collect();
    let stream = |channels, rate, ptime| {
        StreamParams::audio(
            "audio/L24",
            channels,
            Rational::new(rate, 1),
            24,
            Some(ptime),
        )
    };
    // 8 channels at 48 kHz and 1 ms: the second set.
    assert_eq!(
        evaluate(&sets, &stream(8, 48000, 1.0)),
        Verdict::Satisfied {
            set: Some(1),
            preference: 0
        }
    );
    // 8 channels at 96 kHz: only at 125 us (the first), not at 1 ms (4 at most).
    assert_eq!(
        evaluate(&sets, &stream(8, 96000, 0.125)),
        Verdict::Satisfied {
            set: Some(0),
            preference: 0
        }
    );
    assert!(!evaluate(&sets, &stream(8, 96000, 1.0)).is_satisfied());
    assert_eq!(
        evaluate(&sets, &stream(4, 96000, 1.0)),
        Verdict::Satisfied {
            set: Some(2),
            preference: 0
        }
    );
    assert!(!evaluate(&sets, &stream(16, 48000, 1.0)).is_satisfied());
    // With the packet time unknown it is neither a yes nor a no, and the
    // verdict names the packet time.
    let mut unknown = stream(8, 48000, 1.0);
    unknown.0.remove(PACKET_TIME);
    let Verdict::Unknown { not_evaluated, .. } = evaluate(&sets, &unknown) else {
        panic!("a verdict without the packet time");
    };
    assert_eq!(not_evaluated[0].parameter, PACKET_TIME);
    // Too many channels for any set is a no all the same.
    unknown
        .0
        .insert(CHANNEL_COUNT.into(), ParamValue::Integer(64));
    assert!(evaluate(&sets, &unknown).is_refused());
}

#[test]
fn the_pattern_without_look_ahead_matches_the_same_names() {
    // support::NOT_META_PLAIN stands in for AMWA's look-ahead pattern.
    let plain = regex::Regex::new(NOT_META_PLAIN).unwrap();
    for (name, constraint) in [
        ("urn:x-nmos:cap:format:media_type", true),
        ("urn:x-nmos:cap:transport:packet_time", true),
        ("urn:x-nmos:cap:meta:label", false),
        ("urn:x-nmos:cap:meta:", false),
        ("urn:x-nmos:cap:meta", true),
        ("urn:x-nmos:cap:metadata:x", true),
        ("urn:x-nmos:cap:met:x", true),
        ("urn:x-nmos:cap:m", true),
        ("urn:x-nmos:cap:", true),
        ("urn:x-nmos:cap:xmeta:label", true),
        ("urn:x-example:cap:meta:label", false),
        ("x-urn:x-nmos:cap:format:a", false),
    ] {
        // What AMWA's pattern says, worked by hand.
        let wanted = name
            .strip_prefix("urn:x-nmos:cap:")
            .is_some_and(|rest| !rest.starts_with("meta:"));
        assert_eq!(wanted, constraint, "{name}");
        assert_eq!(plain.is_match(name), constraint, "{name}");
    }
}
