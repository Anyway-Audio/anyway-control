// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A Query API query string, whole: the pairs, percent-decoding, basic
//! queries, paging, downgrade, ancestry and RQL, through
//! `Registry::handle`. The answer is 200, 400, 409 or 501, and its `Link`
//! header holds nothing that ends a URL.

#![no_main]

mod common;

use anyway_control_nmos::api::Request;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some(query) = common::target_text(data) else {
        return;
    };
    let mut r = common::registry().lock().unwrap();
    for kind in ["sources", "nodes"] {
        let target = format!("/x-nmos/query/v1.3/{kind}?{query}");
        let answer = r.handle(
            &Request::new("GET", &target).with_host(common::HOST),
            common::now(),
        );
        assert!(
            matches!(answer.status, 200 | 400 | 409 | 501),
            "{} for {target}",
            answer.status
        );
        for (name, value) in &answer.headers {
            if *name == "Link" {
                for part in value.split(", ") {
                    let url = part.split_once(">; rel=").expect("a link").0;
                    assert!(!url[1..].contains(['<', '>', '"', ' ', ',']), "{value}");
                }
            }
        }
    }
});
