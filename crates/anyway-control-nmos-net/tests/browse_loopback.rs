// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The browses over real sockets, on loopback only: every driver is
//! started by `anyway_dns::driver::Mdns::start_for_test` (its `test-hooks`
//! feature), on a group and a port of this file's own, never 224.0.0.251
//! or 5353, with a multicast time to live of 0. Ignored, as
//! anyway-control-discovery's: run with `AES70_MDNS_TESTS=1` and
//! `-- --ignored`.
//! Those with a DNS server need a default route, over which nothing is sent.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyway_control_nmos::controller::link::{At, Via};
use anyway_control_nmos::controller::mirror::{Config, Failure};
use anyway_control_nmos::controller::sources::{Limits, Standing};
use anyway_control_nmos_net::controller::browse::{
    config, Admits, Dns, Door, Look, ToRegister, MULTICAST_AFTER, NODES_AFTER, NODE_TYPE,
    QUERY_TYPE, REGISTER_TYPE,
};
use anyway_control_nmos_net::controller::reader::Reader;
use anyway_control_nmos_net::controller::transport::{
    Heard, HttpCall, HttpEnd, Later, Socket, Transport,
};
use anyway_dns::driver::{DnsBrowseConfig, Mdns, Registration, TestNetwork};
use anyway_dns::responder::ServiceSpec;
use anyway_dns::sd::ServiceType;
use anyway_dns::{Message, Name, Record, RecordData, Txt};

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

    fn open(&self, _: At, _: String, _: Duration) -> Later<'static, Option<Box<dyn Socket>>> {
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
    r.with(|s| s.mirrors().map(|m| m.source().addr.addr).collect())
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

/// Where the DNS server's registry is: in a private network, and nobody's.
const BY_DNS: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::new(100, 64, 0, 7)), 49200);

/// A DNS server on loopback for `example.com`. While `has` says so it names
/// one registry of each kind at [`BY_DNS`]; otherwise there is none.
fn dns_server(has: Arc<AtomicU64>) -> DnsBrowseConfig {
    let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut config = DnsBrowseConfig::default();
    config.servers = Some(vec![server.local_addr().unwrap()]);
    config.domains = Some(vec![Name::new("example.com").unwrap()]);
    let std::net::IpAddr::V4(ip) = BY_DNS.ip() else {
        unreachable!()
    };
    let name = |text: &str| Name::new(text).unwrap();
    let host = name("hall.example.com");
    let mut zone = vec![Record::new(host.clone(), 0, RecordData::A(ip))];
    for kind in [QUERY_TYPE, REGISTER_TYPE] {
        let one = name(&format!("Hall.{kind}.example.com"));
        let srv = RecordData::Srv {
            priority: 0,
            weight: 0,
            port: BY_DNS.port(),
            target: host.clone(),
        };
        let list = name(&format!("{kind}.example.com"));
        zone.push(Record::new(list, 0, RecordData::Ptr(one.clone())));
        zone.push(Record::new(one.clone(), 0, srv));
        zone.push(Record::new(
            one,
            0,
            RecordData::Txt(Txt::new(GOOD).unwrap()),
        ));
    }
    std::thread::spawn(move || {
        let mut buf = [0; 2048];
        while let Ok((length, from)) = server.recv_from(&mut buf) {
            let mut m = Message::parse(&buf[..length]).unwrap();
            (m.response, m.edns) = (true, None);
            if has.load(Ordering::Relaxed) == 1 {
                let of = zone.iter().filter(|r| m.questions[0].answered_by(r));
                m.answers = of.cloned().collect();
            } else {
                m.rcode = 3;
            }
            server.send_to(&m.write().unwrap(), from).unwrap();
        }
    });
    config
}

