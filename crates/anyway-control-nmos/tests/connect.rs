// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The IS-05 client and Take against this crate's own Node side
//! (`api::Api::handle` with the `is05` model behind it), both with no
//! I/O: the two halves written against each other. Then against made-up
//! answers, for what a hostile or broken device does.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use anyway_control_nmos::api::{
    Api, Applied, Cors, Face, NodeResources, Request, TransportFileAnswer,
};
use anyway_control_nmos::controller::connect::{
    self, connect_patch, control_of, disconnect_patch, manifest_call, read, read_as, Call, CallId,
    Config, Control, ControlFault, Failure, Item, ManifestFault, Operation, OperationFault,
    Outcome, Place, ReadFault, Refusal, Reply, Side, Stage, View, When,
};
use anyway_control_nmos::controller::link::LinkFault;
use anyway_control_nmos::controller::take::{Entry, Take};
use anyway_control_nmos::is05::{
    Connection, Constraints, FecMode, NmosError, ReceiverAuto, ReceiverLeg, ReceiverStaged,
    Response, SenderStaged, TransportFile,
};
use anyway_control_nmos::{TaiTime, Uuid};
use serde_json::{json, Value};
use support::{engine, t};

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
        // A toy: one `c=IN IP4 <group>` line for each leg.
        let legs: Vec<Value> = file
            .data
            .as_deref()
            .unwrap_or("")
            .lines()
            .filter_map(|l| l.strip_prefix("c=IN IP4 "))
            .map(
                |g| json!({"multicast_ip": g.split('/').next().unwrap(), "destination_port": 5004}),
            )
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
    addr: SocketAddr,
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
    }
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
        control_of(&device.to_string(), self.addr.ip()).unwrap()
    }

    fn answer(&mut self, call: &Call, now: TaiTime) -> Reply {
        assert_eq!(call.addr, self.addr, "a call to another address");
        self.log
            .push((call.method.to_string(), call.target.clone()));
        if self.silent {
            return Reply::Failed(Failure::Timeout);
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
            let node = nodes
                .iter_mut()
                .find(|n| n.addr == call.addr)
                .expect("a call to no Node of the test");
            let reply = node.answer(&call, tai(now));
            m.answer(now, call.id, reply);
        }
        if m.is_done() {
            assert_eq!(m.wake_at(now), None, "done, and nothing more is due");
            assert_eq!(m.poll(now + secs(3_600)), None, "nor ever will be");
            return now;
        }
        now = m.wake_at(now).expect("not done, and nothing is due");
        for node in nodes.iter_mut() {
            let at = tai(now);
            node.api.poll(at, &mut node.face);
        }
    }
    panic!("the machine never ended");
}

const SDP: &str = "v=0\r\nc=IN IP4 239.69.1.2/32\r\na=ptime:1\r\n";

fn sender() -> Uuid {
    Uuid::new_v4([0xee; 16])
}

fn connect(id: Uuid) -> Item {
    Item::receiver(id, &connect_patch(sender(), SDP))
}

