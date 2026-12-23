// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A simulated NMOS Node with an IS-12 endpoint, on loopback: what the
//! AMWA testing tool's IS-12-01 suite is run against with every access
//! (docs/design/nmos-is12.md). Its statuses are made up, so it says
//! nothing about a real device.
//!
//! `cargo run --example ncp_device --features is12-net -- [PORT]`

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyway_control_nmos::api::Request;
use anyway_control_nmos::api::{Api, Applied, Cors, Face, NodeResources, TransportFileAnswer};
use anyway_control_nmos::id::{IdScheme, Uuid};
use anyway_control_nmos::is04::{
    Clock, Device as Is04Device, Endpoint, Endpointed, Format, Interface, MacAddress, Node,
    NodeApi, Protocol, Receiver, ReceiverCaps, ReceiverSubscription, ResourceCore, API_VERSION,
    DEVICE_GENERIC, MEDIA_TYPE_L24, TRANSPORT_RTP,
};
use anyway_control_nmos::is05::{
    NmosError, ReceiverLeg, ReceiverStaged, SenderStaged, TransportFile,
};
use anyway_control_nmos::ncp::monitor::{Observation, Reading};
use anyway_control_nmos::ncp::net::{Ncp, Options, Pieces};
use anyway_control_nmos::ncp::{
    Access, Config, Device, Direction, Host, Monitored, CONTROL_NCP_V1_0, PATH,
};
use anyway_control_nmos::TaiTime;
use anyway_http::head::{encode, Response};
use anyway_http::io::{read_unchecked, write_all};
use serde_json::Map;
use tokio::net::TcpListener;

/// TAI: the system clock and 37 s.
fn tai_now() -> TaiTime {
    let utc = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    TaiTime::from_duration(utc + Duration::from_secs(37))
}

/// Nothing is connected to: the Node API alone is served.
struct NoConnections;

impl Face for NoConnections {
    fn read_transport_file(
        &mut self,
        _: Uuid,
        _: &TransportFile,
    ) -> Result<Vec<ReceiverLeg>, NmosError> {
        Err(NmosError::not_found("no such Receiver"))
    }
    fn activate_sender(
        &mut self,
        _: Uuid,
        _: &SenderStaged,
        _: TaiTime,
    ) -> Result<Applied<SenderStaged>, NmosError> {
        Err(NmosError::not_found("no such Sender"))
    }
    fn activate_receiver(
        &mut self,
        _: Uuid,
        _: &ReceiverStaged,
        _: TaiTime,
    ) -> Result<Applied<ReceiverStaged>, NmosError> {
        Err(NmosError::not_found("no such Receiver"))
    }
    fn sender_transport_file(&self, _: Uuid) -> Option<TransportFileAnswer> {
        None
    }
}

/// Says each label; keeps none past the program's end.
struct Said;

impl Host for Said {
    fn keep_label(&mut self, path: &[String], label: Option<&str>) -> Result<(), String> {
        println!("label of {}: {label:?}", path.join("/"));
        Ok(())
    }
}

