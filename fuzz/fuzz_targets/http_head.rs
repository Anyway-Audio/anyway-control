// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway_control_nmos_net::http::parse_head`: a request head as a peer
//! sends it. What is read is then given to the registry's guard and
//! handler, as the listener does.

#![no_main]

use anyway_control_nmos_net::http::{parse_head, MAX_BODY_BYTES};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok((request, length)) = parse_head(data) else {
        return;
    };
    assert!(length <= MAX_BODY_BYTES);
    assert!(request.target.starts_with('/'));
    assert!(request.host.is_some());
    let api = request.as_api();
    assert_eq!(api.method, request.method);
});
