// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The IS-05 client and Take against this crate's own Node side
//! (`api::Api::handle` with the `is05` model behind it), both with no
//! I/O: the two halves written against each other. Then against made-up
//! answers, for what a hostile or broken device does.

mod support;

use anyway_control_nmos::controller::link::At;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::time::Duration;

use anyway_control_nmos::api::{
    Api, Applied, Cors, Face, NodeResources, Request, TransportFileAnswer,
};
use anyway_control_nmos::controller::connect::{
    self, connect_patch, control_of, disconnect_patch, manifest_call, manifest_link, read, read_as,
    sdp_legs, Call, CallId, Config, Control, ControlFault, Failure, IdentifiedBy, Item, Leg,
    ManifestFault, Now, Operation, OperationFault, Outcome, Place, ReadFault, Refusal, Reply,
    Saved, SavedNow, Shown, Side, Stage, Target, View, When,
};
use anyway_control_nmos::controller::link::{self, Card, LinkFault, Scheme, Via};
use anyway_control_nmos::controller::sources::{Conflict, Doubt};
use anyway_control_nmos::controller::take::{Entry, Silent, Take, TakeFault};
use anyway_control_nmos::is05::{
    Connection, Constraints, FecMode, NmosError, ReceiverAuto, ReceiverLeg, ReceiverStaged,
    Response, SenderStaged, TransportFile,
};
use anyway_control_nmos::{TaiTime, Uuid};
use serde_json::{json, Value};
use support::{engine, t};

#[path = "support/seeds.rs"]
mod random;
use random::seeds;

fn base() -> TaiTime {
    t(1_800_000_000, 0)
}

fn tai(mono: Duration) -> TaiTime {
    base().checked_add(TaiTime::from_duration(mono)).unwrap()
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// The device's side: what it checks, and what it does when it
/// activates.
#[derive(Default)]
struct TestFace {
    /// Receivers whose every change it refuses, and with what.
    refuse: BTreeMap<Uuid, NmosError>,
    /// Receivers it says yes to and then leaves as they were.
    ignore: BTreeSet<Uuid>,
    /// Receivers of which it takes the Sender's ID and the enable, and
    /// keeps the legs and the file it had.
    half: BTreeSet<Uuid>,
    kept: BTreeMap<Uuid, ReceiverStaged>,
}

impl Face for TestFace {
    fn check_receiver(&mut self, id: Uuid, _: &ReceiverStaged) -> Result<(), NmosError> {
        self.refuse.get(&id).cloned().map_or(Ok(()), Err)
    }

    fn read_transport_file(
        &mut self,
        _: Uuid,
        file: &TransportFile,
    ) -> Result<Vec<ReceiverLeg>, NmosError> {
        // A toy: one `c=IN IP4 <group>` line for each leg, and the
        // source of the one source filter.
        let text = file.data.as_deref().unwrap_or("");
        let source = text
            .lines()
            .find_map(|l| l.strip_prefix("a=source-filter:"))
            .and_then(|f| f.split_whitespace().last());
        let legs: Vec<Value> = text
            .lines()
            .filter_map(|l| l.strip_prefix("c=IN IP4 "))
            .map(|g| {
                json!({"multicast_ip": g.split('/').next().unwrap(), "destination_port": 5004,
                       "source_ip": source})
            })
            .collect();
        if legs.is_empty() {
            return Err(NmosError::bad_request(
                "the transport file has no media path",
            ));
        }
        serde_json::from_value(Value::Array(legs))
            .map_err(|e| NmosError::bad_request(e.to_string()))
    }

    fn activate_sender(
        &mut self,
        _: Uuid,
        params: &SenderStaged,
        at: TaiTime,
    ) -> Result<Applied<SenderStaged>, NmosError> {
        Ok(Applied {
            params: params.clone(),
            at,
        })
    }

    fn activate_receiver(
        &mut self,
        id: Uuid,
        params: &ReceiverStaged,
        at: TaiTime,
    ) -> Result<Applied<ReceiverStaged>, NmosError> {
        if self.ignore.contains(&id) {
            return Ok(Applied {
                params: self.kept[&id].clone(),
                at,
            });
        }
        let auto = ReceiverAuto {
            interface_ip: ip("192.0.2.10"),
            fec_mode: FecMode::OneD,
        };
        let legs = params
            .transport_params
            .iter()
            .map(|l| l.resolve(&auto).unwrap())
            .collect();
        if self.half.contains(&id) {
            let kept = self.kept[&id].clone();
            let kept_legs = kept
                .transport_params
                .iter()
                .map(|l| l.resolve(&auto).unwrap())
                .collect();
            return Ok(Applied {
                params: ReceiverStaged {
                    transport_params: kept_legs,
                    transport_file: kept.transport_file,
                    ..params.clone()
                },
                at,
            });
        }
        Ok(Applied {
            params: ReceiverStaged {
                transport_params: legs,
                ..params.clone()
            },
            at,
        })
    }

    fn sender_transport_file(&self, _: Uuid) -> Option<TransportFileAnswer> {
        None
    }
}

/// A Node with five Receivers of one leg each, and the wire to it.
struct Node {
    api: Api,
    face: TestFace,
    addr: At,
    receivers: Vec<Uuid>,
    /// It answers nothing.
    silent: bool,
    /// It does what a request of this method asks, and its answer is
    /// lost.
    answer_lost: Option<&'static str>,
    /// It has no bulk interface.
    no_bulk: bool,
    /// What it answers to a bulk request, in place of its own answer.
    bulk_answer: Option<Value>,
    /// Every request it got: the method and the target.
    log: Vec<(String, String)>,
    /// Every body it got, with the target.
    bodies: Vec<(String, Value)>,
    /// What it answers to a read of `/active`, in place of its own.
    active_answer: Option<Value>,
    /// How long after a `PATCH` its `/active` still shows what was
    /// before: an honest slow device.
    slow: Option<Duration>,
    stale: Option<(TaiTime, BTreeMap<String, Vec<u8>>)>,
    /// How far its clock is behind.
    behind: Duration,
    /// What it was asked to know who it is, and what it says to that in
    /// place of its own: by `v1.3` (its Node API) and `receivers`.
    asked_who: Vec<String>,
    who: BTreeMap<&'static str, Reply>,
}

/// The Sender's device: it serves the transport file, and nothing else.
struct SenderHost {
    /// The file; `None`: 404.
    sdp: Option<String>,
    silent: bool,
    asked: usize,
}

thread_local! {
    static HOST: std::cell::RefCell<SenderHost> = const {
        std::cell::RefCell::new(SenderHost { sdp: None, silent: false, asked: 0 })
    };
}

fn host_addr() -> At {
    "192.0.2.99:8080".parse().unwrap()
}

/// Sets what the Sender's device serves from now on.
fn host(sdp: Option<&str>) {
    HOST.with_borrow_mut(|h| h.sdp = sdp.map(str::to_owned));
}

fn host_answer(call: &Call) -> Reply {
    assert_eq!((call.method, call.target.as_str()), ("GET", "/sdp/mic1"));
    HOST.with_borrow_mut(|h| {
        h.asked += 1;
        if h.silent {
            return Reply::Failed(Failure::Timeout);
        }
        match &h.sdp {
            Some(sdp) => Reply::Answer {
                status: 200,
                body: sdp.clone().into_bytes(),
            },
            None => Reply::Answer {
                status: 404,
                body: Vec::new(),
            },
        }
    })
}

fn all(_: IpAddr) -> bool {
    true
}

fn node_at(addr: &str, salt: u8) -> Node {
    let e = engine();
    let receivers: Vec<_> = (0..5u8)
        .map(|n| {
            let mut r = e.receivers[1].clone();
            r.core.id = Uuid::new_v4([salt.wrapping_mul(16).wrapping_add(n + 1); 16]);
            r
        })
        .collect();
    let ids: Vec<Uuid> = receivers.iter().map(|r| r.core.id).collect();
    let res = NodeResources {
        node: e.node,
        devices: vec![e.device],
        sources: e.sources,
        flows: e.flows,
        senders: Vec::new(),
        receivers,
    };
    let mut api = Api::new(res, Cors::default());
    let mut face = TestFace::default();
    for id in &ids {
        let staged: ReceiverStaged = serde_json::from_value(json!({
            "sender_id": null, "master_enable": false,
            "transport_file": {"data": null, "type": null},
            "transport_params": [
                {"source_ip": null, "multicast_ip": null, "interface_ip": "auto", "destination_port": 5004, "rtp_enabled": true}
            ]
        }))
        .unwrap();
        let c = Connection::new(
            staged.clone(),
            Constraints::rtp_receiver(&[&[ip("192.0.2.10")]]),
        )
        .unwrap();
        face.kept.insert(*id, staged.clone());
        api.add_receiver(*id, c, staged).unwrap();
    }
    Node {
        api,
        face,
        addr: addr.parse().unwrap(),
        receivers: ids,
        silent: false,
        answer_lost: None,
        no_bulk: false,
        bulk_answer: None,
        log: Vec::new(),
        bodies: Vec::new(),
        active_answer: None,
        slow: None,
        stale: None,
        behind: Duration::ZERO,
        asked_who: Vec::new(),
        who: BTreeMap::new(),
    }
}

/// The ID of the Node that every `Node` here is.
fn node_id() -> Uuid {
    engine().node.core.id
}

fn node() -> Node {
    node_at("192.0.2.10:3212", 1)
}

impl Node {
    fn control(&self) -> Control {
        let device = json!({"controls": [{
            "type": "urn:x-nmos:control:sr-ctrl/v1.1",
            "href": format!("http://{}/x-nmos/connection/v1.1/", self.addr),
        }]});
        control_of(&device.to_string(), self.addr.ip(), &all)
            .unwrap()
            .of_node(node_id(), Some(&self.resource()), self.addr.ip(), &all)
    }

    /// Its Node as a registry gives it.
    fn resource(&self) -> String {
        json!({"id": node_id(), "href": "http://192.0.2.200/",
        "api": {"versions": ["v1.2", "v1.3"], "endpoints": [
            {"host": "192.0.2.200", "port": 80, "protocol": "http"},
            {"host": self.addr.ip().to_string(), "port": self.addr.port(), "protocol": "http"},
        ]}})
        .to_string()
    }

    /// The device's own time at `now`.
    fn clock(&self, now: TaiTime) -> TaiTime {
        now.checked_sub(TaiTime::from_duration(self.behind))
            .unwrap()
    }

    /// Another controller connects a Receiver to its own Sender.
    fn other_connects(&mut self, id: Uuid, now: TaiTime) -> Value {
        let patch = json!({
            "sender_id": Uuid::new_v4([0xcc; 16]).to_string(),
            "master_enable": true,
            "transport_file": {"data": OTHER_SDP, "type": "application/sdp"},
            "activation": {"mode": "activate_immediate"},
        });
        let target = format!("/x-nmos/connection/v1.1/single/receivers/{id}/staged");
        let host = self.addr.ip().to_string();
        let body = patch.to_string();
        let req = Request::new("PATCH", &target)
            .with_host(&host)
            .with_json(body.as_bytes());
        // (A device that refuses us refuses them too.)
        self.api.handle(&req, now, &mut self.face);
        // What it shows late is our change, not theirs.
        if let Some((_, was)) = &mut self.stale {
            was.remove(&format!(
                "/x-nmos/connection/v1.1/single/receivers/{id}/active"
            ));
        }
        self.active(id)
    }

    fn answer(&mut self, call: &Call, now: TaiTime) -> Reply {
        if call.addr == host_addr() {
            return host_answer(call);
        }
        assert_eq!(call.addr, self.addr, "a call to another address");
        let now = self.clock(now);
        // (Who it is: asked once, beside the rest, and noted apart.)
        if call.target.ends_with("/self") || call.target.ends_with("/single/receivers/") {
            self.asked_who.push(call.target.clone());
            if let Some(reply) = self.who.get(call.target.rsplit('/').nth(1).unwrap_or("")) {
                return reply.clone();
            }
        } else {
            self.log
                .push((call.method.to_string(), call.target.clone()));
        }
        if let Some(body) = &call.body {
            self.bodies.push((
                call.target.clone(),
                serde_json::from_slice(body).expect("a body that is not JSON"),
            ));
        }
        if self.silent {
            return Reply::Failed(Failure::Timeout);
        }
        if call.method == "GET" && call.target.ends_with("/active") {
            if let Some(made_up) = &self.active_answer {
                return Reply::Answer {
                    status: 200,
                    body: made_up.to_string().into_bytes(),
                };
            }
            if let Some((until, was)) = &self.stale {
                if now < *until {
                    if let Some(body) = was.get(&call.target) {
                        return Reply::Answer {
                            status: 200,
                            body: body.clone(),
                        };
                    }
                }
            }
        }
        if let (Some(slow), true) = (self.slow, call.method != "GET") {
            // What every Receiver shows now is what it shows for a
            // while yet.
            let host = self.addr.ip().to_string();
            let mut was = BTreeMap::new();
            for id in self.receivers.clone() {
                let target = format!("/x-nmos/connection/v1.1/single/receivers/{id}/active");
                let req = Request::new("GET", &target).with_host(&host);
                let body = self.api.handle(&req, now, &mut self.face).body;
                was.insert(target, body);
            }
            let until = now.checked_add(TaiTime::from_duration(slow)).unwrap();
            self.stale = Some((until, was));
        }
        let bulk = call.target.contains("/bulk/");
        if bulk && self.no_bulk {
            return Reply::Answer {
                status: 404,
                body: Vec::new(),
            };
        }
        let host = self.addr.ip().to_string();
        let mut req = Request::new(call.method, &call.target).with_host(&host);
        if let Some(body) = &call.body {
            req = req.with_json(body);
        }
        let r = self.api.handle(&req, now, &mut self.face);
        if self.answer_lost == Some(call.method) {
            return Reply::Failed(Failure::Timeout);
        }
        if r.body.len() > call.limit {
            return Reply::Failed(Failure::TooLarge);
        }
        if let (true, Some(made_up)) = (bulk, &self.bulk_answer) {
            return Reply::Answer {
                status: 200,
                body: made_up.to_string().into_bytes(),
            };
        }
        Reply::Answer {
            status: r.status,
            body: r.body,
        }
    }

    fn active(&self, id: Uuid) -> Value {
        serde_json::to_value(self.api.receiver_active(id).unwrap()).unwrap()
    }

    fn sent(&self, method: &str) -> usize {
        self.log.iter().filter(|(m, _)| m == method).count()
    }
}

/// An `Operation` or a `Take`.
trait Machine {
    fn poll(&mut self, now: Duration) -> Option<Call>;
    fn answer(&mut self, now: Duration, id: CallId, reply: Reply);
    fn wake_at(&self, now: Duration) -> Option<Duration>;
    fn is_done(&self) -> bool;
}

macro_rules! machine {
    ($t:ty) => {
        impl Machine for $t {
            fn poll(&mut self, now: Duration) -> Option<Call> {
                <$t>::poll(self, now)
            }
            fn answer(&mut self, now: Duration, id: CallId, reply: Reply) {
                <$t>::answer(self, now, id, reply)
            }
            fn wake_at(&self, now: Duration) -> Option<Duration> {
                <$t>::wake_at(self, now)
            }
            fn is_done(&self) -> bool {
                <$t>::is_done(self)
            }
        }
    };
}
machine!(Operation);
machine!(Take);

/// Runs a machine against the Nodes until it is done, from `now`; gives
/// back the time it ended.
fn run(m: &mut impl Machine, nodes: &mut [&mut Node], mut now: Duration) -> Duration {
    for _ in 0..10_000 {
        while let Some(call) = m.poll(now) {
            let reply = if call.addr == host_addr() {
                host_answer(&call)
            } else {
                let node = nodes
                    .iter_mut()
                    .find(|n| n.addr == call.addr)
                    .expect("a call to no Node of the test");
                node.answer(&call, tai(now))
            };
            m.answer(now, call.id, reply);
        }
        if m.is_done() {
            assert_eq!(m.wake_at(now), None, "done, and nothing more is due");
            assert_eq!(m.poll(now + secs(3_600)), None, "nor ever will be");
            return now;
        }
        now = m.wake_at(now).expect("not done, and nothing is due");
        for node in nodes.iter_mut() {
            let at = node.clock(tai(now));
            node.api.poll(at, &mut node.face);
        }
    }
    panic!("the machine never ended");
}

const SDP: &str = "v=0\r\no=- 1 1 IN IP4 192.0.2.99\r\ns=Mic 1\r\nt=0 0\r\n\
m=audio 5004 RTP/AVP 97\r\nc=IN IP4 239.69.1.2/32\r\n\
a=source-filter: incl IN IP4 239.69.1.2 192.0.2.99\r\na=rtpmap:97 L24/48000/2\r\na=ptime:1\r\n";

/// Another controller's stream.
const OTHER_SDP: &str = "v=0\r\no=- 1 1 IN IP4 192.0.2.77\r\ns=Other\r\nt=0 0\r\n\
m=audio 5004 RTP/AVP 97\r\nc=IN IP4 239.69.9.9/32\r\n\
a=source-filter: incl IN IP4 239.69.9.9 192.0.2.77\r\na=rtpmap:97 L24/48000/2\r\na=ptime:1\r\n";

fn sender() -> Uuid {
    Uuid::new_v4([0xee; 16])
}

/// A Sender as a person saw it.
fn shown(label: &str, device: u8, device_label: &str) -> Shown {
    let text = json!({
        "id": sender().to_string(),
        "device_id": Uuid::new_v4([device; 16]).to_string(),
        "manifest_href": format!("http://{}/sdp/mic1", host_addr()),
    });
    Shown::read(
        sender(),
        &text.to_string(),
        label,
        Some(device_label),
        ip("192.0.2.5"),
        &all,
    )
    .unwrap()
}

fn saw() -> Shown {
    shown("Mic 1", 7, "Stagebox A")
}

/// The Sender is still what was seen.
fn still(_: Uuid) -> Option<Shown> {
    Some(saw())
}

thread_local! {
    /// What each Receiver is now, for `Is`: as it was seen, until a test
    /// says otherwise.
    static NOW: std::cell::RefCell<BTreeMap<Uuid, Option<Target>>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
}

/// A Receiver as a person saw it.
fn seen(control: &Control, side: Side, id: Uuid) -> Target {
    Target {
        side,
        id,
        label: "In 1".into(),
        device: Uuid::new_v4([0x0d; 16]),
        device_label: "Amp A".into(),
        control: control.clone(),
        doubt: None,
    }
}

/// What is held now: each Sender by this, and every Receiver that a change
/// was made for.
struct Is<F>(F);

impl<F: Fn(Uuid) -> Option<Shown>> Now for Is<F> {
    fn sender(&self, id: Uuid) -> Option<Shown> {
        (self.0)(id)
    }

    fn target(&self, _: Side, id: Uuid) -> Option<Target> {
        NOW.with_borrow(|now| now.get(&id).cloned().flatten())
    }
}

/// The change with its Receiver as it was seen, if it does not say.
fn with_target(control: &Control, side: Side, item: Item) -> Item {
    if item.target().is_some() {
        return item;
    }
    let target = seen(control, side, item.id);
    NOW.with_borrow_mut(|now| now.insert(item.id, Some(target.clone())));
    item.on(target)
}

fn new_op(
    control: Control,
    side: Side,
    items: Vec<Item>,
    when: When,
    first: CallId,
    config: Config,
    is: &dyn Fn(Uuid) -> Option<Shown>,
) -> Result<Operation, OperationFault> {
    let items = items.into_iter();
    let items = items.map(|i| with_target(&control, side, i)).collect();
    Operation::new(control, side, items, when, first, config, &Is(is))
}

fn new_take(
    entries: Vec<Entry>,
    when: When,
    list_age: Option<Duration>,
    config: &Config,
    is: &dyn Fn(Uuid) -> Option<Shown>,
) -> Result<Take, TakeFault> {
    let entries = entries.into_iter();
    let entries = entries.map(|mut e| {
        e.item = with_target(&e.control, e.side, e.item);
        e
    });
    Take::new(entries.collect(), when, list_age, config, &Is(is))
}

/// A Receiver connected to the Sender seen; its device serves the file.
fn connect(id: Uuid) -> Item {
    host(Some(SDP));
    Item::connect(id, saw(), SDP)
}

fn op(node: &Node, items: Vec<Item>, when: When) -> Operation {
    new_op(
        node.control(),
        Side::Receiver,
        items,
        when,
        CallId(0),
        Config::default(),
        &still,
    )
    .unwrap()
}

#[test]
fn a_click_is_a_patch_and_the_devices_own_active_read_after_it() {
    let mut n = node();
    let id = n.receivers[0];
    let mut o = op(&n, vec![connect(id)], When::Now);
    // Rule 1: nothing has been asked of the device yet; the machine
    // gives calls only when it is polled.
    assert!(n.log.is_empty());
    assert_eq!(o.outcome(id), Some(&Outcome::Waiting));
    run(&mut o, &mut [&mut n], secs(1));
    let base = format!("/x-nmos/connection/v1.1/single/receivers/{id}");
    assert_eq!(
        n.log,
        [
            ("GET".to_string(), format!("{base}/active")),
            ("PATCH".to_string(), format!("{base}/staged")),
            ("GET".to_string(), format!("{base}/active")),
        ]
    );
    assert_eq!(o.outcome(id), Some(&Outcome::Active { answered: true }));
    assert_eq!(o.outcome(id).unwrap().to_string(), "active");
    let active = n.active(id);
    assert_eq!(active["sender_id"], json!(sender().to_string()));
    assert_eq!(active["master_enable"], json!(true));
    assert_eq!(
        active["transport_params"][0]["multicast_ip"],
        json!("239.69.1.2")
    );
    // What was there before is kept, for an undo.
    let before: Value = serde_json::from_str(o.before(id).unwrap()).unwrap();
    assert_eq!(before["sender_id"], Value::Null);
}

#[test]
fn a_device_that_plays_nearly_that_stream_does_not_play_it() {
    // The fuzz target's guards, taken out one by one, showed that no test
    // noticed a wrong port.
    let id = node().receivers[0];
    let shows = |change: &dyn Fn(&mut Value)| {
        let mut n = node();
        let mut o = op(&n, vec![connect(id)], When::Now);
        let call = to_request(&mut o, &mut n, secs(1));
        let reply = n.answer(&call, tai(secs(1)));
        o.answer(secs(1), call.id, reply);
        let mut active = n.active(id);
        change(&mut active);
        n.active_answer = Some(active);
        run(&mut o, &mut [&mut n], secs(1));
        o.outcome(id).unwrap().clone()
    };
    assert_eq!(shows(&|_| ()), Outcome::Active { answered: true });
    let leg = |key: &'static str, v: Value| {
        move |a: &mut Value| a["transport_params"][0][key] = v.clone()
    };
    let changes: [&dyn Fn(&mut Value); 8] = [
        &leg("destination_port", json!(5006)),
        &leg("destination_port", Value::Null),
        &leg("multicast_ip", json!("239.69.1.3")),
        &leg("source_ip", json!("192.0.2.98")),
        &leg("rtp_enabled", json!(false)),
        &|a| a["sender_id"] = json!(Uuid::new_v4([0xef; 16])),
        &|a| a["master_enable"] = json!(false),
        &|a| a["transport_file"]["data"] = Value::Null,
    ];
    for (n, change) in changes.iter().enumerate() {
        let out = shows(change);
        assert!(
            matches!(out, Outcome::AcceptedNotShown { .. }),
            "{n}: {out:?}"
        );
    }
}

