// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::base::MAX_LEN;
use crate::generated::{OcaBlock, OcaRoot};
use crate::{impl_object, impl_worker, Context, Tree, WorkerBase};
use alloc::string::String;
use alloc::vec::Vec;
use anyway_control_model::{
    oca_block, OcaActionObjectSearchResult, OcaActionObjectSearchResultFlags, OcaBlockMember,
    OcaClassID, OcaClassIdentification, OcaObjectIdentification, OcaRolePath, OcaStatus, OcaString,
    OcaStringComparisonType,
};

/// A ready-made `OcaBlock`: lists its members, flat (3.5) and recursively
/// (3.6), and finds them by role (3.17, 3.18) and by role path (3.20), from
/// the device's tree, and answers the worker methods of
/// [`impl_worker!`](crate::impl_worker) from a [`WorkerBase`]. Members are
/// added with `Device::add`; everything else answers `NotImplemented`.
#[derive(Debug)]
pub struct Block {
    base: WorkerBase,
}

impl Block {
    /// An empty block: label empty, enabled, no latency.
    pub fn new() -> Block {
        Block::with_label("")
    }

    /// An empty block labelled `label` (cut to its first 255
    /// bytes, as [`WorkerBase::new`] does): enabled, no latency.
    pub fn with_label(label: impl Into<String>) -> Block {
        Block {
            base: WorkerBase::new(label),
        }
    }
}

impl Default for Block {
    fn default() -> Block {
        Block::new()
    }
}

/// Object `ono` as an `OcaObjectIdentification`; `None` when the tree
/// does not have it.
fn identification(tree: &Tree, ono: u32) -> Option<OcaObjectIdentification> {
    let class = tree.class(ono)?;
    Some(OcaObjectIdentification {
        o_no: ono,
        class_identification: OcaClassIdentification {
            class_id: OcaClassID::from(class.class_id),
            class_version: class.version,
        },
    })
}

/// Every member of block `ono` and of the blocks inside it, depth first,
/// each block before its members, with the block holding it.
fn members_recursive(tree: &Tree, ono: u32) -> Vec<(u32, u32)> {
    let mut found = Vec::new();
    // Members still to visit, the next one last.
    let mut todo: Vec<(u32, u32)> = tree
        .children(ono)
        .iter()
        .rev()
        .map(|&member| (member, ono))
        .collect();
    while let Some((member, container)) = todo.pop() {
        found.push((member, container));
        todo.extend(
            tree.children(member)
                .iter()
                .rev()
                .map(|&child| (child, member)),
        );
    }
    found
}

/// Whether `role` matches `key` under `how`: `Substring` is "starts
/// with", `Contains` "anywhere in"; the case-insensitive forms compare the
/// lowercase forms of both. For the case-insensitive forms `key` is already
/// lowercase (see [`search_key`]), so a search lowers it once.
fn role_matches(role: &str, key: &str, how: OcaStringComparisonType) -> bool {
    use OcaStringComparisonType as C;
    match how {
        C::Exact => role == key,
        C::Substring => role.starts_with(key),
        C::Contains => role.contains(key),
        C::ExactCaseInsensitive => role.to_lowercase() == key,
        C::SubstringCaseInsensitive => role.to_lowercase().starts_with(key),
        C::ContainsCaseInsensitive => role.to_lowercase().contains(key),
    }
}

/// The key to give [`role_matches`]: lowercased for a case-insensitive
/// comparison, else as given.
fn search_key(key: String, how: OcaStringComparisonType) -> String {
    use OcaStringComparisonType as C;
    match how {
        C::ExactCaseInsensitive | C::SubstringCaseInsensitive | C::ContainsCaseInsensitive => {
            key.to_lowercase()
        }
        _ => key,
    }
}

