// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finding devices by DNS-SD (`aes70-discovery`'s network side over
//! paradiso-dns): `oca browse`, and a device argument that is a name.
//!
//! Generic over the engine, so that the tests run against the simulated
//! one of `aes70-discovery` (no sockets, simulated time); `oca` itself
//! runs on [`ParadisoEngine`], every IPv4 interface that can multicast.

use crate::device_arg::Device;
use crate::print::{escape, json_text};
use crate::{seconds, Failure};
use aes70_discovery::net::{
    find_blocking, BlockingBrowser, BrowseOptions, Engine, EngineError, FindError, FindOptions,
    Found, ParadisoEngine,
};
use aes70_discovery::{Candidate, DeviceRecord, HostChoice, Transport};
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::time::Duration;

#[derive(clap::Args)]
pub struct Browse {
    /// Print JSON: an array, one object per device.
    #[arg(long)]
    pub json: bool,
    /// Listen this many seconds.
    #[arg(long, default_value = "3", value_parser = seconds)]
    pub timeout: Duration,
}

/// The longest a name is looked for: the find's own default, or half of
/// the command's `--timeout` when that is shorter, leaving the rest for
/// the command.
pub fn find_wait(timeout: Option<Duration>) -> Duration {
    let default = FindOptions::default().timeout;
    match timeout {
        Some(t) => default.min(t / 2),
        None => default,
    }
}

/// The engine `oca` runs on: paradiso-dns's driver on every IPv4
/// interface that can multicast. With feature `test-hooks` and
/// `OCA_MDNS_TEST_NETWORK=<group>:<port>` set, a driver on loopback only,
/// on that group and port (paradiso-dns's `Mdns::start_for_test`, which
/// refuses 224.0.0.251 and 5353): for tests/discovery_loopback.rs.
///
/// `OCA_NO_MDNS` set (to anything) turns it off: exit 2 at once, nothing
/// sent. The tests set it, so that a name given by mistake never reaches
/// the machine's network; built with `test-hooks`, it is off unless
/// `OCA_MDNS_TEST_NETWORK` is set.
pub fn start_engine() -> Result<ParadisoEngine, Failure> {
    let cannot = |e: std::io::Error| Failure {
        code: 2,
        message: format!("cannot start multicast DNS: {e}"),
    };
    #[cfg(feature = "test-hooks")]
    if let Some(network) = test_network()? {
        use aes70_discovery::net::paradiso_dns::driver::{Mdns, MdnsConfig};
        return Mdns::start_for_test(MdnsConfig::default(), network)
            .map(ParadisoEngine::new)
            .map_err(cannot);
    }
    if cfg!(feature = "test-hooks") || std::env::var_os("OCA_NO_MDNS").is_some() {
        return Err(Failure {
            code: 2,
            message: "multicast DNS is turned off here (OCA_NO_MDNS, or a test-hooks build \
                      without OCA_MDNS_TEST_NETWORK): a device by name cannot be found"
                .into(),
        });
    }
    ParadisoEngine::start(Default::default()).map_err(cannot)
}

#[cfg(feature = "test-hooks")]
fn test_network() -> Result<Option<aes70_discovery::net::paradiso_dns::driver::TestNetwork>, Failure>
{
    use aes70_discovery::net::paradiso_dns::driver::TestNetwork;
    let Ok(text) = std::env::var("OCA_MDNS_TEST_NETWORK") else {
        return Ok(None);
    };
    let bad = || Failure {
        code: 64,
        message: format!(
            "OCA_MDNS_TEST_NETWORK is not <group>:<port>: {}",
            crate::print::escape_arg(&text)
        ),
    };
    let (group, port) = text.split_once(':').ok_or_else(bad)?;
    Ok(Some(TestNetwork {
        group: group.parse().map_err(|_| bad())?,
        port: port.parse().map_err(|_| bad())?,
    }))
}

/// The engine failed: exit 2.
fn engine_failed(e: &EngineError) -> Failure {
    Failure {
        code: 2,
        message: format!("cannot browse: {e}"),
    }
}

