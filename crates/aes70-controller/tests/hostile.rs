//! A seeded hostile-device test. A real session of the controller's live
//! mirror with the virtual amp (sync, `watch_all`, ten changes, a write) is
//! recorded as the PDUs the device sent, then damaged (bit flips,
//! truncation, PDUs duplicated and reordered, length fields and counts
//! raised) and fed, in random chunks and with time passing, to a fresh
//! `Connection` and `Mirror` with default limits, every event and change
//! drained.
//!
//! Every round asserts that nothing panics, that its peak allocation (a
//! counting allocator, as in `aes70-device`'s hostile test) stays under
//! `MirrorLimits::max_total_bytes + Limits::max_queued_bytes + 8 MiB`, and
//! that once the connection and mirror are dropped the memory held is back
//! where it started. A failing round prints the seed, its number and the
//! damaged PDUs.
//!
//! Deterministic: seed 7 and 20,000 rounds; `AES70_HOSTILE_SEED` and
//! `AES70_HOSTILE_ROUNDS` change them. The counting allocator covers the
//! whole test binary, so this file holds only these tests.

mod support;

use aes70_controller::mirror::{Mirror, MirrorLimits, MirrorState, ValueState};
use aes70_controller::{Connection, Limits};
use aes70_device::{Device, SessionId};
use aes70_model::{oca_gain, PropertyId, OCA_BLOCK, OCA_GAIN};
use aes70_ocp1::{Framer, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;
use support::mirror::{amp, base, member, one, Scripted, GET_MEMBERS, GET_ROLE, ROOT};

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

const SEED: u64 = 7;
/// Rounds run by default; see the module docs.
const ROUNDS: usize = 20_000;

/// One step of a recorded session: a PDU the device sent, or something
/// the controller's user did at that point.
#[derive(Clone, Debug)]
enum Step {
    Pdu(Vec<u8>),
    WatchAll,
    Set(u32, PropertyId, Value),
}

/// The controller and the device of the recording, joined in memory.
struct Recorder {
    conn: Connection,
    mirror: Mirror,
    dev: Device,
    session: SessionId,
    framer: Framer,
    steps: Vec<Step>,
}

impl Recorder {
    /// Moves bytes both ways until nothing moves, recording every PDU the
    /// device sends.
    fn pump(&mut self) {
        loop {
            let to_dev = self.conn.transmit();
            if !to_dev.is_empty() {
                self.dev.receive(self.session, &to_dev, 0);
            }
            let mut to_conn = Vec::new();
            self.dev.transmit(self.session, &mut to_conn);
            self.framer.push(&to_conn);
            while let Some(pdu) = self.framer.next_pdu().unwrap() {
                self.steps.push(Step::Pdu(pdu.to_vec()));
            }
            self.conn.receive(&to_conn, 0);
            let mut events = false;
            while let Some(e) = self.conn.poll_event() {
                events = true;
                self.mirror.handle(&mut self.conn, &e, 0);
            }
            if to_dev.is_empty() && to_conn.is_empty() && !events {
                return;
            }
        }
    }
}

/// The recorded session, and the gain the write went to.
fn recorded() -> (Vec<Step>, u32) {
    let (mut dev, ch) = amp();
    let session = dev.connect(0).unwrap();
    let mut r = Recorder {
        conn: Connection::new(Limits::default(), 0),
        mirror: Mirror::new(MirrorLimits::default()),
        dev,
        session,
        framer: Framer::default(),
        steps: Vec::new(),
    };
    r.mirror.start(&mut r.conn, 0);
    r.pump();
    assert_eq!(r.mirror.state(), MirrorState::Live);
    r.steps.push(Step::WatchAll);
    r.mirror.watch_all(&mut r.conn, 0);
    r.pump();
    for i in 0..10 {
        let c = ch[i % 2];
        if i % 3 == 0 {
            r.dev.with(c.level, |l, cx| l.set_reading(cx, -(i as f32)));
        } else {
            r.dev.with(c.gain, |g, cx| g.set(cx, -(i as f32))).unwrap();
        }
        r.pump();
    }
    let gain = ch[0].gain.ono();
    let write = Step::Set(gain, oca_gain::PROP_GAIN, Value::F32(-6.0));
    r.steps.push(write);
    r.mirror
        .set(&mut r.conn, gain, oca_gain::PROP_GAIN, Value::F32(-6.0), 0)
        .unwrap();
    r.pump();
    (r.steps, gain)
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

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
}

/// Adds `by` to the big-endian number of `width` bytes at `at`, if the
/// PDU is long enough.
fn raise(pdu: &mut [u8], at: usize, width: usize, by: u64) {
    let Some(field) = pdu.get_mut(at..at + width) else {
        return;
    };
    let mut n = field.iter().fold(0u64, |n, b| n << 8 | u64::from(*b));
    n = n.wrapping_add(by);
    for (i, b) in field.iter_mut().rev().enumerate() {
        *b = (n >> (8 * i)) as u8;
    }
}

/// An amount to raise a field by: one, a little, or a lot.
fn amount(rng: &mut Rng) -> u64 {
    match rng.below(3) {
        0 => 1,
        1 => 1 + rng.below(64) as u64,
        _ => rng.next_u64() >> rng.below(64),
    }
}

/// The session, damaged by one to four mutations. PDU offsets: size at 3
/// (4 bytes), message count at 8 (2), the first message's size at 10 (4),
/// a response's parameter count at 19 (1).
fn mutated(steps: &[Step], rng: &mut Rng) -> Vec<Step> {
    let mut steps = steps.to_vec();
    let pdus: Vec<usize> = (0..steps.len())
        .filter(|&i| matches!(steps[i], Step::Pdu(_)))
        .collect();
    for _ in 0..=rng.below(4) {
        let i = pdus[rng.below(pdus.len())];
        let kind = rng.below(9);
        match kind {
            // A PDU sent again, somewhere else.
            0 => {
                let copy = steps[i].clone();
                let at = rng.below(steps.len() + 1);
                steps.insert(at, copy);
                return steps;
            }
            // Two PDUs swapped.
            1 => {
                let j = pdus[rng.below(pdus.len())];
                steps.swap(i, j);
                continue;
            }
            // The session cut short.
            2 => {
                steps.truncate(i);
                return steps;
            }
            _ => {}
        }
        let Step::Pdu(pdu) = &mut steps[i] else {
            continue;
        };
        match kind {
            3 => {
                let at = rng.below(pdu.len());
                pdu[at] ^= 1 << rng.below(8);
            }
            4 => {
                let len = rng.below(pdu.len());
                pdu.truncate(len);
            }
            5 => raise(pdu, 3, 4, amount(rng)),
            6 => raise(pdu, 8, 2, amount(rng)),
            7 => {
                let (at, width) = match rng.below(3) {
                    0 => (10, 4),
                    1 => (19, 1),
                    // Any count or length inside a value.
                    _ => (rng.below(pdu.len()), 2),
                };
                raise(pdu, at, width, amount(rng));
            }
            _ => {
                let at = rng.below(pdu.len());
                raise(pdu, at, 4, amount(rng));
            }
        }
    }
    steps
}

/// Plays `steps` to a fresh connection and mirror, in random chunks and
/// with time passing; returns the mirror's state at the end.
fn replay(steps: &[Step], rng: &mut Rng) -> MirrorState {
    let mut conn = Connection::new(Limits::default(), 0);
    let mut mirror = Mirror::new(MirrorLimits::default());
    let mut now = 0u64;
    // One round in four has long silences: timeouts and keep-alives.
    let silences = rng.below(4) == 0;
    mirror.start(&mut conn, now);
    let drain = |conn: &mut Connection, mirror: &mut Mirror, now: u64| {
        while let Some(e) = conn.poll_event() {
            mirror.handle(conn, &e, now);
        }
        while mirror.poll_change().is_some() {}
    };
    for step in steps {
        match step {
            Step::WatchAll => mirror.watch_all(&mut conn, now),
            Step::Set(ono, id, value) => {
                let _ = mirror.set(&mut conn, *ono, *id, value.clone(), now);
            }
            Step::Pdu(pdu) => {
                let _ = conn.transmit();
                let mut rest = &pdu[..];
                while !rest.is_empty() {
                    let n = 1 + rng.below(rest.len());
                    let (chunk, tail) = rest.split_at(n);
                    rest = tail;
                    conn.receive(chunk, now);
                    drain(&mut conn, &mut mirror, now);
                }
                now += match rng.below(16) {
                    0 if silences => 6000,
                    _ => rng.below(100) as u64,
                };
                conn.handle_timeout(now);
                drain(&mut conn, &mut mirror, now);
            }
        }
    }
    let _ = conn.transmit();
    mirror.state()
}

/// A number from environment variable `name`, else `default`.
fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(default)
}