#[test]
fn a_device_is_asked_who_it_is_before_anything_is_sent_to_it() {
    let status = |status, body: Value| Reply::Answer {
        status,
        body: body.to_string().into_bytes(),
    };
    let other = Uuid::new_v4([0x55; 16]);
    // The Node that the registry names answers: once, for all its
    // Receivers, and at the address of its Connection API.
    let mut n = node();
    let ids = n.receivers.clone();
    let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert!(o.outcomes().all(|(_, o)| o.is_shown()));
    assert_eq!(n.asked_who, ["/x-nmos/node/v1.3/self"]);
    assert_eq!(o.identified_by(), Some(IdentifiedBy::Node));

    // Another answers there, with the very same Receivers (a cloned
    // device): nothing is sent.
    let mut n = node();
    n.who.insert("v1.3", status(200, json!({"id": other})));
    let mut o = op(&n, vec![connect(ids[0]), connect(ids[1])], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    for id in &ids[..2] {
        let out = o.outcome(*id).unwrap();
        let is = Some(other);
        let node = Some(node_id());
        assert_eq!(*out, Outcome::AnotherDevice { node, is });
        assert_eq!(
            out.to_string(),
            format!("another device answers at this address ({other}); nothing was sent")
        );
    }
    assert_eq!((n.sent("PATCH"), n.sent("POST")), (0, 0));
    assert!(o.undo().is_empty() && o.identified_by().is_none());

    // No Node API there, in any way: the list says whether it has the
    // Receiver, and the result says that it went by that alone.
    for no in [
        status(404, Value::Null),
        status(200, json!([])),
        status(200, json!({"id": 5})),
        Reply::Failed(Failure::Timeout),
        Reply::Failed(Failure::TooLarge),
    ] {
        let mut n = node();
        n.who.insert("v1.3", no.clone());
        let entry = |item| Entry {
            control: n.control(),
            side: Side::Receiver,
            item,
        };
        let entries = vec![entry(connect(ids[0])), entry(connect(other))];
        let mut take = new_take(entries, When::Now, None, &Config::default(), &still).unwrap();
        run(&mut take, &mut [&mut n], secs(1));
        let report = take.report();
        assert_eq!((report.done.len(), report.not_done.len()), (1, 1), "{no:?}");
        assert_eq!(report.by_list_alone, [n.addr]);
        assert!(report.to_string().ends_with(
            "\nnote: 192.0.2.10:3212 has no Node API to say who it is; it lists what was asked for"
        ));
        assert_eq!(
            n.asked_who.last().unwrap(),
            "/x-nmos/connection/v1.1/single/receivers/"
        );
    }

    // Not in the list, or no list: nothing is sent, though the Receiver
    // answers when it is asked for by name.
    for (list, want) in [
        (
            status(200, json!([format!("{other}/")])),
            Outcome::AnotherDevice {
                node: Some(node_id()),
                is: None,
            },
        ),
        (status(404, Value::Null), Outcome::NotIdentified),
        (status(200, json!({})), Outcome::NotIdentified),
        // (Silent: that is no word on who it is.)
        (
            Reply::Failed(Failure::Timeout),
            Outcome::NoAnswer {
                stage: Stage::Before,
                failure: Failure::Timeout,
            },
        ),
    ] {
        let mut n = node();
        n.who.insert("v1.3", status(404, Value::Null));
        n.who.insert("receivers", list);
        let mut o = op(&n, vec![connect(ids[0])], When::Now);
        run(&mut o, &mut [&mut n], secs(1));
        assert_eq!(o.outcome(ids[0]), Some(&want));
        assert!(want.is_final() && !want.is_shown());
        assert_eq!(n.sent("PATCH"), 0);
    }

    // A cancel and an undo ask too: they are changes.
    let mut n = node();
    let mut o = op(&n, vec![connect(ids[0])], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    n.who.insert("v1.3", status(200, json!({"id": other})));
    let mut back = op(&n, o.undo().items, When::Now);
    run(&mut back, &mut [&mut n], secs(2));
    assert!(matches!(
        back.outcome(ids[0]),
        Some(Outcome::AnotherDevice { .. })
    ));
}

#[test]
fn who_answers_is_asked_again_while_changes_are_still_to_go_out() {
    // The review of ac0ee53: a slow device of 40 Receivers, and after 3 s
    // another has its address, with the very same Receivers (a copy). It
    // was asked once, and 34 of 40 changes went to the other.
    let other = Uuid::new_v4([0x55; 16]);
    let ms = Duration::from_millis;
    let taken_over = secs(3);
    for (lag, bulk) in [
        (100, false),
        (300, false),
        (700, false),
        (1_300, false),
        (300, true),
    ] {
        let lag = ms(lag);
        let ids: Vec<Uuid> = (0..40).map(Hall::receiver).collect();
        let items = ids.iter().map(|id| connect(*id)).collect();
        let mut o = op(&node(), items, When::Now);
        let mut on = BTreeSet::new();
        let mut late = Duration::ZERO;
        let mut now = Duration::ZERO;
        let mut out: Vec<(Duration, Call)> = Vec::new();
        while !o.is_done() {
            assert!(now < secs(120), "{lag:?}: it does not end");
            while let Some(call) = o.poll(now) {
                if call.method != "GET" && now > taken_over {
                    late = late.max(now - taken_over);
                }
                let file = call.addr == host_addr();
                out.push((now + if file { ms(1) } else { lag }, call));
            }
            let next = out.iter().map(|(due, _)| *due).chain(o.wake_at(now)).min();
            now = next.unwrap_or(now).max(now);
            let Some(k) = out.iter().position(|(due, _)| *due <= now) else {
                continue;
            };
            let (_, call) = out.remove(k);
            let of: Vec<Uuid> = ids
                .iter()
                .filter(|id| {
                    let body = call.body.as_deref().unwrap_or_default();
                    let text = String::from_utf8_lossy(body);
                    call.target.contains(&id.to_string()) || text.contains(&id.to_string())
                })
                .copied()
                .collect();
            let (mut status, mut body) = (200, b"{}".to_vec());
            if call.addr == host_addr() {
                body = SDP.into();
            } else if call.target.ends_with("/self") {
                // (What it says is what is so when the question is there.)
                let there = now - lag >= taken_over;
                let id = if there { other } else { node_id() };
                body = json!({"id": id}).to_string().into_bytes();
            } else if call.method == "GET" {
                body = Hall::shows(on.contains(&of[0]));
            } else if call.target.contains("/bulk/") {
                if bulk {
                    let each: Vec<Value> =
                        of.iter().map(|id| json!({"id": id, "code": 200})).collect();
                    body = json!(each).to_string().into_bytes();
                    on.extend(of);
                } else {
                    status = 404;
                }
            } else {
                on.extend(of);
            }
            o.answer(now, call.id, Reply::Answer { status, body });
        }
        let done = o.outcomes().filter(|(_, o)| o.is_shown()).count();
        println!("{lag:?} an answer, bulk {bulk}: {done} of 40, the last {late:?} after");
        // As old as an answer may be: a second, or for a slow device
        // twice its answer.
        assert!(late <= secs(1).max(lag * 2 + ms(250)), "{late:?}");
        let another = |o: &Outcome| matches!(o, Outcome::AnotherDevice { .. });
        assert!(o.outcomes().all(|(_, o)| o.is_shown() || another(o)));
    }
}

#[test]
fn a_dead_device_gave_no_answer_whatever_it_was_asked() {
    // Its other Receivers read "does not say who it is".
    let mut n = node();
    n.silent = true;
    let ids = n.receivers.clone();
    let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    let want = Outcome::NoAnswer {
        stage: Stage::Before,
        failure: Failure::Timeout,
    };
    assert!(o.outcomes().all(|(_, o)| *o == want));
    // It says who it is, and then no more: likewise, for each of them.
    let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), When::Now);
    n.who.insert(
        "v1.3",
        Reply::Answer {
            status: 200,
            body: json!({"id": node_id()}).to_string().into_bytes(),
        },
    );
    run(&mut o, &mut [&mut n], secs(1));
    assert!(o.outcomes().all(|(_, o)| *o == want));
}

#[test]
fn what_is_known_of_who_answers_grows_old() {
    let now = secs(10);
    let other = Uuid::new_v4([0x55; 16]);
    let ms = Duration::from_millis;
    let ok = |id: Uuid| Reply::Answer {
        status: 200,
        body: json!({"id": id}).to_string().into_bytes(),
    };
    let start = |n: &mut Node| {
        let mut o = op(n, vec![connect(n.receivers[0])], When::Now);
        // It says who it is; its `/active` is awaited.
        let active = o.poll(now).unwrap();
        assert!(active.target.ends_with("/active"));
        let who = o.poll(now).unwrap();
        assert!(who.target.ends_with("/self"));
        o.answer(now, who.id, ok(node_id()));
        let file = o.poll(now).unwrap();
        o.answer(now, file.id, host_answer(&file));
        assert_eq!(o.poll(now), None);
        (o, active)
    };
    let id = |n: &Node| n.receivers[0];
    // A second later it is asked again, and nothing goes out before that
    // is answered.
    for (is, sent) in [(node_id(), true), (other, false)] {
        let mut n = node();
        let (mut o, active) = start(&mut n);
        let mut at = o.wake_at(now).unwrap();
        assert!(at <= now + secs(1), "{at:?}");
        let late = now + ms(1_500);
        let reply = n.answer(&active, tai(late));
        o.answer(late, active.id, reply);
        at = at.max(late);
        let mut who = None;
        let mut rest = Vec::new();
        while let Some(call) = o.poll(at) {
            assert_eq!(call.method, "GET", "sent on an old answer");
            if call.target.ends_with("/self") {
                who = Some(call);
            } else {
                rest.push(call);
            }
        }
        for call in rest {
            let reply = n.answer(&call, tai(at));
            o.answer(at, call.id, reply);
        }
        assert_eq!(o.poll(at), None, "it waits for the word who it is");
        o.answer(at, who.unwrap().id, ok(is));
        run(&mut o, &mut [&mut n], at);
        assert_eq!(
            (n.sent("PATCH") == 1, o.outcome(id(&n)).unwrap().is_shown()),
            (sent, sent)
        );
        if !sent {
            let is = Some(other);
            let node = Some(node_id());
            assert_eq!(
                o.outcome(id(&n)),
                Some(&Outcome::AnotherDevice { node, is })
            );
        }
        // By what it was known stays said.
        assert_eq!(o.identified_by(), Some(IdentifiedBy::Node));
    }

    // One lost answer is asked for again; two are no word on who it is,
    // and its list will not do in place of its own word.
    let not_json = Reply::Answer {
        status: 404,
        body: Vec::new(),
    };
    let silent = Reply::Failed(Failure::Timeout);
    let no_answer = Outcome::NoAnswer {
        stage: Stage::Before,
        failure: Failure::Timeout,
    };
    for (lost, times, want) in [
        (silent.clone(), 1, None),
        (not_json.clone(), 1, None),
        (silent, 2, Some(no_answer)),
        (not_json, 2, Some(Outcome::NotIdentified)),
    ] {
        let mut n = node();
        let (mut o, active) = start(&mut n);
        let at = now + ms(1_100);
        for _ in 0..times {
            let who = o.poll(at).unwrap();
            assert!(who.target.ends_with("/self"), "{}", who.target);
            o.answer(at, who.id, lost.clone());
        }
        let reply = n.answer(&active, tai(at));
        o.answer(at, active.id, reply);
        run(&mut o, &mut [&mut n], at);
        match want {
            None => assert!(o.outcome(id(&n)).unwrap().is_shown()),
            Some(want) => assert_eq!(o.outcome(id(&n)), Some(&want)),
        }
        assert_eq!(n.sent("PATCH"), usize::from(times == 1));
    }
}

fn heard(index: u32, own: &str) -> Via {
    Via::Heard(Card {
        index,
        own: ip(own),
    })
}

#[test]
fn another_way_to_the_same_address_is_not_called_another_address() {
    let n = node();
    let was = seen(&n.control(), Side::Receiver, n.receivers[0]);
    let by = |via| {
        let mut t = was.clone();
        t.control.addr.via = via;
        Box::new(t)
    };
    let own = |index| Card {
        index,
        own: ip("192.0.2.7"),
    };
    for (before, now, words) in [
        (
            heard(2, "192.0.2.6"),
            heard(3, "192.0.2.7"),
            "controlled through another network card, 192.0.2.7",
        ),
        (
            heard(3, "192.0.2.6"),
            heard(3, "192.0.2.7"),
            "controlled through a network card that now has the address 192.0.2.7",
        ),
        (
            Via::Routes,
            Via::Named(own(3)),
            "controlled through the network card 192.0.2.7",
        ),
        (
            heard(3, "192.0.2.7"),
            Via::Routes,
            "controlled in another way",
        ),
        (
            heard(3, "192.0.2.7"),
            Via::Named(own(3)),
            "controlled in another way",
        ),
    ] {
        let said = Outcome::TargetChanged {
            was: by(before),
            is: Some(by(now)),
        }
        .to_string();
        assert!(said.ends_with(&format!("({words})")), "{said}");
    }
    // A Sender's transport file too, and another file at the same place.
    let file = |via, name: &str| {
        let from = At {
            addr: "192.0.2.5:80".parse().unwrap(),
            via,
        };
        let href = format!("http://192.0.2.44/sdp/{name}");
        let link = link::check(&href, Scheme::Http, from).unwrap();
        let mut s = saw();
        s.manifest = Some(link::admit(link, &all).unwrap());
        s
    };
    let (one, other) = (heard(2, "192.0.2.6"), heard(3, "192.0.2.7"));
    for (now, words) in [
        (
            file(other, "mic1"),
            "(through another network card, 192.0.2.7)",
        ),
        (
            file(one, "mic2"),
            "(with another transport file, /sdp/mic2)",
        ),
    ] {
        let said = changed(&file(one, "mic1"), Some(&now)).to_string();
        assert!(said.ends_with(words), "{said}");
    }
}

#[test]
fn a_change_is_for_exactly_the_receiver_that_was_seen() {
    let now = secs(10);
    let n = node();
    let (id, control) = (n.receivers[0], n.control());
    let was = seen(&control, Side::Receiver, id);
    let elsewhere = |addr: &str, node: Uuid| {
        let device = json!({"controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
            "href": format!("http://{addr}/x-nmos/connection/v1.1/")}]});
        control_of(&device.to_string(), ip("192.0.2.5"), &all)
            .unwrap()
            .of_node(node, None, ip("192.0.2.5"), &all)
    };
    let other = Uuid::new_v4([0x55; 16]);
    let with = |change: &dyn Fn(&mut Target)| {
        let mut t = was.clone();
        change(&mut t);
        Some(t)
    };
    let conflict = Doubt::Conflict(Conflict {
        shown: "192.0.2.5:80".parse().unwrap(),
        other: "192.0.2.6:80".parse().unwrap(),
    });
    let same = "\"In 1\" on \"Amp A\"";
    for (is, words) in [
        (
            with(&|t| t.label = "Main PA".into()),
            "\"Main PA\" on \"Amp A\"".into(),
        ),
        (
            with(&|t| t.device_label = "Amp B".into()),
            "\"In 1\" on \"Amp B\"".into(),
        ),
        (
            with(&|t| t.device = other),
            format!("{same} (another device, {other})"),
        ),
        (
            with(&|t| t.control = elsewhere("192.0.2.11:3212", node_id())),
            format!("{same} (controlled at another address, 192.0.2.11:3212)"),
        ),
        // The same address, and another way to it.
        (
            with(&|t| t.control.addr.via = heard(3, "192.0.2.7")),
            format!("{same} (controlled through the network card 192.0.2.7)"),
        ),
        (
            with(&|t| t.control = elsewhere("192.0.2.10:3212", other)),
            format!("{same} (on another node, {other})"),
        ),
        (
            with(&|t| t.doubt = Some(conflict)),
            format!("{same}, and 192.0.2.5:80 and 192.0.2.6:80 differ on what it is"),
        ),
        (None, "gone".into()),
    ] {
        let want = Outcome::TargetChanged {
            was: Box::new(was.clone()),
            is: is.clone().map(Box::new),
        };
        assert_eq!(
            want.to_string(),
            format!("Changed meanwhile: was {same}, is now {words}")
        );
        assert!(want.is_final() && !want.is_shown());
        // It changed right before the request: found by that comparison.
        let mut n = node();
        let mut o = op(&n, vec![connect(id)], When::Now);
        loop {
            let ready = o.wake_at(now) == Some(now) || o.wake_at(now).is_none();
            assert!(ready);
            NOW.with_borrow_mut(|now| now.insert(id, is.clone()));
            let Some(call) = o.poll_compared(now, &Is(still)) else {
                break;
            };
            assert_eq!(call.method, "GET");
            let reply = n.answer(&call, tai(now));
            o.answer(now, call.id, reply);
        }
        assert_eq!(o.outcome(id), Some(&want));
        assert_eq!(n.sent("PATCH"), 0);
        // It had changed while it was held.
        NOW.with_borrow_mut(|now| now.insert(id, is.clone()));
        let made = Operation::new(
            control.clone(),
            Side::Receiver,
            vec![connect(id).on(was.clone())],
            When::Now,
            CallId(0),
            Config::default(),
            &Is(still),
        );
        match is.and_then(|t| t.doubt) {
            Some(doubt) => {
                assert_eq!(made.err(), Some(OperationFault::TargetInDoubt(id, doubt)));
            }
            None => assert_eq!(made.unwrap().outcome(id), Some(&want)),
        }
    }

    // A registry that is out of reach meanwhile says nothing against it.
    let mut n = node();
    let mut o = op(&n, vec![connect(id)], When::Now);
    let away = with(&|t| t.doubt = Some(Doubt::NotConfirmed));
    NOW.with_borrow_mut(|now| now.insert(id, away));
    o.compare(&Is(still));
    run(&mut o, &mut [&mut n], now);
    assert!(o.outcome(id).unwrap().is_shown());

    // Every change says what was seen, and of the right one.
    let make = |item: Item| {
        Operation::new(
            control.clone(),
            Side::Receiver,
            vec![item],
            When::Now,
            CallId(0),
            Config::default(),
            &Is(still),
        )
        .err()
    };
    let bare = Item::receiver(id, &disconnect_patch());
    assert_eq!(make(bare.clone()), Some(OperationFault::TargetNotShown(id)));
    for wrong in [
        with(&|t| t.id = other),
        with(&|t| t.side = Side::Sender),
        with(&|t| t.control = elsewhere("192.0.2.11:3212", node_id())),
    ] {
        let made = make(bare.clone().on(wrong.unwrap()));
        assert_eq!(made, Some(OperationFault::OtherTarget(id)));
    }
    let unsure = with(&|t| t.doubt = Some(Doubt::NotConfirmed)).unwrap();
    let fault = OperationFault::TargetInDoubt(id, Doubt::NotConfirmed);
    assert_eq!(make(bare.on(unsure)), Some(fault));
}

#[test]
fn a_take_looks_each_change_up_once_before_its_request() {
    struct Counts(std::cell::Cell<usize>);
    impl Now for Counts {
        fn sender(&self, _: Uuid) -> Option<Shown> {
            self.0.set(self.0.get() + 1);
            Some(saw())
        }
        fn target(&self, side: Side, id: Uuid) -> Option<Target> {
            Is(still).target(side, id)
        }
    }
    host(Some(SDP));
    let made = new_take(
        Hall::entries(150),
        When::Now,
        None,
        &Config::default(),
        &still,
    );
    let mut take = made.unwrap();
    let is = std::rc::Rc::new(Counts(std::cell::Cell::new(0)));
    let mut hall = Hall::new(150);
    hall.is = Some(is.clone());
    hall.run(&mut take, Duration::ZERO, None, &|_| {
        Some(Duration::from_millis(20))
    });
    assert!(take.report().all_done(), "{}", take.report());
    println!("{} look-ups for 150 devices", is.0.get());
    assert!(is.0.get() <= 300, "{}", is.0.get());
}

#[test]
fn a_nodes_own_api_is_asked_only_at_the_address_of_its_control() {
    // What is asked first of a Control with this Node resource.
    let first = |resource: Option<Value>, peers: &dyn link::PeerFilter| {
        let n = node();
        let text = resource.map(|r| r.to_string());
        let device = json!({"controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
            "href": "http://192.0.2.10:3212/x-nmos/connection/v1.1/"}]});
        let control = control_of(&device.to_string(), ip("192.0.2.5"), &all)
            .unwrap()
            .of_node(node_id(), text.as_deref(), ip("192.0.2.5"), peers);
        let mut o = new_op(
            control,
            Side::Receiver,
            vec![connect(n.receivers[0])],
            When::Now,
            CallId(0),
            Config::default(),
            &still,
        )
        .unwrap();
        o.poll(secs(1)).unwrap();
        let who = o.poll(secs(1)).unwrap();
        (who.addr.to_string(), who.target)
    };
    let list = || {
        (
            "192.0.2.10:3212".to_string(),
            "/x-nmos/connection/v1.1/single/receivers/".to_string(),
        )
    };
    let at = |host: &str, port: u16, protocol: &str| json!({"host": host, "port": port, "protocol": protocol});
    let with = |href: &str, versions: Value, endpoints: Value| {
        Some(json!({"href": href, "api": {"versions": versions, "endpoints": endpoints}}))
    };
    let own = |port: u16, version: &str| {
        (
            format!("192.0.2.10:{port}"),
            format!("/x-nmos/node/{version}/self"),
        )
    };
    // By its endpoint, or its `href`, at the version it has.
    let got = first(
        with(
            "http://192.0.2.99:80/",
            json!(["v1.1", "v1.2"]),
            json!([at("192.0.2.99", 80, "http"), at("192.0.2.10", 81, "http")]),
        ),
        &all,
    );
    assert_eq!(got, own(81, "v1.2"));
    let got = first(with("http://192.0.2.10:82", json!([]), json!([])), &all);
    assert_eq!(got, own(82, "v1.3"));
    // At another address, by a name, over https only, not admitted, or not
    // held: the list.
    for (resource, admitted) in [
        (
            with(
                "http://192.0.2.99/",
                json!([]),
                json!([at("192.0.2.98", 80, "http")]),
            ),
            true,
        ),
        (
            with(
                "http://box.example/",
                json!([]),
                json!([at("box.example", 80, "http")]),
            ),
            true,
        ),
        (
            with(
                "https://192.0.2.10/",
                json!([]),
                json!([at("192.0.2.10", 443, "https")]),
            ),
            true,
        ),
        (with("http://192.0.2.10/", json!([]), json!([])), false),
        (Some(json!([])), true),
        (None, true),
    ] {
        assert_eq!(
            first(resource.clone(), &|_: IpAddr| admitted),
            list(),
            "{resource:?}"
        );
    }
}

#[test]
fn staged_is_not_active() {
    let mut n = node();
    let id = n.receivers[0];
    let mut o = op(&n, vec![connect(id)], When::Stage);
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(o.outcome(id), Some(&Outcome::Staged));
    assert_eq!(o.outcome(id).unwrap().to_string(), "staged");
    // The request carried no activation, and the device's own `/staged`
    // was read after it.
    assert_eq!(
        n.log.last().unwrap().1,
        format!("/x-nmos/connection/v1.1/single/receivers/{id}/staged")
    );
    assert_eq!(n.active(id)["sender_id"], Value::Null, "nothing is active");
    assert_eq!(
        n.api.receiver(id).unwrap().staged().sender_id,
        Some(sender())
    );
    // Nothing to undo: nothing was activated.
    assert!(o.undo().is_empty());
}

