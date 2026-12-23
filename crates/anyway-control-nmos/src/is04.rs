// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! IS-04 v1.3 resources: Node, Device, Source, Flow, Sender and Receiver,
//! serialised to exactly the JSON of the AMWA schemas (tag v1.3.3).
//!
//! Sources, Flows and Receivers are the audio kinds only
//! (`source_audio.json`, `flow_audio_raw.json`, `receiver_audio.json`);
//! Nodes, Devices and Senders are the same for every format. Optional keys
//! that are absent stay absent when written again, so a resource read from
//! another node round-trips. Keys the v1.3 schemas do not define are not
//! kept.

use core::fmt;
use core::str::FromStr;
use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::id::Uuid;
use crate::tai::Version;

/// The Node API version this crate serves and registers with.
pub const API_VERSION: &str = "v1.3";

/// `urn:x-nmos:transport:rtp`: RTP, unicast or multicast (a Receiver that
/// takes both).
pub const TRANSPORT_RTP: &str = "urn:x-nmos:transport:rtp";
/// `urn:x-nmos:transport:rtp.mcast`: RTP multicast.
pub const TRANSPORT_RTP_MCAST: &str = "urn:x-nmos:transport:rtp.mcast";
/// `urn:x-nmos:transport:rtp.ucast`: RTP unicast.
pub const TRANSPORT_RTP_UCAST: &str = "urn:x-nmos:transport:rtp.ucast";
/// `urn:x-nmos:device:generic`, the Device type for anything not listed in
/// the Device Types register.
pub const DEVICE_GENERIC: &str = "urn:x-nmos:device:generic";
/// The control type of IS-05 v1.1 in a Device's `controls`.
pub const CONTROL_SR_CTRL_V1_1: &str = "urn:x-nmos:control:sr-ctrl/v1.1";
/// The control type of IS-05 v1.2 in a Device's `controls`.
pub const CONTROL_SR_CTRL_V1_2: &str = "urn:x-nmos:control:sr-ctrl/v1.2";
/// Linear PCM, 24 bits (RFC 3190).
pub const MEDIA_TYPE_L24: &str = "audio/L24";
/// Linear PCM, 16 bits (RFC 3551).
pub const MEDIA_TYPE_L16: &str = "audio/L16";
/// The only `version` the IS-04 v1.3 PTP clock schema allows.
pub const PTP_VERSION: &str = "IEEE1588-2008";

/// A resource's `tags`: each key holds an array of strings (it can be
/// empty). Sorted by key when written.
pub type Tags = BTreeMap<String, Vec<String>>;

/// The keys every resource has (`resource_core.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceCore {
    /// Globally unique, never reused.
    pub id: Uuid,
    /// The TAI time of the last change to any key of the resource.
    pub version: Version,
    /// A free-form label.
    pub label: String,
    /// A free-form description (may be empty).
    pub description: String,
    /// Free-form tags, and the registered ones of BCP-002.
    pub tags: Tags,
}

impl ResourceCore {
    /// A core with an empty description and no tags.
    pub fn new(id: Uuid, version: Version, label: impl Into<String>) -> ResourceCore {
        ResourceCore {
            id,
            version,
            label: label.into(),
            description: String::new(),
            tags: Tags::new(),
        }
    }
}

/// `urn:x-nmos:format:audio`, the only format of this crate's Sources,
/// Flows and Receivers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Format {
    /// `urn:x-nmos:format:audio`.
    #[default]
    #[serde(rename = "urn:x-nmos:format:audio")]
    Audio,
}
crate::serde_util::text_only!(Format { "urn:x-nmos:format:audio" => Audio });

/// A rational number, as `grain_rate` and `sample_rate` are written. The
/// denominator, 1 when absent, is kept absent when it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rational {
    /// The numerator.
    pub numerator: i64,
    /// The denominator; absent means 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denominator: Option<i64>,
}

impl Rational {
    /// `numerator/denominator`, both written.
    pub const fn new(numerator: i64, denominator: i64) -> Rational {
        Rational {
            numerator,
            denominator: Some(denominator),
        }
    }
}

