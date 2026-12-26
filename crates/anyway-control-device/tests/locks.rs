// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Object locks, driven through `testing::Peer`: two sessions, one
//! holding a lock, the other refused.

use anyway_control_device::generated::*;
use anyway_control_device::testing::Peer;
use anyway_control_device::{impl_object, Context, Device, DeviceInfo, Limits, SessionId};
use anyway_control_model::{
    oca_gain, oca_root, oca_subscription_manager as sm, MethodId, OcaClassIdentification, OcaDB,
    OcaEvent, OcaEventID, OcaLockState, OcaNotificationDeliveryMode, OcaPropertyID, OcaStatus,
};
use anyway_control_ocp1::{decode_pdu, encode_pdu, Command, KeepAlive, Pdu};

/// The seeds of a random test: `runs` from `first` on; or those given,
/// `ANYWAY_TEST_RUNS` from `ANYWAY_TEST_SEED` on (each night's are new ones; a
/// failure names its seed).
fn seeds(first: u64, runs: u64) -> std::ops::Range<u64> {
    let given = |name| Some(std::env::var(name).ok()?.parse::<u64>().expect("a number"));
    let first = given("ANYWAY_TEST_SEED").unwrap_or(first);
    first..first + given("ANYWAY_TEST_RUNS").unwrap_or(runs)
}

const SUBSCRIPTION_MANAGER: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;

/// A gain whose `set_gain` raises `PropertyChanged` for property 4.1.
struct TestGain(f32);
impl OcaRoot for TestGain {}
impl OcaWorker for TestGain {}
impl OcaActuator for TestGain {}
impl OcaGain for TestGain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 12.0))
    }
    fn set_gain(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        self.0 = gain;
        cx.property_changed(oca_gain::PROP_GAIN, &gain);
        Ok(())
    }
}
impl_object!(TestGain, OcaGain, anyway_control_model::OCA_GAIN);

/// A device holding one `TestGain` (object 4096).
fn device() -> (Device, u32) {
    device_with(Limits::default())
}

fn device_with(limits: Limits) -> (Device, u32) {
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let g = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    (dev, g.ono())
}

fn m(level: u16, index: u16) -> MethodId {
    MethodId { level, index }
}

fn lock_no_write(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(dev, ono, oca_root::SET_LOCK_NO_WRITE, &())
}

fn lock_no_read_write(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(dev, ono, oca_root::SET_LOCK_NO_READ_WRITE, &())
}

fn unlock(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(dev, ono, oca_root::UNLOCK, &())
}

fn lock_state(p: &mut Peer, dev: &mut Device, ono: u32) -> OcaLockState {
    let (state,): (OcaLockState,) = p
        .call(dev, ono, oca_root::GET_LOCK_STATE, &())
        .expect("GetLockState answers");
    state
}

fn get_gain(p: &mut Peer, dev: &mut Device, g: u32) -> Result<f32, OcaStatus> {
    p.call::<_, (f32, f32, f32)>(dev, g, oca_gain::GET_GAIN, &())
        .map(|(gain, _, _)| gain)
}

fn set_gain(p: &mut Peer, dev: &mut Device, g: u32, value: f32) -> Result<(), OcaStatus> {
    p.call(dev, g, oca_gain::SET_GAIN, &(value,))
}

/// 3.8 on event 1.1 of `ono`, delivery mode Normal, no destination.
fn subscribe(p: &mut Peer, dev: &mut Device, ono: u32) {
    try_subscribe(p, dev, ono).unwrap();
}

fn try_subscribe(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(
        dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_SUBSCRIPTION2,
        &(
            property_changed_of(ono),
            OcaNotificationDeliveryMode::Normal,
            Vec::<u8>::new(),
        ),
    )
}

fn unsubscribe(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(
        dev,
        SUBSCRIPTION_MANAGER,
        sm::REMOVE_SUBSCRIPTION2,
        &(
            property_changed_of(ono),
            OcaNotificationDeliveryMode::Normal,
            Vec::<u8>::new(),
        ),
    )
}

/// Event 1.1 (PropertyChanged) of `ono`.
fn property_changed_of(ono: u32) -> OcaEvent {
    OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    }
}

/// The lock states announced to `p` since it last looked: the value of
/// every `PropertyChanged` for property 1.6, in order.
fn lock_changes(p: &mut Peer, dev: &mut Device) -> Vec<u8> {
    p.poll(dev);
    let mut states = Vec::new();
    for pdu in p.take_notifications() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("a new-style notification")
        };
        for n in ns {
            // Property 1.6, the state, change type CurrentChanged.
            if let [0, 1, 0, 6, state, 1] = n.data {
                states.push(*state);
            }
        }
    }
    states
}