#[test]
fn a_refusal_is_said_with_its_status_and_the_devices_words() {
    // 400: the device does not take these settings.
    let mut n = node();
    let id = n.receivers[0];
    n.face.refuse.insert(
        id,
        NmosError::bad_request("no\u{1b}[31m such group\n".to_string() + &"x".repeat(500)),
    );
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    let out = o.outcome(id).unwrap().clone();
    let Outcome::Refused { status: 400, error } = &out else {
        panic!("{out:?}")
    };
    assert_eq!(out.refusal(), Some(Refusal::BadRequest));
    assert!(error.starts_with("no [31m such group "), "{error:?}");
    assert_eq!(error.chars().count(), 200, "cut");
    assert!(!error.chars().any(char::is_control));
    assert!(out
        .to_string()
        .starts_with("refused: the device does not take these settings (400: no [31m such group"));
    assert_eq!(n.active(id)["sender_id"], Value::Null);
    assert_eq!(n.sent("GET"), 1, "no read after a refusal");
    assert!(o.undo().is_empty(), "nothing was changed");

    // 423: locked by a scheduled activation.
    let mut n = node();
    let id = n.receivers[0];
    let far = tai(secs(3_600));
    let lock = json!({"activation": {"mode": "activate_scheduled_absolute", "requested_time": far.to_string()}});
    let target = format!("/x-nmos/connection/v1.1/single/receivers/{id}/staged");
    let r = n.api.handle(
        &Request::new("PATCH", &target)
            .with_host("192.0.2.10")
            .with_json(lock.to_string().as_bytes()),
        tai(secs(0)),
        &mut n.face,
    );
    assert_eq!(r.status, 202);
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(o.outcome(id).unwrap().refusal(), Some(Refusal::Locked));
    assert!(o
        .outcome(id)
        .unwrap()
        .to_string()
        .starts_with("refused: locked, a scheduled change is pending (423"));

    // 404: the device has no such Receiver. Said at the first read, and
    // nothing is sent.
    let mut n = node();
    let gone = Uuid::new_v4([0x99; 16]);
    let mut o = op(&n, vec![connect(gone)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(o.outcome(gone).unwrap().refusal(), Some(Refusal::NotFound));
    assert_eq!(n.sent("PATCH"), 0);

    // The words for the others.
    for (status, refusal, words) in [
        (401, Refusal::NotAllowed, "refused: not allowed (401)"),
        (403, Refusal::NotAllowed, "refused: not allowed (403)"),
        (500, Refusal::DeviceFailed, "the device failed (500)"),
        (503, Refusal::DeviceFailed, "the device failed (503)"),
        (302, Refusal::Other, "refused (302)"),
    ] {
        let out = Outcome::Refused {
            status,
            error: String::new(),
        };
        assert_eq!(
            (out.refusal(), out.to_string().as_str()),
            (Some(refusal), words)
        );
    }
}

#[test]
fn no_answer_is_not_a_refusal_and_is_said_by_where_it_happened() {
    // The device is not there: nothing was sent.
    let mut n = node();
    let id = n.receivers[0];
    n.silent = true;
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    let out = o.outcome(id).unwrap();
    assert_eq!(
        out,
        &Outcome::NoAnswer {
            stage: Stage::Before,
            failure: Failure::Timeout
        }
    );
    assert_eq!(out.to_string(), "no answer; nothing was sent (timed out)");
    assert_eq!(n.sent("PATCH"), 0);
    assert!(o.undo().is_empty());

    // The request reached the device and its answer was lost: the
    // device's own `/active` is read, and it shows the change.
    let mut n = node();
    n.answer_lost = Some("PATCH");
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    let out = o.outcome(id).unwrap();
    assert_eq!(out, &Outcome::Active { answered: false });
    assert_eq!(
        out.to_string(),
        "active (the request got no answer; the device shows it)"
    );

    // The request got no answer and the device does not show it.
    let mut n = node();
    let mut o = op(&n, vec![connect(id)], When::Now);
    let now = secs(1);
    let patch = to_request(&mut o, &mut n, now);
    assert_eq!(patch.method, "PATCH");
    o.answer(now, patch.id, Reply::Failed(Failure::NoConnection));
    assert_eq!(o.outcome(id), Some(&Outcome::Waiting), "not known yet");
    run(&mut o, &mut [&mut n], now);
    let out = o.outcome(id).unwrap();
    assert_eq!(
        out,
        &Outcome::NoAnswer {
            stage: Stage::Request,
            failure: Failure::NoConnection
        }
    );
    assert_eq!(
        out.to_string(),
        "no answer to the request; the device does not show it (no connection)"
    );
    // The device showed afterwards what it showed before: there is
    // nothing to put back.
    assert!(o.undo().is_empty());

    // Accepted, and then the device cannot be read.
    let mut n = node();
    let mut o = op(&n, vec![connect(id)], When::Now);
    let patch = to_request(&mut o, &mut n, now);
    let reply = n.answer(&patch, tai(now));
    o.answer(now, patch.id, reply);
    assert_eq!(o.outcome(id), Some(&Outcome::Accepted), "a yes is not done");
    assert!(!o.outcome(id).unwrap().is_shown());
    // It is read again for two seconds, and never answers.
    let mut at = now;
    let mut reads = 0;
    while !o.is_done() {
        at = o.wake_at(at).unwrap();
        let get = o.poll(at).unwrap();
        assert_eq!(get.method, "GET");
        o.answer(at, get.id, Reply::Failed(Failure::Timeout));
        reads += 1;
    }
    assert_eq!((reads, at), (9, now + secs(2)));
    let out = o.outcome(id).unwrap();
    assert_eq!(
        out,
        &Outcome::NoAnswer {
            stage: Stage::After,
            failure: Failure::Timeout
        }
    );
    assert_eq!(
        out.to_string(),
        "accepted, then no answer; not known whether it is done (timed out)"
    );
    // Nothing was read of it since: nothing is put back blind. Its
    // `/active` is read and shown to the person first.
    let undo = o.undo();
    assert!(undo.items.is_empty() && undo.pending.is_empty());
    assert_eq!(undo.unread, [id]);
    assert_eq!(o.undo_as_read(n.receivers[1], "{}"), None);
    let seen = n.active(id).to_string();
    let item = o.undo_as_read(id, &seen).unwrap();
    // Another controller takes it before the person says yes: left.
    let theirs = n.other_connects(id, tai(now + secs(3)));
    let mut back = op(&n, vec![item.clone()], When::Now);
    run(&mut back, &mut [&mut n], now + secs(4));
    assert_eq!(back.outcome(id), Some(&Outcome::ChangedMeanwhile));
    assert_eq!(n.active(id), theirs);
}

/// Answers an operation's reads until its request comes, and gives it.
fn to_request(o: &mut Operation, n: &mut Node, now: Duration) -> Call {
    loop {
        let call = o.poll(now).expect("no request came");
        if call.method != "GET" {
            return call;
        }
        let reply = n.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    }
}

#[test]
fn accepted_and_not_done_is_a_state_of_its_own() {
    // The device says 200 and leaves the Receiver as it was.
    let mut n = node();
    let id = n.receivers[0];
    n.face.ignore.insert(id);
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    let out = o.outcome(id).unwrap();
    let Outcome::AcceptedNotShown { place, differences } = out else {
        panic!("{out:?}")
    };
    assert_eq!(*place, Place::Active);
    let what: Vec<&str> = differences.iter().map(|d| d.what.as_str()).collect();
    assert_eq!(
        what,
        [
            "master_enable",
            "sender_id",
            "transport_file",
            "transport_params[0].multicast_ip",
            "transport_params[0].source_ip"
        ]
    );
    assert_eq!(
        (differences[0].asked.as_str(), differences[0].shown.as_str()),
        ("true", "false")
    );
    assert!(!out.is_shown() && out.is_final());
    assert!(
        out.to_string().starts_with(
            "accepted, not done: the device does not show master_enable true (it shows false), sender_id"
        ),
        "{out}"
    );
    // Left as it was: nothing to put back.
    assert!(o.undo().is_empty());
}

#[test]
fn several_receivers_of_one_device_go_in_one_bulk_request_and_each_has_its_own_answer() {
    let mut n = node();
    let ids = n.receivers.clone();
    n.face
        .refuse
        .insert(ids[2], NmosError::bad_request("not this one"));
    let items: Vec<Item> = ids.iter().map(|id| connect(*id)).collect();
    let mut o = op(&n, items, When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(n.sent("POST"), 1, "one bulk request");
    assert_eq!(n.sent("PATCH"), 0);
    assert_eq!(
        n.sent("GET"),
        5 + 4,
        "each read before, and the four accepted after"
    );
    for (i, id) in ids.iter().enumerate() {
        let out = o.outcome(*id).unwrap();
        if i == 2 {
            assert_eq!(
                out,
                &Outcome::Refused {
                    status: 400,
                    error: "not this one".into()
                }
            );
            assert_eq!(n.active(*id)["sender_id"], Value::Null);
        } else {
            assert_eq!(out, &Outcome::Active { answered: true }, "{i}");
            assert_eq!(n.active(*id)["master_enable"], json!(true));
        }
    }
    assert_eq!(o.outcomes().count(), 5);

    // Undo: what was active before is put back, for the four that
    // changed, and each is held to what the device showed after.
    let undo = o.undo();
    assert!(undo.unread.is_empty() && undo.pending.is_empty());
    let undo = undo.items;
    assert_eq!(undo.len(), 4);
    assert!(undo.iter().all(|i| i.id != ids[2]));
    let mut back = op(&n, undo.clone(), When::Now);
    run(&mut back, &mut [&mut n], secs(2));
    for id in &ids {
        let active = n.active(*id);
        assert_eq!(
            (&active["sender_id"], &active["master_enable"]),
            (&Value::Null, &json!(false))
        );
        assert_eq!(active["transport_params"][0]["multicast_ip"], Value::Null);
    }
    assert!(back
        .outcomes()
        .all(|(_, o)| *o == Outcome::Active { answered: true }));
    // Another controller changed one since: its undo leaves that one.
    let mut again = op(&n, undo, When::Now);
    run(&mut again, &mut [&mut n], secs(3));
    assert!(again
        .outcomes()
        .all(|(_, o)| *o == Outcome::ChangedMeanwhile));
}

#[test]
fn a_bulk_answer_is_read_for_each_element_and_never_summed_up() {
    let ids = node().receivers;
    let items = || ids.iter().map(|id| connect(*id)).collect::<Vec<Item>>();
    // The answer names only some, names one twice, and names a stranger.
    let mut n = node();
    n.bulk_answer = Some(json!([
        {"id": ids[0], "code": 200},
        {"id": ids[1], "code": 423, "error": "locked"},
        {"id": ids[1], "code": 200},
        {"id": Uuid::new_v4([0x42; 16]), "code": 200},
        {"id": ids[3], "code": 500, "error": "x".repeat(5_000), "debug": null},
    ]));
    // The device did all five; its answer is what lies.
    let mut o = op(&n, items(), When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(o.outcome(ids[0]), Some(&Outcome::Active { answered: true }));
    assert_eq!(
        o.outcome(ids[1]).unwrap().refusal(),
        Some(Refusal::Locked),
        "the first that names it"
    );
    // Not named: no answer for these, and the device's `/active` is
    // read: it shows the change.
    assert_eq!(
        o.outcome(ids[2]),
        Some(&Outcome::Active { answered: false })
    );
    assert_eq!(
        o.outcome(ids[4]),
        Some(&Outcome::Active { answered: false })
    );
    let Some(Outcome::Refused { status: 500, error }) = o.outcome(ids[3]) else {
        panic!()
    };
    assert_eq!(error.len(), 200);

    // A bulk answer that is no list, or is too large: no answer for any.
    let mut large = json!(ids
        .iter()
        .map(|id| json!({"id": id, "code": 200}))
        .collect::<Vec<_>>())
    .to_string()
    .into_bytes();
    large.resize(1 << 20, b' ');
    for body in [b"{}".to_vec(), large] {
        let mut n = node();
        let mut o = op(&n, items(), When::Now);
        let now = secs(1);
        loop {
            let call = o.poll(now).unwrap();
            if call.method == "POST" {
                // The device never got it.
                o.answer(now, call.id, Reply::Answer { status: 200, body });
                break;
            }
            let reply = n.answer(&call, tai(now));
            o.answer(now, call.id, reply);
        }
        run(&mut o, &mut [&mut n], now);
        for id in &ids {
            assert_eq!(
                o.outcome(*id),
                Some(&Outcome::NoAnswer {
                    stage: Stage::Request,
                    failure: Failure::Unreadable
                })
            );
        }
    }

    // The whole request refused: each element has that refusal.
    let mut n = node();
    let mut o = op(&n, items(), When::Now);
    let now = secs(1);
    loop {
        let call = o.poll(now).unwrap();
        if call.method == "POST" {
            let body = json!({"code": 403, "error": "no", "debug": null}).to_string();
            o.answer(
                now,
                call.id,
                Reply::Answer {
                    status: 403,
                    body: body.into_bytes(),
                },
            );
            break;
        }
        let reply = n.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    }
    assert!(o.is_done());
    assert!(o
        .outcomes()
        .all(|(_, o)| o.refusal() == Some(Refusal::NotAllowed)));
}

#[test]
fn a_device_without_bulk_gets_a_patch_for_each() {
    let mut n = node();
    n.no_bulk = true;
    let ids = n.receivers.clone();
    let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!((n.sent("POST"), n.sent("PATCH")), (1, 5));
    assert!(o
        .outcomes()
        .all(|(_, o)| *o == Outcome::Active { answered: true }));
}

/// Two Receivers of a device whose one request for both is out, and the
/// question who answers there, asked once more, too.
fn both_out(n: &mut Node, now: Duration) -> (Operation, Call, Call) {
    let items = n.receivers[..2].iter().map(|id| connect(*id)).collect();
    let mut o = op(n, items, When::Now);
    let mut reads: Vec<Call> = std::iter::from_fn(|| o.poll(now)).collect();
    // It takes long to say who it is, so that is asked again at once.
    let later = now + Duration::from_millis(600);
    let who = reads.iter().position(|c| c.target.ends_with("/self"));
    let first = reads.remove(who.unwrap());
    let reply = n.answer(&first, tai(later));
    o.answer(later, first.id, reply);
    let who = o.poll(later).unwrap();
    assert!(who.target.ends_with("/self"), "{}", who.target);
    for call in reads {
        let reply = n.answer(&call, tai(later));
        o.answer(later, call.id, reply);
    }
    let request = to_request(&mut o, n, later);
    assert!(request.target.contains("/bulk/"), "{}", request.target);
    (o, who, request)
}

const NO_BULK: Reply = Reply::Answer {
    status: 404,
    body: Vec::new(),
};

#[test]
fn a_take_ends_when_another_device_answers_and_the_request_for_all_is_refused() {
    // Found by the fuzzer: while the request for both was out, the device
    // said that it is another, or no more who it is. Then it answered that
    // it takes no request for several; and the take waited for nothing, for
    // ever.
    let other = Uuid::new_v4([0x55; 16]);
    let is_other = Reply::Answer {
        status: 200,
        body: json!({"id": other}).to_string().into_bytes(),
    };
    let another = Outcome::AnotherDevice {
        node: Some(node_id()),
        is: Some(other),
    };
    let mut n = node();
    let now = secs(1) + Duration::from_millis(600);
    let (mut o, who, request) = both_out(&mut n, secs(1));
    o.answer(now, who.id, is_other.clone());
    // What is out goes on: its answer is what counts.
    assert!(o.outcomes().all(|(_, o)| *o == Outcome::Waiting));
    o.answer(now, request.id, NO_BULK);
    assert_eq!(o.poll(now), None);
    assert!(o.is_done(), "it waits, and wakes at {:?}", o.wake_at(now));
    assert!(o.outcomes().all(|(_, o)| *o == another));

    // A device that did take it is judged by what it shows.
    let mut n = node();
    let (mut o, who, request) = both_out(&mut n, secs(1));
    o.answer(now, who.id, is_other);
    let reply = n.answer(&request, tai(now));
    o.answer(now, request.id, reply);
    run(&mut o, &mut [&mut n], now);
    assert!(o.outcomes().all(|(_, o)| o.is_shown()));
}

#[test]
fn stopped_while_the_request_for_all_is_out_no_other_follows_it() {
    // The device takes no request for several: each would go out alone now.
    let mut n = node();
    let now = secs(1) + Duration::from_millis(600);
    let (mut o, _, request) = both_out(&mut n, secs(1));
    o.stop_unsent();
    assert!(o.outcomes().all(|(_, o)| *o == Outcome::Waiting));
    o.answer(now, request.id, NO_BULK);
    assert_eq!(o.poll(now), None);
    assert!(o.outcomes().all(|(_, o)| *o == Outcome::Stopped));
    assert!(o.is_done());

    // Nor when the Sender became another in that time.
    let (mut o, _, request) = both_out(&mut n, secs(1));
    let is = shown("Mic 2", 9, "Stagebox");
    o.compare(&Is(|_| Some(is.clone())));
    o.answer(now, request.id, NO_BULK);
    assert_eq!(o.poll(now), None);
    let want = changed(&saw(), Some(&is));
    assert!(o.outcomes().all(|(_, o)| *o == want));
}

#[test]
fn at_a_time_is_done_only_when_the_time_has_come_and_active_says_so() {
    let mut n = node();
    let ids = n.receivers.clone();
    let now = secs(10);
    let lead = secs(2);
    let when = When::At {
        tai: tai(now + lead),
        due: now + lead,
    };
    // One of the two is accepted and then never activated.
    n.face.ignore.insert(ids[1]);
    let mut o = op(&n, vec![connect(ids[0]), connect(ids[1])], when);
    while let Some(call) = o.poll(now) {
        let reply = n.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    }
    // Accepted (202 in the bulk answer). Not done, and not said done.
    assert_eq!(o.outcome(ids[0]), Some(&Outcome::Accepted));
    assert_eq!(
        o.outcome(ids[0]).unwrap().to_string(),
        "accepted, not done yet"
    );
    assert!(!o.is_done());
    assert_eq!(n.active(ids[0])["sender_id"], Value::Null);
    // The device's `/active` is read when the time has come, and not
    // before.
    assert_eq!(
        o.wake_at(now),
        Some(now + lead + Duration::from_millis(250))
    );
    assert_eq!(o.poll(now + lead), None);
    let end = run(&mut o, &mut [&mut n], now);
    assert_eq!(o.outcome(ids[0]), Some(&Outcome::Active { answered: true }));
    assert_eq!(n.active(ids[0])["sender_id"], json!(sender().to_string()));
    // The other: read three more times, a second apart, then said.
    assert!(matches!(
        o.outcome(ids[1]),
        Some(Outcome::AcceptedNotShown {
            place: Place::Active,
            ..
        })
    ));
    assert_eq!(end, now + lead + Duration::from_millis(250) + secs(3));
    let body: Value = serde_json::from_slice(&{
        let mut o = op(&n, vec![connect(ids[2]), connect(ids[3])], when);
        let mut post = None;
        while let Some(call) = o.poll(now) {
            if call.method == "POST" {
                post = call.body.clone();
            }
            let reply = n.answer(&call, tai(now));
            o.answer(now, call.id, reply);
        }
        post.unwrap()
    })
    .unwrap();
    assert_eq!(
        body[0]["params"]["activation"],
        json!({"mode": "activate_scheduled_absolute", "requested_time": tai(now + lead).to_string()})
    );
}

#[test]
fn a_receiver_that_changed_since_it_was_held_is_left_alone() {
    let mut n = node();
    let ids = n.receivers.clone();
    // What the person was looking at.
    let held: Vec<String> = ids.iter().map(|id| n.active(*id).to_string()).collect();
    // Another controller connects the second meanwhile.
    let theirs = n.other_connects(ids[1], tai(secs(1)));
    n.log.clear();
    let items = vec![
        connect(ids[0]).held(&held[0]),
        connect(ids[1]).held(&held[1]),
    ];
    let mut o = op(&n, items, When::Now);
    run(&mut o, &mut [&mut n], secs(2));
    assert_eq!(o.outcome(ids[0]), Some(&Outcome::Active { answered: true }));
    let out = o.outcome(ids[1]).unwrap();
    assert_eq!(out, &Outcome::ChangedMeanwhile);
    assert_eq!(out.to_string(), "changed since it was held; left as it is");
    assert_eq!(n.active(ids[1]), theirs, "never changed back");
    // One was left to send: a `PATCH` for it alone.
    assert_eq!((n.sent("POST"), n.sent("PATCH")), (0, 1));
    // Only the activation differing is no change: the same thing
    // activated again by someone.
    let mut held: Value = serde_json::from_str(&n.active(ids[2]).to_string()).unwrap();
    held["activation"] =
        json!({"mode": "activate_immediate", "requested_time": null, "activation_time": "1:0"});
    let mut o = op(&n, vec![connect(ids[2]).held(&held.to_string())], When::Now);
    run(&mut o, &mut [&mut n], secs(3));
    assert_eq!(o.outcome(ids[2]), Some(&Outcome::Active { answered: true }));
}

#[test]
fn a_device_is_untrusted() {
    let n = node();
    let id = n.receivers[0];
    let now = secs(1);
    // An `/active` that is no object, or over the limit: nothing sent.
    let mut large = n.active(id);
    large["x"] = json!(" ".repeat(17 * 1024));
    for body in [
        b"[1,2]".to_vec(),
        b"\xff\xfe".to_vec(),
        large.to_string().into_bytes(),
    ] {
        let mut o = op(&n, vec![connect(id)], When::Now);
        let call = o.poll(now).unwrap();
        assert_eq!(call.limit, 16 * 1024);
        assert_eq!(call.timeout, secs(5));
        o.answer(now, call.id, Reply::Answer { status: 200, body });
        assert_eq!(
            o.outcome(id),
            Some(&Outcome::NoAnswer {
                stage: Stage::Before,
                failure: Failure::Unreadable
            })
        );
        assert_eq!(o.poll(now), None);
    }
    // An answer to a call never made, or made and answered, is ignored.
    let mut o = op(&n, vec![connect(id)], When::Now);
    let call = o.poll(now).unwrap();
    o.answer(now, CallId(999), Reply::Failed(Failure::Timeout));
    assert_eq!(o.outcome(id), Some(&Outcome::Waiting));
    o.answer(now, call.id, Reply::Failed(Failure::Timeout));
    let late = Reply::Answer {
        status: 200,
        body: b"{}".to_vec(),
    };
    o.answer(now, call.id, late);
    // It is asked for once more; then it is over.
    let again = o.poll(now).unwrap();
    assert_eq!(again.target, call.target);
    o.answer(now, again.id, Reply::Failed(Failure::Timeout));
    assert!(o.is_done());
    // The bounds of an operation.
    let many: Vec<Item> = (0..=256u32)
        .map(|k| connect(Uuid::new_v4((k as u128 + 1).to_be_bytes())))
        .collect();
    let made = new_op(
        n.control(),
        Side::Receiver,
        many,
        When::Now,
        CallId(0),
        Config::default(),
        &still,
    );
    assert_eq!(made.err(), Some(OperationFault::TooMany));
    let made = new_op(
        n.control(),
        Side::Receiver,
        vec![connect(id), connect(id)],
        When::Now,
        CallId(0),
        Config::default(),
        &still,
    );
    assert_eq!(made.err(), Some(OperationFault::Duplicate(id)));
    // At most four calls to one device at a time.
    let mut n = node();
    let ids = n.receivers.clone();
    let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), When::Now);
    let out: Vec<Call> = std::iter::from_fn(|| o.poll(now)).collect();
    let own = out.iter().filter(|c| c.addr == n.addr).count();
    // (Of its four places one is the request's.)
    assert_eq!((own, out.len()), (4, 5), "and who it is, and the Sender's");
    assert_eq!(o.wake_at(now), None, "it waits for an answer");
    let reply = n.answer(&out[0], tai(now));
    o.answer(now, out[0].id, reply);
    assert_eq!(o.wake_at(now), Some(now));
}

#[test]
fn a_control_link_is_checked_and_never_called_on_sight() {
    let from = ip("192.0.2.5");
    let dev = |controls: Value| json!({"id": "x", "controls": controls}).to_string();
    let ctl = |version: &str, href: &str| json!({"type": format!("urn:x-nmos:control:sr-ctrl/{version}"), "href": href});
    // The newest version this crate speaks, whatever the order; a
    // version it does not speak is passed over.
    let c = control_of(
        &dev(json!([
            ctl("v1.0", "http://192.0.2.10:1/x-nmos/connection/v1.0/"),
            ctl("v1.1", "http://192.0.2.10:2/x-nmos/connection/v1.1"),
            ctl("v1.2", "http://192.0.2.10:3/x-nmos/connection/v1.2/"),
            ctl("v9.9", "http://192.0.2.10:4/x-nmos/connection/v9.9/"),
        ])),
        from,
        &all,
    )
    .unwrap();
    assert_eq!(c.addr, "192.0.2.10:3".parse::<At>().unwrap());
    assert_eq!(c.base(), "/x-nmos/connection/v1.2/");
    let c = control_of(
        &dev(json!([ctl(
            "v1.1",
            "http://192.0.2.10:2/x-nmos/connection/v1.1"
        )])),
        from,
        &all,
    )
    .unwrap();
    assert_eq!(c.base(), "/x-nmos/connection/v1.1/", "the slash is added");
    // Links that are not followed.
    for (href, fault) in [
        (
            "http://device.example/x-nmos/connection/v1.1/",
            LinkFault::NotAnAddress,
        ),
        (
            "http://127.0.0.1:80/x-nmos/connection/v1.1/",
            LinkFault::Loopback,
        ),
        (
            "http://u:p@192.0.2.10/x-nmos/connection/v1.1/",
            LinkFault::Userinfo,
        ),
        (
            "https://192.0.2.10/x-nmos/connection/v1.1/",
            LinkFault::Scheme,
        ),
        (
            "http://192.0.2.10/x-nmos/connection/v1.1/?a=b",
            LinkFault::BadPath,
        ),
    ] {
        assert_eq!(
            control_of(&dev(json!([ctl("v1.1", href)])), from, &all),
            Err(ControlFault::Link(fault)),
            "{href}"
        );
    }
    // A bad link beside a good one of the same version: the good one.
    let c = control_of(
        &dev(json!([
            ctl("v1.1", "http://127.0.0.1/x-nmos/connection/v1.1/"),
            ctl("v1.1", "http://192.0.2.10:2/x-nmos/connection/v1.1/"),
        ])),
        from,
        &all,
    );
    assert_eq!(c.unwrap().addr.port(), 2);
    assert_eq!(
        control_of(&dev(json!([])), from, &all),
        Err(ControlFault::None)
    );
    assert_eq!(
        control_of(&dev(json!([1, "x", {"type": 5}])), from, &all),
        Err(ControlFault::None)
    );
    assert_eq!(
        control_of("nonsense", from, &all),
        Err(ControlFault::Unreadable)
    );
    assert_eq!(
        ControlFault::None.to_string(),
        "the device has no connection control"
    );

    // A Sender's transport file: the same reader of links, and a limit.
    let config = Config::default();
    let s = |href: Value| json!({"id": "x", "manifest_href": href}).to_string();
    let link = manifest_link(&s(json!("http://192.0.2.10:8080/sdp/1.sdp")), from, &all).unwrap();
    let call = manifest_call(&link, CallId(7), &config);
    assert_eq!(
        (
            call.method,
            call.target.as_str(),
            call.limit,
            call.addr.port()
        ),
        ("GET", "/sdp/1.sdp", 16 * 1024, 8080)
    );
    assert_eq!(
        manifest_link(&s(json!("http://localhost/x.sdp")), from, &all),
        Err(ManifestFault::Link(LinkFault::NotAnAddress))
    );
    assert_eq!(
        manifest_link(&s(Value::Null), from, &all),
        Err(ManifestFault::None)
    );
    assert_eq!(connect::sdp_packet_times(SDP), (Some(1.0), None));
}

#[test]
fn what_a_person_opens_is_read_and_nothing_else() {
    let mut n = node();
    let id = n.receivers[0];
    let control = n.control();
    let config = Config::default();
    let mut ask = |view: View| {
        let call = read(&control, Side::Receiver, id, view, CallId(1), &config);
        assert_eq!(call.method, "GET");
        n.answer(&call, tai(secs(1)))
    };
    let constraints: Constraints = read_as(&ask(View::Constraints)).unwrap();
    assert_eq!(constraints.0.len(), 1);
    let staged: Response<ReceiverStaged> = read_as(&ask(View::Staged)).unwrap();
    assert!(!staged.params.master_enable);
    let active: Response<ReceiverStaged> = read_as(&ask(View::Active)).unwrap();
    assert_eq!(active.params.sender_id, None);
    let transport: String = read_as(&ask(View::TransportType)).unwrap();
    assert_eq!(transport, "urn:x-nmos:transport:rtp");
    assert_eq!(n.log.len(), 4);
    // What is not there, not answered, or not what it should be.
    let gone = read(
        &control,
        Side::Receiver,
        Uuid::new_v4([9; 16]),
        View::Active,
        CallId(1),
        &config,
    );
    let reply = n.answer(&gone, tai(secs(1)));
    assert_eq!(read_as::<Value>(&reply), Err(ReadFault::Status(404)));
    assert_eq!(
        read_as::<Value>(&Reply::Failed(Failure::Timeout)),
        Err(ReadFault::Failed(Failure::Timeout))
    );
    let odd = Reply::Answer {
        status: 200,
        body: b"[".to_vec(),
    };
    assert_eq!(read_as::<Constraints>(&odd), Err(ReadFault::Unreadable));
    // Disconnecting is a patch like any other.
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(2));
    let mut o = op(&n, vec![Item::receiver(id, &disconnect_patch())], When::Now);
    run(&mut o, &mut [&mut n], secs(3));
    assert_eq!(o.outcome(id), Some(&Outcome::Active { answered: true }));
    assert_eq!(n.active(id)["master_enable"], json!(false));
}

// Take.

fn entries(node: &Node, which: &[usize]) -> Vec<Entry> {
    which
        .iter()
        .map(|i| Entry {
            control: node.control(),
            side: Side::Receiver,
            item: connect(node.receivers[*i]),
        })
        .collect()
}

#[test]
fn hold_five_take_and_one_refuses() {
    // As the person sees it: five Receivers on two devices, one refuses.
    let mut a = node_at("192.0.2.10:3212", 1);
    let mut b = node_at("192.0.2.20:3212", 2);
    let refuser = a.receivers[1];
    a.face
        .refuse
        .insert(refuser, NmosError::bad_request("no such group"));
    let mut all = entries(&a, &[0, 1, 2]);
    all.extend(entries(&b, &[0, 1]));
    // Held: nothing has been sent to either device.
    assert!(a.log.is_empty() && b.log.is_empty());
    let now = secs(100);
    let lead = secs(2);
    let when = When::At {
        tai: tai(now + lead),
        due: now + lead,
    };
    let mut take = new_take(all, when, Some(secs(3)), &Config::default(), &still).unwrap();
    assert_eq!(take.operations().len(), 2, "one for each device");
    assert_eq!(take.report().waiting.len(), 5);
    assert!(!take.report().all_done());
    // The requests go out; the time has not come.
    while let Some(call) = take.poll(now) {
        let node = if call.addr == a.addr { &mut a } else { &mut b };
        let reply = node.answer(&call, tai(now));
        take.answer(now, call.id, reply);
    }
    assert_eq!(
        (a.sent("POST"), b.sent("POST")),
        (1, 1),
        "one bulk request a device"
    );
    let report = take.report();
    assert_eq!(
        (
            report.not_done.len(),
            report.waiting.len(),
            report.done.len()
        ),
        (1, 4, 0)
    );
    assert!(!report.all_done());
    assert!(report
        .to_string()
        .starts_with("0 of 5 done, 1 not done, 4 waiting\nnot done: receiver "));
    // The time comes, and each device's own `/active` is read.
    run(&mut take, &mut [&mut a, &mut b], now);
    let report = take.report();
    assert!(!report.all_done(), "four of five is not done");
    assert_eq!(
        report.to_string(),
        format!(
            "4 of 5 done, 1 not done\n\
             not done: receiver {refuser} at 192.0.2.10:3212: refused: the device does not take these settings (400: no such group)\n\
             done: receiver {} at 192.0.2.10:3212: active\n\
             done: receiver {} at 192.0.2.10:3212: active\n\
             done: receiver {} at 192.0.2.20:3212: active\n\
             done: receiver {} at 192.0.2.20:3212: active",
            a.receivers[0], a.receivers[2], b.receivers[0], b.receivers[1]
        )
    );
    assert_eq!(
        report.list_age, None,
        "a list three seconds old needs no word"
    );
    // Undo puts the four back, and the refused one is not touched.
    let undo = take.undo();
    assert!(undo.unread.is_empty() && undo.pending.is_empty());
    let undo = undo.entries;
    assert_eq!(undo.len(), 4);
    let mut back = new_take(undo, When::Now, None, &Config::default(), &still).unwrap();
    run(&mut back, &mut [&mut a, &mut b], now + secs(10));
    assert!(back.report().all_done());
    assert_eq!(
        back.report().to_string().lines().next(),
        Some("4 of 4 done")
    );
    for id in &a.receivers {
        assert_eq!(a.active(*id)["sender_id"], Value::Null);
    }
}

#[test]
fn a_device_that_does_not_answer_and_one_changed_meanwhile() {
    let mut a = node_at("192.0.2.10:3212", 1);
    let mut b = node_at("192.0.2.20:3212", 2);
    b.silent = true;
    let held = a.active(a.receivers[1]).to_string();
    // Another controller takes a's second Receiver after it was held.
    a.other_connects(a.receivers[1], tai(secs(1)));
    let mut all = entries(&a, &[0, 1]);
    all[1].item = all[1].item.clone().held(&held);
    all.extend(entries(&b, &[0, 1]));
    // The list was read by a slow walk: 95 s old when the person decided.
    let mut take = new_take(all, When::Now, Some(secs(95)), &Config::default(), &still).unwrap();
    run(&mut take, &mut [&mut a, &mut b], secs(200));
    let report = take.report();
    assert_eq!(
        report.to_string(),
        format!(
            "1 of 4 done, 3 not done; decided on a list 95 s old\n\
             not done: receiver {} at 192.0.2.10:3212: changed since it was held; left as it is\n\
             not done: receiver {} at 192.0.2.20:3212: no answer; nothing was sent (timed out)\n\
             not done: receiver {} at 192.0.2.20:3212: no answer; nothing was sent (timed out)\n\
             done: receiver {} at 192.0.2.10:3212: active",
            a.receivers[1], b.receivers[0], b.receivers[1], a.receivers[0]
        )
    );
    assert!(!report.all_done());
    assert_eq!(b.sent("POST") + b.sent("PATCH"), 0);
    // The age is said from ten seconds on, and "never read whole" too.
    let age = |age| {
        new_take(
            entries(&a, &[0]),
            When::Now,
            age,
            &Config::default(),
            &still,
        )
        .unwrap()
        .report()
        .list_age
    };
    assert_eq!(age(Some(Duration::from_millis(9_999))), None);
    assert_eq!(age(Some(secs(10))), Some(secs(10)));
    assert_eq!(age(None), None);
    let never = new_take(
        entries(&a, &[0]),
        When::Now,
        Some(Duration::MAX),
        &Config::default(),
        &still,
    )
    .unwrap();
    assert!(never
        .report()
        .to_string()
        .starts_with("0 of 1 done, 1 waiting; decided on a list that was never read whole"));
}

fn op_is(
    node: &Node,
    items: Vec<Item>,
    when: When,
    is: &dyn Fn(Uuid) -> Option<Shown>,
) -> Operation {
    new_op(
        node.control(),
        Side::Receiver,
        items,
        when,
        CallId(0),
        Config::default(),
        is,
    )
    .unwrap()
}

fn changed(was: &Shown, is: Option<&Shown>) -> Outcome {
    Outcome::SenderChanged {
        was: Box::new(was.clone()),
        is: is.cloned().map(Box::new),
    }
}

#[test]
fn a_take_connects_exactly_the_sender_that_was_shown() {
    // Crews change over: the Sender the person picked is, by the time of
    // the Take, on another device, renamed, at another address, or
    // gone. Nothing is sent for it, and the words say what it was and
    // what it is.
    let mut a = node_at("192.0.2.10:3212", 1);
    let saw = saw();
    let mut moved = saw.clone();
    moved.manifest = Some(
        link::admit(
            link::check("http://192.0.2.44/sdp/mic1", Scheme::Http, ip("192.0.2.5")).unwrap(),
            &all,
        )
        .unwrap(),
    );
    let cases = [
        (
            Some(shown("Mic 1", 8, "Stagebox B")),
            "Changed meanwhile: was \"Mic 1\" on \"Stagebox A\", is now \"Mic 1\" on \"Stagebox B\"".to_owned(),
        ),
        (
            Some(shown("Guitar", 7, "Stagebox A")),
            "Changed meanwhile: was \"Mic 1\" on \"Stagebox A\", is now \"Guitar\" on \"Stagebox A\"".to_owned(),
        ),
        (
            None,
            "Changed meanwhile: was \"Mic 1\" on \"Stagebox A\", is now gone".to_owned(),
        ),
        // Another device under the same names: the IDs tell them apart.
        (
            Some(shown("Mic 1", 9, "Stagebox A")),
            format!(
                "Changed meanwhile: was \"Mic 1\" on \"Stagebox A\", is now \"Mic 1\" on \"Stagebox A\" (another device, {})",
                Uuid::new_v4([9; 16])
            ),
        ),
        // The same names and IDs, and its file is somewhere else now.
        (
            Some(moved),
            "Changed meanwhile: was \"Mic 1\" on \"Stagebox A\", is now \"Mic 1\" on \"Stagebox A\" (at another address, 192.0.2.44:80)".to_owned(),
        ),
    ];
    for (is, words) in cases {
        a.log.clear();
        HOST.with_borrow_mut(|h| h.asked = 0);
        // The first Receiver's Sender is as it was; the second's is not.
        let mut second = saw.clone();
        second.sender = Uuid::new_v4([0xdd; 16]);
        let items = vec![
            connect(a.receivers[0]),
            Item::connect(a.receivers[1], second.clone(), SDP),
        ];
        let is_second = is.clone().map(|mut s| {
            s.sender = second.sender;
            s
        });
        let mut o = op_is(&a, items, When::Now, &|id| {
            if id == sender() {
                Some(saw.clone())
            } else {
                is_second.clone()
            }
        });
        // Over before anything is called.
        let out = o.outcome(a.receivers[1]).unwrap().clone();
        assert_eq!(out, changed(&second, is_second.as_ref()));
        assert_eq!(out.to_string(), words);
        assert!(out.is_final() && !out.is_shown());
        run(&mut o, &mut [&mut a], secs(10));
        assert!(
            !a.log
                .iter()
                .any(|(_, target)| target.contains(&a.receivers[1].to_string())),
            "nothing at all went to the device for it: {:?}",
            a.log
        );
        assert_eq!(
            HOST.with_borrow(|h| h.asked),
            1,
            "nor to the Sender's device"
        );
        // The other change of the set is not held up by it.
        assert_eq!(
            o.outcome(a.receivers[0]),
            Some(&Outcome::Active { answered: true })
        );
        assert!(o.undo().items.iter().all(|i| i.id == a.receivers[0]));
    }
}

#[test]
fn a_sender_that_changes_up_to_the_moment_of_sending_stops_the_change() {
    let mut a = node_at("192.0.2.10:3212", 1);
    let saw = saw();
    let is = shown("Mic 1", 8, "Stagebox B");
    let now = secs(10);
    // While the read before is under way.
    let mut o = op(&a, vec![connect(a.receivers[0])], When::Now);
    let call = o.poll(now).unwrap();
    assert_eq!((call.method, call.addr), ("GET", a.addr));
    o.compare(&Is(|_| Some(is.clone())));
    assert_eq!(o.outcome(a.receivers[0]), Some(&Outcome::Waiting));
    assert_eq!(o.poll(now), None, "and nothing more is asked for it");
    let reply = a.answer(&call, tai(now));
    o.answer(now, call.id, reply);
    assert_eq!(o.outcome(a.receivers[0]), Some(&changed(&saw, Some(&is))));
    assert!(o.is_done());
    assert_eq!(o.poll(now), None);
    // After both reads, before the request.
    let mut o = op(&a, vec![connect(a.receivers[0])], When::Now);
    for _ in 0..2 {
        let call = o.poll(now).unwrap();
        assert_eq!(call.method, "GET");
        let reply = a.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    }
    o.compare(&Is(|_| None));
    run(&mut o, &mut [&mut a], now);
    assert_eq!(o.outcome(a.receivers[0]), Some(&changed(&saw, None)));
    assert_eq!((a.sent("PATCH"), a.sent("POST")), (0, 0));

    // Once the request is out, a later change is not this outcome: the
    // device's own answer is.
    let mut o = op(&a, vec![connect(a.receivers[1])], When::Now);
    let call = to_request(&mut o, &mut a, now);
    assert_eq!(call.method, "PATCH");
    o.compare(&Is(|_| None));
    let reply = a.answer(&call, tai(now));
    o.answer(now, call.id, reply);
    run(&mut o, &mut [&mut a], now);
    assert_eq!(
        o.outcome(a.receivers[1]),
        Some(&Outcome::Active { answered: true })
    );
}

#[test]
fn the_senders_transport_file_is_read_again_and_must_name_the_stream_held() {
    let mut a = node_at("192.0.2.10:3212", 1);
    let id = a.receivers[0];
    let now = secs(10);
    // The Sender's device now serves another stream under the same ID
    // and names (an address taken over by another device).
    let item = connect(id);
    host(Some(OTHER_SDP));
    let mut o = op(&a, vec![item.clone()], When::Now);
    run(&mut o, &mut [&mut a], now);
    let out = o.outcome(id).unwrap();
    assert_eq!(
        *out,
        Outcome::StreamChanged {
            was: "239.69.1.2:5004 from 192.0.2.99".into(),
            is: Some("239.69.9.9:5004 from 192.0.2.77".into()),
        }
    );
    assert_eq!(
        out.to_string(),
        "Changed meanwhile: the stream was 239.69.1.2:5004 from 192.0.2.99, \
         is now 239.69.9.9:5004 from 192.0.2.77"
    );
    assert_eq!((a.sent("PATCH"), a.sent("POST")), (0, 0));
    assert!(o.undo().is_empty());
    // The same paths in another format.
    host(Some(&SDP.replace("L24/48000/2", "L16/48000/2")));
    let mut o = op(&a, vec![item.clone()], When::Now);
    run(&mut o, &mut [&mut a], now);
    assert_eq!(
        o.outcome(id).unwrap().to_string(),
        "Changed meanwhile: the stream was 239.69.1.2:5004 from 192.0.2.99, \
         is now 239.69.1.2:5004 from 192.0.2.99 in another format"
    );
    // It has no file any more.
    host(None);
    let mut o = op(&a, vec![item.clone()], When::Now);
    run(&mut o, &mut [&mut a], now);
    assert_eq!(
        o.outcome(id).unwrap().to_string(),
        "Changed meanwhile: the stream was 239.69.1.2:5004 from 192.0.2.99, is now gone"
    );
    // Its device does not answer.
    HOST.with_borrow_mut(|h| h.silent = true);
    let mut o = op(&a, vec![item.clone()], When::Now);
    run(&mut o, &mut [&mut a], now);
    HOST.with_borrow_mut(|h| h.silent = false);
    let out = o.outcome(id).unwrap();
    assert_eq!(
        *out,
        Outcome::NoAnswer {
            stage: Stage::Sender,
            failure: Failure::Timeout
        }
    );
    assert_eq!(
        out.to_string(),
        "the sender's device did not answer; nothing was sent (timed out)"
    );
    // A file too large to be one.
    host(Some(&"a=x\r\n".repeat(4_000)));
    let mut o = op(&a, vec![item.clone()], When::Now);
    let call = loop {
        let call = o.poll(now).unwrap();
        if call.addr == host_addr() {
            break call;
        }
        let reply = a.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    };
    assert_eq!(call.limit, 16 * 1024);
    o.answer(
        now,
        call.id,
        Reply::Answer {
            status: 200,
            body: vec![b'a'; 16 * 1024 + 1],
        },
    );
    assert!(matches!(
        o.outcome(id),
        Some(Outcome::NoAnswer {
            stage: Stage::Sender,
            failure: Failure::TooLarge
        })
    ));
    assert_eq!(
        (a.sent("PATCH"), a.sent("POST")),
        (0, 0),
        "in none of these"
    );
    // A session that only counts up its version is the same stream.
    host(Some(&SDP.replace("o=- 1 1", "o=- 1 2")));
    let mut o = op(&a, vec![item], When::Now);
    run(&mut o, &mut [&mut a], now);
    assert_eq!(o.outcome(id), Some(&Outcome::Active { answered: true }));
}

#[test]
fn a_change_that_names_a_sender_says_which_one_was_seen() {
    let a = node_at("192.0.2.10:3212", 1);
    let id = a.receivers[0];
    let make = |item: Item| {
        new_op(
            a.control(),
            Side::Receiver,
            vec![item],
            When::Now,
            CallId(0),
            Config::default(),
            &still,
        )
        .err()
    };
    // Any ID with any file, and nothing of what the person saw.
    assert_eq!(
        make(Item::receiver(id, &connect_patch(sender(), SDP))),
        Some(OperationFault::SenderNotShown(id))
    );
    // What was seen is another Sender than the patch connects.
    let mut other = saw();
    other.sender = Uuid::new_v4([0xdd; 16]);
    assert_eq!(
        make(Item::receiver(id, &connect_patch(sender(), SDP)).shown(other)),
        Some(OperationFault::ShownOtherSender(id))
    );
    // A file in the patch, and the Sender seen has none to read again.
    let mut bare = saw();
    bare.manifest = None;
    assert_eq!(
        make(Item::connect(id, bare, SDP)),
        Some(OperationFault::NoTransportFile(id))
    );
    // Disconnecting names no Sender.
    assert_eq!(make(Item::receiver(id, &disconnect_patch())), None);
}

#[test]
fn active_is_said_only_when_the_devices_legs_are_the_streams() {
    // The device takes the new Sender's ID and goes on playing the old
    // stream: its legs and its file are the old ones.
    let mut n = node();
    let id = n.receivers[0];
    n.other_connects(id, tai(secs(1)));
    n.face.kept.insert(
        id,
        serde_json::from_value(n.active(id)).map(|mut s: ReceiverStaged| {
            s.transport_params = serde_json::from_value(json!([
                {"source_ip": "192.0.2.77", "multicast_ip": "239.69.9.9", "interface_ip": "192.0.2.10",
                 "destination_port": 5004, "rtp_enabled": true}
            ]))
            .unwrap();
            s
        })
        .unwrap(),
    );
    n.face.half.insert(id);
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(2));
    assert_eq!(n.active(id)["sender_id"], json!(sender().to_string()));
    let out = o.outcome(id).unwrap();
    let Outcome::AcceptedNotShown { differences, .. } = out else {
        panic!("{out:?}")
    };
    let what: Vec<(&str, &str, &str)> = differences
        .iter()
        .map(|d| (d.what.as_str(), d.asked.as_str(), d.shown.as_str()))
        .collect();
    assert_eq!(
        what,
        [
            (
                "transport_params[0].multicast_ip",
                "\"239.69.1.2\"",
                "\"239.69.9.9\""
            ),
            (
                "transport_params[0].source_ip",
                "\"192.0.2.99\"",
                "\"192.0.2.77\""
            ),
            (
                "transport_file",
                "\"239.69.1.2:5004 from 192.0.2.99\"",
                "\"239.69.9.9:5004 from 192.0.2.77\""
            ),
        ]
    );
    assert!(!out.is_shown());
}

