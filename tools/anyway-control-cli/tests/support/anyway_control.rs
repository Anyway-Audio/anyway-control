// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The one way the tests run the `anyway-control` program: every spawn goes through
//! [`anyway_control_command`] (scripts/check.sh fails if the program's path appears
//! anywhere else).
//!
//! Two layers keep multicast DNS off this machine's network:
//! - these tests are built only with feature `test-hooks`
//!   (`required-features` in Cargo.toml), and that build of `anyway-control` has no
//!   path to a real driver at all (src/engine.rs);
//! - [`anyway_control_command`] also sets `ANYWAY_CONTROL_NO_MDNS` (and its
//!   old name, `OCA_NO_MDNS`, which the program still reads).
//!
//! [`on_simulated_network`] and [`on_loopback`] turn the second layer off
//! for one command, for the simulated engine or paradiso-dns's
//! loopback-only test driver.

#![allow(dead_code)]

use std::net::Ipv4Addr;
use std::process::Command;

/// `anyway-control`, multicast DNS off; no test hook set.
pub fn anyway_control_command() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_anyway-control"));
    c.env("ANYWAY_CONTROL_NO_MDNS", "1")
        .env("OCA_NO_MDNS", "1")
        .env_remove("ANYWAY_CONTROL_MDNS_TEST_FAKE")
        .env_remove("ANYWAY_CONTROL_MDNS_TEST_NETWORK")
        .env_remove("OCA_MDNS_TEST_FAKE")
        .env_remove("OCA_MDNS_TEST_NETWORK");
    c
}

/// `anyway-control` on the simulated engine, its network the `_oca._tcp` services
/// of `spec` (`instance,host,a.b.c.d,port[,interface]`, `;` between).
pub fn on_simulated_network(spec: &str) -> Command {
    let mut c = anyway_control_command();
    c.env_remove("ANYWAY_CONTROL_NO_MDNS")
        .env_remove("OCA_NO_MDNS")
        .env("ANYWAY_CONTROL_MDNS_TEST_FAKE", spec);
    c
}

/// `anyway-control` on paradiso-dns's test driver: loopback only, on this group
/// and port.
pub fn on_loopback(group: Ipv4Addr, port: u16) -> Command {
    let mut c = anyway_control_command();
    c.env_remove("ANYWAY_CONTROL_NO_MDNS")
        .env_remove("OCA_NO_MDNS")
        .env(
            "ANYWAY_CONTROL_MDNS_TEST_NETWORK",
            format!("{group}:{port}"),
        );
    c
}
