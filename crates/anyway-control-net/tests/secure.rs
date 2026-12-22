// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(all(feature = "secure", feature = "device", feature = "controller"))]

//! Secure control end to end over 127.0.0.1: the upgrade from an open
//! device, pairing, roles, removal, the device lock, the strict mode, key
//! changes, and the ways back. A server told not to trust this machine
//! treats the tests' own connections as a stranger's on the network.

use anyway_control_client::model::{
    oca_gain, oca_root, oca_subscription_manager, MethodId, OcaStatus,
};
use anyway_control_client::ocp1::Params;
use anyway_control_client::{Call, Caller, Error, Limits as ClientLimits};
use anyway_control_device::controls::Gain;
use anyway_control_device::{
    Device, DeviceInfo, Grant, Limits, Principal, PrincipalKind, Role as DeviceRole, Via,
};
use anyway_control_net::controller::{connect_stream, connect_tcp, Client};
use anyway_control_net::device::{DeviceHandle, ListenerKind, PeerFilter, Server};
use anyway_control_net::secure::controller::{
    ask_to_pair, connect_known, connect_unverified, show_key_change, SecureError,
};
use anyway_control_net::secure::object::{self as o, ApprovedPeer, PairingRequest, SecurityInfo};
use anyway_control_net::secure::trust::{
    Address, ApproveError, By, Code, DeviceKey, Fingerprint, Peer, PeerBook, Role, Rotation, Use,
};
use anyway_control_net::secure::{ChangeError, Event, Keeper, Memory, Mode, Security};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(20);

fn key() -> DeviceKey {
    struct Sys;
    use anyway_control_net::secure::trust::rand_core::{TryCryptoRng, TryRng};
    impl TryRng for Sys {
        type Error = std::convert::Infallible;
        fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
            Ok(getrandom::u32().unwrap())
        }
        fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
            Ok(getrandom::u64().unwrap())
        }
        fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
            getrandom::fill(dst).unwrap();
            Ok(())
        }
    }
    impl TryCryptoRng for Sys {}
    DeviceKey::generate(&mut Sys)
}

/// A served device with one gain.
struct Rig {
    plain: SocketAddr,
    secure: SocketAddr,
    gain: u32,
    security: Security,
    handle: DeviceHandle,
    events: Arc<Mutex<Vec<Event>>>,
}

fn fresh() -> Security {
    Security::new("Hall rack", key(), Vec::new(), PeerBook::new(), Memory).unwrap()
}

async fn serve(security: Security) -> Rig {
    let events = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&events);
    let security = security.on_event(move |e| log.lock().unwrap().push(e.clone()));
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let gain = dev
        .add(dev.root(), "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
        .unwrap()
        .ono();
    let (server, handle) = Server::builder(dev)
        .tcp((Ipv4Addr::LOCALHOST, 0).into())
        .secure_tcp((Ipv4Addr::LOCALHOST, 0).into())
        .security(security.clone())
        .start()
        .await
        .unwrap();
    let at = |kind| server.bound().iter().find(|b| b.kind == kind).unwrap().addr;
    let (plain, secure) = (at(ListenerKind::Tcp), at(ListenerKind::Tls));
    tokio::spawn(server.run());
    Rig {
        plain,
        secure,
        gain,
        security,
        handle,
        events,
    }
}

/// A device that takes this machine's connections for strangers'.
async fn on_the_network() -> Rig {
    serve(fresh().trust_this_machine(false)).await
}

async fn call<P: Params, R: Params + Send + 'static>(
    c: &Client,
    ono: u32,
    method: MethodId,
    params: &P,
) -> Result<R, Error> {
    let call = Call::new(ono, method, params, |n, b| R::decode_params(n, b));
    timeout(PATIENCE, c.call(call)).await.expect("no answer")
}

fn is_foh(by: &By) -> bool {
    matches!(by, By::Peer { name, .. } if name == "FOH")
}

/// The status a call was refused with.
fn refused<T: std::fmt::Debug>(r: Result<T, Error>) -> OcaStatus {
    match r {
        Err(Error::Status(s)) => s,
        other => panic!("not refused: {other:?}"),
    }
}

async fn set(c: &Client, gain: u32) -> Result<(), Error> {
    call::<_, ()>(c, gain, oca_gain::SET_GAIN, &(-6.0f32,)).await
}

async fn get(c: &Client, gain: u32) -> Result<(f32, f32, f32), Error> {
    call(c, gain, oca_gain::GET_GAIN, &()).await
}

async fn plain(rig: &Rig) -> Client {
    connect_tcp(rig.plain, ClientLimits::default())
        .await
        .unwrap()
}

/// A controller's secure session, with its key whatever it is worth.
async fn tls(rig: &Rig, k: &DeviceKey) -> Client {
    let (stream, _) = connect_unverified(rig.secure, k).await.unwrap();
    connect_stream(stream, ClientLimits::default())
}

/// Pairs `k` with `role`, the digits typed on the device's own machine.
async fn pair(rig: &Rig, k: &DeviceKey, name: &str, role: Role) -> Client {
    let asking = ask_to_pair(rig.secure, k, name, None, ClientLimits::default())
        .await
        .unwrap();
    let typed = asking.code().unwrap().to_string();
    rig.security.approve(&typed.parse().unwrap(), role).unwrap();
    let (pairing, client) = timeout(PATIENCE, asking.answer()).await.unwrap().unwrap();
    assert_eq!(pairing.name(), "Hall rack");
    assert_eq!(pairing.confirm().0, rig.security.fingerprint());
    client
}

async fn is_closed(c: &Client) {
    timeout(PATIENCE, c.closed()).await.expect("still open");
}

// ---- The upgrade ----

/// A server given secure control is as open as before, on every way in,
/// until its owner turns it on: then strangers read, and only read. The
/// sessions open at that moment too.
#[tokio::test]
async fn open_until_the_owner_says_so_and_nobody_is_locked_out() {
    let rig = on_the_network().await;
    assert_eq!(rig.security.mode(), Mode::Open);
    let old = plain(&rig).await;
    set(&old, rig.gain).await.unwrap();
    call::<_, ()>(&old, rig.gain, oca_root::SET_LOCK_NO_WRITE, &())
        .await
        .unwrap();
    let laptop = key();
    let stranger = tls(&rig, &key()).await;
    assert_eq!(refused(set(&stranger, rig.gain).await), OcaStatus::Locked);

    // No admin yet, and this machine has no say here: refused, and still
    // open.
    let r = rig.security.set_mode(Mode::Secure);
    assert!(matches!(r, Err(ChangeError::LastWayIn)), "{r:?}");
    set(&old, rig.gain).await.unwrap();
    // An operator is not enough.
    let paired = pair(&rig, &laptop, "FOH laptop", Role::Operator).await;
    assert!(rig.security.set_mode(Mode::SecureStrict).is_err());
    // Pairing works while open, before anything is closed.
    rig.security
        .set_role(&laptop.fingerprint(), Role::Admin)
        .unwrap();
    rig.security.set_mode(Mode::Secure).unwrap();

    // The stranger's lock went with its rights.
    set(&paired, rig.gain).await.unwrap();
    for c in [
        &old,
        &stranger,
        &plain(&rig).await,
        &tls(&rig, &key()).await,
    ] {
        assert_eq!(refused(set(c, rig.gain).await), OcaStatus::PermissionDenied);
        assert_eq!(get(c, rig.gain).await.unwrap().0, -6.0);
    }
    // And back.
    rig.security.set_mode(Mode::Open).unwrap();
    set(&old, rig.gain).await.unwrap();
}

