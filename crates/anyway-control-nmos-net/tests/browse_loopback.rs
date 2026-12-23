// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The browses over real sockets, on loopback only: every driver is
//! started by `anyway_dns::driver::Mdns::start_for_test` (its `test-hooks`
//! feature), on a group and a port of this file's own, never 224.0.0.251
//! or 5353, with a multicast time to live of 0. Ignored, as
//! anyway-control-discovery's: run with `AES70_MDNS_TESTS=1` and
//! `-- --ignored`.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyway_control_nmos::controller::mirror::{Config, Failure};
use anyway_control_nmos::controller::sources::{Limits, Standing};
use anyway_control_nmos_net::controller::browse::{
    config, Admits, Door, Look, ToRegister, NODES_AFTER, NODE_TYPE, QUERY_TYPE, REGISTER_TYPE,
};
use anyway_control_nmos_net::controller::reader::Reader;
use anyway_control_nmos_net::controller::transport::{
    Heard, HttpCall, HttpEnd, Later, Socket, Transport,
};
use anyway_dns::driver::{Mdns, Registration, TestNetwork};
use anyway_dns::responder::ServiceSpec;
use anyway_dns::sd::ServiceType;
use anyway_dns::{Name, Txt};

fn enabled() -> bool {
    let on = std::env::var("AES70_MDNS_TESTS").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipped: set AES70_MDNS_TESTS=1 to run");
    }
    on
}

fn driver(test: u8, host: &str) -> Mdns {
    let mut config = config();
    config.host = Some(Name::new(host).unwrap());
    let network = TestNetwork {
        group: Ipv4Addr::new(239, 255, 70, test),
        port: 47700 + u16::from(test),
    };
    Mdns::start_for_test(config, network).expect("a test driver starts")
}

fn announce(mdns: &Mdns, kind: &str, name: &str, port: u16, txt: &[&str]) -> Registration {
    let mut spec = ServiceSpec::new(name, ServiceType::new(kind, "local").unwrap(), port);
    spec.txt = Txt::new(txt).unwrap();
    mdns.register(spec).unwrap()
}

const fn at(port: u16) -> SocketAddr {
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), port)
}

/// Nothing answers.
struct Nobody;

impl Transport for Nobody {
    fn http(&self, _: HttpCall, _: Heard) -> Later<'static, HttpEnd> {
        Box::pin(async { HttpEnd::Failed(Failure::NoConnection) })
    }

    fn open(
        &self,
        _: SocketAddr,
        _: String,
        _: Duration,
    ) -> Later<'static, Option<Box<dyn Socket>>> {
        Box::pin(async { None })
    }
}

fn reader() -> Reader {
    Reader::start(Arc::new(Nobody), Config::default(), Limits::default(), 1)
}

