// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! API versions, resource types, and the translation of a resource to an
//! earlier minor version (IS-04 "Upgrade Path", "Version Translations").

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use serde_json::Value;

/// An NMOS API version, `v<major>.<minor>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiVersion {
    /// The major version.
    pub major: u16,
    /// The minor version.
    pub minor: u16,
}

impl ApiVersion {
    /// IS-04 v1.0.
    pub const V1_0: ApiVersion = ApiVersion { major: 1, minor: 0 };
    /// IS-04 v1.1.
    pub const V1_1: ApiVersion = ApiVersion { major: 1, minor: 1 };
    /// IS-04 v1.2.
    pub const V1_2: ApiVersion = ApiVersion { major: 1, minor: 2 };
    /// IS-04 v1.3.
    pub const V1_3: ApiVersion = ApiVersion { major: 1, minor: 3 };
}

/// The IS-04 versions the registry serves, in ascending order.
pub const VERSIONS: [ApiVersion; 4] = [
    ApiVersion::V1_0,
    ApiVersion::V1_1,
    ApiVersion::V1_2,
    ApiVersion::V1_3,
];

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{}.{}", self.major, self.minor)
    }
}

/// A string that is not `v<major>.<minor>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiVersionError;

impl fmt::Display for ApiVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an API version (v<major>.<minor>)")
    }
}

impl std::error::Error for ApiVersionError {}

impl FromStr for ApiVersion {
    type Err = ApiVersionError;

    fn from_str(s: &str) -> Result<ApiVersion, ApiVersionError> {
        let rest = s.strip_prefix('v').ok_or(ApiVersionError)?;
        let (major, minor) = rest.split_once('.').ok_or(ApiVersionError)?;
        let digits =
            |t: &str| !t.is_empty() && t.len() <= 4 && t.bytes().all(|b| b.is_ascii_digit());
        if !digits(major) || !digits(minor) {
            return Err(ApiVersionError);
        }
        Ok(ApiVersion {
            major: major.parse().map_err(|_| ApiVersionError)?,
            minor: minor.parse().map_err(|_| ApiVersionError)?,
        })
    }
}

/// The six kinds of IS-04 resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResourceType {
    /// A Node.
    Node,
    /// A Device.
    Device,
    /// A Source.
    Source,
    /// A Flow.
    Flow,
    /// A Sender.
    Sender,
    /// A Receiver.
    Receiver,
}

impl ResourceType {
    /// Every kind, in the order a Node registers them.
    pub const ALL: [ResourceType; 6] = [
        ResourceType::Node,
        ResourceType::Device,
        ResourceType::Source,
        ResourceType::Flow,
        ResourceType::Sender,
        ResourceType::Receiver,
    ];

    /// The name in a registration's `type`: `node`, `device`, ...
    pub const fn singular(self) -> &'static str {
        match self {
            ResourceType::Node => "node",
            ResourceType::Device => "device",
            ResourceType::Source => "source",
            ResourceType::Flow => "flow",
            ResourceType::Sender => "sender",
            ResourceType::Receiver => "receiver",
        }
    }

    /// The name in a path: `nodes`, `devices`, ...
    pub const fn plural(self) -> &'static str {
        match self {
            ResourceType::Node => "nodes",
            ResourceType::Device => "devices",
            ResourceType::Source => "sources",
            ResourceType::Flow => "flows",
            ResourceType::Sender => "senders",
            ResourceType::Receiver => "receivers",
        }
    }

    /// The kind named `node`, `device`, ...
    pub fn from_singular(s: &str) -> Option<ResourceType> {
        ResourceType::ALL.into_iter().find(|k| k.singular() == s)
    }

    /// The kind named `nodes`, `devices`, ...
    pub fn from_plural(s: &str) -> Option<ResourceType> {
        ResourceType::ALL.into_iter().find(|k| k.plural() == s)
    }
}

fn remove(v: &mut Value, keys: &[&str]) {
    if let Some(o) = v.as_object_mut() {
        for k in keys {
            o.remove(*k);
        }
    }
}

fn remove_in_each(v: &mut Value, path: &[&str], key: &str) {
    let mut at = v;
    for p in path {
        match at.get_mut(*p) {
            Some(next) => at = next,
            None => return,
        }
    }
    if let Some(items) = at.as_array_mut() {
        for item in items {
            remove(item, &[key]);
        }
    }
}

/// Removes the keys that minor version `from` added to a resource (the
/// lists of IS-04 "Upgrade Path", "Version Translations").
fn step_down(kind: ResourceType, data: &mut Value, from: ApiVersion) {
    use ResourceType::*;
    match (from.minor, kind) {
        (3, Node) => {
            remove_in_each(data, &["interfaces"], "attached_network_device");
            remove_in_each(data, &["api", "endpoints"], "authorization");
            remove_in_each(data, &["services"], "authorization");
        }
        (3, Device) => remove_in_each(data, &["controls"], "authorization"),
        (3, Source | Flow) => remove(data, &["event_type"]),
        (2, Node) => remove(data, &["interfaces"]),
        (2, Sender) => remove(data, &["caps", "interface_bindings", "subscription"]),
        (2, Receiver) => {
            remove(data, &["interface_bindings"]);
            if let Some(s) = data.get_mut("subscription") {
                remove(s, &["active"]);
            }
        }
        (1, Node) => remove(data, &["api", "clocks", "description", "tags"]),
        (1, Device) => remove(data, &["controls", "description", "tags"]),
        (1, Source) => remove(data, &["channels", "clock_name", "grain_rate"]),
        (1, Flow) => remove(
            data,
            &[
                "bit_depth",
                "colorspace",
                "components",
                "device_id",
                "DID_SDID",
                "frame_height",
                "frame_width",
                "grain_rate",
                "interlace_mode",
                "media_type",
                "sample_rate",
                "transfer_characteristic",
            ],
        ),
        _ => {}
    }
}