/// A 48-bit MAC address, written as IS-04 asks: six lower-case pairs of
/// hex digits joined by `-` (`port_id`, and `chassis_id` when it is a MAC).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MacAddress(pub [u8; 6]);

/// A 64-bit PTP clock identity, written as IS-04's `gmid`: eight
/// lower-case pairs of hex digits joined by `-`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClockIdentity(pub [u8; 8]);

/// A string that is not pairs of lower-case hex digits joined by `-` of
/// the right count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HexPairsError;

impl fmt::Display for HexPairsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not lower-case hex pairs joined by '-'")
    }
}

impl std::error::Error for HexPairsError {}

fn write_pairs(f: &mut fmt::Formatter<'_>, b: &[u8]) -> fmt::Result {
    for (i, x) in b.iter().enumerate() {
        if i > 0 {
            f.write_str("-")?;
        }
        write!(f, "{x:02x}")?;
    }
    Ok(())
}

fn read_pairs<const N: usize>(s: &str) -> Result<[u8; N], HexPairsError> {
    let mut out = [0u8; N];
    let mut parts = s.split('-');
    for slot in &mut out {
        let p = parts.next().ok_or(HexPairsError)?;
        if p.len() != 2 || !p.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(HexPairsError);
        }
        *slot = u8::from_str_radix(p, 16).map_err(|_| HexPairsError)?;
    }
    if parts.next().is_some() {
        return Err(HexPairsError);
    }
    Ok(out)
}

macro_rules! hex_pairs {
    ($t:ident, $n:literal) => {
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write_pairs(f, &self.0)
            }
        }
        impl fmt::Debug for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({self})", stringify!($t))
            }
        }
        impl FromStr for $t {
            type Err = HexPairsError;
            fn from_str(s: &str) -> Result<$t, HexPairsError> {
                read_pairs::<$n>(s).map($t)
            }
        }
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<$t, D::Error> {
                let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

hex_pairs!(MacAddress, 6);
hex_pairs!(ClockIdentity, 8);

/// The protocol of a Node API endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    /// Plain HTTP.
    Http,
    /// HTTP over TLS (BCP-003-01).
    Https,
}
crate::serde_util::text_only!(Protocol { "http" => Http, "https" => Https });

/// One way to reach the Node API (`api.endpoints`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    /// An IP address or a host name (IS-04 advises against `.local` names).
    pub host: String,
    /// The port, 1 to 65535.
    pub port: u16,
    /// `http` or `https`.
    pub protocol: Protocol,
    /// Whether the endpoint needs authorization (IS-10); absent means no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<bool>,
}

/// The Node's `api`: the versions it serves and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeApi {
    /// Node API versions served, as `v<major>.<minor>`.
    pub versions: Vec<String>,
    /// Where they are served.
    pub endpoints: Vec<Endpoint>,
}

/// A service of the Node (`services`) or a control of a Device
/// (`controls`): a URN type and where to reach it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpointed {
    /// The URL.
    pub href: String,
    /// The URN of its type.
    #[serde(rename = "type")]
    pub kind: String,
    /// Whether it needs authorization (IS-10); absent means no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<bool>,
}

impl Endpointed {
    /// An entry with `authorization` absent.
    pub fn new(kind: impl Into<String>, href: impl Into<String>) -> Endpointed {
        Endpointed {
            href: href.into(),
            kind: kind.into(),
            authorization: None,
        }
    }
}

/// A clock of the Node, referred to by name from Sources (`clock_name`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ref_type", rename_all = "lowercase")]
pub enum Clock {
    /// A clock with no external reference (`clock_internal.json`).
    Internal {
        /// `clk` and a number, unique in the Node.
        name: String,
    },
    /// A clock that follows PTP (`clock_ptp.json`).
    Ptp {
        /// `clk` and a number, unique in the Node.
        name: String,
        /// Whether the grandmaster is traceable to TAI.
        traceable: bool,
        /// Always [`PTP_VERSION`] in v1.3.
        version: String,
        /// The grandmaster's clock identity.
        gmid: ClockIdentity,
        /// Whether this clock follows the grandmaster.
        locked: bool,
    },
}