/// The devices seen within `wait` of the engine's time, as they are at
/// its end (those lost meanwhile left out), by name.
pub fn browse_blocking<E: Engine>(
    engine: &E,
    wait: Duration,
) -> Result<Vec<DeviceRecord>, Failure> {
    let mut browser =
        BlockingBrowser::start(engine, BrowseOptions::default()).map_err(|e| engine_failed(&e))?;
    let end = engine.now().saturating_add(wait);
    loop {
        let now = engine.now();
        if now >= end {
            break;
        }
        browser.next(end - now).map_err(|e| engine_failed(&e))?;
    }
    let mut devices = browser.table().devices().to_vec();
    devices.sort_by_key(|d| d.instance().to_lowercase());
    Ok(devices)
}

/// `oca browse`, on `engine`: what it prints (a note on stderr when
/// nothing was seen).
pub async fn browse<E: Engine>(engine: &E, args: &Browse) -> Result<String, Failure> {
    let engine = engine.clone();
    let wait = args.timeout;
    let devices = tokio::task::spawn_blocking(move || browse_blocking(&engine, wait))
        .await
        .map_err(|e| Failure {
            code: 2,
            message: format!("the browse ended: {e}"),
        })??;
    if devices.is_empty() {
        eprintln!(
            "oca: no AES70 device seen within {} s",
            args.timeout.as_secs_f64()
        );
    }
    Ok(if args.json {
        format!("{}\n", json_text(&browse_json(&devices), true))
    } else {
        browse_text(&devices)
    })
}

/// How a candidate is given back to `oca`: `tcp://address:port`, or
/// `ws://address:port/path`.
pub fn candidate_url(c: &Candidate) -> String {
    match c.transport {
        Transport::WebSocket => format!(
            "ws://{}:{}{}",
            c.address,
            c.port,
            c.path.as_deref().unwrap_or("/")
        ),
        _ => format!("tcp://{}:{}", c.address, c.port),
    }
}

/// The device to connect to for a candidate, named as found by `name`.
pub fn candidate_device(c: &Candidate, name: &str) -> Device {
    let device = match c.transport {
        Transport::WebSocket => Device::ws(candidate_url(c)),
        _ => Device::tcp(format!("{}:{}", c.address, c.port)),
    };
    device.found_as(name)
}

/// What a way offers, one entry per address: the URL `oca` takes for a
/// TCP or WebSocket way, else the service type and `address:port`.
fn way_lines(record: &DeviceRecord) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for way in record.ways() {
        let path = match way.transport() {
            Transport::WebSocket => match way.txt().ws_path() {
                Ok(p) => Some(p.to_string()),
                Err(_) => None,
            },
            _ => None,
        };
        let usable = match way.transport() {
            Transport::Tcp => true,
            Transport::WebSocket => path.is_some(),
            _ => false,
        };
        let host = escape(way.host()).into_owned();
        if way.addresses().is_empty() {
            out.push((
                format!(
                    "{} port {} (no address)",
                    way.transport().service_type(),
                    way.port()
                ),
                host,
            ));
            continue;
        }
        for a in way.addresses() {
            let shown = match (way.transport(), usable) {
                (Transport::Tcp, _) => format!("tcp://{a}:{}", way.port()),
                (Transport::WebSocket, true) => format!(
                    "ws://{a}:{}{}",
                    way.port(),
                    escape(path.as_deref().unwrap_or("/"))
                ),
                (Transport::WebSocket, false) => {
                    format!("_ocaws._tcp {a}:{} (bad path)", way.port())
                }
                (t, _) => format!("{} {a}:{} (not used by oca)", t.service_type(), way.port()),
            };
            out.push((shown, host.clone()));
        }
    }
    out
}

/// One device per paragraph: its name, quoted and escaped as `tree`
/// quotes labels, then each way, indented, with its host:
///
/// ```text
/// "Virtual Amp"
///   tcp://192.0.2.10:65000  amp-1.local
/// ```
pub fn browse_text(devices: &[DeviceRecord]) -> String {
    let mut out = String::new();
    for d in devices {
        let _ = writeln!(out, "\"{}\"", escape(d.instance()).replace('"', "\\\""));
        for (way, host) in way_lines(d) {
            let _ = writeln!(out, "  {way}  {host}");
        }
    }
    out
}

