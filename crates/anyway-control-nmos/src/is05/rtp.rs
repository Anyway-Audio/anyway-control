// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! RTP transport parameters, one leg each (`sender_transport_params_rtp.json`
//! and `receiver_transport_params_rtp.json`, the same in IS-05 v1.1 and
//! v1.2).
//!
//! Every key is optional in a leg: a key that is absent is a parameter
//! the resource does not have (in `/staged` and `/active`) or does not
//! change (in a `PATCH`). Keys beginning `ext_` are kept in `ext`.

use core::fmt;
use core::str::FromStr;
use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::NmosError;

/// An IP address, or `auto` for the resource to pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IpOrAuto {
    /// `auto`.
    Auto,
    /// An address.
    Ip(IpAddr),
}

impl fmt::Display for IpOrAuto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IpOrAuto::Auto => f.write_str("auto"),
            IpOrAuto::Ip(a) => a.fmt(f),
        }
    }
}

impl FromStr for IpOrAuto {
    type Err = std::net::AddrParseError;
    fn from_str(s: &str) -> Result<IpOrAuto, Self::Err> {
        if s == "auto" {
            Ok(IpOrAuto::Auto)
        } else {
            s.parse().map(IpOrAuto::Ip)
        }
    }
}

impl Serialize for IpOrAuto {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for IpOrAuto {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<IpOrAuto, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        s.parse().map_err(de::Error::custom)
    }
}

/// A port number, or `auto` (the schema's default for each port).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PortOrAuto {
    /// `auto`.
    Auto,
    /// A port, 0 to 65535 (destination ports: 1 to 65535).
    Port(u16),
}

impl Serialize for PortOrAuto {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            PortOrAuto::Auto => s.serialize_str("auto"),
            PortOrAuto::Port(p) => s.serialize_u16(*p),
        }
    }
}

impl<'de> Deserialize<'de> for PortOrAuto {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<PortOrAuto, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = PortOrAuto;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a port number 0 to 65535 or \"auto\"")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<PortOrAuto, E> {
                u16::try_from(v)
                    .map(PortOrAuto::Port)
                    .map_err(|_| E::custom("port above 65535"))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<PortOrAuto, E> {
                u64::try_from(v)
                    .map_err(|_| E::custom("negative port"))
                    .and_then(|v| self.visit_u64(v))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<PortOrAuto, E> {
                // JSON Schema's "integer" accepts 5004.0.
                if v.fract() == 0.0 && (0.0..=65535.0).contains(&v) {
                    Ok(PortOrAuto::Port(v as u16))
                } else {
                    Err(E::custom("not a port number"))
                }
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<PortOrAuto, E> {
                if v == "auto" {
                    Ok(PortOrAuto::Auto)
                } else {
                    Err(E::custom("a port string other than \"auto\""))
                }
            }
        }
        d.deserialize_any(V)
    }
}

/// `fec_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum FecType {
    /// `XOR`.
    #[serde(rename = "XOR")]
    Xor,
    /// `Reed-Solomon`.
    #[serde(rename = "Reed-Solomon")]
    ReedSolomon,
}
crate::serde_util::text_only!(FecType { "XOR" => Xor, "Reed-Solomon" => ReedSolomon });

/// `fec_mode` of a Receiver (`auto` allowed) or a Sender (not).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum FecMode {
    /// `auto` (Receivers only): the highest number of dimensions available.
    #[serde(rename = "auto")]
    Auto,
    /// `1D`.
    #[serde(rename = "1D")]
    OneD,
    /// `2D`.
    #[serde(rename = "2D")]
    TwoD,
}
crate::serde_util::text_only!(FecMode { "auto" => Auto, "1D" => OneD, "2D" => TwoD });

