// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `/constraints`: which transport parameters a resource has, per leg, and
//! the values each may take (`constraints-schema.json`,
//! `constraint-schema.json`).

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use super::rtp::{leg_map, Leg};
use super::NmosError;

/// The constraint on one parameter. Empty means any value the schema
/// allows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constraint {
    /// The inclusive maximum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<Number>,
    /// The inclusive minimum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<Number>,
    /// The values allowed (at least one, no two equal).
    #[serde(default, rename = "enum", skip_serializing_if = "Option::is_none")]
    pub allowed: Option<Vec<Value>>,
    /// A regular expression the value must match. Read and written (other
    /// nodes' constraints), but a [`Connection`](super::Connection) refuses
    /// constraints with one, except [`MULTICAST_GROUP_PATTERN`]: see
    /// [`Constraints::supported`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// For a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Constraint {
    /// No constraint beyond the schema: `{}`.
    pub fn any() -> Constraint {
        Constraint::default()
    }

    /// One of `values`.
    pub fn one_of(values: impl IntoIterator<Item = Value>) -> Constraint {
        Constraint {
            allowed: Some(values.into_iter().collect()),
            ..Constraint::default()
        }
    }

    /// One of the addresses `ips` (an interface enum).
    pub fn addresses(ips: &[IpAddr]) -> Constraint {
        Constraint::one_of(ips.iter().map(|a| Value::String(a.to_string())))
    }

    /// From `min` to `max`, inclusive.
    pub fn range(min: i64, max: i64) -> Constraint {
        Constraint {
            minimum: Some(min.into()),
            maximum: Some(max.into()),
            ..Constraint::default()
        }
    }

    /// A multicast Sender's `destination_ip`: a group a send may use (see
    /// [`sendable_group`]) or `auto`, as [`MULTICAST_GROUP_PATTERN`], with a
    /// description. A `PATCH` with another value is refused (400).
    pub fn multicast_group() -> Constraint {
        Constraint {
            pattern: Some(MULTICAST_GROUP_PATTERN.to_string()),
            description: Some(MULTICAST_GROUP_DESCRIPTION.to_string()),
            ..Constraint::default()
        }
    }

    fn admits(&self, name: &str, v: &Value) -> Result<(), NmosError> {
        // `auto` need not be listed in constraints (IS-05 server notes) and
        // is allowed wherever the schema allows it. (MULTICAST_GROUP_PATTERN
        // still admits it, for a controller that applies the pattern alone.)
        if v.as_str() == Some("auto") {
            return Ok(());
        }
        // A pattern applies to strings only (JSON Schema); the one pattern
        // a Connection takes is checked by hand.
        if let (Some(p), Some(text)) = (&self.pattern, v.as_str()) {
            let ok =
                p == MULTICAST_GROUP_PATTERN && text.parse::<Ipv4Addr>().is_ok_and(sendable_group);
            if !ok {
                return Err(NmosError::bad_request(format!(
                    "{name}: {v} does not match the pattern {p}{}",
                    match &self.description {
                        Some(d) => format!(" ({d})"),
                        None => String::new(),
                    }
                )));
            }
        }
        if let Some(allowed) = &self.allowed {
            if !allowed.iter().any(|a| same(a, v)) {
                return Err(NmosError::bad_request(format!(
                    "{name}: {v} is not one of the values allowed"
                )));
            }
        }
        if let Some(x) = v.as_f64() {
            let below = self
                .minimum
                .as_ref()
                .and_then(Number::as_f64)
                .is_some_and(|m| x < m);
            let above = self
                .maximum
                .as_ref()
                .and_then(Number::as_f64)
                .is_some_and(|m| x > m);
            if below || above {
                return Err(NmosError::bad_request(format!(
                    "{name}: {v} is out of range"
                )));
            }
        }
        Ok(())
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// The groups a multicast Sender may send to: IPv4 multicast
/// (224.0.0.0/4), and none of the kept groups: the control blocks
/// 224.0.0.0/24 and 224.0.1.0/24 (ST 2110-10 clause 6.5; PTP's 224.0.1.129
/// to 224.0.1.132 are in the second), and SAP's 239.255.255.255 and
/// 224.2.127.254. [`MULTICAST_GROUP_PATTERN`] admits exactly these and
/// `auto`. The same rule as `anyway_control_face::adaptation::sendable_group`
/// (that crate's tests check the two agree).
pub fn sendable_group(g: Ipv4Addr) -> bool {
    let [a, b, c, _] = g.octets();
    let control = a == 224 && b == 0 && c <= 1;
    let sap = g == Ipv4Addr::new(239, 255, 255, 255) || g == Ipv4Addr::new(224, 2, 127, 254);
    g.is_multicast() && !control && !sap
}

/// The `pattern` of [`Constraint::multicast_group`]: `auto`, or a dotted
/// decimal IPv4 address (no leading zeros) for which [`sendable_group`]
/// holds. Branches: 224.0.x.y with x from 2; 224.2.x.y but 224.2.127.254;
/// 224.x.y.z with x not 0 or 2; 225 to 238; 239 but 239.255.255.255.
/// Plain ECMA 262 (and Rust `regex`) syntax, anchored.
pub const MULTICAST_GROUP_PATTERN: &str = concat!(
    "^(?:auto|(?:",
    // 224.0.x.y, x 2 to 255.
    r"224\.0\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[2-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    // 224.2.x.y, x not 127.
    r"|224\.2\.(?:25[0-5]|2[0-4][0-9]|1[013-9][0-9]|12[0-689]|[1-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    // 224.2.127.y, y not 254.
    r"|224\.2\.127\.(?:25[0-35]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    // 224.x.y.z, x not 0 or 2.
    r"|224\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9][0-9]|[13-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    // 225 to 238.
    r"|(?:22[5-9]|23[0-8])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    // 239.x.y.z, x not 255.
    r"|239\.(?:25[0-4]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    // 239.255.y.z, y not 255.
    r"|239\.255\.(?:25[0-4]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    // 239.255.255.z, z not 255.
    r"|239\.255\.255\.(?:25[0-4]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])",
    "))$"
);

const MULTICAST_GROUP_DESCRIPTION: &str = "This Sender sends to IPv4 multicast only: \
a group in 224.0.0.0/4 outside the control blocks 224.0.0.0/24 and 224.0.1.0/24 \
and SAP's 224.2.127.254 and 239.255.255.255, or auto.";

/// Every leg's constraints: one map per leg, one entry per parameter the
/// resource has. A parameter not listed is one the resource does not have,
/// and a `PATCH` that sets it is refused.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Constraints(pub Vec<BTreeMap<String, Constraint>>);

/// The RTP Sender parameters this crate's users serve.
const SENDER_KEYS: [&str; 5] = [
    "source_ip",
    "destination_ip",
    "source_port",
    "destination_port",
    "rtp_enabled",
];
/// The RTP Receiver parameters this crate's users serve.
const RECEIVER_KEYS: [&str; 5] = [
    "source_ip",
    "multicast_ip",
    "interface_ip",
    "destination_port",
    "rtp_enabled",
];

impl Constraints {
    /// An RTP Sender with the five core parameters (`source_ip`,
    /// `destination_ip`, `source_port`, `destination_port`, `rtp_enabled`;
    /// no FEC, no RTCP), one leg per entry of `interfaces`, each leg's
    /// `source_ip` one of that entry's addresses.
    pub fn rtp_sender(interfaces: &[&[IpAddr]]) -> Constraints {
        Constraints::rtp(interfaces, &SENDER_KEYS, "source_ip")
    }

    /// A multicast-only RTP Sender (`urn:x-nmos:transport:rtp.mcast`): as
    /// [`Constraints::rtp_sender`], with each leg's `destination_ip`
    /// [`Constraint::multicast_group`].
    pub fn rtp_mcast_sender(interfaces: &[&[IpAddr]]) -> Constraints {
        let mut c = Constraints::rtp_sender(interfaces);
        for leg in &mut c.0 {
            leg.insert("destination_ip".to_string(), Constraint::multicast_group());
        }
        c
    }

    /// An RTP Receiver with the five core parameters (`source_ip`,
    /// `multicast_ip`, `interface_ip`, `destination_port`, `rtp_enabled`),
    /// one leg per entry of `interfaces`, each leg's `interface_ip` one of
    /// that entry's addresses.
    pub fn rtp_receiver(interfaces: &[&[IpAddr]]) -> Constraints {
        Constraints::rtp(interfaces, &RECEIVER_KEYS, "interface_ip")
    }

    fn rtp(interfaces: &[&[IpAddr]], keys: &[&str], iface: &str) -> Constraints {
        Constraints(
            interfaces
                .iter()
                .map(|ips| {
                    keys.iter()
                        .map(|k| {
                            let c = if *k == iface {
                                Constraint::addresses(ips)
                            } else {
                                Constraint::any()
                            };
                            ((*k).to_string(), c)
                        })
                        .collect()
                })
                .collect(),
        )
    }

    /// Refuses constraints this crate cannot check: a `pattern` other than
    /// [`MULTICAST_GROUP_PATTERN`] (there is no regular expression engine
    /// here; that one is checked by hand, as [`sendable_group`]).
    /// [`Connection`](super::Connection) refuses them when it is made or
    /// given new constraints, so a `PATCH` never meets one; checks that
    /// need more than enum, range and that pattern go in the validator of
    /// [`Connection::patch_with`](super::Connection::patch_with).
    pub fn supported(&self) -> Result<(), NmosError> {
        for (i, leg) in self.0.iter().enumerate() {
            for (k, c) in leg {
                if c.pattern
                    .as_deref()
                    .is_some_and(|p| p != MULTICAST_GROUP_PATTERN)
                {
                    return Err(NmosError::internal(format!(
                        "constraints[{i}].{k}: pattern constraints are not supported"
                    )));
                }
            }
        }
        Ok(())
    }

    /// The number of legs.
    pub fn legs(&self) -> usize {
        self.0.len()
    }

    /// Checks a patch's legs: the same count as here, each key one this
    /// resource has, each value within its constraint and the schema.
    pub fn check<L: Leg>(&self, legs: &[L]) -> Result<(), NmosError> {
        if legs.len() != self.0.len() {
            return Err(NmosError::bad_request(format!(
                "transport_params has {} legs; this resource has {}",
                legs.len(),
                self.0.len()
            )));
        }
        for (i, (leg, cons)) in legs.iter().zip(&self.0).enumerate() {
            leg.check()?;
            let map: Map<String, Value> = leg_map(leg);
            for (k, v) in &map {
                let c = cons.get(k).ok_or_else(|| {
                    NmosError::bad_request(format!(
                        "transport_params[{i}]: {k} is not a parameter of this resource"
                    ))
                })?;
                c.admits(k, v)?;
            }
        }
        Ok(())
    }
}
