//! What `oca` prints: text, one item per line, or JSON.

use crate::identity::Identity;
use crate::walk::Node;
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
/// the bidirectional marks and overrides; also the backslash, so an
/// escape cannot be forged.
fn needs_escape(c: char) -> bool {
    c == '\\'
        || c.is_control()
        || matches!(
            c,
            '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// A string from a device, safe to print as text: `\\n`, `\\r`, `\\t` and
/// `\\\\` for those, `\\u{hex}` for the other characters [`needs_escape`]
/// names. Every device string in text output goes through it; JSON does
/// not need it.
pub fn escape(s: &str) -> Cow<'_, str> {
    if !s.chars().any(needs_escape) {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if needs_escape(c) => {
                // Writing to a String does not fail.
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    Cow::Owned(out)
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
/// `(no role)` for an empty one; roles are escaped ([`escape`]).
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
    // Writing to a String does not fail.
    let _ = writeln!(
        out,
        "{:indent$}{role}  {}{mark}  #{}",
        "",
        node.class.class.name,
        node.ono,
        indent = depth * 2
    );
    for member in &node.members {
        line(out, member, depth + 1);
    }
}

/// `{ono, role, class, class_id, exact, members}`, nested; `role` is
/// null when the device did not give it.
pub fn tree_json(node: &Node) -> Value {
    json!({
        "ono": node.ono,
        "role": node.role,
        "class": node.class.class.name,
        "class_id": node.class_id,
        "exact": node.class.exact,
        "members": node.members.iter().map(tree_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes70_controller::resolve_class;

    fn node(ono: u32, role: Option<&str>, class_id: &[u16], members: Vec<Node>) -> Node {
        Node {
            ono,
            role: role.map(String::from),
            class_id: class_id.to_vec(),
            class: resolve_class(class_id),
            members,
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
                "ono": 4097, "role": null, "class": "OcaGain",
                "class_id": [1, 1, 1, 5, 0xFFFF, 0x1234, 1], "exact": false, "members": [],
            })
        );
    }
}
