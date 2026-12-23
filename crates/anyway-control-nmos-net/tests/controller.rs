// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The controller's tasks over a made-up network: this repository's own
//! registry, answering through a transport with no sockets, and a hall of
//! devices played by numbers. Time is tokio's paused clock.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyway_control_nmos::api::Request;
use anyway_control_nmos::controller::connect::{
    Config as TakeConfig, Item, Now as IsNow, OperationFault, Outcome, Shown, Side, Target, When,
};
use anyway_control_nmos::controller::mirror::{Closed, Config, Failure, Freshness};
use anyway_control_nmos::controller::sources::{Doubt, Found, Limits, Standing};
use anyway_control_nmos::controller::take::{Entry, Line, Take, TakeFault};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::registry::{self, ConnectionId, Now, Registry};
use anyway_control_nmos::{TaiTime, Uuid};
use anyway_control_nmos_net::controller::reader::Reader;
use anyway_control_nmos_net::controller::taker::{carry_out, carry_out_until, Live};
use anyway_control_nmos_net::controller::transport::{
    Head, Heard, HttpCall, HttpEnd, Later, Socket, Transport,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::Instant;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn id(n: u32) -> Uuid {
    format!("5a5a5a5a-0000-4000-8000-{n:012x}").parse().unwrap()
}

fn all(_: IpAddr) -> bool {
    true
}

const REGISTRY: &str = "192.0.2.5:8010";
const SDP: &str = "v=0\r\no=- 1 1 IN IP4 192.0.2.99\r\ns=Mic\r\nt=0 0\r\n\
m=audio 5004 RTP/AVP 97\r\nc=IN IP4 239.69.1.2/32\r\n\
a=source-filter: incl IN IP4 239.69.1.2 192.0.2.99\r\na=rtpmap:97 L24/48000/2\r\n";

struct World {
    registry: Registry,
    down: bool,
    /// Where each connection's messages go.
    wires: HashMap<ConnectionId, mpsc::UnboundedSender<String>>,
    /// The devices' Receivers that play the Sender.
    on: BTreeMap<SocketAddr, bool>,
    calls: Vec<(String, String)>,
    /// A call to this path panics, to this address says nothing.
    panics: Option<&'static str>,
    dead: Vec<SocketAddr>,
    /// Another device has this one's address.
    another_at: Option<SocketAddr>,
    /// What comes next on a WebSocket makes its task panic.
    socket_panics: Arc<Mutex<bool>>,
    /// A `PATCH` takes this long.
    slow_patch: Duration,
}

#[derive(Clone)]
struct Net {
    world: Arc<Mutex<World>>,
    start: Instant,
}

impl Net {
    fn new() -> Net {
        let mut config = registry::Config::new(Uuid::new_v4([0x77; 16]));
        config.expiry = Duration::from_secs(86_400);
        Net {
            world: Arc::new(Mutex::new(World {
                registry: Registry::new(config).unwrap(),
                down: false,
                wires: HashMap::new(),
                on: BTreeMap::new(),
                calls: Vec::new(),
                panics: None,
                dead: Vec::new(),
                another_at: None,
                socket_panics: Arc::default(),
                slow_patch: Duration::ZERO,
            })),
            start: Instant::now(),
        }
    }

    fn at(&self) -> Now {
        let mono = self.start.elapsed();
        let base: TaiTime = "1800000000:0".parse().unwrap();
        let tai = base.checked_add(TaiTime::from_duration(mono)).unwrap();
        Now::new(tai, mono)
    }

    /// Sends what the registry has to say.
    fn pump(&self, w: &mut World) {
        for o in w.registry.poll(self.at()) {
            if let Some(wire) = w.wires.get(&o.connection) {
                let _ = wire.send(o.text);
            }
        }
    }

    fn register(&self, kind: &str, data: &Value) {
        let mut w = self.world.lock().unwrap();
        let text = json!({"type": kind, "data": data}).to_string();
        let request = Request::new("POST", "/x-nmos/registration/v1.3/resource")
            .with_host(REGISTRY)
            .with_json(text.as_bytes());
        let r = w.registry.handle(&request, self.at());
        let said = String::from_utf8_lossy(&r.body).into_owned();
        assert!(matches!(r.status, 200 | 201), "{kind}: {said}");
        self.pump(&mut w);
    }

    /// The registry goes away, or comes back.
    fn down(&self, down: bool) {
        let mut w = self.world.lock().unwrap();
        w.down = down;
        if down {
            for (connection, _) in std::mem::take(&mut w.wires) {
                w.registry.disconnect(connection);
            }
        }
    }

    /// A device of ours: a Node with one Device and one Receiver, and, for
    /// `n` 0, one Sender with what it sends.
    fn device(&self, n: u32) -> SocketAddr {
        let addr: SocketAddr = format!("192.0.2.{}:80", 100 + n).parse().unwrap();
        let k = n * 10 + 100;
        let core = |i: u32, label: &str| {
            json!({"id": id(i), "version": "1800000000:0", "label": label,
                   "description": "", "tags": {}})
        };
        let with = |mut a: Value, b: Value| {
            let more = b.as_object().unwrap().clone();
            a.as_object_mut().unwrap().extend(more);
            a
        };
        let root = format!("http://{}", addr.ip());
        self.register(
            "node",
            &with(
                core(k, "Node"),
                json!({"href": format!("{root}/"),
            "caps": {}, "services": [], "interfaces": [], "clocks": [],
            "api": {"versions": ["v1.3"], "endpoints": [{"host": addr.ip().to_string(),
                "port": 80, "protocol": "http"}]}}),
            ),
        );
        let controls = json!([{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
            "href": format!("{root}/x-nmos/connection/v1.1/")}]);
        self.register(
            "device",
            &with(
                core(k + 1, "Stagebox"),
                json!({"node_id": id(k),
            "type": "urn:x-nmos:device:generic", "senders": [], "receivers": [],
            "controls": controls}),
            ),
        );
        self.register(
            "receiver",
            &with(
                core(k + 2, "In 1"),
                json!({"device_id": id(k + 1),
            "transport": "urn:x-nmos:transport:rtp.mcast", "interface_bindings": [],
            "subscription": {"sender_id": null, "active": false},
            "format": "urn:x-nmos:format:audio", "caps": {"media_types": ["audio/L24"]}}),
            ),
        );
        if n == 0 {
            self.register(
                "sender",
                &with(
                    core(k + 3, "Mic"),
                    json!({"device_id": id(k + 1),
                "flow_id": null, "transport": "urn:x-nmos:transport:rtp.mcast",
                "interface_bindings": [], "manifest_href": format!("{root}/mic.sdp"),
                "subscription": {"receiver_id": null, "active": true}}),
                ),
            );
        }
        addr
    }

    /// What the device at `call.addr` says.
    fn device_says(w: &mut World, call: &HttpCall) -> (u16, Vec<u8>) {
        let IpAddr::V4(ip) = call.addr.ip() else {
            panic!("{call:?}")
        };
        let k = u32::from(ip.octets()[3] - 100) * 10 + 100;
        let another = w.another_at == Some(call.addr);
        let on = w.on.entry(call.addr).or_insert(false);
        let body = match (call.method, call.target.as_str()) {
            ("GET", "/mic.sdp") => return (200, SDP.as_bytes().to_vec()),
            // (Another one that lists the same Receiver: a copy.)
            ("GET", "/x-nmos/node/v1.3/self") => {
                json!({"id": id(if another { k + 5_000 } else { k })})
            }
            ("PATCH", t) if t.ends_with("/staged") => {
                *on = true;
                json!({})
            }
            ("GET", t) if t.ends_with(&format!("{}/active", id(k + 2))) => json!({
                "sender_id": on.then(|| id(103)), "master_enable": *on,
                "transport_file": {"data": on.then_some(SDP), "type": on.then_some("application/sdp")},
                "transport_params": [{"multicast_ip": on.then_some("239.69.1.2"),
                    "source_ip": on.then_some("192.0.2.99"), "interface_ip": ip.to_string(),
                    "destination_port": 5004, "rtp_enabled": true}],
                "activation": {"mode": null, "requested_time": null, "activation_time": null},
            }),
            _ => return (404, Vec::new()),
        };
        (200, body.to_string().into_bytes())
    }
}

/// `true`: the next look at it panics.
struct Wire(mpsc::UnboundedReceiver<String>, Arc<Mutex<bool>>);

impl Socket for Wire {
    fn next(&mut self, limit: usize) -> Later<'_, Result<String, Closed>> {
        Box::pin(async move {
            let text = self.0.recv().await;
            if *self.1.lock().unwrap() {
                panic!("on purpose, in a socket's task");
            }
            match text {
                Some(text) if text.len() <= limit => Ok(text),
                Some(_) => Err(Closed::TooLarge),
                None => Err(Closed::Other),
            }
        })
    }
}

