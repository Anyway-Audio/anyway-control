// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The multicast DNS engine `anyway-control` runs on, and the one rule of when it
//! may start.
//!
//! A normal build has one way to reach the network: [`start_engine`]
//! calling `ParadisoEngine::start`, unless `--no-mdns` or `ANYWAY_CONTROL_NO_MDNS`
//! says no. A build with feature `test-hooks` (the one every test of
//! `anyway-control` that runs the program uses) has none: that call is not compiled
//! in. Such a build runs on a simulated engine (`ANYWAY_CONTROL_MDNS_TEST_FAKE`)
//! or on paradiso-dns's loopback-only test driver
//! (`ANYWAY_CONTROL_MDNS_TEST_NETWORK`), and refuses otherwise.

use crate::Failure;
use anyway_control_discovery::net::{
    Engine, EngineBrowse, EngineError, EngineEvent, EngineRegistration, Interface, ParadisoBrowse,
    ParadisoEngine, ParadisoRegistration, ServiceAd, Wake,
};
use anyway_control_discovery::Transport;
use std::time::Duration;

#[cfg(feature = "test-hooks")]
use crate::fake::{Fake, FakeBrowse, FakeRegistration};

/// paradiso-dns's driver, or (feature `test-hooks`) the simulated engine.
#[derive(Clone)]
pub enum OcaEngine {
    Paradiso(ParadisoEngine),
    #[cfg(feature = "test-hooks")]
    Simulated(Fake),
}

pub enum OcaRegistration {
    Paradiso(ParadisoRegistration),
    #[cfg(feature = "test-hooks")]
    Simulated(FakeRegistration),
}

pub enum OcaBrowse {
    Paradiso(ParadisoBrowse),
    #[cfg(feature = "test-hooks")]
    Simulated(FakeBrowse),
}

impl EngineRegistration for OcaRegistration {
    fn instance(&self) -> String {
        match self {
            OcaRegistration::Paradiso(r) => r.instance(),
            #[cfg(feature = "test-hooks")]
            OcaRegistration::Simulated(r) => r.instance(),
        }
    }

    fn is_live(&self) -> bool {
        match self {
            OcaRegistration::Paradiso(r) => r.is_live(),
            #[cfg(feature = "test-hooks")]
            OcaRegistration::Simulated(r) => r.is_live(),
        }
    }

    fn wake_on_change(&mut self, wake: Wake) -> bool {
        match self {
            OcaRegistration::Paradiso(r) => r.wake_on_change(wake),
            #[cfg(feature = "test-hooks")]
            OcaRegistration::Simulated(r) => r.wake_on_change(wake),
        }
    }
}

impl EngineBrowse for OcaBrowse {
    fn recv(&mut self, wait: Duration) -> Result<Option<EngineEvent>, EngineError> {
        match self {
            OcaBrowse::Paradiso(b) => b.recv(wait),
            #[cfg(feature = "test-hooks")]
            OcaBrowse::Simulated(b) => b.recv(wait),
        }
    }
}

impl Engine for OcaEngine {
    type Registration = OcaRegistration;
    type Browse = OcaBrowse;

    fn interfaces(&self) -> Result<Vec<Interface>, EngineError> {
        match self {
            OcaEngine::Paradiso(e) => e.interfaces(),
            #[cfg(feature = "test-hooks")]
            OcaEngine::Simulated(e) => e.interfaces(),
        }
    }

    fn register(&self, ad: ServiceAd) -> Result<OcaRegistration, EngineError> {
        match self {
            OcaEngine::Paradiso(e) => e.register(ad).map(OcaRegistration::Paradiso),
            #[cfg(feature = "test-hooks")]
            OcaEngine::Simulated(e) => e.register(ad).map(OcaRegistration::Simulated),
        }
    }

    fn browse(&self, types: &[Transport]) -> Result<OcaBrowse, EngineError> {
        match self {
            OcaEngine::Paradiso(e) => e.browse(types).map(OcaBrowse::Paradiso),
            #[cfg(feature = "test-hooks")]
            OcaEngine::Simulated(e) => e.browse(types).map(OcaBrowse::Simulated),
        }
    }

    fn now(&self) -> Duration {
        match self {
            OcaEngine::Paradiso(e) => e.now(),
            #[cfg(feature = "test-hooks")]
            OcaEngine::Simulated(e) => e.now(),
        }
    }

    fn check(&self) -> Result<(), EngineError> {
        match self {
            OcaEngine::Paradiso(e) => e.check(),
            #[cfg(feature = "test-hooks")]
            OcaEngine::Simulated(e) => e.check(),
        }
    }
}

