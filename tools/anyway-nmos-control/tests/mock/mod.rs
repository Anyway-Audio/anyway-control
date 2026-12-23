// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A made-up device with NMOS: this repository's own Node side
//! (`api::Api`, the listener of `anyway-control-nmos-net`) with no audio
//! behind it. It may refuse every change, and it registers itself where it
//! is told to. For the tests of the controller, and for `mock-node`.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyway_control_nmos::api::{Api, Applied, Cors, Face, NodeResources, TransportFileAnswer};
use anyway_control_nmos::controller::link::At;
use anyway_control_nmos::is05::{
    Connection, Constraints, FecMode, NmosError, ReceiverAuto, ReceiverLeg, ReceiverStaged,
    SenderStaged, TransportFile,
};
use anyway_control_nmos::registration::{Answer, Registrar, Registry};
use anyway_control_nmos::{TaiTime, Uuid};
use anyway_control_nmos_net::controller::transport::{HttpCall, HttpEnd, Transport};
use anyway_control_nmos_net::node::{serve, Handler, Options};
use anyway_control_nmos_net::peer::{PeerFilter, Prefix};
use anyway_control_nmos_net::tai_now;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::watch;

/// What it is.
#[derive(Clone, Debug)]
pub struct Kind {
    /// The name of its Node and its Device.
    pub name: String,
    /// How many Receivers it has ("In 1" ...).
    pub receivers: u8,
    /// Whether it has a Sender ("Mic").
    pub sender: bool,
    /// It refuses every change.
    pub refuses: bool,
    /// Taken off, it goes on showing the file and the group it had, as many
    /// devices do.
    pub sticky: bool,
    /// Whom it answers beyond its own subnets.
    pub allow: Vec<Prefix>,
}

struct Mock {
    refuses: bool,
    sticky: bool,
    /// What each Receiver had last.
    had: std::collections::HashMap<Uuid, ReceiverStaged>,
    sdp: String,
    at: std::net::IpAddr,
}

impl Face for Mock {
    fn check_receiver(&mut self, _: Uuid, _: &ReceiverStaged) -> Result<(), NmosError> {
        if self.refuses {
            return Err(NmosError::new(500, "locked by the front panel"));
        }
        Ok(())
    }

    fn read_transport_file(
        &mut self,
        _: Uuid,
        file: &TransportFile,
    ) -> Result<Vec<ReceiverLeg>, NmosError> {
        // Enough for the files of this mock: one path.
        let text = file.data.as_deref().unwrap_or("");
        let find = |start: &str| text.lines().find_map(|l| l.strip_prefix(start));
        let group = find("c=IN IP4 ").and_then(|c| c.split('/').next());
        let source = find("a=source-filter:").and_then(|f| f.split_whitespace().last());
        let port = find("m=audio ")
            .and_then(|m| m.split(' ').next())
            .and_then(|p| p.parse::<u16>().ok());
        let legs = json!([{"multicast_ip": group, "destination_port": port, "source_ip": source}]);
        group.ok_or(NmosError::bad_request("no media path"))?;
        serde_json::from_value(legs).map_err(|e| NmosError::bad_request(e.to_string()))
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
        let auto = ReceiverAuto {
            interface_ip: self.at,
            fec_mode: FecMode::OneD,
        };
        let legs = params.transport_params.iter().map(|l| l.resolve(&auto));
        let mut params = params.clone();
        params.transport_params = legs
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| NmosError::bad_request("not resolved"))?;
        if let Some(had) = self.had.get(&id) {
            if self.sticky && !params.master_enable {
                params.transport_params = had.transport_params.clone();
                params.transport_file = had.transport_file.clone();
            }
        }
        self.had.insert(id, params.clone());
        Ok(Applied { params, at })
    }

    fn sender_transport_file(&self, _: Uuid) -> Option<TransportFileAnswer> {
        Some(TransportFileAnswer::Sdp(self.sdp.clone().into_bytes()))
    }
}

/// A running mock.
#[derive(Clone)]
pub struct Node {
    pub at: SocketAddr,
    pub id: Uuid,
    pub sender: Uuid,
    pub receivers: Vec<Uuid>,
    inner: Arc<Mutex<(Api, Mock)>>,
}

fn typed<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{e}: {v:#}"))
}

