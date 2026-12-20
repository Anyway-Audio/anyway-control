// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! AES70 values as JSON, both ways, guided by the model's type
//! descriptions: one small converter for every type instead of code per
//! type.
//!
//! The one JSON form of a `Value` in this workspace, version
//! [`VALUE_JSON_VERSION`]: the browser's engine (`anyway-control-web`)
//! and the command-line tool (`anyway-control --json`) both write it, so
//! the same value gives the same JSON in both. A change to the table below
//! is a new version.
//!
//! | AES70 | JSON |
//! |---|---|
//! | boolean | `true` / `false` |
//! | integers up to 32 bits, enum, bitset | number |
//! | 64-bit integers | number when within ±2^53, else a decimal string; either is read |
//! | float32, float64 | number; `"NaN"`, `"Infinity"`, `"-Infinity"` for those |
//! | string | string |
//! | blob, long blob, opaque | array of byte numbers |
//! | bitstring | array of booleans |
//! | class ID | array of numbers |
//! | list, array | array |
//! | 2-D list | array of columns (arrays, which may differ in length) |
//! | 2-D array | array of rows (arrays) |
//! | map, multimap | array of `[key, value]` pairs; read also as an object when the key is a string |
//! | variant | `{"variant": 0 or 1, "value": ...}` |
//! | struct | object by the model's field names (`{"ONo": 4097, ...}`); without a description, an array in wire order |
//!
//! An enum is read from its number or from an item's name, in any case.

use crate::json::{self, Json};
use crate::model::{EnumDesc, TypeDesc};
use crate::ocp1::Value;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write as _;

/// The version of the form in the table above. 1: the form of
/// `anyway-control-web` 0.1.0-beta.3, which the command-line tool also
/// writes from 0.1.0-beta.4 on.
pub const VALUE_JSON_VERSION: u32 = 1;

/// The largest integer a JavaScript number holds exactly.
const SAFE: u64 = (1 << 53) - 1;

/// Appends `value` as JSON; `desc` names struct fields (`None`: as the
/// value's own shape).
pub fn write(out: &mut String, value: &Value, desc: Option<&TypeDesc>) {
    match value {
        Value::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
        Value::U8(v) => num(out, v),
        Value::U16(v) => num(out, v),
        Value::U32(v) => num(out, v),
        Value::I8(v) => num(out, v),
        Value::I16(v) => num(out, v),
        Value::I32(v) => num(out, v),
        Value::U64(v) if *v <= SAFE => num(out, v),
        Value::U64(v) => json::string(out, &v.to_string()),
        Value::I64(v) if v.unsigned_abs() <= SAFE => num(out, v),
        Value::I64(v) => json::string(out, &v.to_string()),
        Value::F32(v) => float(out, f64::from(*v), &v.to_string()),
        Value::F64(v) => float(out, *v, &v.to_string()),
        Value::String(s) => json::string(out, s),
        Value::Bytes(b) => list(out, b.iter(), num),
        Value::Bits(b) => list(out, b.iter(), |out, b| {
            out.push_str(if *b { "true" } else { "false" })
        }),
        Value::ClassId(c) => list(out, c.iter(), num),
        Value::List(items) => {
            let item = desc.and_then(item_of);
            list(out, items.iter(), |out, v| write(out, v, item));
        }
        Value::Grid(rows) => {
            let item = desc.and_then(item_of);
            list(out, rows.iter(), |out, row| {
                list(out, row.iter(), |out, v| write(out, v, item))
            });
        }
        Value::Map(entries) => {
            let (k, v) = match desc {
                Some(TypeDesc::Map(k, v) | TypeDesc::MultiMap(k, v)) => (Some(*k), Some(*v)),
                _ => (None, None),
            };
            list(out, entries.iter(), |out, (key, val)| {
                out.push('[');
                write(out, key, k);
                out.push(',');
                write(out, val, v);
                out.push(']');
            });
        }
        Value::Variant(i, v) => {
            let arm = match desc {
                Some(TypeDesc::Variant(a, _)) if *i == 0 => Some(*a),
                Some(TypeDesc::Variant(_, b)) if *i == 1 => Some(*b),
                _ => None,
            };
            let _ = write!(out, "{{\"variant\":{i},\"value\":");
            write(out, v, arm);
            out.push('}');
        }
        Value::Enum(v) => num(out, v),
        Value::BitSet(v) => num(out, v),
        Value::Struct(fields) => match desc {
            Some(TypeDesc::Struct(s)) if s.fields.len() == fields.len() => {
                let mut o = json::Obj::new(out);
                for (f, v) in s.fields.iter().zip(fields) {
                    write(o.key(f.name), v, Some(&f.ty));
                }
                o.end();
            }
            _ => list(out, fields.iter(), |out, v| write(out, v, None)),
        },
    }
}

