// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A registry with a few resources, made once for a fuzz target.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyway_control_nmos::api::Request;
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::registry::{Config, Now, Registry};
use anyway_control_nmos::TaiTime;
use serde_json::json;

pub const HOST: &str = "192.0.2.1:8010";

pub fn now() -> Now {
    Now::new(
        TaiTime::new(1_800_000_000, 0).unwrap(),
        Duration::from_secs(1),
    )
}

fn id(n: u32) -> String {
    format!("5a5a5a5a-0000-4000-8000-{n:012x}")
}

fn filled() -> Registry {
    let mut r = Registry::new(Config::new(Uuid::new_v4([7; 16]))).unwrap();
    let v = "1700000000:0";
    let node = json!({
        "id": id(1), "version": v, "label": "node", "description": "", "tags": {"site": ["a", "b"]},
        "href": "http://192.0.2.10:3212/", "hostname": "node", "caps": {},
        "api": {"versions": ["v1.3"], "endpoints": [{"host": "192.0.2.10", "port": 3212, "protocol": "http"}]},
        "services": [], "clocks": [{"name": "clk0", "ref_type": "internal"}],
        "interfaces": [{"name": "en0", "chassis_id": null, "port_id": "02-00-00-00-00-01"}],
    });
    let device = json!({
        "id": id(2), "version": v, "label": "device", "description": "", "tags": {},
        "type": "urn:x-nmos:device:generic", "node_id": id(1), "senders": [], "receivers": [], "controls": [],
    });
    let source = |n: u32, parents: Vec<String>| {
        json!({
            "id": id(n), "version": v, "label": format!("source {n}"), "description": "", "tags": {},
            "format": "urn:x-nmos:format:audio", "caps": {}, "device_id": id(2), "parents": parents,
            "clock_name": "clk0", "channels": [{"label": "L"}], "grain_rate": {"numerator": 48000},
        })
    };
    for (kind, data) in [
        ("node", node),
        ("device", device),
        ("source", source(3, vec![])),
        ("source", source(4, vec![id(3)])),
        ("source", source(5, vec![id(4)])),
    ] {
        let body = json!({"type": kind, "data": data}).to_string();
        let answer = r.handle(
            &Request::new("POST", "/x-nmos/registration/v1.3/resource")
                .with_host(HOST)
                .with_json(body.as_bytes()),
            now(),
        );
        assert_eq!(
            answer.status,
            201,
            "{}",
            String::from_utf8_lossy(&answer.body)
        );
    }
    r
}

/// The registry, shared by every run of the target.
pub fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(filled()))
}

/// A string that can stand in a request target: no control character and
/// no space (the listener's head parser lets none through).
pub fn target_text(data: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(data).ok()?;
    text.bytes().all(|b| b > 0x20 && b != 0x7f).then_some(text)
}
