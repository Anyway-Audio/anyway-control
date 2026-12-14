// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The network side against a simulated engine (tests/fake): no sockets,
//! simulated time. Feature `net`.

mod fake;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aes70_discovery::net::{
    find, BrowseOptions, Connector, DeviceBrowser, DeviceEvent, FindError, FindOptions, Listener,
    Resolved, SkipReason,
};
use aes70_discovery::{numbered_instance, PathError, TableLimits, Transport, Txt};
use fake::{ip, Fake};

const AMP: &str = "Stage Left Amp";

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn tcp_txt() -> Vec<Vec<u8>> {
    Txt::for_service(Transport::Tcp, None).unwrap().to_strings()
}

/// An `_oca._tcp` service of `instance` on interface 2, at 192.0.2.`d`.
fn tcp_service(instance: &str, host: &str, d: u8) -> Resolved {
    Resolved::new("_oca._tcp", instance, 2, host, 65000)
        .with_addresses(vec![ip(192, 0, 2, d)])
        .with_txt(tcp_txt())
}

// ---- announce -------------------------------------------------------------

#[test]
fn each_tcp_listener_announced() {
    let fake = Fake::two_links();
    let listeners = [
        Listener::tcp(addr("192.0.2.1:65000")),
        Listener::tcp(addr("198.51.100.1:65000")),
        Listener::websocket(addr("0.0.0.0:65001"), Some("/oca")),
    ];
    let a = aes70_discovery::net::Announcement::start(&fake, AMP, "Model 2", &listeners);
    assert_eq!(a.skipped(), []);
    let regs = fake.active();
    assert_eq!(regs.len(), 2, "{regs:?}");
    // Both TCP listeners: one _oca._tcp service on both their interfaces.
    let tcp = &regs[0].ad;
    assert_eq!(tcp.transport, Transport::Tcp);
    assert_eq!(tcp.instance, AMP);
    assert_eq!(tcp.port, 65000);
    assert_eq!(tcp.interfaces, Some(vec![2, 3]));
    assert_eq!(tcp.txt, tcp_txt());
    // The WebSocket listener, with its path in the TXT record.
    let ws = &regs[1].ad;
    assert_eq!(ws.transport, Transport::WebSocket);
    assert_eq!(ws.port, 65001);
    assert_eq!(ws.interfaces, None);
    assert_eq!(ws.txt, [&b"txtvers=1"[..], b"protovers=1", b"path=/oca"]);
    let services = a.services();
    assert_eq!(services.len(), 2);
    assert!(services.iter().all(|s| s.instance == AMP && !s.live));
    assert!(!a.is_live());
    fake.all_live();
    assert!(a.is_live());
}

#[test]
fn tcp_listener_on_another_port_is_skipped_with_the_reason() {
    let fake = Fake::two_links();
    let listeners = [
        Listener::tcp(addr("192.0.2.1:65000")),
        Listener::tcp(addr("198.51.100.1:65010")),
    ];
    let a = aes70_discovery::net::Announcement::start(&fake, AMP, "", &listeners);
    assert_eq!(fake.active().len(), 1);
    assert_eq!(a.skipped().len(), 1);
    assert_eq!(a.skipped()[0].listener, listeners[1]);
    assert_eq!(
        a.skipped()[0].reason,
        SkipReason::OnePortPerType { kept: 65000 }
    );
}

#[test]
fn unusable_listeners_are_skipped_with_reasons() {
    let fake = Fake::two_links();
    let listeners = [
        Listener::tcp(addr("[2001:db8::1]:65000")),
        Listener::tcp(addr("192.0.2.1:0")),
        Listener::tcp(addr("203.0.113.9:65000")),
        Listener::websocket(addr("0.0.0.0:65001"), Some("no-slash")),
        {
            let mut l = Listener::tcp(addr("0.0.0.0:65002"));
            l.transport = Transport::TcpSecure;
            l
        },
    ];
    let a = aes70_discovery::net::Announcement::start(&fake, AMP, "", &listeners);
    assert!(fake.active().is_empty());
    let reasons: Vec<_> = a.skipped().iter().map(|s| s.reason.clone()).collect();
    assert_eq!(
        reasons,
        [
            SkipReason::NotIpv4,
            SkipReason::PortZero,
            SkipReason::NoInterface,
            SkipReason::BadPath(PathError::Invalid),
            SkipReason::Unsupported(Transport::TcpSecure),
        ]
    );
    assert!(!a.is_live());
}

