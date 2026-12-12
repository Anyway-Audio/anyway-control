//! Object locks, driven through `testing::Peer`: two sessions, one
//! holding a lock, the other refused.

use aes70_device::generated::*;
use aes70_device::testing::Peer;
use aes70_device::{impl_object, Context, Device, DeviceInfo, Limits, SessionId};
use aes70_model::{
    oca_gain, oca_root, oca_subscription_manager as sm, MethodId, OcaClassIdentification, OcaDB,
    OcaEvent, OcaEventID, OcaLockState, OcaNotificationDeliveryMode, OcaStatus,
};
use aes70_ocp1::{decode_pdu, KeepAlive, Pdu};

const SUBSCRIPTION_MANAGER: u32 = aes70_model::object_numbers::SUBSCRIPTION_MANAGER;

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
impl_object!(TestGain, OcaGain, aes70_model::OCA_GAIN);

/// A device holding one `TestGain` (object 4096).
fn device() -> (Device, u32) {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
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
    let event = OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = p
        .call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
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
    assert_eq!(id.class_version, aes70_model::OCA_GAIN.version);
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
    assert_eq!(role, "Root");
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
    // Objects are lockable by default, the root block included.
    let (lockable,): (bool,) = a.call(&mut dev, 100, m(1, 2), &()).unwrap();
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

/// Locks on several objects all end with their session; another session's
/// locks stay.
#[test]
fn closing_releases_only_that_sessions_locks() {
    let (mut dev, g) = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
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

#[test]
fn lock_rules_are_provisional() {
    let p = aes70_device::PROVISIONAL;
    for needle in [
        "belongs to the session",
        "LockNoReadWrite",
        "starts with Get",
        "not lockable",
        "Unlock",
        "kind",
        "Device::with",
        "LockState",
        "session ends",
    ] {
        assert!(p.iter().any(|r| r.contains(needle)), "{needle}: {p:#?}");
    }
}
