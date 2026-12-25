// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway-nmos-registry`: an AMWA NMOS IS-04 registry. The rules are
//! `anyway-control-nmos`'s registry, the sockets `anyway-control-nmos-net`'s;
//! this program reads the flags and says what it does.

#![forbid(unsafe_code)]

mod output;

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyway_control_nmos::api::Cors;
use anyway_control_nmos::id::Uuid;
use anyway_control_nmos::is09::Global;
use anyway_control_nmos::registry::{Config, Registry};
use anyway_control_nmos::TaiTime;
use anyway_control_nmos_net::peer::{PeerFilter, Prefix};
use anyway_control_nmos_net::registry::{serve, Options};
use anyway_control_nmos_net::TAI_OFFSET_SECS;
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
    /// Serve an IS-09 System API too: the system's parameters, from this
    /// JSON file (the `global` resource of IS-09: `id`, `label`, `is04`,
    /// `ptp`...). Its `id` is the system's own UUID, made once and kept.
    /// With no `version` in it, the time the file was last changed is used.
    #[arg(long, value_name = "FILE")]
    system: Option<PathBuf>,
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

/// The global resource of `--system`. What the file may leave out is
/// filled: `version` from the time the file was last changed, `description`
/// and `tags` empty.
fn read_system(path: &Path) -> Result<Global, String> {
    let fail = |e: String| format!("--system {}: {e}", path.display());
    let text = std::fs::read(path).map_err(|e| fail(e.to_string()))?;
    let changed = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    system_from(&text, changed).map_err(fail)
}

fn system_from(text: &[u8], changed: Duration) -> Result<Global, String> {
    let mut v: serde_json::Value = serde_json::from_slice(text).map_err(|e| e.to_string())?;
    let o = v.as_object_mut().ok_or("not a JSON object")?;
    if !o.contains_key("id") {
        return Err("it has no id: give the system a UUID, made once and kept".into());
    }
    let tai = TaiTime::from_duration(changed + Duration::from_secs(TAI_OFFSET_SECS));
    o.entry("version").or_insert_with(|| tai.to_string().into());
    o.entry("description").or_insert_with(|| "".into());
    o.entry("tags").or_insert_with(|| serde_json::json!({}));
    Global::from_json(v.to_string().as_bytes())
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
    config.system = args.system.as_deref().map(read_system).transpose()?;
    if let Some(g) = &config.system {
        eprintln!(
            "serving an IS-09 System API: system {} (\"{}\"), PTP domain {}, a heartbeat every {} s",
            g.core.id, g.core.label, g.ptp.domain_number, g.is04.heartbeat_interval
        );
        if u64::from(g.is04.heartbeat_interval) * 2 > args.expiry {
            eprintln!(
                "warning: Nodes are told to send a heartbeat every {} s and are removed after {} s without one (--expiry): one lost heartbeat may remove a Node",
                g.is04.heartbeat_interval, args.expiry
            );
        }
    }
    let system = config.system.is_some();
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
        let a = anyway_control_nmos_net::announce::start(
            interface,
            at.port(),
            &name,
            args.priority,
            system,
        )?;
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
    output::end_when_output_cannot_be_written("anyway-nmos-registry");
    match run(Args::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_file_says_who_it_is_and_the_rest_is_filled() {
        let text = br#"{"id": "3b8be755-08ff-452b-b217-c9151eb21193", "label": "Plant",
            "is04": {"heartbeat_interval": 5},
            "ptp": {"announce_receipt_timeout": 3, "domain_number": 127}}"#;
        let g = system_from(text, Duration::from_secs(1_000)).unwrap();
        assert_eq!(g.core.version.to_string(), "1037:0");
        let given = String::from_utf8(text.to_vec()).unwrap();
        let given = given.replacen('{', r#"{"version": "7:0","#, 1);
        let g = system_from(given.as_bytes(), Duration::from_secs(1_000)).unwrap();
        assert_eq!(g.core.version.to_string(), "7:0");
        for bad in [
            "[]",
            "{}",
            r#"{"id": "x"}"#,
            &given.replace(": 127", ": 128"),
        ] {
            assert!(
                system_from(bad.as_bytes(), Duration::ZERO).is_err(),
                "{bad}"
            );
        }
    }
}