#[test]
fn the_paths_of_an_sdp() {
    let leg = |dest: &str, port, source: Option<&str>| Leg {
        dest: Some(ip(dest)),
        port,
        sources: source.map(ip).into_iter().collect(),
    };
    assert_eq!(sdp_legs(SDP), [leg("239.69.1.2", 5004, Some("192.0.2.99"))]);
    // Two paths, the address of the session for the one without its own.
    let two = "v=0\r\nc=IN IP4 239.1.1.1/32\r\na=source-filter: incl IN IP4 * 192.0.2.1\r\n\
               m=audio 5004 RTP/AVP 97\r\na=mid:1\r\n\
               m=audio 5006 RTP/AVP 97\r\nc=IN IP4 239.2.2.2/32\r\n\
               a=source-filter: incl IN IP4 239.2.2.2 192.0.2.2\r\n";
    assert_eq!(
        sdp_legs(two),
        [
            leg("239.1.1.1", 5004, Some("192.0.2.1")),
            leg("239.2.2.2", 5006, Some("192.0.2.2"))
        ]
    );
    assert_eq!(sdp_legs("nonsense"), []);
    assert_eq!(sdp_legs(&"m=audio 1 RTP/AVP 0\r\n".repeat(100)).len(), 8);
    assert_eq!(
        leg("239.1.1.1", 5004, Some("192.0.2.1")).to_string(),
        "239.1.1.1:5004 from 192.0.2.1"
    );
}

#[test]
fn undo_never_overwrites_somebody_else() {
    // Our change was accepted and not shown as asked; then another
    // controller connected the Receiver. Undo leaves theirs.
    let mut n = node();
    let id = n.receivers[0];
    n.face.half.insert(id);
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert!(matches!(
        o.outcome(id),
        Some(Outcome::AcceptedNotShown { .. })
    ));
    n.face.half.clear();
    let theirs = n.other_connects(id, tai(secs(5)));
    let undo = o.undo();
    assert_eq!((undo.items.len(), undo.unread.len()), (1, 0));
    let mut back = op(&n, undo.items, When::Now);
    run(&mut back, &mut [&mut n], secs(6));
    assert_eq!(back.outcome(id), Some(&Outcome::ChangedMeanwhile));
    assert_eq!(n.active(id), theirs);
    assert_eq!(n.sent("PATCH"), 1, "ours, and no second one");
}

#[test]
fn one_receiver_twice_in_a_take_is_refused() {
    let a = node_at("192.0.2.10:3212", 1);
    let device = |version: &str| {
        json!({"controls": [{
            "type": format!("urn:x-nmos:control:sr-ctrl/{version}"),
            "href": format!("http://{}/x-nmos/connection/{version}/", a.addr),
        }]})
        .to_string()
    };
    let by = |version: &str| Entry {
        control: control_of(&device(version), a.addr.ip(), &all).unwrap(),
        side: Side::Receiver,
        item: connect(a.receivers[0]),
    };
    let made = new_take(
        vec![by("v1.1"), by("v1.2")],
        When::Now,
        None,
        &Config::default(),
        &still,
    );
    assert_eq!(made.err(), Some(TakeFault::Duplicate(a.receivers[0])));
}

#[test]
fn a_scheduled_change_is_not_sent_once_its_time_has_passed() {
    let mut n = node();
    let ids = n.receivers.clone();
    let now = secs(10);
    let lead = secs(2);
    let when = When::At {
        tai: tai(now + lead),
        due: now + lead,
    };
    let mut o = op(&n, vec![connect(ids[0]), connect(ids[1])], when);
    // The first reads are slow: their answers come when the time has
    // passed.
    let mut calls = Vec::new();
    while let Some(call) = o.poll(now) {
        calls.push(call);
    }
    let late = now + lead;
    for call in calls {
        let reply = n.answer(&call, tai(late));
        o.answer(late, call.id, reply);
    }
    run(&mut o, &mut [&mut n], late);
    for id in &ids[..2] {
        let out = o.outcome(*id).unwrap();
        assert_eq!(*out, Outcome::TooLate);
        assert_eq!(out.to_string(), "not sent: its time had passed");
    }
    assert_eq!((n.sent("PATCH"), n.sent("POST")), (0, 0));
    assert!(o.undo().is_empty());
}

/// `count` devices of one Receiver each, played by numbers: a call to
/// one takes `takes(n)` (`None`: it says nothing, and the call times
/// out after its 5 s).
struct Hall {
    count: usize,
    /// When each took its request, and when it plays it.
    on: BTreeMap<usize, Duration>,
    /// The most devices that had a call out at one time.
    most: usize,
    /// When each was first called.
    first: BTreeMap<usize, Duration>,
    /// When the Sender's file was asked for.
    files: Vec<Duration>,
    /// Whoever serves files here says nothing.
    no_files_at: Option<At>,
    /// Whoever serves files here is busy (`503`), and asks to wait so long.
    busy_at: Option<(At, Duration)>,
    /// What is compared before each request.
    is: Option<std::rc::Rc<dyn Now>>,
}

/// A file is asked for twice in half a second by nobody.
fn not_too_often(files: &[Duration]) {
    for two in files.windows(2) {
        assert!(two[1] - two[0] >= Duration::from_millis(500), "{two:?}");
    }
}

impl Hall {
    fn addr(n: usize) -> At {
        format!("10.0.{}.{}:80", n / 250, n % 250 + 1)
            .parse()
            .unwrap()
    }

    fn receiver(n: usize) -> Uuid {
        let mut id = [1; 16];
        id[..8].copy_from_slice(&(n as u64).to_be_bytes());
        Uuid::new_v4(id)
    }