/// Whether object `ono` is of class `class` or of a class derived from it
/// (`class` begins its class ID); an empty `class` matches every object.
fn class_matches(tree: &Tree, ono: u32, class: &OcaClassID) -> bool {
    tree.class(ono)
        .is_some_and(|info| info.class_id.starts_with(&class.0))
}

/// The search result for object `ono`, with the fields `flags` ask for;
/// the others are empty or zero. The label is always empty: a block
/// cannot read another object's label.
fn search_result(
    tree: &Tree,
    ono: u32,
    flags: OcaActionObjectSearchResultFlags,
) -> OcaActionObjectSearchResult {
    type F = OcaActionObjectSearchResultFlags;
    let class = tree
        .class(ono)
        .filter(|_| flags.contains(F::ClassIdentification));
    let mut container_path = Vec::new();
    if flags.contains(F::ContainerPath) {
        let mut at = tree.parent(ono);
        // The tree has no cycles: every parent was in it before its members.
        while let Some(block) = at {
            let Some(parent) = tree.parent(block) else {
                break;
            };
            container_path.push(block);
            at = Some(parent);
        }
        container_path.reverse();
    }
    OcaActionObjectSearchResult {
        identification: OcaObjectIdentification {
            o_no: if flags.contains(F::ONo) { ono } else { 0 },
            class_identification: OcaClassIdentification {
                class_id: class.map_or(OcaClassID(Vec::new()), |c| OcaClassID::from(c.class_id)),
                class_version: class.map_or(0, |c| c.version),
            },
        },
        container_path,
        role: if flags.contains(F::Role) {
            String::from(tree.role(ono).unwrap_or_default())
        } else {
            String::new()
        },
        label: String::new(),
    }
}

/// The search results for `found`; `BufferOverflow` past the 65535
/// entries a list can carry.
fn search_results(
    tree: &Tree,
    found: impl Iterator<Item = u32>,
    flags: OcaActionObjectSearchResultFlags,
) -> Result<Vec<OcaActionObjectSearchResult>, OcaStatus> {
    let mut results = Vec::new();
    for ono in found {
        if results.len() >= MAX_LEN {
            return Err(OcaStatus::BufferOverflow);
        }
        results.push(search_result(tree, ono, flags));
    }
    Ok(results)
}

/// Raises `ActionObjects` (3.2) changed from block `cx.this()`, the
/// value its member list as the tree now holds it: what the device does for
/// a block `Device::add` added to, once for all the adds since it was last
/// announced, so that subscribed controllers see the tree grow.
/// Nothing is built when no session wants the change; nor when the block
/// has more members than one list can carry (65535), which counts as one
/// dropped event.
pub(crate) fn members_changed(cx: &mut Context<'_>) {
    let this = cx.this();
    if cx
        .subscriptions()
        .is_some_and(|s| !s.wants_change(this, oca_block::PROP_ACTION_OBJECTS))
    {
        return;
    }
    if cx.tree().children(this).len() > MAX_LEN {
        if let Some(s) = cx.subscriptions() {
            s.change_lost(this, oca_block::PROP_ACTION_OBJECTS);
        }
        cx.count_dropped();
        return;
    }
    let tree = cx.tree();
    let list: Vec<OcaObjectIdentification> = tree
        .children(cx.this())
        .iter()
        .filter_map(|&ono| identification(tree, ono))
        .collect();
    cx.property_changed(oca_block::PROP_ACTION_OBJECTS, &list);
}

impl OcaRoot for Block {}
impl_worker!(Block, base);

