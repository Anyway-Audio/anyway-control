// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The network side on real sockets, over loopback: two announcers and a
//! browser, three `anyway-dns` drivers in one process.
//!
//! Ignored by default, and the test does nothing unless
//! `AES70_MDNS_TESTS=1`:
//!
//! `AES70_MDNS_TESTS=1 cargo test -p anyway-control-discovery --features net --test net_loopback -- --ignored --nocapture`
//!
//! With `AES70_MDNS_TESTS=1` it fails, never skips, if the drivers cannot
//! hear each other.
//!
//! Never on a real network: every driver is started by
//! `anyway_dns::driver::Mdns::start_for_test` (its `test-hooks`
//! feature, a dev-dependency here), which uses the loopback interface
//! only, a group (239.255.70.x) and a port (47700 + x) of this test's
//! own instead of 224.0.0.251 and 5353 (it refuses those), a multicast
//! time to live of 0 (looped back on this machine, never transmitted)
//! and unicast to loopback addresses only. No TCP listener is opened:
//! the listeners announced are addresses only.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use anyway_control_discovery::net::anyway_dns::driver::{Mdns, MdnsConfig, TestNetwork};
use anyway_control_discovery::net::anyway_dns::Name;
use anyway_control_discovery::net::{
    Announcement, AnywayEngine, BlockingBrowser, BrowseOptions, DeviceEvent, EngineError, Listener,
};
use anyway_control_discovery::{AnywayKeys, Transport};

fn enabled() -> bool {
    let on = std::env::var("AES70_MDNS_TESTS").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipped: set AES70_MDNS_TESTS=1 to run");
    }
    on
}

const TEST: u8 = 1;

fn engine(host: &str, seed: u64) -> AnywayEngine {
    engine_on(TEST, host, seed)
}

fn engine_on(test: u8, host: &str, seed: u64) -> AnywayEngine {
    let mut config = MdnsConfig::default();
    config.host = Some(Name::new(host).unwrap());
    config.seed = Some(seed);
    let network = TestNetwork {
        group: Ipv4Addr::new(239, 255, 70, test),
        port: 47700 + u16::from(test),
    };
    AnywayEngine::new(Mdns::start_for_test(config, network).expect("a test driver starts"))
}

/// A responder is live about 0.8 s after registering; a rename costs
/// another round. 10 s allows for a loaded machine.
const BOUND: Duration = Duration::from_secs(10);