impl Clock {
    /// The clock's name.
    pub fn name(&self) -> &str {
        match self {
            Clock::Internal { name } | Clock::Ptp { name, .. } => name,
        }
    }
}

/// The network device a Node interface is attached to, as LLDP reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedNetworkDevice {
    /// A MAC address in IS-04's form, or a free-form string.
    pub chassis_id: String,
    /// A MAC address in IS-04's form, or a free-form string.
    pub port_id: String,
}

/// A network interface of the Node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interface {
    /// The LLDP chassis ID: a MAC address in IS-04's form, a free-form
    /// string, or null where LLDP does not apply. Always written.
    pub chassis_id: Option<String>,
    /// The interface's MAC address.
    pub port_id: MacAddress,
    /// The name Senders and Receivers bind to (`interface_bindings`).
    pub name: String,
    /// The switch port it is plugged into, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attached_network_device: Option<AttachedNetworkDevice>,
}

/// An IS-04 Node (`node.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    /// The common keys.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// The Node API's URL (deprecated in IS-04, still required).
    pub href: String,
    /// The host name (optional, deprecated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Capabilities: none are defined, so `{}`.
    pub caps: Map<String, Value>,
    /// The Node API versions and endpoints.
    pub api: NodeApi,
    /// Services the Node runs, by URN.
    pub services: Vec<Endpointed>,
    /// The Node's clocks.
    pub clocks: Vec<Clock>,
    /// The Node's network interfaces.
    pub interfaces: Vec<Interface>,
}

/// An IS-04 Device (`device.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The common keys.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// The Device type URN.
    #[serde(rename = "type")]
    pub kind: String,
    /// The Node that made the Device.
    pub node_id: Uuid,
    /// The Device's Senders (deprecated in IS-04, still required).
    pub senders: Vec<Uuid>,
    /// The Device's Receivers (deprecated in IS-04, still required).
    pub receivers: Vec<Uuid>,
    /// Its control endpoints: the Connection API, and any other.
    pub controls: Vec<Endpointed>,
}

/// One audio channel of a Source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// Free text.
    pub label: String,
    /// A symbol of VSF TR-03 Appendix A (`L`, `R`, ..., `NSC001`, `U01`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

/// An IS-04 audio Source (`source_audio.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// The common keys.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// The maximum grain rate of its Flows, for periodic Sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain_rate: Option<Rational>,
    /// Capabilities: none are defined, so `{}`.
    pub caps: Map<String, Value>,
    /// The Device that made the Source.
    pub device_id: Uuid,
    /// The Sources it was made from.
    pub parents: Vec<Uuid>,
    /// The Node clock it is timed by (`clk0`, ...), or null. Always written.
    pub clock_name: Option<String>,
    /// `urn:x-nmos:format:audio`.
    pub format: Format,
    /// Its channels, at least one.
    pub channels: Vec<Channel>,
}

/// An IS-04 raw audio Flow (`flow_audio_raw.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flow {
    /// The common keys.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// Grains per second, for periodic Flows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain_rate: Option<Rational>,
    /// The Source it carries.
    pub source_id: Uuid,
    /// The Device that made the Flow.
    pub device_id: Uuid,
    /// The Flows it was made from.
    pub parents: Vec<Uuid>,
    /// `urn:x-nmos:format:audio`.
    pub format: Format,
    /// Samples per second.
    pub sample_rate: Rational,
    /// `audio/L24`, `audio/L16`, or another audio media type.
    pub media_type: String,
    /// Bits per sample.
    pub bit_depth: u32,
}

/// What a Sender is configured to send to (`subscription`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderSubscription {
    /// The NMOS Receiver it sends to by unicast; null otherwise.
    pub receiver_id: Option<Uuid>,
    /// Whether it is enabled and configured to send.
    pub active: bool,
}