impl Node {
    fn lock(&self) -> MutexGuard<'_, (Api, Mock)> {
        // (One that is held up keeps only its own thread: on a worker of the
        // runtime it could keep the one that reads all sockets and clocks.)
        tokio::task::block_in_place(|| self.inner.lock().unwrap())
    }

    /// Serves it on this listener, for as long as the runtime lives.
    pub fn start(listener: TcpListener, kind: &Kind) -> Node {
        let at = listener.local_addr().unwrap();
        let space = Uuid::new_v4(*b"anyway mock node");
        let id = |what: &str| Uuid::new_v5(&space, format!("{at} {} {what}", kind.name).as_bytes());
        let now = tai_now();
        let core = |what: &str, label: &str| json!({"id": id(what), "version": now, "label": label, "description": "", "tags": {}});
        let with = |mut a: Value, b: Value| {
            let more = b.as_object().unwrap().clone();
            a.as_object_mut().unwrap().extend(more);
            a
        };
        let (ip, port) = (at.ip().to_string(), at.port());
        let root = format!("http://{at}");
        let receivers: Vec<String> = (1..=kind.receivers).map(|n| format!("In {n}")).collect();
        let ids: Vec<Uuid> = receivers.iter().map(|r| id(r)).collect();
        let node = with(
            core("node", &kind.name),
            json!({"href": format!("{root}/"), "hostname": null, "caps": {}, "services": [],
                "api": {"versions": ["v1.3"],
                    "endpoints": [{"host": ip, "port": port, "protocol": "http"}]},
                "clocks": [{"name": "clk0", "ref_type": "internal"}],
                "interfaces": [{"name": "eth0", "chassis_id": null,
                    "port_id": "02-00-00-00-00-01"}]}),
        );
        let senders: Vec<Uuid> = kind.sender.then(|| id("Mic")).into_iter().collect();
        let device = with(
            core("device", &kind.name),
            json!({"type": "urn:x-nmos:device:generic", "node_id": id("node"),
                "senders": senders, "receivers": ids,
                "controls": [{"type": "urn:x-nmos:control:sr-ctrl/v1.1",
                    "href": format!("{root}/x-nmos/connection/v1.1/")}]}),
        );
        let source = with(
            core("source", "Mic"),
            json!({"caps": {}, "device_id": id("device"), "parents": [], "clock_name": "clk0",
                "format": "urn:x-nmos:format:audio", "channels": [{"label": "Mic"}],
                "grain_rate": {"numerator": 48000}}),
        );
        let flow = with(
            core("flow", "Mic"),
            json!({"source_id": id("source"), "device_id": id("device"), "parents": [],
                "format": "urn:x-nmos:format:audio", "sample_rate": {"numerator": 48000},
                "media_type": "audio/L24", "bit_depth": 24,
                "grain_rate": {"numerator": 48000}}),
        );
        let sender = with(
            core("Mic", "Mic"),
            json!({"flow_id": id("flow"), "transport": "urn:x-nmos:transport:rtp.mcast",
                "device_id": id("device"), "interface_bindings": ["eth0"],
                "manifest_href": format!("{root}/x-nmos/connection/v1.1/single/senders/{}/transportfile", id("Mic")),
                "subscription": {"receiver_id": null, "active": true}}),
        );
        let receiver = |label: &String| {
            with(
                core(label, label),
                json!({"device_id": id("device"), "transport": "urn:x-nmos:transport:rtp.mcast",
                    "interface_bindings": ["eth0"], "format": "urn:x-nmos:format:audio",
                    "caps": {"media_types": ["audio/L24"]},
                    "subscription": {"sender_id": null, "active": false}}),
            )
        };
        let one = |v: Value| if kind.sender { vec![v] } else { vec![] };
        let resources = NodeResources {
            node: typed(node),
            devices: vec![typed(device)],
            sources: one(source).into_iter().map(typed).collect(),
            flows: one(flow).into_iter().map(typed).collect(),
            senders: one(sender).into_iter().map(typed).collect(),
            receivers: receivers.iter().map(receiver).map(typed).collect(),
        };
        let mut api = Api::new(resources, Cors::default());
        for r in &ids {
            let staged: ReceiverStaged = typed(json!({
                "sender_id": null, "master_enable": false,
                "transport_file": {"data": null, "type": null},
                "transport_params": [{"source_ip": null, "multicast_ip": null,
                    "interface_ip": ip, "destination_port": 5004, "rtp_enabled": true}],
            }));
            let c = Connection::new(staged.clone(), Constraints::rtp_receiver(&[&[at.ip()]]));
            api.add_receiver(*r, c.unwrap(), staged).unwrap();
        }
        // The last number of its address is its group's, so that no two
        // here send the same.
        let last = ip.rsplit('.').next().and_then(|n| n.parse::<u8>().ok());
        let group = format!("239.69.{}.{}", port % 250, last.unwrap_or(1));
        for s in &senders {
            let staged: SenderStaged = typed(json!({
                "receiver_id": null, "master_enable": true,
                "transport_params": [{"source_ip": ip, "destination_ip": group,
                    "source_port": 5004, "destination_port": 5004, "rtp_enabled": true}],
            }));
            let c = Connection::new(staged.clone(), Constraints::rtp_sender(&[&[at.ip()]]));
            api.add_sender(*s, c.unwrap(), staged).unwrap();
        }
        let mock = Mock {
            refuses: kind.refuses,
            sticky: kind.sticky,
            had: std::collections::HashMap::new(),
            at: at.ip(),
            sdp: format!(
                "v=0\r\no=- 1 1 IN IP4 {ip}\r\ns={} Mic\r\nt=0 0\r\nm=audio 5004 RTP/AVP 97\r\n\
                 c=IN IP4 {group}/32\r\na=source-filter: incl IN IP4 {group} {ip}\r\n\
                 a=rtpmap:97 L24/48000/2\r\na=ptime:1\r\n",
                kind.name
            ),
        };
        let node = Node {
            at,
            id: id("node"),
            sender: id("Mic"),
            receivers: ids,
            inner: Arc::new(Mutex::new((api, mock))),
        };
        let answers = node.clone();
        let handler: Handler = Arc::new(move |request, _| {
            let mut both = answers.lock();
            let (api, mock) = &mut *both;
            api.handle(&request.as_api(), tai_now(), mock)
        });
        let mut options = Options::default();
        options.peers = PeerFilter::default();
        options.peers.allow.clone_from(&kind.allow);
        options.max_connections = 64;
        options.max_per_peer = 32;
        let (_, serving) = serve(listener, options, handler);
        tokio::spawn(serving);
        // What is scheduled.
        let timed = node.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let mut both = timed.lock();
                let (api, mock) = &mut *both;
                api.poll(tai_now(), mock);
            }
        });
        node
    }

    /// Somebody else connects its first Receiver to a stream of theirs.
    pub fn is_set_by_another(&self) {
        let path = format!(
            "/x-nmos/connection/v1.1/single/receivers/{}/staged",
            self.receivers[0]
        );
        let body = json!({"sender_id": Uuid::new_v4([9; 16]), "master_enable": true,
            "activation": {"mode": "activate_immediate"},
            "transport_params": [{"multicast_ip": "239.9.9.9", "destination_port": 5006}]});
        let body = body.to_string();
        let mut both = self.lock();
        let (api, mock) = &mut *both;
        let mut request = anyway_control_nmos::api::Request::new("PATCH", &path);
        let host = self.at.to_string();
        (request.body, request.host) = (body.as_bytes(), Some(host.as_str()));
        request.content_type = Some("application/json");
        let answer = api.handle(&request, tai_now(), mock);
        assert_eq!(answer.status, 200);
    }

    /// It answers nothing for so long.
    pub fn holds_up(&self, time: Duration) {
        let node = self.clone();
        std::thread::spawn(move || {
            let _held = node.lock();
            std::thread::sleep(time);
        });
    }

    /// What this Receiver plays now: the Sender, if it is on.
    pub fn plays(&self, receiver: usize) -> Option<Uuid> {
        let both = self.lock();
        let active = both.0.receiver_active(self.receivers[receiver]).unwrap();
        let active = serde_json::to_value(active).unwrap();
        let on = active["master_enable"] == json!(true);
        on.then(|| active["sender_id"].as_str()?.parse().ok())
            .flatten()
    }

    /// Registers it with the Registration API at `registry`, and keeps it
    /// registered, for as long as the runtime lives.
    pub fn register(&self, registry: SocketAddr, net: Arc<dyn Transport>) {
        let one = Registry {
            name: registry.to_string(),
            pri: 0,
        };
        let (_, list) = watch::channel(vec![one]);
        self.register_with(list, net, Arc::default());
    }

    /// Registers it with those of a list that changes, as a program does with
    /// what `browse::ToRegister` finds. `live` is told which one it is
    /// registered with.
    pub fn register_with(
        &self,
        mut list: watch::Receiver<Vec<Registry>>,
        net: Arc<dyn Transport>,
        live: Arc<Mutex<Option<SocketAddr>>>,
    ) {
        let node = self.clone();
        tokio::spawn(async move {
            let (resources, own) = {
                let both = node.lock();
                let r = both.0.resources();
                (r.registrations(), r.node.clone())
            };
            let mut registrar = Registrar::new(own);
            for r in resources {
                registrar.set(r);
            }
            registrar.set_registries(list.borrow_and_update().clone());
            let start = std::time::Instant::now();
            loop {
                if list.has_changed().unwrap_or(false) {
                    registrar.set_registries(list.borrow_and_update().clone());
                }
                for changed in node.lock().0.take_changed() {
                    registrar.set(changed);
                }
                if let Some(call) = registrar.poll(start.elapsed()) {
                    let answer = match At::from_name(&call.registry) {
                        None => Answer::Failed,
                        Some(addr) => {
                            let call = HttpCall {
                                addr,
                                method: call.method,
                                target: call.path,
                                body: call.body,
                                limit: 64 * 1024,
                                timeout: call.timeout,
                            };
                            match net.http(call, Arc::new(|| ())).await {
                                HttpEnd::Answer(head, _) | HttpEnd::TooLarge(head) => {
                                    Answer::Status(head.status)
                                }
                                HttpEnd::Failed(_) => Answer::Failed,
                            }
                        }
                    };
                    registrar.answer(start.elapsed(), answer);
                } else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                for event in registrar.take_events() {
                    eprintln!("{}: {event:?}", node.at);
                }
                let at = registrar.registry().filter(|_| registrar.is_registered());
                *live.lock().unwrap() = at.and_then(|r| Some(At::from_name(&r.name)?.addr));
            }
        });
    }
}
