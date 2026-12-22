// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway-nmos-registry`: an AMWA NMOS IS-04 registry. The rules are
//! `anyway-control-nmos`'s registry, the sockets `anyway-control-nmos-net`'s;
//! this program reads the flags and says what it does.

#![forbid(unsafe_code)]

use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyway_control_nmos::api::Cors;
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::registry::{Config, Registry};
use anyway_control_nmos_net::peer::{PeerFilter, Prefix};
use anyway_control_nmos_net::registry::{serve, Options};
use clap::Parser;

/// An AMWA NMOS IS-04 registry: the Registration API and the Query API,
/// v1.0 to v1.3, with WebSocket subscriptions. Plain HTTP, no
/// authorization: anyone the listener answers can register and delete.
#[derive(Parser, Debug)]
#[command(version)]
struct Args {
    /// The address and port to listen on.
    #[arg(long, default_value = "127.0.0.1:8010")]
    listen: SocketAddr,
    /// Answer peers on this prefix (a.b.c.d/len) too, beyond loopback and
    /// the local subnets. Repeatable.
    #[arg(long, value_name = "PREFIX")]
    allow: Vec<Prefix>,
    /// Answer loopback and the --allow prefixes only, not the local subnets.
    #[arg(long)]
    no_local_subnets: bool,
    /// Let the browser page of this origin read and change the registry.
    /// Repeatable. `*` lets every page of every site do both: for a test
    /// bench only. `null` is the origin of a sandboxed or local page, and
    /// of the AMWA testing tool: any page can send it, so it too is for a
    /// test bench only.
    #[arg(long, value_name = "ORIGIN")]
    allow_origin: Vec<String>,
    /// Let every browser page read (not change) the registry.
    #[arg(long)]
    allow_any_origin_to_read: bool,
    /// A host name the registry is reached by, besides IP addresses and
    /// `localhost`. Requests to another name are refused. Repeatable.
    #[arg(long, value_name = "NAME")]
    host_name: Vec<String>,
    /// Advertise the registry by multicast DNS (_nmos-register._tcp and
    /// _nmos-query._tcp) on the interface of the --listen address.
    #[arg(long)]
    announce: bool,
    /// The priority advertised with --announce. Nodes pick the registry
    /// with the lowest number from 0 to 99, and take one of 100 or more
    /// only when they are set up for development. The default is 100:
    /// give 0 to 99 for a registry that Nodes in use are to find.
    #[arg(long, default_value_t = 100)]
    priority: u32,
    /// Print the licences of what the program holds, and stop.
    #[arg(long)]
    licences: bool,
    /// Seconds without a heartbeat after which a Node is removed.
    #[arg(long, default_value_t = 12, value_parser = clap::value_parser!(u64).range(1..=3600))]
    expiry: u64,
}

/// An instance ID for this run: name-based, from the time, the process
/// and the address (no random source is needed: it only has to differ
/// from one run to the next).
fn instance_id(listen: SocketAddr) -> Uuid {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let namespace = Uuid::new_v4(*b"anyway-registry!");
    Uuid::new_v5(
        &namespace,
        format!("{nanos}:{}:{listen}", std::process::id()).as_bytes(),
    )
}

async fn run(args: Args) -> Result<(), String> {
    if args.licences {
        println!("anyway-nmos-registry is licensed AGPL-3.0-or-later (https://www.gnu.org/licenses/agpl-3.0.html).\n");
        println!("It holds the JSON schemas of AMWA IS-04 v1.0.3, v1.1.3, v1.2.2 and v1.3.3, unchanged, under the Apache License 2.0:\n");
        println!("{}", anyway_control_nmos::registry::SCHEMAS_NOTICE);
        println!("{}", anyway_control_nmos::registry::SCHEMAS_LICENSE);
        return Ok(());
    }
    let mut config = Config::new(instance_id(args.listen));
    config.expiry = Duration::from_secs(args.expiry);
    config.default_host = args.listen.to_string();
    config.host_names = args.host_name.clone();
    let any = args.allow_origin.iter().any(|o| o == "*");
    let listed: Vec<String> = args
        .allow_origin
        .iter()
        .filter(|o| *o != "*")
        .cloned()
        .collect();
    if listed.iter().any(|o| o.eq_ignore_ascii_case("null")) {
        eprintln!("warning: --allow-origin null: any page of any site can make its requests carry this origin, and so read and change the registry; for a test bench only");
    }
    if args.announce && args.priority >= 100 {
        eprintln!("note: --priority {}: a development priority; Nodes in use pick only registries of priority 0 to 99", args.priority);
    }
    config.cors = if any {
        eprintln!("warning: --allow-origin '*': every page of every site may read and change the registry; for a test bench only");
        Cors::Any
    } else if args.allow_any_origin_to_read {
        Cors::AnyRead(listed)
    } else {
        Cors::Listed(listed)
    };
    let instance = config.instance;
    let registry = Registry::new(config)?;
    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", args.listen))?;
    let at = listener.local_addr().map_err(|e| e.to_string())?;
    let mut options = Options::default();
    options.peers = PeerFilter {
        local_subnets: !args.no_local_subnets,
        allow: args.allow.clone(),
    };
    eprintln!("NMOS registry {instance} on http://{at}/x-nmos/ (IS-04 v1.0 to v1.3; no TLS, no authorization)");
    eprintln!(
        "answering loopback{}{}",
        if args.no_local_subnets {
            ""
        } else {
            ", the local subnets"
        },
        if args.allow.is_empty() {
            String::new()
        } else {
            format!(", and {} more prefix(es)", args.allow.len())
        }
    );
    let mut _advertised = if args.announce {
        let IpAddr::V4(interface) = at.ip() else {
            return Err("--announce needs an IPv4 --listen address".into());
        };
        if interface.is_unspecified() {
            return Err(
                "--announce needs the --listen address of one interface, not 0.0.0.0".into(),
            );
        }
        let name = format!("Anyway registry {}", &instance.to_string()[..8]);
        let a =
            anyway_control_nmos_net::announce::start(interface, at.port(), &name, args.priority)?;
        eprintln!(
            "advertising \"{name}\" by multicast DNS on {interface}, priority {}",
            args.priority
        );
        Some(a)
    } else {
        None
    };
    let (_handle, serving) = serve(listener, registry, options);
    // SIGTERM (a service manager, a container) ends the program as
    // Ctrl-C does: by returning, so that the advertisement is dropped and
    // its goodbye sent.
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("cannot wait for SIGTERM: {e}"))?;
    #[cfg(unix)]
    let terminated = terminate.recv();
    #[cfg(not(unix))]
    let terminated = std::future::pending::<Option<()>>();
    tokio::select! {
        _ = serving => {}
        _ = tokio::signal::ctrl_c() => eprintln!("stopping"),
        _ = terminated => eprintln!("stopping (SIGTERM)"),
    }
    // The goodbye of each service is sent as its registration is dropped;
    // give the packets a moment to leave.
    if _advertised.take().is_some() {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(Args::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