#[test]
fn specific_bind_own_interface_only() {
    let fake = Fake::two_links();
    let a = aes70_discovery::net::Announcement::start(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("198.51.100.1:65000"))],
    );
    assert_eq!(fake.active()[0].ad.interfaces, Some(vec![3]));
    assert_eq!(a.services()[0].interfaces, Some(vec![3]));
    drop(a);

    // On loopback: announced on the loopback interface only, never on
    // the others.
    let a = aes70_discovery::net::Announcement::start(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("127.0.0.1:65000"))],
    );
    assert_eq!(fake.active()[0].ad.interfaces, Some(vec![1]));
    drop(a);

    // 0.0.0.0: every interface the engine uses (None), and the
    // interfaces are not even listed.
    let before = fake.interface_listings();
    let _a = aes70_discovery::net::Announcement::start(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
    );
    assert_eq!(fake.active()[0].ad.interfaces, None);
    assert_eq!(fake.interface_listings(), before);
}

#[test]
fn a_wildcard_listener_widens_a_specific_one_of_the_same_service() {
    let fake = Fake::two_links();
    let _a = aes70_discovery::net::Announcement::start(
        &fake,
        AMP,
        "",
        &[
            Listener::tcp(addr("192.0.2.1:65000")),
            Listener::tcp(addr("0.0.0.0:65000")),
        ],
    );
    assert_eq!(fake.active().len(), 1);
    assert_eq!(fake.active()[0].ad.interfaces, None);
}

#[test]
fn name_change_renames() {
    let fake = Fake::two_links();
    let mut a = aes70_discovery::net::Announcement::start(
        &fake,
        AMP,
        "Model 2",
        &[
            Listener::tcp(addr("0.0.0.0:65000")),
            Listener::websocket(addr("0.0.0.0:65001"), None),
        ],
    );
    let first: Vec<u64> = fake.active().iter().map(|r| r.id).collect();
    assert!(a.set_device_name("Desk Amp"));
    assert_eq!(a.device_name(), "Desk Amp");
    assert_eq!(a.instance(), "Desk Amp");
    // The old services withdrawn (goodbye), new ones under the new name.
    let regs = fake.regs();
    assert!(regs
        .iter()
        .filter(|r| first.contains(&r.id))
        .all(|r| r.withdrawn));
    let active = fake.active();
    assert_eq!(active.len(), 2);
    assert!(active.iter().all(|r| r.instance == "Desk Amp"));

    // A name that gives the same instance name: nothing is redone.
    let count = fake.regs().len();
    assert!(!a.set_device_name("  Desk Amp "));
    assert_eq!(fake.regs().len(), count);

    // An empty device name: the model name.
    assert!(a.set_device_name(""));
    assert!(fake.active().iter().all(|r| r.instance == "Model 2"));
}

#[test]
fn conflict_keeps_device_name() {
    let fake = Fake::two_links();
    let mut a = aes70_discovery::net::Announcement::start(
        &fake,
        AMP,
        "",
        &[
            Listener::tcp(addr("0.0.0.0:65000")),
            Listener::websocket(addr("0.0.0.0:65001"), None),
        ],
    );
    assert_eq!(a.poll(), None);
    fake.conflict(Transport::Tcp);
    let renamed = a.poll().expect("a rename");
    assert_eq!(renamed.from, AMP);
    assert_eq!(renamed.to, "Stage Left Amp (2)");
    assert_eq!(a.instance(), "Stage Left Amp (2)");
    assert_eq!(a.device_name(), AMP);
    // Both services under the new name: the WebSocket one moved too.
    let active = fake.active();
    assert_eq!(active.len(), 2);
    assert!(
        active.iter().all(|r| r.instance == "Stage Left Amp (2)"),
        "{active:?}"
    );
    assert_eq!(a.poll(), None);

    // Again: (3), counted from the device name.
    fake.conflict(Transport::WebSocket);
    assert_eq!(a.poll().unwrap().to, "Stage Left Amp (3)");
    assert!(fake
        .active()
        .iter()
        .all(|r| r.instance == "Stage Left Amp (3)"));

    // A device name change starts the numbering again.
    assert!(a.set_device_name("Desk"));
    assert_eq!(a.instance(), "Desk");
}

