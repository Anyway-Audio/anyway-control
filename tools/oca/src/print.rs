// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What `oca` prints: text, one item per line, or JSON.

use crate::identity::Identity;
use crate::text::format_value;
use crate::walk::Node;
use aes70_controller::generic::Reading;
use aes70_controller::model::TypeDesc;
use aes70_controller::ocp1::Value as DeviceValue;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::fmt::Write;

/// What `info` reports.
#[derive(Debug, Default)]
pub struct Info {
    pub identity: Identity,
    pub objects: usize,
}

/// True for a character a terminal could act on or that reorders or
/// breaks lines: control characters (newline, carriage return, tab, ESC
/// and the rest of C0, DEL, C1), the line and paragraph separators, and
/// the bidirectional marks and overrides, and the invisible characters
/// that would let two strings look alike (zero-width space, word joiner,
/// byte-order mark; not the zero-width joiners, which scripts and emoji
/// need), the invisible operators U+2061 to U+2064, the Arabic letter
/// mark U+061C and the tag characters U+E0000 to U+E007F; also the
/// backslash, so an escape cannot be forged. A long run of combining marks
/// is cut by [`MarkRun`], not here.
pub fn needs_escape(c: char) -> bool {
    c == '\\'
        || c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200b}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// Combining marks in a row kept as they are, at most: past it the rest of
/// the run is escaped, so a string cannot pile marks over the lines
/// around it.
pub const MAX_MARK_RUN: usize = 8;

/// Whether `c` is a combining mark, by the Unicode blocks of combining
/// marks: Combining Diacritical Marks (U+0300 to U+036F), Cyrillic
/// (U+0483 to U+0489), Extended (U+1AB0 to U+1AFF), Supplement (U+1DC0 to
/// U+1DFF), for Symbols (U+20D0 to U+20FF), Half Marks (U+FE20 to
/// U+FE2F). An approximation of the category Mark (there is no Unicode
/// table here): the marks of scripts' own blocks are not counted.
pub fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036f}'
            | '\u{0483}'..='\u{0489}'
            | '\u{1ab0}'..='\u{1aff}'
            | '\u{1dc0}'..='\u{1dff}'
            | '\u{20d0}'..='\u{20ff}'
            | '\u{fe20}'..='\u{fe2f}'
    )
}

/// Counts combining marks in a row as a string is written.
#[derive(Default)]
pub struct MarkRun(usize);

impl MarkRun {
    /// Whether `c`, the next character, must be escaped: it needs it
    /// ([`needs_escape`]), or it is a combining mark past
    /// [`MAX_MARK_RUN`] in a row.
    pub fn escapes(&mut self, c: char) -> bool {
        if is_combining_mark(c) {
            self.0 += 1;
            return self.0 > MAX_MARK_RUN;
        }
        self.0 = 0;
        needs_escape(c)
    }
}

/// Whether `s` has anything [`MarkRun`] escapes.
fn any_escape(s: &str) -> bool {
    let mut run = MarkRun::default();
    s.chars().any(|c| run.escapes(c))
}

/// A string from a device, safe to print as text: `\\n`, `\\r`, `\\t` and
/// `\\\\` for those, `\\u{hex}` for the other characters [`needs_escape`]
/// names and for combining marks past [`MAX_MARK_RUN`] in a row. Every
/// device string in text output goes through it; JSON goes through
/// [`json_text`] instead.
pub fn escape(s: &str) -> Cow<'_, str> {
    if !any_escape(s) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    let mut run = MarkRun::default();
    for c in s.chars() {
        let escaped = run.escapes(c);
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if escaped => {
                // Writing to a String does not fail.
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// Text the user typed (an argument), safe to print: visible ASCII as
/// it is, `\\` for the backslash, `\u{hex}` for everything else
/// (controls, and every character past ASCII: an argument quoted in a
/// message is for reading back exactly, not for display). Device strings
/// go through [`escape`] instead, which keeps the characters of names.
pub fn escape_arg(s: &str) -> Cow<'_, str> {
    let plain = |c: char| (' '..='~').contains(&c) && c != '\\';
    if s.chars().all(plain) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if c == '\\' {
            out.push_str("\\\\");
        } else if plain(c) {
            out.push(c);
        } else {
            // Writing to a String does not fail.
            let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
        }
    }
    Cow::Owned(out)
}

/// As [`escape_arg`], but newlines are kept: for the argument parser's
/// messages, which quote what was typed over several lines.
pub fn escape_arg_lines(s: &str) -> String {
    s.split('\n').map(escape_arg).collect::<Vec<_>>().join("\n")
}

