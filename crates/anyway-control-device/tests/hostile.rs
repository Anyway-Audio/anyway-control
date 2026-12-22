// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A seeded hostile-session test. A valid controller session on the full
//! virtual amp (connect, keep-alive, tree walk, subscriptions, sets, lock,
//! unlock) is recorded as bytes, then damaged in many ways (bit flips,
//! inserted, deleted and repeated bytes, truncation, a PDU repeated) and fed
//! in random chunks to a fresh session, beside one well-behaved session.
//!
//! Every round asserts that nothing panics; that whatever the device sends
//! the hostile session frames and decodes; that the well-behaved session
//! still gets correct answers (and is not locked out); and, with a counting
//! allocator, that once the hostile session is disconnected (and the names
//! and labels it may have changed are put back) the device holds exactly the
//! memory it held before the round, and that no round's peak passes twice
//! max_pdu_len + max_queued_bytes. A failing round prints its number and
//! the bytes.
//!
//! Deterministic: seed 11 and 20,000 rounds (about 3 s in a debug build);
//! `AES70_HOSTILE_SEED` and `AES70_HOSTILE_ROUNDS` change them.

use anyway_control_device::controls::{BitstringActuator, Gain, LevelSensor, Mute};
use anyway_control_device::generated::{OcaDeviceManager, OcaWorker};
use anyway_control_device::testing::Peer;
use anyway_control_device::{Block, Device, DeviceInfo, Handle, Limits};
use anyway_control_model::{
    oca_bitstring_actuator, oca_block, oca_device_manager, oca_gain, oca_level_sensor, oca_mute,
    oca_root, oca_subscription_manager as sm, oca_worker, MethodId, OcaBitstring, OcaClassID,
    OcaClassIdentification, OcaEvent, OcaEventID, OcaMethod, OcaMethodID, OcaMuteState,
    OcaNotificationDeliveryMode, OcaPropertyID, OcaStatus,
};
use anyway_control_ocp1::{decode_pdu, encode_pdu, Command, KeepAlive, Params, Pdu};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

/// What one thread allocated while counting was on.
#[derive(Clone, Copy, Debug)]
struct Stats {
    on: bool,
    /// Bytes allocated and not yet freed, from the start of counting.
    live: isize,
    /// The highest `live` reached.
    peak: isize,
}

const OFF: Stats = Stats {
    on: false,
    live: 0,
    peak: 0,
};

thread_local! {
    static STATS: Cell<Stats> = const { Cell::new(OFF) };
}

/// The system allocator, counting for threads inside [`measure`].
struct Counting;

fn record(delta: isize) {
    let _ = STATS.try_with(|cell| {
        let mut s = cell.get();
        if s.on {
            s.live += delta;
            s.peak = s.peak.max(s.live);
            cell.set(s);
        }
    });
}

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

/// Runs `f` and reports what this thread allocated meanwhile.
fn measure<R>(f: impl FnOnce() -> R) -> (R, Stats) {
    STATS.with(|cell| cell.set(Stats { on: true, ..OFF }));
    let result = f();
    let stats = STATS.with(|cell| cell.replace(OFF));
    (result, stats)
}

const SEED: u64 = 11;
/// Rounds run by default; see the module docs.
const ROUNDS: usize = 20_000;
const DEVICE_NAME: &str = "Virtual Amp";
const SUBSCRIPTION_MANAGER: u32 = anyway_control_model::object_numbers::SUBSCRIPTION_MANAGER;
const NORMAL: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Normal;

/// One channel of the amp, as the example builds it.
#[derive(Clone, Copy)]
struct Channel {
    block: Handle<Block>,
    gain: Handle<Gain>,
    mute: Handle<Mute>,
    level: Handle<LevelSensor>,
}

/// The full virtual amp: per channel a block holding "Gain", "Mute" and
/// "Level".
fn amp() -> (Device, Vec<Channel>) {
    let mut info = DeviceInfo::default();
    info.model = "Virtual Amp".into();
    info.manufacturer = "Anyway Audio".into();
    info.serial = "0001".into();
    info.name = DEVICE_NAME.into();
    info.version = "0.1".into();
    let mut dev = Device::new(info, Limits::default());
    let root = dev.root();
    let mut channels = Vec::new();
    for role in ["Ch 1", "Ch 2"] {
        let block = dev.add(root, role, Block::new()).unwrap();
        channels.push(Channel {
            block,
            gain: dev
                .add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))
                .unwrap(),
            mute: dev.add(block, "Mute", Mute::new("Mute", false)).unwrap(),
            level: dev
                .add(block, "Level", LevelSensor::new("Level", -120.0..=20.0))
                .unwrap(),
        });
    }
    (dev, channels)
}