/// While the device is open everyone may do everything, except settle who
/// will be approved once it is not: a stranger who approved itself then
/// would still be there afterwards.
#[tokio::test]
async fn nobody_approves_themselves_while_it_is_open() {
    let rig = on_the_network().await;
    let k = key();
    let asking = ask_to_pair(rig.secure, &k, "Mallory", None, ClientLimits::default())
        .await
        .unwrap();
    let code = asking.code().unwrap().to_string();
    let operator = pair(&rig, &key(), "Stage", Role::Operator).await;
    for c in [&plain(&rig).await, &tls(&rig, &k).await, &operator] {
        set(c, rig.gain).await.unwrap();
        let mine = (code.clone(), 3u8);
        let r = call::<_, (String,)>(c, o::SECURITY_ONO, o::APPROVE_PAIRING, &mine).await;
        assert_eq!(refused(r), OcaStatus::PermissionDenied);
        for m in [oca_root::SET_LOCK_NO_READ_WRITE, o::GET_PEERS] {
            let r = call::<_, ()>(c, o::SECURITY_ONO, m, &()).await;
            assert_eq!(refused(r), OcaStatus::PermissionDenied);
        }
        let r = call::<_, ()>(c, o::SECURITY_ONO, o::SET_DEVICE_LOCK, &(true,)).await;
        assert_eq!(refused(r), OcaStatus::PermissionDenied);
    }
    assert_eq!(rig.security.peers().len(), 1);
}

/// Another maker's controller, plain AES70 with no idea of any of this,
/// still reads, subscribes and is told, in the secure mode.
#[tokio::test]
async fn another_makers_controller_still_reads_and_meters() {
    let rig = on_the_network().await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let other = plain(&rig).await;
    let mut watch = other
        .subscribe(rig.gain, oca_root::EVENT_PROPERTY_CHANGED)
        .await
        .unwrap();
    set(&admin, rig.gain).await.unwrap();
    timeout(PATIENCE, watch.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // It cannot lock anyone else out.
    assert_eq!(
        refused(call::<_, ()>(&other, 1, oca_root::SET_LOCK_NO_WRITE, &()).await),
        OcaStatus::PermissionDenied
    );
}

/// The loopback way back: this machine is an admin in every mode, unless
/// it was told not to be trusted.
#[tokio::test]
async fn this_machine_is_the_way_back() {
    let rig = serve(fresh()).await;
    for mode in [Mode::Secure, Mode::SecureStrict] {
        rig.security.set_mode(mode).unwrap();
        let c = plain(&rig).await;
        set(&c, rig.gain).await.unwrap();
        call::<_, ()>(&c, o::SECURITY_ONO, o::SET_DEVICE_LOCK, &(true,))
            .await
            .unwrap();
        set(&c, rig.gain).await.unwrap();
    }
    assert_eq!(rig.security.device_lock().unwrap().by, By::ThisMachine);
    rig.security.recover().unwrap();
    assert_eq!(
        (rig.security.mode(), rig.security.device_lock()),
        (Mode::Open, None)
    );
}

/// A server this machine cannot reach by loopback has no loopback way in,
/// and says so before it is too late; nor has one whose own policy keeps
/// loopback read-only.
#[tokio::test]
async fn a_way_in_is_one_that_works() {
    for builder in [
        Server::builder(Device::new(DeviceInfo::default(), Limits::default()))
            .tcp((Ipv4Addr::LOCALHOST, 0).into())
            .peer_filter(PeerFilter::Prefixes(Vec::new())),
        Server::builder(Device::new(DeviceInfo::default(), Limits::default()))
            .tcp((Ipv4Addr::LOCALHOST, 0).into())
            .access_policy(|_| anyway_control_device::Access::ReadOnly),
    ] {
        let security = fresh();
        let (server, _handle) = builder.security(security.clone()).start().await.unwrap();
        assert!(security.has_way_in());
        assert!(matches!(
            security.set_mode(Mode::Secure),
            Err(ChangeError::LastWayIn)
        ));
        // One server each.
        let twice = Server::builder(Device::new(DeviceInfo::default(), Limits::default()))
            .security(security)
            .start()
            .await;
        assert!(twice.is_err());
        drop(server);
    }
    let alone = Server::builder(Device::new(DeviceInfo::default(), Limits::default()))
        .secure_tcp((Ipv4Addr::LOCALHOST, 0).into())
        .start()
        .await;
    assert_eq!(alone.unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

// ---- Pairing and roles ----

#[tokio::test]
async fn roles_hold_over_the_secure_transport() {
    let rig = on_the_network().await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let (viewer_key, operator_key) = (key(), key());
    let viewer = pair(&rig, &viewer_key, "Lobby", Role::Viewer).await;
    let operator = pair(&rig, &operator_key, "Stage", Role::Operator).await;

    assert_eq!(
        refused(set(&viewer, rig.gain).await),
        OcaStatus::PermissionDenied
    );
    set(&operator, rig.gain).await.unwrap();
    let label = MethodId { level: 2, index: 9 };
    let rename = ("Main".to_string(),);
    assert_eq!(
        refused(call::<_, ()>(&operator, rig.gain, label, &rename).await),
        OcaStatus::PermissionDenied
    );
    // Only an admin sees or changes who is approved.
    for m in [o::GET_PEERS, o::GET_REQUESTS] {
        for c in [&viewer, &operator, &plain(&rig).await] {
            let r = call::<_, (Vec<u8>,)>(c, o::SECURITY_ONO, m, &()).await;
            assert_eq!(refused(r), OcaStatus::PermissionDenied);
        }
    }
    let (peers,): (Vec<ApprovedPeer>,) = call(&admin, o::SECURITY_ONO, o::GET_PEERS, &())
        .await
        .unwrap();
    let list: Vec<_> = peers.iter().map(|p| (p.name.as_str(), p.role)).collect();
    assert_eq!(list, [("FOH", 3), ("Lobby", 1), ("Stage", 2)]);

    // The grant names the peer, for the host's history.
    let grants: Vec<Grant> = rig
        .handle
        .with(|d| d.grants().map(|(_, g)| g.clone()).collect())
        .await
        .unwrap();
    let stage = grants
        .iter()
        .find(|g| g.principal.name.as_deref() == Some("Stage"))
        .unwrap();
    assert_eq!(stage.principal.kind, PrincipalKind::Paired);
    assert_eq!(stage.principal.id, Some(operator_key.fingerprint().0));
    assert_eq!(stage.via, Via::Tls);
    // It has a claim to a seat that strangers have not.
    assert!(stage.assigned);

    // A role changed holds in the open session.
    let to = |k: &DeviceKey, role: u8| (k.fingerprint().to_string(), role);
    call::<_, ()>(
        &admin,
        o::SECURITY_ONO,
        o::SET_PEER_ROLE,
        &to(&operator_key, 1),
    )
    .await
    .unwrap();
    assert_eq!(
        refused(set(&operator, rig.gain).await),
        OcaStatus::PermissionDenied
    );
    // The last admin cannot take itself out.
    let own = peers[0].fingerprint.clone();
    assert_eq!(
        refused(
            call::<_, ()>(
                &admin,
                o::SECURITY_ONO,
                o::SET_PEER_ROLE,
                &(own.clone(), 2u8)
            )
            .await
        ),
        OcaStatus::InvalidRequest
    );
    assert_eq!(
        refused(call::<_, ()>(&admin, o::SECURITY_ONO, o::REMOVE_PEER, &(own,)).await),
        OcaStatus::InvalidRequest
    );
}

/// A second controller, approved from one that is approved already.
#[tokio::test]
async fn an_admin_approves_over_aes70() {
    let rig = on_the_network().await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let mut waiting = admin
        .subscribe(o::SECURITY_ONO, oca_root::EVENT_PROPERTY_CHANGED)
        .await
        .unwrap();
    let phone = key();
    let asking = ask_to_pair(rig.secure, &phone, "Phone", None, ClientLimits::default())
        .await
        .unwrap();
    timeout(PATIENCE, waiting.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (requests,): (Vec<PairingRequest>,) = call(&admin, o::SECURITY_ONO, o::GET_REQUESTS, &())
        .await
        .unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].name, "Phone");
    assert_eq!(requests[0].fingerprint, phone.fingerprint().to_string());
    assert!(!requests[0].was_removed);

    let approve = |code: Code| (code.to_string(), 2u8);
    let right = asking.code().unwrap();
    let digits: u32 = right.to_string().replace(' ', "").parse().unwrap();
    let wrong: Code = format!("{:06}", (digits + 1) % 1_000_000).parse().unwrap();
    // The phone cannot approve itself, nor anyone on the network.
    let stranger = tls(&rig, &phone).await;
    for c in [&stranger, &plain(&rig).await] {
        let r = call::<_, (String,)>(c, o::SECURITY_ONO, o::APPROVE_PAIRING, &approve(right)).await;
        assert_eq!(refused(r), OcaStatus::PermissionDenied);
    }
    let r =
        call::<_, (String,)>(&admin, o::SECURITY_ONO, o::APPROVE_PAIRING, &approve(wrong)).await;
    assert_eq!(refused(r), OcaStatus::ParameterOutOfRange);
    let (name,): (String,) = call(&admin, o::SECURITY_ONO, o::APPROVE_PAIRING, &approve(right))
        .await
        .unwrap();
    assert_eq!(name, "Phone");
    let (pairing, client) = timeout(PATIENCE, asking.answer()).await.unwrap().unwrap();
    let _ = pairing.confirm();
    set(&client, rig.gain).await.unwrap();
    let events = rig.events.lock().unwrap().clone();
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::Approved { peer, by } if peer.name == "Phone" && is_foh(by))));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::WrongCode { by, paused: false } if is_foh(by))));
}