fn off(why: &str) -> Failure {
    Failure {
        code: 2,
        message: format!("multicast DNS is off ({why}): a device cannot be found by name"),
    }
}

/// The names of the environment variables [`start_engine`] reads: the
/// current one first, then the one it had under the old name of this
/// program (`oca`), still read for one release.
pub const NO_MDNS: (&str, &str) = ("ANYWAY_CONTROL_NO_MDNS", "OCA_NO_MDNS");
#[cfg(feature = "test-hooks")]
pub const TEST_FAKE: (&str, &str) = ("ANYWAY_CONTROL_MDNS_TEST_FAKE", "OCA_MDNS_TEST_FAKE");
#[cfg(feature = "test-hooks")]
pub const TEST_NETWORK: (&str, &str) =
    ("ANYWAY_CONTROL_MDNS_TEST_NETWORK", "OCA_MDNS_TEST_NETWORK");

/// The variable `names` (current, old) is set to, and the name it was
/// found under: the current name wins; the old one is read when the current
/// one is not set, with a note on stderr that it is renamed.
fn read_env(
    env: &dyn Fn(&str) -> Option<String>,
    names: (&'static str, &'static str),
) -> Option<(&'static str, String)> {
    if let Some(v) = env(names.0) {
        return Some((names.0, v));
    }
    let v = env(names.1)?;
    eprintln!(
        "anyway-control: warning: {} is renamed {}; the old name is still read",
        names.1, names.0
    );
    Some((names.1, v))
}

