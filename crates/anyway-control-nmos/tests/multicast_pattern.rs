// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The `destination_ip` constraint of a multicast-only Sender: the pattern
//! it advertises in `/constraints` admits exactly what a `PATCH` is let
//! through with (IS-05 constraint-schema.json; a value outside the
//! constraints is a 400).

use std::net::{IpAddr, Ipv4Addr};

use anyway_control_nmos::is05::{
    sendable_group, Connection, Constraint, Constraints, SenderPatch, SenderStaged,
    MULTICAST_GROUP_PATTERN,
};
use regex::Regex;
use serde_json::json;

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// Unicast addresses in the private ranges (RFC 1918), built from octets.
fn private() -> [String; 3] {
    [
        Ipv4Addr::from(0xC0A8_010A).to_string(),
        Ipv4Addr::from(0x0A00_0001).to_string(),
        Ipv4Addr::from(0x0AFF_FFFF).to_string(),
    ]
}

fn pattern() -> Regex {
    Regex::new(MULTICAST_GROUP_PATTERN).unwrap()
}

fn mcast_sender() -> Connection<SenderStaged> {
    let staged: SenderStaged = serde_json::from_value(json!({
        "receiver_id": null, "master_enable": false,
        "transport_params": [{"source_ip": "192.0.2.10", "destination_ip": "239.69.1.1", "source_port": "auto", "destination_port": 5004, "rtp_enabled": true}]
    }))
    .unwrap();
    Connection::new(
        staged,
        Constraints::rtp_mcast_sender(&[&[ip("192.0.2.10")]]),
    )
    .unwrap()
}

fn patch_destination(s: &mut Connection<SenderStaged>, dest: &str) -> Result<(), u16> {
    let p: SenderPatch =
        serde_json::from_value(json!({"transport_params": [{"destination_ip": dest}]})).unwrap();
    s.patch(&p, anyway_control_nmos::TaiTime::new(1_000, 0).unwrap())
        .map(|_| ())
        .map_err(|e| e.code)
}

#[test]
fn a_multicast_sender_advertises_a_pattern_and_a_description_on_destination_ip() {
    let c = Constraints::rtp_mcast_sender(&[&[ip("192.0.2.10")], &[ip("198.51.100.10")]]);
    assert_eq!(c.legs(), 2);
    for leg in &c.0 {
        let d = &leg["destination_ip"];
        assert_eq!(d.pattern.as_deref(), Some(MULTICAST_GROUP_PATTERN));
        assert!(d.description.as_deref().is_some_and(|t| !t.is_empty()));
        assert!(d.allowed.is_none() && d.minimum.is_none() && d.maximum.is_none());
        assert_eq!(d, &Constraint::multicast_group());
    }
    // The rest is what an RTP Sender has.
    let plain = Constraints::rtp_sender(&[&[ip("192.0.2.10")], &[ip("198.51.100.10")]]);
    for (m, p) in c.0.iter().zip(&plain.0) {
        assert_eq!(m.keys().collect::<Vec<_>>(), p.keys().collect::<Vec<_>>());
        for k in m.keys().filter(|k| *k != "destination_ip") {
            assert_eq!(m[k], p[k], "{k}");
        }
    }
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(
        v[0]["destination_ip"]["pattern"],
        json!(MULTICAST_GROUP_PATTERN)
    );
}

#[test]
fn the_pattern_admits_sendable_groups_and_auto() {
    let re = pattern();
    for s in [
        "239.69.1.1",
        "239.69.0.0",
        "224.0.2.0",
        "224.1.0.0",
        "224.2.127.253",
        "224.2.127.255",
        "224.2.126.254",
        "232.105.26.177",
        "239.255.255.254",
        "239.254.255.255",
        "239.255.254.255",
        "225.0.0.0",
        "238.255.255.255",
        "auto",
    ] {
        assert!(re.is_match(s), "{s} should match");
    }
}