fn op(node: &Node, items: Vec<Item>, when: When) -> Operation {
    Operation::new(
        node.control(),
        Side::Receiver,
        items,
        when,
        CallId(0),
        Config::default(),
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
    // What was there before, and what is there now, are kept as text.
    let before: Value = serde_json::from_str(o.before(id).unwrap()).unwrap();
    assert_eq!(before["sender_id"], Value::Null);
    let after: Value = serde_json::from_str(o.after(id).unwrap()).unwrap();
    assert_eq!(after, active);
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
    let call = o.poll(now).unwrap();
    let reply = n.answer(&call, tai(now));
    o.answer(now, call.id, reply);
    let patch = o.poll(now).unwrap();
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
    // It may have reached the device after all: putting back what was
    // there is offered.
    assert_eq!(o.undo().len(), 1);

    // Accepted, and then the device cannot be read.
    let mut n = node();
    let mut o = op(&n, vec![connect(id)], When::Now);
    for _ in 0..2 {
        let call = o.poll(now).unwrap();
        let reply = n.answer(&call, tai(now));
        o.answer(now, call.id, reply);
    }
    assert_eq!(o.outcome(id), Some(&Outcome::Accepted), "a yes is not done");
    assert!(!o.outcome(id).unwrap().is_shown());
    let get = o.poll(now).unwrap();
    o.answer(now, get.id, Reply::Failed(Failure::Timeout));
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
    assert_eq!(what, ["master_enable", "sender_id", "transport_file"]);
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
    assert_eq!(o.undo().len(), 1);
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

#[test]
fn at_a_time_is_done_only_when_the_time_has_come_and_active_says_so() {
    let mut n = node();
    let ids = n.receivers.clone();
    let now = secs(10);
    let lead = secs(2);
    let when = When::At {
        tai: tai(now + lead),
        due_in: lead,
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
    let mut other = op(
        &n,
        vec![Item::receiver(
            ids[1],
            &connect_patch(Uuid::new_v4([0xcc; 16]), SDP),
        )],
        When::Now,
    );
    run(&mut other, &mut [&mut n], secs(1));
    let theirs = n.active(ids[1]);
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
    o.answer(
        now,
        call.id,
        Reply::Answer {
            status: 200,
            body: b"{}".to_vec(),
        },
    );
    assert!(o.is_done());
    // The bounds of an operation.
    let many: Vec<Item> = (0..=256u32)
        .map(|k| connect(Uuid::new_v4((k as u128 + 1).to_be_bytes())))
        .collect();
    let made = Operation::new(
        n.control(),
        Side::Receiver,
        many,
        When::Now,
        CallId(0),
        Config::default(),
    );
    assert_eq!(made.err(), Some(OperationFault::TooMany));
    let made = Operation::new(
        n.control(),
        Side::Receiver,
        vec![connect(id), connect(id)],
        When::Now,
        CallId(0),
        Config::default(),
    );
    assert_eq!(made.err(), Some(OperationFault::Duplicate(id)));
    // At most four calls to one device at a time.
    let mut n = node();
    let ids = n.receivers.clone();
    let mut o = op(&n, ids.iter().map(|id| connect(*id)).collect(), When::Now);
    let out: Vec<Call> = std::iter::from_fn(|| o.poll(now)).collect();
    assert_eq!(out.len(), 4);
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
    )
    .unwrap();
    assert_eq!(c.addr, "192.0.2.10:3".parse().unwrap());
    assert_eq!(c.base(), "/x-nmos/connection/v1.2/");
    let c = control_of(
        &dev(json!([ctl(
            "v1.1",
            "http://192.0.2.10:2/x-nmos/connection/v1.1"
        )])),
        from,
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
            control_of(&dev(json!([ctl("v1.1", href)])), from),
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
    );
    assert_eq!(c.unwrap().addr.port(), 2);
    assert_eq!(control_of(&dev(json!([])), from), Err(ControlFault::None));
    assert_eq!(
        control_of(&dev(json!([1, "x", {"type": 5}])), from),
        Err(ControlFault::None)
    );
    assert_eq!(control_of("nonsense", from), Err(ControlFault::Unreadable));
    assert_eq!(
        ControlFault::None.to_string(),
        "the device has no connection control"
    );

    // A Sender's transport file: the same reader of links, and a limit.
    let config = Config::default();
    let s = |href: Value| json!({"id": "x", "manifest_href": href}).to_string();
    let call = manifest_call(
        &s(json!("http://192.0.2.10:8080/sdp/1.sdp")),
        from,
        CallId(7),
        &config,
    )
    .unwrap();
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
        manifest_call(
            &s(json!("http://localhost/x.sdp")),
            from,
            CallId(7),
            &config
        ),
        Err(ManifestFault::Link(LinkFault::NotAnAddress))
    );
    assert_eq!(
        manifest_call(&s(Value::Null), from, CallId(7), &config),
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
        due_in: lead,
    };
    let mut take = Take::new(all, when, Some(secs(3)), &Config::default()).unwrap();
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
    assert_eq!(undo.len(), 4);
    let mut back = Take::new(undo, When::Now, None, &Config::default()).unwrap();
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
    let mut other = op(
        &a,
        vec![Item::receiver(
            a.receivers[1],
            &connect_patch(Uuid::new_v4([0xcc; 16]), SDP),
        )],
        When::Now,
    );
    run(&mut other, &mut [&mut a], secs(1));
    let mut all = entries(&a, &[0, 1]);
    all[1].item = all[1].item.clone().held(&held);
    all.extend(entries(&b, &[0, 1]));
    // The list was read by a slow walk: 95 s old when the person decided.
    let mut take = Take::new(all, When::Now, Some(secs(95)), &Config::default()).unwrap();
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
        Take::new(entries(&a, &[0]), When::Now, age, &Config::default())
            .unwrap()
            .report()
            .list_age
    };
    assert_eq!(age(Some(Duration::from_millis(9_999))), None);
    assert_eq!(age(Some(secs(10))), Some(secs(10)));
    assert_eq!(age(None), None);
    let never = Take::new(
        entries(&a, &[0]),
        When::Now,
        Some(Duration::MAX),
        &Config::default(),
    )
    .unwrap();
    assert!(never
        .report()
        .to_string()
        .starts_with("0 of 1 done, 1 waiting; decided on a list that was never read whole"));
}