/// The engine, if one may start. `env` reads the environment (a
/// parameter, so that the tests can give one).
///
/// - `no_mdns` (`--no-mdns`) or `ANYWAY_CONTROL_NO_MDNS` (or its old name
///   `OCA_NO_MDNS`) set: none, exit 2.
/// - A normal build: paradiso-dns's driver on every IPv4 interface that
///   can multicast.
/// - A `test-hooks` build: `ANYWAY_CONTROL_MDNS_TEST_FAKE` (see [`simulated`]) or
///   `ANYWAY_CONTROL_MDNS_TEST_NETWORK=<group>:<port>` (each also under its
///   old name, `OCA_MDNS_TEST_FAKE`, `OCA_MDNS_TEST_NETWORK`) (paradiso-dns's
///   `Mdns::start_for_test`: loopback only, refusing 224.0.0.251 and
///   5353); else none, exit 2. It has no path to a real driver.
pub fn start_engine(
    no_mdns: bool,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<OcaEngine, Failure> {
    if no_mdns {
        return Err(off("--no-mdns"));
    }
    if let Some((name, _)) = read_env(env, NO_MDNS) {
        return Err(off(name));
    }
    #[cfg(feature = "test-hooks")]
    {
        if let Some((name, spec)) = read_env(env, TEST_FAKE) {
            return simulated(name, &spec).map(OcaEngine::Simulated);
        }
        if let Some((name, network)) = read_env(env, TEST_NETWORK) {
            return loopback(name, &network).map(OcaEngine::Paradiso);
        }
        Err(off(&format!(
            "a test-hooks build, without {} or {}",
            TEST_FAKE.0, TEST_NETWORK.0
        )))
    }
    #[cfg(not(feature = "test-hooks"))]
    {
        ParadisoEngine::start(Default::default())
            .map(OcaEngine::Paradiso)
            .map_err(|e| Failure {
                code: 2,
                message: format!("cannot start multicast DNS: {e}"),
            })
    }
}

/// The environment, as [`start_engine`] reads it.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(feature = "test-hooks")]
fn bad_hook(name: &str, text: &str) -> Failure {
    Failure {
        code: 64,
        message: format!("{name} is malformed: {}", crate::print::escape_arg(text)),
    }
}

/// paradiso-dns's test driver: loopback only, on `<group>:<port>`.
#[cfg(feature = "test-hooks")]
fn loopback(var: &str, text: &str) -> Result<ParadisoEngine, Failure> {
    use anyway_control_discovery::net::paradiso_dns::driver::{Mdns, MdnsConfig, TestNetwork};
    let bad = || bad_hook(var, text);
    let (group, port) = text.split_once(':').ok_or_else(bad)?;
    let network = TestNetwork {
        group: group.parse().map_err(|_| bad())?,
        port: port.parse().map_err(|_| bad())?,
    };
    Mdns::start_for_test(MdnsConfig::default(), network)
        .map(ParadisoEngine::new)
        .map_err(|e| Failure {
            code: 2,
            message: format!("cannot start the loopback test driver: {e}"),
        })
}

/// The simulated engine of anyway-control-discovery's tests (no sockets, its own
/// clock), its network the `_oca._tcp` services of `spec`, found 10 ms
/// after a browse starts: `instance,host,a.b.c.d,port[,interface]`,
/// separated by `;` (interface 2 when left out; 3 is the other link).
#[cfg(feature = "test-hooks")]
pub fn simulated(var: &str, spec: &str) -> Result<Fake, Failure> {
    use anyway_control_discovery::net::Resolved;
    use anyway_control_discovery::Txt;
    let bad = || bad_hook(var, spec);
    let fake = Fake::two_links();
    let txt = Txt::for_service(Transport::Tcp, None)
        .map_err(|_| bad())?
        .to_strings();
    for entry in spec.split(';').filter(|e| !e.is_empty()) {
        let fields: Vec<&str> = entry.split(',').collect();
        let (instance, host, address, port) = match fields[..] {
            [i, h, a, p] | [i, h, a, p, _] => (i, h, a, p),
            _ => return Err(bad()),
        };
        let interface = match fields.get(4) {
            Some(n) => n.parse().map_err(|_| bad())?,
            None => 2,
        };
        let address: std::net::Ipv4Addr = address.parse().map_err(|_| bad())?;
        let port = port.parse().map_err(|_| bad())?;
        fake.announce_in(
            Duration::from_millis(10),
            Resolved::new("_oca._tcp", instance, interface, host, port)
                .with_addresses(vec![address.into()])
                .with_txt(txt.clone()),
        );
    }
    Ok(fake)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    /// `--no-mdns` and `ANYWAY_CONTROL_NO_MDNS` (and its old name) start
    /// nothing, in every build.
    #[test]
    fn no_mdns_starts_nothing() {
        let f = start_engine(true, &none).err().unwrap();
        assert_eq!(f.code, 2);
        assert!(f.message.contains("--no-mdns"), "{}", f.message);
        let set = |name: &str| (name == "ANYWAY_CONTROL_NO_MDNS").then(|| "1".to_string());
        let f = start_engine(false, &set).err().unwrap();
        assert!(
            f.message.contains("ANYWAY_CONTROL_NO_MDNS"),
            "{}",
            f.message
        );
        let old = |name: &str| (name == "OCA_NO_MDNS").then(|| "1".to_string());
        let f = start_engine(false, &old).err().unwrap();
        assert!(f.message.contains("OCA_NO_MDNS"), "{}", f.message);
    }

    /// The current name is read first, and the old one when it is the only
    /// one set.
    #[test]
    fn the_current_name_wins_over_the_old_one() {
        let both = |name: &str| match name {
            "ANYWAY_CONTROL_X" => Some("new".to_string()),
            "OCA_X" => Some("old".to_string()),
            _ => None,
        };
        assert_eq!(
            read_env(&both, ("ANYWAY_CONTROL_X", "OCA_X")),
            Some(("ANYWAY_CONTROL_X", "new".to_string()))
        );
        let old_only = |name: &str| (name == "OCA_X").then(|| "old".to_string());
        assert_eq!(
            read_env(&old_only, ("ANYWAY_CONTROL_X", "OCA_X")),
            Some(("OCA_X", "old".to_string()))
        );
        assert_eq!(read_env(&none, ("ANYWAY_CONTROL_X", "OCA_X")), None);
    }

    /// The build the program's tests run has no path to a real driver:
    /// with nothing set, it refuses (and `ParadisoEngine::start` is not
    /// compiled into it at all).
    #[cfg(feature = "test-hooks")]
    #[test]
    fn a_test_hooks_build_never_starts_a_real_driver() {
        let f = start_engine(false, &none).err().unwrap();
        assert_eq!(f.code, 2);
        assert!(f.message.contains("test-hooks build"), "{}", f.message);
        // Asked for the simulated engine, that is what it gets.
        let fake = |name: &str| {
            (name == "ANYWAY_CONTROL_MDNS_TEST_FAKE")
                .then(|| "Amp 1,amp-1.local,192.0.2.10,65000".into())
        };
        assert!(matches!(
            start_engine(false, &fake),
            Ok(OcaEngine::Simulated(_))
        ));
        // The old name still works.
        let old = |name: &str| {
            (name == "OCA_MDNS_TEST_FAKE").then(|| "Amp 1,amp-1.local,192.0.2.10,65000".into())
        };
        assert!(matches!(
            start_engine(false, &old),
            Ok(OcaEngine::Simulated(_))
        ));
        let malformed = |name: &str| (name == "ANYWAY_CONTROL_MDNS_TEST_FAKE").then(|| "x".into());
        assert_eq!(start_engine(false, &malformed).err().unwrap().code, 64);
    }
}