#[test]
fn the_pattern_refuses_unicast_broadcast_kept_groups_and_odd_spellings() {
    let re = pattern();
    for s in private().iter().map(String::as_str).chain([
        "192.0.2.10",
        "255.255.255.255",
        "0.0.0.0",
        "223.255.255.255",
        "240.0.0.0",
        // The control blocks (PTP's 224.0.1.129 is in the second) and SAP's.
        "224.0.0.1",
        "224.0.0.251",
        "224.0.1.129",
        "224.0.1.255",
        "224.2.127.254",
        "239.255.255.255",
        // Not dotted decimal as written by this crate and the schema's ipv4.
        "239.069.1.1",
        "239.69.1",
        "239.69.1.1.1",
        " 239.69.1.1",
        "239.69.1.1 ",
        "239.69.1.256",
        "ff02::1",
        "ff3e::1234",
        "AUTO",
        "autox",
        "",
    ]) {
        assert!(!re.is_match(s), "{s} should not match");
    }
}

/// The octet values where the pattern's branches change, and a few more.
const EDGES: [u8; 22] = [
    0, 1, 2, 3, 9, 10, 99, 100, 119, 120, 126, 127, 128, 129, 130, 199, 200, 249, 250, 253, 254,
    255,
];

#[test]
fn the_pattern_and_the_check_agree() {
    let re = pattern();
    let agree = |g: Ipv4Addr| {
        assert_eq!(re.is_match(&g.to_string()), sendable_group(g), "{g}");
    };
    // Every address under 224.0/14 (the control blocks and SAP's
    // 224.2.127.254), and under 239.255/16.
    for b in 0..=3u8 {
        for c in 0..=255u8 {
            for d in 0..=255u8 {
                agree(Ipv4Addr::new(224, b, c, d));
            }
        }
    }
    for c in 0..=255u8 {
        for d in 0..=255u8 {
            agree(Ipv4Addr::new(239, 255, c, d));
        }
    }
    // Every second octet of every multicast first octet.
    for a in 224..=239u8 {
        for b in 0..=255u8 {
            for (c, d) in [(0, 0), (127, 254), (255, 255)] {
                agree(Ipv4Addr::new(a, b, c, d));
            }
        }
    }
    // Every first octet with the edge values in the other three.
    for a in 0..=255u8 {
        for &b in &EDGES {
            for &c in &EDGES {
                for &d in &EDGES {
                    agree(Ipv4Addr::new(a, b, c, d));
                }
            }
        }
    }
}

#[test]
fn a_multicast_sender_is_accepted_by_a_connection() {
    // A Connection refuses a pattern it cannot check: this one it checks.
    let mut s = mcast_sender();
    assert!(s
        .set_constraints(Constraints::rtp_mcast_sender(&[&[ip("198.51.100.10")]]))
        .is_ok());
}

#[test]
fn a_patch_is_refused_exactly_where_the_pattern_refuses() {
    let re = pattern();
    for dest in private().iter().map(String::as_str).chain([
        "239.69.1.1",
        "224.0.2.0",
        "232.105.26.177",
        "auto",
        "255.255.255.255",
        "224.0.0.251",
        "224.0.1.129",
        "224.2.127.254",
        "239.255.255.255",
        "ff3e::1234",
    ]) {
        let mut s = mcast_sender();
        let got = patch_destination(&mut s, dest);
        if re.is_match(dest) {
            assert_eq!(got, Ok(()), "{dest}");
        } else {
            assert_eq!(got, Err(400), "{dest}");
        }
    }
}

#[test]
fn a_patch_with_an_odd_spelling_is_refused() {
    for dest in ["239.069.1.1", "239.69.1", " 239.69.1.1", "AUTO"] {
        assert!(!pattern().is_match(dest), "{dest}");
        let p: Result<SenderPatch, _> =
            serde_json::from_value(json!({"transport_params": [{"destination_ip": dest}]}));
        // Refused when the request is read (a 400), before the constraints.
        assert!(p.is_err(), "{dest}");
    }
}

#[test]
fn other_patterns_are_still_refused() {
    let staged = mcast_sender().staged().clone();
    let mut c = Constraints::rtp_mcast_sender(&[&[ip("192.0.2.10")]]);
    c.0[0].get_mut("destination_ip").unwrap().pattern = Some("^239\\.".into());
    assert_eq!(Connection::new(staged, c).unwrap_err().code, 500);
}
