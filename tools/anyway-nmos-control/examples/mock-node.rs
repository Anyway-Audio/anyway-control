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
use std::sync::{Arc, Mutex};

use anyway_control_nmos_net::controller::browse::{self, Door, ToRegister, NODE_TYPE};
use anyway_control_nmos_net::controller::client::Network;
use anyway_control_nmos_net::peer::{PeerFilter, Prefix};
use anyway_dns::driver::{DnsBrowseConfig, InterfaceChoice, Mdns, MdnsConfig};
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
    /// Register with a registry that is found, through this computer's DNS
    /// servers and by multicast DNS.
    #[arg(long, conflicts_with = "register")]
    find_registry: bool,
    /// Of registries at one address on two network cards the one on this card
    /// (its name, or its own address), and none that is found on another.
    #[arg(long, value_name = "CARD", requires = "find_registry")]
    card: Option<String>,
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
    let mut _found = None;
    if args.find_registry {
        // As a program does it that shows its own Node: the client asks the
        // door before each connection.
        let door = Door::default();
        let filter = PeerFilter::default();
        let may = {
            let door = door.clone();
            move |to: SocketAddr| {
                let by_filter = || !to.ip().is_loopback() && filter.admits(to.ip());
                by_filter() || door.is_named_by_dns(to.ip())
            }
        };
        let live: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
        let mdns = Mdns::start(browse::config())?;
        let to = ToRegister::start(
            &mdns,
            Some(DnsBrowseConfig::default().into()),
            &door,
            Arc::new(|_| true),
            {
                let live = Arc::clone(&live);
                move |addr| *live.lock().unwrap() == Some(addr)
            },
            u64::from(std::process::id()),
        )?;
        to.set_card(args.card.as_deref());
        let ways = Arc::new(move |to| door.way(to));
        let net = Arc::new(Network::new(Client::new(may)).with_ways(ways));
        node.register_with(to.list(), net, live);
        let to = Arc::new(to);
        let shown = Arc::clone(&to);
        std::thread::spawn(move || {
            // What a screen would show, when it changes.
            let (mut before, mut asks, mut one) = (Vec::new(), Vec::new(), Vec::new());
            loop {
                // (Nobody sits here: which one is said by --card.)
                let now: Vec<_> = (shown.choices().into_iter())
                    .map(|c| (c.addr, c.away.map(|(card, _)| card), c.there))
                    .collect();
                if now != asks {
                    println!("not registered where there is more than one: {now:?}");
                    asks = now;
                }
                let now = shown.taken_for_one();
                if now != one {
                    println!("heard on several cards and taken for one: {now:?}");
                    one = now;
                }
                let now: Vec<_> = (shown.listed().into_iter())
                    .map(|l| (l.registry.addr.addr, l.registry.not_used, l.way))
                    .collect();
                if now != before {
                    println!("registries: {now:?}");
                    before = now;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        });
        _found = Some((to, mdns));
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
