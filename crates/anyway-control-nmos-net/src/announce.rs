// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The registry's DNS-SD advertisement by multicast DNS (IS-04 "Discovery:
//! Registered Operation"): `_nmos-register._tcp` and `_nmos-query._tcp`,
//! each with `api_proto`, `api_ver`, `api_auth` and `pri`, and the legacy
//! `_nmos-registration._tcp`, which a registry that serves v1.2 or older
//! must also be able to advertise (Nodes of those versions browse for it).
//! That name is longer than RFC 6763 section 7.2 allows, as IS-04 itself
//! notes; it is advertised as IS-04 spells it.
//!
//! Nothing here starts by itself: the program calls [`start`] when its
//! user asked for the advertisement.

use std::net::Ipv4Addr;

use anyway_control_nmos::is09;
use anyway_control_nmos::registry::VERSIONS;
use anyway_dns::driver::{InterfaceChoice, Mdns, MdnsConfig, Registration};
use anyway_dns::responder::ServiceSpec;
use anyway_dns::sd::ServiceType;
use anyway_dns::Txt;

/// The Registration API's service type.
pub const REGISTER_TYPE: &str = "_nmos-register._tcp";
/// The Registration API's legacy service type, for Nodes of v1.2 and older.
pub const LEGACY_REGISTER_TYPE: &str = "_nmos-registration._tcp";
/// The Query API's service type.
pub const QUERY_TYPE: &str = "_nmos-query._tcp";

/// The TXT records of each advertisement: plain HTTP, no authorization,
/// every served version, and the priority (0 to 99 for a live registry,
/// 100 and over for development).
pub fn txt(priority: u32) -> Vec<String> {
    let versions: Vec<String> = VERSIONS.iter().map(ToString::to_string).collect();
    vec![
        "api_proto=http".into(),
        format!("api_ver={}", versions.join(",")),
        "api_auth=false".into(),
        format!("pri={priority}"),
    ]
}

/// The TXT records of the System API's advertisement (IS-09 "Discovery:
/// Operation"): v1.0 only.
pub fn system_txt(priority: u32) -> Vec<String> {
    vec![
        "api_proto=http".into(),
        format!("api_ver={}", is09::API_VERSION),
        "api_auth=false".into(),
        format!("pri={priority}"),
    ]
}

/// The running advertisements; dropping it withdraws them.
pub struct Advertised {
    // Dropped in this order: each service's goodbye is sent while the
    // driver still runs.
    _services: Vec<Registration>,
    _mdns: Mdns,
}

/// Advertises the registry at `port` on the interface that holds
/// `interface` only (loopback when it is a loopback address), under the
/// instance name given; and, if `system`, the IS-09 System API served
/// beside it (`_nmos-system._tcp`).
pub fn start(
    interface: Ipv4Addr,
    port: u16,
    instance: &str,
    priority: u32,
    system: bool,
) -> Result<Advertised, String> {
    let mut config = MdnsConfig::default();
    config.interfaces = InterfaceChoice::Addresses(vec![interface]);
    let mdns = Mdns::start(config).map_err(|e| e.to_string())?;
    let mut services = Vec::new();
    let registry = [REGISTER_TYPE, LEGACY_REGISTER_TYPE, QUERY_TYPE].map(|k| (k, txt(priority)));
    let system = system.then(|| (is09::SERVICE_TYPE, system_txt(priority)));
    for (kind, records) in registry.into_iter().chain(system) {
        let service = ServiceType::new(kind, "local").map_err(|e| e.to_string())?;
        let mut spec = ServiceSpec::new(instance, service, port);
        spec.txt = Txt::new(records).map_err(|e| e.to_string())?;
        services.push(mdns.register(spec).map_err(|e| e.to_string())?);
    }
    Ok(Advertised {
        _services: services,
        _mdns: mdns,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_records_are_as_the_discovery_page_asks() {
        assert_eq!(
            txt(100),
            vec![
                "api_proto=http",
                "api_ver=v1.0,v1.1,v1.2,v1.3",
                "api_auth=false",
                "pri=100"
            ]
        );
        assert_eq!(
            system_txt(5),
            vec!["api_proto=http", "api_ver=v1.0", "api_auth=false", "pri=5"]
        );
    }
}