    fn entries(count: usize) -> Vec<Entry> {
        (0..count)
            .map(|n| {
                let device = json!({"controls": [{
                    "type": "urn:x-nmos:control:sr-ctrl/v1.1",
                    "href": format!("http://{}/x-nmos/connection/v1.1/", Hall::addr(n)),
                }]});
                Entry {
                    control: control_of(&device.to_string(), Hall::addr(n).ip(), &all).unwrap(),
                    side: Side::Receiver,
                    item: connect(Hall::receiver(n)),
                }
            })
            .collect()
    }

    fn shows(on: bool) -> Vec<u8> {
        json!({
            "sender_id": on.then(|| sender().to_string()), "master_enable": on,
            "transport_file": {"data": on.then_some(SDP), "type": on.then_some("application/sdp")},
            "transport_params": [{"multicast_ip": on.then_some("239.69.1.2"),
                "source_ip": on.then_some("192.0.2.99"), "interface_ip": "192.0.2.10",
                "destination_port": 5004, "rtp_enabled": true}],
            "activation": {"mode": null, "requested_time": null, "activation_time": null},
        })
        .to_string()
        .into_bytes()
    }

    /// Runs a Take from `now` until it is over; gives when it was.
    fn run(
        &mut self,
        take: &mut Take,
        mut now: Duration,
        due: Option<Duration>,
        takes: &dyn Fn(usize) -> Option<Duration>,
    ) -> Duration {
        let numbers: BTreeMap<At, usize> = (0..self.count).map(|n| (Hall::addr(n), n)).collect();
        let mut out: Vec<(Duration, Call, bool)> = Vec::new();
        for _ in 0..100_000 {
            while let Some(call) = match &self.is {
                Some(is) => take.poll_compared(now, &**is),
                None => take.poll(now),
            } {
                let after = match numbers.get(&call.addr) {
                    None if self.no_files_at == Some(call.addr) => None,
                    None if self.busy_at.is_some_and(|(at, _)| at == call.addr) => {
                        Some(Duration::from_millis(5))
                    }
                    None => {
                        self.files.push(now);
                        Some(Duration::from_millis(5))
                    }
                    Some(n) => {
                        self.first.entry(*n).or_insert(now);
                        if call.method == "PATCH" && takes(*n).is_some() {
                            assert!(due.is_none_or(|due| now < due), "sent late");
                            self.on.insert(*n, due.unwrap_or(now));
                        }
                        takes(*n)
                    }
                };
                let ends = now + after.unwrap_or(call.timeout);
                out.push((ends, call, after.is_some()));
            }
            let devices: BTreeSet<_> = out.iter().map(|(_, c, _)| c.addr).collect();
            self.most = self.most.max(devices.len());
            if take.is_done() {
                not_too_often(&self.files);
                return now;
            }
            let next = out
                .iter()
                .map(|(at, ..)| *at)
                .chain(take.wake_at(now))
                .min();
            let next = next.expect("not over, and nothing is awaited");
            let ended = out.iter().position(|(at, ..)| *at <= next);
            assert!(next > now || ended.is_some(), "it would spin");
            now = next;
            let Some(at) = ended else { continue };
            let (_, call, answered) = out.remove(at);
            let reply = if !answered {
                Reply::Failed(Failure::Timeout)
            } else if let Some((_, wait)) = self.busy_at.filter(|(at, _)| *at == call.addr) {
                Reply::Failed(Failure::Busy(wait))
            } else if call.addr == host_addr() {
                host_answer(&call)
            } else if call.target.ends_with("/single/receivers/") {
                let own = json!([format!("{}/", Hall::receiver(numbers[&call.addr]))]);
                Reply::Answer {
                    status: 200,
                    body: own.to_string().into_bytes(),
                }
            } else {
                let on = self
                    .on
                    .get(&numbers[&call.addr])
                    .is_some_and(|at| *at <= now);
                Reply::Answer {
                    status: 200,
                    body: Hall::shows(on),
                }
            };
            take.answer(now, call.id, reply);
        }
        panic!("the Take never ended");
    }

    fn new(count: usize) -> Hall {
        Hall {
            count,
            on: BTreeMap::new(),
            most: 0,
            first: BTreeMap::new(),
            files: Vec::new(),
            no_files_at: None,
            busy_at: None,
            is: None,
        }
    }
}

#[test]
fn forty_devices_of_silent_senders_at_the_front_hold_up_nobody() {
    // The review of 2a680fe: such a device answers for itself, again and
    // again who it is, and waits for a file that never comes. Each of its
    // answers kept its place: 24 of 300 were done, 236 too late.
    let start = secs(10);
    let due = start + secs(3);
    let when = When::At { tai: tai(due), due };
    let silent = |n: usize| Shown {
        manifest: saw_at(200).manifest,
        ..saw_at(100 + n as u8)
    };
    let mut entries = Hall::entries(300);
    for (n, e) in entries.iter_mut().take(40).enumerate() {
        e.item = Item::connect(e.item.id, silent(n), SDP);
    }
    let is = |id: Uuid| {
        let theirs = (0..40).map(silent).find(|s| s.sender == id);
        theirs.or_else(|| still(id))
    };
    let mut hall = Hall::new(300);
    hall.no_files_at = silent(0).manifest.map(|m| m.addr());
    let mut take = new_take(entries, when, None, &Config::default(), &is).unwrap();
    hall.run(&mut take, start, Some(due), &|_| {
        Some(Duration::from_millis(20))
    });
    let report = take.report();
    assert_eq!((report.done.len(), report.not_done.len()), (260, 40));
}

#[test]
fn forty_dead_devices_at_the_front_hold_up_nobody() {
    let start = secs(10);
    let due = start + secs(2);
    let when = When::At { tai: tai(due), due };
    let dead = |n: usize| (n >= 40).then_some(Duration::from_millis(20));
    let mut hall = Hall::new(300);
    let make = || new_take(Hall::entries(300), when, None, &Config::default(), &still).unwrap();
    let mut take = make();
    hall.run(&mut take, start, Some(due), &dead);
    let report = take.report();
    assert_eq!((report.done.len(), report.not_done.len()), (260, 40));
    // And of the dead it says that they did not answer, not that they
    // were late.
    for line in &report.not_done {
        assert_eq!(
            line.outcome,
            Outcome::NoAnswer {
                stage: Stage::Before,
                failure: Failure::Timeout
            }
        );
    }

    // Known not to answer: they go last, and cost the others nothing.
    let mut hall = Hall::new(300);
    let gone: BTreeSet<IpAddr> = (0..40).map(|n| Hall::addr(n).ip()).collect();
    let mut take = make().silent_last(&|ip| gone.contains(&ip));
    hall.run(&mut take, start, Some(due), &dead);
    assert_eq!(take.report().done.len(), 260);
    let healthy = (40..300).map(|n| hall.first[&n]).max().unwrap();
    let silent = (0..40).map(|n| hall.first[&n]).min().unwrap();
    assert!(healthy <= silent, "{healthy:?} {silent:?}");
    // The report is in the order given all the same.
    assert_eq!(take.report().not_done[0].addr, Hall::addr(0));
}

#[test]
fn a_hundred_dead_devices_at_the_front_hold_up_nobody_for_long() {
    // Sixteen places every half second: a lead time of four and a half is
    // enough, and there is no wait for the first time-outs (5 s).
    let start = secs(10);
    let due = start + Duration::from_millis(4_500);
    let when = When::At { tai: tai(due), due };
    let dead = |n: usize| (n >= 100).then_some(Duration::from_millis(20));
    let known = |s: &Silent, now| {
        let is = |n: &usize| s.contains(now, Hall::addr(*n).ip());
        (0..300).filter(is).count()
    };
    let make = || new_take(Hall::entries(300), when, None, &Config::default(), &still).unwrap();
    let mut hall = Hall::new(300);
    let mut take = make();
    hall.run(&mut take, start, Some(due), &dead);
    assert_eq!(take.report().done.len(), 200);
    // The next one knows them: they cost the others nothing.
    let mut silent = Silent::new();
    silent.learn(start, &take);
    assert_eq!(known(&silent, start), 100);
    let due = start + secs(1);
    let when = When::At { tai: tai(due), due };
    let mut hall = Hall::new(300);
    let mut take = new_take(Hall::entries(300), when, None, &Config::default(), &still)
        .unwrap()
        .silent_last(&|ip| silent.contains(start, ip));
    hall.run(&mut take, start, Some(due), &dead);
    assert_eq!(take.report().done.len(), 200);
    // Most of the hundred were not asked before the time came: what is
    // known of them stays.
    silent.learn(start, &take);
    assert_eq!(known(&silent, start), 100);
    // Ten are back, and are no longer put last after that.
    let back = |n: usize| (!(10..100).contains(&n)).then_some(Duration::from_millis(20));
    let mut hall = Hall::new(300);
    let mut take = new_take(
        Hall::entries(300),
        When::Now,
        None,
        &Config::default(),
        &still,
    )
    .unwrap()
    .silent_last(&|ip| silent.contains(start, ip));
    hall.run(&mut take, start, None, &back);
    silent.learn(start, &take);
    assert_eq!((take.report().done.len(), known(&silent, start)), (210, 90));
    // One is heard elsewhere; and none is held to be dead for ever.
    silent.heard(Hall::addr(50).ip());
    assert_eq!(known(&silent, start + secs(299)), 89);
    assert_eq!(known(&silent, start + secs(300)), 0);
}

/// One device of many Receivers, each answer of which takes `takes`; the
/// Sender's device takes `file`; `None`: it says nothing. Gives how many
/// are active in the end, when it was, the oldest question that a change
/// went out on, and how often a file was asked for at most.
fn slow_device(
    count: usize,
    senders: u8,
    bulk: bool,
    takes: Option<Duration>,
    file: Duration,
) -> (usize, Duration, Duration, usize) {
    let control = node().control();
    let ids: Vec<Uuid> = (0..count)
        .map(|n| {
            let mut id = [3; 16];
            id[..8].copy_from_slice(&(n as u64).to_be_bytes());
            Uuid::new_v4(id)
        })
        .collect();
    let mut o = new_op(
        control,
        Side::Receiver,
        ids.iter()
            .zip((0..senders).cycle())
            .map(|(id, k)| Item::connect(*id, saw_at(100 + k), SDP))
            .collect(),
        When::Now,
        CallId(0),
        Config::default(),
        &|id| (100..100 + senders).map(saw_at).find(|s| s.sender == id),
    )
    .unwrap();
    let start = secs(1);
    let mut now = start;
    let mut on: BTreeMap<String, Value> = BTreeMap::new();
    let mut asked: BTreeMap<String, Duration> = BTreeMap::new();
    let mut oldest = Duration::ZERO;
    let mut files: BTreeMap<At, Vec<Duration>> = BTreeMap::new();
    let own = control_addr();
    let mut out: Vec<(Duration, Call)> = Vec::new();
    while !o.is_done() && now < start + secs(600) {
        while let Some(call) = o.poll(now) {
            let of = |t: &str| t.split('/').nth_back(1).unwrap().to_owned();
            let mut change = |id: &str| {
                oldest = oldest.max(now - asked[id]);
            };
            match call.method {
                "PATCH" => change(&of(&call.target)),
                "POST" => {
                    let items: Value = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
                    for i in items.as_array().unwrap() {
                        change(i["id"].as_str().unwrap());
                    }
                }
                _ if call.addr == own => {
                    asked.insert(of(&call.target), now);
                }
                _ => files.entry(call.addr).or_default().push(now),
            }
            let time = if call.addr != own {
                file
            } else {
                takes.unwrap_or(call.timeout)
            };
            out.push((now + time, call));
        }
        if o.is_done() {
            break;
        }
        let wake = o.wake_at(now);
        assert!(wake.is_none_or(|at| at > now), "it would spin at {now:?}");
        let next = out.iter().map(|(at, _)| *at).chain(wake).min();
        now = next.expect("not over, and nothing is awaited");
        let Some(at) = out.iter().position(|(at, _)| *at <= now) else {
            continue;
        };
        let (_, call) = out.remove(at);
        let id = call.target.split('/').nth_back(1).unwrap().to_owned();
        let yes = |body| Reply::Answer { status: 200, body };
        let reply = match call.method {
            _ if call.addr != own => yes(SDP.as_bytes().to_vec()),
            _ if takes.is_none() => Reply::Failed(Failure::Timeout),
            _ if call.target.ends_with("/single/receivers/") => {
                let list: Vec<String> = ids.iter().map(|id| format!("{id}/")).collect();
                yes(json!(list).to_string().into_bytes())
            }
            "POST" if !bulk => Reply::Answer {
                status: 404,
                body: Vec::new(),
            },
            "POST" => {
                let items: Value = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
                let each = items.as_array().unwrap().iter().map(|i| {
                    on.insert(
                        i["id"].as_str().unwrap().to_owned(),
                        i["params"]["sender_id"].clone(),
                    );
                    json!({"id": i["id"], "code": 200})
                });
                yes(Value::from_iter(each).to_string().into_bytes())
            }
            "PATCH" => {
                let body: Value = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
                on.insert(id, body["sender_id"].clone());
                yes(Vec::new())
            }
            _ => {
                let shows = Hall::shows(on.contains_key(&id));
                let mut shows: Value = serde_json::from_slice(&shows).unwrap();
                shows["sender_id"] = on.get(&id).cloned().unwrap_or(Value::Null);
                yes(shows.to_string().into_bytes())
            }
        };
        o.answer(now, call.id, reply);
    }
    let active = o.outcomes().filter(|(_, o)| o.is_shown()).count();
    files.values().for_each(|f| not_too_often(f));
    (
        active,
        now - start,
        oldest,
        files.values().map(Vec::len).max().unwrap_or(0),
    )
}

fn control_addr() -> At {
    node().addr
}

#[test]
fn a_slow_device_of_many_receivers_is_done_all_the_same() {
    // The review of 5058ad3: 40 Receivers at 1.3 s an answer got no
    // change in 45 s; the reads took every place, and grew old.
    let ms = Duration::from_millis;
    for (bulk, senders) in [(true, 1), (false, 1), (true, 40), (false, 40)] {
        for (takes, file) in [
            (1_300, 2),
            (1_300, 5),
            (1_300, 1_300),
            (900, 1_600),
            (3_000, 700),
            (5, 1_300),
            (5, 2),
            (300, 2),
        ] {
            let (active, took, oldest, files) =
                slow_device(40, senders, bulk, Some(ms(takes)), ms(file));
            println!(
                "bulk {bulk}, {senders} senders, {takes} ms, file {file} ms: {active} in {took:?}, oldest \
                 {oldest:?}, {files} reads of the file"
            );
            // About once for each round of reads, and no more.
            assert!(files <= 45, "{files}");
            assert_eq!(active, 40, "{bulk} {takes} {file}");
            assert!(took <= secs(45) || takes > 1_300, "{took:?}");
            // As old as it must be, and no older.
            assert!(oldest <= ms(1_000).max(ms(takes + 250)), "{oldest:?}");
        }
    }
}

#[test]
fn a_dead_device_is_found_dead_once_and_its_senders_are_left_alone() {
    // The review of c85c15f: 110,001 reads of the Sender's file in 70 s;
    // and each Receiver of the device waited for in turn. (Twice the time
    // of a call: it is asked once more.)
    for count in [1, 8, 40] {
        let (active, took, _, files) = slow_device(count, 1, true, None, Duration::from_millis(2));
        assert_eq!((active, took), (0, secs(10)), "{count}");
        assert!(files <= 2, "{files}");
    }
}

#[test]
fn one_lost_answer_does_not_leave_a_healthy_device_undone() {
    // The review of c66b01f: the answer to the very first read of
    // `/active` is lost, or the first three are, or the connection is
    // refused once.
    for (lost, failure) in [
        (1, Failure::Timeout),
        (3, Failure::Timeout),
        (1, Failure::NoConnection),
    ] {
        let mut n = node();
        let ids = n.receivers.clone();
        let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), When::Now);
        let mut left = lost;
        let mut now = secs(1);
        while !o.is_done() {
            // All that can be out at once is out before one is answered.
            let calls: Vec<Call> = std::iter::from_fn(|| o.poll(now)).collect();
            if calls.is_empty() {
                now = o.wake_at(now).unwrap_or(now);
            }
            for call in calls {
                let lose = left > 0 && call.target.ends_with("/active");
                let reply = if lose {
                    left -= 1;
                    Reply::Failed(failure)
                } else {
                    n.answer(&call, tai(now))
                };
                o.answer(now, call.id, reply);
            }
        }
        let done = o.outcomes().filter(|(_, o)| o.is_shown()).count();
        assert_eq!(done, 5, "{lost} {failure:?}");
        assert!(now <= secs(2), "{now:?}");
    }
}

#[test]
fn a_file_that_many_devices_need_is_read_for_all_of_them() {
    // 300 devices, one Sender: `Hall::run` sees that nobody asks twice in
    // half a second.
    let quick = |_: usize| Some(Duration::from_millis(20));
    let mut hall = Hall::new(300);
    let mut take = new_take(
        Hall::entries(300),
        When::Now,
        None,
        &Config::default(),
        &still,
    )
    .unwrap();
    let end = hall.run(&mut take, secs(1), None, &quick);
    assert!(take.report().all_done());
    println!(
        "300 devices in {:?}, {} reads",
        end - secs(1),
        hall.files.len()
    );
    assert!(hall.files.len() <= 4, "{:?}", hall.files);
}

#[test]
fn sixteen_devices_have_a_place_and_the_silent_wait_beside() {
    // Every one of 200 answers: never more than 16 at a time (and the
    // Sender's).
    let quick = |_: usize| Some(Duration::from_millis(20));
    let mut hall = Hall::new(200);
    let make = |count| {
        new_take(
            Hall::entries(count),
            When::Now,
            None,
            &Config::default(),
            &still,
        )
        .unwrap()
    };
    let mut take = make(200);
    hall.run(&mut take, secs(1), None, &quick);
    assert!(take.report().all_done());
    assert!(hall.most <= 17, "{}", hall.most);

    // None answers: 16 at once, 16 more each half second, until 256 wait
    // beside the 16.
    let mut hall = Hall::new(400);
    let mut take = make(400);
    hall.run(&mut take, secs(1), None, &|_| None);
    assert_eq!(take.report().not_done.len(), 400);
    assert!((272..=273).contains(&hall.most), "{}", hall.most);
    let at = |ms: u64| {
        let by = secs(1) + Duration::from_millis(ms);
        hall.first.values().filter(|t| **t <= by).count()
    };
    // (The Senders' files come after 5 ms: the last that was heard.)
    assert_eq!([at(0), at(499), at(510), at(1_015)], [16, 16, 32, 48]);
    assert_eq!(at(2_100), 80);

    // A slow one, three quarters of a second for each answer, gives its
    // place up, takes one again, and is done.
    let mut hall = Hall::new(100);
    let mut take = make(100);
    hall.run(&mut take, secs(1), None, &|n| {
        Some(Duration::from_millis(if n < 30 { 750 } else { 20 }))
    });
    assert!(take.report().all_done(), "{}", take.report());
}

#[test]
fn a_device_whose_answer_has_begun_keeps_its_place() {
    let mut take = new_take(
        Hall::entries(17),
        When::Now,
        None,
        &Config::default(),
        &still,
    )
    .unwrap();
    let mut calls = Vec::new();
    while let Some(call) = take.poll(secs(1)) {
        calls.push(call);
    }
    let last = |calls: &[Call]| calls.iter().any(|c| c.addr == Hall::addr(16));
    assert!(!last(&calls));
    // Its first byte came after 400 ms: a quarter of a second later it
    // still has its place, and so have all the others that began.
    let at = |ms| secs(1) + Duration::from_millis(ms);
    for call in &calls {
        take.heard(at(400), call.id);
    }
    assert!(take.poll(at(650)).is_none());
    assert_eq!(take.wake_at(at(650)), Some(at(900)));
    assert_eq!(take.poll(at(900)).unwrap().addr, Hall::addr(16));
}

#[test]
fn a_pending_change_is_named_in_undo_and_can_be_cancelled() {
    let mut n = node();
    let id = n.receivers[0];
    let now = secs(10);
    let lead = secs(2);
    let when = When::At {
        tai: tai(now + lead),
        due: now + lead,
    };
    let mut o = op(&n, vec![connect(id)], when);
    while let Some(call) = o.poll(now) {
        let reply = n.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    }
    assert_eq!(o.outcome(id), Some(&Outcome::Accepted));
    let undo = o.undo();
    assert!(undo.items.is_empty() && undo.unread.is_empty());
    assert_eq!(undo.pending.len(), 1);
    // The person cancels before the time.
    let mut cancel = op(&n, undo.pending, When::Cancel);
    run(&mut cancel, &mut [&mut n], now + secs(1));
    let out = cancel.outcome(id).unwrap();
    assert_eq!(*out, Outcome::Cancelled);
    assert_eq!(out.to_string(), "cancelled; nothing will switch");
    assert!(out.is_shown());
    assert_eq!(
        n.bodies.last().unwrap().1,
        json!({"activation": {"mode": null, "requested_time": null}})
    );
    // The time comes and nothing switches; the first operation says so.
    run(&mut o, &mut [&mut n], now + secs(1));
    assert_eq!(n.active(id)["sender_id"], Value::Null);
    assert!(matches!(
        o.outcome(id),
        Some(Outcome::AcceptedNotShown { .. })
    ));
    assert!(cancel.undo().is_empty());
}

#[test]
fn a_device_whose_clock_is_behind_is_not_confirmed_and_may_still_switch() {
    let mut n = node();
    n.behind = secs(30);
    let id = n.receivers[0];
    let now = secs(100);
    let lead = secs(2);
    let when = When::At {
        tai: tai(now + lead),
        due: now + lead,
    };
    let mut o = op(&n, vec![connect(id)], when);
    let end = run(&mut o, &mut [&mut n], now);
    let out = o.outcome(id).unwrap();
    assert!(matches!(out, Outcome::NotConfirmed { .. }), "{out:?}");
    assert_eq!(out.to_string(), "not confirmed; it may still switch");
    assert!(out.is_final() && !out.is_shown());
    assert_eq!(end, now + lead + Duration::from_millis(250) + secs(3));
    // It can be cancelled, and is not put back blind.
    let undo = o.undo();
    assert!(undo.items.is_empty() && undo.unread.is_empty());
    assert_eq!(undo.pending.len(), 1);
    // Left alone, it does switch, half a minute late.
    let at = n.clock(tai(now + secs(40)));
    n.api.poll(at, &mut n.face);
    assert_eq!(n.active(id)["sender_id"], json!(sender().to_string()));
}

#[test]
fn an_honest_slow_device_is_read_again_for_two_seconds() {
    // 200 at once, and `/active` shows it 300 ms later.
    let mut n = node();
    n.slow = Some(Duration::from_millis(300));
    let id = n.receivers[0];
    let now = secs(10);
    let mut o = op(&n, vec![connect(id)], When::Now);
    let end = run(&mut o, &mut [&mut n], now);
    assert_eq!(o.outcome(id), Some(&Outcome::Active { answered: true }));
    assert_eq!(end, now + Duration::from_millis(500));
    // One that needs three seconds is said as it is after two.
    let mut n = node();
    n.slow = Some(secs(3));
    let mut o = op(&n, vec![connect(id)], When::Now);
    let end = run(&mut o, &mut [&mut n], now);
    assert!(matches!(
        o.outcome(id),
        Some(Outcome::AcceptedNotShown { .. })
    ));
    assert_eq!(end, now + secs(2));
}

#[test]
fn an_answer_that_is_no_active_of_is05_sends_nothing() {
    for made_up in [
        json!({}),
        json!({"master_enable": true}),
        json!({"master_enable": "yes", "transport_params": [], "activation": {}, "sender_id": null}),
        json!({"master_enable": true, "transport_params": {}, "activation": {}, "sender_id": null}),
        json!({"master_enable": true, "transport_params": [], "activation": {}}),
    ] {
        let mut n = node();
        let id = n.receivers[0];
        n.active_answer = Some(made_up.clone());
        let mut o = op(&n, vec![connect(id)], When::Now);
        run(&mut o, &mut [&mut n], secs(1));
        assert_eq!(
            o.outcome(id),
            Some(&Outcome::NoAnswer {
                stage: Stage::Before,
                failure: Failure::Unreadable
            }),
            "{made_up}"
        );
        assert_eq!((n.sent("PATCH"), n.sent("POST")), (0, 0), "{made_up}");
    }
}

#[test]
fn no_link_is_called_that_the_peer_filter_does_not_admit() {
    let from = ip("192.0.2.5");
    let local = |addr: IpAddr| addr == ip("192.0.2.10");
    let device = |host: &str| {
        json!({"controls": [{
            "type": "urn:x-nmos:control:sr-ctrl/v1.1",
            "href": format!("http://{host}/x-nmos/connection/v1.1/"),
        }]})
        .to_string()
    };
    assert!(control_of(&device("192.0.2.10:3212"), from, &local).is_ok());
    assert_eq!(
        control_of(&device("198.51.100.7"), from, &local),
        Err(ControlFault::Link(LinkFault::NotAdmitted))
    );
    // An IPv4 address written as IPv6 is the same host to the filter.
    assert!(control_of(&device("[::ffff:192.0.2.10]:3212"), from, &local).is_ok());
    let s = |href: &str| json!({"id": "x", "manifest_href": href}).to_string();
    assert!(manifest_link(&s("http://192.0.2.10/a.sdp"), from, &local).is_ok());
    assert_eq!(
        manifest_link(&s("http://198.51.100.7/a.sdp"), from, &local),
        Err(ManifestFault::Link(LinkFault::NotAdmitted))
    );
    assert_eq!(
        LinkFault::NotAdmitted.to_string(),
        "link refused: not an address that is allowed here"
    );
    // What a person saw of a Sender whose file is elsewhere has no file.
    let text = json!({
        "id": sender().to_string(),
        "device_id": Uuid::new_v4([7; 16]).to_string(),
        "manifest_href": "http://198.51.100.7/a.sdp",
    });
    let seen = Shown::read(sender(), &text.to_string(), "Mic 1", None, from, &local).unwrap();
    assert_eq!(seen.manifest, None);
}