#[test]
fn no_write_lock_blocks_set_allows_get() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(
        dev.tree().lock(g),
        (OcaLockState::LockNoWrite, Some(a.session()))
    );
    assert_eq!(set_gain(&mut b, &mut dev, g, 3.0), Err(OcaStatus::Locked));
    assert_eq!(get_gain(&mut b, &mut dev, g), Ok(0.0));
    assert_eq!(lock_state(&mut b, &mut dev, g), OcaLockState::LockNoWrite);
    // A method whose name does not start with Get, at the root level too.
    assert_eq!(lock_no_write(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    // The holder is not blocked.
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    assert_eq!(get_gain(&mut b, &mut dev, g), Ok(3.0));
}

#[test]
fn no_read_write_lock_blocks_get() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(get_gain(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    assert_eq!(set_gain(&mut b, &mut dev, g, 1.0), Err(OcaStatus::Locked));
    // 1.1, 1.2, 1.5 and 1.7 still answer.
    let (id,): (OcaClassIdentification,) = b.call(&mut dev, g, m(1, 1), &()).unwrap();
    assert_eq!(id.class_version, anyway_control_model::OCA_GAIN.version);
    let (lockable,): (bool,) = b.call(&mut dev, g, m(1, 2), &()).unwrap();
    assert!(lockable);
    let (role,): (String,) = b.call(&mut dev, g, m(1, 5), &()).unwrap();
    assert_eq!(role, "gain");
    assert_eq!(
        lock_state(&mut b, &mut dev, g),
        OcaLockState::LockNoReadWrite
    );
    // A method the class does not have is still BadMethod.
    let r: Result<(), _> = b.call(&mut dev, g, m(4, 99), &());
    assert_eq!(r, Err(OcaStatus::BadMethod));
    // Another object is not locked.
    let (role,): (String,) = b.call(&mut dev, 100, m(1, 5), &()).unwrap();
    assert_eq!(role, "");
    assert_eq!(get_gain(&mut a, &mut dev, g), Ok(0.0));
}

#[test]
fn second_locker_is_refused() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(
        lock_no_read_write(&mut b, &mut dev, g),
        Err(OcaStatus::Locked)
    );
    assert_eq!(lock_no_write(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    // The holder may change the kind; the other session is still refused.
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_state(&mut b, &mut dev, g), OcaLockState::LockNoWrite);
    assert_eq!(
        lock_no_read_write(&mut b, &mut dev, g),
        Err(OcaStatus::Locked)
    );
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(
        lock_state(&mut a, &mut dev, g),
        OcaLockState::LockNoReadWrite
    );
}

#[test]
fn unlock_by_other_session_is_refused() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(unlock(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    assert_eq!(lock_state(&mut b, &mut dev, g), OcaLockState::LockNoWrite);
    unlock(&mut a, &mut dev, g).unwrap();
    assert_eq!(dev.tree().lock(g), (OcaLockState::NoLock, None));
    // Unlocking an unlocked object is OK.
    unlock(&mut b, &mut dev, g).unwrap();
    unlock(&mut a, &mut dev, g).unwrap();
    set_gain(&mut b, &mut dev, g, 2.0).unwrap();
}

#[test]
fn not_lockable_is_not_implemented() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    // Objects added by the device author are lockable by default.
    let (lockable,): (bool,) = a.call(&mut dev, g, m(1, 2), &()).unwrap();
    assert!(lockable);
    dev.set_lockable(g, false);
    let (lockable,): (bool,) = a.call(&mut dev, g, m(1, 2), &()).unwrap();
    assert!(!lockable);
    assert_eq!(
        lock_no_write(&mut a, &mut dev, g),
        Err(OcaStatus::NotImplemented)
    );
    assert_eq!(
        lock_no_read_write(&mut a, &mut dev, g),
        Err(OcaStatus::NotImplemented)
    );
    assert_eq!(lock_state(&mut a, &mut dev, g), OcaLockState::NoLock);
    unlock(&mut a, &mut dev, g).unwrap();
    dev.set_lockable(g, true);
    lock_no_write(&mut a, &mut dev, g).unwrap();
}

/// Making a locked object not lockable ends its lock.
#[test]
fn not_lockable_ends_the_lock() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [2]);
    dev.set_lockable(g, false);
    assert_eq!(lock_changes(&mut b, &mut dev), [0]);
    assert_eq!(dev.tree().lock(g), (OcaLockState::NoLock, None));
    assert_eq!(get_gain(&mut b, &mut dev, g), Ok(0.0));
}

#[test]
fn local_code_ignores_locks() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let h = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let mut a = Peer::connect(&mut dev);
    lock_no_read_write(&mut a, &mut dev, h.ono()).unwrap();
    dev.with(h, |t, cx| t.set_gain(cx, 5.0)).unwrap();
    let (gain, _, _) = dev.with(h, |t, cx| t.get_gain(cx)).unwrap();
    assert_eq!(gain, 5.0);
    // The lock is still there.
    assert_eq!(
        dev.tree().lock(h.ono()),
        (OcaLockState::LockNoReadWrite, Some(a.session()))
    );
}

#[test]
fn lock_state_change_notifies() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [1]);
    // The same kind again changes nothing.
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [0u8; 0]);
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [2]);
    unlock(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [0]);
    unlock(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [0u8; 0]);
    // Refused attempts announce nothing.
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [1]);
    assert_eq!(
        lock_no_read_write(&mut b, &mut dev, g),
        Err(OcaStatus::Locked)
    );
    assert_eq!(unlock(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    assert_eq!(lock_changes(&mut b, &mut dev), [0u8; 0]);
}

/// The other session can use the object again, and is told the lock ended.
fn assert_released(dev: &mut Device, b: &mut Peer, g: u32) {
    assert_eq!(dev.tree().lock(g), (OcaLockState::NoLock, None));
    assert_eq!(lock_changes(b, dev), [0]);
    set_gain(b, dev, g, 4.0).unwrap();
    assert_eq!(lock_state(b, dev, g), OcaLockState::NoLock);
}

/// Review Focus 3.
#[test]
fn disconnect_releases_lock() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [2]);
    assert_eq!(set_gain(&mut b, &mut dev, g, 4.0), Err(OcaStatus::Locked));
    dev.disconnect(a.session());
    assert_released(&mut dev, &mut b, g);
}