/// IS-04 v1.3 "Discovery", "Unicast vs. Multicast DNS-SD", for a controller
/// and for one's own Node.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_dns_server_is_asked_first_and_multicast_when_it_names_none() {
    if !enabled() {
        return;
    }
    let (theirs, ours) = (driver(12, "site-test.local"), driver(12, "look-test.local"));
    // Both announce themselves, with a better priority than the server's.
    let first = ["api_proto=http", "api_ver=v1.3", "api_auth=false", "pri=0"];
    let _query = announce(&theirs, QUERY_TYPE, "Loud", 49210, &first);
    let _register = announce(&theirs, REGISTER_TYPE, "Loud", 49211, &first);
    // (They are live before anybody looks.)
    tokio::time::sleep(Duration::from_secs(3)).await;

    // The server names one, and it answers: no other is looked for.
    let names = |to: &ToRegister| -> Vec<String> {
        {
            let of = |name: &str| At::from_name(name).unwrap().addr.to_string();
            to.list().borrow().iter().map(|r| of(&r.name)).collect()
        }
    };
    let by_dns = BY_DNS.to_string();
    let config = dns_server(Arc::new(AtomicU64::new(1)));
    let door = Door::default();
    let answers = |addr| addr == BY_DNS;
    let to =
        ToRegister::start(&ours, Some(config.clone().into()), &door, all(), answers, 1).unwrap();
    wait("to register: the server's", || {
        names(&to) == [by_dns.clone()]
    });
    tokio::time::sleep(MULTICAST_AFTER * 3).await;
    assert_eq!(names(&to), std::slice::from_ref(&by_dns));
    assert!(door.is_named_by_dns(BY_DNS.ip()));
    drop(to);

    // It names one that does not answer. Here we depart from IS-04: the other
    // is looked for all the same, after the server's.
    let silent = |_| false;
    let to =
        ToRegister::start(&ours, Some(config.clone().into()), &door, all(), silent, 1).unwrap();
    let both = [by_dns, at(49211).to_string()];
    wait("to register: the other too", || names(&to) == both);
    drop(to);
    let r = reader();
    let look = Look::start(&ours, Some(config.into()), &door, r.clone(), all()).unwrap();
    wait("to read: the server's is tried first", || {
        read(&r) == [BY_DNS]
    });
    let listed =
        || -> Vec<SocketAddr> { look.listed().iter().map(|l| l.registry.addr.addr).collect() };
    wait("to read: both are listed", || {
        listed() == [BY_DNS, at(49210)] || listed() == [at(49210), BY_DNS]
    });
    drop(look);

    // It says that there is none: multicast at once.
    let config = dns_server(Arc::new(AtomicU64::new(0)));
    let to =
        ToRegister::start(&ours, Some(config.clone().into()), &door, all(), silent, 1).unwrap();
    wait("to register: by multicast", || {
        names(&to) == [at(49211).to_string()]
    });
    let r = reader();
    let _look = Look::start(&ours, Some(config.into()), &door, r.clone(), all()).unwrap();
    wait("to read: by multicast", || read(&r) == [at(49210)]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_registry_that_the_dns_server_names_no_more_goes() {
    if !enabled() {
        return;
    }
    let ours = driver(13, "look-test.local");
    let has = Arc::new(AtomicU64::new(1));
    let mut config = dns_server(Arc::clone(&has));
    // (Its records live for 0 s: asked again after the shortest pause.)
    (config.limits.soonest, config.limits.latest) = (1_000, 1_000);
    let door = Door::default();
    let to = ToRegister::start(&ours, Some(config.into()), &door, all(), |_| false, 1).unwrap();
    let list = to.list();
    wait("it is listed", || list.borrow().len() == 1);
    has.store(0, Ordering::Relaxed);
    wait("it is gone", || list.borrow().is_empty());
    has.store(1, Ordering::Relaxed);
    wait("it is back, by itself", || list.borrow().len() == 1);
}

/// A list asks the Door for each device while it holds the Reader's list,
/// and the search asks the Reader what answers: neither may wait for the
/// other.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_list_and_the_search_do_not_wait_for_each_other() {
    if !enabled() {
        return;
    }
    let ours = driver(14, "look-test.local");
    let config = dns_server(Arc::new(AtomicU64::new(1)));
    let door = Door::default();
    let r = reader();
    let look = Look::start(&ours, Some(config.into()), &door, r.clone(), all()).unwrap();
    // (Dropping it waits for its thread: not where that hangs.)
    let look = std::mem::ManuallyDrop::new(look);
    wait("it is listed", || look.listed().len() == 1);
    let rounds = Arc::new(AtomicU64::new(0));
    let over = Arc::new(AtomicU64::new(0));
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let (r, door) = (r.clone(), door.clone());
            let (rounds, over) = (Arc::clone(&rounds), Arc::clone(&over));
            std::thread::spawn(move || {
                while over.load(Ordering::Relaxed) == 0 {
                    r.with(|_| assert!(door.is_named_by_dns(BY_DNS.ip())));
                    let addr = BY_DNS;
                    r.with(|_| {
                        door.way(At {
                            addr,
                            via: Via::Routes,
                        })
                    });
                    rounds.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .collect();
    for _ in 0..8 {
        let before = rounds.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let now = rounds.load(Ordering::Relaxed);
        assert!(now > before + 1, "they wait for each other");
        assert!(look.is_running(), "a lock in a wrong order");
    }
    over.store(1, Ordering::Relaxed);
    for thread in threads {
        thread.join().unwrap();
    }
    drop(std::mem::ManuallyDrop::into_inner(look));
}

/// With [`Dns::strict`]: no browse by multicast beside a DNS server that names
/// a registry, though that one is silent; and where both were asked, one order
/// of priority.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn strictly_the_dns_servers_word_ends_the_search_and_priority_decides() {
    if !enabled() {
        return;
    }
    let (theirs, ours) = (driver(15, "site-test.local"), driver(15, "look-test.local"));
    let first = ["api_proto=http", "api_ver=v1.3", "api_auth=false", "pri=0"];
    let _register = announce(&theirs, REGISTER_TYPE, "Loud", 49211, &first);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let has = Arc::new(AtomicU64::new(1));
    let mut config = dns_server(Arc::clone(&has));
    (config.limits.soonest, config.limits.latest) = (1_000, 1_000);
    let strict = |strict| Dns {
        config: config.clone(),
        strict,
    };
    let names = |to: &ToRegister| -> Vec<String> {
        {
            let of = |name: &str| At::from_name(name).unwrap().addr.to_string();
            to.list().borrow().iter().map(|r| of(&r.name)).collect()
        }
    };
    let (by_dns, loud) = (BY_DNS.to_string(), at(49211).to_string());
    let door = Door::default();
    let start = |dns| ToRegister::start(&ours, Some(dns), &door, all(), |_| false, 1).unwrap();
    let to = start(strict(true));
    wait("the server's", || names(&to) == [by_dns.clone()]);
    tokio::time::sleep(MULTICAST_AFTER * 3).await;
    assert_eq!(names(&to), std::slice::from_ref(&by_dns));
    // It names none any more: multicast.
    has.store(0, Ordering::Relaxed);
    wait("by multicast", || names(&to) == [loud.clone()]);
    drop(to);
    // As delivered the server's comes first.
    has.store(1, Ordering::Relaxed);
    let to = start(strict(false));
    wait("both, the server's first", || {
        names(&to) == [by_dns.clone(), loud.clone()]
    });
}