/// One leg of a Sender's RTP transport parameters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SenderLeg {
    /// The interface address it sends from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ip: Option<IpOrAuto>,
    /// The address it sends to (a multicast group, or a unicast host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_ip: Option<IpOrAuto>,
    /// The RTP source port (`auto`: 5004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_port: Option<PortOrAuto>,
    /// The RTP destination port (`auto`: 5004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_port: Option<PortOrAuto>,
    /// FEC on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_enabled: Option<bool>,
    /// The FEC destination (`auto`: `destination_ip`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_destination_ip: Option<IpOrAuto>,
    /// The FEC kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_type: Option<FecType>,
    /// FEC in one or two dimensions (`auto` is refused for a Sender).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_mode: Option<FecMode>,
    /// FEC block width in packets, 4 to 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_block_width: Option<u16>,
    /// FEC block height in packets, 4 to 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_block_height: Option<u16>,
    /// Column FEC destination port (`auto`: RTP destination port + 2).
    #[serde(
        default,
        rename = "fec1D_destination_port",
        skip_serializing_if = "Option::is_none"
    )]
    pub fec1d_destination_port: Option<PortOrAuto>,
    /// Row FEC destination port (`auto`: RTP destination port + 4).
    #[serde(
        default,
        rename = "fec2D_destination_port",
        skip_serializing_if = "Option::is_none"
    )]
    pub fec2d_destination_port: Option<PortOrAuto>,
    /// Column FEC source port (`auto`: RTP source port + 2).
    #[serde(
        default,
        rename = "fec1D_source_port",
        skip_serializing_if = "Option::is_none"
    )]
    pub fec1d_source_port: Option<PortOrAuto>,
    /// Row FEC source port (`auto`: RTP source port + 4).
    #[serde(
        default,
        rename = "fec2D_source_port",
        skip_serializing_if = "Option::is_none"
    )]
    pub fec2d_source_port: Option<PortOrAuto>,
    /// RTCP on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtcp_enabled: Option<bool>,
    /// The RTCP destination (`auto`: `destination_ip`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtcp_destination_ip: Option<IpOrAuto>,
    /// The RTCP destination port (`auto`: RTP destination port + 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtcp_destination_port: Option<PortOrAuto>,
    /// The RTCP source port (`auto`: RTP source port + 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtcp_source_port: Option<PortOrAuto>,
    /// Whether this leg sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtp_enabled: Option<bool>,
    /// Externally defined parameters (`ext_...`): strings, numbers,
    /// booleans or null.
    #[serde(flatten)]
    pub ext: BTreeMap<String, Value>,
}
crate::serde_util::object_only!(SenderLeg);

/// One leg of a Receiver's RTP transport parameters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct ReceiverLeg {
    /// The source filter (source-specific multicast) or the unicast
    /// source; null for any source. Absent, null or an address.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::serde_util::absent_or_null"
    )]
    pub source_ip: Option<Option<IpAddr>>,
    /// The multicast group; null when not configured or in unicast.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::serde_util::absent_or_null"
    )]
    pub multicast_ip: Option<Option<IpAddr>>,
    /// The interface address it receives on (`auto`: its own choice).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_ip: Option<IpOrAuto>,
    /// The RTP destination port (`auto`: 5004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_port: Option<PortOrAuto>,
    /// FEC on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_enabled: Option<bool>,
    /// The FEC destination (`auto`: the group, or the interface in unicast).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_destination_ip: Option<IpOrAuto>,
    /// FEC dimensions (`auto`: the highest available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fec_mode: Option<FecMode>,
    /// Column FEC destination port (`auto`: RTP destination port + 2).
    #[serde(
        default,
        rename = "fec1D_destination_port",
        skip_serializing_if = "Option::is_none"
    )]
    pub fec1d_destination_port: Option<PortOrAuto>,
    /// Row FEC destination port (`auto`: RTP destination port + 4).
    #[serde(
        default,
        rename = "fec2D_destination_port",
        skip_serializing_if = "Option::is_none"
    )]
    pub fec2d_destination_port: Option<PortOrAuto>,
    /// The RTCP destination (`auto`: the group, or the interface in unicast).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtcp_destination_ip: Option<IpOrAuto>,
    /// RTCP on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtcp_enabled: Option<bool>,
    /// The RTCP destination port (`auto`: RTP destination port + 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtcp_destination_port: Option<PortOrAuto>,
    /// Whether this leg receives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtp_enabled: Option<bool>,
    /// Externally defined parameters (`ext_...`).
    #[serde(flatten)]
    pub ext: BTreeMap<String, Value>,
}
crate::serde_util::object_only!(ReceiverLeg);

/// A leg of either side: what staging needs of it. Sealed: implemented
/// by [`SenderLeg`] and [`ReceiverLeg`] only.
pub trait Leg:
    super::sealed::Sealed + Clone + Default + Serialize + for<'de> Deserialize<'de>
{
    /// Sets every key present in `patch`, leaving the others.
    fn merge(&mut self, patch: &Self);
    /// The schema's rules the types alone do not hold: port ranges, FEC
    /// block sizes, `auto` where the schema refuses it, `ext_` keys and
    /// their value types.
    fn check(&self) -> Result<(), NmosError>;
}

