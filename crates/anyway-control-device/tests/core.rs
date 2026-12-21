// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The device core: tree, sessions, command handling, root block and
//! device manager, driven through `testing::Peer` and raw bytes.

use anyway_control_device::generated::*;
use anyway_control_device::testing::Peer;
use anyway_control_device::{impl_object, AddError, Block, Context, Device, DeviceInfo, Limits};
use anyway_control_model::{
    oca_root, oca_subscription_manager, EventId, MethodId, OcaBlockMember, OcaClassID,
    OcaClassIdentification, OcaDB, OcaEvent, OcaEventID, OcaLockState, OcaManagerDescriptor,
    OcaManufacturer, OcaNotificationDeliveryMode, OcaObjectIdentification, OcaProduct, OcaStatus,
    OCA_BLOCK,
};
use anyway_control_ocp1::{decode_pdu, encode_pdu, Command, KeepAlive, Pdu};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

// A counting global allocator, as in anyway-control-ocp1's hostile test: it measures
// what one thread allocates while `measure` runs, so tests can run side by
// side.

/// Bytes allocated and not yet freed since counting began, and the highest
/// that reached; `None` when counting is off.
#[derive(Clone, Copy)]
struct Stats {
    live: isize,
    peak: isize,
}

thread_local! {
    static STATS: Cell<Option<Stats>> = const { Cell::new(None) };
}

fn record(delta: isize) {
    let _ = STATS.try_with(|cell| {
        if let Some(mut s) = cell.get() {
            s.live += delta;
            s.peak = s.peak.max(s.live);
            cell.set(Some(s));
        }
    });
}

struct Counting;

// SAFETY: every call is passed on to `System` unchanged; the counters are
// thread-local cells that never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize);
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize);
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(-(layout.size() as isize));
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size as isize - layout.size() as isize);
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Runs `f`; the peak of what this thread allocated meanwhile, in bytes.
fn peak_allocation(f: impl FnOnce()) -> usize {
    STATS.with(|cell| cell.set(Some(Stats { live: 0, peak: 0 })));
    f();
    let s = STATS
        .with(|cell| cell.replace(None))
        .expect("counting was on");
    s.peak.max(0) as usize
}

fn m(level: u16, index: u16) -> MethodId {
    MethodId { level, index }
}

fn info() -> DeviceInfo {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Anyway Audio".into();
    info.serial = "0001".into();
    info.name = "Amp 1".into();
    info.version = "0.1".into();
    info
}

fn device() -> Device {
    Device::new(info(), Limits::default())
}

/// A gain: a non-block object for the tests.
struct G(f32);
impl OcaRoot for G {}
impl OcaWorker for G {}
impl OcaActuator for G {}
impl OcaGain for G {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 12.0))
    }
}
impl_object!(G, OcaGain, anyway_control_model::OCA_GAIN);

/// The bytes of one command PDU holding `commands` as (handle, target, method).
fn command_pdu(response_required: bool, commands: &[(u32, u32, MethodId)]) -> Vec<u8> {
    let messages = commands
        .iter()
        .map(|&(handle, target, method)| Command {
            handle,
            target,
            method,
            param_count: 0,
            params: &[],
        })
        .collect();
    let mut out = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required,
            messages,
        },
        &mut out,
    )
    .unwrap();
    out
}

#[test]
fn class_identification_of_root_block() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let (id,): (OcaClassIdentification,) = p.call(&mut dev, 100, m(1, 1), &()).unwrap();
    assert_eq!(id.class_id, OcaClassID(vec![1, 1, 3]));
    assert_eq!(id.class_version, OCA_BLOCK.version);
}

#[test]
fn unknown_object_is_bad_ono() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let r: Result<(OcaClassIdentification,), _> = p.call(&mut dev, 9999, m(1, 1), &());
    assert_eq!(r, Err(OcaStatus::BadONo));
}

/// The root block's Role is empty (AES70-1-2024 8.3.1 reserves the empty
/// value for the root block).
#[test]
fn root_block_role_is_empty() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let (role,): (String,) = p.call(&mut dev, 100, m(1, 5), &()).unwrap();
    assert_eq!(role, "");
}

#[test]
fn root_level_role_lockable_and_unknown_method() {
    let mut dev = device();
    let ch1 = dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let (role,): (String,) = p.call(&mut dev, ch1.ono(), m(1, 5), &()).unwrap();
    assert_eq!(role, "Ch 1");
    let (lockable,): (bool,) = p.call(&mut dev, ch1.ono(), m(1, 2), &()).unwrap();
    assert!(lockable);
    let r: Result<(), _> = p.call(&mut dev, ch1.ono(), m(1, 99), &());
    assert_eq!(r, Err(OcaStatus::BadMethod));
    // A parameter claimed with no bytes behind it.
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: true,
            messages: vec![Command {
                handle: 9,
                target: 100,
                method: m(1, 1),
                param_count: 1,
                params: &[],
            }],
        },
        &mut pdu,
    )
    .unwrap();
    let back = p.send_raw(&mut dev, &pdu);
    let Pdu::Responses(rs) = decode_pdu(&back[0]).unwrap().pdu else {
        panic!("not a response PDU")
    };
    assert_eq!(rs[0].status, OcaStatus::ParameterError as u8);
}

