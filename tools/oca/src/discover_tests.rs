// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `oca browse` and names, against aes70-discovery's simulated engine:
//! no sockets, simulated time. Documentation addresses (192.0.2.x) and
//! example names only.

use super::*;
use crate::fake::{ip, Fake};
use aes70_discovery::net::Resolved;
use aes70_discovery::Txt;

const WAIT: Duration = Duration::from_secs(3);

fn txt(t: Transport, path: Option<&str>) -> Vec<Vec<u8>> {
    Txt::for_service(t, path).unwrap().to_strings()
}

/// `_oca._tcp` of `instance` on interface 2, host `host` at 192.0.2.`d`.
fn tcp(instance: &str, host: &str, d: u8) -> Resolved {
    Resolved::new("_oca._tcp", instance, 2, host, 65000)
        .with_addresses(vec![ip(192, 0, 2, d)])
        .with_txt(txt(Transport::Tcp, None))
}

fn ws(instance: &str, host: &str, d: u8, path: &str) -> Resolved {
    Resolved::new("_ocaws._tcp", instance, 2, host, 65080)
        .with_addresses(vec![ip(192, 0, 2, d)])
        .with_txt(txt(Transport::WebSocket, Some(path)))
}

fn network() -> Fake {
    let fake = Fake::two_links();
    fake.announce_in(
        Duration::from_millis(10),
        tcp("Virtual Amp", "amp-1.local", 10),
    );
    fake.announce_in(
        Duration::from_millis(10),
        ws("Virtual Amp", "amp-1.local", 10, "/aes70"),
    );
    fake.announce_in(Duration::from_millis(20), tcp("Desk Amp", "desk.local", 20));
    fake
}

#[test]
fn a_name_is_found_and_named_in_messages() {
    let fake = network();
    let found = find_device(&fake, "Virtual Amp", WAIT).unwrap();
    // TCP before WebSocket.
    let d = candidate_device(&found.candidate, "Virtual Amp");
    assert!(!d.is_ws());
    assert_eq!(d.addr(), "192.0.2.10:65000");
    assert_eq!(d.to_string(), "\"Virtual Amp\" (192.0.2.10:65000)");
    assert_eq!(found.host, "amp-1.local");
    // In any ASCII case, as DNS compares names.
    assert!(find_device(&fake, "virtual amp", WAIT).is_ok());
}

#[test]
fn not_found_exit_2() {
    let fake = network();
    let f = find_device(&fake, "Stage Left Amp", WAIT).unwrap_err();
    assert_eq!(f.code, 2);
    assert!(
        f.message.contains("no device named \"Stage Left Amp\""),
        "{}",
        f.message
    );
    // The names seen, one per line, by name.
    assert!(
        f.message
            .ends_with("seen (2):\n  \"Desk Amp\"\n  \"Virtual Amp\""),
        "{}",
        f.message
    );
    // Nothing on the network at all.
    let empty = Fake::two_links();
    let f = find_device(&empty, "Stage Left Amp", WAIT).unwrap_err();
    assert_eq!(f.code, 2);
    assert!(f.message.contains("no AES70 device seen"), "{}", f.message);
}

#[test]
fn ambiguous_exit_2() {
    let fake = Fake::two_links();
    fake.announce_in(
        Duration::from_millis(10),
        tcp("Virtual Amp", "amp-1.local", 10),
    );
    // Another host on the other link claims the name: one record, two
    // hosts.
    let mut other = tcp("Virtual Amp", "amp-2.local", 11);
    other.interface = 3;
    fake.announce_in(Duration::from_millis(10), other);
    let f = find_device(&fake, "Virtual Amp", WAIT).unwrap_err();
    assert_eq!(f.code, 2);
    assert!(
        f.message
            .starts_with("2 hosts claim the name \"Virtual Amp\""),
        "{}",
        f.message
    );
    assert!(
        f.message
            .contains("\n  amp-1.local  tcp://192.0.2.10:65000"),
        "{}",
        f.message
    );
    assert!(
        f.message
            .contains("\n  amp-2.local  tcp://192.0.2.11:65000"),
        "{}",
        f.message
    );
}

#[test]
fn browse_json() {
    let fake = network();
    let devices = browse_blocking(&fake, WAIT).unwrap();
    let text = json_text(&super::browse_json(&devices), true);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["version"], 1);
    let list = v["devices"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    // By name.
    assert_eq!(list[0]["instance"], "Desk Amp");
    assert_eq!(list[0]["device"], "tcp://192.0.2.20:65000");
    let amp = &list[1];
    assert_eq!(amp["instance"], "Virtual Amp");
    assert_eq!(amp["device"], "tcp://192.0.2.10:65000");
    let ways = amp["ways"].as_array().unwrap();
    assert_eq!(ways.len(), 2);
    let tcp = ways.iter().find(|w| w["type"] == "_oca._tcp").unwrap();
    assert_eq!(tcp["host"], "amp-1.local");
    assert_eq!(tcp["interface"], 2);
    assert_eq!(tcp["port"], 65000);
    assert_eq!(tcp["addresses"], json!(["192.0.2.10"]));
    assert_eq!(tcp["path"], Value::Null);
    let ws = ways.iter().find(|w| w["type"] == "_ocaws._tcp").unwrap();
    assert_eq!(ws["port"], 65080);
    assert_eq!(ws["path"], "/aes70");
}

#[test]
fn browse_text_lists_each_way_as_oca_takes_it() {
    let fake = network();
    let devices = browse_blocking(&fake, WAIT).unwrap();
    assert_eq!(
        browse_text(&devices),
        "\"Desk Amp\"\n  tcp://192.0.2.20:65000  desk.local\n\
         \"Virtual Amp\"\n  tcp://192.0.2.10:65000  amp-1.local\n  ws://192.0.2.10:65080/aes70  amp-1.local\n"
    );
}

#[test]
fn a_device_lost_before_the_end_is_not_listed() {
    let fake = network();
    fake.lose_in(Duration::from_millis(500), "_oca._tcp", "Desk Amp", 2);
    let devices = browse_blocking(&fake, WAIT).unwrap();
    let names: Vec<&str> = devices.iter().map(|d| d.instance()).collect();
    assert_eq!(names, ["Virtual Amp"]);
}

/// Control characters never reach a record (the table refuses them);
/// what else a terminal could be fooled by is escaped, and a quote too.
#[test]
fn what_a_device_sends_is_escaped_in_text() {
    let fake = Fake::two_links();
    fake.announce_in(
        Duration::from_millis(10),
        tcp("Amp\u{200b} \"1\"", "amp\u{2060}-1.local", 10),
    );
    let devices = browse_blocking(&fake, WAIT).unwrap();
    let text = browse_text(&devices);
    assert_eq!(
        text,
        "\"Amp\\u{200b} \\\"1\\\"\"\n  tcp://192.0.2.10:65000  amp\\u{2060}-1.local\n"
    );
}

#[test]
fn a_stopped_engine_fails_the_browse_with_exit_2() {
    let fake = network();
    fake.stop_in(Duration::from_millis(100));
    let f = browse_blocking(&fake, WAIT).unwrap_err();
    assert_eq!(f.code, 2);
    assert!(f.message.contains("stopped"), "{}", f.message);
}

#[test]
fn the_name_is_looked_for_within_the_commands_timeout() {
    assert_eq!(find_wait(None), Duration::from_secs(3));
    assert_eq!(
        find_wait(Some(Duration::from_secs(10))),
        Duration::from_secs(3)
    );
    assert_eq!(
        find_wait(Some(Duration::from_secs(2))),
        Duration::from_secs(1)
    );
}