fn num(out: &mut String, v: impl core::fmt::Display) {
    let _ = write!(out, "{v}");
}

fn float(out: &mut String, v: f64, text: &str) {
    if v.is_nan() {
        out.push_str("\"NaN\"");
    } else if v.is_infinite() {
        out.push_str(if v > 0.0 {
            "\"Infinity\""
        } else {
            "\"-Infinity\""
        });
    } else {
        // Rust prints floats without an exponent, which is JSON.
        out.push_str(text);
    }
}

fn list<T>(out: &mut String, items: impl Iterator<Item = T>, mut each: impl FnMut(&mut String, T)) {
    out.push('[');
    for (i, item) in items.enumerate() {
        if i > 0 {
            out.push(',');
        }
        each(out, item);
    }
    out.push(']');
}

fn item_of(desc: &TypeDesc) -> Option<&'static TypeDesc> {
    match desc {
        TypeDesc::Array(item, _)
        | TypeDesc::List(item)
        | TypeDesc::List32(item)
        | TypeDesc::Array1D(item)
        | TypeDesc::List2D(item)
        | TypeDesc::Array2D(item) => Some(*item),
        _ => None,
    }
}

/// `value` as JSON text.
pub fn to_json(value: &Value, desc: Option<&TypeDesc>) -> String {
    let mut out = String::new();
    write(&mut out, value, desc);
    out
}

/// Reads `j` as a value of type `desc`. The error says what did not fit,
/// and where (`.Field[2]`).
pub fn from_json(j: &Json, desc: &TypeDesc) -> Result<Value, String> {
    read(j, desc, &mut String::new())
}

fn wrong<T>(path: &str, want: &str, got: &Json) -> Result<T, String> {
    let at = if path.is_empty() { "the value" } else { path };
    Err(format!("{at}: expected {want}, got {}", got.kind()))
}

/// An integer within `min..=max`, from a number without fraction or a
/// decimal string.
fn int(j: &Json, min: i128, max: i128, path: &str, want: &str) -> Result<i128, String> {
    let text = match j {
        Json::Number(t) | Json::String(t) => t.as_str(),
        _ => return wrong(path, want, j),
    };
    // i64 and u64 rather than i128: no 128-bit parsing or printing in the
    // module.
    let v: i128 = if let Ok(v) = text.parse::<i64>() {
        v.into()
    } else if let Ok(v) = text.parse::<u64>() {
        v.into()
    } else {
        // 3.0 or 1e3 from JavaScript: whole, within range.
        match text.parse::<f64>() {
            // Whole and within ±1e19 (no f64::fract in core).
            Ok(f) if f > -1e19 && f < 1e19 && (f as i128) as f64 == f => f as i128,
            _ => return wrong(path, want, j),
        }
    };
    if v < min || v > max {
        let at = if path.is_empty() { "the value" } else { path };
        return Err(format!("{at}: {text} is out of range for {want}"));
    }
    Ok(v)
}

/// A float from a number (parsed straight to `F`, so the shortest text of
/// a float32 reads back as that float32) or the names of the non-finite
/// values.
///
/// A number too large for `F` is an error, not an infinity: only the
/// names give those.
fn float_of<F>(j: &Json, path: &str, name: &str) -> Result<F, String>
where
    F: core::str::FromStr + From<f32> + Into<f64> + Copy,
{
    match j {
        Json::Number(t) => match t.parse::<F>() {
            Ok(v) if v.into().is_infinite() => {
                Err(format!("{path}: {t} is out of range for a {name}"))
            }
            Ok(v) => Ok(v),
            Err(_) => wrong(path, "a number", j),
        },
        Json::String(s) if s == "NaN" => Ok(F::from(f32::NAN)),
        Json::String(s) if s == "Infinity" => Ok(F::from(f32::INFINITY)),
        Json::String(s) if s == "-Infinity" => Ok(F::from(f32::NEG_INFINITY)),
        _ => wrong(path, "a number", j),
    }
}

