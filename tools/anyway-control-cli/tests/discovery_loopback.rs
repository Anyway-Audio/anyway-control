// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `anyway-control browse` and `anyway-control` by name on real sockets, over loopback: virtual
//! amplifiers (built as the `virtual-amp` example builds its device, and
//! announced as it announces itself, through `announce_server`) in this
//! process, `anyway-control` in another.
//!
//! Ignored by default, built only with feature `test-hooks`, and each
//! test does nothing unless `AES70_MDNS_TESTS=1`:
//!
//! `AES70_MDNS_TESTS=1 cargo test -p anyway-control-cli --features test-hooks --test discovery_loopback -- --ignored --nocapture`
//!
//! With `AES70_MDNS_TESTS=1` it fails, never skips, if the drivers cannot
//! hear each other.
//!
//! Never on a real network: every driver, the amplifiers' and `anyway-control`'s
//! (`ANYWAY_CONTROL_MDNS_TEST_NETWORK`), is started by
//! `paradiso_dns::driver::Mdns::start_for_test`, which uses the loopback
//! interface only, a group (239.255.70.x, x = 3 and 4 here; 1 and 2 are
//! anyway-control-discovery's net_loopback) and a port (47700 + x) of this test's
//! own instead of 224.0.0.251 and 5353 (it refuses those), a multicast
//! time to live of 0 and unicast to loopback addresses only. The
//! amplifiers listen on 127.0.0.1.

use std::net::Ipv4Addr;
use std::process::Output;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyway_control_device::controls::{Gain, LevelSensor, Mute};
use anyway_control_device::{Block, Device, DeviceInfo, Limits};
use anyway_control_discovery::net::paradiso_dns::driver::{Mdns, MdnsConfig, TestNetwork};
use anyway_control_discovery::net::paradiso_dns::Name;
use anyway_control_discovery::net::{
    announce_server, AnnouncementState, ParadisoEngine, ServerAnnounceOptions,
};
use anyway_control_net::device::Server;
use tokio::sync::watch;

#[path = "support/anyway_control.rs"]
mod run;

fn enabled() -> bool {
    let on = std::env::var("AES70_MDNS_TESTS").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipped: set AES70_MDNS_TESTS=1 to run");
    }
    on
}

fn network(test: u8) -> TestNetwork {
    TestNetwork {
        group: Ipv4Addr::new(239, 255, 70, test),
        port: 47700 + u16::from(test),
    }
}

fn engine(test: u8, host: &str, seed: u64) -> ParadisoEngine {
    let mut config = MdnsConfig::default();
    config.host = Some(Name::new(host).unwrap());
    config.seed = Some(seed);
    ParadisoEngine::new(Mdns::start_for_test(config, network(test)).expect("a test driver starts"))
}

/// A responder is live about 0.8 s after registering; a rename costs
/// another round. 10 s allows for a loaded machine.
const BOUND: Duration = Duration::from_secs(10);

/// A virtual amplifier named "Virtual Amp" on 127.0.0.1, announced on
/// `engine`, served by a thread of its own for the rest of the test
/// process: its TCP port, and its announcement's state.
fn amp(engine: ParadisoEngine) -> (u16, watch::Receiver<AnnouncementState>) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let mut info = DeviceInfo::default();
            info.model = "Virtual Amp".into();
            info.manufacturer = "Anyway Audio".into();
            info.serial = "0001".into();
            info.name = "Virtual Amp".into();
            let mut device = Device::new(info, Limits::default());
            let root = device.root();
            for role in ["Ch 1", "Ch 2"] {
                let block = device.add(root, role, Block::new()).unwrap();
                device
                    .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
                    .unwrap();
                device.add(block, "Mute", Mute::new("Mute", false)).unwrap();
                device
                    .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
                    .unwrap();
            }
            let (server, handle) = Server::builder(device)
                .tcp("127.0.0.1:0".parse().unwrap())
                .start()
                .await
                .unwrap();
            let announcement =
                announce_server(&engine, &server, &handle, ServerAnnounceOptions::default());
            tx.send((server.local_addr().port(), announcement.subscribe()))
                .unwrap();
            server.run().await.unwrap();
            drop(announcement);
        });
    });
    rx.recv().unwrap()
}