#[test]
fn members_listed_in_order() {
    let mut dev = device();
    let ch1 = dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
    let ch2 = dev.add(dev.root(), "Ch 2", Block::new()).unwrap();
    let inner = dev.add(ch1, "Inner", Block::new()).unwrap();
    assert_eq!((ch1.ono(), ch2.ono(), inner.ono()), (4096, 4097, 4098));

    let mut p = Peer::connect(&mut dev);
    let (flat,): (Vec<OcaObjectIdentification>,) = p.call(&mut dev, 100, m(3, 5), &()).unwrap();
    let onos: Vec<u32> = flat.iter().map(|o| o.o_no).collect();
    assert_eq!(onos, [4096, 4097]);
    assert_eq!(
        flat[0].class_identification.class_id,
        OcaClassID(vec![1, 1, 3])
    );

    let (deep,): (Vec<OcaBlockMember>,) = p.call(&mut dev, 100, m(3, 6), &()).unwrap();
    let got: Vec<(u32, u32)> = deep
        .iter()
        .map(|b| {
            (
                b.member_object_identification.o_no,
                b.container_object_number,
            )
        })
        .collect();
    assert_eq!(got, [(4096, 100), (4098, 4096), (4097, 100)]);

    // The tree as local code sees it.
    let tree = dev.tree();
    assert_eq!(tree.children(100), [4096, 4097]);
    assert_eq!(tree.parent(4098), Some(4096));
    assert_eq!(tree.role(4097), Some("Ch 2"));
    assert_eq!(tree.class(4098).map(|c| c.name), Some("OcaBlock"));
    // Managers are not members of the root block.
    assert_eq!(tree.parent(1), None);
}

/// Review Focus 4: 3.5 and 3.6 answer in their current forms (object
/// identifications; block members), pinned byte for byte.
#[test]
fn alias_ids_answer_current_form() {
    let mut dev = device();
    dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);

    let back = p.send_raw(&mut dev, &command_pdu(true, &[(7, 100, m(3, 5))]));
    #[rustfmt::skip]
    let want_3_5: &[u8] = &[
        0x3B, 0, 1, 0, 0, 0, 0x23, 3, 0, 1,     // header: size 35, responses, 1 message
        0, 0, 0, 0x1A, 0, 0, 0, 7, 0, 1,        // size 26, handle 7, OK, 1 parameter
        0, 1,                                   // one item
        0, 0, 0x10, 0,                          // object 4096
        0, 3, 0, 1, 0, 1, 0, 3,                 // class ID 1.1.3
        0, 3,                                   // class version 3
    ];
    assert_eq!(back, [want_3_5.to_vec()]);

    let back = p.send_raw(&mut dev, &command_pdu(true, &[(8, 100, m(3, 6))]));
    #[rustfmt::skip]
    let want_3_6: &[u8] = &[
        0x3B, 0, 1, 0, 0, 0, 0x27, 3, 0, 1,     // header: size 39, responses, 1 message
        0, 0, 0, 0x1E, 0, 0, 0, 8, 0, 1,        // size 30, handle 8, OK, 1 parameter
        0, 1,                                   // one item
        0, 0, 0x10, 0,                          // object 4096
        0, 3, 0, 1, 0, 1, 0, 3,                 // class ID 1.1.3
        0, 3,                                   // class version 3
        0, 0, 0, 100,                           // container: the root block
    ];
    assert_eq!(back, [want_3_6.to_vec()]);
}

/// Review Focus 2.
#[test]
fn several_commands_one_pdu() {
    let mut dev = device();
    dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
    let mut p = Peer::connect(&mut dev);
    let cmds = [(1, 100, m(1, 1)), (2, 9999, m(1, 1)), (3, 100, m(3, 5))];

    let back = p.send_raw(&mut dev, &command_pdu(true, &cmds));
    assert_eq!(back.len(), 1, "one response PDU");
    let Pdu::Responses(rs) = decode_pdu(&back[0]).unwrap().pdu else {
        panic!("not a response PDU")
    };
    let got: Vec<(u32, u8)> = rs.iter().map(|r| (r.handle, r.status)).collect();
    assert_eq!(
        got,
        [
            (1, OcaStatus::OK as u8),
            (2, OcaStatus::BadONo as u8),
            (3, OcaStatus::OK as u8)
        ]
    );

    // No response wanted: the commands still run (the rename takes effect)
    // and nothing is sent.
    let mut buf = Vec::new();
    let rename =
        Command::with_params(4, 1, m(3, 5), &(String::from("Quiet rename"),), &mut buf).unwrap();
    let mut messages: Vec<Command<'_>> = cmds
        .iter()
        .map(|&(handle, target, method)| Command {
            handle,
            target,
            method,
            param_count: 0,
            params: &[],
        })
        .collect();
    messages.push(rename);
    let mut pdu = Vec::new();
    encode_pdu(
        &Pdu::Commands {
            response_required: false,
            messages,
        },
        &mut pdu,
    )
    .unwrap();
    let back = p.send_raw(&mut dev, &pdu);
    assert!(back.is_empty());
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    assert!(out.is_empty());
    let (name,): (String,) = p.call(&mut dev, 1, m(3, 4), &()).unwrap();
    assert_eq!(name, "Quiet rename");
}