/// An IS-04 Sender (`sender.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sender {
    /// The common keys.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// Capabilities (optional; none defined for audio in v1.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<Map<String, Value>>,
    /// The Flow it sends, or null. Always written.
    pub flow_id: Option<Uuid>,
    /// The transport URN.
    pub transport: String,
    /// Its Device.
    pub device_id: Uuid,
    /// Where its transport file (SDP) is, or null. Always written.
    pub manifest_href: Option<String>,
    /// The Node interfaces it sends from, by name.
    pub interface_bindings: Vec<String>,
    /// What it is configured to send to.
    pub subscription: SenderSubscription,
}

/// What a Receiver is configured to receive (`subscription`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiverSubscription {
    /// The NMOS Sender it receives, when active and known; null otherwise.
    pub sender_id: Option<Uuid>,
    /// Whether it is enabled and configured to receive.
    pub active: bool,
}

/// An audio Receiver's `caps`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiverCaps {
    /// The media types it takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_types: Option<Vec<String>>,
    /// Other capabilities (BCP-004-01's, for one), kept as they were read.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// An IS-04 audio Receiver (`receiver_audio.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receiver {
    /// The common keys.
    #[serde(flatten)]
    pub core: ResourceCore,
    /// Its Device.
    pub device_id: Uuid,
    /// The transport URN it takes.
    pub transport: String,
    /// The Node interfaces it receives on, by name.
    pub interface_bindings: Vec<String>,
    /// What it is configured to receive.
    pub subscription: ReceiverSubscription,
    /// `urn:x-nmos:format:audio`.
    pub format: Format,
    /// What it takes.
    pub caps: ReceiverCaps,
}

/// The body of a Registration API `POST /resource`
/// (`registrationapi-resource-post-request.json`): the resource and its
/// type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "lowercase")]
pub enum Registration {
    /// A Node.
    Node(Node),
    /// A Device.
    Device(Device),
    /// A Source.
    Source(Source),
    /// A Flow.
    Flow(Flow),
    /// A Sender.
    Sender(Sender),
    /// A Receiver.
    Receiver(Receiver),
}

impl Registration {
    /// The registered resource's common keys.
    pub fn core(&self) -> &ResourceCore {
        match self {
            Registration::Node(r) => &r.core,
            Registration::Device(r) => &r.core,
            Registration::Source(r) => &r.core,
            Registration::Flow(r) => &r.core,
            Registration::Sender(r) => &r.core,
            Registration::Receiver(r) => &r.core,
        }
    }

    /// The resource type as the Registration API names it in its path
    /// (`nodes`, `devices`, ...), for `DELETE /resource/{type}/{id}`.
    pub fn plural(&self) -> &'static str {
        match self {
            Registration::Node(_) => "nodes",
            Registration::Device(_) => "devices",
            Registration::Source(_) => "sources",
            Registration::Flow(_) => "flows",
            Registration::Sender(_) => "senders",
            Registration::Receiver(_) => "receivers",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_and_clock_identity_forms() {
        let m: MacAddress = "02-00-00-00-00-01".parse().unwrap();
        assert_eq!(m.0, [0x02, 0, 0, 0, 0, 0x01]);
        assert_eq!(m.to_string(), "02-00-00-00-00-01");
        for bad in [
            "02-00-00-00-00-0A",
            "02:00:00:00:00:01",
            "02-00-00-00-00",
            "02-00-00-00-00-01-00",
            "2-00-00-00-00-01",
        ] {
            assert!(bad.parse::<MacAddress>().is_err(), "{bad}");
        }
        let g: ClockIdentity = "02-00-00-ff-fe-00-00-01".parse().unwrap();
        assert_eq!(g.to_string(), "02-00-00-ff-fe-00-00-01");
    }

    #[test]
    fn clocks_are_tagged_by_ref_type() {
        let c: Clock = serde_json::from_str(r#"{"name":"clk0","ref_type":"internal"}"#).unwrap();
        assert_eq!(
            c,
            Clock::Internal {
                name: "clk0".into()
            }
        );
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            serde_json::json!({"name":"clk0","ref_type":"internal"})
        );
        assert!(serde_json::from_str::<Clock>(r#"{"name":"clk0","ref_type":"gps"}"#).is_err());
    }
}