impl Transport for Net {
    fn http(&self, call: HttpCall, heard: Heard) -> Later<'static, HttpEnd> {
        let net = self.clone();
        Box::pin(async move {
            tokio::time::sleep(ms(5)).await;
            let dead = net.world.lock().unwrap().dead.contains(&call.addr);
            if dead {
                tokio::time::sleep(call.timeout).await;
                return HttpEnd::Failed(Failure::Timeout);
            }
            heard();
            let slow = {
                let mut w = net.world.lock().unwrap();
                w.calls.push((call.method.into(), call.target.clone()));
                w.slow_patch
            };
            if call.method == "PATCH" {
                tokio::time::sleep(slow).await;
            }
            let mut w = net.world.lock().unwrap();
            if w.panics.is_some_and(|p| call.target.contains(p)) {
                drop(w);
                panic!("on purpose");
            }
            if call.addr != REGISTRY.parse().unwrap() {
                let (status, body) = Net::device_says(&mut w, &call);
                let head = Head {
                    status,
                    ..Head::default()
                };
                return HttpEnd::Answer(head, body);
            }
            if w.down {
                return HttpEnd::Failed(Failure::NoConnection);
            }
            let mut request = Request::new(call.method, &call.target).with_host(REGISTRY);
            if let Some(body) = &call.body {
                request = request.with_json(body);
            }
            let r = w.registry.handle(&request, net.at());
            let field = |name: &str| {
                let mut all = r.headers.iter();
                all.find(|(n, _)| n.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v.clone())
            };
            let head = Head {
                status: r.status,
                paging_until: field("X-Paging-Until"),
                location: field("Location"),
            };
            if r.body.len() > call.limit {
                return HttpEnd::TooLarge(head);
            }
            HttpEnd::Answer(head, r.body)
        })
    }

    fn open(
        &self,
        _: SocketAddr,
        target: String,
        _: Duration,
    ) -> Later<'static, Option<Box<dyn Socket>>> {
        let net = self.clone();
        Box::pin(async move {
            let mut w = net.world.lock().unwrap();
            if w.down {
                return None;
            }
            let subscription = w.registry.websocket_target(&target)?;
            let (connection, first) = w.registry.connect(subscription, net.at())?;
            let (send, receive) = mpsc::unbounded_channel();
            for o in first {
                let _ = send.send(o.text);
            }
            w.wires.insert(connection, send);
            let socket: Box<dyn Socket> = Box::new(Wire(receive, Arc::clone(&w.socket_panics)));
            Some(socket)
        })
    }
}

