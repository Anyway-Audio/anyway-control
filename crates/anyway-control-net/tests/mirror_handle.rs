// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(feature = "controller", feature = "device"))]

//! The live mirror's handle over TCP: it refuses what `Mirror::set` refuses,
//! counts failed attempts to connect, and outlives a wake function that
//! panics. (The connect timeout is tested in the crate, with a connect
//! that never ends: on loopback none does.)

mod support;

use anyway_control_client::mirror::{Mirror, MirrorLimits, MirrorState, ValueState};
use anyway_control_client::model::oca_gain::PROP_GAIN;
use anyway_control_client::model::oca_root::PROP_ROLE;
use anyway_control_client::model::oca_worker::PROP_LABEL;
use anyway_control_client::model::PropertyId;
use anyway_control_client::ocp1::Value;
use anyway_control_client::{CloseReason, Error};
use anyway_control_device::controls::Gain;
use anyway_control_device::Device;
use anyway_control_net::controller::{mirror_tcp, MirrorHandle, MirrorOptions};
use anyway_control_net::device::{DeviceHandle, Server};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use support::{amp, amp_info, Rig};
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(30);

async fn soon<T>(what: &str, fut: impl Future<Output = T>) -> T {
    timeout(PATIENCE, fut)
        .await
        .unwrap_or_else(|_| panic!("{what}: no outcome in time"))
}