/// Puts back what a session may have changed that holds memory: the device
/// name and every worker's label (each as the constructor made it).
fn restore(dev: &mut Device, channels: &[Channel]) {
    let dm = dev.device_manager();
    dev.with(dm, |dm, cx| dm.set_device_name(cx, DEVICE_NAME.into()))
        .unwrap();
    let root = dev.root();
    dev.with(root, |b, cx| b.set_label(cx, String::new()))
        .unwrap();
    for c in channels {
        dev.with(c.block, |b, cx| b.set_label(cx, String::new()))
            .unwrap();
        dev.with(c.gain, |g, cx| g.set_label(cx, "Gain".into()))
            .unwrap();
        dev.with(c.mute, |m, cx| m.set_label(cx, "Mute".into()))
            .unwrap();
        dev.with(c.level, |l, cx| l.set_label(cx, "Level".into()))
            .unwrap();
    }
}

/// One command of a recorded PDU: target, method and encoded parameters.
struct Call {
    ono: u32,
    method: MethodId,
    count: u8,
    params: Vec<u8>,
}

fn call<P: Params>(ono: u32, method: MethodId, params: &P) -> Call {
    let mut buf = Vec::new();
    params.encode_params(&mut buf).unwrap();
    Call {
        ono,
        method,
        count: P::COUNT,
        params: buf,
    }
}