/// One PDU of thousands of commands each answered with the whole tree: once
/// the answers pass `max_queued_bytes`, the session is closed and the rest
/// is not executed, so memory stays bounded by the limit and the input.
#[test]
fn answers_past_queue_limit_close_the_session() {
    const LIMIT: usize = 4096;
    let mut limits = Limits::default();
    limits.max_queued_bytes = LIMIT;
    let mut dev = Device::new(info(), limits);
    for i in 0..40 {
        dev.add(dev.root(), &format!("Ch {i}"), Block::new())
            .unwrap();
    }
    let a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    // 3,000 recursive listings of about 720 bytes each: some 2 MB of answers.
    let cmds: Vec<(u32, u32, MethodId)> = (0..3000).map(|h| (h, 100, m(3, 6))).collect();
    let pdu = command_pdu(true, &cmds);

    let peak = peak_allocation(|| dev.receive(a.session(), &pdu, 0));
    assert!(!dev.is_open(a.session()));
    let bound = 4 * (LIMIT + pdu.len());
    println!("input {} B, peak {peak} B, bound {bound} B", pdu.len());
    assert!(
        peak <= bound,
        "peak {peak} B, bound {bound} B (input {} B)",
        pdu.len()
    );

    let (id,): (OcaClassIdentification,) = b.call(&mut dev, 100, m(1, 1), &()).unwrap();
    assert_eq!(id.class_id, OcaClassID(vec![1, 1, 3]));
}

/// Answers that stay within the limit are sent; what is already queued for
/// the session counts towards it.
#[test]
fn queued_bytes_count_towards_the_limit() {
    let mut limits = Limits::default();
    limits.max_queued_bytes = 100;
    let mut dev = Device::new(info(), limits);
    let p = Peer::connect(&mut dev);
    // 100 / 1.1 is answered with a 30-byte response PDU.
    let one = command_pdu(true, &[(1, 100, m(1, 1))]);
    for _ in 0..3 {
        dev.receive(p.session(), &one, 0);
    }
    assert!(dev.is_open(p.session()));
    let mut out = Vec::new();
    dev.transmit(p.session(), &mut out);
    assert_eq!(out.len(), 3 * 30);
    // Not reading: 90 queued again, then the next answer would pass 100.
    for _ in 0..3 {
        dev.receive(p.session(), &one, 0);
    }
    assert!(dev.is_open(p.session()));
    dev.receive(p.session(), &one, 0);
    assert!(!dev.is_open(p.session()));
}

#[test]
fn garbage_closes_only_that_session() {
    let mut dev = device();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    dev.receive(a.session(), &[0x3B, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF], 0);
    let mut x: u32 = 0x1234_5678;
    let noise: Vec<u8> = (0..32)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect();
    dev.receive(a.session(), &noise, 0);
    assert!(!dev.is_open(a.session()));
    let mut out = Vec::new();
    dev.transmit(a.session(), &mut out);
    assert!(out.is_empty());

    assert!(dev.is_open(b.session()));
    let (id,): (OcaClassIdentification,) = b.call(&mut dev, 100, m(1, 1), &()).unwrap();
    assert_eq!(id.class_id, OcaClassID(vec![1, 1, 3]));
    let _ = &mut a;
}

#[test]
fn undecodable_pdu_closes_the_session() {
    let mut dev = device();
    let p = Peer::connect(&mut dev);
    // A well-framed command PDU whose one message claims a size of 3.
    let pdu = [0x3B, 0, 1, 0, 0, 0, 13, 1, 0, 1, 0, 0, 0, 3];
    dev.receive(p.session(), &pdu, 0);
    assert!(!dev.is_open(p.session()));
}

#[test]
fn max_sessions() {
    let mut limits = Limits::default();
    limits.max_sessions = 2;
    let mut dev = Device::new(info(), limits);
    let a = dev.connect(0).unwrap().session;
    let _b = dev.connect(0).unwrap();
    assert_eq!(dev.connect(0), None);
    dev.disconnect(a);
    assert!(!dev.is_open(a));
    let c = dev.connect(0).unwrap().session;
    assert_ne!(c, a);
}