/// Asking to pair works over the secure transport only.
#[tokio::test]
async fn no_pairing_in_clear() {
    let rig = on_the_network().await;
    let c = plain(&rig).await;
    for m in [o::REQUEST_PAIRING, o::REVEAL_PAIRING, o::FOLLOW_KEY_CHANGE] {
        let r = call::<_, (Vec<u8>,)>(&c, o::SECURITY_ONO, m, &(vec![1u8, 1],)).await;
        assert_eq!(refused(r), OcaStatus::PermissionDenied);
    }
    let (info,): (SecurityInfo,) = call(&c, o::SECURITY_ONO, o::GET_SECURITY_INFO, &())
        .await
        .unwrap();
    assert_eq!(info.mode, 0);
    assert_eq!(info.port, rig.secure.port());
    assert_eq!(info.fingerprint, rig.security.fingerprint().to_string());
    assert!(!info.has_admin);
}

/// Someone in the middle: a relay that ends the secure transport on both
/// sides with a key of its own. The digits it gets from the device are not
/// the ones the phone shows, and typing the phone's approves nobody.
#[tokio::test]
async fn a_relay_in_the_middle_gets_nothing() {
    let rig = on_the_network().await;
    // The phone's side ends at the attacker's own device.
    let attacker = serve(fresh().trust_this_machine(false)).await;
    let phone = ask_to_pair(
        attacker.secure,
        &key(),
        "Phone",
        None,
        ClientLimits::default(),
    )
    .await
    .unwrap();
    // The attacker asks the real device under the phone's name.
    let relay = ask_to_pair(rig.secure, &key(), "Phone", None, ClientLimits::default())
        .await
        .unwrap();
    assert_ne!(phone.code(), relay.code(), "one in a million");
    let r = rig.security.approve(&phone.code().unwrap(), Role::Admin);
    assert!(matches!(
        r,
        Err(ChangeError::Code(ApproveError::Wrong { left: 2 }))
    ));
    assert!(rig.security.peers().is_empty());
    // Asking again and again runs into the limit.
    let mut asked = 1;
    loop {
        match ask_to_pair(rig.secure, &key(), "Phone", None, ClientLimits::default()).await {
            Ok(_) => asked += 1,
            Err(SecureError::Device(Error::Status(OcaStatus::Busy))) => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert!(asked <= 6, "{asked}");
}

#[tokio::test]
async fn a_pairing_line_names_the_device() {
    let rig = on_the_network().await;
    let at = vec![Address::Ip(rig.secure.ip(), rig.secure.port())];
    let (id, line) = rig.security.open_line(at.clone(), 60_000).unwrap();
    // Another device at the address: nothing is asked of it.
    let elsewhere = serve(fresh()).await;
    let r = ask_to_pair(
        elsewhere.secure,
        &key(),
        "x",
        Some(&line),
        ClientLimits::default(),
    )
    .await;
    assert!(matches!(r, Err(SecureError::Pairing(_))));
    let asking = ask_to_pair(
        rig.secure,
        &key(),
        "x",
        Some(&line),
        ClientLimits::default(),
    )
    .await
    .unwrap();
    rig.security
        .approve(&asking.code().unwrap(), Role::Viewer)
        .unwrap();
    assert!(!rig.security.close_line(id), "used up");
    let r = ask_to_pair(
        rig.secure,
        &key(),
        "x",
        Some(&line),
        ClientLimits::default(),
    )
    .await;
    assert!(matches!(
        r,
        Err(SecureError::Device(Error::Status(
            OcaStatus::PermissionDenied
        )))
    ));
}

// ---- Removal ----

/// The lost laptop: removed from another controller, its session ends at
/// once, and it comes back as a stranger.
#[tokio::test]
async fn a_removed_controller_is_out_at_once() {
    let rig = on_the_network().await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    let lost = key();
    let laptop = pair(&rig, &lost, "Lost laptop", Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    set(&laptop, rig.gain).await.unwrap();
    call::<_, ()>(
        &admin,
        o::SECURITY_ONO,
        o::REMOVE_PEER,
        &(lost.fingerprint().to_string(),),
    )
    .await
    .unwrap();
    is_closed(&laptop).await;
    let back = tls(&rig, &lost).await;
    assert_eq!(
        refused(set(&back, rig.gain).await),
        OcaStatus::PermissionDenied
    );
    // Asking again is possible, and flagged.
    let _asking = ask_to_pair(
        rig.secure,
        &lost,
        "FOH laptop 2",
        None,
        ClientLimits::default(),
    )
    .await
    .unwrap();
    let (requests,): (Vec<PairingRequest>,) = call(&admin, o::SECURITY_ONO, o::GET_REQUESTS, &())
        .await
        .unwrap();
    assert!(requests[0].was_removed);
}

// ---- The locks ----

#[tokio::test]
async fn the_device_lock_stops_operators_not_admins() {
    let rig = on_the_network().await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    let operator = pair(&rig, &key(), "Stage", Role::Operator).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let lock = |on: bool| (on,);
    assert_eq!(
        refused(call::<_, ()>(&operator, o::SECURITY_ONO, o::SET_DEVICE_LOCK, &lock(true)).await),
        OcaStatus::PermissionDenied
    );
    call::<_, ()>(&admin, o::SECURITY_ONO, o::SET_DEVICE_LOCK, &lock(true))
        .await
        .unwrap();
    assert_eq!(refused(set(&operator, rig.gain).await), OcaStatus::Locked);
    get(&operator, rig.gain).await.unwrap();
    set(&admin, rig.gain).await.unwrap();
    // A stranger learns that it may not, not that it is locked.
    let stranger = plain(&rig).await;
    assert_eq!(
        refused(set(&stranger, rig.gain).await),
        OcaStatus::PermissionDenied
    );
    let (info,): (SecurityInfo,) = call(&stranger, o::SECURITY_ONO, o::GET_SECURITY_INFO, &())
        .await
        .unwrap();
    assert_eq!((info.locked, info.locked_by_kind), (true, 2));
    call::<_, ()>(&admin, o::SECURITY_ONO, o::SET_DEVICE_LOCK, &lock(false))
        .await
        .unwrap();
    set(&operator, rig.gain).await.unwrap();
}

/// BACKLOG B25: an operator's AES70 lock left behind is an admin's to
/// break.
#[tokio::test]
async fn an_admin_breaks_a_lock_left_behind() {
    let rig = on_the_network().await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    let operator = pair(&rig, &key(), "Stage", Role::Operator).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let root = 100;
    assert_eq!(
        refused(call::<_, ()>(&operator, root, oca_root::SET_LOCK_NO_READ_WRITE, &()).await),
        OcaStatus::PermissionDenied
    );
    call::<_, ()>(&operator, rig.gain, oca_root::SET_LOCK_NO_READ_WRITE, &())
        .await
        .unwrap();
    assert_eq!(refused(set(&admin, rig.gain).await), OcaStatus::Locked);
    assert_eq!(
        refused(call::<_, ()>(&operator, o::SECURITY_ONO, o::BREAK_LOCK, &(rig.gain,)).await),
        OcaStatus::PermissionDenied
    );
    call::<_, ()>(&admin, o::SECURITY_ONO, o::BREAK_LOCK, &(rig.gain,))
        .await
        .unwrap();
    set(&admin, rig.gain).await.unwrap();
}

// ---- The strict mode, and what the host hands over ----

#[tokio::test]
async fn strict_shows_strangers_nothing_but_the_pairing() {
    let rig = on_the_network().await;
    let watcher = plain(&rig).await;
    let k = key();
    let admin = pair(&rig, &k, "FOH", Role::Admin).await;
    rig.security.set_mode(Mode::SecureStrict).unwrap();
    // Plain: closed at once, open sessions too, with no byte sent.
    is_closed(&watcher).await;
    let mut raw = TcpStream::connect(rig.plain).await.unwrap();
    let _ = raw.write_all(&[0x3b]).await;
    let n = timeout(PATIENCE, raw.read(&mut [0; 8])).await.unwrap();
    assert!(!matches!(n, Ok(1..)), "{n:?}");
    set(&admin, rig.gain).await.unwrap();
    // Secure, unknown: it reads nothing but the way to ask.
    let phone = key();
    let stranger = tls(&rig, &phone).await;
    assert_eq!(
        refused(get(&stranger, rig.gain).await),
        OcaStatus::PermissionDenied
    );
    let (_,): (SecurityInfo,) = call(&stranger, o::SECURITY_ONO, o::GET_SECURITY_INFO, &())
        .await
        .unwrap();
    let paired = pair(&rig, &phone, "Phone", Role::Viewer).await;
    get(&paired, rig.gain).await.unwrap();
}

/// A stream the host hands over without saying whose it is gets what a
/// stranger gets, so a forgotten side door is not one.
#[tokio::test]
async fn handed_over_streams_are_strangers_unless_vouched_for() {
    let rig = on_the_network().await;
    let _admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let (ours, theirs) = tokio::io::duplex(4096);
    assert!(rig.handle.accept_stream(theirs).await);
    let c = connect_stream(ours, ClientLimits::default());
    assert_eq!(
        refused(set(&c, rig.gain).await),
        OcaStatus::PermissionDenied
    );
    let (ours, theirs) = tokio::io::duplex(4096);
    let own = Grant::new(Principal::local(), DeviceRole::Admin, Via::Local);
    assert!(rig.handle.accept_stream_as(theirs, own).await);
    let c = connect_stream(ours, ClientLimits::default());
    set(&c, rig.gain).await.unwrap();
}

// ---- The transport ----

/// What is on the wire is TLS 1.3 and never OCP.1; a peer with no
/// certificate, one that speaks plain OCP.1, and garbage get nothing; a
/// handful of connections that say nothing do not keep a good one out.
#[tokio::test]
async fn the_wire_is_tls_and_the_listener_is_bounded() {
    let rig = on_the_network().await;
    // A relay that records.
    let relay = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let at = relay.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (log, to) = (Arc::clone(&seen), rig.secure);
    tokio::spawn(async move {
        let (mut a, _) = relay.accept().await.unwrap();
        let mut b = TcpStream::connect(to).await.unwrap();
        let (mut x, mut y) = ([0; 4096], [0; 4096]);
        loop {
            tokio::select! {
                n = a.read(&mut x) => {
                    let Ok(n @ 1..) = n else { break };
                    log.lock().unwrap().extend_from_slice(&x[..n]);
                    b.write_all(&x[..n]).await.unwrap();
                }
                n = b.read(&mut y) => {
                    let Ok(n @ 1..) = n else { break };
                    log.lock().unwrap().extend_from_slice(&y[..n]);
                    a.write_all(&y[..n]).await.unwrap();
                }
            }
        }
    });
    let (stream, _) = connect_unverified(at, &key()).await.unwrap();
    let c = connect_stream(stream, ClientLimits::default());
    let name = "a name that would show on the wire".to_string();
    let label = MethodId { level: 2, index: 9 };
    call::<_, ()>(&c, rig.gain, label, &(name.clone(),))
        .await
        .unwrap();
    {
        let bytes = seen.lock().unwrap();
        assert!(bytes.len() > 500);
        assert!(!bytes.windows(name.len()).any(|w| w == name.as_bytes()));
        // The certificate of neither end is in clear either (TLS 1.3).
        assert!(!bytes.windows(8).any(|w| w == b"\x0c\x06anyway"));
    }

    for junk in [
        &b"\x3b\x00\x01\x00\x00\x00\x09\x04"[..],
        &[0xff; 600],
        b"GET / HTTP/1.1\r\n\r\n",
    ] {
        let mut s = TcpStream::connect(rig.secure).await.unwrap();
        s.write_all(junk).await.unwrap();
        let mut answer = Vec::new();
        // Closed, with at most a TLS alert.
        let _ = timeout(PATIENCE, s.read_to_end(&mut answer)).await.unwrap();
        assert!(answer.len() < 32, "{answer:?}");
    }
    let mut quiet = Vec::new();
    for _ in 0..3 {
        quiet.push(TcpStream::connect(rig.secure).await.unwrap());
    }
    get(&tls(&rig, &key()).await, rig.gain).await.unwrap();
    // Past an address's share the newcomer is dropped, not the server.
    for _ in 0..50 {
        quiet.push(TcpStream::connect(rig.secure).await.unwrap());
    }
    get(&c, rig.gain).await.unwrap();
    drop(quiet);
    let mut tries = 0;
    while connect_unverified(rig.secure, &key()).await.is_err() {
        tries += 1;
        assert!(tries < 100);
        sleep(Duration::from_millis(50)).await;
    }
}

// ---- Keys that change ----

fn known(device: Fingerprint) -> PeerBook {
    let mut book = PeerBook::new();
    book.approve(Peer::new(
        device,
        "Hall rack",
        Use::Device {},
        0,
        By::ThisMachine,
    ))
    .unwrap();
    book
}

#[tokio::test]
async fn a_device_that_changed_its_key_is_followed_and_an_impostor_is_not() {
    let rig = on_the_network().await;
    let k = key();
    let first = rig.security.fingerprint();
    drop(pair(&rig, &k, "FOH", Role::Admin).await);
    let mut book = known(first);
    let limits = ClientLimits::default;
    connect_known(rig.secure, &k, &mut book, &first, limits())
        .await
        .unwrap();
    rig.security.rotate_key().unwrap();
    let now = rig.security.rotate_key().unwrap();
    assert_ne!(now, first);
    let c = connect_known(rig.secure, &k, &mut book, &first, limits())
        .await
        .unwrap();
    set(&c, rig.gain).await.unwrap();
    assert_eq!(book.get(&now).unwrap().was.len(), 2);
    connect_known(rig.secure, &k, &mut book, &now, limits())
        .await
        .unwrap();

    // Another device, and this one after it started over.
    let impostor = serve(fresh()).await;
    let r = connect_known(impostor.secure, &k, &mut book, &now, limits()).await;
    assert!(matches!(r, Err(SecureError::IdentityChanged { .. })));
    rig.security.start_over().unwrap();
    is_closed(&c).await;
    let before = book.clone();
    let r = connect_known(rig.secure, &k, &mut book, &now, limits()).await;
    assert!(matches!(r, Err(SecureError::IdentityChanged { .. })));
    assert_eq!(book, before);
    assert!(rig.security.peers().is_empty());
}

#[tokio::test]
async fn a_controller_that_changed_its_key_keeps_its_role() {
    let rig = on_the_network().await;
    let _admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    let (old, new) = (key(), key());
    drop(pair(&rig, &old, "Stage", Role::Operator).await);
    rig.security.set_mode(Mode::Secure).unwrap();
    let chain = [Rotation::sign(&old, &new)];
    let c = tls(&rig, &new).await;
    assert_eq!(
        refused(set(&c, rig.gain).await),
        OcaStatus::PermissionDenied
    );
    // Shown by someone else, it does nothing.
    let thief = tls(&rig, &key()).await;
    assert!(show_key_change(&thief, &chain).await.is_err());
    show_key_change(&c, &chain).await.unwrap();
    set(&c, rig.gain).await.unwrap();
    let was = tls(&rig, &old).await;
    assert_eq!(
        refused(set(&was, rig.gain).await),
        OcaStatus::PermissionDenied
    );
}

// ---- What is kept ----

/// A folder of its own for one test, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let at = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "secure-{name}-{}-{}",
            std::process::id(),
            getrandom::u32().unwrap()
        ));
        Dir(at)
    }
    fn open(&self) -> io::Result<Security> {
        Security::open_folder("Hall rack", &self.0)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn a_restart_keeps_everything() {
    let dir = Dir::new("restart");
    let k = key();
    let device = {
        let rig = serve(dir.open().unwrap().trust_this_machine(false)).await;
        assert_eq!(
            (rig.security.mode(), rig.security.fault()),
            (Mode::Open, None)
        );
        pair(&rig, &k, "FOH", Role::Admin).await;
        rig.security.rotate_key().unwrap();
        rig.security.set_mode(Mode::Secure).unwrap();
        rig.security.set_device_lock(true).unwrap();
        rig.security.fingerprint()
    };
    // Where it was seen, so that its place is kept after a restart.
    let kept = std::fs::read_to_string(dir.0.join("trust.json")).unwrap();
    assert!(kept.contains(r#""last_address": "127.0.0.1""#), "{kept}");
    let rig = serve(dir.open().unwrap().trust_this_machine(false)).await;
    assert_eq!(rig.security.fingerprint(), device);
    assert_eq!(rig.security.mode(), Mode::Secure);
    assert!(rig.security.device_lock().is_some() && rig.security.fault().is_none());
    set(&tls(&rig, &k).await, rig.gain).await.unwrap();
    assert!(set(&plain(&rig).await, rig.gain).await.is_err());
    // The chain is kept too.
    let chain: (Vec<u8>,) = call(&plain(&rig).await, o::SECURITY_ONO, o::GET_KEY_CHANGES, &())
        .await
        .unwrap();
    assert_eq!(
        Rotation::decode_chain(&chain.0).unwrap()[0].new_key(),
        device
    );
}

/// A store that does not read, or is gone, never opens the device; its own
/// machine still has it.
#[tokio::test]
async fn a_damaged_store_fails_closed_with_a_way_back() {
    let dir = Dir::new("damaged");
    let first = dir.open().unwrap().fingerprint();
    let book = dir.0.join("trust.json");
    let spoil: [&dyn Fn(); 3] = [
        &|| std::fs::write(&book, b"{\"anyway_trust\": 1, \"mode\": \"open\"").unwrap(),
        &|| std::fs::write(&book, b"{\"anyway_trust\": 99}").unwrap(),
        &|| std::fs::remove_file(&book).unwrap(),
    ];
    for spoil in spoil {
        spoil();
        let rig = serve(dir.open().unwrap()).await;
        assert_eq!(rig.security.mode(), Mode::Secure);
        assert!(rig.security.fault().is_some());
        assert_eq!(rig.security.fingerprint(), first);
        set(&plain(&rig).await, rig.gain).await.unwrap();
        rig.security.recover().unwrap();
        assert_eq!(dir.open().unwrap().mode(), Mode::Open);
    }
    // Behind a proxy it comes up with no way in but the host's own
    // command, which works.
    std::fs::write(&book, b"").unwrap();
    let rig = serve(dir.open().unwrap().trust_this_machine(false)).await;
    assert!(!rig.security.has_way_in());
    assert!(set(&plain(&rig).await, rig.gain).await.is_err());
    rig.security.recover().unwrap();
    set(&plain(&rig).await, rig.gain).await.unwrap();
}

#[cfg(unix)]
#[test]
fn files_others_can_read_are_refused() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = Dir::new("modes");
    drop(dir.open().unwrap());
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir.0), 0o700);
    for f in ["device.key", "trust.json"] {
        let p = dir.0.join(f);
        assert_eq!(mode(&p), 0o600, "{f}");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let e = dir.open().unwrap_err().to_string();
        assert!(e.contains("chmod 600"), "{e}");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let p = dir.0.join("device.key");
    std::fs::rename(&p, dir.0.join("elsewhere")).unwrap();
    symlink(dir.0.join("elsewhere"), &p).unwrap();
    assert!(dir.open().is_err());
}

/// A change that cannot be saved is not made: nothing holds now that a
/// restart would undo.
#[tokio::test]
async fn what_is_not_saved_is_not_changed() {
    struct Failing(Arc<AtomicBool>);
    impl Failing {
        fn answer(&self) -> io::Result<()> {
            if self.0.load(Ordering::Relaxed) {
                return Err(io::Error::other("disk full"));
            }
            Ok(())
        }
    }
    impl Keeper for Failing {
        fn save_book(&mut self, _: &str) -> io::Result<()> {
            self.answer()
        }
        fn save_key(&mut self, _: &DeviceKey, _: &[Rotation]) -> io::Result<()> {
            self.answer()
        }
    }
    let full = Arc::new(AtomicBool::new(false));
    let keeper = Failing(Arc::clone(&full));
    let security = Security::new("Hall rack", key(), Vec::new(), PeerBook::new(), keeper).unwrap();
    let rig = serve(security.trust_this_machine(false)).await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    rig.security.set_mode(Mode::Secure).unwrap();
    let k = key();
    let asking = ask_to_pair(rig.secure, &k, "Phone", None, ClientLimits::default())
        .await
        .unwrap();
    full.store(true, Ordering::Relaxed);
    let was = rig.security.fingerprint();
    assert!(matches!(
        rig.security.approve(&asking.code().unwrap(), Role::Admin),
        Err(ChangeError::Save(_))
    ));
    assert!(matches!(
        timeout(PATIENCE, asking.answer()).await.unwrap(),
        Err(SecureError::Pairing(_))
    ));
    assert!(rig.security.set_mode(Mode::Open).is_err() && rig.security.rotate_key().is_err());
    assert_eq!(
        refused(call::<_, ()>(&admin, o::SECURITY_ONO, o::SET_DEVICE_LOCK, &(true,)).await),
        OcaStatus::ProcessingFailed
    );
    assert_eq!(
        (rig.security.mode(), rig.security.fingerprint()),
        (Mode::Secure, was)
    );
    assert_eq!(rig.security.peers().len(), 1);
}

/// The object is the one in the register of numbers
/// (`anyway-control-face`), read here as its file: this crate does not
/// depend on that one.
#[test]
fn the_object_is_in_the_register() {
    let register = include_str!("../../anyway-control-face/numbers.json");
    assert_eq!(o::ANYWAY_SECURITY.class_id, &[1, 2, 65535, 0, 0, 6]);
    assert!(register.contains("\"AnywaySecurity\": 6"));
    let object = format!("\"{}\": {}", o::SECURITY_ROLE, o::SECURITY_ONO);
    assert!(register.contains(&object), "{object}");
    let table = include_str!("../../anyway-control-face/NUMBERS.md");
    for m in o::ANYWAY_SECURITY.methods {
        let row = format!("| m 3.{} | {}", m.id.index, m.name);
        assert!(table.contains(&row), "{row}");
    }
}

/// A page of another host, opened in a browser on the device's own machine
/// (it points its own name at 127.0.0.1), comes over loopback and is still
/// a stranger's; the machine's own page is not.
#[cfg(all(feature = "web", feature = "websocket"))]
#[tokio::test]
async fn a_foreign_page_over_loopback_is_a_stranger() {
    use anyway_control_net::web::WebOptions;
    use tokio_tungstenite::tungstenite::handshake::client::generate_key;
    let dev = Device::new(DeviceInfo::default(), Limits::default());
    let security = fresh();
    let (server, handle) = Server::builder(dev)
        .web((Ipv4Addr::LOCALHOST, 0).into(), WebOptions::default())
        .security(security.clone())
        .start()
        .await
        .unwrap();
    let at = server.local_addr();
    tokio::spawn(server.run());
    security.set_mode(Mode::Secure).unwrap();
    let mut roles = Vec::new();
    for host in ["evil.local", "127.0.0.1", "localhost"] {
        let host = format!("{host}:{}", at.port());
        let mut s = TcpStream::connect(at).await.unwrap();
        let head = format!(
            "GET / HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {}\r\n\
             Sec-WebSocket-Protocol: AES70-OCP.1\r\n\r\n",
            generate_key()
        );
        s.write_all(head.as_bytes()).await.unwrap();
        let mut answer = [0; 12];
        timeout(PATIENCE, s.read_exact(&mut answer))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&answer, b"HTTP/1.1 101", "{host}");
        let role = handle
            .with(|d| d.grants().map(|(_, g)| g.role).collect::<Vec<_>>())
            .await
            .unwrap();
        roles.push(role);
        drop(s);
        while handle.with(|d| d.sessions_open()).await.unwrap() > 0 {
            sleep(Duration::from_millis(10)).await;
        }
    }
    let (viewer, admin) = (vec![DeviceRole::Viewer], vec![DeviceRole::Admin]);
    assert_eq!(roles, [viewer, admin.clone(), admin]);
}

