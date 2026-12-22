// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! `announce_server` against a simulated engine (tests/fake) and a real
//! `anyway_control_net` server listening on 127.0.0.1 (loopback only; no mDNS
//! socket). Feature `server`.

mod fake;

use std::time::Duration;

use anyway_control_device::generated::OcaDeviceManager;
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_discovery::net::{announce_server, ServerAnnounceOptions};
use anyway_control_discovery::{AnywayKeyError, AnywayKeys, Transport, Txt};
use anyway_control_net::device::Server;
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
    let (server, handle) = Server::open_to_everyone(device)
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
    // The engine has the new name before the announcement's thread
    // publishes its state (it polls after the rename), so wait for both.
    eventually("state follows", || {
        announcement.state().device_name.is_empty()
    })
    .await;

    drop(announcement);
    eventually("goodbye", || fake.active().is_empty()).await;
    running.abort();
}

/// With feature `server-web`, the web listener is announced too, as
/// `_ocaws._tcp` (feature `server` alone does not bring anyway-control-net's
/// `web`).
#[cfg(feature = "server-web")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_web_announces_the_web_listener() {
    use anyway_control_net::web::WebOptions;
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let device = Device::new(info, Limits::default());
    let loopback = "127.0.0.1:0".parse().unwrap();
    let (server, handle) = Server::open_to_everyone(device)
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

/// A private web listener (a page's own, `WebOptions::private`) is not
/// an AES70 transport: it is never announced (AES70-3-2024 8.4.3.4.1 holds
/// announced WebSocket listeners to 80 or 49152 to 65535; a private one
/// may use any port).
#[cfg(feature = "server-web")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_web_listener_is_not_announced() {
    use anyway_control_net::web::WebOptions;
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let device = Device::new(info, Limits::default());
    let loopback = "127.0.0.1:0".parse().unwrap();
    let (server, handle) = Server::open_to_everyone(device)
        .tcp(loopback)
        .web(loopback, WebOptions::new(&[]).private())
        .web(loopback, WebOptions::new(&[]))
        .start()
        .await
        .unwrap();
    assert!(server.bound()[1].private);
    let public_port = server.bound()[2].addr.port();
    let fake = Fake::two_links();
    let announcement = announce_server(&fake, &server, &handle, ServerAnnounceOptions::default());
    let running = tokio::spawn(server.run());
    eventually("TCP and one WebSocket announced", || {
        fake.active().len() == 2
    })
    .await;
    let ws: Vec<_> = fake
        .active()
        .into_iter()
        .filter(|r| r.ad.transport == Transport::WebSocket)
        .collect();
    assert_eq!(ws.len(), 1);
    assert_eq!(ws[0].ad.port, public_port);
    drop(announcement);
    running.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keys_that_do_not_validate_are_said_in_the_state_and_good_ones_announced() {
    let mut info = DeviceInfo::default();
    info.name = "Amp 1".into();
    let device = Device::new(info, Limits::default());
    let (server, handle) = Server::open_to_everyone(device)
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let fake = Fake::two_links();
    let mut options = ServerAnnounceOptions::default();
    options.name_poll = Duration::from_millis(20);
    options.anyway = Some(AnywayKeys::new([0; 16], 0, 0, "not a version"));
    let announcement = announce_server(&fake, &server, &handle, options);
    let running = tokio::spawn(server.run());
    eventually("announced without keys", || names(&fake) == ["Amp 1"]).await;
    eventually("the state says why", || {
        announcement.state().anyway_error == Some(AnywayKeyError::Fw)
    })
    .await;
    assert_eq!(Txt::parse(fake.active()[0].ad.txt.clone()).anyway(), None);
    // A valid set later clears the error and is announced in place.
    let good = AnywayKeys::new([1; 16], 3, 0, "1.0.0");
    announcement.set_anyway(Some(&good)).unwrap();
    eventually("keys announced", || {
        Txt::parse(fake.active()[0].ad.txt.clone()).anyway() == Some(good.clone())
    })
    .await;
    eventually("the error clears", || {
        announcement.state().anyway_error.is_none()
    })
    .await;
    drop(announcement);
    running.abort();
}