/// Review Focus 3.
#[test]
fn timeout_releases_lock() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    a.keep_alive(&mut dev, KeepAlive::Seconds(1));
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [1]);
    assert_eq!(set_gain(&mut b, &mut dev, g, 4.0), Err(OcaStatus::Locked));
    dev.handle_timeout(3000);
    assert!(!dev.is_open(a.session()));
    assert!(dev.is_open(b.session()));
    assert_released(&mut dev, &mut b, g);
}

/// AES70-1-2024 26 (rule 9): a controller's locks end when communication
/// with it fails. One that set no heartbeat and stays silent for
/// `Limits::lock_silence_ms` has its locks released and their end
/// announced; its session stays open, and a session that spoke within the
/// time keeps its lock.
#[test]
fn a_silent_controller_loses_its_locks() {
    let (mut dev, g) = device();
    assert_eq!(Limits::default().lock_silence_ms, Some(300_000));
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(lock_changes(&mut b, &mut dev), [1]);
    assert_eq!(dev.next_timeout(), Some(300_000));
    dev.handle_timeout(299_999);
    assert_eq!(set_gain(&mut b, &mut dev, g, 4.0), Err(OcaStatus::Locked));
    dev.handle_timeout(300_000);
    assert!(dev.is_open(a.session()), "the session stays open");
    assert_released(&mut dev, &mut b, g);
    assert_eq!(dev.next_timeout(), None, "nothing more to time");
}

/// Speaking keeps a lock: the silence is counted from the last PDU
/// received; with the rule off, a lock is kept however long.
#[test]
fn a_speaking_controller_keeps_its_locks() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    a.now = 200_000;
    let _: (f32, f32, f32) = a.call(&mut dev, g, oca_gain::GET_GAIN, &()).unwrap();
    dev.handle_timeout(300_000);
    let mut b = Peer::connect(&mut dev);
    assert_eq!(set_gain(&mut b, &mut dev, g, 1.0), Err(OcaStatus::Locked));
    assert_eq!(dev.next_timeout(), Some(500_000));

    let mut limits = Limits::default();
    limits.lock_silence_ms = None;
    let (mut dev, g) = device_with(limits);
    let mut a = Peer::connect(&mut dev);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(dev.next_timeout(), None);
    dev.handle_timeout(u64::MAX);
    let mut b = Peer::connect(&mut dev);
    assert_eq!(set_gain(&mut b, &mut dev, g, 1.0), Err(OcaStatus::Locked));
}

/// Locks on several objects all end with their session; another session's
/// locks stay.
#[test]
fn closing_releases_only_that_sessions_locks() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    dev.set_lockable(100, true);
    dev.set_lockable(1, true);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    lock_no_write(&mut a, &mut dev, 100).unwrap();
    lock_no_write(&mut b, &mut dev, 1).unwrap();
    let b_session: SessionId = b.session();
    dev.disconnect(a.session());
    assert_eq!(dev.tree().lock(g), (OcaLockState::NoLock, None));
    assert_eq!(dev.tree().lock(100), (OcaLockState::NoLock, None));
    assert_eq!(
        dev.tree().lock(1),
        (OcaLockState::LockNoWrite, Some(b_session))
    );
    assert_eq!(dev.tree().lock(9999), (OcaLockState::NoLock, None));
}

/// Every manager and the root block are lockable from the start (the model:
/// all concrete managers are lockable; A2 B.3.1 lets only read-only objects
/// say they are not); `set_lockable` opts out.
#[test]
fn managers_and_root_block_start_lockable() {
    let (mut dev, _) = device();
    let mut a = Peer::connect(&mut dev);
    for ono in [1, SUBSCRIPTION_MANAGER, 100] {
        let (lockable,): (bool,) = a.call(&mut dev, ono, m(1, 2), &()).unwrap();
        assert!(lockable, "{ono}");
        lock_no_write(&mut a, &mut dev, ono).unwrap();
        unlock(&mut a, &mut dev, ono).unwrap();
    }
    dev.set_lockable(SUBSCRIPTION_MANAGER, false);
    assert_eq!(
        lock_no_write(&mut a, &mut dev, SUBSCRIPTION_MANAGER),
        Err(OcaStatus::NotImplemented)
    );
}