/// The responder reads a number off the name it was given ("Mix (2)"
/// becomes "Mix (3)"); this crate's rule counts from the device name
/// ("Mix (2) (2)"), and wins.
#[test]
fn conflict_on_a_numbered_device_name_follows_this_crates_rule() {
    let fake = Fake::two_links();
    let mut a = aes70_discovery::net::Announcement::start(
        &fake,
        "Mix (2)",
        "",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
    );
    fake.conflict(Transport::Tcp);
    assert_eq!(fake.active()[0].instance, "Mix (3)");
    let renamed = a.poll().unwrap();
    assert_eq!(renamed.to, numbered_instance("Mix (2)", 2));
    assert_eq!(fake.active()[0].instance, "Mix (2) (2)");
    assert_eq!(a.device_name(), "Mix (2)");
}

#[test]
fn drop_goodbye() {
    let fake = Fake::two_links();
    let a = aes70_discovery::net::Announcement::start(
        &fake,
        AMP,
        "",
        &[
            Listener::tcp(addr("0.0.0.0:65000")),
            Listener::websocket(addr("0.0.0.0:65001"), None),
        ],
    );
    assert_eq!(fake.active().len(), 2);
    drop(a);
    assert!(fake.active().is_empty());
    assert_eq!(fake.regs().len(), 2);
    assert!(fake.regs().iter().all(|r| r.withdrawn));
}

// ---- browse, find, connector ----------------------------------------------

#[test]
fn found_then_lost() {
    let fake = Fake::two_links();
    let mut b = DeviceBrowser::start(&fake, BrowseOptions::default()).unwrap();
    assert_eq!(b.next(ms(500)), None);

    fake.announce_in(ms(100), tcp_service(AMP, "amp.local", 10));
    let Some(DeviceEvent::Found(record)) = b.next(ms(1000)) else {
        panic!("found");
    };
    assert_eq!(record.instance(), AMP);
    assert_eq!(record.pick().unwrap().address, ip(192, 0, 2, 10));

    // A WebSocket way of it: updated.
    let ws = Resolved::new("_ocaws._tcp", AMP, 2, "amp.local", 65001)
        .with_addresses(vec![ip(192, 0, 2, 10)])
        .with_txt(
            Txt::for_service(Transport::WebSocket, None)
                .unwrap()
                .to_strings(),
        );
    fake.announce_in(ms(10), ws);
    let Some(DeviceEvent::Updated(record)) = b.next(ms(1000)) else {
        panic!("updated");
    };
    assert_eq!(record.ways().len(), 2);

    // The TCP way's records expire: updated; then the WebSocket way's
    // goodbye: lost.
    fake.lose_in(ms(10), "_oca._tcp", AMP, 2);
    assert!(matches!(b.next(ms(1000)), Some(DeviceEvent::Updated(r)) if r.ways().len() == 1));
    fake.lose_in(ms(10), "_ocaws._tcp", AMP, 2);
    assert_eq!(
        b.next(ms(1000)),
        Some(DeviceEvent::Lost {
            instance: AMP.into()
        })
    );
    assert!(b.table().devices().is_empty());
    // An event repeated changes nothing and is not reported.
    fake.lose_in(ms(10), "_ocaws._tcp", AMP, 2);
    assert_eq!(b.next(ms(500)), None);
}

#[test]
fn loopback_addresses_kept_only_on_the_loopback_interface() {
    let fake = Fake::two_links();
    let mut b = DeviceBrowser::start(&fake, BrowseOptions::default()).unwrap();
    let on = |interface| {
        Resolved::new("_oca._tcp", AMP, interface, "amp.local", 65000)
            .with_addresses(vec![ip(127, 0, 0, 1)])
            .with_txt(tcp_txt())
    };
    // On interface 2, a peer pointing at 127.0.0.1: dropped.
    fake.announce_in(ms(10), on(2));
    let Some(DeviceEvent::Found(r)) = b.next(ms(500)) else {
        panic!()
    };
    assert!(r.pick().is_err());
    // On loopback (1): kept.
    fake.announce_in(ms(10), on(1));
    let Some(DeviceEvent::Updated(r)) = b.next(ms(500)) else {
        panic!()
    };
    assert_eq!(r.pick_on(1).unwrap().address, ip(127, 0, 0, 1));
}

