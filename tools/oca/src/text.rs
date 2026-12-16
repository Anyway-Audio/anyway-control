// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Values as text, by the type the model gives: what `oca` prints, and
//! what it reads from the command line.
//!
//! Integers are decimal; floats take the shortest form that reads back
//! the same (`-6`, `0.5`), or `inf`, `-inf` or `nan` (any case on input;
//! a number out of range for the type is refused); booleans are `true` / `false`. A string is
//! bare when it is the whole argument and quoted, with JSON escapes,
//! inside a list or other value and on output. An enum is an item name
//! (any case) or number on input, the name on output, `#<n>` for a
//! number with no name. A bitset is a number, or numbers joined by `|`;
//! blobs are hex; a bitstring is binary digits; a class ID is dotted
//! (`1.1.3`). An empty blob is `0x`, an empty bitstring `0b` and an empty
//! class ID `.`, so a list of one is not `[]`. A count the wire cannot
//! carry (a string past 65535 characters, say) is refused when parsed.
//! Lists are `[a, b]` (2-D: `[[a, b], [c, d]]`), structs
//! `{a, b}` in field order, maps `{k: v}`, a variant `<index>:<value>`.

use crate::print::{escape_arg, MarkRun};
use aes70_controller::model::{EnumDesc, TypeDesc};
use aes70_controller::ocp1::Value;
use std::fmt::Write;

/// `v` as text, safe to print: strings are quoted, with JSON escapes
/// for every character [`needs_escape`] names, so a device string cannot
/// act on the terminal.
pub fn format_value(desc: &TypeDesc, v: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, Some(desc), v);
    out
}

/// The item type of a list-like `desc`.
fn item_of(desc: Option<&TypeDesc>) -> Option<&'static TypeDesc> {
    match desc? {
        TypeDesc::Array(item, _)
        | TypeDesc::List(item)
        | TypeDesc::List32(item)
        | TypeDesc::Array1D(item)
        | TypeDesc::List2D(item)
        | TypeDesc::Array2D(item) => Some(item),
        _ => None,
    }
}

/// Writes `v` by its shape, `desc` giving enum names, struct fields and
/// the types inside; a value that does not match its description is
/// written by its shape alone.
fn write_value(out: &mut String, desc: Option<&TypeDesc>, v: &Value) {
    // Writing to a String does not fail.
    let _ = match v {
        Value::Bool(b) => write!(out, "{b}"),
        Value::U8(n) => write!(out, "{n}"),
        Value::U16(n) => write!(out, "{n}"),
        Value::U32(n) => write!(out, "{n}"),
        Value::U64(n) => write!(out, "{n}"),
        Value::I8(n) => write!(out, "{n}"),
        Value::I16(n) => write!(out, "{n}"),
        Value::I32(n) => write!(out, "{n}"),
        Value::I64(n) => write!(out, "{n}"),
        // Display gives the shortest form that reads back the same.
        Value::F32(x) => write!(out, "{x}"),
        Value::F64(x) => write!(out, "{x}"),
        Value::String(s) => {
            quote(out, s);
            Ok(())
        }
        // Empty ones have a mark of their own, so a list of one is not `[]`.
        Value::Bytes(bytes) if bytes.is_empty() => write!(out, "0x"),
        Value::Bytes(bytes) => bytes.iter().try_for_each(|b| write!(out, "{b:02x}")),
        Value::Bits(bits) if bits.is_empty() => write!(out, "0b"),
        Value::Bits(bits) => {
            out.extend(bits.iter().map(|&b| if b { '1' } else { '0' }));
            Ok(())
        }
        Value::ClassId(fields) if fields.is_empty() => write!(out, "."),
        Value::ClassId(fields) => {
            let parts: Vec<String> = fields.iter().map(u16::to_string).collect();
            out.push_str(&parts.join("."));
            Ok(())
        }
        Value::List(items) => {
            let item = item_of(desc);
            list(out, '[', ']', items, |out, v| write_value(out, item, v));
            Ok(())
        }
        Value::Grid(rows) => {
            let item = item_of(desc);
            list(out, '[', ']', rows, |out, row| {
                list(out, '[', ']', row, |out, v| write_value(out, item, v));
            });
            Ok(())
        }
        Value::Map(entries) => {
            let (key, val) = match desc {
                Some(TypeDesc::Map(k, v) | TypeDesc::MultiMap(k, v)) => (Some(*k), Some(*v)),
                _ => (None, None),
            };
            list(out, '{', '}', entries, |out, (k, v)| {
                write_value(out, key, k);
                out.push_str(": ");
                write_value(out, val, v);
            });
            Ok(())
        }
        Value::Variant(index, v) => {
            let arm = match (desc, index) {
                (Some(TypeDesc::Variant(first, _)), 0) => Some(*first),
                (Some(TypeDesc::Variant(_, second)), 1) => Some(*second),
                _ => None,
            };
            let _ = write!(out, "{index}:");
            write_value(out, arm, v);
            Ok(())
        }
        Value::Enum(n) => match desc {
            Some(TypeDesc::Enum(e)) => match e.items.iter().find(|(_, v)| v == n) {
                Some((name, _)) => write!(out, "{name}"),
                None => write!(out, "#{n}"),
            },
            _ => write!(out, "#{n}"),
        },
        Value::BitSet(n) => write!(out, "{n}"),
        Value::Struct(fields) => {
            let descs = match desc {
                Some(TypeDesc::Struct(s)) if s.fields.len() == fields.len() => Some(s.fields),
                _ => None,
            };
            let mut i = 0;
            list(out, '{', '}', fields, |out, v| {
                write_value(out, descs.map(|d| &d[i].ty), v);
                i += 1;
            });
            Ok(())
        }
    };
}