/// Runs a click on one Receiver whose `/active` then reads `shows` in
/// place of its own legs, and gives what is said of it.
fn said_when_shown(sdp: &str, legs: Value) -> Outcome {
    said_with_file(sdp, legs, sdp)
}

/// The same, with the file the device shows.
fn said_with_file(sdp: &str, legs: Value, file: &str) -> Outcome {
    let mut n = node();
    let id = n.receivers[0];
    let mut item = Item::connect(id, saw(), sdp);
    item = item.held(&n.active(id).to_string());
    host(Some(sdp));
    let mut o = op(&n, vec![item], When::Now);
    let patch = to_request(&mut o, &mut n, secs(1));
    o.answer(
        secs(1),
        patch.id,
        Reply::Answer {
            status: 200,
            body: Vec::new(),
        },
    );
    n.active_answer = Some(json!({
        "sender_id": sender().to_string(), "master_enable": true,
        "transport_file": {"data": file, "type": "application/sdp"},
        "transport_params": legs,
        "activation": {"mode": "activate_immediate", "requested_time": null, "activation_time": "1:0"},
    }));
    run(&mut o, &mut [&mut n], secs(1));
    o.outcome(id).unwrap().clone()
}

fn what(out: &Outcome) -> Vec<&str> {
    match out {
        Outcome::AcceptedNotShown { differences, .. } => {
            differences.iter().map(|d| d.what.as_str()).collect()
        }
        _ => panic!("{out:?}"),
    }
}

#[test]
fn a_leg_that_is_off_or_still_plays_something_else_is_not_active() {
    let leg = |group: &str, source: Value, on: bool| {
        json!({"multicast_ip": group, "source_ip": source, "interface_ip": "192.0.2.10",
               "destination_port": 5004, "rtp_enabled": on})
    };
    let good = || leg("239.69.1.2", json!("192.0.2.99"), true);
    let active = Outcome::Active { answered: true };
    assert_eq!(said_when_shown(SDP, json!([good()])), active);
    // The right group, and the leg is switched off: nothing is heard.
    let out = said_when_shown(SDP, json!([leg("239.69.1.2", json!("192.0.2.99"), false)]));
    assert_eq!(what(&out), ["transport_params[0].rtp_enabled"]);
    // A stream of one path: the second leg still plays the old one.
    let old = |on| leg("239.69.9.9", json!("192.0.2.77"), on);
    let out = said_when_shown(SDP, json!([good(), old(true)]));
    assert_eq!(what(&out), ["transport_params[1].rtp_enabled"]);
    // Off, as IS-05 asks of it: what it holds does not matter.
    assert_eq!(said_when_shown(SDP, json!([good(), old(false)])), active);

    // A stream with no source filter: the old one's must not stay. The
    // address the stream's own origin gives is no other stream.
    let any = SDP.replace("a=source-filter: incl IN IP4 239.69.1.2 192.0.2.99\r\n", "");
    let from = |source| json!([leg("239.69.1.2", source, true)]);
    assert_eq!(said_when_shown(&any, from(Value::Null)), active);
    assert_eq!(said_when_shown(&any, from(json!("192.0.2.99"))), active);
    let out = said_when_shown(&any, from(json!("192.0.2.77")));
    assert_eq!(what(&out), ["transport_params[0].source_ip"]);

    // A stream to one host: no group may stay joined.
    let unicast = any.replace("239.69.1.2/32", "192.0.2.10");
    let legs = |group: Value| {
        json!([{"multicast_ip": group, "source_ip": null, "interface_ip": "192.0.2.10",
                "destination_port": 5004, "rtp_enabled": true}])
    };
    assert_eq!(said_when_shown(&unicast, legs(Value::Null)), active);
    let out = said_when_shown(&unicast, legs(json!("239.69.9.9")));
    assert_eq!(what(&out), ["transport_params[0].multicast_ip"]);
}

/// A change of only some of a Receiver's values, and `/active` as it
/// reads afterwards: what undo makes of it.
fn undo_after(patch: Value, before: &Value, after: &Value) -> connect::Undo {
    let mut n = node();
    let id = n.receivers[0];
    let Value::Object(patch) = patch else {
        panic!("a patch is an object")
    };
    n.active_answer = Some(before.clone());
    let mut o = op(&n, vec![Item::raw(id, patch)], When::Now);
    let request = to_request(&mut o, &mut n, secs(1));
    o.answer(
        secs(1),
        request.id,
        Reply::Answer {
            status: 200,
            body: Vec::new(),
        },
    );
    n.active_answer = Some(after.clone());
    run(&mut o, &mut [&mut n], secs(1));
    o.undo()
}

#[test]
fn undo_puts_back_only_what_this_operation_changed() {
    let shows = |sender: Value, on: bool, group: &str, port: u16| {
        json!({
            "sender_id": sender, "master_enable": on,
            "transport_file": {"data": null, "type": null},
            "transport_params": [{"multicast_ip": group, "source_ip": null,
                "interface_ip": "192.0.2.10", "destination_port": port, "rtp_enabled": true}],
            "activation": {"mode": null, "requested_time": null, "activation_time": null},
        })
    };
    let a = json!(Uuid::new_v4([0xaa; 16]).to_string());
    let before = shows(a.clone(), true, "239.1.1.1", 5004);
    let id = node().receivers[0];
    let counts = |u: &connect::Undo| (u.items.len(), u.left.clone());

    // Only a group was asked for.
    let group = json!({"transport_params": [{"multicast_ip": "239.2.2.2"}]});
    let ours = shows(a.clone(), true, "239.2.2.2", 5004);
    assert_eq!(
        counts(&undo_after(group.clone(), &before, &ours)),
        (1, vec![])
    );
    for theirs in [
        // Another controller set another group; or ours and then the
        // port; or took the Receiver off; or gave it to its own Sender.
        shows(a.clone(), true, "239.3.3.3", 5004),
        shows(a.clone(), true, "239.2.2.2", 6000),
        shows(Value::Null, true, "239.2.2.2", 5004),
        shows(
            json!(Uuid::new_v4([0xbb; 16]).to_string()),
            true,
            "239.2.2.2",
            5004,
        ),
        shows(a.clone(), false, "239.2.2.2", 5004),
    ] {
        let undo = undo_after(group.clone(), &before, &theirs);
        assert_eq!(counts(&undo), (0, vec![id]), "{theirs}");
    }

    // Only the enable was asked for, and somebody moved the group.
    let off = json!({"master_enable": false});
    let ours = shows(a.clone(), false, "239.1.1.1", 5004);
    assert_eq!(
        counts(&undo_after(off.clone(), &before, &ours)),
        (1, vec![])
    );
    let theirs = shows(a, false, "239.3.3.3", 5004);
    assert_eq!(counts(&undo_after(off, &before, &theirs)), (0, vec![id]));
}

#[test]
fn a_scheduled_change_whose_answer_was_lost_can_be_cancelled_too() {
    let mut n = node();
    let id = n.receivers[0];
    let now = secs(10);
    let when = When::At {
        tai: tai(now + secs(5)),
        due: now + secs(5),
    };
    let mut o = op(&n, vec![connect(id)], when);
    let patch = to_request(&mut o, &mut n, now);
    // On its way: it may have reached the device.
    assert_eq!(o.undo().pending.len(), 1);
    n.answer(&patch, tai(now));
    o.answer(now, patch.id, Reply::Failed(Failure::Timeout));
    assert_eq!(o.outcome(id), Some(&Outcome::Waiting));
    let undo = o.undo();
    assert_eq!((undo.items.len(), undo.pending.len()), (0, 1));
    let mut cancel = op(&n, undo.pending, When::Cancel);
    run(&mut cancel, &mut [&mut n], now + secs(1));
    assert_eq!(cancel.outcome(id), Some(&Outcome::Cancelled));
    n.api.poll(tai(now + secs(9)), &mut n.face);
    assert_eq!(n.active(id)["sender_id"], Value::Null, "nothing switched");

    // Lost, and the device's clock is behind: it may still switch, and
    // "no answer; the device does not show it" would hide that.
    let mut n = node();
    n.behind = secs(30);
    let mut o = op(&n, vec![connect(id)], when);
    let patch = to_request(&mut o, &mut n, now);
    n.answer(&patch, tai(now));
    o.answer(now, patch.id, Reply::Failed(Failure::Timeout));
    run(&mut o, &mut [&mut n], now);
    let out = o.outcome(id).unwrap();
    assert!(matches!(out, Outcome::NotConfirmed { .. }), "{out:?}");
    assert_eq!(o.undo().pending.len(), 1);

    // Never reached it: there is nothing that waits.
    let mut n = node();
    let mut o = op(&n, vec![connect(id)], when);
    let patch = to_request(&mut o, &mut n, now);
    o.answer(now, patch.id, Reply::Failed(Failure::NoConnection));
    run(&mut o, &mut [&mut n], now);
    assert!(matches!(
        o.outcome(id),
        Some(Outcome::NoAnswer {
            stage: Stage::Request,
            ..
        })
    ));
}

#[test]
fn a_cancel_stops_only_the_change_it_is_for() {
    let mut n = node();
    let id = n.receivers[0];
    let now = secs(10);
    let at = |s: u64| When::At {
        tai: tai(now + secs(s)),
        due: now + secs(s),
    };
    let start = |n: &mut Node, when| {
        let mut o = op(n, vec![connect(id)], when);
        while let Some(call) = o.poll(now) {
            let reply = n.answer(&call, tai(now));
            o.answer(now, call.id, reply);
        }
        assert_eq!(o.outcome(id), Some(&Outcome::Accepted));
        o
    };
    let ours = start(&mut n, at(5));
    let pending = ours.undo().pending;
    // Another controller cancels ours and schedules its own.
    let mut c = op(&n, pending.clone(), When::Cancel);
    run(&mut c, &mut [&mut n], now);
    let theirs = start(&mut n, at(7));
    let sent = n.sent("PATCH");
    let mut c = op(&n, pending.clone(), When::Cancel);
    run(&mut c, &mut [&mut n], now + secs(1));
    assert_eq!(c.outcome(id), Some(&Outcome::ChangedMeanwhile));
    assert_eq!(n.sent("PATCH"), sent, "theirs is left alone");
    drop(theirs);

    // It switched before the cancel: that is not "cancelled".
    let mut n = node();
    let ours = start(&mut n, at(5));
    n.api.poll(tai(now + secs(5)), &mut n.face);
    let mut c = op(&n, ours.undo().pending, When::Cancel);
    run(&mut c, &mut [&mut n], now + secs(6));
    let out = c.outcome(id).unwrap();
    assert_eq!(*out, Outcome::AlreadySwitched);
    assert_eq!(out.to_string(), "too late to cancel: it has switched");
    assert!(out.is_final() && !out.is_shown());
    assert_eq!(n.sent("PATCH"), 1, "nothing to cancel was sent");

    // A cancel is nothing else, and nothing else is a cancel: with
    // "now" it would activate whatever is staged.
    let make = |item: Item, when| {
        new_op(
            n.control(),
            Side::Receiver,
            vec![item],
            when,
            CallId(0),
            Config::default(),
            &still,
        )
        .err()
    };
    let cancel = pending[0].clone();
    assert_eq!(
        make(cancel, When::Now),
        Some(OperationFault::NotACancel(id))
    );
    assert_eq!(
        make(Item::receiver(id, &disconnect_patch()), When::Cancel),
        Some(OperationFault::NotACancel(id))
    );
}

/// A Sender numbered `n` as a person saw it: its file is on a device of
/// its own, `192.0.2.<n>`.
fn saw_at(n: u8) -> Shown {
    let id = Uuid::new_v4([n; 16]);
    let text = json!({"id": id, "device_id": Uuid::new_v4([7; 16]),
                      "manifest_href": format!("http://192.0.2.{n}/a.sdp")});
    Shown::read(
        id,
        &text.to_string(),
        "Mic",
        Some("Stagebox"),
        ip("192.0.2.5"),
        &all,
    )
    .unwrap()
}

#[test]
fn a_silent_sender_holds_up_nobody_and_no_check_grows_old() {
    // The review of 7624010, point 1: four Receivers whose Senders'
    // devices say nothing, and one whose Sender answers.
    let mut n = node();
    let ids = n.receivers.clone();
    let mut items: Vec<Item> = (0..4)
        .map(|k| Item::connect(ids[k], saw_at(100 + k as u8), SDP))
        .collect();
    items.push(Item::connect(ids[4], saw_at(120), SDP));
    let is = |id: Uuid| {
        [100, 101, 102, 103, 120]
            .map(saw_at)
            .into_iter()
            .find(|s| s.sender == id)
    };
    let mut o = new_op(
        n.control(),
        Side::Receiver,
        items,
        When::Now,
        CallId(0),
        Config::default(),
        &is,
    )
    .unwrap();
    let start = secs(10);
    let mut now = start;
    let mut silent = Vec::new();
    let mut sent_at = None;
    while sent_at.is_none() {
        while let Some(call) = o.poll(now) {
            if call.addr == n.addr {
                if call.method == "PATCH" {
                    sent_at = Some(now);
                }
                let reply = n.answer(&call, tai(now));
                o.answer(now, call.id, reply);
            } else if call.addr.ip() == ip("192.0.2.120") {
                let body = SDP.as_bytes().to_vec();
                o.answer(now, call.id, Reply::Answer { status: 200, body });
            } else {
                silent.push(call.id);
            }
        }
        now = o.wake_at(now).unwrap_or(now + Duration::from_millis(10));
    }
    assert_eq!(silent.len(), 4);
    assert_eq!(sent_at, Some(start + Duration::from_millis(250)));
    assert_eq!(
        n.active(ids[4])["sender_id"],
        json!(saw_at(120).sender.to_string())
    );

    // One silent device answers after four seconds, when another
    // controller has long taken its Receiver: that is seen, and left.
    let late = start + secs(4);
    let theirs = n.other_connects(ids[0], tai(late));
    let reads = |n: &Node| {
        let end = format!("{}/active", ids[0]);
        n.log.iter().filter(|(_, t)| t.ends_with(&end)).count()
    };
    assert_eq!(reads(&n), 1);
    let body = SDP.as_bytes().to_vec();
    o.answer(late, silent[0], Reply::Answer { status: 200, body });
    while let Some(call) = o.poll(late) {
        let reply = n.answer(&call, tai(late));
        o.answer(late, call.id, reply);
    }
    assert_eq!(reads(&n), 2, "read again right before");
    assert_eq!(o.outcome(ids[0]), Some(&Outcome::ChangedMeanwhile));
    assert_eq!(n.active(ids[0]), theirs);
    assert!(!o.undo().items.iter().any(|i| i.id == ids[0]));
}

#[test]
fn undo_puts_back_what_was_there_right_before_our_change() {
    // The Sender's file comes three seconds late. Until then a third
    // party changed the Receiver and changed it back; what counts is
    // the last read, right before the request.
    let mut n = node();
    let id = n.receivers[0];
    let mut o = op(&n, vec![connect(id)], When::Now);
    let mut file = None;
    while let Some(call) = o.poll(secs(1)) {
        if call.addr == host_addr() {
            file = Some(call);
            continue;
        }
        let reply = n.answer(&call, tai(secs(1)));
        o.answer(secs(1), call.id, reply);
    }
    let at = secs(4);
    let file = file.unwrap();
    o.answer(at, file.id, host_answer(&file));
    let mut order = Vec::new();
    while let Some(call) = o.poll(at) {
        order.push(call.method);
        let reply = n.answer(&call, tai(at));
        o.answer(at, call.id, reply);
    }
    // (Its `/active`, and who it is.)
    assert_eq!(order[..3], ["GET", "GET", "PATCH"]);

    // A Sender's device that takes two seconds for each file, and a
    // Receiver's that takes two for each read, and answers one after the
    // other: no read is ever a second old, and still each is asked a few
    // times at most.
    let mut o = op(&n, vec![connect(n.receivers[1])], When::Now);
    let mut now = secs(10);
    let mut calls = 0;
    let mut free: BTreeMap<At, Duration> = BTreeMap::new();
    let mut out: Vec<(Duration, Call)> = Vec::new();
    while !o.is_done() && calls < 100 {
        while let Some(call) = o.poll(now) {
            calls += 1;
            let slow = call.method == "GET" && o.outcome(n.receivers[1]) == Some(&Outcome::Waiting);
            let free = free.entry(call.addr).or_default();
            *free = now.max(*free) + if slow { secs(2) } else { Duration::ZERO };
            out.push((*free, call));
        }
        let next = out.iter().map(|(at, _)| *at).chain(o.wake_at(now)).min();
        now = next.unwrap_or(now).max(now);
        let Some(k) = out.iter().position(|(at, _)| *at <= now) else {
            continue;
        };
        let (_, call) = out.remove(k);
        let reply = if call.addr == host_addr() {
            host_answer(&call)
        } else {
            n.answer(&call, tai(now))
        };
        o.answer(now, call.id, reply);
    }
    println!("{calls} calls to a device that answers one at a time");
    assert!(calls <= 14, "{calls}");
    // It is slow, not silent: its change goes out, on reads as young as
    // it gives.
    let out = o.outcome(n.receivers[1]);
    assert_eq!(out, Some(&Outcome::Active { answered: true }));
    assert_eq!(n.sent("PATCH"), 2, "one each");
}

#[test]
fn many_receivers_of_silent_senders_wait_for_one_time_out() {
    // 256 Receivers of 40 Senders on two silent devices: not 256 or 40
    // time-outs one after another.
    let n = node();
    let mut items = Vec::new();
    let of = |k: u8| {
        let id = Uuid::new_v4([k + 1; 16]);
        let text = json!({"id": id, "device_id": Uuid::new_v4([7; 16]),
            "manifest_href": format!("http://192.0.2.{}/{k}.sdp", 100 + k % 2)});
        Shown::read(id, &text.to_string(), "Mic", None, ip("192.0.2.5"), &all).unwrap()
    };
    for k in 0..=255u8 {
        items.push(Item::connect(Uuid::new_v4([k; 16]), of(k % 40), SDP));
    }
    let is = |id: Uuid| (0..40).map(of).find(|s| s.sender == id);
    let mut o = new_op(
        n.control(),
        Side::Receiver,
        // (Version and variant bits make some IDs equal: one each.)
        items
            .into_iter()
            .map(|i| (i.id, i))
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .collect(),
        When::Now,
        CallId(0),
        Config::default(),
        &is,
    )
    .unwrap();
    let mut now = secs(1);
    let mut rounds = 0;
    while !o.is_done() {
        let mut files = Vec::new();
        while let Some(call) = o.poll(now) {
            if call.addr == n.addr {
                let body = n.active(n.receivers[0]).to_string().into_bytes();
                o.answer(now, call.id, Reply::Answer { status: 200, body });
            } else {
                files.push(call.id);
            }
        }
        assert!(files.len() <= 8);
        now += secs(5);
        rounds += 1;
        for id in files {
            o.answer(now, id, Reply::Failed(Failure::Timeout));
        }
    }
    assert_eq!(rounds, 1);
}

#[test]
fn what_is_sent_to_disconnect_and_for_a_pasted_file_is_exactly_this() {
    // A Receiver that keeps its old Sender's ID beside another stream, or
    // none, tells every controller something false.
    let mut n = node();
    let id = n.receivers[0];
    let mut sent = |item: Item| -> Value {
        let mut o = op(&n, vec![item], When::Now);
        let call = to_request(&mut o, &mut n, secs(1));
        assert_eq!(call.method, "PATCH");
        serde_json::from_slice(&call.body.unwrap()).unwrap()
    };
    let now = json!({"mode": "activate_immediate", "requested_time": null});
    assert_eq!(
        sent(Item::receiver(id, &disconnect_patch())),
        json!({"sender_id": null, "master_enable": false, "activation": now})
    );
    assert_eq!(
        sent(Item::connect_pasted_sdp(id, SDP)),
        json!({"sender_id": null, "master_enable": true, "activation": now,
            "transport_file": {"data": SDP, "type": "application/sdp"}})
    );
}

#[test]
fn a_stream_names_its_sender_or_says_that_it_has_none() {
    let mut n = node();
    let id = n.receivers[0];
    let mut without = connect_patch(sender(), SDP);
    let make = |item: Item| {
        new_op(
            n.control(),
            Side::Receiver,
            vec![item],
            When::Now,
            CallId(0),
            Config::default(),
            &still,
        )
    };
    let refused = Some(OperationFault::StreamWithoutSender(id));
    without.sender_id = None;
    assert_eq!(make(Item::receiver(id, &without)).err(), refused);
    without.sender_id = Some(None);
    assert_eq!(make(Item::receiver(id, &without)).err(), refused);
    let Value::Object(raw) = json!({"transport_file": {"data": SDP, "type": "application/sdp"}})
    else {
        unreachable!()
    };
    assert_eq!(make(Item::raw(id, raw)).err(), refused);
    // A person gave the file itself.
    let mut o = make(Item::connect_pasted_sdp(id, SDP)).unwrap();
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(o.outcome(id), Some(&Outcome::Active { answered: true }));
    assert_eq!(n.active(id)["sender_id"], Value::Null);
}

#[test]
fn cancelled_is_not_said_while_the_device_plays_what_was_asked() {
    // It switched, and shows no activation of its own any more.
    let now = secs(10);
    let when = When::At {
        tai: tai(now + secs(2)),
        due: now + secs(2),
    };
    for (theirs, said) in [
        (false, Outcome::AlreadySwitched),
        (true, Outcome::NothingWaits),
    ] {
        let mut n = node();
        let id = n.receivers[0];
        let mut o = op(&n, vec![connect(id)], when);
        while let Some(call) = o.poll(now) {
            let reply = n.answer(&call, tai(now));
            o.answer(now, call.id, reply);
        }
        let pending = o.undo().pending;
        n.api.poll(tai(now + secs(3)), &mut n.face);
        if theirs {
            // And another controller has changed it since.
            n.other_connects(id, tai(now + secs(4)));
        }
        let mut shows = n.active(id);
        shows["activation"] =
            json!({"mode": null, "requested_time": null, "activation_time": null});
        n.active_answer = Some(shows);
        let mut c = op(&n, pending, When::Cancel);
        run(&mut c, &mut [&mut n], now + secs(5));
        let out = c.outcome(id).unwrap();
        assert_eq!(*out, said);
        assert!(!out.is_shown() && out.is_final());
    }
    assert_eq!(
        Outcome::NothingWaits.to_string(),
        "nothing waits there; not known whether it switched"
    );
}

/// A stream of two paths with one session-level filter for each group.
const TWO: &str = "v=0\r\no=- 1 1 IN IP4 192.0.2.99\r\ns=Mic 1\r\nt=0 0\r\n\
a=source-filter: incl IN IP4 239.1.1.1 192.0.2.1\r\n\
a=source-filter: incl IN IP4 239.2.2.2 192.0.2.2 192.0.2.3\r\n\
m=audio 5004 RTP/AVP 97\r\nc=IN IP4 239.1.1.1/32\r\na=rtpmap:97 L24/48000/2\r\n\
m=audio 5006 RTP/AVP 97\r\nc=IN IP4 239.2.2.2/32\r\na=rtpmap:97 L24/48000/2\r\n";

#[test]
fn honest_devices_are_believed() {
    let legs = sdp_legs(TWO);
    assert_eq!(legs[0].sources, [ip("192.0.2.1")]);
    assert_eq!(legs[1].sources, [ip("192.0.2.2"), ip("192.0.2.3")]);
    assert_eq!(
        legs[1].to_string(),
        "239.2.2.2:5006 from 192.0.2.2 or 192.0.2.3"
    );
    let leg = |group: &str, port: u16, source: &str| {
        json!({"multicast_ip": group, "source_ip": source, "interface_ip": "192.0.2.10",
               "destination_port": port, "rtp_enabled": true})
    };
    let active = Outcome::Active { answered: true };
    let one = || leg("239.1.1.1", 5004, "192.0.2.1");
    let two = |source: &str| leg("239.2.2.2", 5006, source);
    // Both paths, and either source of the second.
    assert_eq!(
        said_when_shown(TWO, json!([one(), two("192.0.2.2")])),
        active
    );
    assert_eq!(
        said_when_shown(TWO, json!([one(), two("192.0.2.3")])),
        active
    );
    // One leg only: either path.
    assert_eq!(said_when_shown(TWO, json!([one()])), active);
    assert_eq!(said_when_shown(TWO, json!([two("192.0.2.3")])), active);
    // The first's source on the second's group, a stranger, the paths
    // crossed: no.
    for wrong in [
        json!([one(), two("192.0.2.1")]),
        json!([two("192.0.2.77")]),
        json!([two("192.0.2.2"), one()]),
    ] {
        assert!(!said_when_shown(TWO, wrong.clone()).is_shown(), "{wrong}");
    }
    // A device that shows only the path it plays in its file; and one
    // whose file has a path that is not the stream's.
    let own = |sdp: String| said_with_file(TWO, json!([two("192.0.2.2")]), &sdp);
    let second = TWO.replace(
        "m=audio 5004 RTP/AVP 97\r\nc=IN IP4 239.1.1.1/32\r\na=rtpmap:97 L24/48000/2\r\n",
        "",
    );
    assert_eq!(own(second.clone()), active);
    let out = own(second.replace("239.2.2.2", "239.9.9.9"));
    assert_eq!(what(&out), ["transport_file"]);
}