fn found() -> Found {
    Found {
        addr: REGISTRY.parse().unwrap(),
        priority: 10,
        not_used: None,
        named: false,
        by_dns: false,
    }
}

fn reader(net: &Net) -> Reader {
    let reader = Reader::start(
        Arc::new(net.clone()),
        Config::default(),
        Limits::default(),
        7,
    );
    reader.set_registries(&[found()]);
    reader
}

fn standing(reader: &Reader) -> Standing {
    reader.with(|s| s.registries().next().unwrap().1)
}

/// Waits until the list is as `until` says, at most a minute.
async fn wait(net: &Net, reader: &Reader, what: &str, until: impl Fn(&Reader) -> bool) {
    for _ in 0..6_000 {
        if until(reader) {
            return;
        }
        tokio::time::sleep(ms(10)).await;
        // (The registry's own timer.)
        net.pump(&mut net.world.lock().unwrap());
    }
    panic!("never: {what}; {:?}", standing(reader));
}

const LIVE: Standing = Standing::Read(Freshness::Live);

#[tokio::test(start_paused = true)]
async fn a_registry_is_read_followed_lost_and_read_again() {
    let net = Net::new();
    net.device(0);
    let r = reader(&net);
    let count = |n: usize| move |r: &Reader| r.with(|s| s.iter(Kind::Receiver).count() == n);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    assert!(count(1)(&r));
    // One more device, by the subscription: nothing is asked for it.
    let mut changed = r.changed();
    changed.mark_unchanged();
    let asked = net.world.lock().unwrap().calls.len();
    net.device(1);
    wait(&net, &r, "the second device", count(2)).await;
    assert!(changed.has_changed().unwrap());
    assert_eq!(net.world.lock().unwrap().calls.len(), asked);
    // Lost: what was read stays, and is not said to be live.
    net.down(true);
    wait(&net, &r, "stale", |r| standing(r) != LIVE).await;
    assert!(count(2)(&r));
    net.device(2);
    net.down(false);
    wait(&net, &r, "live again", |r| {
        standing(r) == LIVE && count(3)(r)
    })
    .await;
    // No registry any more: its sockets are closed, and nothing is held.
    r.set_registries(&[]);
    tokio::time::sleep(ms(100)).await;
    assert!(r.with(|s| s.held() == (0, 0)));
    let open = |net: &Net| {
        let w = net.world.lock().unwrap();
        w.wires.values().filter(|s| !s.is_closed()).count()
    };
    assert_eq!(open(&net), 0);
    // Dropped: the task ends with its connections.
    r.set_registries(&[found()]);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    assert_eq!(open(&net), 6);
    drop(r);
    tokio::time::sleep(ms(100)).await;
    assert_eq!(open(&net), 0);
}

