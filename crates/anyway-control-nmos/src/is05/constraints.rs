// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `/constraints`: which transport parameters a resource has, per leg, and
//! the values each may take (`constraints-schema.json`,
//! `constraint-schema.json`).

use std::collections::BTreeMap;
use std::net::IpAddr;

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
    /// constraints with one: see [`Constraints::supported`].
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

    fn admits(&self, name: &str, v: &Value) -> Result<(), NmosError> {
        // `auto` is never listed in constraints (IS-05 server notes) and
        // is allowed wherever the schema allows it.
        if v.as_str() == Some("auto") {
            return Ok(());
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

    /// Refuses constraints this crate cannot check: a `pattern` (there is
    /// no regular expression engine here). [`Connection`](super::Connection)
    /// refuses them when it is made or given new constraints, so a `PATCH`
    /// never meets one; checks that need more than enum and range go in
    /// the validator of [`Connection::patch_with`](super::Connection::patch_with).
    pub fn supported(&self) -> Result<(), NmosError> {
        for (i, leg) in self.0.iter().enumerate() {
            for (k, c) in leg {
                if c.pattern.is_some() {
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