/// The name announced once live, within [`BOUND`].
fn live_name(state: &watch::Receiver<AnnouncementState>) -> String {
    let start = Instant::now();
    while start.elapsed() < BOUND {
        let s = state.borrow().clone();
        if s.live {
            return s.instance.unwrap();
        }
        assert!(!s.stopped, "{s:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("not live: {:?}", state.borrow());
}

/// `anyway-control` with its multicast DNS on this test's group and port, loopback
/// only.
fn anyway_control(test: u8, args: &[&str]) -> Output {
    let n = network(test);
    run::on_loopback(n.group, n.port)
        .args(args)
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn browse_json(test: u8) -> Vec<serde_json::Value> {
    let out = anyway_control(test, &["browse", "--json", "--timeout", "3"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let v: serde_json::Value = serde_json::from_str(&text(&out.stdout)).unwrap();
    assert_eq!(v["version"], 1);
    v["devices"].as_array().unwrap().clone()
}

#[test]
#[ignore = "multicast DNS on loopback; AES70_MDNS_TESTS=1 and --ignored to run"]
fn oca_browse_sees_virtual_amp() {
    if !enabled() {
        return;
    }
    const TEST: u8 = 3;
    let (port, state) = amp(engine(TEST, "amp-1.local", 31));
    assert_eq!(live_name(&state), "Virtual Amp");

    let devices = browse_json(TEST);
    let amp = devices
        .iter()
        .find(|d| d["instance"] == "Virtual Amp")
        .unwrap_or_else(|| panic!("not seen: {devices:?}"));
    assert_eq!(amp["device"], format!("tcp://127.0.0.1:{port}"));
    assert_eq!(amp["ways"][0]["type"], "_oca._tcp");
    assert_eq!(amp["ways"][0]["host"], "amp-1.local");

    let out = anyway_control(TEST, &["browse", "--timeout", "3"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        text(&out.stdout).contains(&format!(
            "\"Virtual Amp\"\n  tcp://127.0.0.1:{port}  amp-1.local\n"
        )),
        "{out:?}"
    );

    // By name, as every command takes it.
    let out = anyway_control(TEST, &["info", "Virtual Amp"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        text(&out.stdout).contains("device name: Virtual Amp\n"),
        "{out:?}"
    );
    let out = anyway_control(
        TEST,
        &["get", "--instance", "Virtual Amp", "Ch 1/Gain", "Gain"],
    );
    assert_eq!(text(&out.stdout), "0\n", "{out:?}");
    // watch too, found again at each reconnection (here, the first).
    let out = anyway_control(
        TEST,
        &["watch", "Virtual Amp", "Ch 1/Gain", "--timeout", "4"],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        text(&out.stdout).contains("Ch 1/Gain.Gain = 0\n"),
        "{out:?}"
    );
    // A name nobody holds: exit 2, the names seen listed.
    let out = anyway_control(TEST, &["info", "Stage Left Amp"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(text(&out.stderr).contains("\"Virtual Amp\""), "{out:?}");
}

#[test]
#[ignore = "multicast DNS on loopback; AES70_MDNS_TESTS=1 and --ignored to run"]
fn second_amp_renamed() {
    if !enabled() {
        return;
    }
    const TEST: u8 = 4;
    let (port_1, state_1) = amp(engine(TEST, "amp-1.local", 41));
    assert_eq!(live_name(&state_1), "Virtual Amp");
    // A second amplifier, its device named the same, on another host.
    let (port_2, state_2) = amp(engine(TEST, "amp-2.local", 42));
    assert_eq!(live_name(&state_2), "Virtual Amp (2)");
    // Its device name is kept.
    assert_eq!(state_2.borrow().device_name, "Virtual Amp");

    let devices = browse_json(TEST);
    let device = |name: &str| {
        devices
            .iter()
            .find(|d| d["instance"] == name)
            .unwrap_or_else(|| panic!("{name} not seen: {devices:?}"))["device"]
            .clone()
    };
    assert_eq!(device("Virtual Amp"), format!("tcp://127.0.0.1:{port_1}"));
    assert_eq!(
        device("Virtual Amp (2)"),
        format!("tcp://127.0.0.1:{port_2}")
    );

    // Each by its announced name.
    for name in ["Virtual Amp", "Virtual Amp (2)"] {
        let out = anyway_control(TEST, &["tree", "--no-labels", name]);
        assert_eq!(out.status.code(), Some(0), "{name}: {out:?}");
        assert!(
            text(&out.stdout).starts_with("(no role)  OcaBlock"),
            "{out:?}"
        );
    }
}