/// The managers and the root block, as a face built with
/// `lock_everything` leaves them: lockable.
const EVERYONES: [u32; 3] = [1, 4, 100];

/// One session on the network cannot silence the device for every
/// controller, in any mode; an approved admin can, and it ends with its
/// role.
#[tokio::test]
async fn a_stranger_cannot_silence_the_device() {
    const SILENCE: MethodId = oca_subscription_manager::DISABLE_NOTIFICATIONS;
    let rig = on_the_network().await;
    let k = key();
    let admin = pair(&rig, &k, "FOH", Role::Admin).await;
    let other = pair(&rig, &key(), "Second", Role::Admin).await;
    let operator = pair(&rig, &key(), "Stage", Role::Operator).await;
    let mut watch = other
        .subscribe(rig.gain, oca_root::EVENT_PROPERTY_CHANGED)
        .await
        .unwrap();
    // A new value each time: an unchanged one is not told.
    let change = |c: Client, to: f32| {
        let gain = rig.gain;
        async move {
            call::<_, ()>(&c, gain, oca_gain::SET_GAIN, &(to,))
                .await
                .unwrap()
        }
    };
    for (mode, to) in [(Mode::Open, -1.0), (Mode::Secure, -2.0)] {
        rig.security.set_mode(mode).unwrap();
        for c in [&plain(&rig).await, &tls(&rig, &key()).await, &operator] {
            let r = call::<_, ()>(c, 4, SILENCE, &()).await;
            assert_eq!(refused(r), OcaStatus::PermissionDenied, "{mode:?}");
        }
        // The others still hear.
        change(admin.clone(), to).await;
        timeout(PATIENCE, watch.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    call::<_, ()>(&admin, 4, SILENCE, &()).await.unwrap();
    change(admin.clone(), -3.0).await;
    let quiet = timeout(Duration::from_millis(300), watch.next()).await;
    assert!(quiet.is_err(), "an admin may");
    rig.security.remove(&k.fingerprint()).unwrap();
    is_closed(&admin).await;
    change(other.clone(), -4.0).await;
    timeout(PATIENCE, watch.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// One session on the network cannot lock everyone out, in any mode; an
/// approved admin can lock the whole device, this machine's sessions
/// included, and the device's own program breaks it.
#[tokio::test]
async fn a_stranger_cannot_lock_everyone_out_and_the_machine_breaks_such_a_lock() {
    let rig = on_the_network().await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    let second = pair(&rig, &key(), "Second", Role::Admin).await;
    let operator = pair(&rig, &key(), "Stage", Role::Operator).await;
    let locks = [
        oca_root::SET_LOCK_NO_WRITE,
        oca_root::SET_LOCK_NO_READ_WRITE,
    ];
    for mode in [Mode::Open, Mode::Secure] {
        rig.security.set_mode(mode).unwrap();
        for c in [&plain(&rig).await, &tls(&rig, &key()).await, &operator] {
            for ono in EVERYONES {
                for lock in locks {
                    let r = call::<_, ()>(c, ono, lock, &()).await;
                    assert_eq!(refused(r), OcaStatus::PermissionDenied, "{mode:?} {ono}");
                    // A second session still reads.
                    get(&second, rig.gain).await.unwrap();
                }
            }
        }
    }
    let everything = oca_root::SET_LOCK_NO_READ_WRITE;
    call::<_, ()>(&admin, 1, everything, &()).await.unwrap();
    // Reads, and the object that breaks locks, are locked with the rest.
    assert_eq!(refused(get(&second, rig.gain).await), OcaStatus::Locked);
    let r = call::<_, ()>(&second, o::SECURITY_ONO, o::BREAK_LOCK, &(1u32,)).await;
    assert_eq!(refused(r), OcaStatus::Locked);
    // Only its holder unlocks it over AES70, not even another admin.
    let r = call::<_, ()>(&second, 1, oca_root::UNLOCK, &()).await;
    assert_eq!(refused(r), OcaStatus::Locked);
    rig.security.break_lock(1);
    set(&second, rig.gain).await.unwrap();

    for ono in EVERYONES {
        call::<_, ()>(&admin, ono, everything, &()).await.unwrap();
    }
    rig.security.recover().unwrap();
    set(&second, rig.gain).await.unwrap();
    for ono in EVERYONES {
        call::<_, ()>(&second, ono, everything, &()).await.unwrap();
    }
}

/// Coming from this machine is not an approval: a loopback session is an
/// admin of the device, and still may not lock or silence it for everyone.
/// An approved admin's lock keeps it out until the program breaks it.
#[tokio::test]
async fn this_machine_by_label_alone_locks_nobody_out() {
    let rig = serve(fresh()).await;
    let admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    let everything = oca_root::SET_LOCK_NO_READ_WRITE;
    let here = plain(&rig).await;
    for mode in [Mode::Open, Mode::Secure] {
        rig.security.set_mode(mode).unwrap();
        for ono in EVERYONES {
            let r = call::<_, ()>(&here, ono, everything, &()).await;
            assert_eq!(refused(r), OcaStatus::PermissionDenied, "{mode:?} {ono}");
        }
        let silence = oca_subscription_manager::DISABLE_NOTIFICATIONS;
        let r = call::<_, ()>(&here, 4, silence, &()).await;
        assert_eq!(refused(r), OcaStatus::PermissionDenied);
        set(&here, rig.gain).await.unwrap();
    }
    call::<_, ()>(&admin, 1, everything, &()).await.unwrap();
    assert_eq!(refused(get(&here, rig.gain).await), OcaStatus::Locked);
    rig.security.break_locks();
    get(&here, rig.gain).await.unwrap();
}

// ---- What the security review found ----

/// F1: key changes are for approved controllers. A stranger's cost the
/// device nothing and are taken a few times a session at most.
#[tokio::test]
async fn a_strangers_key_changes_cost_nothing() {
    let rig = on_the_network().await;
    let keys: Vec<DeviceKey> = (0..9).map(|_| key()).collect();
    let chain: Vec<u8> = keys
        .windows(2)
        .flat_map(|w| Rotation::sign(&w[0], &w[1]).encode())
        .collect();
    let stranger = tls(&rig, &keys[8]).await;
    let mut answers = Vec::new();
    for _ in 0..10 {
        let shown = (chain.clone(),);
        let r = call::<_, ()>(&stranger, o::SECURITY_ONO, o::FOLLOW_KEY_CHANGE, &shown);
        answers.push(refused(r.await));
    }
    assert_eq!(answers[0], OcaStatus::PermissionDenied);
    assert_eq!(answers[9], OcaStatus::Busy, "{answers:?}");
}

/// F8: a controller that calls itself "this computer" is on record as the
/// controller it is, in the store, the events and what others are told.
#[tokio::test]
async fn a_name_does_not_pass_for_this_machine() {
    let rig = on_the_network().await;
    let k = key();
    let admin = pair(&rig, &k, "this computer", Role::Admin).await;
    call::<_, ()>(&admin, o::SECURITY_ONO, o::SET_DEVICE_LOCK, &(true,))
        .await
        .unwrap();
    let by = rig.security.device_lock().unwrap().by;
    assert!(matches!(&by, By::Peer { key, .. } if *key == k.fingerprint()));
    let (info,): (SecurityInfo,) = call(&admin, o::SECURITY_ONO, o::GET_SECURITY_INFO, &())
        .await
        .unwrap();
    assert_eq!(info.locked_by_kind, 2);
    assert_ne!(info.locked_by, By::ThisMachine.to_string());
    let (peers,): (Vec<ApprovedPeer>,) = call(&admin, o::SECURITY_ONO, o::GET_PEERS, &())
        .await
        .unwrap();
    assert_eq!(peers[0].added_by_kind, 1);
    let events = rig.events.lock().unwrap().clone();
    let locked = |e: &Event| matches!(e, Event::Lock { on: true, by: b } if *b == by);
    assert!(events.iter().any(locked));
}

/// F6: a store that does not open stops the server, before it binds
/// anything.
#[cfg(unix)]
#[tokio::test]
async fn no_store_no_server() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("refuses");
    drop(dir.open().unwrap());
    let key = dir.0.join("device.key");
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    let started = Server::builder(Device::new(DeviceInfo::default(), Limits::default()))
        .tcp((Ipv4Addr::LOCALHOST, 0).into())
        .security(dir.open())
        .start()
        .await;
    let e = started.unwrap_err().to_string();
    assert!(e.contains("chmod 600"), "{e}");
}

/// F5: a folder others can write in is not used.
#[cfg(unix)]
#[test]
fn a_folder_of_others_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("folder");
    std::fs::create_dir_all(&dir.0).unwrap();
    let mode = |m| std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(m)).unwrap();
    for bad in [0o777, 0o770, 0o720] {
        mode(bad);
        let e = dir.open().unwrap_err().to_string();
        assert!(e.contains("others can write"), "{e}");
    }
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    mode(0o755);
    drop(dir.open().unwrap());
}

/// F2: connections that say nothing, or begin a message and stop, keep
/// nobody out, one at the same address (behind one NAT) included. Whole
/// first messages sent fast enough from its own address do keep one out:
/// `measure_floods` says how fast.
#[tokio::test]
async fn idle_connections_keep_nobody_out() {
    let rig = on_the_network().await;
    let mut idle = Vec::new();
    for _ in 0..60 {
        idle.push(TcpStream::connect(rig.secure).await.unwrap());
    }
    let started = std::time::Instant::now();
    for _ in 0..10 {
        idle.push(TcpStream::connect(rig.secure).await.unwrap());
        connect_unverified(rig.secure, &key()).await.unwrap();
    }
    assert!(started.elapsed() < Duration::from_secs(2));
    // The start of a TLS record, and no more.
    for _ in 0..30 {
        let mut s = TcpStream::connect(rig.secure).await.unwrap();
        s.write_all(&[0x16, 3, 1, 1, 0]).await.unwrap();
        idle.push(s);
    }
    connect_unverified(rig.secure, &key()).await.unwrap();
    drop(idle);
}

/// An engine that stalls (a sleeping laptop, a busy machine) for longer
/// than three keep-alives does not close a controller whose keep-alives
/// are there to be read.
#[tokio::test]
async fn a_stalled_device_reads_before_it_gives_up() {
    stalled().await;
}

/// The same with the runtime's work spread over threads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_device_reads_before_it_gives_up_on_threads() {
    stalled().await;
}

