// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The one way the tests run the `oca` program: every spawn goes through
//! [`oca_command`] (scripts/check.sh fails if the program's path appears
//! anywhere else).
//!
//! Two layers keep multicast DNS off this machine's network:
//! - these tests are built only with feature `test-hooks`
//!   (`required-features` in Cargo.toml), and that build of `oca` has no
//!   path to a real driver at all (src/engine.rs);
//! - [`oca_command`] also sets `OCA_NO_MDNS`.
//!
//! [`on_simulated_network`] and [`on_loopback`] turn the second layer off
//! for one command, for the simulated engine or paradiso-dns's
//! loopback-only test driver.

#![allow(dead_code)]

use std::net::Ipv4Addr;
use std::process::Command;

/// `oca`, multicast DNS off; no test hook set.
pub fn oca_command() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_oca"));
    c.env("OCA_NO_MDNS", "1")
        .env_remove("OCA_MDNS_TEST_FAKE")
        .env_remove("OCA_MDNS_TEST_NETWORK");
    c
}

/// `oca` on the simulated engine, its network the `_oca._tcp` services
/// of `spec` (`instance,host,a.b.c.d,port[,interface]`, `;` between).
pub fn on_simulated_network(spec: &str) -> Command {
    let mut c = oca_command();
    c.env_remove("OCA_NO_MDNS").env("OCA_MDNS_TEST_FAKE", spec);
    c
}

/// `oca` on paradiso-dns's test driver: loopback only, on this group
/// and port.
pub fn on_loopback(group: Ipv4Addr, port: u16) -> Command {
    let mut c = oca_command();
    c.env_remove("OCA_NO_MDNS")
        .env("OCA_MDNS_TEST_NETWORK", format!("{group}:{port}"));
    c
}