/// `[{instance, device, ways: [{type, host, interface, port, addresses,
/// path}]}]`: `device` is what `oca` would connect to by this name (the
/// best way, as `tcp://...` or `ws://...`), null when hosts differ or
/// nothing can be used; `path` is null but for WebSocket.
pub fn browse_json(devices: &[DeviceRecord]) -> Value {
    Value::Array(
        devices
            .iter()
            .map(|d| {
                let ways: Vec<Value> = d
                    .ways()
                    .iter()
                    .map(|w| {
                        let path = match w.transport() {
                            Transport::WebSocket => w.txt().ws_path().ok().map(str::to_string),
                            _ => None,
                        };
                        json!({
                            "type": w.transport().service_type(),
                            "host": w.host(),
                            "interface": w.interface(),
                            "port": w.port(),
                            "addresses": w.addresses().iter().map(|a| a.to_string()).collect::<Vec<_>>(),
                            "path": path,
                        })
                    })
                    .collect();
                json!({
                    "instance": d.instance(),
                    "device": d.pick().ok().map(|c| candidate_url(&c)),
                    "ways": ways,
                })
            })
            .collect(),
    )
}

/// The device named `name`, found within `wait` of the engine's time.
///
/// # Errors
///
/// Exit 2, the candidates listed: no device of that name (the names seen
/// listed), several hosts claiming it (each host with its addresses, to
/// give one of them instead), nothing usable, or the engine failed.
pub fn find_device<E: Engine>(engine: &E, name: &str, wait: Duration) -> Result<Found, Failure> {
    let mut options = FindOptions::default();
    options.timeout = wait;
    find_blocking(engine, name, &options).map_err(|e| find_failure(name, wait, &e))
}

/// [`find_device`] on a blocking thread, the device to connect to with
/// it.
pub async fn resolve<E: Engine>(
    engine: &E,
    name: &str,
    wait: Duration,
) -> Result<(Found, Device), Failure> {
    let engine = engine.clone();
    let looked_for = name.to_string();
    let found = tokio::task::spawn_blocking(move || find_device(&engine, &looked_for, wait))
        .await
        .map_err(|e| Failure {
            code: 2,
            message: format!("the search ended: {e}"),
        })??;
    let device = candidate_device(&found.candidate, name);
    Ok((found, device))
}

fn quoted(s: &str) -> String {
    format!("\"{}\"", escape(s).replace('"', "\\\""))
}

fn host_line(h: &HostChoice) -> String {
    let ways: Vec<String> = h.candidates.iter().map(candidate_url).collect();
    let ways = if ways.is_empty() {
        "(no usable way)".to_string()
    } else {
        ways.join(" ")
    };
    format!("  {}  {ways}", escape(&h.host))
}

/// Why a name was not found: exit 2, the candidates listed, one per line.
pub fn find_failure(name: &str, wait: Duration, e: &FindError) -> Failure {
    let name = quoted(name);
    let secs = wait.as_secs_f64();
    let message = match e {
        FindError::NotFound { seen } if seen.is_empty() => {
            format!("no device named {name} within {secs} s; no AES70 device seen")
        }
        FindError::NotFound { seen } => {
            let mut m = format!(
                "no device named {name} within {secs} s; seen ({}):",
                seen.len()
            );
            let mut seen: Vec<&String> = seen.iter().collect();
            seen.sort_by_key(|s| s.to_lowercase());
            for s in seen {
                let _ = write!(m, "\n  {}", quoted(s));
            }
            m
        }
        FindError::Ambiguous(hosts) => {
            let mut m = format!(
                "{} hosts claim the name {name}; give one of their addresses instead:",
                hosts.len()
            );
            for h in hosts {
                let _ = write!(m, "\n{}", host_line(h));
            }
            m
        }
        FindError::NoWay(n) => format!(
            "{name} was found, but offers no way oca can use: {}",
            aes70_discovery::PickError::NoWay(n.clone())
        ),
        FindError::Engine(e) => format!("cannot look for {name}: {e}"),
        other => format!("cannot find {name}: {other}"),
    };
    Failure { code: 2, message }
}

#[cfg(test)]
#[path = "discover_tests.rs"]
mod tests;