/// A device of two seats whose idle rule is `min_idle` ms.
fn two_seats(min_idle: u64) -> Device {
    two_seats_trusting(min_idle, Limits::default().max_trusted_keep_alive_ms)
}

/// Two seats, a heartbeat up to `trusted` ms shielding its session.
fn two_seats_trusting(min_idle: u64, trusted: u64) -> Device {
    let mut limits = Limits::default();
    limits.max_sessions = 2;
    limits.min_idle_evict_ms = min_idle;
    limits.max_trusted_keep_alive_ms = trusted;
    Device::new(info(), limits)
}

/// One command PDU calling GetRole (1.5) on the root block.
fn get_role_pdu(handle: u32) -> Vec<u8> {
    command_pdu(true, &[(handle, 100, oca_root::GET_ROLE)])
}

/// The bytes of the keep-alive PDU carrying `k`.
fn keep_alive_bytes(k: KeepAlive) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(&Pdu::KeepAlive(k), &mut out).unwrap();
    out
}

/// A keep-alive PDU of interval 0 in the seconds form, which `encode_pdu`
/// refuses to write.
const KEEP_ALIVE_ZERO: [u8; 12] = [0x3b, 0, 1, 0, 0, 0, 11, 4, 0, 1, 0, 0];

#[test]
fn sessions_open_counts_the_open_sessions() {
    let mut dev = two_seats(30_000);
    assert_eq!(dev.sessions_open(), 0);
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    assert_eq!(dev.sessions_open(), 2);
    assert_eq!(dev.connect(0), None);
    assert_eq!(dev.sessions_open(), 2);
    let c = dev.connect(30_000).unwrap();
    assert_eq!(c.evicted, Some(a));
    assert_eq!(dev.sessions_open(), 2);
    dev.disconnect(b);
    dev.disconnect(c.session);
    assert_eq!(dev.sessions_open(), 0);
}

#[test]
fn grants_lists_each_open_session_with_its_peer() {
    use anyway_control_device::{Grant, Principal, Role, Via};
    let mut dev = two_seats(30_000);
    let phone: std::net::SocketAddr = "192.0.2.7:50123".parse().unwrap();
    let with_peer = Grant::new(Principal::anonymous(), Role::Operator, Via::Tcp).with_peer(phone);
    let a = dev.connect_as(0, with_peer).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    let peers: Vec<_> = dev.grants().map(|(s, g)| (s, g.peer)).collect();
    assert_eq!(peers, [(a, Some(phone)), (b, None)]);
    dev.disconnect(a);
    let left: Vec<_> = dev.grants().map(|(s, _)| s).collect();
    assert_eq!(left, [b]);
}

#[test]
fn keep_alive_ms_is_each_sessions_interval_as_it_stands() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap().session;
    assert_eq!(dev.keep_alive_ms(a), None);
    dev.receive(a, &keep_alive_bytes(KeepAlive::Seconds(10)), 0);
    assert_eq!(dev.keep_alive_ms(a), Some(10_000));
    dev.receive(a, &keep_alive_bytes(KeepAlive::Millis(60_000)), 1);
    assert_eq!(dev.keep_alive_ms(a), Some(60_000));
    dev.receive(a, &KEEP_ALIVE_ZERO, 2);
    assert_eq!(dev.keep_alive_ms(a), None, "0 turns it off");
    dev.disconnect(a);
    assert_eq!(dev.keep_alive_ms(a), None, "closed");
}

#[test]
fn full_table_refuses_while_everyone_is_fresh() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap();
    assert_eq!(a.evicted, None);
    dev.connect(0).unwrap();
    assert_eq!(dev.connect(29_999), None);
    assert!(dev.is_open(a.session));
}

#[test]
fn full_table_evicts_the_longest_silent_session_without_heartbeat() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    dev.receive(b, &get_role_pdu(1), 10_000); // any whole command PDU: b was heard at 10 s
    let c = dev.connect(30_000).unwrap();
    assert_eq!(c.evicted, Some(a));
    assert!(!dev.is_open(a) && dev.is_open(b) && dev.is_open(c.session));
    assert_eq!(dev.connect(39_999), None); // b silent 29_999 ms, c fresh
    assert_eq!(dev.connect(40_000).unwrap().evicted, Some(b));
}

#[test]
fn a_tie_evicts_the_lowest_session_id() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    assert!(a < b);
    assert_eq!(dev.connect(30_000).unwrap().evicted, Some(a));
    assert!(dev.is_open(b));
}

#[test]
fn a_session_with_a_heartbeat_is_never_evicted() {
    let mut dev = two_seats_trusting(30_000, 600_000); // 600 s trusted
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    dev.receive(a, &keep_alive_bytes(KeepAlive::Seconds(600)), 0);
    let c = dev.connect(60_000).unwrap();
    assert_eq!(c.evicted, Some(b)); // not a, though just as silent
    dev.receive(
        c.session,
        &keep_alive_bytes(KeepAlive::Seconds(600)),
        60_000,
    );
    assert_eq!(dev.connect(200_000), None); // both have a heartbeat: nobody to evict
    assert!(dev.is_open(a));
}

