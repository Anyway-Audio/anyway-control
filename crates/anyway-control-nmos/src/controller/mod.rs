// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The controller's side of NMOS, with no I/O (feature `controller`):
//! what a program that shows and connects other people's devices needs.
//!
//! Every piece here is a state machine. It is told the time, it gives
//! out the calls it wants made, and it is given their answers; it opens
//! no socket and reads no clock. A registry, a Node, and every answer
//! they give are untrusted input: each piece has a `Config` of bounds,
//! and what is over a bound is left out and counted, never kept.
//!
//! - [`link`]: the one reader of every link a source gives, and what it
//!   refuses.
//! - [`connect`]: the IS-05 client: the requests to one device's
//!   Connection API and what its answers mean, for each Receiver.
//! - [`take`]: several changes on several devices at one time, and a
//!   result that says for each what happened.
//! - [`mirror`]: a copy of what one registry's Query API, or one Node's
//!   Node API, holds, kept up to date, and said to be stale when it is
//!   not.

pub mod connect;
pub mod link;
pub mod mirror;
pub mod take;

/// One of the six kinds of IS-04 resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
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

impl Kind {
    /// Every kind, parents before children.
    pub const ALL: [Kind; 6] = [
        Kind::Node,
        Kind::Device,
        Kind::Source,
        Kind::Flow,
        Kind::Sender,
        Kind::Receiver,
    ];

    /// The name in a path: `nodes`, `devices`, ...
    pub const fn plural(self) -> &'static str {
        match self {
            Kind::Node => "nodes",
            Kind::Device => "devices",
            Kind::Source => "sources",
            Kind::Flow => "flows",
            Kind::Sender => "senders",
            Kind::Receiver => "receivers",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// The IS-04 versions a Node says it speaks (the `api.versions` of its
/// resource, as JSON text): at most eight, each cut to eight characters.
/// A Node with no `api` is one of v1.0, which had none. `None` when the
/// text is no Node. For a screen to say "speaks v1.1 only" where it
/// matters: a Sender of such a Node has no `media_types` on its Flow's
/// side that a newer one has, and no Receiver `caps` to judge by.
pub fn node_versions(node: &str) -> Option<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Api {
        #[serde(default)]
        versions: crate::serde_util::First<String, 8>,
    }
    #[derive(serde::Deserialize)]
    struct Node {
        #[serde(default)]
        api: Option<Api>,
    }
    // An object only (serde would read a list as a struct too).
    if !node.trim_start().starts_with('{') {
        return None;
    }
    let node: Node = serde_json::from_str(node).ok()?;
    Some(match node.api {
        None => vec!["v1.0".to_string()],
        Some(api) => api
            .versions
            .0
            .iter()
            .map(|v| v.chars().filter(|c| !c.is_control()).take(8).collect())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_versions_a_node_speaks() {
        use super::node_versions;
        assert_eq!(node_versions(r#"{"id":"x"}"#).unwrap(), ["v1.0"]);
        assert_eq!(
            node_versions(r#"{"api":{"versions":["v1.1","v1.2"]}}"#).unwrap(),
            ["v1.1", "v1.2"]
        );
        assert_eq!(node_versions("[]"), None);
        let many: Vec<String> = (0..50).map(|n| format!("v1.{n}-and-a-long-tail")).collect();
        let text = serde_json::json!({"api": {"versions": many}}).to_string();
        let read = node_versions(&text).unwrap();
        assert_eq!(read.len(), 8);
        assert!(read.iter().all(|v| v.chars().count() <= 8));
    }
}
