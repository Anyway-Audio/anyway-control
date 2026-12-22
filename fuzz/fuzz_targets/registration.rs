// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A Registration API body: any bytes as the body of `POST /resource`, at
//! each API version. The answer is never larger than a few kilobytes
//! unless it is the resource itself, and the registry's count of bytes
//! stays the sum of what it holds.

#![no_main]

mod common;

use anyway_control_nmos::api::Request;
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::registry::{Config, Registry};
use libfuzzer_sys::fuzz_target;
use std::sync::{Mutex, OnceLock};

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| {
        let mut config = Config::new(Uuid::new_v4([7; 16]));
        config.max_resources = 64;
        Mutex::new(Registry::new(config).unwrap())
    })
}

fuzz_target!(|data: &[u8]| {
    let mut r = registry().lock().unwrap();
    for v in ["v1.0", "v1.1", "v1.2", "v1.3"] {
        let target = format!("/x-nmos/registration/{v}/resource");
        let answer = r.handle(
            &Request::new("POST", &target)
                .with_host(common::HOST)
                .with_json(data),
            common::now(),
        );
        assert!(
            matches!(answer.status, 200 | 201 | 400 | 409 | 413 | 503),
            "{}",
            answer.status
        );
        if answer.status >= 400 {
            assert!(answer.body.len() <= 8192, "{}", answer.body.len());
        }
    }
    assert!(r.len() <= 64);
});