#[test]
fn the_same_group_from_another_device_is_another_stream() {
    // No source filter: only the origin tells them apart.
    let filter = "a=source-filter: incl IN IP4 239.69.1.2 192.0.2.99\r\n";
    let held = SDP.replace(filter, "");
    let theirs = held.replace("o=- 1 1 IN IP4 192.0.2.99", "o=- 1 1 IN IP4 192.0.2.66");
    let mut n = node();
    let id = n.receivers[0];
    let mut o = op(&n, vec![Item::connect(id, saw(), &held)], When::Now);
    host(Some(&theirs));
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(
        o.outcome(id).unwrap().to_string(),
        "Changed meanwhile: the stream was 239.69.1.2:5004, is now 239.69.1.2:5004 of another device (192.0.2.66)"
    );
    assert_eq!(n.sent("PATCH"), 0);
    // A newer version of the same device's file is the same stream.
    let newer = held.replace("o=- 1 1 ", "o=- 1 2 ");
    host(Some(&newer));
    let mut o = op(&n, vec![Item::connect(id, saw(), &held)], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert_eq!(o.outcome(id), Some(&Outcome::Active { answered: true }));
}

#[test]
fn undo_looks_at_what_nobody_asked_for_and_at_the_old_sender() {
    // Another controller changed an address of FEC, the interface or an
    // extension between our request and our last read.
    let shows = |on: bool, more: Value| {
        let mut leg = json!({"multicast_ip": on.then_some("239.69.1.2"),
            "source_ip": on.then_some("192.0.2.99"), "interface_ip": "192.0.2.10",
            "destination_port": 5004, "rtp_enabled": true, "rtcp_destination_port": 5005,
            "fec_destination_ip": null, "fec_mode": "1D", "ext_x": 1});
        for (k, v) in more.as_object().unwrap() {
            leg[k] = v.clone();
        }
        json!({"sender_id": on.then(|| sender().to_string()), "master_enable": on,
            "transport_file": {"data": on.then_some(SDP), "type": on.then_some("application/sdp")},
            "transport_params": [leg],
            "activation": {"mode": null, "requested_time": null, "activation_time": null}})
    };
    let undo = |after: Value| {
        let mut n = node();
        let id = n.receivers[0];
        n.active_answer = Some(shows(false, json!({})));
        let mut o = op(&n, vec![connect(id)], When::Now);
        let request = to_request(&mut o, &mut n, secs(1));
        let body = Vec::new();
        o.answer(secs(1), request.id, Reply::Answer { status: 200, body });
        n.active_answer = Some(after);
        run(&mut o, &mut [&mut n], secs(1));
        assert!(o.outcome(id).unwrap().is_shown());
        let u = o.undo();
        (u.items.len(), u.left.len())
    };
    assert_eq!(undo(shows(true, json!({}))), (1, 0));
    // What follows from the group by itself is the device's own.
    assert_eq!(
        undo(shows(true, json!({"fec_destination_ip": "239.69.1.2"}))),
        (1, 0)
    );
    for theirs in [
        json!({"fec_destination_ip": "239.5.5.5"}),
        json!({"fec_mode": "2D"}),
        json!({"rtcp_destination_port": 6000}),
        json!({"interface_ip": "192.0.2.11"}),
        json!({"ext_x": 2}),
    ] {
        assert_eq!(undo(shows(true, theirs.clone())), (0, 1), "{theirs}");
    }

    // What was there before is another Sender's stream, and that Sender
    // is gone, or sends another stream now.
    let mut n = node();
    let id = n.receivers[0];
    n.other_connects(id, tai(secs(1)));
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(2));
    let items = o.undo().items;
    assert_eq!(items.len(), 1);
    let ours = n.active(id);
    let back = |n: &mut Node, item: Item, is: &dyn Fn(Uuid) -> Option<Shown>| {
        let mut b = new_op(
            n.control(),
            Side::Receiver,
            vec![item],
            When::Now,
            CallId(0),
            Config::default(),
            is,
        )
        .unwrap();
        run(&mut b, &mut [n], secs(5));
        b.outcome(id).unwrap().clone()
    };
    let out = back(&mut n, items[0].clone(), &|_| None);
    assert_eq!(out, Outcome::OldSenderGone);
    assert_eq!(n.active(id), ours);
    let theirs = |id: Uuid| {
        let text = json!({"id": id, "device_id": Uuid::new_v4([9; 16]),
                          "manifest_href": format!("http://{}/sdp/mic1", host_addr())});
        Shown::read(id, &text.to_string(), "Other", None, ip("192.0.2.5"), &all)
    };
    host(Some(SDP));
    let out = back(&mut n, items[0].clone(), &theirs);
    assert!(matches!(out, Outcome::StreamChanged { .. }), "{out:?}");
    assert_eq!(n.active(id), ours);
    // It is as it was; or it is gone, and the person says so.
    host(Some(OTHER_SDP));
    let active = Outcome::Active { answered: true };
    assert_eq!(back(&mut n, items[0].clone(), &theirs), active);
    let mut o = op(&n, vec![connect(id)], When::Now);
    run(&mut o, &mut [&mut n], secs(9));
    let item = o.undo().items.remove(0).though_gone();
    assert_eq!(back(&mut n, item, &|_| None), active);
    assert_eq!(
        n.active(id)["transport_params"][0]["multicast_ip"],
        json!("239.69.9.9")
    );
}

/// A small generator of numbers, the same for one seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// Whether a Receiver's `/active` is the stream we asked for, whole.
fn is_ours(active: &Value) -> bool {
    active["sender_id"] == json!(sender().to_string())
        && active["master_enable"] == json!(true)
        && active["transport_params"][0]["multicast_ip"] == json!("239.69.1.2")
        && active["transport_params"][0]["source_ip"] == json!("192.0.2.99")
}

fn but_activation(mut v: Value) -> Value {
    v.as_object_mut().unwrap().remove("activation");
    v
}

/// Scripted devices and a second controller act at random around a
/// Take and its undo. Whatever happens:
///
/// 1. "active" is only ever said when the device shows, at that moment,
///    the stream that was asked for;
/// 2. a Take never sends anything other than what was held, and nothing
///    for a Receiver that was not as the person held it, nor anything
///    when the Sender's file names another stream;
/// 3. undo never changes a Receiver that does not show what we set.
///
/// `NMOS_SEED=n` runs one seed and prints its steps.
#[test]
fn active_is_what_the_device_shows_and_undo_touches_only_what_we_set() {
    let one = std::env::var("NMOS_SEED")
        .ok()
        .and_then(|s| s.parse::<u64>().ok());
    // `NMOS_SEEDS=n`: that many, by hand.
    let many = std::env::var("NMOS_SEEDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok());
    let seeds: Vec<u64> = one.map_or(seeds(1, many.unwrap_or(300)).collect(), |s| vec![s]);
    let say = one.is_some();
    for seed in seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut n = node();
        let ids = n.receivers.clone();
        host(Some(SDP));
        HOST.with_borrow_mut(|h| h.silent = false);
        // The device's character.
        for id in &ids {
            match rng.below(12) {
                0 => {
                    n.face.refuse.insert(*id, NmosError::bad_request("no"));
                }
                1 => {
                    n.face.ignore.insert(*id);
                }
                2 => {
                    n.face.half.insert(*id);
                }
                _ => {}
            }
        }
        if rng.one_in(4) {
            n.slow = Some(Duration::from_millis(100 * rng.below(30)));
        }
        if rng.one_in(6) {
            n.behind = secs(rng.below(20));
        }
        n.no_bulk = rng.one_in(4);
        // What the person holds, and decides.
        let mut now = secs(100);
        let held: Vec<Value> = ids.iter().map(|id| n.active(*id)).collect();
        let picked: Vec<usize> = (0..ids.len()).filter(|_| !rng.one_in(3)).collect();
        // Before the Take: another controller, or another stream.
        let mut not_as_held = BTreeSet::new();
        for (i, id) in ids.iter().enumerate() {
            if rng.one_in(6)
                && but_activation(n.other_connects(*id, n.clock(tai(now))))
                    != but_activation(held[i].clone())
            {
                not_as_held.insert(i);
            }
        }
        let stream_changed = rng.one_in(8);
        if stream_changed {
            host(if rng.one_in(2) { Some(OTHER_SDP) } else { None });
        }
        let scheduled = rng.one_in(3);
        let when = if scheduled {
            When::At {
                tai: tai(now + secs(2)),
                due: now + secs(2),
            }
        } else {
            When::Now
        };
        let entries: Vec<Entry> = picked
            .iter()
            .map(|i| Entry {
                control: n.control(),
                side: Side::Receiver,
                item: Item::connect(ids[*i], saw(), SDP).held(&held[*i].to_string()),
            })
            .collect();
        if say {
            println!(
                "seed {seed}: picked {picked:?}, not as held {not_as_held:?}, stream changed \
                 {stream_changed}, {when:?}, slow {:?}, behind {:?}, no bulk {}",
                n.slow, n.behind, n.no_bulk
            );
        }
        let mut take = new_take(entries, when, Some(secs(1)), &Config::default(), &still).unwrap();
        n.log.clear();
        n.bodies.clear();
        let mut said_active = BTreeSet::new();
        // The Take, with the world going on around it.
        for _ in 0..10_000 {
            while let Some(call) = take.poll(now) {
                if rng.one_in(10) {
                    let other = ids[rng.below(5) as usize];
                    if say {
                        println!("  {now:?} another controller takes {other}");
                    }
                    n.other_connects(other, n.clock(tai(now)));
                }
                let reply = match rng.below(12) {
                    // Never reached it.
                    0 => Reply::Failed(Failure::NoConnection),
                    // Reached it; the answer is lost.
                    1 => {
                        n.answer(&call, tai(now));
                        Reply::Failed(Failure::Timeout)
                    }
                    _ => n.answer(&call, tai(now)),
                };
                if say {
                    let status = match &reply {
                        Reply::Answer { status, .. } => status.to_string(),
                        Reply::Failed(f) => format!("{f:?}"),
                    };
                    println!("  {now:?} {} {} -> {status}", call.method, call.target);
                }
                take.answer(now, call.id, reply);
                // 1. Said active: the device shows it, now.
                for op in take.operations() {
                    for (id, outcome) in op.outcomes() {
                        if matches!(outcome, Outcome::Active { .. }) && said_active.insert(id) {
                            assert!(
                                is_ours(&n.active(id)),
                                "seed {seed}: {id} is said active and the device shows {}",
                                n.active(id)
                            );
                        }
                    }
                }
            }
            if take.is_done() {
                break;
            }
            now = take.wake_at(now).expect("not done, and nothing is due");
            let at = n.clock(tai(now));
            n.api.poll(at, &mut n.face);
        }
        assert!(take.is_done(), "seed {seed}: the Take never ended");
        if say {
            println!("{}", take.report());
        }
        // 2. Only what was held was ever sent.
        let patch = serde_json::to_value(connect_patch(sender(), SDP)).unwrap();
        for (target, body) in &n.bodies {
            let sent: Vec<(String, Value)> = match body {
                Value::Array(a) => a
                    .iter()
                    .map(|e| (e["id"].as_str().unwrap().to_owned(), e["params"].clone()))
                    .collect(),
                one => {
                    let id = target.rsplit('/').nth(1).unwrap().to_owned();
                    vec![(id, one.clone())]
                }
            };
            for (id, mut params) in sent {
                let at = ids
                    .iter()
                    .position(|i| i.to_string() == id)
                    .unwrap_or_else(|| panic!("seed {seed}: sent for {id}, which is none of ours"));
                assert!(picked.contains(&at), "seed {seed}: {id} was not picked");
                assert!(
                    !not_as_held.contains(&at),
                    "seed {seed}: sent for {id}, which was not as the person held it"
                );
                assert!(
                    !stream_changed,
                    "seed {seed}: sent though the Sender's file names another stream"
                );
                let activation = params
                    .as_object_mut()
                    .unwrap()
                    .remove("activation")
                    .unwrap();
                assert_eq!(
                    activation["mode"],
                    json!(if scheduled {
                        "activate_scheduled_absolute"
                    } else {
                        "activate_immediate"
                    }),
                    "seed {seed}"
                );
                let mut want = patch.clone();
                want.as_object_mut().unwrap().remove("activation");
                assert_eq!(params, want, "seed {seed}: not what was held");
            }
        }
        // The world goes on; then the person asks to undo.
        now += secs(60);
        let at = n.clock(tai(now));
        n.api.poll(at, &mut n.face);
        n.slow = None;
        n.stale = None;
        n.face.refuse.clear();
        n.face.ignore.clear();
        n.face.half.clear();
        for id in &ids {
            if rng.one_in(5) {
                n.other_connects(*id, n.clock(tai(now)));
            }
        }
        let undo = take.undo();
        // Another's Sender is in no list here: half the time the person
        // says to connect it all the same.
        let though_gone = rng.one_in(2);
        let mut entries: Vec<Entry> = undo
            .entries
            .iter()
            .cloned()
            .map(|e| Entry {
                item: if though_gone {
                    e.item.though_gone()
                } else {
                    e.item
                },
                ..e
            })
            .collect();
        for (_, side, id) in &undo.unread {
            // Read, shown to the person, and then held to that.
            let seen = n.active(*id).to_string();
            if rng.one_in(4) {
                n.other_connects(*id, n.clock(tai(now)));
            }
            entries.extend(take.undo_as_read(*side, *id, &seen));
        }
        let pre: Vec<Value> = ids.iter().map(|id| n.active(*id)).collect();
        n.bodies.clear();
        let mut back = new_take(entries, When::Now, None, &Config::default(), &|_| None).unwrap();
        run(&mut back, &mut [&mut n], now);
        if !undo.pending.is_empty() {
            let mut cancel = new_take(
                undo.pending,
                When::Cancel,
                None,
                &Config::default(),
                &|_| None,
            )
            .unwrap();
            run(&mut cancel, &mut [&mut n], now);
        }
        // 3. What did not show our Sender is as it was.
        for (i, id) in ids.iter().enumerate() {
            let ours = pre[i]["sender_id"] == json!(sender().to_string());
            if !ours {
                assert_eq!(
                    but_activation(n.active(*id)),
                    but_activation(pre[i].clone()),
                    "seed {seed}: undo changed {id}, which did not show what we set"
                );
            }
        }
        if say {
            println!("undo: {}", back.report());
        }
    }
}

#[test]
fn what_an_undo_needs_can_be_kept_and_proves_nothing_by_itself() {
    let time = tai(secs(5));
    let at = When::At {
        tai: time,
        due: secs(5),
    };
    let mut n = node();
    let ids = n.receivers.clone();
    let before = |n: &Node, id| n.active(id).to_string();
    let item = connect(ids[0]).held(&before(&n, ids[0]));
    let control = op(&n, vec![], When::Now).control().clone();
    let saved = Saved::of(&control, Side::Receiver, &item, at).unwrap();
    // (Not held to what was seen: nobody knows what to put back.)
    assert_eq!(
        Saved::of(&control, Side::Receiver, &connect(ids[0]), at),
        None
    );
    // Through a file, and back.
    let text = serde_json::to_string(&saved).unwrap();
    let saved: Saved = serde_json::from_str(&text).unwrap();
    let back = saved.control(&all).unwrap();
    assert_eq!(back, control);
    // Not where nothing may be called.
    assert!(saved.control(&|_: IpAddr| false).is_err());
    let config = Config::default();
    // As the device answers it.
    let staged = |n: &mut Node, id| {
        let read = read(
            &control,
            Side::Receiver,
            id,
            View::Staged,
            CallId(0),
            &config,
        );
        let Reply::Answer { status: 200, body } = n.answer(&read, tai(secs(1))) else {
            panic!("no /staged")
        };
        String::from_utf8(body).unwrap()
    };
    // Not sent yet: there is nothing to undo.
    let now = saved.now(&before(&n, ids[0]), Some(&staged(&mut n, ids[0])), &config);
    assert_eq!(now, SavedNow::Nothing);

    // It waits: it is cancelled. One for another time is somebody else's.
    let waits = json!({"sender_id": sender(), "master_enable": true, "activation": {
        "mode": "activate_scheduled_absolute", "requested_time": time, "activation_time": null}});
    let now = saved.now(&before(&n, ids[0]), Some(&waits.to_string()), &config);
    assert!(matches!(now, SavedNow::Cancel(_)), "{now:?}");
    let mut other = waits;
    other["activation"]["requested_time"] = json!(tai(secs(6)));
    let now = saved.now(&before(&n, ids[0]), Some(&other.to_string()), &config);
    assert_eq!(now, SavedNow::NotOurs);

    // It has switched: this puts it back, held to what was read just now.
    let mut o = op(&n, vec![item], When::Now);
    run(&mut o, &mut [&mut n], secs(1));
    assert!(o.outcome(ids[0]).unwrap().is_shown());
    let shown = before(&n, ids[0]);
    let SavedNow::PutBack(item) = saved.now(&shown, Some(&staged(&mut n, ids[0])), &config) else {
        panic!("it is ours")
    };
    let mut o = op(&n, vec![item.clone()], When::Now);
    run(&mut o, &mut [&mut n], secs(2));
    assert!(o.outcome(ids[0]).unwrap().is_shown());
    assert_eq!(n.active(ids[0])["master_enable"], json!(false));
    // Somebody else's since: left alone.
    let mut theirs: Value = serde_json::from_str(&shown).unwrap();
    theirs["sender_id"] = json!(Uuid::new_v4([0x77; 16]));
    let now = saved.now(&theirs.to_string(), None, &config);
    assert_eq!(now, SavedNow::NotOurs);
    assert_eq!(saved.now("nonsense", None, &config), SavedNow::NotOurs);
}

#[test]
fn stopped_nothing_more_goes_out() {
    let mut n = node();
    let ids = n.receivers.clone();
    let mut o = op(&n, vec![connect(ids[0])], When::Now);
    let call = to_request(&mut o, &mut n, secs(1));
    assert!(o.is_sending());
    // What is out goes on, and its answer is taken.
    o.stop_unsent();
    assert_eq!(o.outcome(ids[0]), Some(&Outcome::Waiting));
    let answer = n.answer(&call, tai(secs(1)));
    o.answer(secs(1), call.id, answer);
    run(&mut o, &mut [&mut n], secs(1));
    assert!(o.outcome(ids[0]).unwrap().is_shown());
    // What is not, does not.
    let mut o = op(&n, vec![connect(ids[1])], When::Now);
    o.stop_unsent();
    assert!(o.is_done() && !o.is_sending() && o.undo().is_empty());
    assert_eq!(o.outcome(ids[1]), Some(&Outcome::Stopped));
    assert_eq!(n.active(ids[1])["sender_id"], Value::Null);
    // And that stays so, whatever its reads that are out say.
    let mut o = op(&n, vec![connect(ids[1])], When::Now);
    let reads: Vec<Call> = std::iter::from_fn(|| o.poll(secs(1))).collect();
    o.stop_unsent();
    for call in reads {
        o.answer(secs(1), call.id, NO_BULK);
    }
    assert_eq!(o.outcome(ids[1]), Some(&Outcome::Stopped));
}

#[test]
fn an_undo_to_off_is_judged_by_the_enable_and_the_sender_and_one_to_on_by_all() {
    for was_on in [false, true] {
        let mut n = node();
        let id = n.receivers[0];
        if was_on {
            n.other_connects(id, tai(secs(1)));
        }
        let mut o = op(&n, vec![connect(id)], When::Now);
        run(&mut o, &mut [&mut n], secs(2));
        assert!(o.outcome(id).unwrap().is_shown());
        // The device goes on showing the file and the legs it has now.
        let has = serde_json::from_value(n.active(id)).unwrap();
        n.face.kept.insert(id, has);
        n.face.half.insert(id);
        let items = o.undo().items.into_iter().map(Item::though_gone);
        let mut back = op(&n, items.collect(), When::Now);
        run(&mut back, &mut [&mut n], secs(5));
        assert_eq!(n.active(id)["master_enable"], json!(was_on));
        let out = back.outcome(id).unwrap();
        if was_on {
            // It names the other sender, and plays ours.
            assert!(matches!(out, Outcome::AcceptedNotShown { .. }), "{out:?}");
        } else {
            let Outcome::Off { rest } = out else {
                panic!("{out:?}")
            };
            assert!(out.is_shown());
            assert!(rest.iter().any(|d| d.what == "transport_file"));
            assert!(out.to_string().starts_with("off; still set: "));
        }
    }
}

/// What a crowd of Receivers on one device, taken from Senders on one
/// device (the same one, or another), came to, where a device answers `503`
/// to the call that would be its ninth at once from one address (as
/// Anyway's own do), or to every call (`busy`).
struct Crowd {
    take: Take,
    /// How often a device was busy.
    busy: usize,
    /// The most calls out to one address at once, of those it took.
    peak: usize,
    patches: usize,
    /// When each change was sent.
    sent_at: Vec<Duration>,
    /// When it was over.
    ended: Duration,
}

#[derive(Clone, Copy, Default)]
struct Busy {
    /// The Senders' device is busy for good.
    senders: bool,
    /// The Receivers' device is busy for good, for reads.
    receivers: bool,
    /// What `Retry-After` is, if it says: otherwise the answer is a bare `503`.
    after: Option<Duration>,
    /// The device takes any number of calls at once.
    unlimited: bool,
    /// The first 40 reads of an item are answered busy, by turns with
    /// `Retry-After: 0`, a bare `503`, `Retry-After: 7` and `Retry-After: 1`
    /// (devices of other makers say all kinds).
    mixed: bool,
    /// Devices that answer, are busy, are lost and change, in a random
    /// order made by this seed.
    chaos: Option<u64>,
    /// The person stops the take (`stop_unsent`) this long after it began.
    stop_after: Option<Duration>,
}