async fn stalled() {
    use anyway_control_device::ocp1::{encode_pdu, KeepAlive, Pdu};
    let rig = serve(fresh()).await;
    let mut beat = Vec::new();
    encode_pdu(&Pdu::KeepAlive(KeepAlive::Millis(200)), &mut beat).unwrap();
    let at = rig.plain;
    let sent = beat.clone();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let controller = std::thread::spawn(move || {
        use std::io::Write;
        let mut s = std::net::TcpStream::connect(at).unwrap();
        while stopped.recv_timeout(Duration::from_millis(100))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            if s.write_all(&sent).is_err() {
                break;
            }
        }
    });
    sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.handle.with(|d| d.sessions_open()).await, Some(1));
    rig.handle
        .with(|_| std::thread::sleep(Duration::from_millis(1500)))
        .await;
    sleep(Duration::from_millis(100)).await;
    let open = rig.handle.with(|d| d.sessions_open()).await;
    let _ = stop.send(());
    controller.join().unwrap();
    assert_eq!(open, Some(1));
}

/// F2: a flood from many addresses, of connections that say nothing and of
/// handshakes begun and left, does not take the places kept for where an
/// approved controller was seen.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_flood_from_many_addresses_leaves_the_approved_their_places() {
    let rig = on_the_network().await;
    let k = key();
    drop(pair(&rig, &k, "FOH", Role::Admin).await);
    let to = rig.secure;
    let flood = tokio::spawn(async move {
        let mut held = std::collections::VecDeque::new();
        for n in 0..=u32::MAX {
            let s = tokio::net::TcpSocket::new_v4().unwrap();
            let from = Ipv4Addr::new(127, 1, (n >> 8) as u8, n as u8);
            s.bind((from, 0).into()).unwrap();
            let mut s = s.connect(to).await.unwrap();
            if n % 2 == 0 {
                let _ = s.write_all(&[0x16, 3, 1, 1, 0]).await;
            }
            held.push_back(s);
            if held.len() > 400 {
                held.pop_front();
            }
        }
    });
    sleep(Duration::from_millis(300)).await;
    for _ in 0..40 {
        connect_unverified(rig.secure, &k).await.unwrap();
    }
    assert!(!flood.is_finished());
    flood.abort();
}