/// Serves `device` on `addr` of 127.0.0.1 in a task of its own.
async fn serve(device: Device, addr: &str) -> (SocketAddr, DeviceHandle) {
    let (server, handle) = Server::open_to_everyone(device)
        .tcp(addr.parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(async move {
        let _ = server.run().await;
    });
    (addr, handle)
}

async fn until(handle: &MirrorHandle, what: &str, f: impl Fn(&Mirror) -> bool) {
    soon(what, async {
        loop {
            handle.take_changes();
            if handle.read(&f) {
                return;
            }
            handle.changed().await;
        }
    })
    .await;
}

/// Polls `f` every 10 ms until it holds, a while at most.
async fn eventually(what: &str, f: impl Fn() -> bool) {
    soon(what, async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

/// A port nothing listens on, bound then let go, of those an OCP.1 TCP
/// listener may use (AES70-3-2024 8.4.3.1.1), for a server started there
/// later.
fn free_port() -> u16 {
    anyway_control_net::device::DYNAMIC_PORTS
        .rev()
        .find(|&port| std::net::TcpListener::bind(("127.0.0.1", port)).is_ok())
        .expect("a free port in 49152 to 65535")
}

/// A wake function that counts its calls.
fn counter(handle: &MirrorHandle) -> Arc<AtomicUsize> {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    handle.set_waker(move || {
        c.fetch_add(1, Ordering::SeqCst);
    });
    calls
}

/// The handle checks a write as the mirror does: for every refusal the
/// copy can tell, a mirror on a link to the same device answers the same.
#[tokio::test]
async fn handle_refuses_what_the_mirror_refuses() {
    let mut limits = MirrorLimits::default();
    limits.max_value_bytes = 16;
    limits.max_changes = 1;
    let (dev, ch) = amp();
    let mut rig = Rig::new(dev, limits.clone());
    let (dev, _) = amp();
    let (addr, _dev) = serve(dev, "127.0.0.1:0").await;
    let mut options = MirrorOptions::default();
    options.mirror = limits;
    let handle = mirror_tcp(addr.to_string(), options);
    let gain = ch[0].gain.ono();
    let mute = gain + 1;
    let f = |db: f32| Value::F32(db);
    let s = |text: &str| Value::String(text.into());

    // Neither is live yet.
    let before = rig.set(gain, PROP_GAIN, f(-1.0));
    assert_eq!(before, Err(Error::NotLive));
    assert_eq!(handle.set(gain, PROP_GAIN, f(-1.0)), before);

    rig.start();
    rig.pump();
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    let long = "x".repeat(40);
    let refused = [
        (9999, PROP_GAIN, f(-1.0)),
        (gain, PROP_ROLE, s("x")),
        (mute, PropertyId { level: 9, index: 9 }, f(-1.0)),
        (gain, PROP_GAIN, s("loud")),
        (gain, PROP_LABEL, s(&long)),
    ];
    let mut seen = Vec::new();
    for (ono, id, value) in refused {
        let by_mirror = rig.set(ono, id, value.clone());
        let by_handle = handle.set(ono, id, value);
        assert_eq!(by_handle, by_mirror, "#{ono} {id:?}");
        seen.push(by_mirror.unwrap_err());
    }
    assert!(
        matches!(
            seen[..],
            [
                Error::UnknownObject,
                Error::NoSetter,
                Error::NoSetter,
                Error::Encode(_),
                Error::TooLarge
            ]
        ),
        "{seen:?}"
    );
    // One write not yet ended is max_changes (1): another property is Busy,
    // the handle counting the write it has queued.
    assert_eq!(rig.set(gain, PROP_GAIN, f(-2.0)), Ok(()));
    assert_eq!(handle.set(gain, PROP_GAIN, f(-2.0)), Ok(()));
    let by_mirror = rig.set(gain, PROP_LABEL, s("y"));
    assert_eq!(by_mirror, Err(Error::Busy));
    assert_eq!(handle.set(gain, PROP_LABEL, s("y")), by_mirror);
    // The same property again is not another write.
    assert_eq!(rig.set(gain, PROP_GAIN, f(-3.0)), Ok(()));
    assert_eq!(handle.set(gain, PROP_GAIN, f(-3.0)), Ok(()));
    until(&handle, "-3 written", |m| {
        m.object(gain).is_some() && m.writes_in_flight() == 0
    })
    .await;
}

#[tokio::test]
async fn failed_attempts_are_counted_and_woken() {
    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let mut options = MirrorOptions::default();
    options.first_retry_ms = 10;
    options.max_retry_ms = 40;
    let handle = mirror_tcp(addr.clone(), options);
    let wakes = counter(&handle);
    eventually("three failures", || handle.failed_attempts() >= 3).await;
    // Each failure woke, though no change came.
    assert!(wakes.load(Ordering::SeqCst) >= 2);
    assert!(handle.take_changes().is_empty());
    assert_eq!(handle.read(|m| m.state()), MirrorState::Connecting);
    // A device appears on the port: Live, but the count goes back to 0
    // only once the connection has stayed Live for STABLE_LIVE_MS (checked
    // on the task's own timer in its unit tests).
    let (dev, _) = amp();
    let (_, _dev) = serve(dev, &addr).await;
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    assert!(handle.failed_attempts() >= 3);
}

#[tokio::test]
async fn a_panicking_waker_is_dropped_and_the_task_goes_on() {
    let (dev, ch) = amp();
    let (addr, dev_handle) = serve(dev, "127.0.0.1:0").await;
    let gain = ch[0].gain;
    let handle = mirror_tcp(addr.to_string(), MirrorOptions::default());
    // It panics without the panic message (resume_unwind skips the hook).
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    handle.set_waker(move || {
        c.fetch_add(1, Ordering::SeqCst);
        std::panic::resume_unwind(Box::new("waker"));
    });
    handle.watch(gain.ono());
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    // Called once, then dropped.
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let wakes = counter(&handle);
    let set = dev_handle
        .with(move |d| d.with(gain, |g, cx| g.set(cx, -5.0)))
        .await;
    assert_eq!(set, Some(Ok(())));
    until(&handle, "-5 in the copy", |m| {
        m.object(gain.ono())
            .and_then(|e| e.property(PROP_GAIN))
            .is_some_and(|p| p.state == ValueState::Current(Value::F32(-5.0)))
    })
    .await;
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(handle.client().is_some());
}

/// The current value of property `id` of `ono` in the copy is `v`, and
/// no write is on the connection.
fn shows(m: &Mirror, ono: u32, id: PropertyId, v: &Value) -> bool {
    m.writes_in_flight() == 0
        && m.object(ono)
            .and_then(|e| e.property(id))
            .is_some_and(|p| p.state == ValueState::Current(v.clone()))
}

/// A thousand sets of one property before the task's next turn (no await
/// between them) are all taken, merged per property, and the device ends on
/// the last.
#[tokio::test]
async fn many_sets_of_one_property_are_merged() {
    let (dev, ch) = amp();
    let (addr, _dev) = serve(dev, "127.0.0.1:0").await;
    let handle = mirror_tcp(addr.to_string(), MirrorOptions::default());
    let gain = ch[0].gain.ono();
    handle.watch(gain);
    until(&handle, "gain read", |m| {
        m.state() == MirrorState::Live && m.object(gain).is_some_and(|e| e.followed)
    })
    .await;
    for i in 0..1000 {
        let db = -((i % 80) as f32) - 0.5;
        assert_eq!(
            handle.set(gain, PROP_GAIN, Value::F32(db)),
            Ok(()),
            "set {i}"
        );
    }
    let last = Value::F32(-((999 % 80) as f32) - 0.5);
    until(&handle, "the last value", |m| {
        shows(m, gain, PROP_GAIN, &last)
    })
    .await;
}

/// Sets of 300 different properties before the task's next turn are all
/// taken: the handle queues up to `MirrorLimits::max_changes` properties.
#[tokio::test]
async fn sets_of_hundreds_of_properties_are_taken() {
    let mut dev = Device::new(amp_info(), anyway_control_device::Limits::default());
    let root = dev.root();
    let gains: Vec<u32> = (0..300)
        .map(|i| {
            let g = Gain::new("Gain", -80.0..=12.0, 0.0);
            dev.add(root, &format!("G{i}"), g).unwrap().ono()
        })
        .collect();
    let (addr, _dev) = serve(dev, "127.0.0.1:0").await;
    let handle = mirror_tcp(addr.to_string(), MirrorOptions::default());
    handle.watch(gains[299]);
    until(&handle, "live", |m| {
        m.state() == MirrorState::Live && m.object(gains[299]).is_some_and(|e| e.followed)
    })
    .await;
    for &g in &gains {
        assert_eq!(handle.set(g, PROP_GAIN, Value::F32(-2.0)), Ok(()), "#{g}");
    }
    let v = Value::F32(-2.0);
    until(&handle, "the last gain set", |m| {
        shows(m, gains[299], PROP_GAIN, &v)
    })
    .await;
}

/// Without reconnect the task ends at the first loss: the handle says so
/// and refuses a write at once with `TaskEnded`.
#[tokio::test]
async fn a_write_after_the_task_ended_is_refused_at_once() {
    let (dev, ch) = amp();
    let (addr, _dev) = serve(dev, "127.0.0.1:0").await;
    let mut options = MirrorOptions::default();
    options.reconnect = false;
    let handle = mirror_tcp(addr.to_string(), options);
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    assert!(handle.is_running());
    handle.client().unwrap().close();
    eventually("the task ends", || !handle.is_running()).await;
    assert_eq!(handle.last_loss(), Some(CloseReason::Local));
    let gain = ch[0].gain.ono();
    handle.take_changes();
    assert_eq!(
        handle.set(gain, PROP_GAIN, Value::F32(-1.0)),
        Err(Error::TaskEnded)
    );
    assert!(handle.take_changes().is_empty());
}

/// The handle tells why the connection was last lost.
#[tokio::test]
async fn last_loss_gives_the_reason() {
    let (dev, _) = amp();
    let (addr, _dev) = serve(dev, "127.0.0.1:0").await;
    let handle = mirror_tcp(addr.to_string(), MirrorOptions::default());
    until(&handle, "live", |m| m.state() == MirrorState::Live).await;
    assert_eq!(handle.last_loss(), None);
    handle.client().unwrap().close();
    eventually("a loss", || handle.last_loss().is_some()).await;
    assert_eq!(handle.last_loss(), Some(CloseReason::Local));
}