/// `items` between `open` and `close`, separated by `, `.
fn list<T>(
    out: &mut String,
    open: char,
    close: char,
    items: &[T],
    mut each: impl FnMut(&mut String, &T),
) {
    out.push(open);
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        each(out, item);
    }
    out.push(close);
}

/// `s` quoted with JSON escapes, every character [`MarkRun`] escapes
/// (what `needs_escape` names, a long run of combining marks) escaped (as `\uXXXX` when JSON has no shorter form).
fn quote(out: &mut String, s: &str) {
    out.push('"');
    let mut run = MarkRun::default();
    for c in s.chars() {
        let escaped = run.escapes(c);
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if escaped => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    // Writing to a String does not fail.
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `text` as a value of type `desc`, or why it is not one, naming the form
/// expected. A string type takes the whole text as it is.
pub fn parse_value(desc: &TypeDesc, text: &str) -> Result<Value, String> {
    let value = if matches!(desc, TypeDesc::String) {
        Value::String(text.to_string())
    } else {
        let mut cursor = Cursor { text, pos: 0 };
        let value = cursor.value(desc)?;
        cursor.skip_space();
        if !cursor.rest().is_empty() {
            return Err(format!(
                "unexpected \"{}\" after the value",
                escape_arg(cursor.rest())
            ));
        }
        value
    };
    fits(desc, &value)?;
    Ok(value)
}

/// The most a 16-bit count can say.
const MAX16: usize = u16::MAX as usize;

/// `Ok` when `n` is at most `max`; else what is too long.
fn at_most(what: &str, unit: &str, n: usize, max: usize) -> Result<(), String> {
    if n <= max {
        Ok(())
    } else {
        Err(format!(
            "{what} holds at most {max} {unit}; this one has {n}"
        ))
    }
}

/// Checks the counts the wire carries: strings, blobs, bitstrings, class
/// IDs, lists, maps and 2-D values within their counts, 2-D rows all of
/// one length, so that a value that parses also encodes.
fn fits(desc: &TypeDesc, v: &Value) -> Result<(), String> {
    let max32 = usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    match (desc, v) {
        (TypeDesc::String, Value::String(s)) => {
            at_most("a string", "characters", s.chars().count(), MAX16)
        }
        (TypeDesc::Blob, Value::Bytes(b)) => at_most("a blob", "bytes", b.len(), MAX16),
        (TypeDesc::LongBlob, Value::Bytes(b)) => at_most("a long blob", "bytes", b.len(), max32),
        (TypeDesc::Bitstring, Value::Bits(b)) => at_most("a bitstring", "bits", b.len(), MAX16),
        (TypeDesc::ClassId, Value::ClassId(f)) => at_most("a class ID", "fields", f.len(), MAX16),
        (TypeDesc::Array(item, _), Value::List(items)) => {
            items.iter().try_for_each(|v| fits(item, v))
        }
        (TypeDesc::List(item) | TypeDesc::Array1D(item), Value::List(items)) => {
            at_most("a list", "items", items.len(), MAX16)?;
            items.iter().try_for_each(|v| fits(item, v))
        }
        (TypeDesc::List32(item), Value::List(items)) => {
            at_most("a list", "items", items.len(), max32)?;
            items.iter().try_for_each(|v| fits(item, v))
        }
        (TypeDesc::List2D(item), Value::Grid(columns)) => {
            at_most("a 2-D list", "columns", columns.len(), MAX16)?;
            for column in columns {
                at_most("a column", "items", column.len(), MAX16)?;
            }
            columns.iter().flatten().try_for_each(|v| fits(item, v))
        }
        (TypeDesc::Array2D(item), Value::Grid(rows)) => {
            let columns = rows.first().map_or(0, Vec::len);
            if rows.iter().any(|row| row.len() != columns) {
                return Err("every row must hold the same number of items".into());
            }
            if columns == 0 && rows.len() > 1 {
                return Err("rows of no items: there can be at most one".into());
            }
            at_most("a 2-D value", "rows", rows.len(), MAX16)?;
            at_most("a row", "items", columns, MAX16)?;
            rows.iter().flatten().try_for_each(|v| fits(item, v))
        }
        (TypeDesc::Map(key, val) | TypeDesc::MultiMap(key, val), Value::Map(entries)) => {
            at_most("a map", "entries", entries.len(), MAX16)?;
            entries
                .iter()
                .try_for_each(|(k, v)| fits(key, k).and_then(|()| fits(val, v)))
        }
        (TypeDesc::Variant(first, second), Value::Variant(index, v)) => {
            fits(if *index == 0 { first } else { second }, v)
        }
        (TypeDesc::Struct(s), Value::Struct(fields)) => s
            .fields
            .iter()
            .zip(fields)
            .try_for_each(|(f, v)| fits(&f.ty, v)),
        _ => Ok(()),
    }
}

/// The form a value of `desc` is written in, for error messages.
fn form(desc: &TypeDesc) -> String {
    fn whole(min: impl std::fmt::Display, max: impl std::fmt::Display) -> String {
        format!("a whole number from {min} to {max}")
    }
    match desc {
        TypeDesc::Bool => "true or false".into(),
        TypeDesc::U8 => whole(u8::MIN, u8::MAX),
        TypeDesc::U16 => whole(u16::MIN, u16::MAX),
        TypeDesc::U32 => whole(u32::MIN, u32::MAX),
        TypeDesc::U64 => whole(u64::MIN, u64::MAX),
        TypeDesc::I8 => whole(i8::MIN, i8::MAX),
        TypeDesc::I16 => whole(i16::MIN, i16::MAX),
        TypeDesc::I32 => whole(i32::MIN, i32::MAX),
        TypeDesc::I64 => whole(i64::MIN, i64::MAX),
        TypeDesc::F32 => format!(
            "a number, at most {} in size, or inf, -inf or nan",
            f32::MAX
        ),
        TypeDesc::F64 => format!(
            "a number, at most {} in size, or inf, -inf or nan",
            f64::MAX
        ),
        TypeDesc::String => "a quoted string".into(),
        TypeDesc::Blob | TypeDesc::LongBlob | TypeDesc::Opaque(_) => {
            "hex bytes, such as 0a1b".into()
        }
        TypeDesc::Bitstring => "binary digits, such as 0110".into(),
        TypeDesc::ClassId => "a class ID, such as 1.1.3".into(),
        TypeDesc::AnyValue => {
            "nothing: a value of no fixed type cannot be given on the command line".into()
        }
        TypeDesc::Array(item, n) => format!("a list of {n} items, each {}", form(item)),
        TypeDesc::List(item) | TypeDesc::List32(item) | TypeDesc::Array1D(item) => {
            format!("a list [a, b, ...], each item {}", form(item))
        }
        TypeDesc::List2D(item) => {
            format!("columns [[a, b], [c]], each item {}", form(item))
        }
        TypeDesc::Array2D(item) => {
            format!("rows [[a, b], [c, d]], each item {}", form(item))
        }
        TypeDesc::Map(k, v) | TypeDesc::MultiMap(k, v) => {
            format!(
                "a map {{key: value, ...}}, keys {}, values {}",
                form(k),
                form(v)
            )
        }
        TypeDesc::Variant(..) => "0 or 1, a colon and the value, such as 0:5".into(),
        TypeDesc::Enum(e) => enum_form(e),
        TypeDesc::BitSet => "a number from 0 to 65535, or numbers joined by |".into(),
        TypeDesc::Struct(s) => {
            let names: Vec<&str> = s.fields.iter().map(|f| f.name).collect();
            format!("{{{}}}", names.join(", "))
        }
    }
}

fn enum_form(e: &EnumDesc) -> String {
    let names: Vec<&str> = e.items.iter().map(|(name, _)| *name).collect();
    let mut form = format!("{} or a number", names.join(", "));
    if let Some(from) = e.open_from {
        let _ = write!(form, " listed or from {from} to {}", enum_max(e));
    }
    form
}

/// The largest number the enum's wire width carries.
fn enum_max(e: &EnumDesc) -> u32 {
    if e.wide {
        u32::from(u16::MAX)
    } else {
        u32::from(u8::MAX)
    }
}

/// True when the enum lists `n` or `n` lies in its open range, within
/// the enum's wire width.
fn enum_allows(e: &EnumDesc, n: u32) -> bool {
    n <= enum_max(e)
        && (e.items.iter().any(|(_, v)| *v == n) || e.open_from.is_some_and(|from| n >= from))
}

fn expected(desc: &TypeDesc, found: &str) -> String {
    if found.is_empty() {
        format!("expected {}, found nothing", form(desc))
    } else {
        format!("expected {}, not \"{}\"", form(desc), escape_arg(found))
    }
}

/// Where parsing has got to in the text.
struct Cursor<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.pos..]
    }

    fn skip_space(&mut self) {
        let rest = self.rest();
        self.pos += rest.len() - rest.trim_start().len();
    }

    /// Steps over `c` (after spaces) when it is next.
    fn eat(&mut self, c: char) -> bool {
        self.skip_space();
        if self.rest().starts_with(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    /// The text up to the next `,` `]` `}` or `:` (or the end), trimmed.
    fn token(&mut self) -> &'a str {
        let rest = self.rest();
        let len = rest.find([',', ']', '}', ':']).unwrap_or(rest.len());
        self.pos += len;
        rest[..len].trim()
    }

    fn value(&mut self, desc: &TypeDesc) -> Result<Value, String> {
        self.skip_space();
        match desc {
            TypeDesc::String => self.string(),
            TypeDesc::Array(item, n) => {
                let items = self.items(desc, item)?;
                if usize::try_from(*n).ok() != Some(items.len()) {
                    return Err(format!(
                        "expected {}, found {} items",
                        form(desc),
                        items.len()
                    ));
                }
                Ok(Value::List(items))
            }
            TypeDesc::List(item) | TypeDesc::List32(item) | TypeDesc::Array1D(item) => {
                Ok(Value::List(self.items(desc, item)?))
            }
            TypeDesc::List2D(item) | TypeDesc::Array2D(item) => {
                let mut rows = Vec::new();
                self.sequence(desc, '[', ']', |c| {
                    rows.push(c.items(desc, item)?);
                    Ok(())
                })?;
                Ok(Value::Grid(rows))
            }
            TypeDesc::Map(key, val) | TypeDesc::MultiMap(key, val) => {
                let mut entries = Vec::new();
                self.sequence(desc, '{', '}', |c| {
                    let k = c.value(key)?;
                    if !c.eat(':') {
                        return Err(expected(desc, c.rest()));
                    }
                    entries.push((k, c.value(val)?));
                    Ok(())
                })?;
                Ok(Value::Map(entries))
            }
            TypeDesc::Struct(s) => {
                let mut fields = Vec::new();
                self.sequence(desc, '{', '}', |c| {
                    let field = s
                        .fields
                        .get(fields.len())
                        .ok_or_else(|| expected(desc, c.text))?;
                    fields.push(c.value(&field.ty)?);
                    Ok(())
                })?;
                if fields.len() != s.fields.len() {
                    return Err(expected(desc, self.text));
                }
                Ok(Value::Struct(fields))
            }
            TypeDesc::Variant(first, second) => {
                let index = self.token();
                let (index, arm) = match index {
                    "0" => (0, first),
                    "1" => (1, second),
                    _ => return Err(expected(desc, index)),
                };
                if !self.eat(':') {
                    return Err(expected(desc, self.text));
                }
                Ok(Value::Variant(index, Box::new(self.value(arm)?)))
            }
            _ => {
                let token = self.token();
                scalar(desc, token).ok_or_else(|| expected(desc, token))
            }
        }
    }

    /// A quoted string with JSON escapes.
    fn string(&mut self) -> Result<Value, String> {
        let rest = self.rest();
        let fail = || {
            expected(
                &TypeDesc::String,
                rest.split([',', ']', '}']).next().unwrap_or("").trim(),
            )
        };
        if !rest.starts_with('"') {
            return Err(fail());
        }
        let mut escaped = false;
        let end = rest
            .char_indices()
            .skip(1)
            .find(|&(_, c)| {
                let end = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                end
            })
            .map(|(i, _)| i)
            .ok_or_else(fail)?;
        let s: String = serde_json::from_str(&rest[..=end]).map_err(|_| fail())?;
        self.pos += end + 1;
        Ok(Value::String(s))
    }

    /// `[a, b, ...]` of `item`.
    fn items(&mut self, desc: &TypeDesc, item: &TypeDesc) -> Result<Vec<Value>, String> {
        let mut items = Vec::new();
        self.sequence(desc, '[', ']', |c| {
            items.push(c.value(item)?);
            Ok(())
        })?;
        Ok(items)
    }

    /// `open`, then `each` once per item separated by `,`, then
    /// `close`; `desc` names the form when the brackets are wrong.
    fn sequence(
        &mut self,
        desc: &TypeDesc,
        open: char,
        close: char,
        mut each: impl FnMut(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        if !self.eat(open) {
            return Err(expected(desc, self.rest().trim()));
        }
        if self.eat(close) {
            return Ok(());
        }
        loop {
            each(self)?;
            if self.eat(',') {
                continue;
            }
            if self.eat(close) {
                return Ok(());
            }
            return Err(format!(
                "expected {}: a \",\" or \"{close}\" is missing",
                form(desc)
            ));
        }
    }
}

/// A value written as one token; `None` when `token` is not one.
fn scalar(desc: &TypeDesc, token: &str) -> Option<Value> {
    Some(match desc {
        TypeDesc::Bool => match token {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return None,
        },
        TypeDesc::U8 => Value::U8(token.parse().ok()?),
        TypeDesc::U16 => Value::U16(token.parse().ok()?),
        TypeDesc::U32 => Value::U32(token.parse().ok()?),
        TypeDesc::U64 => Value::U64(token.parse().ok()?),
        TypeDesc::I8 => Value::I8(token.parse().ok()?),
        TypeDesc::I16 => Value::I16(token.parse().ok()?),
        TypeDesc::I32 => Value::I32(token.parse().ok()?),
        TypeDesc::I64 => Value::I64(token.parse().ok()?),
        TypeDesc::F32 => Value::F32(float(token, f32::INFINITY, f32::NAN)?),
        TypeDesc::F64 => Value::F64(float(token, f64::INFINITY, f64::NAN)?),
        TypeDesc::Blob | TypeDesc::LongBlob | TypeDesc::Opaque(_) => Value::Bytes(hex(token)?),
        TypeDesc::Bitstring => Value::Bits(
            token
                .strip_prefix("0b")
                .unwrap_or(token)
                .chars()
                .map(|c| match c {
                    '0' => Some(false),
                    '1' => Some(true),
                    _ => None,
                })
                .collect::<Option<_>>()?,
        ),
        TypeDesc::ClassId if token.is_empty() || token == "." => Value::ClassId(Vec::new()),
        TypeDesc::ClassId => Value::ClassId(
            token
                .split('.')
                .map(|f| f.trim().parse().ok())
                .collect::<Option<_>>()?,
        ),
        TypeDesc::Enum(e) => {
            let number = token.strip_prefix('#').unwrap_or(token);
            let n = match number.parse::<u32>() {
                Ok(n) => n,
                Err(_) => {
                    e.items
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case(token))?
                        .1
                }
            };
            if !enum_allows(e, n) {
                return None;
            }
            Value::Enum(n)
        }
        TypeDesc::BitSet => Value::BitSet(
            token
                .split('|')
                .map(|part| part.trim().parse::<u16>().ok())
                .try_fold(0u16, |all, part| Some(all | part?))?,
        ),
        _ => return None,
    })
}