#[test]
fn a_heartbeat_turned_off_makes_a_session_evictable_again() {
    let mut dev = two_seats_trusting(30_000, 600_000); // 600 s trusted
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    dev.receive(a, &keep_alive_bytes(KeepAlive::Seconds(600)), 0);
    dev.receive(b, &keep_alive_bytes(KeepAlive::Seconds(600)), 0);
    assert_eq!(dev.connect(500), None); // both have a heartbeat
    dev.receive(a, &KEEP_ALIVE_ZERO, 1_000);
    assert!(dev.is_open(a));
    assert_eq!(dev.connect(30_999), None); // a silent 29_999 ms
    let c = dev.connect(31_000).unwrap();
    assert_eq!(c.evicted, Some(a));
    assert!(dev.is_open(b));
}

/// A heartbeat longer than `Limits::max_trusted_keep_alive_ms` (default
/// 60 s) does not shield its session: in a full table it is evictable as
/// a session without one. Here a session that announced 65535 s and then
/// fell silent for over 30 s gives way to a newcomer, while a session
/// that keeps to a 10 s heartbeat does not.
#[test]
fn a_heartbeat_longer_than_trusted_does_not_hold_a_seat() {
    let mut dev = two_seats(30_000);
    let long = dev.connect(0).unwrap().session;
    let kept = dev.connect(0).unwrap().session;
    dev.receive(long, &keep_alive_bytes(KeepAlive::Seconds(65535)), 0);
    for t in [0, 10_000, 20_000] {
        dev.receive(kept, &keep_alive_bytes(KeepAlive::Seconds(10)), t);
    }
    assert_eq!(dev.connect(29_999), None); // long silent 29_999 ms
    dev.receive(kept, &keep_alive_bytes(KeepAlive::Seconds(10)), 30_000);
    let c = dev.connect(30_001).unwrap();
    assert_eq!(c.evicted, Some(long));
    assert!(!dev.is_open(long) && dev.is_open(kept) && dev.is_open(c.session));
}

/// Sessions that keep to a heartbeat within the trusted length are never
/// evicted, however full the table.
#[test]
fn a_kept_heartbeat_within_trusted_holds_its_seat() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    for t in (0..=60_000).step_by(10_000) {
        dev.receive(a, &keep_alive_bytes(KeepAlive::Seconds(10)), t);
        dev.receive(b, &keep_alive_bytes(KeepAlive::Millis(60_000)), t);
    }
    assert_eq!(dev.connect(65_000), None);
    assert!(dev.is_open(a) && dev.is_open(b));
}

/// The rule looks only at sessions it may take: a trusted session silent
/// longest is passed over, and an untrusted one fresher than
/// `min_idle_evict_ms` is not taken yet, so the newcomer is refused.
#[test]
fn a_trusted_quiet_session_is_passed_over_and_a_fresh_untrusted_one_kept() {
    let mut dev = two_seats_trusting(30_000, 600_000);
    let trusted = dev.connect(0).unwrap().session;
    let untrusted = dev.connect(0).unwrap().session;
    dev.receive(trusted, &keep_alive_bytes(KeepAlive::Seconds(600)), 0);
    dev.receive(
        untrusted,
        &keep_alive_bytes(KeepAlive::Seconds(601)),
        20_000,
    );
    // trusted silent 40 s, untrusted 20 s: nobody may be taken.
    assert_eq!(dev.connect(40_000), None);
    assert!(dev.is_open(trusted) && dev.is_open(untrusted));
    assert_eq!(dev.connect(50_000).unwrap().evicted, Some(untrusted));
}

/// The limit is inclusive: Millis(60_000) is trusted, Millis(60_001) is
/// not.
#[test]
fn a_heartbeat_of_exactly_the_limit_is_trusted() {
    let mut dev = two_seats(30_000);
    let at = dev.connect(0).unwrap().session;
    let over = dev.connect(0).unwrap().session;
    dev.receive(at, &keep_alive_bytes(KeepAlive::Millis(60_000)), 0);
    dev.receive(over, &keep_alive_bytes(KeepAlive::Millis(60_001)), 0);
    let c = dev.connect(30_000).unwrap();
    assert_eq!(c.evicted, Some(over));
    // Now only the trusted one and the fresh newcomer: nobody to take.
    dev.receive(
        c.session,
        &keep_alive_bytes(KeepAlive::Millis(60_000)),
        30_000,
    );
    assert_eq!(dev.connect(59_999), None);
    assert!(dev.is_open(at));
}