/// The PDUs of `steps` in hex, the first 64 bytes of each.
fn to_hex(steps: &[Step]) -> String {
    let mut out = String::new();
    for step in steps {
        match step {
            Step::Pdu(p) => {
                let shown: String = p.iter().take(64).map(|b| format!("{b:02x}")).collect();
                out.push_str(&format!("  {shown} ({} bytes)\n", p.len()));
            }
            other => out.push_str(&format!("  {other:?}\n")),
        }
    }
    out
}

#[test]
fn mutated_sessions_are_bounded() {
    let (steps, gain) = recorded();
    assert!(steps.iter().filter(|s| matches!(s, Step::Pdu(_))).count() > 20);

    // Played back undamaged, the recording is the same session: the mirror
    // goes live and holds the value written. (Unmeasured, so that anything
    // made once per process is made before counting starts.)
    {
        let mut conn = Connection::new(Limits::default(), 0);
        let mut mirror = Mirror::new(MirrorLimits::default());
        mirror.start(&mut conn, 0);
        for step in &steps {
            match step {
                Step::WatchAll => mirror.watch_all(&mut conn, 0),
                Step::Set(ono, id, v) => mirror.set(&mut conn, *ono, *id, v.clone(), 0).unwrap(),
                Step::Pdu(p) => {
                    let _ = conn.transmit();
                    conn.receive(p, 0);
                    while let Some(e) = conn.poll_event() {
                        mirror.handle(&mut conn, &e, 0);
                    }
                }
            }
        }
        assert_eq!(mirror.state(), MirrorState::Live);
        let entry = mirror.object(gain).unwrap();
        assert_eq!(
            entry.property(oca_gain::PROP_GAIN).unwrap().state,
            ValueState::Current(Value::F32(-6.0))
        );
    }

    let rounds = env_or("AES70_HOSTILE_ROUNDS", ROUNDS);
    let seed = env_or("AES70_HOSTILE_SEED", SEED);
    let mut rng = Rng::new(seed);
    let bound = (MirrorLimits::default().max_total_bytes
        + Limits::default().max_queued_bytes
        + (8 << 20)) as isize;
    let started = Instant::now();
    let (mut worst_peak, mut live_at_end, mut lost_at_end) = (0, 0, 0);
    for round in 0..rounds {
        let damaged = mutated(&steps, &mut rng);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let (state, stats) = measure(|| replay(&damaged, &mut rng));
            live_at_end += usize::from(state == MirrorState::Live);
            lost_at_end += usize::from(state == MirrorState::Lost);
            assert_eq!(stats.live, 0, "{} bytes still held", stats.live);
            assert!(
                stats.peak < bound,
                "peaked at {} B, past {bound} B",
                stats.peak
            );
            worst_peak = worst_peak.max(stats.peak);
        }));
        if let Err(e) = outcome {
            eprintln!(
                "seed {seed}, round {round} failed; the PDUs:\n{}",
                to_hex(&damaged)
            );
            std::panic::resume_unwind(e);
        }
    }
    println!(
        "seed {seed}: {rounds} rounds in {:?}; {live_at_end} ended Live, {lost_at_end} Lost; \
         worst peak {worst_peak} B",
        started.elapsed()
    );
}

