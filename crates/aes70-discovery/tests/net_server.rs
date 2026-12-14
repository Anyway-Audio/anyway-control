// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `announce_server` against a simulated engine (tests/fake) and a real
//! `aes70_net` server listening on 127.0.0.1 (loopback only; no mDNS
//! socket). Feature `server`.

mod fake;

use std::time::Duration;

use aes70_device::generated::OcaDeviceManager;
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_discovery::net::{announce_server, ServerAnnounceOptions};
use aes70_discovery::Transport;
use aes70_net::device::Server;
use fake::Fake;

async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not within 5 s: {what}");
}

fn names(fake: &Fake) -> Vec<String> {
    fake.active().into_iter().map(|r| r.instance).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn announces_the_bound_listeners_and_follows_the_device_name() {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    info.model = "Virtual Amp".into();
    let device = Device::new(info, Limits::default());
    let (server, handle) = Server::builder(device)
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let port = server.local_addr().port();
    let fake = Fake::two_links();
    let mut options = ServerAnnounceOptions::default();
    options.name_poll = Duration::from_millis(20);
    let announcement = announce_server(&fake, &server, &handle, options);
    // Nothing before the server runs: the name is read in its task.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(fake.active().is_empty());
    let running = tokio::spawn(server.run());

    eventually("announced", || names(&fake) == ["Amp 1"]).await;
    let ad = &fake.active()[0].ad;
    assert_eq!(ad.transport, Transport::Tcp);
    assert_eq!(ad.port, port);
    // Bound to 127.0.0.1: the loopback interface only.
    assert_eq!(ad.interfaces, Some(vec![1]));

    // A controller (or the device itself) renames the device.
    handle
        .with(|d| {
            let m = d.device_manager();
            d.with(m, |m, cx| m.set_device_name(cx, "Desk Amp".into()))
        })
        .await
        .unwrap()
        .unwrap();
    eventually("renamed", || names(&fake) == ["Desk Amp"]).await;
    // An empty name: the model name.
    handle
        .with(|d| {
            let m = d.device_manager();
            d.with(m, |m, cx| m.set_device_name(cx, String::new()))
        })
        .await
        .unwrap()
        .unwrap();
    eventually("model name", || names(&fake) == ["Virtual Amp"]).await;
    assert_eq!(announcement.state().device_name, "");

    drop(announcement);
    eventually("goodbye", || fake.active().is_empty()).await;
    running.abort();
}

/// With feature `server-web`, the web listener is announced too, as
/// `_ocaws._tcp` (feature `server` alone does not bring aes70-net's
/// `web`).
#[cfg(feature = "server-web")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_web_announces_the_web_listener() {
    use aes70_net::web::WebOptions;
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let device = Device::new(info, Limits::default());
    let loopback = "127.0.0.1:0".parse().unwrap();
    let (server, handle) = Server::builder(device)
        .tcp(loopback)
        .web(loopback, WebOptions::new(&[]))
        .start()
        .await
        .unwrap();
    let web_port = server.bound()[1].addr.port();
    let fake = Fake::two_links();
    let announcement = announce_server(&fake, &server, &handle, ServerAnnounceOptions::default());
    let running = tokio::spawn(server.run());
    eventually("both announced", || fake.active().len() == 2).await;
    let ws = fake
        .active()
        .into_iter()
        .find(|r| r.ad.transport == Transport::WebSocket)
        .expect("the web listener announced");
    assert_eq!(ws.ad.port, web_port);
    assert_eq!(ws.instance, "Amp 1");
    drop(announcement);
    running.abort();
}
