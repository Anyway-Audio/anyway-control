// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The network side against a simulated engine (tests/fake): no sockets,
//! simulated time. Feature `net`.

mod fake;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyway_control_discovery::net::{
    find, find_blocking, Announcement, AnnouncementEnd, Announcer, BlockingBrowser, BrowseOptions,
    Connector, DeviceBrowser, DeviceEvent, EngineError, FindError, FindOptions, Listener, Resolved,
    SkipReason, IDLE_TICK,
};
use anyway_control_discovery::{
    numbered_instance, AnywayKeyError, AnywayKeys, PathError, TableLimits, Transport, Txt,
};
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
    let a = Announcer::start(&fake, AMP, "Model 2", &listeners);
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
    assert_eq!(ws.txt, [&b"txtvers=1"[..], b"protovers=3", b"path=/oca"]);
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
    let a = Announcer::start(&fake, AMP, "", &listeners);
    assert_eq!(fake.active().len(), 1);
    assert_eq!(a.skipped().len(), 1);
    assert_eq!(a.skipped()[0].listener, listeners[1]);
    assert_eq!(
        a.skipped()[0].reason,
        SkipReason::OnePortPerType { kept: 65000 }
    );
}

/// Two listeners on specific addresses, each asked for port 0: the
/// system gives them different ports. The first is announced on its own
/// interface only; the second is skipped with its reason, so a browser
/// on the second interface sees no such device at all (and one on the
/// first, only the first port). A listener still at port 0 (not bound)
/// is skipped too.
#[test]
fn two_specific_listeners_asked_for_port_0_one_skipped_with_its_reason() {
    let fake = Fake::two_links();
    let listeners = [
        Listener::tcp(addr("192.0.2.1:49152")),
        Listener::tcp(addr("198.51.100.1:49153")),
        Listener::tcp(addr("198.51.100.1:0")),
    ];
    let a = Announcer::start(&fake, AMP, "", &listeners);
    let active = fake.active();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].ad.port, 49152);
    assert_eq!(active[0].ad.interfaces, Some(vec![2]));
    let reasons: Vec<_> = a
        .skipped()
        .iter()
        .map(|s| (s.listener.clone(), s.reason.clone()))
        .collect();
    assert_eq!(
        reasons,
        [
            (
                listeners[1].clone(),
                SkipReason::OnePortPerType { kept: 49152 }
            ),
            (listeners[2].clone(), SkipReason::PortZero),
        ]
    );
    assert!(a.skipped()[0].reason.to_string().contains("49152"));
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
    let a = Announcer::start(&fake, AMP, "", &listeners);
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
    let a = Announcer::start(&fake, AMP, "", &[Listener::tcp(addr("198.51.100.1:65000"))]);
    assert_eq!(fake.active()[0].ad.interfaces, Some(vec![3]));
    assert_eq!(a.services()[0].interfaces, Some(vec![3]));
    drop(a);

    // On loopback: announced on the loopback interface only, never on
    // the others.
    let a = Announcer::start(&fake, AMP, "", &[Listener::tcp(addr("127.0.0.1:65000"))]);
    assert_eq!(fake.active()[0].ad.interfaces, Some(vec![1]));
    drop(a);

    // 0.0.0.0: every interface the engine uses (None), and the
    // interfaces are not even listed.
    let before = fake.interface_listings();
    let _a = Announcer::start(&fake, AMP, "", &[Listener::tcp(addr("0.0.0.0:65000"))]);
    assert_eq!(fake.active()[0].ad.interfaces, None);
    assert_eq!(fake.interface_listings(), before);
}

