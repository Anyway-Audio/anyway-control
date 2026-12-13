// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every type of the model crosses to JSON and back unchanged.

use aes70_controller::model::{TypeDesc, TYPES};
use aes70_controller::ocp1::{decode_value, encode_value, sample, Reader, Rng, Value};
use aes70_web::{json, value};

/// Equal, a NaN equal to any NaN (its payload is not kept).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::F32(x), Value::F32(y)) => x == y || (x.is_nan() && y.is_nan()),
        (Value::F64(x), Value::F64(y)) => x == y || (x.is_nan() && y.is_nan()),
        (Value::List(x) | Value::Struct(x), Value::List(y) | Value::Struct(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        (Value::Grid(x), Value::Grid(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|(r, s)| r.len() == s.len() && r.iter().zip(s).all(|(a, b)| same(a, b)))
        }
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((k, v), (l, w))| same(k, l) && same(v, w))
        }
        (Value::Variant(i, x), Value::Variant(j, y)) => i == j && same(x, y),
        _ => a == b,
    }
}

#[test]
fn every_model_type_round_trips_through_json() {
    let mut rng = Rng::new(7);
    let mut checked = 0;
    for (name, desc) in TYPES {
        for _ in 0..20 {
            let Some(bytes) = sample(desc, &mut rng) else {
                break;
            };
            let v = decode_value(desc, &mut Reader::new(&bytes))
                .unwrap_or_else(|e| panic!("{name}: the sample does not decode: {e}"));
            let text = value::to_json(&v, Some(desc));
            let j = json::parse(&text).unwrap_or_else(|e| panic!("{name}: {text}: {e}"));
            let back = value::from_json(&j, desc).unwrap_or_else(|e| panic!("{name}: {text}: {e}"));
            assert!(
                same(&v, &back),
                "{name}: {v:?} became {back:?} through {text}"
            );
            let mut again = Vec::new();
            encode_value(desc, &back, &mut again).unwrap();
            if !matches!(desc, TypeDesc::F32 | TypeDesc::F64) {
                // NaN payloads aside, the same bytes.
                let has_nan = text.contains("\"NaN\"");
                assert!(has_nan || again == bytes, "{name}: {text}");
            }
            checked += 1;
        }
    }
    assert!(checked > 2000, "{checked} values checked");
}