impl OcaBlock for Block {
    fn get_action_objects(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Result<Vec<OcaObjectIdentification>, OcaStatus> {
        let tree = cx.tree();
        Ok(tree
            .children(cx.this())
            .iter()
            .filter_map(|&ono| identification(tree, ono))
            .collect())
    }

    /// Depth first, each block before its members.
    fn get_action_objects_recursive(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Result<Vec<OcaBlockMember>, OcaStatus> {
        let tree = cx.tree();
        Ok(members_recursive(tree, cx.this())
            .into_iter()
            .filter_map(|(ono, container)| {
                Some(OcaBlockMember {
                    member_object_identification: identification(tree, ono)?,
                    container_object_number: container,
                })
            })
            .collect())
    }

    fn find_action_objects_by_role(
        &mut self,
        cx: &mut Context<'_>,
        search_name: OcaString,
        name_comparison_type: OcaStringComparisonType,
        search_class_id: OcaClassID,
        result_flags: OcaActionObjectSearchResultFlags,
    ) -> Result<Vec<OcaActionObjectSearchResult>, OcaStatus> {
        let tree = cx.tree();
        let key = search_key(search_name, name_comparison_type);
        let found = tree.children(cx.this()).iter().copied().filter(|&ono| {
            role_matches(
                tree.role(ono).unwrap_or_default(),
                &key,
                name_comparison_type,
            ) && class_matches(tree, ono, &search_class_id)
        });
        search_results(tree, found, result_flags)
    }

    /// Depth first, each block before its members.
    fn find_action_objects_by_role_recursive(
        &mut self,
        cx: &mut Context<'_>,
        search_name: OcaString,
        name_comparison_type: OcaStringComparisonType,
        search_class_id: OcaClassID,
        result_flags: OcaActionObjectSearchResultFlags,
    ) -> Result<Vec<OcaActionObjectSearchResult>, OcaStatus> {
        let tree = cx.tree();
        let key = search_key(search_name, name_comparison_type);
        let found = members_recursive(tree, cx.this())
            .into_iter()
            .map(|(ono, _)| ono)
            .filter(|&ono| {
                role_matches(
                    tree.role(ono).unwrap_or_default(),
                    &key,
                    name_comparison_type,
                ) && class_matches(tree, ono, &search_class_id)
            });
        search_results(tree, found, result_flags)
    }

    /// Roles compared exactly, from this block's members down; an empty
    /// path finds nothing.
    fn find_action_objects_by_role_path(
        &mut self,
        cx: &mut Context<'_>,
        search_path: OcaRolePath,
        result_flags: OcaActionObjectSearchResultFlags,
    ) -> Result<Vec<OcaActionObjectSearchResult>, OcaStatus> {
        let tree = cx.tree();
        let mut at = Vec::new();
        if !search_path.is_empty() {
            at.push(cx.this());
        }
        for role in &search_path {
            at = at
                .iter()
                .flat_map(|&block| tree.children(block).iter().copied())
                .filter(|&ono| tree.role(ono) == Some(role.as_str()))
                .collect();
        }
        search_results(tree, at.into_iter(), result_flags)
    }
}

impl_object!(Block, OcaBlock, anyway_control_model::OCA_BLOCK);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use OcaStringComparisonType as C;

    /// A case-insensitive search lowers a non-ASCII key once, by Unicode
    /// rules, and each role the same way; the exact forms leave both.
    #[test]
    fn non_ascii_keys_are_lowered_once() {
        let key = |k: &str, how| search_key(k.to_string(), how);
        assert_eq!(key("GRÜN", C::ExactCaseInsensitive), "grün");
        assert_eq!(key("ΟΔΟΣ", C::ContainsCaseInsensitive), "οδος");
        assert_eq!(key("GRÜN", C::Exact), "GRÜN");
        let k = key("GRÜN", C::ExactCaseInsensitive);
        assert!(role_matches("Grün", &k, C::ExactCaseInsensitive));
        assert!(!role_matches("Grun", &k, C::ExactCaseInsensitive));
        let k = key("ÄB", C::SubstringCaseInsensitive);
        assert!(role_matches("äbc", &k, C::SubstringCaseInsensitive));
        let k = key("ΔΟ", C::ContainsCaseInsensitive);
        assert!(role_matches("Οδος", &k, C::ContainsCaseInsensitive));
        assert!(!role_matches("grün", "GRÜN", C::Exact));
    }
}