#[test]
fn a_wildcard_listener_widens_a_specific_one_of_the_same_service() {
    let fake = Fake::two_links();
    let _a = Announcer::start(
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
    let mut a = Announcer::start(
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
    let mut a = Announcer::start(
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
    let mut a = Announcer::start(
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
    let a = Announcer::start(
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
    let mut b = BlockingBrowser::start(&fake, BrowseOptions::default()).unwrap();
    assert_eq!(b.next(ms(500)).unwrap(), None);

    fake.announce_in(ms(100), tcp_service(AMP, "amp.local", 10));
    let Some(DeviceEvent::Found(record)) = b.next(ms(1000)).unwrap() else {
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
    let Some(DeviceEvent::Updated(record)) = b.next(ms(1000)).unwrap() else {
        panic!("updated");
    };
    assert_eq!(record.ways().len(), 2);

    // The TCP way's records expire: updated; then the WebSocket way's
    // goodbye: lost.
    fake.lose_in(ms(10), "_oca._tcp", AMP, 2);
    assert!(
        matches!(b.next(ms(1000)).unwrap(), Some(DeviceEvent::Updated(r)) if r.ways().len() == 1)
    );
    fake.lose_in(ms(10), "_ocaws._tcp", AMP, 2);
    assert_eq!(
        b.next(ms(1000)).unwrap(),
        Some(DeviceEvent::Lost {
            instance: AMP.into()
        })
    );
    assert!(b.table().devices().is_empty());
    // An event repeated changes nothing and is not reported.
    fake.lose_in(ms(10), "_ocaws._tcp", AMP, 2);
    assert_eq!(b.next(ms(500)).unwrap(), None);
}

#[test]
fn loopback_addresses_kept_only_on_the_loopback_interface() {
    let fake = Fake::two_links();
    let mut b = BlockingBrowser::start(&fake, BrowseOptions::default()).unwrap();
    let on = |interface| {
        Resolved::new("_oca._tcp", AMP, interface, "amp.local", 65000)
            .with_addresses(vec![ip(127, 0, 0, 1)])
            .with_txt(tcp_txt())
    };
    // On interface 2, a peer pointing at 127.0.0.1: dropped.
    fake.announce_in(ms(10), on(2));
    let Some(DeviceEvent::Found(r)) = b.next(ms(500)).unwrap() else {
        panic!()
    };
    assert!(r.pick().is_err());
    // On loopback (1): kept.
    fake.announce_in(ms(10), on(1));
    let Some(DeviceEvent::Updated(r)) = b.next(ms(500)).unwrap() else {
        panic!()
    };
    assert_eq!(r.pick_on(1).unwrap().address, ip(127, 0, 0, 1));
}

#[test]
fn an_interface_not_yet_listed_is_listed_again_at_most_each_second() {
    let fake = fake::Fake::new(vec![]);
    let mut b = BlockingBrowser::start(&fake, BrowseOptions::default()).unwrap();
    let listed = fake.interface_listings();
    fake.set_interfaces(vec![anyway_control_discovery::net::Interface::new(
        7,
        vec![fake::v4(127, 0, 0, 1)],
    )
    .with_loopback(true)]);
    for i in 0..5 {
        let r = Resolved::new("_oca._tcp", format!("Amp {i}"), 7, "amp.local", 65000)
            .with_addresses(vec![ip(127, 0, 0, 1)])
            .with_txt(tcp_txt());
        fake.announce_in(ms(10), r);
        b.next(ms(100)).unwrap();
    }
    // Within a second of the start's listing: not listed again, however
    // many services name the unknown interface ...
    assert_eq!(fake.interface_listings(), listed);
    fake.advance(Duration::from_secs(2));
    let r = Resolved::new("_oca._tcp", "Amp 9", 7, "amp.local", 65000)
        .with_addresses(vec![ip(127, 0, 0, 1)])
        .with_txt(tcp_txt());
    fake.announce_in(ms(10), r);
    let Some(DeviceEvent::Found(r)) = b.next(ms(100)).unwrap() else {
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
    let mut b = BlockingBrowser::start(&fake, options).unwrap();
    for i in 0..10 {
        fake.announce_in(ms(1), tcp_service(&format!("Amp {i}"), "amp.local", 10));
    }
    while b.next(ms(200)).unwrap().is_some() {}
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
    let err = find_blocking(&fake, AMP, &FindOptions::default()).unwrap_err();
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
    let found = find_blocking(&fake, AMP, &options).unwrap();
    assert_eq!(found.candidate.address, ip(198, 51, 100, 20));
    assert_eq!(found.host, "amp-b.local");
}

#[test]
fn find_returns_after_the_settle_not_the_timeout() {
    let fake = Fake::two_links();
    fake.announce_in(ms(400), tcp_service(AMP, "amp.local", 10));
    let start = fake.now();
    let found = find_blocking(&fake, "stage left AMP", &FindOptions::default()).unwrap();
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
    let err = find_blocking(&fake, AMP, &FindOptions::default()).unwrap_err();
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
    let err = find_blocking(&fake, AMP, &FindOptions::default()).unwrap_err();
    let FindError::NoWay(why) = &err else {
        panic!("{err:?}");
    };
    assert!(why.bad_path);
    assert!(err.to_string().contains("bad path"), "{err}");
}

#[tokio::test]
async fn a_saved_host_not_seen_is_not_replaced() {
    let fake = Fake::two_links();
    fake.announce_in(ms(0), tcp_service(AMP, "intruder.local", 66));
    let c = Connector::new(&fake, AMP).with_host("amp.local");
    let err = c.resolve().await.unwrap_err();
    assert_eq!(
        err,
        FindError::HostNotSeen {
            host: "amp.local".into(),
            seen: vec!["intruder.local".into()],
        }
    );
}

/// The live mirror of anyway-control-net, with the connector's async resolve:
/// each attempt finds the device again (a browse of its own, on the
/// connector's thread), so a device that moved is followed, and with the
/// saved host an intruder is not taken. No socket is opened: the connect
/// future fails each attempt after resolving.
#[tokio::test]
async fn mirror_resolves_each_attempt() {
    use anyway_control_net::controller::{mirror, MirrorOptions};

    let fake = Fake::two_links();
    fake.announce_in(ms(0), tcp_service(AMP, "amp.local", 10));
    let found = find(&fake, AMP, &FindOptions::default()).await.unwrap();
    let connector = Connector::from_found(&fake, &found);
    assert_eq!(connector.host(), Some("amp.local"));
    let browses_before = fake.browses_started();

    let tried: Arc<Mutex<Vec<Result<SocketAddr, String>>>> = Arc::default();
    let log = tried.clone();
    let mut options = MirrorOptions::default();
    options.first_retry_ms = 50;
    options.max_retry_ms = 50;
    let handle = mirror(
        move || {
            let resolving = connector.resolve();
            let log = log.clone();
            async move {
                let target = resolving
                    .await
                    .map(|c| SocketAddr::new(c.address, c.port))
                    .map_err(|e| e.to_string());
                log.lock().unwrap().push(target);
                Err::<tokio::io::DuplexStream, _>(std::io::Error::from(
                    std::io::ErrorKind::ConnectionRefused,
                ))
            }
        },
        options,
    );

    // Real time, not paused: the resolves run on the connector's thread,
    // which paused time would not wait for (the mirror's connect timeout
    // would fire at once). Retries every 50 ms.
    let wait_for = |n: usize| {
        let tried = tried.clone();
        async move {
            for _ in 0..1000 {
                if tried.lock().unwrap().len() >= n {
                    return;
                }
                tokio::time::sleep(ms(5)).await;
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

/// `connect` resolves and opens TCP to the way found: here a listener of
/// the test's own on 127.0.0.1 (loopback only), announced on the fake's
/// loopback interface.
#[tokio::test]
async fn connect_opens_tcp_to_the_way_found() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fake = Fake::two_links();
    fake.announce_in(
        ms(0),
        Resolved::new("_oca._tcp", AMP, 1, "amp.local", port)
            .with_addresses(vec![ip(127, 0, 0, 1)])
            .with_txt(tcp_txt()),
    );
    let c = Connector::new(&fake, AMP);
    let (stream, accepted) = tokio::join!(c.connect(), listener.accept());
    let stream = stream.unwrap();
    assert_eq!(
        stream.peer_addr().unwrap(),
        addr(&format!("127.0.0.1:{port}"))
    );
    assert!(stream.nodelay().unwrap());
    accepted.unwrap();

    // A device with only a WebSocket way: not connected over TCP.
    let fake = Fake::two_links();
    fake.announce_in(
        ms(0),
        Resolved::new("_ocaws._tcp", AMP, 1, "amp.local", port)
            .with_addresses(vec![ip(127, 0, 0, 1)])
            .with_txt(
                Txt::for_service(Transport::WebSocket, None)
                    .unwrap()
                    .to_strings(),
            ),
    );
    let err = Connector::new(&fake, AMP).connect().await.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
}

// ---- the self-driving announcement ----------------------------------------

/// Waits (real time, at most 5 s) for `cond`, while the announcement's
/// thread works.
fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        std::thread::sleep(ms(10));
    }
    panic!("not within 5 s: {what}");
}

#[test]
fn a_conflict_renames_every_sibling_with_no_caller_action() {
    let fake = Fake::two_links();
    let a = Announcement::start(
        &fake,
        AMP,
        "",
        &[
            Listener::tcp(addr("0.0.0.0:65000")),
            Listener::websocket(addr("0.0.0.0:65001"), None),
        ],
    );
    eventually("both registered", || fake.active().len() == 2);
    assert!(fake.active().iter().all(|r| r.instance == AMP));
    // The engine renames the TCP service; nobody calls anything.
    fake.conflict(Transport::Tcp);
    eventually("the WebSocket service follows", || {
        let active = fake.active();
        active.len() == 2 && active.iter().all(|r| r.instance == "Stage Left Amp (2)")
    });
    eventually("the state says so", || {
        a.state().instance.as_deref() == Some("Stage Left Amp (2)")
    });
    assert_eq!(a.state().device_name, AMP);
    fake.all_live();
    eventually("live", || a.state().live);
}

#[test]
fn announcement_follows_the_device_name_and_says_goodbye_on_drop() {
    let fake = Fake::two_links();
    let a = Announcement::start(
        &fake,
        AMP,
        "Model 2",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
    );
    eventually("registered", || fake.active().len() == 1);
    a.set_device_name("Desk Amp");
    eventually("renamed", || {
        fake.active()
            .iter()
            .map(|r| r.instance.clone())
            .collect::<Vec<_>>()
            == ["Desk Amp"]
    });
    // The model name is kept: an empty device name falls back to it.
    a.set_device_name("");
    eventually("model name", || {
        fake.active()
            .iter()
            .map(|r| r.instance.clone())
            .collect::<Vec<_>>()
            == ["Model 2"]
    });
    // Dropping never blocks; the thread withdraws.
    drop(a);
    eventually("goodbye", || fake.active().is_empty());
}

#[tokio::test]
async fn announcement_changed_and_close() {
    let fake = Fake::two_links();
    let mut a = Announcement::start(&fake, AMP, "", &[Listener::tcp(addr("0.0.0.0:65000"))]);
    while a.state().instance.is_none() {
        assert!(a.changed().await);
    }
    assert_eq!(a.state().services.len(), 1);
    tokio::task::spawn_blocking(move || a.close())
        .await
        .unwrap();
    assert!(fake.active().is_empty());
}

// ---- the engine stopping ----------------------------------------------------

#[test]
fn a_stopped_engine_ends_a_blocking_browse_for_good() {
    let fake = Fake::two_links();
    let mut b = BlockingBrowser::start(&fake, BrowseOptions::default()).unwrap();
    fake.stop_in(ms(100));
    assert_eq!(b.next(Duration::MAX), Err(EngineError::Stopped));
    assert_eq!(b.next(Duration::MAX), Err(EngineError::Stopped));
    // No time passed in a spin: the stop came at 100 ms.
    assert!(fake.now() < ms(200), "{:?}", fake.now());
}

#[test]
fn a_wait_of_any_length_does_not_overflow() {
    let fake = Fake::two_links();
    let mut b = BlockingBrowser::start(&fake, BrowseOptions::default()).unwrap();
    fake.announce_in(ms(10), tcp_service(AMP, "amp.local", 10));
    assert!(matches!(
        b.next(Duration::MAX),
        Ok(Some(DeviceEvent::Found(_)))
    ));
    let mut options = FindOptions::default();
    options.timeout = Duration::MAX;
    options.settle = Duration::MAX;
    let found = find_blocking(&fake, AMP, &options);
    // Settle never ends before the timeout, which is the longest there
    // is: found, at the end of time, without a panic.
    assert!(found.is_ok(), "{found:?}");
}

#[test]
fn a_stopped_engine_ends_a_find_at_once() {
    let fake = Fake::two_links();
    fake.stop_in(ms(500));
    let start = fake.now();
    let err = find_blocking(&fake, AMP, &FindOptions::default()).unwrap_err();
    assert_eq!(err, FindError::Engine(EngineError::Stopped));
    assert!(fake.now() - start < ms(600), "{:?}", fake.now() - start);
    // Stopped before it starts: the same.
    assert_eq!(
        find_blocking(&fake, AMP, &FindOptions::default()).unwrap_err(),
        FindError::Engine(EngineError::Stopped)
    );
}

#[tokio::test]
async fn a_stopped_engine_ends_the_async_browse_find_and_connector() {
    let fake = Fake::two_links();
    let mut b = DeviceBrowser::start(&fake, BrowseOptions::default());
    fake.announce_in(ms(10), tcp_service(AMP, "amp.local", 10));
    assert!(matches!(b.next().await, Ok(DeviceEvent::Found(_))));
    fake.stop();
    assert_eq!(b.next().await, Err(EngineError::Stopped));
    assert_eq!(b.next().await, Err(EngineError::Stopped));
    assert_eq!(
        find(&fake, AMP, &FindOptions::default()).await.unwrap_err(),
        FindError::Engine(EngineError::Stopped)
    );
    let c = Connector::new(&fake, AMP);
    assert_eq!(
        c.resolve().await.unwrap_err(),
        FindError::Engine(EngineError::Stopped)
    );
}

#[tokio::test]
async fn the_async_browse_reports_found_and_lost() {
    let fake = Fake::two_links();
    let mut b = DeviceBrowser::start(&fake, BrowseOptions::default());
    fake.announce_in(ms(10), tcp_service(AMP, "amp.local", 10));
    let Ok(DeviceEvent::Found(r)) = b.next().await else {
        panic!()
    };
    assert_eq!(r.instance(), AMP);
    fake.lose_in(ms(10), "_oca._tcp", AMP, 2);
    assert_eq!(
        b.next().await,
        Ok(DeviceEvent::Lost {
            instance: AMP.into()
        })
    );
    drop(b);
    eventually("the browse thread stopped", || fake.open_browses() == 0);
}

// ---- waking, stopping, cancelling ------------------------------------------

/// An engine that wakes the announcement: once live and settled, its
/// thread looks at nothing until an event (here, for 300 ms of real time,
/// six 50 ms ticks under the old loop); a conflict reaches it at once.
#[test]
fn an_idle_announcement_waits_for_the_engines_events() {
    let fake = Fake::two_links();
    let a = Announcement::start(
        &fake,
        AMP,
        "",
        &[
            Listener::tcp(addr("0.0.0.0:65000")),
            Listener::websocket(addr("0.0.0.0:65001"), None),
        ],
    );
    eventually("registered", || fake.active().len() == 2);
    fake.all_live();
    eventually("live", || a.state().live);
    // Settled: the last state is published; then nothing.
    std::thread::sleep(ms(50));
    let looks = fake.looks();
    std::thread::sleep(ms(300));
    assert_eq!(fake.looks(), looks, "the idle thread looked again");
    // An event wakes it: the sibling follows well within one idle tick.
    let start = std::time::Instant::now();
    fake.conflict(Transport::Tcp);
    eventually("the WebSocket service follows", || {
        let active = fake.active();
        active.len() == 2 && active.iter().all(|r| r.instance == "Stage Left Amp (2)")
    });
    assert!(start.elapsed() < IDLE_TICK, "{:?}", start.elapsed());
}

/// An engine that gives no wake (as `AnywayEngine`): ticks while
/// probing, then only every `IDLE_TICK`.
#[test]
fn without_wakes_an_idle_announcement_looks_only_each_idle_tick() {
    let fake = Fake::two_links().without_wakes();
    let a = Announcement::start(&fake, AMP, "", &[Listener::tcp(addr("0.0.0.0:65000"))]);
    eventually("registered", || fake.active().len() == 1);
    fake.all_live();
    eventually("live", || a.state().live);
    std::thread::sleep(ms(50));
    let looks = fake.looks();
    std::thread::sleep(ms(300));
    assert_eq!(fake.looks(), looks, "looked within 300 ms of settling");
    // A rename is still followed, by the idle tick.
    fake.conflict(Transport::Tcp);
    eventually("renamed in the state", || {
        a.state().instance.as_deref() == Some("Stage Left Amp (2)")
    });
}

#[test]
fn an_engine_stopped_underneath_ends_the_announcement() {
    for fake in [Fake::two_links(), Fake::two_links().without_wakes()] {
        let a = Announcement::start(&fake, AMP, "", &[Listener::tcp(addr("0.0.0.0:65000"))]);
        eventually("registered", || fake.active().len() == 1);
        fake.all_live();
        eventually("live", || a.state().live);
        fake.stop();
        // The idle tick bounds it without wakes; a wake makes it at once.
        let mut s = a.state();
        for _ in 0..(IDLE_TICK.as_millis() / 10 + 200) {
            s = a.state();
            if s.stopped {
                break;
            }
            std::thread::sleep(ms(10));
        }
        assert!(s.stopped, "{s:?}");
        assert!(!s.live && s.services.is_empty(), "{s:?}");
        assert_eq!(s.ended, Some(AnnouncementEnd::Engine(EngineError::Stopped)));
    }
}

#[test]
fn a_panic_in_the_announcement_thread_is_reported_as_stopped() {
    let fake = Fake::two_links();
    let a = Announcement::start(&fake, AMP, "", &[Listener::tcp(addr("0.0.0.0:65000"))]);
    eventually("registered", || fake.active().len() == 1);
    fake.panic_next_look("the fake engine broke");
    eventually("stopped", || a.state().stopped);
    let s = a.state();
    assert!(!s.live && s.services.is_empty(), "{s:?}");
    match s.ended {
        Some(AnnouncementEnd::Panicked(text)) => {
            assert!(text.contains("the fake engine broke"), "{text}")
        }
        other => panic!("{other:?}"),
    }
    // Withdrawn as it unwound.
    eventually("goodbye", || fake.active().is_empty());
}

#[test]
fn closing_says_closed() {
    let fake = Fake::two_links();
    let a = Announcement::start(&fake, AMP, "", &[Listener::tcp(addr("0.0.0.0:65000"))]);
    let state = a.subscribe();
    a.close();
    let s = state.borrow().clone();
    assert!(s.stopped);
    assert_eq!(s.ended, Some(AnnouncementEnd::Closed));
}

/// A find whose future is dropped ends its thread promptly, not at its
/// timeout (a day of the engine's time here).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_finds_leave_no_threads() {
    let fake = Fake::two_links();
    let mut options = FindOptions::default();
    options.timeout = Duration::from_secs(24 * 3600);
    for _ in 0..100 {
        let f = find(&fake, AMP, &options);
        assert!(tokio::time::timeout(ms(1), f).await.is_err());
    }
    let start = std::time::Instant::now();
    while fake.clones() > 1 && start.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(ms(10)).await;
    }
    assert_eq!(fake.clones(), 1, "find threads still hold the engine");
    assert_eq!(fake.open_browses(), 0);
}

/// The same for a connector's resolve: the find stops when the caller
/// gives up, and the connector's thread takes the next.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_resolve_ends_its_find() {
    let fake = Fake::two_links();
    let mut options = FindOptions::default();
    options.timeout = Duration::from_secs(24 * 3600);
    let c = Connector::with_options(&fake, AMP, options);
    // Fewer than the four a connector holds waiting: none refused.
    for _ in 0..3 {
        assert!(tokio::time::timeout(ms(1), c.resolve()).await.is_err());
    }
    let start = std::time::Instant::now();
    while fake.open_browses() > 0 && start.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(ms(10)).await;
    }
    assert_eq!(fake.open_browses(), 0);
    drop(c);
    let start = std::time::Instant::now();
    while fake.clones() > 1 && start.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(ms(10)).await;
    }
    assert_eq!(fake.clones(), 1);
}

// ---- the Anyway keys ------------------------------------------------------

fn anyway_keys() -> AnywayKeys {
    AnywayKeys::new([0x3f; 16], 0x1003, 0x1, "1.2.345")
}

#[test]
fn every_service_carries_the_anyway_keys_in_order() {
    let fake = Fake::two_links();
    let listeners = [
        Listener::tcp(addr("0.0.0.0:65000")),
        Listener::websocket(addr("0.0.0.0:65001"), Some("/oca")),
        Listener::websocket(addr("0.0.0.0:65002"), None),
    ];
    let a = Announcer::start_with(&fake, AMP, "", &listeners, Some(&anyway_keys())).unwrap();
    // 65002 is a second WebSocket port: skipped, as before.
    assert_eq!(a.skipped().len(), 1);
    let regs = fake.active();
    assert_eq!(regs.len(), 2);
    for (reg, path) in [(&regs[0], None), (&regs[1], Some("/oca"))] {
        let t = Txt::parse(reg.ad.txt.clone());
        assert_eq!(t.anyway(), Some(anyway_keys()));
        assert_eq!(t.ws_path(), Ok(path.unwrap_or("/")));
        let names: Vec<String> = reg
            .ad
            .txt
            .iter()
            .map(|s| {
                String::from_utf8_lossy(s)
                    .split('=')
                    .next()
                    .unwrap()
                    .to_string()
            })
            .collect();
        let mut want = vec!["txtvers", "protovers"];
        want.extend(path.map(|_| "path"));
        want.extend(["anyway", "aid", "caps", "st", "fw"]);
        assert_eq!(names, want);
    }
}

#[test]
fn bad_keys_are_refused_before_anything_is_announced() {
    let fake = Fake::two_links();
    let bad = AnywayKeys::new([0; 16], 0, 0, "1.0 beta");
    let r = Announcer::start_with(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
        Some(&bad),
    );
    assert_eq!(r.err(), Some(AnywayKeyError::Fw));
    assert!(fake.regs().is_empty());
}

#[test]
fn changed_keys_update_the_record_in_place() {
    let fake = Fake::two_links();
    let mut a = Announcer::start_with(
        &fake,
        AMP,
        "",
        &[
            Listener::tcp(addr("0.0.0.0:65000")),
            Listener::websocket(addr("0.0.0.0:65001"), None),
        ],
        Some(&anyway_keys()),
    )
    .unwrap();
    fake.all_live();
    let before: Vec<u64> = fake.regs().iter().map(|r| r.id).collect();
    assert_eq!(a.set_anyway(Some(&anyway_keys())), Ok(false));
    assert_eq!(fake.regs().iter().map(|r| r.updates).sum::<u32>(), 0);
    // A state bit changes (a claim, a lock): the same registrations, no
    // goodbye, no new probe, the new record.
    let mut next = anyway_keys();
    next.st = 0x11;
    assert_eq!(a.set_anyway(Some(&next)), Ok(true));
    let regs = fake.regs();
    assert_eq!(regs.iter().map(|r| r.id).collect::<Vec<_>>(), before);
    assert!(regs
        .iter()
        .all(|r| !r.withdrawn && r.live && r.updates == 1));
    for r in &regs {
        assert_eq!(Txt::parse(r.ad.txt.clone()).anyway(), Some(next.clone()));
    }
    assert_eq!(a.anyway(), Some(&next));
    // A bad value changes nothing.
    let bad = AnywayKeys::new([0; 16], 0, 0, "");
    assert_eq!(a.set_anyway(Some(&bad)), Err(AnywayKeyError::Fw));
    assert_eq!(a.anyway(), Some(&next));
    // None takes the keys off, in place.
    assert_eq!(a.set_anyway(None), Ok(true));
    assert_eq!(fake.regs()[0].ad.txt, tcp_txt());
    assert_eq!(fake.regs().len(), 2);
    // A rename afterwards still carries the plan's current record.
    fake.conflict(Transport::Tcp);
    a.poll();
    assert!(fake.active().iter().all(|r| r.ad.txt.len() <= 3));
}

#[test]
fn an_engine_that_cannot_update_gets_a_new_registration() {
    let fake = Fake::two_links().without_updates();
    let mut a = Announcer::start_with(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
        Some(&anyway_keys()),
    )
    .unwrap();
    let mut next = anyway_keys();
    next.st = 0x11;
    assert_eq!(a.set_anyway(Some(&next)), Ok(true));
    let active = fake.active();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].instance, AMP);
    assert_eq!(Txt::parse(active[0].ad.txt.clone()).anyway(), Some(next));
}

#[test]
fn at_most_ten_updates_a_minute_and_the_latest_keys_win() {
    let fake = Fake::two_links();
    let mut a = Announcer::start_with(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
        Some(&anyway_keys()),
    )
    .unwrap();
    fake.all_live();
    let with = |st| {
        let mut k = anyway_keys();
        k.st = st;
        k
    };
    for st in 1..=10 {
        assert_eq!(a.set_anyway(Some(&with(0x100 + st))), Ok(true), "{st}");
    }
    assert_eq!(fake.regs()[0].updates, 10);
    // The eleventh and twelfth wait: nothing is sent, the last is kept.
    assert_eq!(a.set_anyway(Some(&with(0x200))), Ok(false));
    assert_eq!(a.set_anyway(Some(&with(0x201))), Ok(false));
    assert!(a.anyway_pending());
    assert_eq!(fake.regs()[0].updates, 10);
    a.poll();
    assert_eq!(fake.regs()[0].updates, 10);
    // Setting back what is announced cancels the wait.
    assert_eq!(a.set_anyway(Some(&with(0x10a))), Ok(false));
    assert!(!a.anyway_pending());
    assert_eq!(a.set_anyway(Some(&with(0x201))), Ok(false));
    // Once the minute has passed, poll sends the latest only.
    fake.advance(Duration::from_secs(61));
    a.poll();
    assert!(!a.anyway_pending());
    let regs = fake.regs();
    assert_eq!(regs[0].updates, 11);
    assert_eq!(
        Txt::parse(regs[0].ad.txt.clone()).anyway(),
        Some(with(0x201))
    );
    assert_eq!(a.anyway(), Some(&with(0x201)));
}

#[test]
fn a_renamed_announcement_keeps_its_keys() {
    let fake = Fake::two_links();
    let mut a = Announcer::start_with(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
        Some(&anyway_keys()),
    )
    .unwrap();
    assert!(a.set_device_name("Desk Amp"));
    let active = fake.active();
    assert_eq!(active[0].instance, "Desk Amp");
    assert_eq!(
        Txt::parse(active[0].ad.txt.clone()).anyway(),
        Some(anyway_keys())
    );
}

#[test]
fn the_self_driving_announcement_takes_keys_and_changes() {
    let fake = Fake::two_links();
    let a = Announcement::start_with(
        &fake,
        AMP,
        "",
        &[Listener::tcp(addr("0.0.0.0:65000"))],
        Some(&anyway_keys()),
    )
    .unwrap();
    eventually("registered with the keys", || {
        fake.active()
            .first()
            .is_some_and(|r| Txt::parse(r.ad.txt.clone()).anyway() == Some(anyway_keys()))
    });
    let mut next = anyway_keys();
    next.caps = 0x3;
    assert_eq!(a.set_anyway(Some(&next)), Ok(()));
    eventually("announced again with the new caps", || {
        let active = fake.active();
        active.len() == 1 && Txt::parse(active[0].ad.txt.clone()).anyway() == Some(next.clone())
    });
    assert_eq!(
        a.set_anyway(Some(&AnywayKeys::new([0; 16], 0, 0, ""))),
        Err(AnywayKeyError::Fw)
    );
}