/// Live, with nothing called on it: the announcement drives itself.
fn live(a: &Announcement) {
    let start = Instant::now();
    while start.elapsed() < BOUND {
        if a.state().live {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("not live: {:?}", a.state());
}

/// Events until `wanted`, for at most [`BOUND`].
fn wait_for(
    b: &mut BlockingBrowser<AnywayEngine>,
    mut wanted: impl FnMut(&DeviceEvent) -> bool,
) -> DeviceEvent {
    let start = Instant::now();
    while start.elapsed() < BOUND {
        if let Some(e) = b.next(Duration::from_millis(100)).expect("the engine runs") {
            println!("{e:?}");
            if wanted(&e) {
                return e;
            }
        }
    }
    panic!(
        "not seen within {BOUND:?}; table: {:?}",
        b.table().devices()
    );
}

#[test]
#[ignore]
fn found_renamed_second_lost_on_drop() {
    if !enabled() {
        return;
    }
    let first_engine = engine("amp-a-test.local", 1);
    let second_engine = engine("amp-b-test.local", 2);
    let browser_engine = engine("browser-test.local", 3);
    let mut browser = BlockingBrowser::start(&browser_engine, BrowseOptions::default()).unwrap();

    let listeners = |port| [Listener::tcp(format!("127.0.0.1:{port}").parse().unwrap())];
    let first = Announcement::start(&first_engine, "Loop Amp", "", &listeners(49001));
    live(&first);
    assert_eq!(first.state().skipped, []);
    assert_eq!(first.state().instance.as_deref(), Some("Loop Amp"));

    let found = wait_for(
        &mut browser,
        |e| matches!(e, DeviceEvent::Found(r) if r.instance() == "Loop Amp"),
    );
    let DeviceEvent::Found(record) = found else {
        unreachable!()
    };
    let way = record.pick().unwrap();
    assert_eq!(way.transport, Transport::Tcp);
    assert_eq!(way.address, std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(way.port, 49001);
    assert_eq!(record.hosts(), ["amp-a-test.local"]);

    // The second device of the same name: renamed, its device name kept.
    let second = Announcement::start(&second_engine, "Loop Amp", "", &listeners(49002));
    live(&second);
    assert_eq!(second.state().instance.as_deref(), Some("Loop Amp (2)"));
    assert_eq!(second.state().device_name, "Loop Amp");
    wait_for(&mut browser, |e| {
        matches!(e, DeviceEvent::Found(r) if r.instance() == "Loop Amp (2)"
            && r.pick().is_ok_and(|c| c.port == 49002))
    });
    // The first is still alone under its name.
    assert_eq!(
        browser.table().get("Loop Amp").unwrap().hosts(),
        ["amp-a-test.local"]
    );

    // Dropped: its goodbye, and the browser loses it.
    drop(second);
    wait_for(
        &mut browser,
        |e| matches!(e, DeviceEvent::Lost { instance } if instance == "Loop Amp (2)"),
    );
    assert!(browser.table().get("Loop Amp").is_some());
    drop(first);
    wait_for(
        &mut browser,
        |e| matches!(e, DeviceEvent::Lost { instance } if instance == "Loop Amp"),
    );
}

/// A driver shut down under a browse: the browse ends with `Stopped` at
/// once, and for good; it does not spin.
#[test]
#[ignore]
fn a_driver_shut_down_ends_the_browse() {
    if !enabled() {
        return;
    }
    let engine = engine_on(2, "stop-test.local", 4);
    let mut browser = BlockingBrowser::start(&engine, BrowseOptions::default()).unwrap();
    assert_eq!(browser.next(Duration::from_millis(200)), Ok(None));
    engine.mdns().shutdown();
    let start = Instant::now();
    assert_eq!(
        browser.next(Duration::from_secs(30)),
        Err(EngineError::Stopped)
    );
    assert_eq!(browser.next(Duration::MAX), Err(EngineError::Stopped));
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
}

/// A change of the Anyway keys (a claim, a lock) reaches a browser as an
/// update of the same device: no goodbye, so never a `Lost`, and the name
/// is kept.
#[test]
#[ignore]
fn a_change_of_the_keys_is_an_update_never_a_loss() {
    if !enabled() {
        return;
    }
    let engine_a = engine_on(3, "keys-a-test.local", 5);
    let browser_engine = engine_on(3, "keys-browser-test.local", 6);
    let mut browser = BlockingBrowser::start(&browser_engine, BrowseOptions::default()).unwrap();
    let keys = AnywayKeys::new([7; 16], 3, 0, "1.0.0");
    let a = Announcement::start_with(
        &engine_a,
        "Keyed Amp",
        "",
        &[Listener::tcp("127.0.0.1:49011".parse().unwrap())],
        Some(&keys),
    )
    .unwrap();
    live(&a);
    wait_for(
        &mut browser,
        |e| matches!(e, DeviceEvent::Found(r) if r.instance() == "Keyed Amp"),
    );
    let mut locked = keys.clone();
    locked.st = 2;
    a.set_anyway(Some(&locked)).unwrap();
    // The updated record arrives; a Lost on the way fails the wait.
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < BOUND, "no update of the keys seen");
        match browser.next(Duration::from_millis(100)).unwrap() {
            Some(DeviceEvent::Lost { instance }) => panic!("{instance} was lost"),
            Some(DeviceEvent::Updated(r) | DeviceEvent::Found(r))
                if r.instance() == "Keyed Amp"
                    && r.ways()
                        .iter()
                        .any(|w| w.txt().anyway().is_some_and(|k| k.st == 2)) =>
            {
                break;
            }
            _ => {}
        }
    }
    assert_eq!(a.state().instance.as_deref(), Some("Keyed Amp"));
    assert!(a.state().live);
}
