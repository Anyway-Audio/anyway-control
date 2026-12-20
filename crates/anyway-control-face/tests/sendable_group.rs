// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The groups a send may use are the groups a multicast Sender's IS-05
//! `destination_ip` constraint admits: `adaptation::sendable_group` (what
//! Anyway Route checks a send against) and
//! `anyway_control_nmos::is05::sendable_group` (what the advertised pattern
//! is checked against) are one rule.

use std::net::Ipv4Addr;

use anyway_control_face::adaptation::sendable_group;
use anyway_control_nmos::is05::sendable_group as nmos_sendable_group;

#[test]
fn the_face_and_the_nmos_constraint_keep_the_same_groups() {
    let agree = |g: Ipv4Addr| assert_eq!(sendable_group(g), nmos_sendable_group(g), "{g}");
    // All of 224.0/14 (the control blocks and SAP's 224.2.127.254) and
    // 239.255/16 (SAP's 239.255.255.255).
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
    // Every first octet, with edge values in the rest.
    let edges = [0u8, 1, 2, 127, 128, 254, 255];
    for a in 0..=255u8 {
        for &b in &edges {
            for &c in &edges {
                for &d in &edges {
                    agree(Ipv4Addr::new(a, b, c, d));
                }
            }
        }
    }
}