macro_rules! merge_fields {
    ($dst:ident, $src:ident, $($f:ident),*) => {
        $( if $src.$f.is_some() { $dst.$f = $src.$f.clone(); } )*
        for (k, v) in &$src.ext {
            $dst.ext.insert(k.clone(), v.clone());
        }
    };
}

fn check_ext(ext: &BTreeMap<String, Value>) -> Result<(), NmosError> {
    for (k, v) in ext {
        let name_ok = k.strip_prefix("ext_").is_some_and(|rest| {
            !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
        if !name_ok {
            return Err(NmosError::bad_request(format!(
                "unknown transport parameter {k}"
            )));
        }
        if v.is_array() || v.is_object() {
            return Err(NmosError::bad_request(format!(
                "{k}: a transport parameter is a string, number, boolean or null"
            )));
        }
    }
    Ok(())
}

fn check_dest_port(name: &str, p: Option<PortOrAuto>) -> Result<(), NmosError> {
    if p == Some(PortOrAuto::Port(0)) {
        return Err(NmosError::bad_request(format!(
            "{name}: a destination port is 1 to 65535"
        )));
    }
    Ok(())
}

fn check_block(name: &str, v: Option<u16>) -> Result<(), NmosError> {
    match v {
        Some(n) if !(4..=200).contains(&n) => {
            Err(NmosError::bad_request(format!("{name}: 4 to 200")))
        }
        _ => Ok(()),
    }
}

impl super::sealed::Sealed for SenderLeg {}
impl super::sealed::Sealed for ReceiverLeg {}

impl Leg for SenderLeg {
    fn merge(&mut self, p: &SenderLeg) {
        merge_fields!(
            self,
            p,
            source_ip,
            destination_ip,
            source_port,
            destination_port,
            fec_enabled,
            fec_destination_ip,
            fec_type,
            fec_mode,
            fec_block_width,
            fec_block_height,
            fec1d_destination_port,
            fec2d_destination_port,
            fec1d_source_port,
            fec2d_source_port,
            rtcp_enabled,
            rtcp_destination_ip,
            rtcp_destination_port,
            rtcp_source_port,
            rtp_enabled
        );
    }

    fn check(&self) -> Result<(), NmosError> {
        check_dest_port("destination_port", self.destination_port)?;
        check_dest_port("fec1D_destination_port", self.fec1d_destination_port)?;
        check_dest_port("fec2D_destination_port", self.fec2d_destination_port)?;
        check_dest_port("rtcp_destination_port", self.rtcp_destination_port)?;
        check_block("fec_block_width", self.fec_block_width)?;
        check_block("fec_block_height", self.fec_block_height)?;
        if self.fec_mode == Some(FecMode::Auto) {
            return Err(NmosError::bad_request("fec_mode: a Sender's is 1D or 2D"));
        }
        check_ext(&self.ext)
    }
}

impl Leg for ReceiverLeg {
    fn merge(&mut self, p: &ReceiverLeg) {
        merge_fields!(
            self,
            p,
            source_ip,
            multicast_ip,
            interface_ip,
            destination_port,
            fec_enabled,
            fec_destination_ip,
            fec_mode,
            fec1d_destination_port,
            fec2d_destination_port,
            rtcp_destination_ip,
            rtcp_enabled,
            rtcp_destination_port,
            rtp_enabled
        );
    }

    fn check(&self) -> Result<(), NmosError> {
        check_dest_port("destination_port", self.destination_port)?;
        check_dest_port("fec1D_destination_port", self.fec1d_destination_port)?;
        check_dest_port("fec2D_destination_port", self.fec2d_destination_port)?;
        check_dest_port("rtcp_destination_port", self.rtcp_destination_port)?;
        check_ext(&self.ext)
    }
}

/// The leg as a JSON object, keys as the schema spells them.
pub(crate) fn leg_map<L: Leg>(leg: &L) -> Map<String, Value> {
    match serde_json::to_value(leg) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// What `auto` resolves to that the schemas leave to the resource: the
/// addresses. Ports follow the schemas' defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SenderAuto {
    /// `source_ip` `auto`: the interface the Sender sends from.
    pub source_ip: IpAddr,
    /// `destination_ip` `auto`: the address the Sender picks (its group).
    pub destination_ip: IpAddr,
}

/// What `auto` resolves to for a Receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverAuto {
    /// `interface_ip` `auto`: the interface the Receiver picks.
    pub interface_ip: IpAddr,
    /// `fec_mode` `auto`: the highest it takes.
    pub fec_mode: FecMode,
}

/// A port `auto` resolves past 65535 (a port near the top plus the
/// schema's offset).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unresolved(pub &'static str);

impl fmt::Display for Unresolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: auto resolves beyond port 65535", self.0)
    }
}

