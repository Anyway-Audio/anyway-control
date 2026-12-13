// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_model::TypeDesc;

pub fn hex(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    digits
        .chunks(2)
        .map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

/// True when `desc` contains an `Opaque` or an `AnyValue` anywhere.
#[allow(dead_code)] // not every test file uses it
pub fn mentions_opaque_or_any(desc: &TypeDesc) -> bool {
    match desc {
        TypeDesc::Opaque(_) | TypeDesc::AnyValue => true,
        TypeDesc::Array(item, _)
        | TypeDesc::List(item)
        | TypeDesc::List32(item)
        | TypeDesc::Array1D(item)
        | TypeDesc::List2D(item)
        | TypeDesc::Array2D(item) => mentions_opaque_or_any(item),
        TypeDesc::Map(a, b) | TypeDesc::MultiMap(a, b) | TypeDesc::Variant(a, b) => {
            mentions_opaque_or_any(a) || mentions_opaque_or_any(b)
        }
        TypeDesc::Struct(s) => s.fields.iter().any(|f| mentions_opaque_or_any(&f.ty)),
        _ => false,
    }
}