/// A lock on the device manager (object 1) locks the whole device: another
/// session's commands on every object meet the same rule as under a lock on
/// that object.
#[test]
fn device_manager_lock_locks_every_object() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    lock_no_write(&mut a, &mut dev, 1).unwrap();
    assert_eq!(set_gain(&mut b, &mut dev, g, 3.0), Err(OcaStatus::Locked));
    assert_eq!(get_gain(&mut b, &mut dev, g), Ok(0.0));
    assert_eq!(lock_no_write(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    assert_eq!(lock_no_write(&mut b, &mut dev, 100), Err(OcaStatus::Locked));
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    // Upgrade: reads are refused too.
    lock_no_read_write(&mut a, &mut dev, 1).unwrap();
    assert_eq!(get_gain(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    assert_eq!(get_gain(&mut a, &mut dev, g), Ok(3.0));
    unlock(&mut a, &mut dev, 1).unwrap();
    assert_eq!(get_gain(&mut b, &mut dev, g), Ok(3.0));
    set_gain(&mut b, &mut dev, g, 4.0).unwrap();
}

/// The lock state of each object is kept while the device manager is
/// locked, and still holds when that lock goes.
#[test]
fn individual_locks_survive_a_device_lock() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    lock_no_write(&mut b, &mut dev, g).unwrap();
    lock_no_write(&mut a, &mut dev, 1).unwrap();
    assert_eq!(lock_state(&mut a, &mut dev, g), OcaLockState::LockNoWrite);
    // b still holds its own lock and may use the object it holds, but
    // not under a's device lock for other sessions.
    assert_eq!(
        dev.tree().lock(g),
        (OcaLockState::LockNoWrite, Some(b.session()))
    );
    unlock(&mut a, &mut dev, 1).unwrap();
    assert_eq!(
        dev.tree().lock(g),
        (OcaLockState::LockNoWrite, Some(b.session()))
    );
    assert_eq!(set_gain(&mut a, &mut dev, g, 1.0), Err(OcaStatus::Locked));
    set_gain(&mut b, &mut dev, g, 1.0).unwrap();
}

/// One PDU that locks and then passes `max_queued_bytes`: the session
/// closes, and its lock's announcements reach the subscriber in order, so
/// the last one it sees is NoLock.
#[test]
fn lock_then_overflow_in_one_pdu_ends_unlocked() {
    let mut dev = Device::new(DeviceInfo::default(), {
        let mut limits = Limits::default();
        limits.max_queued_bytes = 100;
        limits
    });
    let g = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap().ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    // A lock (a 10-byte response), then GetRole on the gain six times
    // (16 bytes each): 10 + 10 + 96 passes 100.
    let mut messages = vec![Command {
        handle: 1,
        target: g,
        method: oca_root::SET_LOCK_NO_WRITE,
        param_count: 0,
        params: &[],
    }];
    for handle in 2..8 {
        messages.push(Command {
            handle,
            target: g,
            method: oca_root::GET_ROLE,
            param_count: 0,
            params: &[],
        });
    }
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages,
        },
        &mut pdu,
    )
    .unwrap();
    a.send_raw(&mut dev, &pdu);
    assert!(!dev.is_open(a.session()));
    assert_eq!(dev.tree().lock(g), (OcaLockState::NoLock, None));
    assert_eq!(lock_changes(&mut b, &mut dev).last(), Some(&0));
    assert_eq!(lock_state(&mut b, &mut dev, g), OcaLockState::NoLock);
}

/// The announcement of one session's lock ending overflows another
/// session's queue and closes it, which ends its own lock in turn; a third
/// session hears of both.
#[test]
fn lock_release_that_overflows_closes_and_releases_in_turn() {
    let mut dev = Device::new(DeviceInfo::default(), {
        let mut limits = Limits::default();
        limits.max_queued_bytes = 100;
        limits
    });
    let g1 = dev.add(dev.root(), "g1", TestGain(0.0)).unwrap();
    let g2 = dev.add(dev.root(), "g2", TestGain(0.0)).unwrap().ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let mut c = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g1.ono());
    subscribe(&mut c, &mut dev, g1.ono());
    subscribe(&mut c, &mut dev, g2);
    lock_no_write(&mut a, &mut dev, g1.ono()).unwrap();
    lock_no_write(&mut b, &mut dev, g2).unwrap();
    lock_changes(&mut c, &mut dev);
    // Three gain notifications (31 bytes each) left unread by B: 93 of 100.
    for i in 0..3 {
        dev.with(g1, |t, cx| t.set_gain(cx, i as f32)).unwrap();
        c.poll(&mut dev);
        c.take_notifications();
    }
    assert!(dev.is_open(b.session()));
    // NoLock for g1 (29 bytes) does not fit in B's queue.
    dev.disconnect(a.session());
    assert!(!dev.is_open(b.session()));
    assert!(dev.is_open(c.session()));
    assert_eq!(dev.tree().lock(g1.ono()), (OcaLockState::NoLock, None));
    assert_eq!(dev.tree().lock(g2), (OcaLockState::NoLock, None));
    assert_eq!(lock_changes(&mut c, &mut dev), [0, 0]);
}

/// Every notification `p` was sent since it last looked, as (emitter,
/// data).
fn notified(p: &mut Peer, dev: &mut Device) -> Vec<(u32, Vec<u8>)> {
    p.poll(dev);
    let mut all = Vec::new();
    for pdu in p.take_notifications() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("a new-style notification")
        };
        all.extend(ns.into_iter().map(|n| (n.emitter, n.data.to_vec())));
    }
    all
}

/// Property 4.1 (the gain) now `value`, CurrentChanged.
fn gain_changed(value: f32) -> Vec<u8> {
    let mut data = vec![0, 4, 0, 1];
    data.extend_from_slice(&value.to_be_bytes());
    data.push(1);
    data
}