fn crowd(
    count: usize,
    same: bool,
    delay: Duration,
    config: &Config,
    when: When,
    busy: Busy,
) -> Crowd {
    let control = node().control();
    let own = node().addr;
    let host = if same {
        "192.0.2.10:3212"
    } else {
        "192.0.2.50"
    };
    let ids: Vec<Uuid> = (0..count)
        .map(|n| {
            let mut id = [3; 16];
            id[..8].copy_from_slice(&(n as u64).to_be_bytes());
            Uuid::new_v4(id)
        })
        .collect();
    let senders: Vec<Shown> = (0..count)
        .map(|k| {
            let id = Uuid::new_v4([k as u8 + 1; 16]);
            let text = json!({"id": id, "device_id": Uuid::new_v4([7; 16]),
                "manifest_href": format!("http://{host}/{k}.sdp")});
            Shown::read(id, &text.to_string(), "Mic", None, ip("192.0.2.5"), &all).unwrap()
        })
        .collect();
    let entries: Vec<Entry> = ids
        .iter()
        .zip(&senders)
        .map(|(id, s)| Entry {
            control: control.clone(),
            side: Side::Receiver,
            item: Item::connect(*id, s.clone(), SDP),
        })
        .collect();
    let is = |id: Uuid| senders.iter().find(|s| s.sender == id).cloned();
    let mut take = new_take(entries, when, None, config, &is).unwrap();
    let (start, mut now) = (secs(10), secs(10));
    let mut on: BTreeMap<String, Value> = BTreeMap::new();
    let mut out: Vec<(Duration, Call, bool)> = Vec::new();
    let (mut refused, mut peak, mut patches) = (0, 0, 0);
    let (mut mixed_asked, mut mixed_said) = (0usize, 0usize);
    let mut sent_at = Vec::new();
    let mut rng = busy.chaos.unwrap_or(0).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut roll = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % 100
    };
    let mut stopped = false;
    for _ in 0..200_000 {
        if !stopped && busy.stop_after.is_some_and(|after| now >= start + after) {
            stopped = true;
            take.stop_unsent();
        }
        while let Some(call) = take.poll(now) {
            let at = out.iter().filter(|(_, c, _)| c.addr == call.addr).count();
            let file = call.target.ends_with(".sdp");
            let for_good = (call.method == "GET" && !file && busy.receivers && call.addr == own)
                || (file && busy.senders);
            let mixed = busy.mixed
                && call.method == "GET"
                && !call.target.ends_with("/single/receivers/")
                && mixed_asked < 40;
            mixed_asked += usize::from(mixed);
            let full = (at >= 8 && !busy.unlimited) || for_good || mixed;
            if !full {
                peak = peak.max(at + 1);
                if call.method != "GET" {
                    patches += 1;
                    sent_at.push(now);
                }
            } else {
                refused += 1;
            }
            let ends = now
                + if full {
                    Duration::from_millis(2)
                } else {
                    delay
                };
            out.push((ends, call, full));
        }
        if take.is_done() || now > start + secs(900) {
            break;
        }
        let next = out
            .iter()
            .map(|(at, ..)| *at)
            .chain(take.wake_at(now))
            .min();
        let next = next.expect("not over, and nothing is awaited");
        let ended = out.iter().position(|(at, ..)| *at <= next);
        let seed = busy.chaos;
        assert!(
            next > now || ended.is_some(),
            "it would spin at {now:?}, seed {seed:?}"
        );
        now = next;
        let Some(i) = ended else { continue };
        let (_, call, full) = out.remove(i);
        let id = call.target.split('/').nth_back(1).unwrap_or("").to_owned();
        let yes = |body| Reply::Answer { status: 200, body };
        let r = if busy.chaos.is_some() && !full {
            roll()
        } else {
            100
        };
        let read = call.method == "GET" && !call.target.ends_with("/single/receivers/");
        let file = call.target.ends_with(".sdp");
        let reply = match call.method {
            _ if r < 14 => match r % 2 {
                0 => busy_reply(),
                _ => Reply::Failed(Failure::Busy(secs(1 + r % 9))),
            },
            _ if r < 20 => Reply::Failed(Failure::Timeout),
            _ if r < 23 => Reply::Failed(Failure::NoConnection),
            _ if r < 28 && read && file => Reply::Answer {
                status: 404,
                body: Vec::new(),
            },
            _ if r < 32 && read && !file => {
                let mut shows: Value = serde_json::from_slice(&Hall::shows(true)).unwrap();
                shows["sender_id"] = json!(Uuid::new_v4([0xcd; 16]).to_string());
                yes(shows.to_string().into_bytes())
            }
            _ if full && busy.mixed => {
                mixed_said += 1;
                match mixed_said % 4 {
                    0 => Reply::Failed(Failure::Busy(Duration::ZERO)),
                    1 => Reply::Answer {
                        status: 503,
                        body: Vec::new(),
                    },
                    2 => Reply::Failed(Failure::Busy(secs(7))),
                    _ => Reply::Failed(Failure::Busy(secs(1))),
                }
            }
            _ if full => match busy.after {
                Some(after) => Reply::Failed(Failure::Busy(after)),
                None => Reply::Answer {
                    status: 503,
                    body: Vec::new(),
                },
            },
            _ if call.target.ends_with(".sdp") => yes(SDP.as_bytes().to_vec()),
            _ if call.target.ends_with("/single/receivers/") => {
                let list: Vec<String> = ids.iter().map(|id| format!("{id}/")).collect();
                yes(json!(list).to_string().into_bytes())
            }
            "POST" => {
                let items: Value = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
                let each = items.as_array().unwrap().iter().map(|i| {
                    on.insert(
                        i["id"].as_str().unwrap().to_owned(),
                        i["params"]["sender_id"].clone(),
                    );
                    json!({"id": i["id"], "code": 200})
                });
                yes(Value::from_iter(each).to_string().into_bytes())
            }
            "PATCH" => {
                let body: Value = serde_json::from_slice(call.body.as_ref().unwrap()).unwrap();
                on.insert(id, body["sender_id"].clone());
                yes(Vec::new())
            }
            _ => {
                let shows = Hall::shows(on.contains_key(&id));
                let mut shows: Value = serde_json::from_slice(&shows).unwrap();
                shows["sender_id"] = on.get(&id).cloned().unwrap_or(Value::Null);
                yes(shows.to_string().into_bytes())
            }
        };
        take.answer(now, call.id, reply);
    }
    Crowd {
        take,
        busy: refused,
        peak,
        patches,
        sent_at,
        ended: now - start,
    }
}

#[test]
fn fifty_receivers_of_fifty_senders_on_one_address_are_all_done_where_the_ninth_call_is_refused() {
    // B-2026-12-23-take15: from 15 Receivers on, part or all was left
    // undone with "the sender's device did not answer", because a device
    // that answers eight calls from one address at once says `503` to the
    // ninth, and a `503` to the read of a Sender's file ended the item.
    let ms = Duration::from_millis;
    for same in [false, true] {
        for count in [10, 15, 30, 50] {
            for delay in [ms(5), ms(100), ms(400)] {
                let c = crowd(
                    count,
                    same,
                    delay,
                    &Config::default(),
                    When::Now,
                    Busy::default(),
                );
                let report = c.take.report();
                println!(
                    "same {same}, {count} receivers, {delay:?}: {} done, {} busy, at most {} at once, {:?}",
                    report.done.len(),
                    c.busy,
                    c.peak,
                    c.ended
                );
                assert_eq!(report.done.len(), count, "{same} {count} {delay:?}");
                assert_eq!(c.busy, 0, "the bound leaves the device its room");
                assert!(c.peak <= 6, "{}", c.peak);
            }
        }
    }
}

#[test]
fn a_device_that_is_busy_is_waited_for_and_asked_again() {
    // Without the bound the same device says `503` to the ninth call: every
    // one that was refused is asked again, and all are done in the end.
    let ms = Duration::from_millis;
    let mut config = Config::default();
    config.per_address = 100;
    for after in [None, Some(secs(2))] {
        let busy = Busy {
            after,
            ..Busy::default()
        };
        let c = crowd(50, true, ms(100), &config, When::Now, busy);
        let report = c.take.report();
        println!(
            "after {after:?}: {} done, {} busy, {:?}",
            report.done.len(),
            c.busy,
            c.ended
        );
        assert!(c.busy > 0, "the device was full at times");
        assert_eq!(report.done.len(), 50, "{after:?}");
        assert!(report.not_done.is_empty());
    }
}

#[test]
fn devices_that_ask_for_all_kinds_of_waits_leave_nothing_to_spin_on() {
    // A device of another maker says `Retry-After: 0`, 7, 1 or nothing, by
    // turns: what each item waits for differs, and the engine must never say
    // "now" (`wake_at`) where `poll` has nothing to send (the harness stops
    // with "it would spin"). All the same are done in the end.
    let ms = Duration::from_millis;
    for same in [false, true] {
        for count in [8, 12, 30] {
            for delay in [ms(5), ms(100)] {
                let busy = Busy {
                    mixed: true,
                    ..Busy::default()
                };
                let c = crowd(count, same, delay, &Config::default(), When::Now, busy);
                assert_eq!(
                    c.take.report().done.len(),
                    count,
                    "{same} {count} {delay:?}"
                );
            }
        }
    }
}

#[test]
fn a_device_that_is_busy_for_good_ends_the_item_and_says_so() {
    let ms = Duration::from_millis;
    for (busy, said) in [
        (
            Busy {
                senders: true,
                ..Busy::default()
            },
            "the sender's device was busy (503); nothing was sent",
        ),
        (
            Busy {
                receivers: true,
                ..Busy::default()
            },
            "the device was busy (503); nothing was sent",
        ),
    ] {
        let c = crowd(12, false, ms(20), &Config::default(), When::Now, busy);
        let report = c.take.report();
        assert_eq!(
            (report.done.len(), report.not_done.len()),
            (0, 12),
            "{said}"
        );
        assert_eq!(c.patches, 0, "nothing was sent");
        for line in &report.not_done {
            assert_eq!(line.outcome.to_string(), said);
        }
        // Nothing to put back.
        assert!(c.take.undo().entries.is_empty());
        // Tried often enough to be sure, and not for ever.
        assert!(c.ended >= secs(10) && c.ended <= secs(120), "{:?}", c.ended);
    }
}

#[test]
fn a_busy_device_is_not_waited_for_past_the_time_of_a_scheduled_take() {
    let start = secs(10);
    let due = start + secs(5);
    let when = When::At { tai: tai(due), due };
    for busy in [
        Busy {
            senders: true,
            ..Busy::default()
        },
        Busy {
            receivers: true,
            ..Busy::default()
        },
    ] {
        let c = crowd(
            12,
            false,
            Duration::from_millis(20),
            &Config::default(),
            when,
            busy,
        );
        let report = c.take.report();
        assert_eq!(report.not_done.len(), 12);
        assert_eq!(c.patches, 0);
        assert!(c.sent_at.iter().all(|at| *at < due));
        // Over before its time, and not late.
        assert!(c.ended <= secs(5), "{:?}", c.ended);
    }
}

/// Drives one `Operation` against a Node, by hand: what `hold` says is
/// not answered, but kept.
fn pump(
    o: &mut Operation,
    n: &mut Node,
    now: Duration,
    hold: &dyn Fn(&Call) -> bool,
    held: &mut Vec<Call>,
) {
    while let Some(call) = o.poll(now) {
        if hold(&call) {
            held.push(call);
        } else {
            let reply = n.answer(&call, tai(now));
            o.answer(now, call.id, reply);
        }
    }
}

fn busy_reply() -> Reply {
    Reply::Answer {
        status: 503,
        body: Vec::new(),
    }
}

/// Runs an `Operation` on against a Node that answers, from `now`, for at
/// most 400 s of its own time; says whether it ended.
fn ends(o: &mut Operation, n: &mut Node, mut now: Duration) -> bool {
    for _ in 0..2_000 {
        let mut held = Vec::new();
        pump(o, n, now, &|_| false, &mut held);
        if o.is_done() {
            return true;
        }
        let Some(next) = o.wake_at(now) else {
            return false;
        };
        now = next.max(now);
        let at = n.clock(tai(now));
        n.api.poll(at, &mut n.face);
    }
    false
}

#[test]
fn a_busy_read_of_an_item_found_changed_meanwhile_does_not_hang_the_take() {
    // Review of 8e9075a: an item whose other read was still out when it was
    // found changed ends when that read is in. A 503 on that read set it to
    // be read again, and nothing ever read it: not done, nothing awaited.
    let now = secs(10);
    for sender_file_first in [true, false] {
        let mut n = node();
        let id = n.receivers[0];
        let mut o = op(&n, vec![connect(id)], When::Now);
        let mut calls = Vec::new();
        while let Some(call) = o.poll(now) {
            calls.push(call);
        }
        let file = calls.iter().position(|c| c.addr == host_addr()).unwrap();
        let active = calls
            .iter()
            .position(|c| c.addr == n.addr && c.target.ends_with("/active"));
        let (file, active) = (calls.remove(file), calls.remove(active.unwrap()));
        let gone = Reply::Answer {
            status: 404,
            body: Vec::new(),
        };
        // The calls that tell who answers are answered as ever.
        for call in calls {
            let reply = n.answer(&call, tai(now));
            o.answer(now, call.id, reply);
        }
        if sender_file_first {
            // Its Sender's file is gone: changed, with the `/active` out.
            o.answer(now, file.id, gone);
            o.answer(now, active.id, busy_reply());
        } else {
            // Its `/active` is refused: changed, with the file out.
            o.answer(now, active.id, gone);
            o.answer(now, file.id, busy_reply());
        }
        assert!(ends(&mut o, &mut n, now), "{sender_file_first}: it hangs");
        assert!(o.outcome(id).is_some_and(Outcome::is_final));
        assert_eq!(n.sent("PATCH"), 0, "nothing is sent");
    }
}

#[test]
fn a_device_that_waits_only_for_a_busy_time_gives_up_its_place() {
    // Review of 8e9075a: 16 devices whose Senders sit on one host that says
    // 503 with Retry-After 10 held up a good device for 200 s.
    let start = secs(10);
    let busy_host: At = "192.0.2.77:8080".parse().unwrap();
    let make = |n: usize| {
        let id = Uuid::new_v4([n as u8 + 1; 16]);
        let text = json!({"id": id, "device_id": Uuid::new_v4([7; 16]),
            "manifest_href": format!("http://{busy_host}/{n}.sdp")});
        Shown::read(id, &text.to_string(), "Mic", None, ip("192.0.2.5"), &all).unwrap()
    };
    let mut entries = Hall::entries(20);
    for (n, e) in entries.iter_mut().take(16).enumerate() {
        e.item = Item::connect(e.item.id, make(n), SDP);
    }
    let is = |id: Uuid| {
        (0..16)
            .map(make)
            .find(|s| s.sender == id)
            .or_else(|| still(id))
    };
    let mut hall = Hall::new(20);
    hall.busy_at = Some((busy_host, secs(10)));
    let mut take = new_take(entries, When::Now, None, &Config::default(), &is).unwrap();
    let ended = hall.run(&mut take, start, None, &|_| Some(Duration::from_millis(20)));
    let report = take.report();
    assert_eq!((report.done.len(), report.not_done.len()), (4, 16));
    for n in 16..20 {
        let at = hall.on[&n] - start;
        assert!(at < secs(2), "device {n} was sent to after {at:?}");
    }
    // The others end, and say why, after at most twenty tries.
    assert!(ended - start <= secs(250), "{:?}", ended - start);
    for line in &report.not_done {
        assert_eq!(
            line.outcome.to_string(),
            "the sender's device was busy (503); nothing was sent"
        );
    }
}

#[test]
fn a_lost_answer_after_a_busy_one_is_asked_again_once() {
    // Review of 8e9075a: after one 503 a single lost answer to `/active`
    // ended the item, which one lost answer does not otherwise.
    let mut n = node();
    let id = n.receivers[0];
    let mut o = op(&n, vec![connect(id)], When::Now);
    let mut now = secs(10);
    let mut seen = 0;
    for _ in 0..200 {
        while let Some(call) = o.poll(now) {
            let active = call.addr == n.addr && call.target.ends_with("/active");
            if active {
                seen += 1;
            }
            let reply = match (active, seen) {
                (true, 1) => busy_reply(),
                (true, 2) => Reply::Failed(Failure::Timeout),
                _ => n.answer(&call, tai(now)),
            };
            o.answer(now, call.id, reply);
        }
        if o.is_done() {
            break;
        }
        now = o.wake_at(now).expect("awaits").max(now);
    }
    assert_eq!(o.outcome(id), Some(&Outcome::Active { answered: true }));
    assert!(seen >= 3, "{seen}");
}

#[test]
fn a_busy_renewal_of_who_answers_lets_the_first_answer_stand() {
    // Review of 8e9075a: a 503 to the question who answers there, asked
    // again shortly before a scheduled time, ended every unsent item
    // though the first answer was still good.
    let mut n = node();
    let ids = [n.receivers[0], n.receivers[1]];
    let t0 = secs(10);
    let when = When::At {
        tai: tai(t0 + Duration::from_millis(1500)),
        due: t0 + Duration::from_millis(1500),
    };
    let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), when);
    let slow = format!("{}/active", ids[1]);
    let mut held = Vec::new();
    // Who answers: asked at 10.0 s, told at 10.1 s (good until 11.0 s).
    let mut who = Vec::new();
    while let Some(call) = o.poll(t0) {
        if call.target.ends_with(&slow) {
            held.push(call);
        } else {
            who.push(call);
        }
    }
    let now = t0 + Duration::from_millis(100);
    for call in who {
        let reply = n.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    }
    // Run to 10.8 s, when it is asked again.
    let mut now = now;
    let mut renewal = None;
    for _ in 0..50 {
        while let Some(call) = o.poll(now) {
            if call.target.ends_with("/self") {
                renewal = Some(call);
            } else {
                let reply = n.answer(&call, tai(now));
                o.answer(now, call.id, reply);
            }
        }
        if renewal.is_some() {
            break;
        }
        now = o.wake_at(now).expect("awaits").max(now);
    }
    let renewal = renewal.expect("it asks who answers again");
    assert!(now < t0 + secs(1), "{now:?}");
    now += Duration::from_millis(20);
    o.answer(now, renewal.id, busy_reply());
    // The slow item's `/active` is in, in time.
    let slow = held.remove(0);
    let reply = n.answer(&slow, tai(now));
    o.answer(now, slow.id, reply);
    assert!(ends(&mut o, &mut n, now));
    assert_eq!(n.sent("PATCH"), 2, "both were sent");
    for id in ids {
        let said = o.outcome(id);
        assert!(
            matches!(said, Some(Outcome::Accepted | Outcome::Active { .. })),
            "{said:?}"
        );
    }
}

#[test]
fn takes_end_whatever_devices_do_answer_be_busy_get_lost_or_change() {
    // Devices that answer, are busy (a bare 503 or with Retry-After, up to
    // 9 s), are lost (time-out, no connection) and change, in a random
    // order: every take ends, and says for each item what came of it. The
    // bound: a read is tried again after a lost answer once and after a
    // busy one at most 20 times (each at most 10 s), a change request is
    // sent once; so an item ends within 21 reads' waits, here well inside
    // 900 s of the device's time.
    let ms = Duration::from_millis;
    let when_at = |due| When::At { tai: tai(due), due };
    let _ = (ms, when_at);
    for seed in seeds(1, 300) {
        a_chaotic_take_ends(seed, None);
    }
}

/// One take of `takes_end_whatever_devices_do_answer_be_busy_get_lost_or_change`
/// by its seed; the person stops it `stop_after` into it, if given. The
/// harness also stops it where `wake_at` says "now" and `poll` has nothing.
fn a_chaotic_take_ends(seed: u64, stop_after: Option<Duration>) {
    let ms = Duration::from_millis;
    let when_at = |due| When::At { tai: tai(due), due };
    let count = 1 + (seed as usize * 7) % 30;
    let same = seed.is_multiple_of(2);
    let delay = [ms(5), ms(60), ms(300)][seed as usize % 3];
    let when = if seed.is_multiple_of(5) {
        when_at(secs(10) + secs(3 + seed % 20))
    } else {
        When::Now
    };
    let busy = Busy {
        chaos: Some(seed),
        stop_after,
        ..Busy::default()
    };
    let c = crowd(count, same, delay, &Config::default(), when, busy);
    let report = c.take.report();
    assert!(
        c.take.is_done(),
        "seed {seed}: not over after {:?}",
        c.ended
    );
    assert!(c.ended <= secs(900), "seed {seed}: {:?}", c.ended);
    assert_eq!(report.done.len() + report.not_done.len(), count, "{seed}");
}

#[test]
fn a_take_that_poll_leaves_waiting_for_nothing_is_never_told_to_wake_now() {
    // B-2026-12-25-spin: `poll` marked an item's old transport file as to be
    // read again and gave nothing, and `wake_at` then said "now" (the file no
    // longer limited the item), so a taker would go round once more at no
    // time. Found by the regression audit with seed 4463; seeds 1 to 300 of
    // the test above never had it. Then the same seeds, the person stopping
    // the take after 0.3 s, 2 s, and 9 s.
    a_chaotic_take_ends(4463, None);
    for seed in seeds(4000, 2000) {
        a_chaotic_take_ends(seed, None);
    }
    for (n, stop) in [ms_(300), secs(2), secs(9)].into_iter().enumerate() {
        for seed in seeds(4463 + 500 * n as u64, 300) {
            a_chaotic_take_ends(seed, Some(stop));
        }
    }
}

fn ms_(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn rev_op(n: &Node, items: Vec<Item>, config: Config) -> Operation {
    new_op(
        n.control(),
        Side::Receiver,
        items,
        When::Now,
        CallId(0),
        config,
        &still,
    )
    .unwrap()
}

/// REV 1: stopped while reads are out and a request too: does the one sent
/// still get its confirmation, with one place / the default ones?
fn rev_stop_with_reads_out(parallel: usize) -> Result<(), String> {
    let mut n = node();
    let items = n.receivers.iter().map(|id| connect(*id)).collect();
    let mut config = Config::default();
    config.parallel = parallel;
    let mut o = rev_op(&n, items, config);
    let mut now = secs(1);
    let mut out: Vec<Call> = Vec::new();
    let mut request = None;
    // One read of /active is answered; the later ones hang.
    let mut answered = 0;
    for _ in 0..200 {
        while let Some(c) = o.poll(now) {
            if c.method != "GET" {
                request = Some(c);
                break;
            }
            if c.target.ends_with("/active") {
                if answered >= 1 {
                    out.push(c);
                    continue;
                }
                answered += 1;
            }
            let r = n.answer(&c, tai(now));
            o.answer(now, c.id, r);
        }
        if request.is_some() {
            break;
        }
        now += Duration::from_millis(50);
    }
    let request = request.ok_or("no request came")?;
    if out.is_empty() {
        return Err("no read out".into());
    }
    o.stop_unsent();
    for c in out {
        let r = n.answer(&c, tai(now));
        o.answer(now, c.id, r);
    }
    let r = n.answer(&request, tai(now));
    o.answer(now, request.id, r);
    for _ in 0..1000 {
        while let Some(c) = o.poll(now) {
            let r = n.answer(&c, tai(now));
            o.answer(now, c.id, r);
        }
        if o.is_done() {
            return Ok(());
        }
        now = o
            .wake_at(now)
            .ok_or(format!(
                "HANGS: {:?}",
                o.outcomes().map(|(_, o)| o.clone()).collect::<Vec<_>>()
            ))?
            .max(now + Duration::from_millis(1));
    }
    Err("no end".into())
}

#[test]
fn rev_stopped_reads_give_their_places_back_1() {
    rev_stop_with_reads_out(1).unwrap();
}
#[test]
fn rev_stopped_reads_give_their_places_back_2() {
    rev_stop_with_reads_out(2).unwrap();
}
#[test]
fn rev_stopped_reads_give_their_places_back_4() {
    rev_stop_with_reads_out(4).unwrap();
}

/// REV 2: the address changes hands while the bulk request is out for long:
/// refused after that, nothing goes out before the device said again who it is.
#[test]
fn rev_a_long_bulk_and_then_who_again() {
    for other in [false, true] {
        let mut n = node();
        let items = n.receivers[..3].iter().map(|id| connect(*id)).collect();
        let mut o = op(&n, items, When::Now);
        let request = to_request(&mut o, &mut n, secs(1));
        let now = secs(5);
        assert_eq!(o.poll(now), None);
        n.no_bulk = true;
        if other {
            n.who.insert(
                "v1.3",
                Reply::Answer {
                    status: 200,
                    body: json!({"id": Uuid::new_v4([0x55; 16])})
                        .to_string()
                        .into_bytes(),
                },
            );
        }
        n.asked_who.clear();
        n.log.clear();
        o.answer(now, request.id, NO_BULK);
        while let Some(c) = o.poll(now) {
            if c.method != "GET" {
                assert!(!n.asked_who.is_empty() && !other, "blind");
            }
            let r = n.answer(&c, tai(now));
            o.answer(now, c.id, r);
        }
        if !o.is_done() {
            run(&mut o, &mut [&mut n], now);
        }
        let patched = n.log.iter().filter(|(m, _)| m == "PATCH").count();
        assert_eq!(patched, if other { 0 } else { 3 });
        assert!(
            o.outcomes().all(|(_, x)| x.is_shown() != other),
            "{:?}",
            o.outcomes().collect::<Vec<_>>()
        );
    }
}

/// REV 3: every order of {who: other / silent / busy, stop, compare} against
/// every answer to the bulk request: it ends, and stopped or refused never
/// sends a PATCH; a taken one is never "Stopped".
#[test]
fn rev_all_orders_against_all_answers() {
    let is_other = Reply::Answer {
        status: 200,
        body: json!({"id": Uuid::new_v4([0x55; 16])})
            .to_string()
            .into_bytes(),
    };
    let whos = [
        is_other,
        Reply::Failed(Failure::Timeout),
        Reply::Answer {
            status: 503,
            body: vec![],
        },
        Reply::Answer {
            status: 404,
            body: vec![],
        },
    ];
    for (w, who_says) in whos.iter().enumerate() {
        for order in 0..4 {
            for answer in 0..5 {
                let mut n = node();
                let now = secs(1) + Duration::from_millis(600);
                let (mut o, who, request) = both_out(&mut n, secs(1));
                let stop = order & 1 != 0;
                if stop && order & 2 != 0 {
                    o.stop_unsent();
                }
                o.answer(now, who.id, who_says.clone());
                if stop && order & 2 == 0 {
                    o.stop_unsent();
                }
                n.log.clear();
                let taken = answer == 3;
                let reply = match answer {
                    0 => NO_BULK,
                    1 => Reply::Answer {
                        status: 501,
                        body: vec![],
                    },
                    2 => Reply::Answer {
                        status: 500,
                        body: vec![],
                    },
                    3 => n.answer(&request, tai(now)),
                    _ => Reply::Failed(Failure::Timeout),
                };
                n.log.clear();
                n.no_bulk = answer < 2;
                o.answer(now, request.id, reply);
                if !o.is_done() {
                    run(&mut o, &mut [&mut n], now);
                }
                let sent = n.log.iter().filter(|(m, _)| m != "GET").count();
                let all: Vec<_> = o.outcomes().map(|(_, x)| x.clone()).collect();
                if stop || w == 0 {
                    assert_eq!(sent, 0, "{w} {order} {answer} {all:?}");
                }
                if taken {
                    assert!(all.iter().all(|x| x.is_shown()), "{w} {order} {all:?}");
                }
                if answer == 4 || answer == 2 {
                    assert!(
                        all.iter().all(|x| !x.is_shown() && *x != Outcome::Stopped),
                        "{all:?}"
                    );
                }
                assert!(all.iter().all(|x| x.is_final()));
            }
        }
    }
}
