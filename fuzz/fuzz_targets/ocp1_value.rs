// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway_control_ocp1::decode_value` for every type the model
//! describes: the first byte chooses a class and the next two (a number,
//! low byte first, so that no count of types is out of reach) one of its
//! properties or method parameters, the rest is read as a value of that type. A value
//! that decodes is written again and read back equal, and `skip_value`
//! agrees with `decode_value` on how many bytes the value takes. Also the
//! special notification readers.

#![no_main]

use anyway_control_model::{TypeDesc, CLASSES};
use anyway_control_ocp1::{decode_value, encode_value, skip_value, PropertyChangedRaw, Reader};
use libfuzzer_sys::fuzz_target;

/// The types of a class's properties and of its methods' parameters.
fn types(class: usize) -> Vec<&'static TypeDesc> {
    let c = CLASSES[class % CLASSES.len()];
    let mut out: Vec<&'static TypeDesc> = c.properties.iter().map(|p| &p.ty).collect();
    for m in c.methods {
        out.extend(m.inputs.iter().chain(m.outputs).map(|p| &p.ty));
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let [class, m0, m1, bytes @ ..] = data else {
        return;
    };
    let _ = PropertyChangedRaw::parse(bytes);
    let types = types(usize::from(*class));
    if types.is_empty() {
        return;
    }
    let desc = types[usize::from(u16::from_le_bytes([*m0, *m1])) % types.len()];
    let mut r = Reader::new(bytes);
    let decoded = decode_value(desc, &mut r);
    let used = bytes.len() - r.remaining();
    let mut s = Reader::new(bytes);
    let skipped = skip_value(desc, &mut s);
    assert_eq!(decoded.is_ok(), skipped.is_ok(), "{desc:?}");
    let Ok(value) = decoded else {
        return;
    };
    assert_eq!(used, bytes.len() - s.remaining(), "{desc:?}");
    let mut out = Vec::new();
    // An enum value the model does not list decodes but is not written.
    if encode_value(desc, &value, &mut out).is_ok() {
        let mut again = Reader::new(&out);
        let back = decode_value(desc, &mut again).expect("a written value decodes");
        // NaN is not equal to itself: compare what is written.
        let mut twice = Vec::new();
        encode_value(desc, &back, &mut twice).expect("a decoded value is written");
        assert_eq!(out, twice, "{desc:?}");
    }
});