/// Property 1.6 (the lock state) now `state`, CurrentChanged.
fn lock_changed(state: u8) -> Vec<u8> {
    vec![0, 1, 0, 6, state, 1]
}

/// Subscriptions ignore locks: an object under another session's
/// LockNoReadWrite still takes subscriptions through object 4.
#[test]
fn subscriptions_ignore_locks() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    assert_eq!(get_gain(&mut b, &mut dev, g), Err(OcaStatus::Locked));
    subscribe(&mut b, &mut dev, g);
    unlock(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    assert_eq!(
        notified(&mut b, &mut dev),
        [(g, lock_changed(0)), (g, gain_changed(3.0))]
    );
}

/// AES70-1-2024 clause 26 rule 5: under LockNoReadWrite only the
/// lockholder reads the object. A notification is a read: the values the
/// object raises go to the holder's subscriptions only. The lock state
/// itself is told to all (any session may call GetLockState), so that the
/// others know when to read again.
#[test]
fn a_no_read_write_lock_withholds_values_from_other_sessions() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let h = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let g = h.ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut a, &mut dev, g);
    subscribe(&mut b, &mut dev, g);
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    // The device's own code changes it too.
    dev.with(h, |t, cx| t.set_gain(cx, 4.0)).unwrap();
    assert_eq!(
        notified(&mut a, &mut dev),
        [
            (g, lock_changed(2)),
            (g, gain_changed(3.0)),
            (g, gain_changed(4.0))
        ]
    );
    assert_eq!(notified(&mut b, &mut dev), [(g, lock_changed(2))]);
    // The lock ends: told to all, and values go to all again. The last
    // value withheld is sent, once, after the lock state, to those it was
    // withheld from: the holder had it.
    unlock(&mut a, &mut dev, g).unwrap();
    set_gain(&mut b, &mut dev, g, 5.0).unwrap();
    assert_eq!(
        notified(&mut a, &mut dev),
        [(g, lock_changed(0)), (g, gain_changed(5.0))]
    );
    assert_eq!(
        notified(&mut b, &mut dev),
        [
            (g, lock_changed(0)),
            (g, gain_changed(4.0)),
            (g, gain_changed(5.0))
        ]
    );
    // Nothing is kept to be sent again at the next lock's end.
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    unlock(&mut a, &mut dev, g).unwrap();
    let again = [(g, lock_changed(2)), (g, lock_changed(0))];
    assert_eq!(notified(&mut b, &mut dev), again);
    assert_eq!(get_gain(&mut b, &mut dev, g), Ok(5.0));
}

/// LockNoWrite leaves reads to all, and so notifications.
#[test]
fn a_no_write_lock_withholds_nothing() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    lock_no_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    assert_eq!(
        notified(&mut b, &mut dev),
        [(g, lock_changed(1)), (g, gain_changed(3.0))]
    );
}

/// A LockNoReadWrite on the device manager locks every object (clause 26
/// rule 10): the values of every object are withheld from the others,
/// and an object's own lock by a third session withholds them from the
/// device's lockholder too (rule 11: nobody reads it then).
#[test]
fn a_no_read_write_lock_on_the_device_manager_withholds_every_value() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let h = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let g = h.ono();
    let manager = dev.device_manager().ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let mut c = Peer::connect(&mut dev);
    for p in [&mut a, &mut b, &mut c] {
        subscribe(p, &mut dev, g);
        subscribe(p, &mut dev, manager);
    }
    lock_no_read_write(&mut c, &mut dev, g).unwrap();
    lock_no_read_write(&mut a, &mut dev, manager).unwrap();
    let locks = [(g, lock_changed(2)), (manager, lock_changed(2))];
    for p in [&mut a, &mut b, &mut c] {
        assert_eq!(notified(p, &mut dev), locks);
    }
    let set = |dev: &mut Device, v: f32| {
        dev.with(h, |t, cx| t.set_gain(cx, v)).unwrap();
    };
    set(&mut dev, 1.0);
    for p in [&mut a, &mut b, &mut c] {
        assert_eq!(notified(p, &mut dev), [], "nobody may read it");
    }
    // The gain's own lock ends (its holder leaves): the device's holder
    // reads it, alone.
    let left = c.session();
    dev.disconnect(left);
    // It is sent what nobody was: the value set meanwhile.
    assert_eq!(
        notified(&mut a, &mut dev),
        [(g, lock_changed(0)), (g, gain_changed(1.0))]
    );
    set(&mut dev, 2.0);
    assert_eq!(notified(&mut a, &mut dev), [(g, gain_changed(2.0))]);
    assert_eq!(notified(&mut b, &mut dev), [(g, lock_changed(0))]);
    // The device's lock ends: the other is sent the latest value it was
    // not, once (1.0 was superseded), and the holder nothing again.
    unlock(&mut a, &mut dev, manager).unwrap();
    assert_eq!(
        notified(&mut b, &mut dev),
        [(manager, lock_changed(0)), (g, gain_changed(2.0))]
    );
    assert_eq!(notified(&mut a, &mut dev), [(manager, lock_changed(0))]);
    set(&mut dev, 3.0);
    assert_eq!(notified(&mut b, &mut dev), [(g, gain_changed(3.0))]);
}

