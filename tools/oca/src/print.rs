//! What `oca` prints: text, one item per line, or JSON.

use crate::walk::Node;
use serde_json::{json, Value};
use std::fmt::Write;

/// What `info` reports; a field the device did not give is empty.
#[derive(Debug, Default)]
pub struct Info {
    pub model: String,
    pub manufacturer: String,
    pub serial: String,
    pub device_name: String,
    pub version: String,
    pub objects: usize,
}

pub fn info_text(info: &Info) -> String {
    format!(
        "model: {}\nmanufacturer: {}\nserial: {}\ndevice name: {}\nversion: {}\nobjects: {}\n",
        info.model, info.manufacturer, info.serial, info.device_name, info.version, info.objects
    )
}

pub fn info_json(info: &Info) -> Value {
    json!({
        "model": info.model,
        "manufacturer": info.manufacturer,
        "serial": info.serial,
        "device_name": info.device_name,
        "version": info.version,
        "objects": info.objects,
    })
}

/// One line per object, `<role>  <ClassName>  #<ono>`, members under
/// their block indented two spaces more; `+` after a class name the
/// model does not have exactly, `?` for a role the device did not give.
pub fn tree_text(root: &Node) -> String {
    let mut out = String::new();
    line(&mut out, root, 0);
    out
}

fn line(out: &mut String, node: &Node, depth: usize) {
    let role = node.role.as_deref().unwrap_or("?");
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