/// Waits until it is so, at most 15 s (a responder is live after about
/// 0.8 s; a loaded machine is slower).
fn wait(what: &str, so: impl Fn() -> bool) {
    let from = Instant::now();
    while !so() {
        assert!(from.elapsed() < Duration::from_secs(15), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("{what}: {:?}", from.elapsed());
}

const GOOD: [&str; 4] = [
    "api_proto=http",
    "api_ver=v1.2,v1.3",
    "api_auth=false",
    "pri=10",
];

fn read(r: &Reader) -> Vec<SocketAddr> {
    r.with(|s| s.mirrors().map(|m| m.source().addr).collect())
}

fn all() -> Admits {
    Arc::new(|_| true)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn registries_and_nodes_are_found_and_looking_announces_nothing() {
    if !enabled() {
        return;
    }
    let (theirs, ours) = (driver(9, "site-test.local"), driver(9, "look-test.local"));
    let node = announce(&theirs, NODE_TYPE, "Stagebox", 49101, &GOOD[..3]);
    let _https = announce(
        &theirs,
        NODE_TYPE,
        "Closed box",
        49102,
        &["api_proto=https", "api_ver=v1.3", "api_auth=false"],
    );
    let r = reader();
    // (One's own listener is announced too, and is not to be called.)
    let _own = announce(&theirs, NODE_TYPE, "Ourselves", 49103, &GOOD[..3]);
    let admits: Admits = Arc::new(|a| a.port() != 49103);
    let from = Instant::now();
    let look = Look::start(&ours, None, &Door::default(), r.clone(), admits).unwrap();

    // No registry: the Nodes themselves, and not at once.
    wait("the Node is read", || read(&r) == [at(49101)]);
    assert!(from.elapsed() >= NODES_AFTER);
    wait("the closed one is counted", || look.nodes_not_usable() == 1);

    // A registry is announced, and does not answer: it is tried, and takes
    // nothing away.
    let q = announce(&theirs, QUERY_TYPE, "Hall A", 49110, &GOOD);
    let both = [at(49110), at(49101)];
    wait("the registry is tried", || read(&r) == both);
    assert_eq!(look.label(at(49110)).as_deref(), Some("Hall A"));
    assert!(look.others_like_it().is_empty());
    let q2 = announce(&theirs, QUERY_TYPE, "Hall B", 49111, &GOOD);
    wait("the other is known", || !look.others_like_it().is_empty());
    let now = read(&r);
    assert!(now.len() == 2 && now[1] == at(49101), "{now:?}");
    assert_eq!(look.nodes_not_usable(), 1);

    // A person names one that nobody announces: it alone is read, and no
    // Nodes are looked for. And takes it back.
    look.set_named(&[at(49120)]);
    wait("the named one is read", || read(&r) == [at(49120)]);
    wait("no Nodes are looked for", || look.nodes_not_usable() == 0);
    look.set_named(&[]);
    wait("one that was found is tried, and the Node read", || {
        let read = read(&r);
        read.len() == 2 && read[0].port() < 49120 && read[1] == at(49101)
    });

    // Both say goodbye, and never answered.
    q.unregister();
    q2.unregister();
    wait("the Node alone is read", || read(&r) == [at(49101)]);
    // The Node goes too.
    node.unregister();
    wait("nothing is read", || read(&r).is_empty());

    // Whoever looks has said nothing about itself.
    let stats = ours.stats().unwrap();
    println!("looking: {} packets sent", stats.sent);
    let watcher = theirs
        .browse(
            [NODE_TYPE, QUERY_TYPE, REGISTER_TYPE]
                .map(|t| ServiceType::new(t, "local").unwrap())
                .to_vec(),
        )
        .unwrap();
    while let Some(e) = watcher.recv_timeout(Duration::from_secs(2)) {
        assert!(!format!("{e:?}").contains("look-test"), "{e:?}");
    }

    // The driver stops: it is known.
    assert!(look.is_running());
    ours.shutdown();
    wait("the end is known", || !look.is_running());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_registry_that_answers_outlives_its_announcement() {
    if !enabled() {
        return;
    }
    let (theirs, ours) = (driver(10, "site-test.local"), driver(10, "look-test.local"));
    // To register with: `live` is the registration's own word.
    let live = Arc::new(AtomicU64::new(1));
    let word = Arc::clone(&live);
    let is_live = move |_| word.load(Ordering::Relaxed) == 1;
    let to = ToRegister::start(&ours, None, &Door::default(), all(), is_live, 1).unwrap();
    let list = to.list();
    let names = || -> Vec<String> { list.borrow().iter().map(|r| r.name.clone()).collect() };
    let hall = announce(&theirs, REGISTER_TYPE, "Hall A", 49130, &GOOD);
    let bench = [
        "api_proto=http",
        "api_ver=v1.3",
        "api_auth=false",
        "pri=100",
    ];
    let _dev = announce(&theirs, REGISTER_TYPE, "Bench", 49131, &bench);
    wait("it is listed", || names() == ["127.0.0.1:49130"]);
    // It was asked at least once whether it answers.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    hall.unregister();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(names(), ["127.0.0.1:49130"]);
    to.set_named(&[at(49140)]);
    wait("the named one", || names() == ["127.0.0.1:49140"]);
    let from = Instant::now();
    drop(to);
    assert!(
        from.elapsed() < Duration::from_secs(1),
        "{:?}",
        from.elapsed()
    );

    // The Reader's own registry that never answered goes at once; what
    // stands is told by the list.
    let r = reader();
    let look = Look::start(&ours, None, &Door::default(), r.clone(), all()).unwrap();
    let q = announce(&theirs, QUERY_TYPE, "Hall A", 49150, &GOOD);
    wait("read", || read(&r) == [at(49150)]);
    assert!(r.with(|s| matches!(s.registries().next(), Some((_, Standing::Read(_))))));
    q.unregister();
    wait("gone", || read(&r).is_empty());
    drop(look);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn dead_registries_there_first_do_not_keep_the_right_one_out() {
    // The review of 2673714. A test of the rules alone had handed the list
    // over again and again; `Look` does so only when it has changed, and
    // with sixteen dead ones there first the right one was never tried.
    if !enabled() {
        return;
    }
    let theirs = [
        driver(11, "one-test.local"),
        driver(11, "two-test.local"),
        driver(11, "three-test.local"),
    ];
    let ours = driver(11, "look-test.local");
    let mut limits = Limits::default();
    // Long enough for the right one to be known before the first is given
    // up.
    limits.try_for = Duration::from_secs(6);
    let r = Reader::start(Arc::new(Nobody), Config::default(), limits, 1);
    let look = Look::start(&ours, None, &Door::default(), r.clone(), all()).unwrap();
    let dead: Vec<Registration> = (0..16)
        .map(|n| {
            let name = format!("Dead {n}");
            announce(&theirs[n % 2], QUERY_TYPE, &name, 49160 + n as u16, &GOOD)
        })
        .collect();
    let listed = || r.with(|s| s.registries().count());
    wait("sixteen are listed", || listed() == 16);
    // It comes before they were tried, and after that the list does not
    // change any more.
    let _good = announce(&theirs[2], QUERY_TYPE, "Hall A", 49190, &GOOD);
    wait("the right one is known", || {
        look.label(at(49190)).as_deref() == Some("Hall A")
    });
    // It has no place on the list: the first of the sixteen is still tried.
    assert!(
        r.with(|s| s.standing(at(49190))).is_none(),
        "listed at once"
    );
    // Nothing more is announced. When that one is given up, it has a place,
    // and with it its turn.
    wait("the right one is listed", || {
        r.with(|s| s.standing(at(49190))).is_some()
    });
    assert_eq!(r.with(|s| s.not_listed().0), 1);
    drop(dead);
}