/// The lock in force when the notifications are queued decides, and they
/// are queued after every command of a PDU: a value set and then locked
/// in one PDU is withheld; one set under a lock the same PDU ends is sent.
#[test]
fn the_lock_at_the_end_of_a_pdu_decides_what_is_sent() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe(&mut b, &mut dev, g);
    let gain = 3.0f32.to_be_bytes();
    let command = |handle, method, params: &'static [u8]| Command {
        handle,
        target: g,
        method,
        param_count: u8::from(!params.is_empty()),
        params,
    };
    let send = |a: &mut Peer, dev: &mut Device, messages: Vec<Command<'_>>| {
        let mut pdu = Vec::new();
        encode_pdu(
            &Pdu::Commands {
                response_required: true,
                messages,
            },
            &mut pdu,
        )
        .unwrap();
        a.send_raw(dev, &pdu);
    };
    let gain: &'static [u8] = Vec::leak(gain.to_vec());
    send(
        &mut a,
        &mut dev,
        vec![
            command(1, oca_gain::SET_GAIN, gain),
            command(2, oca_root::SET_LOCK_NO_READ_WRITE, &[]),
        ],
    );
    assert_eq!(notified(&mut b, &mut dev), [(g, lock_changed(2))]);
    send(
        &mut a,
        &mut dev,
        vec![
            command(3, oca_gain::SET_GAIN, gain),
            command(4, oca_root::UNLOCK, &[]),
        ],
    );
    assert_eq!(
        notified(&mut b, &mut dev),
        [(g, gain_changed(3.0)), (g, lock_changed(0))]
    );
}

#[test]
fn lock_rules_are_provisional() {
    let p = anyway_control_device::PROVISIONAL;
    for needle in [
        "belongs to the session that set it",
        "the holder's commands are never refused",
        "LockNoReadWrite",
        "starts with Get",
        "answers BadMethod, not Locked",
        "another session has locked answers Locked",
        "not lockable answers NotImplemented",
        "lockable unless Device::set_lockable",
        "every manager and the root block start lockable",
        "a lock on the device manager (object 1) applies",
        "turning lockable off ends",
        "does not hold the lock answers Locked",
        "unlocking an unlocked object answers OK",
        "may change the lock kind",
        "same kind is OK and changes nothing",
        "Device::with",
        "LockState",
        "when its session ends, however",
        "goes to the lockholder's subscriptions only",
        "subscriptions ignore locks",
        "delivered before the session is closed",
    ] {
        assert!(p.iter().any(|r| r.contains(needle)), "{needle}: {p:#?}");
    }
}

/// The subscription manager's own events are not withheld by a lock on the
/// device manager: NotificationsDisabled (3.1) and SynchronizeState (3.2)
/// carry no value of a locked object, and a controller that missed them
/// would show old values as current once the lock ends.
#[test]
fn a_device_manager_lock_does_not_withhold_the_subscription_managers_events() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let manager = dev.device_manager().ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    for event_index in [1, 2] {
        let event = OcaEvent {
            emitter_o_no: SUBSCRIPTION_MANAGER,
            event_id: OcaEventID {
                def_level: 3,
                event_index,
            },
        };
        let () = b
            .call(
                &mut dev,
                SUBSCRIPTION_MANAGER,
                sm::ADD_SUBSCRIPTION2,
                &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
            )
            .unwrap();
    }
    lock_no_read_write(&mut a, &mut dev, manager).unwrap();
    notified(&mut b, &mut dev);
    let () = a
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::DISABLE_NOTIFICATIONS,
            &(),
        )
        .unwrap();
    let told: Vec<u32> = notified(&mut b, &mut dev).iter().map(|n| n.0).collect();
    assert_eq!(told, [SUBSCRIPTION_MANAGER], "NotificationsDisabled");
    let () = a
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::RE_ENABLE_NOTIFICATIONS,
            &(),
        )
        .unwrap();
    let told: Vec<u32> = notified(&mut b, &mut dev).iter().map(|n| n.0).collect();
    assert_eq!(told, [SUBSCRIPTION_MANAGER], "SynchronizeState");
}

/// A controller that subscribed to one property's changes
/// (AddPropertyChangeSubscription2) is sent no lock state: it hears of a
/// change made under the lock by the value itself, sent when the lock ends,
/// however it ends.
#[test]
fn a_property_change_subscription_is_sent_the_withheld_value_when_the_lock_ends() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let h = dev.add(dev.root(), "gain", TestGain(0.0)).unwrap();
    let g = h.ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let gain = OcaPropertyID {
        def_level: 4,
        property_index: 1,
    };
    let () = b
        .call(
            &mut dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
            &(
                g,
                gain,
                OcaNotificationDeliveryMode::Normal,
                Vec::<u8>::new(),
            ),
        )
        .unwrap();
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    set_gain(&mut a, &mut dev, g, 4.0).unwrap();
    assert_eq!(
        notified(&mut b, &mut dev),
        [],
        "withheld, and no lock state"
    );
    unlock(&mut a, &mut dev, g).unwrap();
    assert_eq!(notified(&mut b, &mut dev), [(g, gain_changed(4.0))]);
    // The device's own code ending the lock does the same.
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 6.0).unwrap();
    assert!(dev.release_lock(g));
    assert_eq!(notified(&mut b, &mut dev), [(g, gain_changed(6.0))]);
    // And the holder leaving.
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 7.0).unwrap();
    let left = a.session();
    dev.disconnect(left);
    assert_eq!(notified(&mut b, &mut dev), [(g, gain_changed(7.0))]);
}