/// `json` as JSON text (indented when `pretty`), with every character
/// [`needs_escape`] names that serde_json leaves raw (DEL, C1, the line
/// and paragraph separators, the bidirectional controls) written as a
/// `\uXXXX` escape. Such characters occur only inside strings, all in
/// the Basic Multilingual Plane, so the text stays valid JSON and parses
/// back to the same strings. Every JSON the tool prints goes through it.
pub fn json_text(json: &Value, pretty: bool) -> String {
    // A Value always serializes.
    let text = if pretty {
        serde_json::to_string_pretty(json).unwrap_or_default()
    } else {
        json.to_string()
    };
    // serde_json escapes C0, the quote and the backslash itself: the rest
    // that needs it is from DEL on (marks past a run's bound included).
    let raw = |run: &mut MarkRun, c: char| run.escapes(c) && c >= '\x7f';
    let mut run = MarkRun::default();
    if !text.chars().any(|c| raw(&mut run, c)) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut run = MarkRun::default();
    for c in text.chars() {
        if raw(&mut run, c) {
            // A character past the Basic Multilingual Plane (a tag
            // character) as its surrogate pair, as JSON writes it.
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                // Writing to a String does not fail.
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn info_text(info: &Info) -> String {
    let id = &info.identity;
    format!(
        "model: {}\nmanufacturer: {}\nserial: {}\ndevice name: {}\nversion: {}\nobjects: {}\n",
        escape(&id.model),
        escape(&id.manufacturer),
        escape(&id.serial),
        escape(&id.name),
        escape(&id.version),
        info.objects
    )
}

pub fn info_json(info: &Info) -> Value {
    let id = &info.identity;
    json!({
        "model": id.model,
        "manufacturer": id.manufacturer,
        "serial": id.serial,
        "device_name": id.name,
        "version": id.version,
        "objects": info.objects,
    })
}

/// One line per object, `<role>  <ClassName>  #<ono>`, members under
/// their block indented two spaces more; `+` after a class name the
/// model does not have exactly, `?` for a role the device did not give,
/// `(no role)` for an empty one; after the role, `"<label>"` when the
/// label is known, not empty and not the role itself; roles and labels
/// are escaped ([`escape`]), and in a label a `"` too, as `\\"`.
pub fn tree_text(root: &Node) -> String {
    let mut out = String::new();
    line(&mut out, root, 0);
    out
}

fn line(out: &mut String, node: &Node, depth: usize) {
    let role = match node.role.as_deref() {
        None => Cow::Borrowed("?"),
        Some("") => Cow::Borrowed("(no role)"),
        Some(role) => escape(role),
    };
    let mark = if node.class.exact { "" } else { "+" };
    let label = match node.label.as_deref() {
        Some(label) if !label.is_empty() && node.role.as_deref() != Some(label) => {
            format!("  \"{}\"", escape(label).replace('"', "\\\""))
        }
        _ => String::new(),
    };
    // Writing to a String does not fail.
    let _ = writeln!(
        out,
        "{:indent$}{role}{label}  {}{mark}  #{}",
        "",
        node.class.class.name,
        node.ono,
        indent = depth * 2
    );
    for member in &node.members {
        line(out, member, depth + 1);
    }
}

/// `{ono, role, label, class, class_id, exact, members}`, nested; `role`
/// and `label` are null when the device did not give them.
pub fn tree_json(node: &Node) -> Value {
    json!({
        "ono": node.ono,
        "role": node.role,
        "label": node.label,
        "class": node.class.class.name,
        "class_id": node.class_id,
        "exact": node.class.exact,
        "members": node.members.iter().map(tree_json).collect::<Vec<_>>(),
    })
}

/// `v` as JSON, by its type: numbers as numbers (a float by its
/// shortest form, a NaN or infinity as its text), strings as strings,
/// bytes as hex and a bitstring as binary digits, a class ID as an array,
/// lists as arrays (2-D as arrays of rows), a map as `[key, value]` pairs,
/// a variant as `{index, value}`, an enum by item name (its number when
/// it has none), a bitset as a number, a struct as an object by field
/// name.
pub fn value_json(desc: &TypeDesc, v: &DeviceValue) -> Value {
    json_of(Some(desc), v)
}

/// A float by its shortest text, so an f32 such as 0.1 is not widened.
fn float(text: String, x: f64) -> Value {
    if x.is_finite() {
        json!(text.parse::<f64>().unwrap_or(x))
    } else {
        json!(text)
    }
}

fn json_of(desc: Option<&TypeDesc>, v: &DeviceValue) -> Value {
    let item = match desc {
        Some(
            TypeDesc::Array(item, _)
            | TypeDesc::List(item)
            | TypeDesc::List32(item)
            | TypeDesc::Array1D(item)
            | TypeDesc::List2D(item)
            | TypeDesc::Array2D(item),
        ) => Some(*item),
        _ => None,
    };
    match v {
        DeviceValue::Bool(b) => json!(b),
        DeviceValue::U8(n) => json!(n),
        DeviceValue::U16(n) => json!(n),
        DeviceValue::U32(n) => json!(n),
        DeviceValue::U64(n) => json!(n),
        DeviceValue::I8(n) => json!(n),
        DeviceValue::I16(n) => json!(n),
        DeviceValue::I32(n) => json!(n),
        DeviceValue::I64(n) => json!(n),
        DeviceValue::F32(x) => float(x.to_string(), f64::from(*x)),
        DeviceValue::F64(x) => float(x.to_string(), *x),
        DeviceValue::String(s) => json!(s),
        DeviceValue::Bytes(_) | DeviceValue::Bits(_) => {
            json!(format_value(desc.unwrap_or(&TypeDesc::Blob), v))
        }
        DeviceValue::ClassId(fields) => json!(fields),
        DeviceValue::List(items) => Value::Array(items.iter().map(|v| json_of(item, v)).collect()),
        DeviceValue::Grid(rows) => Value::Array(
            rows.iter()
                .map(|row| Value::Array(row.iter().map(|v| json_of(item, v)).collect()))
                .collect(),
        ),
        DeviceValue::Map(entries) => {
            let (key, val) = match desc {
                Some(TypeDesc::Map(k, v) | TypeDesc::MultiMap(k, v)) => (Some(*k), Some(*v)),
                _ => (None, None),
            };
            Value::Array(
                entries
                    .iter()
                    .map(|(k, v)| json!([json_of(key, k), json_of(val, v)]))
                    .collect(),
            )
        }
        DeviceValue::Variant(index, v) => {
            let arm = match (desc, index) {
                (Some(TypeDesc::Variant(first, _)), 0) => Some(*first),
                (Some(TypeDesc::Variant(_, second)), 1) => Some(*second),
                _ => None,
            };
            json!({"index": index, "value": json_of(arm, v)})
        }
        DeviceValue::Enum(n) => match desc {
            Some(TypeDesc::Enum(e)) => match e.items.iter().find(|(_, v)| v == n) {
                Some((name, _)) => json!(name),
                None => json!(n),
            },
            _ => json!(n),
        },
        DeviceValue::BitSet(n) => json!(n),
        DeviceValue::Struct(fields) => match desc {
            Some(TypeDesc::Struct(s)) if s.fields.len() == fields.len() => Value::Object(
                s.fields
                    .iter()
                    .zip(fields)
                    .map(|(f, v)| (f.name.to_string(), json_of(Some(&f.ty), v)))
                    .collect(),
            ),
            _ => Value::Array(fields.iter().map(|v| json_of(None, v)).collect()),
        },
    }
}

/// `<label>: <value>`, then `  (min <a>, max <b>)` for the limits the
/// getter gives, and a newline.
pub fn reading_text(label: &str, desc: &TypeDesc, reading: &Reading) -> String {
    let mut out = format!("{label}: {}", format_value(desc, &reading.value));
    let limits: Vec<String> = [("min", &reading.min), ("max", &reading.max)]
        .into_iter()
        .filter_map(|(name, v)| Some(format!("{name} {}", format_value(desc, v.as_ref()?))))
        .collect();
    if !limits.is_empty() {
        // Writing to a String does not fail.
        let _ = write!(out, "  ({})", limits.join(", "));
    }
    out.push('\n');
    out
}

/// `{name, value}` with `min` and `max` when the getter gives them.
pub fn reading_json(label: &str, desc: &TypeDesc, reading: &Reading) -> Value {
    let mut out = json!({"name": label, "value": value_json(desc, &reading.value)});
    if let Some(min) = &reading.min {
        out["min"] = value_json(desc, min);
    }
    if let Some(max) = &reading.max {
        out["max"] = value_json(desc, max);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes70_controller::resolve_class;

    fn node(ono: u32, role: Option<&str>, class_id: &[u16], members: Vec<Node>) -> Node {
        Node {
            ono,
            role: role.map(String::from),
            label: None,
            class_id: class_id.to_vec(),
            class: resolve_class(class_id),
            members,
        }
    }

    /// Invisible characters that would let two roles look alike are
    /// escaped (zero-width space, word joiner, byte-order mark); the
    /// joiners that scripts and emoji need are not.
    #[test]
    fn zero_width_characters_are_escaped() {
        assert_eq!(escape("a\u{200b}b"), "a\\u{200b}b");
        assert_eq!(escape("a\u{2060}b\u{feff}"), "a\\u{2060}b\\u{feff}");
        assert_eq!(
            escape("\u{1f469}\u{200d}\u{1f52c}"),
            "\u{1f469}\u{200d}\u{1f52c}"
        );
        assert_eq!(escape("\u{200c}"), "\u{200c}");
        let text = json_text(&json!({ "role": "x\u{200b}y" }), false);
        assert!(text.contains("\\u200b"), "{text}");
    }

    /// The Arabic letter mark, the invisible operators and the tag
    /// characters are escaped; a run of more than 8 combining marks keeps
    /// its first 8; in JSON too, a tag character as a surrogate pair.
    #[test]
    fn hidden_characters_and_long_mark_runs_are_escaped() {
        assert_eq!(escape("a\u{61c}b"), "a\\u{61c}b");
        assert_eq!(escape("a\u{2061}\u{2064}b"), "a\\u{2061}\\u{2064}b");
        assert_eq!(escape("x\u{e0041}\u{e007f}"), "x\\u{e0041}\\u{e007f}");
        let eight = "\u{301}".repeat(8);
        assert_eq!(escape(&format!("e{eight}")), format!("e{eight}"));
        assert_eq!(
            escape(&format!("e{eight}\u{301}\u{36f}f\u{301}")),
            format!("e{eight}\\u{{301}}\\u{{36f}}f\u{301}")
        );
        // Accents in names, one or two to a letter, are kept.
        assert_eq!(
            escape("Caf\u{e9} e\u{301}\u{302}"),
            "Caf\u{e9} e\u{301}\u{302}"
        );
        let role = format!("x\u{e0041}{eight}\u{301}\u{61c}");
        let text = json_text(&json!({ "role": role }), false);
        assert!(text.contains("\\udb40\\udc41"), "{text}");
        assert!(
            text.contains("\\u0301\"") || text.contains("\\u0301\\u061c"),
            "{text}"
        );
        assert!(!text.contains('\u{61c}'), "{text}");
        let back: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back["role"], role);
    }

    /// An argument prints as visible ASCII; several lines keep their
    /// newlines and nothing else raw.
    #[test]
    fn arguments_print_as_visible_ascii() {
        assert_eq!(escape_arg("127.0.0.1:65000"), "127.0.0.1:65000");
        assert_eq!(
            escape_arg("h\u{1b}[2J\u{9b}\u{202e}\\\u{e9}\u{7f}:1"),
            "h\\u{1b}[2J\\u{9b}\\u{202e}\\\\\\u{e9}\\u{7f}:1"
        );
        assert_eq!(
            escape_arg_lines("error: '--x\u{1b}'\n\nUsage: oca\r\n"),
            "error: '--x\\u{1b}'\n\nUsage: oca\\u{d}\n"
        );
    }

    /// JSON text escapes C1 controls, DEL and the bidirectional controls
    /// (serde_json leaves them raw) and still parses back to the string.
    #[test]
    fn json_text_escapes_what_a_terminal_acts_on() {
        let role = "a\u{9b}31m\u{7f}b\u{202e}c\u{2028}d\\e\n";
        let root = node(100, Some(role), &[1, 1, 3], vec![]);
        for pretty in [false, true] {
            let text = json_text(&tree_json(&root), pretty);
            let raw = |c: char| c != '\n' && c != '\\' && needs_escape(c);
            assert!(!text.chars().any(raw), "{text}");
            for escaped in ["\\u009b", "\\u007f", "\\u202e", "\\u2028"] {
                assert!(text.contains(escaped), "{escaped} in {text}");
            }
            let back: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(back["role"], role);
        }
    }

    /// An unknown role prints `?` (null in JSON), an inexact class `+`.
    #[test]
    fn unknown_role_and_inexact_class() {
        let gain = node(4097, None, &[1, 1, 1, 5, 0xFFFF, 0x1234, 1], vec![]);
        let root = node(100, Some("Root"), &[1, 1, 3], vec![gain]);
        assert_eq!(
            tree_text(&root),
            "Root  OcaBlock  #100\n  ?  OcaGain+  #4097\n"
        );
        assert_eq!(
            tree_json(&root)["members"][0],
            json!({
                "ono": 4097, "role": null, "label": null, "class": "OcaGain",
                "class_id": [1, 1, 1, 5, 0xFFFF, 0x1234, 1], "exact": false, "members": [],
            })
        );
    }
}