#[test]
fn an_interface_not_yet_listed_is_listed_again_at_most_each_second() {
    let fake = fake::Fake::new(vec![]);
    let mut b = DeviceBrowser::start(&fake, BrowseOptions::default()).unwrap();
    let listed = fake.interface_listings();
    fake.set_interfaces(vec![aes70_discovery::net::Interface::new(
        7,
        vec![fake::v4(127, 0, 0, 1)],
    )
    .with_loopback(true)]);
    for i in 0..5 {
        let r = Resolved::new("_oca._tcp", format!("Amp {i}"), 7, "amp.local", 65000)
            .with_addresses(vec![ip(127, 0, 0, 1)])
            .with_txt(tcp_txt());
        fake.announce_in(ms(10), r);
        b.next(ms(100));
    }
    // Within a second of the start's listing: not listed again, however
    // many services name the unknown interface ...
    assert_eq!(fake.interface_listings(), listed);
    fake.advance(Duration::from_secs(2));
    let r = Resolved::new("_oca._tcp", "Amp 9", 7, "amp.local", 65000)
        .with_addresses(vec![ip(127, 0, 0, 1)])
        .with_txt(tcp_txt());
    fake.announce_in(ms(10), r);
    let Some(DeviceEvent::Found(r)) = b.next(ms(100)) else {
        panic!()
    };
    // ... and once a second had passed, one listing found it loopback.
    assert_eq!(fake.interface_listings(), listed + 1);
    assert_eq!(r.pick().unwrap().address, ip(127, 0, 0, 1));
}

#[test]
fn the_table_bounds_the_browser() {
    let fake = Fake::two_links();
    let mut limits = TableLimits::default();
    limits.max_devices = 3;
    let mut options = BrowseOptions::default();
    options.limits = limits;
    let mut b = DeviceBrowser::start(&fake, options).unwrap();
    for i in 0..10 {
        fake.announce_in(ms(1), tcp_service(&format!("Amp {i}"), "amp.local", 10));
    }
    while b.next(ms(200)).is_some() {}
    assert_eq!(b.table().devices().len(), 3);
    assert_eq!(b.refused(), 7);
    assert_eq!(b.table().full_refusals(), 7);
}

#[test]
fn ambiguous_lists_both() {
    let fake = Fake::two_links();
    fake.announce_in(ms(0), tcp_service(AMP, "amp-a.local", 10));
    fake.announce_in(
        ms(0),
        Resolved::new("_oca._tcp", AMP, 3, "amp-b.local", 65000)
            .with_addresses(vec![ip(198, 51, 100, 20)])
            .with_txt(tcp_txt()),
    );
    fake.advance(ms(1));
    let err = find(&fake, AMP, &FindOptions::default()).unwrap_err();
    let FindError::Ambiguous(hosts) = &err else {
        panic!("{err:?}");
    };
    let names: Vec<&str> = hosts.iter().map(|h| h.host.as_str()).collect();
    assert_eq!(names, ["amp-a.local", "amp-b.local"]);
    assert_eq!(hosts[0].interfaces, [2]);
    assert_eq!(hosts[1].interfaces, [3]);
    assert!(err.to_string().contains("amp-a.local"));
    assert!(err.to_string().contains("amp-b.local"));

    // With a saved host, that one is chosen.
    let mut options = FindOptions::default();
    options.host = Some("AMP-B.local.".into());
    let found = find(&fake, AMP, &options).unwrap();
    assert_eq!(found.candidate.address, ip(198, 51, 100, 20));
    assert_eq!(found.host, "amp-b.local");
}

#[test]
fn find_returns_after_the_settle_not_the_timeout() {
    let fake = Fake::two_links();
    fake.announce_in(ms(400), tcp_service(AMP, "amp.local", 10));
    let start = fake.now();
    let found = find(&fake, "stage left AMP", &FindOptions::default()).unwrap();
    assert_eq!(found.candidate.address, ip(192, 0, 2, 10));
    assert_eq!(found.host, "amp.local");
    let took = fake.now() - start;
    // Seen at 430 ms, then 250 ms more.
    assert!(took >= ms(680) && took < ms(800), "{took:?}");
    assert_eq!(fake.open_browses(), 0, "the browse stopped");
}