fn gain_property() -> OcaPropertyID {
    OcaPropertyID {
        def_level: 4,
        property_index: 1,
    }
}

/// 3.11 and 3.12 on the gain (property 4.1) of `ono`, delivery mode Normal.
fn subscribe_to_gain(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(
        dev,
        SUBSCRIPTION_MANAGER,
        sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
        &(
            ono,
            gain_property(),
            OcaNotificationDeliveryMode::Normal,
            Vec::<u8>::new(),
        ),
    )
}

fn unsubscribe_from_gain(p: &mut Peer, dev: &mut Device, ono: u32) -> Result<(), OcaStatus> {
    p.call(
        dev,
        SUBSCRIPTION_MANAGER,
        sm::REMOVE_PROPERTY_CHANGE_SUBSCRIPTION2,
        &(
            ono,
            gain_property(),
            OcaNotificationDeliveryMode::Normal,
            Vec::<u8>::new(),
        ),
    )
}

fn disable_notifications(p: &mut Peer, dev: &mut Device) -> Result<(), OcaStatus> {
    p.call(dev, SUBSCRIPTION_MANAGER, sm::DISABLE_NOTIFICATIONS, &())
}

fn enable_notifications(p: &mut Peer, dev: &mut Device) -> Result<(), OcaStatus> {
    p.call(dev, SUBSCRIPTION_MANAGER, sm::RE_ENABLE_NOTIFICATIONS, &())
}

/// The gains `p` was told of since it last looked, in order.
fn gains_told(p: &mut Peer, dev: &mut Device) -> Vec<(u32, f32)> {
    notified(p, dev)
        .into_iter()
        .filter_map(|(ono, data)| match data.as_slice() {
            [0, 4, 0, 1, a, b, c, d, 1] => Some((ono, f32::from_be_bytes([*a, *b, *c, *d]))),
            _ => None,
        })
        .collect()
}

/// A value changed again while notifications were off is not the withheld
/// one any more: the lock's end must not send the older value as if it
/// were the latest.
#[test]
fn a_change_while_notifications_are_off_ends_what_a_lock_withheld() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe_to_gain(&mut b, &mut dev, g).unwrap();
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    disable_notifications(&mut a, &mut dev).unwrap();
    set_gain(&mut a, &mut dev, g, 4.0).unwrap();
    enable_notifications(&mut a, &mut dev).unwrap();
    unlock(&mut a, &mut dev, g).unwrap();
    assert_eq!(gains_told(&mut b, &mut dev), [], "3.0 is not the value");
}

/// A value changed while nobody was subscribed to it is still the latest:
/// the lock's end sends that one, not the one withheld before.
#[test]
fn a_change_with_no_subscriber_replaces_what_a_lock_withheld() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe_to_gain(&mut b, &mut dev, g).unwrap();
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    unsubscribe_from_gain(&mut b, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 4.0).unwrap();
    subscribe_to_gain(&mut b, &mut dev, g).unwrap();
    unlock(&mut a, &mut dev, g).unwrap();
    assert_eq!(gains_told(&mut b, &mut dev), [(g, 4.0)]);
}

/// A gain whose change to 99 dB is announced with a value too long to
/// encode (a list of more than 65535 items), so that event is dropped.
struct Unsayable(f32);
impl OcaRoot for Unsayable {}
impl OcaWorker for Unsayable {}
impl OcaActuator for Unsayable {}
impl OcaGain for Unsayable {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 99.0))
    }
    fn set_gain(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        self.0 = gain;
        if gain == 99.0 {
            cx.property_changed(oca_gain::PROP_GAIN, &vec![0u8; 70_000]);
        } else {
            cx.property_changed(oca_gain::PROP_GAIN, &gain);
        }
        Ok(())
    }
}
impl_object!(Unsayable, OcaGain, anyway_control_model::OCA_GAIN);

/// A change whose event could not be encoded is still a change: what the
/// lock withheld before it is not sent at the lock's end.
#[test]
fn a_change_that_does_not_encode_ends_what_a_lock_withheld() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let g = dev.add(dev.root(), "gain", Unsayable(0.0)).unwrap().ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    subscribe_to_gain(&mut b, &mut dev, g).unwrap();
    lock_no_read_write(&mut a, &mut dev, g).unwrap();
    set_gain(&mut a, &mut dev, g, 3.0).unwrap();
    set_gain(&mut a, &mut dev, g, 99.0).unwrap();
    assert_eq!(dev.dropped_events(), 1);
    unlock(&mut a, &mut dev, g).unwrap();
    assert_eq!(gains_told(&mut b, &mut dev), [], "3.0 is not the value");
}

/// A xorshift generator: the same seed always gives the same numbers.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        (x.wrapping_mul(0x2545_f491_4f6c_dd1d) % n as u64) as usize
    }
}

