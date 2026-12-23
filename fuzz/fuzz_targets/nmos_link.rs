// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The links and texts that a registry or a device gives a controller: a
//! link is used only if it is an address of one host and a target that can
//! stand in a request, and nothing gets past the peer filter.

#![no_main]

use std::net::IpAddr;
use anyway_control_nmos::controller::link::At;

use anyway_control_nmos::controller::connect::{
    control_of, manifest_link, sdp_legs, sdp_packet_times, MAX_LEGS,
};
use anyway_control_nmos::controller::link::{
    admit, check, check_ws, Link, Scheme, MAX_TARGET_BYTES,
};
use libfuzzer_sys::fuzz_target;

fn is_good(link: &Link, from: At) {
    let ip = link.addr.ip();
    assert!(!ip.is_multicast() && !ip.is_unspecified() && link.addr.port() != 0);
    assert!(!ip.to_canonical().is_loopback() || from.ip().to_canonical().is_loopback());
    assert!(link.target.starts_with('/') && link.target.len() <= MAX_TARGET_BYTES + 1);
    assert!(link
        .target
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'#'));
}

fuzz_target!(|data: &[u8]| {
    let Some((how, text)) = data.split_first() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(text) else {
        return;
    };
    let from: At = [
        "192.0.2.5:8010",
        "[2001:db8::5]:8010",
        "[fe80::5%3]:8010",
        "127.0.0.1:8010",
    ][usize::from(how & 3)]
    .parse()
    .unwrap();
    if let Ok(link) = check(text, Scheme::Http, from) {
        is_good(&link, from);
        // Written out it reads as the same.
        if !link.addr.to_string().contains('%') {
            let again = format!("http://{}{}", link.addr, link.target);
            assert_eq!(check(&again, Scheme::Http, from), Ok(link.clone()));
        }
        let none = |_: IpAddr| false;
        assert!(admit(link, &none).is_err());
    }
    if let Ok(link) = check_ws(text, from) {
        is_good(&link, from);
        assert_eq!(link.addr.ip().to_canonical(), from.ip().to_canonical());
    }
    // The same rules where the link is inside a resource.
    let one = |ip: IpAddr| ip == IpAddr::from([192, 0, 2, 7]);
    if let Ok(control) = control_of(text, from, &one) {
        assert!(one(control.addr.ip().to_canonical()));
        assert!(control.base().starts_with('/') && control.base().ends_with('/'));
    }
    if let Ok(link) = manifest_link(text, from, &one) {
        assert!(one(link.addr().ip().to_canonical()));
    }
    assert!(sdp_legs(text).len() <= MAX_LEGS);
    for time in [sdp_packet_times(text).0, sdp_packet_times(text).1] {
        assert!(time.is_none_or(|t| t.is_finite() && t > 0.0));
    }
});