/// The threshold is the device's: raised, a 65535 s heartbeat is trusted
/// again.
#[test]
fn the_trusted_keep_alive_length_is_a_limit() {
    let mut limits = Limits::default();
    limits.max_sessions = 1;
    limits.max_trusted_keep_alive_ms = 65_535_000;
    let mut dev = Device::new(info(), limits);
    let a = dev.connect(0).unwrap().session;
    dev.receive(a, &keep_alive_bytes(KeepAlive::Seconds(65535)), 0);
    assert_eq!(dev.connect(3_600_000), None);
    assert_eq!(Limits::default().max_trusted_keep_alive_ms, 60_000);
}

#[test]
fn room_left_means_nobody_is_evicted() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(3_600_000).unwrap();
    assert_eq!(b.evicted, None);
    assert!(dev.is_open(a) && dev.is_open(b.session));
}

#[test]
fn eviction_frees_what_the_session_held() {
    let mut limits = Limits::default();
    limits.max_sessions = 2;
    let mut dev = Device::new(info(), limits);
    let g = dev.add(dev.root(), "gain", G(0.0)).unwrap().ono();
    let mut a = Peer::connect(&mut dev);
    let mut b = Peer::connect(&mut dev);
    let () = a
        .call(&mut dev, g, oca_root::SET_LOCK_NO_READ_WRITE, &())
        .unwrap();
    subscribe_changes(&mut a, &mut dev, 100);
    assert_eq!(dev.subscriptions_held(a.session()), 1);
    b.now = 10_000;
    subscribe_changes(&mut b, &mut dev, g);
    b.take_notifications();
    let c = dev.connect(30_000).unwrap();
    assert_eq!(c.evicted, Some(a.session()));
    assert!(!dev.is_open(a.session()));
    assert_eq!(dev.subscriptions_held(a.session()), 0);
    assert_eq!(dev.tree().lock(g).1, None);
    b.poll(&mut dev);
    let mut states = Vec::new();
    for pdu in b.take_notifications() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("a new-style notification")
        };
        for n in ns {
            assert_eq!(n.emitter, g);
            // Property 1.6 (LockState), its value, change type CurrentChanged.
            if let [0, 1, 0, 6, state, 1] = n.data {
                states.push(*state);
            }
        }
    }
    assert_eq!(states, [OcaLockState::NoLock as u8]);
}

/// Subscribes `p` to event 1.1 (PropertyChanged) of `ono`, new style.
fn subscribe_changes(p: &mut Peer, dev: &mut Device, ono: u32) {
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
            anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER,
            oca_subscription_manager::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
}

