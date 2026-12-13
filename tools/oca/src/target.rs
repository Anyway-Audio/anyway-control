// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finding the object a command names: by object number, or by role path
//! from the root block.

use crate::walk::{walk, Node, WalkLimits};
use crate::{exit_code, notes, walk_failed, Failure};
use aes70_controller::generic::class_of;
use aes70_controller::model::{OCA_BLOCK, ROOT_BLOCK_ONO};
use aes70_controller::tcp::Client;
use aes70_controller::{resolve_class, Caller, Resolved};

/// The object `target` names, and its class: `"#4097"` or `"4097"` (an
/// object number, whose class is read from the object), `"/"` for the
/// root block, or a role path such as `"Ch 1/Gain"` from the root block down,
/// read from the tree. Each segment is a role, matched exactly, else in any
/// case; an empty segment matches an empty role. A path that matches
/// nothing, or more than one object, fails with exit 1.
pub async fn find_object(client: &Client, target: &str) -> Result<(u32, Resolved), Failure> {
    let number = target.strip_prefix('#').unwrap_or(target);
    if let Ok(ono) = number.parse::<u32>() {
        let class_id = client.call(class_of(ono)).await.map_err(|e| Failure {
            code: exit_code(&e),
            message: format!("#{ono}: cannot read its class: {e}"),
        })?;
        return Ok((ono, resolve_class(&class_id)));
    }
    if target == "/" {
        return Ok((ROOT_BLOCK_ONO, resolve_class(OCA_BLOCK.class_id)));
    }
    let walked = walk(client, WalkLimits::default())
        .await
        .map_err(walk_failed)?;
    notes(&walked);
    match matches(&walked.root, target)[..] {
        [] => Err(Failure {
            code: 1,
            message: format!("no object at \"{target}\""),
        }),
        [node] => Ok((node.ono, node.class)),
        ref several => {
            let onos: Vec<String> = several.iter().map(|n| format!("#{}", n.ono)).collect();
            Err(Failure {
                code: 1,
                message: format!(
                    "\"{target}\" names {} objects: {}; give an object number instead",
                    several.len(),
                    onos.join(", ")
                ),
            })
        }
    }
}

/// The objects under `root` at `path`: segment by segment, the members of
/// the objects so far whose role is the segment, or, when none is, whose
/// role is the segment in any case.
fn matches<'a>(root: &'a Node, path: &str) -> Vec<&'a Node> {
    let mut found = vec![root];
    for segment in path.split('/') {
        let members = || found.iter().flat_map(|n| n.members.iter());
        let exact: Vec<&Node> = members()
            .filter(|m| m.role.as_deref() == Some(segment))
            .collect();
        found = if exact.is_empty() {
            let lower = segment.to_lowercase();
            members()
                .filter(|m| m.role.as_ref().is_some_and(|r| r.to_lowercase() == lower))
                .collect()
        } else {
            exact
        };
        if found.is_empty() {
            break;
        }
    }
    found
}