/// The bytes of one command PDU holding `calls`, handles from `*handle` up.
fn commands(handle: &mut u32, response_required: bool, calls: &[Call]) -> Vec<u8> {
    let messages = calls
        .iter()
        .map(|c| {
            *handle += 1;
            Command {
                handle: *handle,
                target: c.ono,
                method: c.method,
                param_count: c.count,
                params: &c.params,
            }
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

fn keep_alive(k: KeepAlive) -> Vec<u8> {
    let mut out = Vec::new();
    encode_pdu(&Pdu::KeepAlive(k), &mut out).unwrap();
    out
}

/// Event 1.1 (`PropertyChanged`) of object `ono`.
fn changed(ono: u32) -> OcaEvent {
    OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    }
}

/// A valid session, one PDU per entry. It uses the old-style
/// `AddSubscription` too, deprecated in the model.
#[allow(deprecated)]
fn session(dev: &Device, channels: &[Channel]) -> Vec<Vec<u8>> {
    let root = dev.root().ono();
    let ch = channels[0];
    let (gain, mute, level) = (ch.gain.ono(), ch.mute.ono(), ch.level.ono());
    let mut h = 0;
    let mut every_role = vec![call(root, oca_root::GET_ROLE, &())];
    for c in channels {
        for ono in [c.block.ono(), c.gain.ono(), c.mute.ono(), c.level.ono()] {
            every_role.push(call(ono, oca_root::GET_CLASS_IDENTIFICATION, &()));
            every_role.push(call(ono, oca_root::GET_ROLE, &()));
        }
    }
    let subscriber = OcaMethod {
        o_no: 55,
        method_id: OcaMethodID {
            def_level: 1,
            method_index: 1,
        },
    };
    let level_reading = OcaPropertyID {
        def_level: oca_level_sensor::PROP_READING.level,
        property_index: oca_level_sensor::PROP_READING.index,
    };
    vec![
        keep_alive(KeepAlive::Seconds(10)),
        commands(
            &mut h,
            true,
            &[call(1, oca_device_manager::GET_DEVICE_NAME, &())],
        ),
        commands(
            &mut h,
            true,
            &[
                call(root, oca_root::GET_CLASS_IDENTIFICATION, &()),
                call(root, oca_block::GET_ACTION_OBJECTS, &()),
            ],
        ),
        commands(
            &mut h,
            true,
            &[call(root, oca_block::GET_ACTION_OBJECTS_RECURSIVE, &())],
        ),
        commands(&mut h, true, &every_role),
        commands(
            &mut h,
            true,
            &[
                call(
                    SUBSCRIPTION_MANAGER,
                    sm::ADD_SUBSCRIPTION2,
                    &(changed(gain), NORMAL, Vec::<u8>::new()),
                ),
                call(
                    SUBSCRIPTION_MANAGER,
                    sm::ADD_PROPERTY_CHANGE_SUBSCRIPTION2,
                    &(level, level_reading, NORMAL, Vec::<u8>::new()),
                ),
                call(
                    SUBSCRIPTION_MANAGER,
                    sm::ADD_SUBSCRIPTION,
                    &(
                        changed(mute),
                        subscriber,
                        vec![1u8, 2, 3],
                        NORMAL,
                        Vec::<u8>::new(),
                    ),
                ),
            ],
        ),
        commands(
            &mut h,
            true,
            &[
                call(SUBSCRIPTION_MANAGER, sm::DISABLE_NOTIFICATIONS, &()),
                call(gain, oca_gain::GET_GAIN, &()),
                call(SUBSCRIPTION_MANAGER, sm::RE_ENABLE_NOTIFICATIONS, &()),
            ],
        ),
        commands(&mut h, true, &[call(gain, oca_gain::SET_GAIN, &(-6.0f32,))]),
        commands(&mut h, true, &[call(gain, oca_gain::SET_GAIN, &(99.0f32,))]),
        commands(
            &mut h,
            true,
            &[
                call(mute, oca_mute::SET_STATE, &(OcaMuteState::Muted,)),
                call(mute, oca_mute::GET_STATE, &()),
                call(level, oca_level_sensor::GET_READING, &()),
            ],
        ),
        commands(
            &mut h,
            false,
            &[call(mute, oca_mute::SET_STATE, &(OcaMuteState::Unmuted,))],
        ),
        commands(
            &mut h,
            true,
            &[call(gain, oca_worker::SET_LABEL, &("Gain".to_string(),))],
        ),
        commands(
            &mut h,
            true,
            &[call(gain, oca_root::SET_LOCK_NO_READ_WRITE, &())],
        ),
        commands(
            &mut h,
            true,
            &[
                call(gain, oca_root::GET_LOCK_STATE, &()),
                call(gain, oca_gain::SET_GAIN, &(0.0f32,)),
            ],
        ),
        commands(&mut h, true, &[call(gain, oca_root::UNLOCK, &())]),
        commands(
            &mut h,
            true,
            &[call(
                SUBSCRIPTION_MANAGER,
                sm::REMOVE_SUBSCRIPTION2,
                &(changed(gain), NORMAL, Vec::<u8>::new()),
            )],
        ),
        keep_alive(KeepAlive::Millis(10_000)),
    ]
}

/// A xorshift generator: the same seed always gives the same numbers.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

fn below(rng: &mut Rng, n: usize) -> usize {
    (rng.next_u64() % n as u64) as usize
}

fn random_bytes(rng: &mut Rng, len: usize) -> Vec<u8> {
    (0..len).map(|_| rng.next_u64() as u8).collect()
}

/// The session's bytes, damaged by one to four mutations.
fn mutated(pdus: &[Vec<u8>], rng: &mut Rng) -> Vec<u8> {
    let mut pdus: Vec<Vec<u8>> = pdus.to_vec();
    // A PDU repeated: sent twice in a row, or again at another place.
    if below(rng, 4) == 0 {
        let i = below(rng, pdus.len());
        let copy = pdus[i].clone();
        let at = below(rng, pdus.len() + 1);
        pdus.insert(at, copy);
    }
    let mut bytes = pdus.concat();
    for _ in 0..=below(rng, 4) {
        if bytes.is_empty() {
            break;
        }
        match below(rng, 6) {
            // A bit flipped.
            0 => {
                let i = below(rng, bytes.len());
                bytes[i] ^= 1 << below(rng, 8);
            }
            // Random bytes inserted.
            1 => {
                let at = below(rng, bytes.len() + 1);
                let n = 1 + below(rng, 16);
                let extra = random_bytes(rng, n);
                bytes.splice(at..at, extra);
            }
            // A range deleted.
            2 => {
                let start = below(rng, bytes.len());
                let end = start + 1 + below(rng, (bytes.len() - start).min(32));
                bytes.drain(start..end);
            }
            // Truncated.
            3 => {
                let len = below(rng, bytes.len());
                bytes.truncate(len);
            }
            // A slice of the session spliced in somewhere else.
            4 => {
                let start = below(rng, bytes.len());
                let end = start + 1 + below(rng, bytes.len() - start);
                let slice = bytes[start..end].to_vec();
                let at = below(rng, bytes.len() + 1);
                bytes.splice(at..at, slice);
            }
            // A byte set to an extreme value (sizes, counts, lengths).
            _ => {
                let i = below(rng, bytes.len());
                bytes[i] = if below(rng, 2) == 0 { 0xff } else { 0 };
            }
        }
    }
    bytes
}

/// The bytes in hex, the first 256 of them for a longer input.
fn to_hex(bytes: &[u8]) -> String {
    let shown: String = bytes.iter().take(256).map(|b| format!("{b:02x}")).collect();
    match bytes.len() {
        0..=256 => shown,
        n => format!("{shown}... ({n} bytes)"),
    }
}

/// Feeds `bytes` to a fresh session in random chunks, with time passing
/// and time-outs handled, then disconnects it. Every PDU the device sends
/// it must decode. Returns how many PDUs it sent, and whether the device
/// closed the session itself.
fn hostile_session(dev: &mut Device, bytes: &[u8], rng: &mut Rng, now: &mut u64) -> (usize, bool) {
    let mut sent = 0;
    let mut p = Peer::connect(dev);
    let mut rest = bytes;
    while !rest.is_empty() && dev.is_open(p.session()) {
        let largest = if below(rng, 4) == 0 { 4096 } else { 48 };
        let n = 1 + below(rng, rest.len().min(largest));
        let (chunk, tail) = rest.split_at(n);
        rest = tail;
        *now += below(rng, 3000) as u64;
        p.now = *now;
        for pdu in p.send_raw(dev, chunk) {
            decode_pdu(&pdu).expect("the device sent a PDU that does not decode");
            sent += 1;
        }
        if below(rng, 8) == 0 {
            dev.handle_timeout(*now);
        }
    }
    p.poll(dev);
    for pdu in p.take_notifications() {
        decode_pdu(&pdu).expect("the device sent a notification that does not decode");
        sent += 1;
    }
    let closed = !dev.is_open(p.session());
    // As a transport does for a session the device ended: its last words
    // (Exception notifications) are taken, and are well-formed.
    let mut last_words = Vec::new();
    dev.take_last_words(p.session(), &mut last_words);
    let mut framer = anyway_control_ocp1::Framer::new(1 << 16);
    framer.push(&last_words);
    while let Some(pdu) = framer.next_pdu().expect("last words that do not frame") {
        decode_pdu(&pdu).expect("the device's last words do not decode");
        sent += 1;
    }
    dev.disconnect(p.session());
    (sent, closed)
}

/// The well-behaved session's questions: fixed answers, and a set on an
/// object the hostile session may have locked.
fn check_good(good: &mut Peer, dev: &mut Device, channels: &[Channel], now: u64) {
    good.now = now;
    let (id,): (OcaClassIdentification,) = good
        .call(dev, 100, oca_root::GET_CLASS_IDENTIFICATION, &())
        .unwrap();
    assert_eq!(id.class_id, OcaClassID(vec![1, 1, 3]));
    for c in channels {
        let (role,): (String,) = good
            .call(dev, c.gain.ono(), oca_root::GET_ROLE, &())
            .unwrap();
        assert_eq!(role, "Gain");
        let () = good
            .call(dev, c.gain.ono(), oca_gain::SET_GAIN, &(-3.0f32,))
            .unwrap();
        let got: (f32, f32, f32) = good
            .call(dev, c.gain.ono(), oca_gain::GET_GAIN, &())
            .unwrap();
        assert_eq!(got, (-3.0, -80.0, 12.0));
        let r: Result<(), OcaStatus> =
            good.call(dev, c.gain.ono(), oca_gain::SET_GAIN, &(99.0f32,));
        assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    }
    // Answered; its value is not checked: `restore` has just put it back.
    let (_name,): (String,) = good
        .call(dev, 1, oca_device_manager::GET_DEVICE_NAME, &())
        .unwrap();
}

/// A number from environment variable `name`, else `default`.
fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(default)
}

#[test]
fn mutated_sessions_beside_a_good_one() {
    let (mut dev, channels) = amp();
    let pdus = session(&dev, &channels);
    let mut good = Peer::connect(&mut dev);
    let mut now = 0u64;

    // The recorded session itself is valid: every command that wants an
    // answer is answered OK, except the gain of 99 dB.
    let mut p = Peer::connect(&mut dev);
    let mut statuses = Vec::new();
    for pdu in &pdus {
        for back in p.send_raw(&mut dev, pdu) {
            if let Pdu::Responses(r) = decode_pdu(&back).unwrap().pdu {
                statuses.extend(r.iter().map(|r| r.oca_status().unwrap()));
            }
        }
    }
    assert!(dev.is_open(p.session()));
    assert_eq!(statuses.len(), 38);
    let refused: Vec<_> = statuses.iter().filter(|&&s| s != OcaStatus::OK).collect();
    assert_eq!(refused, [&OcaStatus::ParameterOutOfRange]);
    dev.disconnect(p.session());
    restore(&mut dev, &channels);
    check_good(&mut good, &mut dev, &channels, now);

    let rounds = env_or("AES70_HOSTILE_ROUNDS", ROUNDS);
    let seed = env_or("AES70_HOSTILE_SEED", SEED);
    let mut rng = Rng::new(seed);
    let started = Instant::now();
    // What one session may make the device hold at once: a whole PDU and
    // a full queue, a few times over for the copies made on the way.
    let limits = Limits::default();
    let peak_bound = 2 * (limits.max_pdu_len + limits.max_queued_bytes);
    let mut worst_peak = 0;
    let (mut pdus_out, mut closed_by_device) = (0, 0);
    for round in 0..rounds {
        let bytes = mutated(&pdus, &mut rng);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let ((sent, closed), stats) = measure(|| {
                let outcome = hostile_session(&mut dev, &bytes, &mut rng, &mut now);
                restore(&mut dev, &channels);
                outcome
            });
            pdus_out += sent;
            closed_by_device += usize::from(closed);
            assert_eq!(
                stats.live, 0,
                "the device holds {} bytes more after the session closed",
                stats.live
            );
            assert!(
                stats.peak as usize <= peak_bound,
                "the round peaked at {} B, past {peak_bound} B",
                stats.peak
            );
            worst_peak = worst_peak.max(stats.peak);
            check_good(&mut good, &mut dev, &channels, now);
        }));
        if let Err(e) = outcome {
            eprintln!("round {round} failed; input: {}", to_hex(&bytes));
            std::panic::resume_unwind(e);
        }
    }
    println!(
        "seed {seed}: {rounds} rounds in {:?}; {pdus_out} PDUs sent to hostile sessions, \
         {closed_by_device} sessions closed by the device; worst peak {worst_peak} B",
        started.elapsed()
    );
}