#[test]
fn not_found_lists_the_names_seen() {
    let fake = Fake::two_links();
    fake.announce_in(ms(0), tcp_service("Other Amp", "other.local", 11));
    let start = fake.now();
    let err = find(&fake, AMP, &FindOptions::default()).unwrap_err();
    assert_eq!(
        err,
        FindError::NotFound {
            seen: vec!["Other Amp".into()]
        }
    );
    assert_eq!(fake.now() - start, Duration::from_secs(3));
}

#[test]
fn a_bad_websocket_path_is_skipped_never_the_root() {
    let fake = Fake::two_links();
    fake.announce_in(
        ms(0),
        Resolved::new("_ocaws._tcp", AMP, 2, "amp.local", 65001)
            .with_addresses(vec![ip(192, 0, 2, 10)])
            .with_txt(vec![b"txtvers=1".to_vec(), b"path=oca".to_vec()]),
    );
    let err = find(&fake, AMP, &FindOptions::default()).unwrap_err();
    let FindError::NoWay(why) = &err else {
        panic!("{err:?}");
    };
    assert!(why.bad_path);
    assert!(err.to_string().contains("bad path"), "{err}");
}

#[test]
fn a_saved_host_not_seen_is_not_replaced() {
    let fake = Fake::two_links();
    fake.announce_in(ms(0), tcp_service(AMP, "intruder.local", 66));
    let c = Connector::new(&fake, AMP).with_host("amp.local");
    let err = c.resolve().unwrap_err();
    assert_eq!(
        err,
        FindError::HostNotSeen {
            host: "amp.local".into(),
            seen: vec!["intruder.local".into()],
        }
    );
}

/// The live mirror of aes70-net, with a connector: each attempt finds the
/// device again (a browse of its own), so a device that moved is
/// followed, and with the saved host an intruder is not taken. No socket
/// is opened: the connect closure fails each attempt after resolving.
#[tokio::test(start_paused = true)]
async fn mirror_resolves_each_attempt() {
    use aes70_net::controller::{mirror, MirrorOptions};

    let fake = Fake::two_links();
    fake.announce_in(ms(0), tcp_service(AMP, "amp.local", 10));
    let found = find(&fake, AMP, &FindOptions::default()).unwrap();
    let connector = Connector::from_found(&fake, &found);
    assert_eq!(connector.host(), Some("amp.local"));
    let browses_before = fake.browses_started();

    let tried: Arc<Mutex<Vec<Result<SocketAddr, String>>>> = Arc::default();
    let log = tried.clone();
    let mut options = MirrorOptions::default();
    options.first_retry_ms = 1000;
    options.max_retry_ms = 1000;
    let handle = mirror(
        move || {
            // The fake's clock is simulated: resolving does not block.
            let target = connector
                .resolve()
                .map(|c| SocketAddr::new(c.address, c.port))
                .map_err(|e| e.to_string());
            log.lock().unwrap().push(target);
            async move {
                Err::<tokio::io::DuplexStream, _>(std::io::Error::from(
                    std::io::ErrorKind::ConnectionRefused,
                ))
            }
        },
        options,
    );

    let wait_for = |n: usize| {
        let tried = tried.clone();
        async move {
            for _ in 0..100 {
                if tried.lock().unwrap().len() >= n {
                    return;
                }
                tokio::time::sleep(ms(100)).await;
            }
            panic!("fewer than {n} attempts");
        }
    };
    wait_for(1).await;
    // The device moves to another address, under the same host.
    fake.lose_in(ms(0), "_oca._tcp", AMP, 2);
    fake.announce_in(ms(1), tcp_service(AMP, "amp.local", 20));
    fake.advance(ms(5));
    wait_for(2).await;
    // Then an intruder takes the name on another host.
    fake.lose_in(ms(0), "_oca._tcp", AMP, 2);
    fake.announce_in(ms(1), tcp_service(AMP, "intruder.local", 66));
    fake.advance(ms(5));
    wait_for(3).await;
    drop(handle);

    let tried = tried.lock().unwrap().clone();
    assert_eq!(tried[0], Ok(addr("192.0.2.10:65000")));
    assert_eq!(tried[1], Ok(addr("192.0.2.20:65000")));
    assert!(
        tried[2]
            .as_ref()
            .is_err_and(|e| e.contains("intruder.local")),
        "{:?}",
        tried[2]
    );
    // One browse per attempt: nothing cached.
    assert!(fake.browses_started() - browses_before >= 3);
}