#[test]
fn huge_tree_is_truncated() {
    // Four blocks of 50,000 members each: 200,000 members, every list in
    // a PDU under the default 1 MiB.
    const BLOCKS: u32 = 4;
    const EACH: u32 = 50_000;
    let limits = MirrorLimits::default();
    let mut s = Scripted::new(limits.clone());
    let blocks: Vec<_> = (0..BLOCKS)
        .map(|b| member(200 + b, OCA_BLOCK.class_id))
        .collect();
    let started = Instant::now();
    s.serve(|c| match (c.target, c.method) {
        (ROOT, GET_MEMBERS) => one(&blocks),
        (b @ 200..=203, GET_MEMBERS) => {
            let first = 1_000_000 + (b - 200) * EACH;
            let list: Vec<_> = (first..first + EACH)
                .map(|o| member(o, OCA_GAIN.class_id))
                .collect();
            one(&list)
        }
        (_, GET_ROLE) => one(&String::from("m")),
        _ => base(c),
    });
    println!("200,000 members in {:?}", started.elapsed());
    assert_eq!(s.mirror.state(), MirrorState::Live);
    assert!(s.mirror.truncated());
    let held = s.mirror.objects().count();
    assert!(held <= limits.max_objects, "{held} objects held");
    assert!(held > limits.max_objects / 2, "only {held} objects held");
}