/// A resource registered at `held`, as a client of version `asked` sees it:
/// unchanged at the same version, with the newer keys removed when `held`
/// is later, and `None` when `held` is earlier than `asked` and no
/// downgrade reaches it, or the major versions differ.
pub fn view(
    kind: ResourceType,
    data: &Value,
    held: ApiVersion,
    asked: ApiVersion,
    downgrade: Option<ApiVersion>,
) -> Option<Value> {
    view_ref(kind, data, held, asked, downgrade).map(Cow::into_owned)
}

/// As [`view`], without a copy when the resource is shown as it is held.
pub(crate) fn view_ref<'a>(
    kind: ResourceType,
    data: &'a Value,
    held: ApiVersion,
    asked: ApiVersion,
    downgrade: Option<ApiVersion>,
) -> Option<Cow<'a, Value>> {
    if held.major != asked.major {
        return None;
    }
    if held < asked {
        return downgrade
            .is_some_and(|d| d.major == asked.major && held >= d)
            .then_some(Cow::Borrowed(data));
    }
    if held == asked {
        return Some(Cow::Borrowed(data));
    }
    let mut out = data.clone();
    let mut minor = held.minor;
    while minor > asked.minor {
        step_down(
            kind,
            &mut out,
            ApiVersion {
                major: held.major,
                minor,
            },
        );
        minor -= 1;
    }
    Some(Cow::Owned(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_parse_and_print() {
        assert_eq!("v1.3".parse(), Ok(ApiVersion::V1_3));
        assert_eq!(ApiVersion::V1_0.to_string(), "v1.0");
        for bad in [
            "1.3", "v1", "v1.", "v.3", "v1.x", "v1.3.1", "v-1.3", "v1.+3",
        ] {
            assert_eq!(bad.parse::<ApiVersion>(), Err(ApiVersionError), "{bad}");
        }
        assert!(ApiVersion::V1_2 < ApiVersion::V1_3);
    }

    #[test]
    fn a_later_resource_loses_the_newer_keys() {
        let node = json!({
            "id": "x", "description": "d", "tags": {},
            "api": {"versions": ["v1.3"], "endpoints": [{"host": "h", "authorization": false}]},
            "services": [{"href": "h", "type": "t", "authorization": false}],
            "clocks": [],
            "interfaces": [{"name": "eth0", "attached_network_device": {"chassis_id": "c", "port_id": "p"}}],
        });
        let v12 = view(
            ResourceType::Node,
            &node,
            ApiVersion::V1_3,
            ApiVersion::V1_2,
            None,
        )
        .unwrap();
        assert_eq!(v12["interfaces"], json!([{"name": "eth0"}]));
        assert_eq!(v12["api"]["endpoints"], json!([{"host": "h"}]));
        assert_eq!(v12["services"], json!([{"href": "h", "type": "t"}]));
        let v11 = view(
            ResourceType::Node,
            &node,
            ApiVersion::V1_3,
            ApiVersion::V1_1,
            None,
        )
        .unwrap();
        assert!(v11.get("interfaces").is_none());
        assert!(v11.get("clocks").is_some());
        let v10 = view(
            ResourceType::Node,
            &node,
            ApiVersion::V1_3,
            ApiVersion::V1_0,
            None,
        )
        .unwrap();
        assert_eq!(
            v10,
            json!({"id": "x", "services": [{"href": "h", "type": "t"}]})
        );
    }

    #[test]
    fn an_earlier_resource_needs_a_downgrade_that_reaches_it() {
        let flow = json!({"id": "f"});
        let see = |held, asked, down| view(ResourceType::Flow, &flow, held, asked, down);
        assert_eq!(see(ApiVersion::V1_1, ApiVersion::V1_3, None), None);
        assert_eq!(
            see(ApiVersion::V1_1, ApiVersion::V1_3, Some(ApiVersion::V1_2)),
            None
        );
        assert_eq!(
            see(ApiVersion::V1_1, ApiVersion::V1_3, Some(ApiVersion::V1_1)),
            Some(flow.clone())
        );
        assert_eq!(
            see(ApiVersion::V1_1, ApiVersion::V1_3, Some(ApiVersion::V1_0)),
            Some(flow.clone())
        );
        let v2 = ApiVersion { major: 2, minor: 0 };
        assert_eq!(see(ApiVersion::V1_3, v2, Some(ApiVersion::V1_0)), None);
    }
}