/// Final review finding 2: one PDU of tens of thousands of SetBit commands
/// on a 65535-bit actuator (each event carries the whole bitstring) holds
/// a bounded amount of memory, with no subscriber and with one.
#[test]
fn set_bit_flood_is_bounded() {
    const COMMANDS: usize = 52_000;
    let limits = Limits::default();
    let bound = 4 * (limits.max_pdu_len + limits.max_queued_bytes);
    for subscribed in [false, true] {
        let mut dev = Device::new(DeviceInfo::default(), limits.clone());
        let root = dev.root();
        let bits = dev
            .add(
                root,
                "Bits",
                BitstringActuator::new("Bits", OcaBitstring(vec![false; 65535])),
            )
            .unwrap();
        let mut reader = Peer::connect(&mut dev);
        if subscribed {
            let () = reader
                .call(
                    &mut dev,
                    SUBSCRIPTION_MANAGER,
                    sm::ADD_SUBSCRIPTION2,
                    &(changed(bits.ono()), NORMAL, Vec::<u8>::new()),
                )
                .unwrap();
        }
        let flooder = Peer::connect(&mut dev);
        // Bit 0 set and cleared in turn, so that every command changes it.
        let calls: Vec<Call> = (0..COMMANDS)
            .map(|i| {
                call(
                    bits.ono(),
                    oca_bitstring_actuator::SET_BIT,
                    &(0u16, i % 2 == 0),
                )
            })
            .collect();
        let pdu = commands(&mut 0, false, &calls);
        assert!(pdu.len() <= limits.max_pdu_len, "{} bytes", pdu.len());
        let ((), stats) = measure(|| dev.receive(flooder.session(), &pdu, 0));
        assert!(dev.is_open(flooder.session()));
        println!(
            "SetBit flood, subscribed {subscribed}: peak {} B",
            stats.peak
        );
        // Every command ran: the last one cleared bit 0.
        assert!(!dev.with(bits, |b, _| b.get().0[0]));
        // The reader's queue passed max_queued_bytes and it was closed.
        assert_eq!(dev.is_open(reader.session()), !subscribed);
        assert!(
            stats.peak as usize <= bound,
            "subscribed {subscribed}: peak {} B, bound {bound} B",
            stats.peak
        );
    }
}
