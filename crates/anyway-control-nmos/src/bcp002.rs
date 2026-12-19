// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! BCP-002-01 natural groups and BCP-002-02 asset tags, as the NMOS
//! Parameter Registers' Tags register defines them.

use core::fmt;
use core::str::FromStr;

use crate::is04::Tags;

/// `urn:x-nmos:tag:grouphint/v1.0` (BCP-002-01).
pub const GROUPHINT: &str = "urn:x-nmos:tag:grouphint/v1.0";
/// `urn:x-nmos:tag:asset:manufacturer/v1.0` (BCP-002-02).
pub const ASSET_MANUFACTURER: &str = "urn:x-nmos:tag:asset:manufacturer/v1.0";
/// `urn:x-nmos:tag:asset:product/v1.0` (BCP-002-02).
pub const ASSET_PRODUCT: &str = "urn:x-nmos:tag:asset:product/v1.0";
/// `urn:x-nmos:tag:asset:instance-id/v1.0` (BCP-002-02).
pub const ASSET_INSTANCE_ID: &str = "urn:x-nmos:tag:asset:instance-id/v1.0";
/// `urn:x-nmos:tag:asset:function/v1.0` (BCP-002-02, Devices only).
pub const ASSET_FUNCTION: &str = "urn:x-nmos:tag:asset:function/v1.0";

/// The scope of a group hint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// The Device (the default, written by omitting the scope).
    #[default]
    Device,
    /// The whole Node.
    Node,
}

/// One value of the group hint tag: `<group-name>:<role-in-group>[:<scope>]`.
///
/// Group hints are an immutable property of a resource (the Tags
/// register), so build them from something that never changes for the
/// resource, such as a stable identifier or a fixed position, not from a
/// name a user can edit.
///
/// The colon is reserved: no part may hold one, and [`GroupHint::new`]
/// refuses a part that does (use [`component`] to make a name safe first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupHint {
    group: String,
    role: String,
    scope: Scope,
}

/// Why a group hint or an asset tag set was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagError {
    /// A part of a group hint holds a `:`, or the value has too many parts.
    Colon,
    /// A group hint with no role (`group` alone) or an empty group or role.
    Missing,
    /// A scope other than `device` or `node`.
    Scope,
    /// An asset tag is absent, or has other than exactly one value (the
    /// function: no value).
    Asset(&'static str),
}

impl fmt::Display for TagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TagError::Colon => f.write_str("a group hint part holds ':', which is reserved"),
            TagError::Missing => f.write_str("a group hint needs a group name and a role"),
            TagError::Scope => f.write_str("a group hint scope must be device or node"),
            TagError::Asset(k) => write!(
                f,
                "asset tag {k}: exactly one value is required (function: at least one)"
            ),
        }
    }
}

impl std::error::Error for TagError {}

/// `name` with each `:` replaced by `-`, so it can be a group hint part.
/// An empty name becomes `-`.
pub fn component(name: &str) -> String {
    if name.is_empty() {
        return "-".into();
    }
    name.replace(':', "-")
}

impl GroupHint {
    /// The hint `group:role` (scope `device`, written without it), or with
    /// `scope` `Node`, `group:role:node`.
    pub fn new(
        group: impl Into<String>,
        role: impl Into<String>,
        scope: Scope,
    ) -> Result<GroupHint, TagError> {
        let group = group.into();
        let role = role.into();
        if group.contains(':') || role.contains(':') {
            return Err(TagError::Colon);
        }
        if group.is_empty() || role.is_empty() {
            return Err(TagError::Missing);
        }
        Ok(GroupHint { group, role, scope })
    }

    /// The group name.
    pub fn group(&self) -> &str {
        &self.group
    }

    /// The role in the group.
    pub fn role(&self) -> &str {
        &self.role
    }

    /// The scope.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Sets this hint as the resource's natural group: the first (here,
    /// the only) value of the group hint tag, which BCP-002-01 says is the
    /// one a controller reads.
    pub fn set_in(&self, tags: &mut Tags) {
        tags.insert(GROUPHINT.into(), vec![self.to_string()]);
    }

    /// The natural group of a resource: the first value of its group hint
    /// tag, if any and if it reads as a hint. An empty first value means
    /// no group (BCP-002-01).
    pub fn natural(tags: &Tags) -> Option<GroupHint> {
        tags.get(GROUPHINT)?.first()?.parse().ok()
    }
}

impl fmt::Display for GroupHint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.group, self.role)?;
        if self.scope == Scope::Node {
            f.write_str(":node")?;
        }
        Ok(())
    }
}

impl FromStr for GroupHint {
    type Err = TagError;

    fn from_str(s: &str) -> Result<GroupHint, TagError> {
        let mut parts = s.split(':');
        let group = parts.next().unwrap_or_default();
        let role = parts.next().ok_or(TagError::Missing)?;
        let scope = match parts.next() {
            None | Some("device") => Scope::Device,
            Some("node") => Scope::Node,
            Some(_) => return Err(TagError::Scope),
        };
        if parts.next().is_some() {
            return Err(TagError::Colon);
        }
        GroupHint::new(group, role, scope)
    }
}