/// How many of 40 connections fail while others flood the listener, by kind
/// of flood and of who connects, and how long an open session waits. Not a pass or fail: prints a table. Run it
/// with `cargo test --release -p anyway-control-net --all-features --test
/// secure -- --ignored --nocapture measure_floods`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "a measurement"]
fn measure_floods() {
    use std::sync::atomic::AtomicU64;
    /// What a flooding connection sends.
    #[derive(Clone, Copy, Debug)]
    enum Sends {
        Nothing,
        FiveBytes,
        /// A whole ClientHello, and nothing after.
        Hello,
    }
    /// Who connects: a stranger or an approved controller, each at another
    /// address than the flood; an approved controller at the flood's; this
    /// machine, trusted, flooded from itself.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Who {
        Stranger,
        Approved,
        ApprovedShared,
        LoopbackShared,
    }
    let runtime = || {
        let mut b = tokio::runtime::Builder::new_current_thread();
        b.enable_all().build().unwrap()
    };
    // A real first message, to send again.
    let hello = runtime().block_on(async {
        let l = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = connect_unverified(at, &key()).await;
        });
        let (mut s, _) = l.accept().await.unwrap();
        let mut head = [0; 5];
        s.read_exact(&mut head).await.unwrap();
        let mut rest = vec![0; usize::from(u16::from_be_bytes([head[3], head[4]]))];
        s.read_exact(&mut rest).await.unwrap();
        [&head[..], &rest].concat()
    });
    // The pause between two connections of one of the four flooding threads.
    for (who, sends, pause_us) in [
        (Who::Stranger, Sends::Nothing, 1000_u32),
        (Who::Stranger, Sends::Nothing, 200_u32),
        (Who::Stranger, Sends::Nothing, 100_u32),
        (Who::Stranger, Sends::Hello, 20000_u32),
        (Who::Stranger, Sends::Hello, 4000_u32),
        (Who::Stranger, Sends::Hello, 1000_u32),
        (Who::Approved, Sends::Nothing, 100_u32),
        (Who::Approved, Sends::Hello, 4000_u32),
        (Who::Approved, Sends::Hello, 1000_u32),
        (Who::ApprovedShared, Sends::FiveBytes, 80000_u32),
        (Who::ApprovedShared, Sends::FiveBytes, 1000_u32),
        (Who::ApprovedShared, Sends::FiveBytes, 200_u32),
        (Who::ApprovedShared, Sends::Hello, 80000_u32),
        (Who::ApprovedShared, Sends::Hello, 20000_u32),
        (Who::ApprovedShared, Sends::Hello, 4000_u32),
        (Who::ApprovedShared, Sends::Hello, 1000_u32),
        (Who::LoopbackShared, Sends::FiveBytes, 80000_u32),
        (Who::LoopbackShared, Sends::FiveBytes, 200_u32),
        (Who::LoopbackShared, Sends::Hello, 20000_u32),
        (Who::LoopbackShared, Sends::Hello, 1000_u32),
    ] {
        let shared = matches!(who, Who::ApprovedShared | Who::LoopbackShared);
        let (tell, told) = std::sync::mpsc::channel();
        let k = key();
        let server_key = k.clone();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = std::thread::spawn(move || {
            runtime().block_on(async {
                let rig = serve(fresh().trust_this_machine(who == Who::LoopbackShared)).await;
                if matches!(who, Who::Approved | Who::ApprovedShared) {
                    drop(pair(&rig, &server_key, "FOH", Role::Admin).await);
                }
                tell.send((rig.secure, rig.gain)).unwrap();
                let _ = stopped.await;
            });
        });
        let (to, gain) = told.recv().unwrap();
        let sent = Arc::new(AtomicU64::new(0));
        let run = Arc::new(AtomicBool::new(true));
        let floods: Vec<_> = (0..4u8)
            .map(|lane| {
                let (sent, run, hello) = (Arc::clone(&sent), Arc::clone(&run), hello.clone());
                std::thread::spawn(move || {
                    runtime().block_on(async {
                        // Many at once: one whose SYN is dropped waits a
                        // second, and the flood does not wait for it.
                        let places = Arc::new(tokio::sync::Semaphore::new(200));
                        let mut n = 0u32;
                        while run.load(Ordering::Relaxed) {
                            n = n.wrapping_add(1);
                            let from = if shared {
                                Ipv4Addr::LOCALHOST
                            } else {
                                Ipv4Addr::new(127, 1 + lane, (n >> 8) as u8, n as u8)
                            };
                            let place = Arc::clone(&places).acquire_owned().await.unwrap();
                            let (sent, hello) = (Arc::clone(&sent), hello.clone());
                            tokio::spawn(async move {
                                let _place = place;
                                let s = tokio::net::TcpSocket::new_v4().unwrap();
                                if s.bind((from, 0).into()).is_err() {
                                    return;
                                }
                                let Ok(mut s) = s.connect(to).await else {
                                    return;
                                };
                                let _ = match sends {
                                    Sends::Nothing => Ok(()),
                                    Sends::FiveBytes => s.write_all(&hello[..5]).await,
                                    Sends::Hello => s.write_all(&hello).await,
                                };
                                sent.fetch_add(1, Ordering::Relaxed);
                                // Held until the device closes it.
                                let _ = s.read_to_end(&mut Vec::new()).await;
                            });
                            // Tokio's clock ticks in ms: several a tick.
                            if n.is_multiple_of(1_000u32.div_ceil(pause_us)) {
                                sleep(Duration::from_micros(u64::from(pause_us.max(1_000)))).await;
                            }
                        }
                    });
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(500));
        let before = sent.load(Ordering::Relaxed);
        let started = std::time::Instant::now();
        let (failed, slowest, served) = runtime().block_on(async {
            let (mut failed, mut slowest, mut served) = (0, Duration::ZERO, Duration::ZERO);
            // In only once the device answers: the client's side of a
            // handshake ends before the device has seen its key.
            let enter = || async {
                let (stream, _) = connect_unverified(to, &k).await.ok()?;
                let client = connect_stream(stream, ClientLimits::default());
                let read = Call::new(
                    gain,
                    oca_gain::GET_GAIN,
                    &(),
                    <(f32, f32, f32)>::decode_params,
                );
                client.call(read).await.ok()?;
                Some(client)
            };
            let mut session = None;
            while session.is_none() {
                session = enter().await;
            }
            let session = session.unwrap();
            for _ in 0..40 {
                let one = std::time::Instant::now();
                match enter().await {
                    Some(_) => slowest = slowest.max(one.elapsed()),
                    None => failed += 1,
                }
                let one = std::time::Instant::now();
                get(&session, gain).await.unwrap();
                served = served.max(one.elapsed());
                sleep(Duration::from_millis(25)).await;
            }
            (failed, slowest, served)
        });
        let sent = sent.load(Ordering::Relaxed) - before;
        let rate = sent as f64 / started.elapsed().as_secs_f64();
        println!(
            "{who:?} under {sends:?} at {rate:.0}/s: {failed} of 40 failed, slowest {slowest:?}; \
             a session open answers within {served:?}"
        );
        run.store(false, Ordering::Relaxed);
        for f in floods {
            f.join().unwrap();
        }
        let _ = stop.send(());
        server.join().unwrap();
    }
}

/// One approved key holds a few sessions and no more, in any mode, whatever
/// its role: neither a viewer's nor an operator's key, nor a stolen
/// admin's, fills the device and keeps the others out.
#[tokio::test]
async fn one_key_does_not_take_every_seat() {
    for (mode, role) in [
        (Mode::Open, Role::Viewer),
        (Mode::Secure, Role::Viewer),
        (Mode::Secure, Role::Operator),
        (Mode::Secure, Role::Admin),
    ] {
        let rig = on_the_network().await;
        let (admin, greedy) = (key(), key());
        drop(pair(&rig, &admin, "FOH", Role::Admin).await);
        drop(pair(&rig, &greedy, "Greedy", role).await);
        rig.security.set_mode(mode).unwrap();
        while rig.handle.with(|d| d.sessions_open()).await.unwrap() > 0 {
            sleep(Duration::from_millis(5)).await;
        }
        let mut held = Vec::new();
        for _ in 0..16 {
            let c = tls(&rig, &greedy).await;
            if get(&c, rig.gain).await.is_ok() {
                held.push(c);
            }
        }
        assert_eq!(held.len(), 4, "{mode:?} {role:?}");
        // Everyone else still gets in.
        get(&tls(&rig, &admin).await, rig.gain).await.unwrap();
        get(&tls(&rig, &key()).await, rig.gain).await.unwrap();
        get(&plain(&rig).await, rig.gain).await.unwrap();
    }
}

/// While the device is open everyone has the admin role; only a key
/// approved as an admin has the claim to the seat kept for one.
#[tokio::test]
async fn while_open_only_an_approved_admin_claims_the_kept_seat() {
    let rig = on_the_network().await;
    let _viewer = pair(&rig, &key(), "Lobby", Role::Viewer).await;
    let _admin = pair(&rig, &key(), "FOH", Role::Admin).await;
    set(&_viewer, rig.gain).await.unwrap();
    let assigned = |name: &'static str| {
        rig.handle.with(move |d| {
            let named = |g: &&Grant| g.principal.name.as_deref() == Some(name);
            let mut all = d.grants().map(|(_, g)| g);
            all.find(named).map(|g| g.assigned)
        })
    };
    assert_eq!(assigned("Lobby").await.unwrap(), Some(false));
    assert_eq!(assigned("FOH").await.unwrap(), Some(true));
}