/// A float: a finite number in range for the type (one that would round
/// to an infinity is refused), or `inf`, `-inf` or `nan` in any case.
fn float<F: std::str::FromStr + Copy + std::ops::Neg<Output = F> + PartialEq>(
    token: &str,
    inf: F,
    nan: F,
) -> Option<F> {
    let word = token.to_ascii_lowercase();
    match word.as_str() {
        "inf" => return Some(inf),
        "-inf" => return Some(-inf),
        "nan" => return Some(nan),
        _ => {}
    }
    // Rust reads "infinity", "+inf" and the rest too; only the words above are taken.
    if word.contains("inf") || word.contains("nan") {
        return None;
    }
    let x: F = token.parse().ok()?;
    (x != inf && x != -inf).then_some(x)
}

/// Hex digits, two per byte, after an optional `0x`.
fn hex(token: &str) -> Option<Vec<u8>> {
    let digits = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
        .unwrap_or(token);
    if digits.len() % 2 != 0 || !digits.is_ascii() {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes70_controller::model::{EnumDesc, FieldDesc, StructDesc};

    static SWITCH: EnumDesc = EnumDesc {
        name: "OcaSwitch",
        wide: false,
        items: &[("Off", 0), ("On", 1)],
        open_from: Some(128),
    };
    static SETTING: StructDesc = StructDesc {
        name: "OcaSetting",
        fields: &[
            FieldDesc {
                name: "Level",
                ty: TypeDesc::F32,
            },
            FieldDesc {
                name: "Name",
                ty: TypeDesc::String,
            },
            FieldDesc {
                name: "Mode",
                ty: TypeDesc::Enum(&SWITCH),
            },
        ],
    };

    fn round_trip(desc: &TypeDesc, text: &str) -> String {
        let value = parse_value(desc, text).unwrap_or_else(|e| panic!("{text}: {e}"));
        format_value(desc, &value)
    }

    /// An `OcaList2D` is a list of columns, which may differ in length
    /// (AES70-3-2024 Table 2); an `OcaArray2D` is rows of one length.
    #[test]
    fn list2d_columns_may_differ_in_length() {
        let list2d = TypeDesc::List2D(&TypeDesc::U8);
        let array2d = TypeDesc::Array2D(&TypeDesc::U8);
        let v = parse_value(&list2d, "[[1, 2, 3], [4]]").unwrap();
        assert_eq!(format_value(&list2d, &v), "[[1, 2, 3], [4]]");
        assert!(fits(&list2d, &v).is_ok());
        assert!(fits(&list2d, &Value::Grid(vec![vec![]; 3])).is_ok());
        assert!(form(&list2d).contains("columns"));
        assert!(parse_value(&array2d, "[[1, 2, 3], [4]]")
            .unwrap_err()
            .contains("same number of items"));
        assert!(form(&array2d).contains("rows"));
    }

    #[test]
    fn value_text_round_trips() {
        for (desc, text) in [
            (TypeDesc::F32, "-6"),
            (TypeDesc::Bool, "true"),
            (TypeDesc::U16, "65535"),
        ] {
            assert_eq!(
                format_value(&desc, &parse_value(&desc, text).unwrap()),
                text
            );
        }
        for (desc, text) in [
            (TypeDesc::F32, "0.5"),
            (TypeDesc::F64, "0.1"),
            (TypeDesc::Bool, "false"),
            (TypeDesc::I8, "-128"),
            (TypeDesc::U64, "18446744073709551615"),
            (TypeDesc::Blob, "0a1bff"),
            (TypeDesc::LongBlob, "0x"),
            (TypeDesc::List(&TypeDesc::Blob), "[0x]"),
            (TypeDesc::List(&TypeDesc::Bitstring), "[0b, 01]"),
            (TypeDesc::List(&TypeDesc::ClassId), "[., 1.1]"),
            (TypeDesc::F32, "inf"),
            (TypeDesc::F64, "-inf"),
            (TypeDesc::F32, "NaN"),
            (TypeDesc::F32, "-0"),
            (TypeDesc::ClassId, "1.1.3"),
            (TypeDesc::Bitstring, "0110"),
            (TypeDesc::BitSet, "5"),
            (TypeDesc::List(&TypeDesc::String), r#"["a", "b \"q\"\n"]"#),
            (TypeDesc::List(&TypeDesc::String), "[]"),
            (TypeDesc::Enum(&SWITCH), "On"),
            (TypeDesc::Enum(&SWITCH), "#200"),
            (TypeDesc::Struct(&SETTING), r#"{-6, "Main", Off}"#),
            (
                TypeDesc::Map(&TypeDesc::U8, &TypeDesc::String),
                r#"{1: "x", 2: "y"}"#,
            ),
            (TypeDesc::Variant(&TypeDesc::U8, &TypeDesc::F32), "1:0.5"),
            (TypeDesc::List2D(&TypeDesc::U8), "[[1, 2], [3, 4]]"),
            (TypeDesc::Array(&TypeDesc::U8, 2), "[7, 8]"),
        ] {
            assert_eq!(round_trip(&desc, text), text);
        }
    }

    /// Input forms the output does not use: an enum name in any case and
    /// by number, a bitset by parts, a string bare at the top, spacing.
    #[test]
    fn other_input_forms() {
        let switch = TypeDesc::Enum(&SWITCH);
        assert_eq!(parse_value(&switch, "on"), Ok(Value::Enum(1)));
        assert_eq!(parse_value(&switch, "1"), Ok(Value::Enum(1)));
        assert_eq!(parse_value(&switch, "200"), Ok(Value::Enum(200)));
        assert_eq!(parse_value(&switch, "255"), Ok(Value::Enum(255)));
        assert_eq!(
            parse_value(&TypeDesc::F32, "INF"),
            Ok(Value::F32(f32::INFINITY))
        );
        assert!(matches!(parse_value(&TypeDesc::F64, "nan"), Ok(Value::F64(x)) if x.is_nan()));
        assert_eq!(
            parse_value(&TypeDesc::F32, "3.4028235e38"),
            Ok(Value::F32(f32::MAX))
        );
        assert_eq!(parse_value(&TypeDesc::Blob, ""), Ok(Value::Bytes(vec![])));
        assert_eq!(
            parse_value(&TypeDesc::Bitstring, "0b101"),
            Ok(Value::Bits(vec![true, false, true]))
        );
        assert_eq!(parse_value(&TypeDesc::BitSet, "1|4"), Ok(Value::BitSet(5)));
        assert_eq!(
            parse_value(&TypeDesc::String, r#"a "b", c"#),
            Ok(Value::String(r#"a "b", c"#.into()))
        );
        assert_eq!(
            parse_value(&TypeDesc::Blob, "0x0A"),
            Ok(Value::Bytes(vec![10]))
        );
        assert_eq!(
            parse_value(&TypeDesc::List(&TypeDesc::U8), " [ 1 ,2 ] "),
            Ok(Value::List(vec![Value::U8(1), Value::U8(2)]))
        );
    }

    /// A string is quoted on output, with JSON escapes for what a terminal
    /// could act on, so it reads back as it was.
    #[test]
    fn strings_are_quoted_and_escaped() {
        let s = "a\"b\\c\n\u{1b}[31m\u{202e}";
        let text = format_value(&TypeDesc::String, &Value::String(s.into()));
        assert_eq!(text, r#""a\"b\\c\n\u001b[31m\u202e""#);
        let list = TypeDesc::List(&TypeDesc::String);
        let listed = format_value(&list, &Value::List(vec![Value::String(s.into())]));
        assert_eq!(
            parse_value(&list, &listed),
            Ok(Value::List(vec![Value::String(s.into())]))
        );
        // Tag characters as surrogate pairs; marks past 8 in a row escaped.
        let s = format!("\u{61c}t\u{e0041}e{}", "\u{301}".repeat(9));
        let text = format_value(&TypeDesc::String, &Value::String(s.clone()));
        assert_eq!(
            text,
            format!("\"\\u061ct\\udb40\\udc41e{}\\u0301\"", "\u{301}".repeat(8))
        );
        assert_eq!(parse_value(&TypeDesc::String, &s), Ok(Value::String(s)));
    }

    /// Each refusal names the form expected.
    #[test]
    fn bad_text_names_the_form() {
        let switch = TypeDesc::Enum(&SWITCH);
        for (desc, text, expected) in [
            (TypeDesc::U16, "65536", "a whole number from 0 to 65535"),
            (TypeDesc::U8, "-1", "a whole number from 0 to 255"),
            (TypeDesc::F32, "loud", "a number"),
            (TypeDesc::Bool, "yes", "true or false"),
            (switch, "Maybe", "Off, On or a number"),
            (switch, "7", "Off, On or a number"),
            (TypeDesc::Blob, "abc", "hex bytes"),
            (TypeDesc::List(&TypeDesc::U8), "[1, 2", "]"),
            (TypeDesc::List(&TypeDesc::String), "[a]", "a quoted string"),
            (TypeDesc::Array(&TypeDesc::U8, 2), "[1]", "2 items"),
            (TypeDesc::Struct(&SETTING), "{1}", "{Level, Name, Mode}"),
            (
                TypeDesc::Variant(&TypeDesc::U8, &TypeDesc::F32),
                "2:1",
                "0 or 1",
            ),
            (TypeDesc::U8, "1 2", "a whole number from 0 to 255"),
            (TypeDesc::AnyValue, "1", "no fixed type"),
            (
                TypeDesc::F32,
                "1e39",
                "at most 340282350000000000000000000000000000000 in size",
            ),
            (TypeDesc::F32, "infinity", "or inf, -inf or nan"),
            (TypeDesc::F64, "+inf", "or inf, -inf or nan"),
            (switch, "300", "from 128 to 255"),
            (
                TypeDesc::Array2D(&TypeDesc::U8),
                "[[1, 2], [3]]",
                "same number of items",
            ),
        ] {
            let e = parse_value(&desc, text).expect_err(text);
            assert!(e.contains(expected), "{text}: {e}");
        }
    }

    /// What the wire cannot count is refused when it is parsed.
    #[test]
    fn too_long_is_refused() {
        let long = "x".repeat(65_536);
        let e = parse_value(&TypeDesc::String, &long).unwrap_err();
        assert!(
            e.contains("at most 65535 characters; this one has 65536"),
            "{e}"
        );
        assert!(parse_value(&TypeDesc::String, &long[1..]).is_ok());
        let e = parse_value(&TypeDesc::Blob, &"ab".repeat(65_536)).unwrap_err();
        assert!(e.contains("at most 65535 bytes"), "{e}");
        let list = format!("[{}]", vec!["1"; 65_536].join(", "));
        let e = parse_value(&TypeDesc::List(&TypeDesc::U8), &list).unwrap_err();
        assert!(e.contains("at most 65535 items"), "{e}");
        let nested = format!("[\"{long}\"]");
        let e = parse_value(&TypeDesc::List(&TypeDesc::String), &nested).unwrap_err();
        assert!(e.contains("65535 characters"), "{e}");
    }

    #[test]
    fn floats_print_shortest() {
        assert_eq!(format_value(&TypeDesc::F32, &Value::F32(0.1)), "0.1");
        assert_eq!(format_value(&TypeDesc::F32, &Value::F32(-80.0)), "-80");
        assert_eq!(
            format_value(&TypeDesc::Enum(&SWITCH), &Value::Enum(0)),
            "Off"
        );
    }
}