fn resources(ids: &IdScheme, port: u16) -> NodeResources {
    let core = |id, label: &str| ResourceCore::new(id, tai_now(), label);
    let host = Ipv4Addr::LOCALHOST.to_string();
    let receiver = |n: u32| Receiver {
        core: core(ids.receiver(n), &format!("Out {n}")),
        device_id: ids.device(),
        transport: TRANSPORT_RTP.into(),
        interface_bindings: vec!["lo".into()],
        subscription: ReceiverSubscription {
            sender_id: None,
            active: false,
        },
        format: Format::Audio,
        caps: ReceiverCaps {
            media_types: Some(vec![MEDIA_TYPE_L24.into()]),
            other: Map::new(),
        },
    };
    NodeResources {
        node: Node {
            core: core(ids.node(), "Simulated"),
            href: format!("http://{host}:{port}/"),
            hostname: None,
            caps: Map::new(),
            api: NodeApi {
                versions: vec![API_VERSION.into()],
                endpoints: vec![Endpoint {
                    host: host.clone(),
                    port,
                    protocol: Protocol::Http,
                    authorization: None,
                }],
            },
            services: Vec::new(),
            clocks: vec![Clock::Internal {
                name: "clk0".into(),
            }],
            interfaces: vec![Interface {
                chassis_id: None,
                port_id: MacAddress([2, 0, 0, 0, 0, 1]),
                name: "lo".into(),
                attached_network_device: None,
            }],
        },
        devices: vec![Is04Device {
            core: core(ids.device(), "Simulated"),
            kind: DEVICE_GENERIC.into(),
            node_id: ids.node(),
            senders: Vec::new(),
            receivers: vec![ids.receiver(1), ids.receiver(3)],
            controls: vec![Endpointed::new(
                CONTROL_NCP_V1_0,
                format!("ws://{host}:{port}{PATH}"),
            )],
        }],
        sources: Vec::new(),
        flows: Vec::new(),
        senders: Vec::new(),
        receivers: vec![receiver(1), receiver(3)],
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let port = std::env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(8012);
    let ids = IdScheme::from_device_id([7; 16]);
    let node = resources(&ids, port);
    let mut device = Device::new(
        Config {
            manufacturer: "Anyway Audio".into(),
            website: Some("https://anyway.audio".into()),
            product: "Simulated device".into(),
            product_key: "ncp_device".into(),
            revision: env!("CARGO_PKG_VERSION").into(),
            serial: ids.node().to_string(),
        },
        "Simulated",
    );
    device.set_state(Some(true), None, Duration::ZERO);
    let monitored: Vec<Monitored> = node
        .receivers
        .iter()
        .map(|r| Monitored {
            id: r.core.id,
            direction: Direction::Receiver,
            label: r.core.label.clone(),
        })
        .collect();
    device.set_monitors(&monitored);
    // A bench: any page may use it, and may set everything.
    let mut options = Options::default();
    options.cors = Cors::Any;
    let ncp = Ncp::new(device, Box::new(Said), options);
    let api = Arc::new(Mutex::new(Api::new(node, Cors::Any)));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    println!("http://127.0.0.1:{port}/x-nmos/node/v1.3/ and ws://127.0.0.1:{port}{PATH}");
    let ticking = ncp.clone();
    tokio::spawn(async move {
        let idle = Observation {
            active: false,
            activation: 0,
            taken: 0,
            alive: 0,
            link: Reading::Healthy,
            connection: Reading::NotUsed,
            synchronization: Reading::NotUsed,
            source: Some("internal".into()),
            stream: Reading::NotUsed,
            lost: Vec::new(),
            late: Vec::new(),
        };
        loop {
            ticking.with_device(|d, now| {
                for m in &monitored {
                    d.observe(m.direction, m.id, &idle, now);
                }
            });
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
    loop {
        let (stream, peer) = listener.accept().await?;
        stream.set_nodelay(true)?;
        let (ncp, api) = (ncp.clone(), api.clone());
        tokio::spawn(async move {
            let mut stream = Pieces::new(stream);
            let mut carry = Vec::new();
            while let Ok(request) = read_unchecked(&mut stream, &mut carry).await {
                if Ncp::is_for(&request.target) {
                    ncp.upgrade(stream, &request, peer.ip(), Access::Administer)
                        .await;
                    return;
                }
                let answer = match api.lock() {
                    Ok(mut a) => {
                        let mut r =
                            Request::new(&request.method, &request.target).with_body(&request.body);
                        r.host = request.host.as_deref();
                        r.origin = request.origin.as_deref();
                        r.content_type = request.content_type.as_deref();
                        r.request_headers = request.request_headers.as_deref();
                        a.handle(&r, tai_now(), &mut NoConnections)
                    }
                    Err(_) => return,
                };
                let bytes = encode(
                    &Response {
                        status: answer.status,
                        headers: answer.headers,
                        body: answer.body,
                        send_body: answer.send_body,
                    },
                    request.close,
                );
                if !write_all(&mut stream, &bytes).await || request.close {
                    return;
                }
            }
        });
    }
}
