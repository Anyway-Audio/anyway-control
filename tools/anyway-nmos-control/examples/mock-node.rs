// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A made-up NMOS device, for trying a controller where there is none: it
//! takes connections and plays nothing.
//!
//! ```text
//! mock-node 192.0.2.10:3212 "Stagebox" --receivers 2 --sender --register 192.0.2.5:8010
//! ```
//!
//! `--announce` announces it by multicast DNS (`_nmos-node._tcp`) on the
//! interface of its address; without that flag no multicast DNS is started.

#[path = "../tests/mock/mod.rs"]
mod mock;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use anyway_control_nmos_net::controller::browse::NODE_TYPE;
use anyway_control_nmos_net::controller::client::Network;
use anyway_control_nmos_net::peer::Prefix;
use anyway_dns::driver::{InterfaceChoice, Mdns, MdnsConfig};
use anyway_dns::responder::ServiceSpec;
use anyway_dns::sd::ServiceType;
use anyway_dns::Txt;
use anyway_http::client::Client;
use clap::Parser;

#[derive(Parser)]
struct Args {
    /// Where it listens.
    listen: SocketAddr,
    /// Its name.
    name: String,
    /// How many receivers it has.
    #[arg(long, default_value_t = 1)]
    receivers: u8,
    /// It has a sender.
    #[arg(long)]
    sender: bool,
    /// It refuses every change.
    #[arg(long)]
    refuses: bool,
    /// Taken off, it goes on showing the file and the group it had.
    #[arg(long)]
    sticky: bool,
    /// Answer callers in this prefix too, beyond the local subnets.
    #[arg(long, value_name = "PREFIX")]
    allow: Vec<Prefix>,
    /// Register with the Registration API there.
    #[arg(long, value_name = "ADDRESS:PORT")]
    register: Option<SocketAddr>,
    /// Announce it by multicast DNS.
    #[arg(long)]
    announce: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    let node = mock::Node::start(
        listener,
        &mock::Kind {
            name: args.name.clone(),
            receivers: args.receivers,
            sender: args.sender,
            refuses: args.refuses,
            sticky: args.sticky,
            allow: args.allow.clone(),
        },
    );
    if let Some(registry) = args.register {
        let client = Client::new(move |to| to == registry)
            .with_loopback()
            .with_own_addresses();
        node.register(registry, Arc::new(Network::new(client)));
    }
    let mut _announced = None;
    if args.announce {
        let IpAddr::V4(interface) = node.at.ip() else {
            return Err("--announce needs an IPv4 address".into());
        };
        let mut config = MdnsConfig::default();
        config.interfaces = InterfaceChoice::Addresses(vec![interface]);
        let mdns = Mdns::start(config)?;
        let service = ServiceType::new(NODE_TYPE, "local")?;
        let mut spec = ServiceSpec::new(args.name.as_str(), service, node.at.port());
        spec.txt = Txt::new(["api_proto=http", "api_ver=v1.3", "api_auth=false"])?;
        _announced = Some((mdns.register(spec)?, mdns));
    }
    println!("{} on {}", args.name, node.at);
    tokio::signal::ctrl_c().await?;
    Ok(())
}
