// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The JSON a page or a command line gives: `json::parse`, then the value
//! read as each AES70 type the first three bytes choose (a class, then a
//! property's number in two bytes, low first)
//! (`json::value::from_json`), written again (`to_json`) and read back
//! to the same value. Depth and size are the reader's to bound.

#![no_main]

use anyway_control_client::json::{self, value};
use anyway_control_model::{TypeDesc, CLASSES};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let [class, m0, m1, text @ ..] = data else {
        return;
    };
    let Ok(text) = core::str::from_utf8(text) else {
        return;
    };
    let Ok(j) = json::parse(text) else {
        return;
    };
    let c = CLASSES[usize::from(*class) % CLASSES.len()];
    let types: Vec<&'static TypeDesc> = c.properties.iter().map(|p| &p.ty).collect();
    if types.is_empty() {
        return;
    }
    let desc = types[usize::from(u16::from_le_bytes([*m0, *m1])) % types.len()];
    let Ok(v) = value::from_json(&j, desc) else {
        return;
    };
    let written = value::to_json(&v, Some(desc));
    let back = json::parse(&written).expect("written JSON parses");
    let again = value::from_json(&back, desc).expect("a written value reads as its type");
    assert_eq!(value::to_json(&again, Some(desc)), written);
});