/// BCP-002-02 asset distinguishing information for a Node or a Device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// The manufacturer ("Anyway Audio").
    pub manufacturer: String,
    /// The product name.
    pub product: String,
    /// What tells this instance from others of the product (for software,
    /// an identifier such as the node ID).
    pub instance_id: String,
    /// The Device's functions, at least one for a Device; none for a Node.
    pub functions: Vec<String>,
}

impl Asset {
    /// Writes the three tags of a Node (no function tag), replacing any
    /// already there.
    pub fn set_node_tags(&self, tags: &mut Tags) {
        tags.insert(ASSET_MANUFACTURER.into(), vec![self.manufacturer.clone()]);
        tags.insert(ASSET_PRODUCT.into(), vec![self.product.clone()]);
        tags.insert(ASSET_INSTANCE_ID.into(), vec![self.instance_id.clone()]);
        tags.remove(ASSET_FUNCTION);
    }

    /// Writes the four tags of a Device. Refuses an asset with no function.
    pub fn set_device_tags(&self, tags: &mut Tags) -> Result<(), TagError> {
        if self.functions.is_empty() {
            return Err(TagError::Asset(ASSET_FUNCTION));
        }
        self.set_node_tags(tags);
        tags.insert(ASSET_FUNCTION.into(), self.functions.clone());
        Ok(())
    }

    /// Reads a Node's or Device's asset tags, checking BCP-002-02's counts:
    /// exactly one manufacturer, product and instance ID, and for a Device
    /// (`device` true) at least one function.
    pub fn read(tags: &Tags, device: bool) -> Result<Asset, TagError> {
        let one = |k: &'static str| match tags.get(k).map(Vec::as_slice) {
            Some([v]) => Ok(v.clone()),
            _ => Err(TagError::Asset(k)),
        };
        let functions = tags.get(ASSET_FUNCTION).cloned().unwrap_or_default();
        if device && functions.is_empty() {
            return Err(TagError::Asset(ASSET_FUNCTION));
        }
        Ok(Asset {
            manufacturer: one(ASSET_MANUFACTURER)?,
            product: one(ASSET_PRODUCT)?,
            instance_id: one(ASSET_INSTANCE_ID)?,
            functions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_hint_forms() {
        let h = GroupHint::new("Studio A", "Out 1-2", Scope::Device).unwrap();
        assert_eq!(h.to_string(), "Studio A:Out 1-2");
        let n = GroupHint::new("tally", "left", Scope::Node).unwrap();
        assert_eq!(n.to_string(), "tally:left:node");
        assert_eq!("tally:left:node".parse::<GroupHint>().unwrap(), n);
        assert_eq!("Studio A:Out 1-2:device".parse::<GroupHint>().unwrap(), h);
        assert_eq!("a:b:c".parse::<GroupHint>(), Err(TagError::Scope));
        assert_eq!("a:b:node:x".parse::<GroupHint>(), Err(TagError::Colon));
        assert_eq!("a".parse::<GroupHint>(), Err(TagError::Missing));
        assert_eq!("".parse::<GroupHint>(), Err(TagError::Missing));
        assert_eq!(":b".parse::<GroupHint>(), Err(TagError::Missing));
        assert_eq!(
            GroupHint::new("a:b", "c", Scope::Device),
            Err(TagError::Colon)
        );
        assert_eq!(component("Desk: left"), "Desk- left");
        assert_eq!(component(""), "-");
    }

    #[test]
    fn natural_group_is_the_first_value() {
        let mut tags = Tags::new();
        assert_eq!(GroupHint::natural(&tags), None);
        tags.insert(GROUPHINT.into(), vec!["".into(), "a:b".into()]);
        assert_eq!(GroupHint::natural(&tags), None);
        tags.insert(GROUPHINT.into(), vec!["a:b".into(), "c:d".into()]);
        assert_eq!(GroupHint::natural(&tags).unwrap().group(), "a");
        GroupHint::new("x", "y", Scope::Device)
            .unwrap()
            .set_in(&mut tags);
        assert_eq!(tags[GROUPHINT], vec!["x:y".to_string()]);
    }

    #[test]
    fn asset_counts() {
        let a = Asset {
            manufacturer: "Anyway Audio".into(),
            product: "Anyway Route".into(),
            instance_id: "3b8be755-08ff-452b-b217-c9151eb21193".into(),
            functions: vec!["Audio endpoint".into()],
        };
        let mut node = Tags::new();
        a.set_node_tags(&mut node);
        assert!(!node.contains_key(ASSET_FUNCTION));
        assert_eq!(
            Asset::read(&node, false).unwrap().functions,
            Vec::<String>::new()
        );
        assert_eq!(
            Asset::read(&node, true),
            Err(TagError::Asset(ASSET_FUNCTION))
        );
        let mut dev = Tags::new();
        a.set_device_tags(&mut dev).unwrap();
        assert_eq!(Asset::read(&dev, true).unwrap(), a);
        dev.get_mut(ASSET_PRODUCT).unwrap().push("Second".into());
        assert_eq!(Asset::read(&dev, true), Err(TagError::Asset(ASSET_PRODUCT)));
        let none = Asset {
            functions: vec![],
            ..a
        };
        assert_eq!(
            none.set_device_tags(&mut Tags::new()),
            Err(TagError::Asset(ASSET_FUNCTION))
        );
    }
}
