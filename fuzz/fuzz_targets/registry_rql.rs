// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! An RQL expression (`query.rql`), in a query and in a subscription's
//! `params`. Never a panic, and never deeper or longer than the bounds.

#![no_main]

mod common;

use anyway_control_nmos::api::Request;
use libfuzzer_sys::fuzz_target;
use serde_json::json;

fuzz_target!(|data: &[u8]| {
    let Some(rql) = common::target_text(data) else {
        return;
    };
    // `&` would end the parameter: the whole input is the expression.
    if rql.contains('&') {
        return;
    }
    let mut r = common::registry().lock().unwrap();
    let target = format!("/x-nmos/query/v1.3/sources?query.rql={rql}");
    let answer = r.handle(
        &Request::new("GET", &target).with_host(common::HOST),
        common::now(),
    );
    assert!(
        matches!(answer.status, 200 | 400 | 501),
        "{} for {rql}",
        answer.status
    );
    let body = json!({
        "max_update_rate_ms": 100, "persist": true, "resource_path": "/sources",
        "params": {"query.rql": rql},
    })
    .to_string();
    let answer = r.handle(
        &Request::new("POST", "/x-nmos/query/v1.3/subscriptions")
            .with_host(common::HOST)
            .with_json(body.as_bytes()),
        common::now(),
    );
    assert!(
        matches!(answer.status, 200 | 201 | 400 | 501 | 503),
        "{} for {rql}",
        answer.status
    );
});