impl std::error::Error for Unresolved {}

fn ip(v: Option<IpOrAuto>, auto: IpAddr) -> Option<IpOrAuto> {
    v.map(|v| match v {
        IpOrAuto::Auto => IpOrAuto::Ip(auto),
        x => x,
    })
}

fn port(
    name: &'static str,
    v: Option<PortOrAuto>,
    base: Option<PortOrAuto>,
    offset: u16,
) -> Result<Option<PortOrAuto>, Unresolved> {
    match v {
        Some(PortOrAuto::Auto) => {
            let base = match base {
                Some(PortOrAuto::Port(b)) => b,
                _ => 5004,
            };
            base.checked_add(offset)
                .map(|p| Some(PortOrAuto::Port(p)))
                .ok_or(Unresolved(name))
        }
        x => Ok(x),
    }
}

impl SenderLeg {
    /// Every `auto` resolved, as `/active` must show it: addresses from
    /// `auto`, ports by the schema's defaults (RTP 5004; RTCP the RTP port
    /// plus 1; FEC plus 2 and 4), FEC and RTCP addresses from the resolved
    /// `destination_ip`.
    pub fn resolve(&self, auto: &SenderAuto) -> Result<SenderLeg, Unresolved> {
        let mut r = self.clone();
        r.source_ip = ip(self.source_ip, auto.source_ip);
        r.destination_ip = ip(self.destination_ip, auto.destination_ip);
        let dest = match r.destination_ip {
            Some(IpOrAuto::Ip(a)) => a,
            _ => auto.destination_ip,
        };
        r.fec_destination_ip = ip(self.fec_destination_ip, dest);
        r.rtcp_destination_ip = ip(self.rtcp_destination_ip, dest);
        r.source_port = port("source_port", self.source_port, None, 0)?;
        r.destination_port = port("destination_port", self.destination_port, None, 0)?;
        r.fec1d_destination_port = port(
            "fec1D_destination_port",
            self.fec1d_destination_port,
            r.destination_port,
            2,
        )?;
        r.fec2d_destination_port = port(
            "fec2D_destination_port",
            self.fec2d_destination_port,
            r.destination_port,
            4,
        )?;
        r.fec1d_source_port = port(
            "fec1D_source_port",
            self.fec1d_source_port,
            r.source_port,
            2,
        )?;
        r.fec2d_source_port = port(
            "fec2D_source_port",
            self.fec2d_source_port,
            r.source_port,
            4,
        )?;
        r.rtcp_destination_port = port(
            "rtcp_destination_port",
            self.rtcp_destination_port,
            r.destination_port,
            1,
        )?;
        r.rtcp_source_port = port("rtcp_source_port", self.rtcp_source_port, r.source_port, 1)?;
        Ok(r)
    }
}