#[tokio::test(start_paused = true)]
async fn a_task_that_panics_ends_its_call() {
    let net = Net::new();
    net.device(0);
    net.world.lock().unwrap().panics = Some("/subscriptions");
    let r = reader(&net);
    tokio::time::sleep(ms(3_000)).await;
    assert_ne!(standing(&r), LIVE);
    assert!(
        net.world.lock().unwrap().calls.len() >= 2,
        "it was tried again"
    );
    net.world.lock().unwrap().panics = None;
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
}

fn live(r: &Reader) -> Live {
    Live {
        reader: r.clone(),
        peers: Arc::new(all),
    }
}

/// The Take of the Sender by the Receivers of these devices, as the list
/// has them.
fn entries(r: &Reader, devices: &[u32]) -> Vec<Entry> {
    r.with(|s| {
        let sender = Shown::of(s, id(103), &all).unwrap();
        devices
            .iter()
            .map(|n| {
                let receiver = id(n * 10 + 102);
                let target = Target::of(s, Side::Receiver, receiver, &all).unwrap();
                Entry {
                    control: target.control.clone(),
                    side: Side::Receiver,
                    item: Item::connect(receiver, sender.clone(), SDP).on(target),
                }
            })
            .collect()
    })
}

#[tokio::test(start_paused = true)]
async fn a_take_is_carried_out_and_a_dead_device_is_said() {
    let net = Net::new();
    let devices: Vec<SocketAddr> = (0..5).map(|n| net.device(n)).collect();
    let r = reader(&net);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    net.world.lock().unwrap().dead = vec![devices[2]];
    let is = live;
    let take = |r: &Reader, which: &[u32]| {
        let config = TakeConfig::default();
        Take::new(entries(r, which), When::Now, None, &config, &is(r)).unwrap()
    };
    let mut steps = 0;
    let done = carry_out(
        Arc::new(net.clone()),
        take(&r, &[0, 1, 2, 3, 4]),
        Instant::now(),
        is(&r),
        |_| steps += 1,
    )
    .await;
    let report = done.report();
    assert!(
        report
            .to_string()
            .starts_with("4 of 5 done, 1 not done\nnot done: receiver "),
        "{report}"
    );
    assert_eq!(report.not_done[0].addr, devices[2]);
    assert!(report.by_list_alone.is_empty() && steps > 5);
    let on: Vec<bool> = devices
        .iter()
        .map(|d| net.world.lock().unwrap().on.get(d) == Some(&true))
        .collect();
    assert_eq!(on, [true, true, false, true, true]);

    // Between the person's look and the request the Sender's device is
    // another: nothing is sent.
    let net = Net::new();
    let addr = net.device(0);
    let r = reader(&net);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    let held = take(&r, &[0]);
    /// The Sender's device has another name when the Take begins.
    struct Changes(Live);
    impl IsNow for Changes {
        fn sender(&self, id: Uuid) -> Option<Shown> {
            let mut shown = self.0.sender(id)?;
            shown.device_label = "Another".into();
            Some(shown)
        }
        fn target(&self, side: Side, id: Uuid) -> Option<Target> {
            self.0.target(side, id)
        }
    }
    let is = Changes(live(&r));
    let done = carry_out(Arc::new(net.clone()), held, Instant::now(), is, |_| ()).await;
    let report = done.report();
    assert!(
        matches!(report.not_done[0].outcome, Outcome::SenderChanged { .. }),
        "{report}"
    );
    assert_ne!(net.world.lock().unwrap().on.get(&addr), Some(&true));

    // A task that panics ends the Take too.
    net.world.lock().unwrap().panics = Some("/active");
    let is = live(&r);
    let done = carry_out(
        Arc::new(net.clone()),
        take(&r, &[0]),
        Instant::now(),
        is,
        |_| (),
    )
    .await;
    assert_eq!(done.report().not_done.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn somebody_elses_device_at_the_address_is_left_alone() {
    let net = Net::new();
    let devices = [net.device(0), net.device(1)];
    let r = reader(&net);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    // The addresses were given anew, and the registry does not know yet.
    net.world.lock().unwrap().another_at = Some(devices[1]);
    let is = live(&r);
    let config = TakeConfig::default();
    let take = Take::new(entries(&r, &[0, 1]), When::Now, None, &config, &is).unwrap();
    let done = carry_out(Arc::new(net.clone()), take, Instant::now(), is, |_| ()).await;
    let report = done.report();
    assert_eq!(
        (report.done.len(), report.not_done.len()),
        (1, 1),
        "{report}"
    );
    assert!(
        matches!(report.not_done[0].outcome, Outcome::AnotherDevice { .. }),
        "{report}"
    );
    let w = net.world.lock().unwrap();
    assert_eq!(w.on.get(&devices[1]), Some(&false));
    assert_eq!(w.calls.iter().filter(|(m, _)| m == "PATCH").count(), 1);
}

#[tokio::test(start_paused = true)]
async fn nothing_new_is_taken_while_the_registry_is_out() {
    let net = Net::new();
    let device = net.device(0);
    let r = reader(&net);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    let looked = entries(&r, &[0]);
    let is = live(&r);
    let make = || Take::new(looked.clone(), When::Now, None, &TakeConfig::default(), &is);
    let under_way = make().unwrap();
    net.down(true);
    wait(&net, &r, "out", |r| standing(r) != LIVE).await;
    // What the person decided before goes on; what begins now does not.
    assert_eq!(
        make().err(),
        Some(TakeFault::Operation(OperationFault::TargetInDoubt(
            id(102),
            Doubt::NotConfirmed
        )))
    );
    let done = carry_out(Arc::new(net.clone()), under_way, Instant::now(), is, |_| ()).await;
    assert!(done.report().not_done.is_empty(), "{}", done.report());
    assert_eq!(net.world.lock().unwrap().on.get(&device), Some(&true));
}

#[tokio::test(start_paused = true)]
async fn a_socket_whose_task_panics_is_closed() {
    let net = Net::new();
    net.device(0);
    let r = reader(&net);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    // The next message makes the task of its socket panic: the registry
    // stayed live, and nothing was heard of it any more.
    let panics = Arc::clone(&net.world.lock().unwrap().socket_panics);
    *panics.lock().unwrap() = true;
    net.device(1);
    wait(&net, &r, "not live", |r| standing(r) != LIVE).await;
    // It is read again, and has what came meanwhile.
    *panics.lock().unwrap() = false;
    wait(&net, &r, "live again", |r| {
        standing(r) == LIVE && r.with(|s| s.iter(Kind::Receiver).count() == 2)
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_take_that_is_dropped_begins_nothing_more() {
    let net = Net::new();
    let devices: Vec<SocketAddr> = (0..5).map(|n| net.device(n)).collect();
    let r = reader(&net);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    net.world.lock().unwrap().slow_patch = ms(300);
    let is = live(&r);
    let all = entries(&r, &[0, 1, 2, 3, 4]);
    let take = Take::new(all, When::Now, None, &TakeConfig::default(), &is).unwrap();
    let patches = |net: &Net| {
        let w = net.world.lock().unwrap();
        w.calls.iter().filter(|(m, _)| m == "PATCH").count()
    };
    let steps = Mutex::new(0);
    let work = carry_out(Arc::new(net.clone()), take, Instant::now(), is, |_| {
        *steps.lock().unwrap() += 1;
    });
    // Dropped while requests are out and unanswered.
    assert!(tokio::time::timeout(ms(150), work).await.is_err());
    let calls = net.world.lock().unwrap().calls.len();
    let sent = patches(&net);
    assert!(sent > 0, "a request was out");
    let stepped = *steps.lock().unwrap();
    tokio::time::sleep(Duration::from_secs(30)).await;
    // No call after that, and none that was out goes on (each would have
    // been carried out here after its 300 ms).
    let w = net.world.lock().unwrap();
    assert_eq!(w.calls.len(), calls);
    assert!(devices.iter().all(|d| w.on.get(d) != Some(&true)));
    assert_eq!(*steps.lock().unwrap(), stepped);
}

#[tokio::test(start_paused = true)]
async fn a_take_that_is_stopped_sends_nothing_more_and_hears_what_is_out() {
    let net = Net::new();
    let devices: Vec<SocketAddr> = (0..20).map(|n| net.device(n)).collect();
    let r = reader(&net);
    wait(&net, &r, "live", |r| standing(r) == LIVE).await;
    net.world.lock().unwrap().slow_patch = ms(300);
    let is = live(&r);
    let all: Vec<u32> = (0..20).collect();
    let all = entries(&r, &all);
    let take = Take::new(all, When::Now, None, &TakeConfig::default(), &is).unwrap();
    let start = Instant::now();
    let stop = tokio::time::sleep(ms(150));
    let (net2, landing) = (Arc::new(net.clone()), Duration::from_secs(1));
    let (take, stopped) = carry_out_until(net2, take, start, is, |_| (), stop, landing).await;
    assert!(stopped && start.elapsed() < Duration::from_secs(1));
    let report = take.report();
    // Sixteen are worked on at a time: they were out, and what became of
    // them is known. The others got nothing.
    assert_eq!(
        (report.done.len(), report.not_done.len()),
        (16, 4),
        "{report}"
    );
    let unsent = |l: &Line| l.outcome == Outcome::Stopped;
    assert!(report.not_done.iter().all(unsent), "{report}");
    tokio::time::sleep(Duration::from_secs(30)).await;
    let w = net.world.lock().unwrap();
    let on = devices.iter().filter(|d| w.on.get(d) == Some(&true));
    assert_eq!(on.count(), 16);
    assert_eq!(w.calls.iter().filter(|(m, _)| m == "PATCH").count(), 16);
}