fn items<'j>(j: &'j Json, path: &str, want: &str) -> Result<&'j [Json], String> {
    match j {
        Json::Array(items) => Ok(items),
        _ => wrong(path, want, j),
    }
}

fn each(items: &[Json], item: &TypeDesc, path: &mut String) -> Result<Vec<Value>, String> {
    let mut out = Vec::with_capacity(items.len().min(4096));
    for (i, j) in items.iter().enumerate() {
        let len = path.len();
        let _ = write!(path, "[{i}]");
        out.push(read(j, item, path)?);
        path.truncate(len);
    }
    Ok(out)
}

fn enum_value(j: &Json, e: &EnumDesc, path: &str) -> Result<u32, String> {
    if let Json::String(name) = j {
        if let Some((_, v)) = e.items.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            return Ok(*v);
        }
        if name.parse::<u32>().is_err() {
            let at = if path.is_empty() { "the value" } else { path };
            return Err(format!("{at}: \"{name}\" is not an item of {}", e.name));
        }
    }
    let max = if e.wide { 0xFFFF } else { 0xFF };
    int(j, 0, max, path, e.name).map(|v| v as u32)
}

fn read(j: &Json, desc: &TypeDesc, path: &mut String) -> Result<Value, String> {
    Ok(match desc {
        TypeDesc::Bool => match j {
            Json::Bool(b) => Value::Bool(*b),
            _ => return wrong(path, "a boolean", j),
        },
        TypeDesc::U8 => Value::U8(int(j, 0, 0xFF, path, "uint8")? as u8),
        TypeDesc::U16 => Value::U16(int(j, 0, 0xFFFF, path, "uint16")? as u16),
        TypeDesc::U32 => Value::U32(int(j, 0, u32::MAX.into(), path, "uint32")? as u32),
        TypeDesc::U64 => Value::U64(int(j, 0, u64::MAX.into(), path, "uint64")? as u64),
        TypeDesc::I8 => Value::I8(int(j, i8::MIN.into(), i8::MAX.into(), path, "int8")? as i8),
        TypeDesc::I16 => {
            Value::I16(int(j, i16::MIN.into(), i16::MAX.into(), path, "int16")? as i16)
        }
        TypeDesc::I32 => {
            Value::I32(int(j, i32::MIN.into(), i32::MAX.into(), path, "int32")? as i32)
        }
        TypeDesc::I64 => {
            Value::I64(int(j, i64::MIN.into(), i64::MAX.into(), path, "int64")? as i64)
        }
        TypeDesc::F32 => Value::F32(float_of(j, path, "float32")?),
        TypeDesc::F64 => Value::F64(float_of(j, path, "float64")?),
        TypeDesc::String => match j {
            Json::String(s) => Value::String(s.clone()),
            _ => return wrong(path, "a string", j),
        },
        TypeDesc::Blob | TypeDesc::LongBlob | TypeDesc::Opaque(_) => {
            let items = items(j, path, "an array of bytes")?;
            let mut bytes = Vec::with_capacity(items.len());
            for (i, b) in items.iter().enumerate() {
                bytes.push(int(b, 0, 0xFF, &format!("{path}[{i}]"), "a byte")? as u8);
            }
            Value::Bytes(bytes)
        }
        TypeDesc::Bitstring => {
            let items = items(j, path, "an array of booleans")?;
            let mut bits = Vec::with_capacity(items.len());
            for (i, b) in items.iter().enumerate() {
                match b {
                    Json::Bool(b) => bits.push(*b),
                    _ => return wrong(&format!("{path}[{i}]"), "a boolean", b),
                }
            }
            Value::Bits(bits)
        }
        TypeDesc::ClassId => {
            let items = items(j, path, "an array of numbers")?;
            let mut fields = Vec::with_capacity(items.len());
            for (i, f) in items.iter().enumerate() {
                fields.push(int(f, 0, 0xFFFF, &format!("{path}[{i}]"), "uint16")? as u16);
            }
            Value::ClassId(fields)
        }
        TypeDesc::AnyValue => {
            let at = if path.is_empty() { "the value" } else { path };
            return Err(format!("{at}: an OcaAnyValue has no type to read it as"));
        }
        TypeDesc::Array(item, _)
        | TypeDesc::List(item)
        | TypeDesc::List32(item)
        | TypeDesc::Array1D(item) => Value::List(each(items(j, path, "an array")?, item, path)?),
        TypeDesc::List2D(item) | TypeDesc::Array2D(item) => {
            let rows = items(j, path, "an array of rows")?;
            let mut out = Vec::with_capacity(rows.len().min(4096));
            for (r, row) in rows.iter().enumerate() {
                let len = path.len();
                let _ = write!(path, "[{r}]");
                out.push(each(items(row, path, "a row (an array)")?, item, path)?);
                path.truncate(len);
            }
            Value::Grid(out)
        }
        TypeDesc::Map(k, v) | TypeDesc::MultiMap(k, v) => {
            let mut out = Vec::new();
            match j {
                Json::Object(members) if matches!(k, TypeDesc::String) => {
                    for (name, val) in members {
                        let len = path.len();
                        let _ = write!(path, ".{name}");
                        out.push((Value::String(name.clone()), read(val, v, path)?));
                        path.truncate(len);
                    }
                }
                _ => {
                    for (i, pair) in items(j, path, "an array of [key, value] pairs")?
                        .iter()
                        .enumerate()
                    {
                        let len = path.len();
                        let _ = write!(path, "[{i}]");
                        match pair {
                            Json::Array(kv) if kv.len() == 2 => {
                                out.push((read(&kv[0], k, path)?, read(&kv[1], v, path)?));
                            }
                            _ => return wrong(path, "a [key, value] pair", pair),
                        }
                        path.truncate(len);
                    }
                }
            }
            Value::Map(out)
        }
        TypeDesc::Variant(a, b) => {
            let index = j.get("variant").ok_or_else(|| {
                format!("{path}: expected {{\"variant\": 0 or 1, \"value\": ...}}")
            })?;
            let index = int(index, 0, 1, &format!("{path}.variant"), "0 or 1")? as u8;
            let value = j
                .get("value")
                .ok_or_else(|| format!("{path}: a variant needs \"value\""))?;
            let len = path.len();
            path.push_str(".value");
            let v = read(value, if index == 0 { a } else { b }, path)?;
            path.truncate(len);
            Value::Variant(index, Box::new(v))
        }
        TypeDesc::Enum(e) => Value::Enum(enum_value(j, e, path)?),
        TypeDesc::BitSet => Value::BitSet(int(j, 0, 0xFFFF, path, "a 16-bit bitset")? as u16),
        TypeDesc::Struct(s) => {
            let mut fields = Vec::with_capacity(s.fields.len());
            match j {
                Json::Object(_) => {
                    for f in s.fields {
                        let len = path.len();
                        let _ = write!(path, ".{}", f.name);
                        let Some(v) = j.get(f.name) else {
                            return Err(format!("{path}: missing (a field of {})", s.name));
                        };
                        fields.push(read(v, &f.ty, path)?);
                        path.truncate(len);
                    }
                }
                Json::Array(items) if items.len() == s.fields.len() => {
                    for (f, v) in s.fields.iter().zip(items) {
                        let len = path.len();
                        let _ = write!(path, ".{}", f.name);
                        fields.push(read(v, &f.ty, path)?);
                        path.truncate(len);
                    }
                }
                _ => return wrong(path, s.name, j),
            }
            Value::Struct(fields)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::type_desc;
    use alloc::vec;

    fn round(v: &Value, d: &TypeDesc) -> Value {
        let text = to_json(v, Some(d));
        let j = json::parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
        from_json(&j, d).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn scalars_round_trip() {
        for (v, d) in [
            (Value::Bool(true), TypeDesc::Bool),
            (Value::U8(255), TypeDesc::U8),
            (Value::I16(-3), TypeDesc::I16),
            (Value::U64(u64::MAX), TypeDesc::U64),
            (Value::I64(i64::MIN), TypeDesc::I64),
            (Value::U64(5), TypeDesc::U64),
            (Value::F32(-6.5), TypeDesc::F32),
            (Value::F32(0.1), TypeDesc::F32),
            (Value::F32(f32::NEG_INFINITY), TypeDesc::F32),
            (Value::F64(1e300), TypeDesc::F64),
            (Value::String("Ch \"1\"".into()), TypeDesc::String),
            (Value::Bytes(vec![0, 255]), TypeDesc::Blob),
            (Value::Bits(vec![true, false]), TypeDesc::Bitstring),
            (Value::ClassId(vec![1, 1, 2]), TypeDesc::ClassId),
        ] {
            assert_eq!(round(&v, &d), v);
        }
        assert_eq!(to_json(&Value::F32(0.1), None), "0.1");
        // A device's NaN and infinities: JSON has none, so they are these
        // strings, and the same strings set them.
        assert_eq!(to_json(&Value::F32(f32::NAN), None), "\"NaN\"");
        assert_eq!(to_json(&Value::F64(f64::INFINITY), None), "\"Infinity\"");
        assert_eq!(
            to_json(&Value::F32(f32::NEG_INFINITY), None),
            "\"-Infinity\""
        );
        assert!(matches!(
            from_json(&json::parse("\"NaN\"").unwrap(), &TypeDesc::F64),
            Ok(Value::F64(v)) if v.is_nan()
        ));
        assert_eq!(
            to_json(&Value::U64(u64::MAX), None),
            "\"18446744073709551615\""
        );
        assert_eq!(to_json(&Value::U64(1 << 40), None), "1099511627776");
    }

    #[test]
    fn structs_are_objects_by_field_name() {
        let d = type_desc("OcaObjectIdentification").expect("in the model");
        let v = Value::Struct(vec![
            Value::U32(4097),
            Value::Struct(vec![Value::ClassId(vec![1, 1, 2]), Value::U16(2)]),
        ]);
        let text = to_json(&v, Some(&d));
        assert_eq!(
            text,
            r#"{"ONo":4097,"ClassIdentification":{"ClassID":[1,1,2],"ClassVersion":2}}"#
        );
        assert_eq!(round(&v, &d), v);
        // Without the description: the fields in wire order.
        assert_eq!(to_json(&v, None), "[4097,[[1,1,2],2]]");
        // Read from an array in wire order too.
        let j = json::parse("[4097,[[1,1,2],2]]").unwrap();
        assert_eq!(from_json(&j, &d).unwrap(), v);
    }

    #[test]
    fn enums_by_number_or_name() {
        let d = type_desc("OcaStatus").expect("in the model");
        let TypeDesc::Enum(e) = d else {
            panic!("an enum")
        };
        let (name, v) = e.items[1];
        let by_name = from_json(&Json::String(name.to_lowercase()), &d).unwrap();
        assert_eq!(by_name, Value::Enum(v));
        assert_eq!(
            from_json(&Json::Number(v.to_string()), &d).unwrap(),
            Value::Enum(v)
        );
        assert!(from_json(&Json::String("NoSuchItem".into()), &d).is_err());
    }

    #[test]
    fn errors_say_where() {
        let d = type_desc("OcaObjectIdentification").expect("in the model");
        let j = json::parse(r#"{"ONo":-1,"ClassIdentification":[1]}"#).unwrap();
        let e = from_json(&j, &d).unwrap_err();
        assert!(e.contains(".ONo"), "{e}");
        assert!(from_json(&json::parse("300").unwrap(), &TypeDesc::U8).is_err());
        assert!(from_json(&json::parse("1.5").unwrap(), &TypeDesc::U8).is_err());
        assert!(from_json(&json::parse("\"x\"").unwrap(), &TypeDesc::F32).is_err());
        // Out of range is refused, not made an infinity.
        let e = from_json(&json::parse("1e39").unwrap(), &TypeDesc::F32).unwrap_err();
        assert!(e.contains("out of range for a float32"), "{e}");
        assert!(from_json(&json::parse("-1e39").unwrap(), &TypeDesc::F32).is_err());
        assert!(from_json(&json::parse("1e309").unwrap(), &TypeDesc::F64).is_err());
        assert_eq!(
            from_json(&json::parse("3.4e38").unwrap(), &TypeDesc::F32),
            Ok(Value::F32(3.4e38))
        );
        assert_eq!(
            from_json(&json::parse("1e39").unwrap(), &TypeDesc::F64),
            Ok(Value::F64(1e39))
        );
        assert!(from_json(&json::parse("[]").unwrap(), &TypeDesc::AnyValue).is_err());
    }
}