impl ReceiverLeg {
    /// Every `auto` resolved: the interface from `auto`, ports by the
    /// schema's defaults, FEC and RTCP addresses the group in multicast
    /// (a `multicast_ip` set) or the resolved interface otherwise.
    pub fn resolve(&self, auto: &ReceiverAuto) -> Result<ReceiverLeg, Unresolved> {
        let mut r = self.clone();
        r.interface_ip = ip(self.interface_ip, auto.interface_ip);
        let iface = match r.interface_ip {
            Some(IpOrAuto::Ip(a)) => a,
            _ => auto.interface_ip,
        };
        let to = match self.multicast_ip {
            Some(Some(g)) => g,
            _ => iface,
        };
        r.fec_destination_ip = ip(self.fec_destination_ip, to);
        r.rtcp_destination_ip = ip(self.rtcp_destination_ip, to);
        if r.fec_mode == Some(FecMode::Auto) {
            r.fec_mode = Some(auto.fec_mode);
        }
        r.destination_port = port("destination_port", self.destination_port, None, 0)?;
        r.fec1d_destination_port = port(
            "fec1D_destination_port",
            self.fec1d_destination_port,
            r.destination_port,
            2,
        )?;
        r.fec2d_destination_port = port(
            "fec2D_destination_port",
            self.fec2d_destination_port,
            r.destination_port,
            4,
        )?;
        r.rtcp_destination_port = port(
            "rtcp_destination_port",
            self.rtcp_destination_port,
            r.destination_port,
            1,
        )?;
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ports_and_addresses_read_as_the_schema_writes_them() {
        let l: SenderLeg = serde_json::from_value(json!({
            "source_ip": "auto", "destination_ip": "232.105.26.177",
            "source_port": "auto", "destination_port": 5000, "rtp_enabled": true
        }))
        .unwrap();
        assert_eq!(l.source_ip, Some(IpOrAuto::Auto));
        assert_eq!(l.destination_port, Some(PortOrAuto::Port(5000)));
        assert_eq!(l.source_port, Some(PortOrAuto::Auto));
        for bad in [
            json!({"destination_port": 65536}),
            json!({"destination_port": -1}),
            json!({"destination_port": "5004"}),
            json!({"source_ip": "host.example"}),
        ] {
            assert!(
                serde_json::from_value::<SenderLeg>(bad.clone()).is_err(),
                "{bad}"
            );
        }
        let zero: SenderLeg = serde_json::from_value(json!({"destination_port": 0})).unwrap();
        assert!(zero.check().is_err());
        let zero: SenderLeg = serde_json::from_value(json!({"source_port": 0})).unwrap();
        assert!(zero.check().is_ok());
    }

    #[test]
    fn receiver_keys_tell_absent_from_null() {
        let l: ReceiverLeg = serde_json::from_value(json!({"source_ip": null})).unwrap();
        assert_eq!(l.source_ip, Some(None));
        assert_eq!(l.multicast_ip, None);
        assert_eq!(
            serde_json::to_value(&l).unwrap(),
            json!({"source_ip": null})
        );
    }

    #[test]
    fn ext_keys() {
        let ok: ReceiverLeg = serde_json::from_value(json!({"ext_foo_1": 3})).unwrap();
        assert!(ok.check().is_ok());
        for bad in [
            json!({"fec_type": "XOR"}),
            json!({"ext_": 1}),
            json!({"ext_x": [1]}),
            json!({"bogus": true}),
        ] {
            let l: ReceiverLeg = serde_json::from_value(bad.clone()).unwrap();
            assert!(l.check().is_err(), "{bad}");
        }
    }

    #[test]
    fn merge_sets_only_what_is_present() {
        let mut a: ReceiverLeg = serde_json::from_value(
            json!({"multicast_ip": "232.0.0.1", "destination_port": 5004, "rtp_enabled": true}),
        )
        .unwrap();
        let p: ReceiverLeg =
            serde_json::from_value(json!({"multicast_ip": null, "rtp_enabled": false})).unwrap();
        a.merge(&p);
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            json!({"multicast_ip": null, "destination_port": 5004, "rtp_enabled": false})
        );
    }

    #[test]
    fn auto_resolves_by_the_schema_defaults() {
        let l: SenderLeg = serde_json::from_value(json!({
            "source_ip": "auto", "destination_ip": "auto", "source_port": "auto", "destination_port": 5010,
            "rtcp_destination_ip": "auto", "rtcp_destination_port": "auto", "rtcp_source_port": "auto",
            "fec1D_destination_port": "auto", "fec2D_source_port": "auto", "rtp_enabled": true
        }))
        .unwrap();
        let auto = SenderAuto {
            source_ip: "192.0.2.10".parse().unwrap(),
            destination_ip: "239.69.1.2".parse().unwrap(),
        };
        let r = l.resolve(&auto).unwrap();
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({
                "source_ip": "192.0.2.10", "destination_ip": "239.69.1.2", "source_port": 5004, "destination_port": 5010,
                "rtcp_destination_ip": "239.69.1.2", "rtcp_destination_port": 5011, "rtcp_source_port": 5005,
                "fec1D_destination_port": 5012, "fec2D_source_port": 5008, "rtp_enabled": true
            })
        );
        let high: SenderLeg = serde_json::from_value(
            json!({"destination_port": 65535, "rtcp_destination_port": "auto"}),
        )
        .unwrap();
        assert_eq!(
            high.resolve(&auto),
            Err(Unresolved("rtcp_destination_port"))
        );

        let rl: ReceiverLeg = serde_json::from_value(json!({
            "interface_ip": "auto", "multicast_ip": null, "destination_port": "auto", "rtcp_destination_ip": "auto", "fec_mode": "auto"
        }))
        .unwrap();
        let rauto = ReceiverAuto {
            interface_ip: "192.0.2.20".parse().unwrap(),
            fec_mode: FecMode::OneD,
        };
        assert_eq!(
            serde_json::to_value(rl.resolve(&rauto).unwrap()).unwrap(),
            json!({
                "interface_ip": "192.0.2.20", "multicast_ip": null, "destination_port": 5004, "rtcp_destination_ip": "192.0.2.20", "fec_mode": "1D"
            })
        );
    }
}