#[test]
fn device_manager_answers() {
    let mut dev = device();
    let mut p = Peer::connect(&mut dev);
    let (name,): (String,) = p.call(&mut dev, 1, m(3, 4), &()).unwrap();
    assert_eq!(name, "Amp 1");
    let () = p
        .call(&mut dev, 1, m(3, 5), &(String::from("Stage left"),))
        .unwrap();
    let (name,): (String,) = p.call(&mut dev, 1, m(3, 4), &()).unwrap();
    assert_eq!(name, "Stage left");
    let (serial,): (String,) = p.call(&mut dev, 1, m(3, 3), &()).unwrap();
    assert_eq!(serial, "0001");

    let (managers,): (Vec<OcaManagerDescriptor>,) = p.call(&mut dev, 1, m(3, 19), &()).unwrap();
    assert_eq!(
        managers,
        [
            OcaManagerDescriptor {
                object_number: 1,
                name: "DeviceManager".into(),
                class_id: OcaClassID(vec![1, 3, 1]),
                class_version: anyway_control_model::OCA_DEVICE_MANAGER.version,
            },
            OcaManagerDescriptor {
                object_number: 4,
                name: "SubscriptionManager".into(),
                class_id: OcaClassID(vec![1, 3, 4]),
                class_version: anyway_control_model::OCA_SUBSCRIPTION_MANAGER.version,
            },
        ]
    );
    let (manufacturer,): (anyway_control_model::OcaManufacturer,) =
        p.call(&mut dev, 1, m(3, 21), &()).unwrap();
    assert_eq!(manufacturer.name, "Anyway Audio");
    let (product,): (anyway_control_model::OcaProduct,) =
        p.call(&mut dev, 1, m(3, 22), &()).unwrap();
    assert_eq!(
        (product.name.as_str(), product.revision_level.as_str()),
        ("Virtual Amp", "0.1")
    );
    // Not provided: answers NotImplemented.
    let r: Result<(), _> = p.call(&mut dev, 1, m(3, 16), &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
}

#[test]
fn local_rename_through_with() {
    let mut dev = device();
    let dm = dev.device_manager();
    dev.with(dm, |d, cx| d.set_device_name(cx, "Renamed".into()))
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    let (name,): (String,) = p.call(&mut dev, 1, m(3, 4), &()).unwrap();
    assert_eq!(name, "Renamed");
}

#[test]
fn add_errors() {
    let mut dev = device();
    assert_eq!(
        dev.add_at(dev.root(), 50, "x", Block::new()).err(),
        Some(AddError::ReservedObjectNumber)
    );
    assert_eq!(
        dev.add_at(dev.root(), 0, "x", Block::new()).err(),
        Some(AddError::ReservedObjectNumber)
    );
    // The empty role is the root block's alone.
    assert_eq!(
        dev.add(dev.root(), "", Block::new()).err(),
        Some(AddError::EmptyRole)
    );
    assert_eq!(
        dev.add_at(dev.root(), 5001, "", Block::new()).err(),
        Some(AddError::EmptyRole)
    );
    assert!(dev.tree().class(5001).is_none());
    let h = dev.add_at(dev.root(), 5000, "x", Block::new()).unwrap();
    assert_eq!(h.ono(), 5000);
    assert_eq!(
        dev.add_at(dev.root(), 5000, "y", Block::new()).err(),
        Some(AddError::ObjectNumberInUse)
    );
    assert_eq!(
        dev.add_at(dev.root(), 100, "y", Block::new()).err(),
        Some(AddError::ObjectNumberInUse)
    );

    // Handles from another device: a parent that is not here, and one that
    // is here but not a block.
    let mut other = device();
    let far = other
        .add_at(other.root(), 6000, "far", Block::new())
        .unwrap();
    assert_eq!(
        dev.add(far, "y", Block::new()).err(),
        Some(AddError::UnknownParent)
    );
    let gain_parent = other.add_at(other.root(), 7000, "b", Block::new()).unwrap();
    dev.add_at(dev.root(), 7000, "gain", G(0.0)).unwrap();
    assert_eq!(
        dev.add(gain_parent, "y", Block::new()).err(),
        Some(AddError::NotABlock)
    );
}

#[test]
fn automatic_numbers_skip_used_ones() {
    let mut dev = device();
    dev.add_at(dev.root(), 4096, "a", Block::new()).unwrap();
    let b = dev.add(dev.root(), "b", G(1.0)).unwrap();
    assert_eq!(b.ono(), 4097);
    let mut p = Peer::connect(&mut dev);
    let (g, _, _): (f32, f32, f32) = p.call(&mut dev, 4097, m(4, 1), &()).unwrap();
    assert_eq!(g, 1.0);
}

/// Identity strings given by local code are cut to 255 bytes (at a
/// character boundary) and every device-manager getter still answers.
#[test]
fn long_identity_is_cut() {
    use anyway_control_model::oca_device_manager as dm;
    let long = "x".repeat(70_000);
    let accents = "é".repeat(70_000);
    let mut dev = Device::new(
        {
            let mut info = DeviceInfo::default();
            info.model = long.clone();
            info.manufacturer = accents.clone();
            info.serial = long.clone();
            info.name = long.clone();
            info.version = long.clone();
            info
        },
        Limits::default(),
    );
    let mut p = Peer::connect(&mut dev);
    let dm_ono = anyway_control_model::object_numbers::DEVICE_MANAGER;
    let (serial,): (String,) = p
        .call(&mut dev, dm_ono, dm::GET_SERIAL_NUMBER, &())
        .unwrap();
    assert_eq!(serial.len(), 255);
    let (name,): (String,) = p.call(&mut dev, dm_ono, dm::GET_DEVICE_NAME, &()).unwrap();
    assert_eq!(name.len(), 255);
    let (m,): (OcaManufacturer,) = p.call(&mut dev, dm_ono, dm::GET_MANUFACTURER, &()).unwrap();
    assert_eq!(m.name.len(), 254);
    assert!(m.name.chars().all(|c| c == 'é'));
    let (pr,): (OcaProduct,) = p.call(&mut dev, dm_ono, dm::GET_PRODUCT, &()).unwrap();
    assert_eq!(pr.name.len(), 255);
    assert_eq!(pr.model_id.len(), 255);
    assert_eq!(pr.revision_level.len(), 255);
    assert_eq!(pr.brand_name.len(), 254);
    // A device name set over the network past the limit is refused.
    let r: Result<(), OcaStatus> =
        p.call(&mut dev, dm_ono, dm::SET_DEVICE_NAME, &("n".repeat(256),));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    let (name2,): (String,) = p.call(&mut dev, dm_ono, dm::GET_DEVICE_NAME, &()).unwrap();
    assert_eq!(name2, name);
}

/// A role given by local code is cut to 255 bytes at a character boundary.
#[test]
fn long_role_is_cut() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let h = dev.add(dev.root(), &"é".repeat(300), Block::new()).unwrap();
    assert_eq!(dev.tree().role(h.ono()).unwrap().len(), 254);
}

#[test]
fn dropped_events_are_counted_device_wide() {
    let mut dev = device();
    let g = dev.add(dev.root(), "gain", G(0.0)).unwrap();
    assert_eq!(dev.dropped_events(), 0);
    // A string longer than 65535 bytes cannot be encoded.
    dev.with(g, |_, cx| {
        cx.event(EventId { level: 1, index: 1 }, &"x".repeat(70_000))
    });
    dev.with(g, |_, cx| {
        cx.event(EventId { level: 1, index: 1 }, &"x".repeat(70_000))
    });
    assert_eq!(dev.dropped_events(), 2);
}