/// Random locks, unlocks, changes, subscriptions, notifications turned off
/// and on, and sessions ending, over three gains and the device manager:
/// whatever a session is told of a gain, at any time, is the gain's value
/// at that time. Every change sets a value never used before, so an old
/// value sent late (at a lock's end, say) cannot pass for the present one.
///
/// Deterministic: seeds 1 to 40, 1,500 steps each;
/// `AES70_LOCK_SEED` and `AES70_LOCK_STEPS` run one other seed or length.
#[test]
fn no_session_is_ever_told_an_old_value() {
    let steps: usize = std::env::var("AES70_LOCK_STEPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_500);
    let seeds: Vec<u64> = match std::env::var("AES70_LOCK_SEED") {
        Ok(s) => vec![s.parse().expect("a seed")],
        Err(_) => seeds(1, 40).collect(),
    };
    let mut told = 0usize;
    let mut after_a_lock = 0usize;
    for seed in seeds {
        let (t, l) = one_random_run(seed, steps);
        told += t;
        after_a_lock += l;
    }
    // The run must reach what it is about, or it proves nothing.
    assert!(told > 1_000, "only {told} values were told");
    assert!(
        after_a_lock > 100,
        "only {after_a_lock} values were sent at a lock's end"
    );
}

/// One run; the values told, and those told by a step that changed no gain
/// (so sent late: at a lock's end).
fn one_random_run(seed: u64, steps: usize) -> (usize, usize) {
    let mut rng = Rng(seed);
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let handles: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|role| dev.add(dev.root(), role, TestGain(0.0)).unwrap())
        .collect();
    let gains: Vec<u32> = handles.iter().map(|h| h.ono()).collect();
    let manager = dev.device_manager().ono();
    let mut present: std::collections::BTreeMap<u32, f32> =
        gains.iter().map(|&g| (g, 0.0)).collect();
    let mut peers: Vec<Peer> = (0..3).map(|_| Peer::connect(&mut dev)).collect();
    let mut next = 0.0f32;
    let mut told = 0usize;
    let mut after_a_lock = 0usize;
    let mut trail: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    for step in 0..steps {
        let p = rng.below(peers.len());
        let g = gains[rng.below(gains.len())];
        // A lock is on a gain, or now and then on the device manager.
        let lockable = if rng.below(4) == 0 { manager } else { g };
        let mut changed = false;
        let what = match rng.below(15) {
            0 | 1 => {
                next += 1.0;
                if set_gain(&mut peers[p], &mut dev, g, next).is_ok() {
                    present.insert(g, next);
                    changed = true;
                }
                format!("session {p} sets {g} to {next}")
            }
            2 => {
                next += 1.0;
                let h = handles[gains.iter().position(|&o| o == g).unwrap()];
                dev.with(h, |t, cx| t.set_gain(cx, next)).unwrap();
                present.insert(g, next);
                changed = true;
                format!("the device sets {g} to {next}")
            }
            3 | 4 => {
                let r = lock_no_read_write(&mut peers[p], &mut dev, lockable);
                format!("session {p} locks {lockable}: {r:?}")
            }
            5 => {
                let r = lock_no_write(&mut peers[p], &mut dev, lockable);
                format!("session {p} locks {lockable} against writing: {r:?}")
            }
            6 | 7 => {
                let r = unlock(&mut peers[p], &mut dev, lockable);
                format!("session {p} unlocks {lockable}: {r:?}")
            }
            8 => format!(
                "the device releases {lockable}: {}",
                dev.release_lock(lockable)
            ),
            9 => {
                let r = subscribe_to_gain(&mut peers[p], &mut dev, g);
                format!("session {p} subscribes to the gain of {g}: {r:?}")
            }
            10 => {
                let r = try_subscribe(&mut peers[p], &mut dev, g);
                format!("session {p} subscribes to the changes of {g}: {r:?}")
            }
            11 => {
                let r = unsubscribe_from_gain(&mut peers[p], &mut dev, g);
                format!("session {p} unsubscribes from the gain of {g}: {r:?}")
            }
            12 => {
                let r = unsubscribe(&mut peers[p], &mut dev, g);
                format!("session {p} unsubscribes from the changes of {g}: {r:?}")
            }
            13 => {
                let r = if rng.below(2) == 0 {
                    disable_notifications(&mut peers[p], &mut dev)
                } else {
                    enable_notifications(&mut peers[p], &mut dev)
                };
                format!("session {p} turns notifications off or on: {r:?}")
            }
            _ => {
                // Rarely: the session ends, and another takes its place.
                if rng.below(4) == 0 {
                    dev.disconnect(peers[p].session());
                    peers[p] = Peer::connect(&mut dev);
                    format!("session {p} ends; a new one connects")
                } else {
                    "nothing".to_string()
                }
            }
        };
        trail.push_back(format!("{step}: {what}"));
        if trail.len() > 30 {
            trail.pop_front();
        }
        for (i, peer) in peers.iter_mut().enumerate() {
            for (ono, value) in gains_told(peer, &mut dev) {
                told += 1;
                if !changed {
                    after_a_lock += 1;
                }
                assert_eq!(
                    value,
                    present[&ono],
                    "seed {seed}, step {step}: session {i} was told {ono} is {value}, \
                     but it is {}. The last steps:\n{}",
                    present[&ono],
                    trail.iter().cloned().collect::<Vec<_>>().join("\n")
                );
            }
        }
    }
    (told, after_a_lock)
}