#[test]
fn core_rules_are_provisional() {
    let p = anyway_control_device::PROVISIONAL;
    for needle in [
        "above 5",
        "the root block's role is empty",
        "member of no block",
        "GetOcaVersion",
        "OcaProduct",
        "GetResetCause",
        "max_queued_bytes",
        "GetMessage answers",
        "the device manager's name in GetManagers",
        "before any other check of its header",
        "any non-zero protocol version",
        "a command that then fails",
        "answering every command DeviceError",
        "ROOT_BLOCK_ONO",
        "FIRST_FREE_ONO",
        "min_idle_evict_ms",
    ] {
        assert!(p.iter().any(|r| r.contains(needle)), "{needle}: {p:#?}");
    }
}

/// The README lists every Provisional rule, word for word.
#[test]
fn readme_lists_every_provisional_rule() {
    let readme = include_str!("../README.md");
    for rule in anyway_control_device::PROVISIONAL {
        assert!(
            readme.contains(&format!("- {rule}\n")),
            "missing from the README: {rule}"
        );
    }
}

/// AES70-1-2024 8.2: a manager has its own fixed number. A manager class
/// at another manager's number is refused; at its own it is added.
#[test]
fn a_manager_only_at_its_own_number() {
    use anyway_control_device::MediaClockManager;
    use anyway_control_model::object_numbers;
    let mut dev = device();
    let root = dev.root();
    assert_eq!(
        dev.add_at(
            root,
            object_numbers::FIRMWARE_MANAGER,
            "MediaClockManager",
            MediaClockManager::new(vec![]),
        )
        .err(),
        Some(AddError::WrongManager)
    );
    assert!(dev.tree().class(object_numbers::FIRMWARE_MANAGER).is_none());
    dev.add_at(
        root,
        object_numbers::MEDIA_CLOCK_MANAGER,
        "MediaClockManager",
        MediaClockManager::new(vec![]),
    )
    .unwrap();
}

/// AES70-1-2024 8.3.1: roles are unique within a block. A second member
/// with a role is refused, in another block it is fine, and with
/// `Limits::unique_roles` off (for other makers' trees) it is added.
#[test]
fn roles_are_unique_within_a_block() {
    let mut dev = device();
    let root = dev.root();
    let a = dev.add(root, "Ch 1", Block::new()).unwrap();
    assert_eq!(
        dev.add(root, "Ch 1", Block::new()).err(),
        Some(AddError::RoleInUse)
    );
    assert_eq!(
        dev.add_at(root, 7000, "Ch 1", Block::new()).err(),
        Some(AddError::RoleInUse)
    );
    assert!(dev.tree().class(7000).is_none());
    dev.add(a, "Ch 1", Block::new()).unwrap();
    // Roles are compared as stored: cut to the text limit.
    let long = "r".repeat(300);
    dev.add(root, &long, Block::new()).unwrap();
    assert_eq!(
        dev.add(root, &format!("{long}s"), Block::new()).err(),
        Some(AddError::RoleInUse)
    );
    assert!(Limits::default().unique_roles);
    let mut limits = Limits::default();
    limits.unique_roles = false;
    let mut dev = Device::new(DeviceInfo::default(), limits);
    let root = dev.root();
    dev.add(root, "Twin", Block::new()).unwrap();
    dev.add(root, "Twin", Block::new()).unwrap();
}

/// AES70-1-2024 6.2.2.5: an object whose class ID breaks the Lineage Key
/// rules is refused.
#[test]
fn a_class_id_breaking_the_rules_is_refused() {
    static BAD: anyway_control_model::ClassInfo = anyway_control_model::ClassInfo {
        name: "Bad",
        class_id: &[1, 1, 1, 5, 0x8001],
        version: 1,
        parent: Some(&anyway_control_model::OCA_GAIN),
        is_abstract: false,
        deprecated: false,
        properties: &[],
        methods: &[],
        events: &[],
    };
    struct Odd;
    impl OcaRoot for Odd {}
    impl OcaWorker for Odd {}
    impl OcaActuator for Odd {}
    impl OcaGain for Odd {}
    impl_object!(Odd, OcaGain, BAD);
    let mut dev = device();
    assert_eq!(
        dev.add(dev.root(), "odd", Odd).err(),
        Some(AddError::BadClassId(
            anyway_control_model::ClassIdError::DeprecatedIndex
        ))
    );
    assert_eq!(
        dev.add_at(dev.root(), 7001, "odd", Odd).err(),
        Some(AddError::BadClassId(
            anyway_control_model::ClassIdError::DeprecatedIndex
        ))
    );
}
