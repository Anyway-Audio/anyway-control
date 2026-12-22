// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(feature = "controller")]

//! A hostile TCP device against a mirroring controller. A raw
//! `TcpListener` plays the device. What the virtual amp sends to a mirror
//! (its sync, `watch_all`, ten changes) is recorded once through the
//! cores, as `anyway-control-client`'s `tests/hostile.rs` records it, each PDU
//! with the number of commands the mirror had sent before the device sent
//! it; played back, a PDU waits until the mirror has sent that many, so an
//! undamaged playback is the real session.
//!
//! Each round starts `mirror_tcp` (no reconnect, default limits,
//! `command_timeout_ms` 500) and the listener, on accepting, sends one of:
//! the recording damaged (bit flips, truncation, PDUs duplicated and
//! reordered, size fields and counts raised) in random chunks, either
//! anywhere or only after the sync, once the mirror is Live; the recording
//! damaged inside its messages only (parameters, counts, status, handles,
//! notification data and emitters) and re-encoded, so that framing and
//! every size field are valid and only the decoder can object; random
//! bytes; an endless stream of valid notifications nobody subscribed to
//! (64 MiB or until the socket closes); nothing at all. Changes are drained
//! throughout.
//!
//! Every round asserts that the task ends (on its own, or once the handle
//! is dropped) within 30 s of real time, so nothing hangs; that no thread
//! panicked (a panic hook counts them, the task's own included, which
//! tokio otherwise only prints), and that a task that ended did so
//! through a loss it reported; that the peak of live bytes above the
//! round's start, counted by a counting allocator over the whole binary
//! (this file holds only this test), stays under
//! `MirrorLimits::max_total_bytes + Limits::max_queued_bytes + 8 MiB`, and,
//! in a flood round, under `Limits::max_queued_bytes + 4 MiB` (the flood
//! is 64 MiB, so a mirror that kept what nobody subscribed to would fail
//! it though it passes the general bound; the whole 64 MiB must also have
//! been written and the connection lost at the end of the stream, so that
//! the mirror has read all of it); with the default seed and rounds, every
//! kind of damage the re-encoded rounds can do was done at least once; and
//! that once the
//! handle is dropped and the task has ended, live bytes
//! are back within 64 KiB of the baseline taken before the first round.
//!
//! Deterministic input: seed 11 and 200 rounds; `AES70_HOSTILE_SEED` and
//! `AES70_HOSTILE_ROUNDS` change them.

mod support;

use anyway_control_client::mirror::{Mirror, MirrorLimits, MirrorState};
use anyway_control_client::model::oca_root::EVENT_PROPERTY_CHANGED;
use anyway_control_client::ocp1::{decode_pdu, encode_pdu, Framer, KeepAlive, Notification2, Pdu};
use anyway_control_client::{CloseReason, Connection, Limits};
use anyway_control_net::controller::{mirror_tcp, MirrorHandle, MirrorOptions};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::amp;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::TcpListener;
use tokio::sync::watch;

/// Bytes allocated and not yet freed, by every thread of the binary.
static LIVE: AtomicIsize = AtomicIsize::new(0);
/// The highest `LIVE` reached since it was last reset.
static PEAK: AtomicIsize = AtomicIsize::new(0);

fn record(delta: isize) {
    let live = LIVE.fetch_add(delta, Ordering::Relaxed) + delta;
    PEAK.fetch_max(live, Ordering::Relaxed);
}

/// The system allocator, counting.
struct Counting;

// SAFETY: every call is passed on to `System` unchanged; the counters are
// atomics that never allocate.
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

/// Chosen so that the default run does every damage of
/// [`REVALUED_BRANCHES`] at least once (checked at the end): what the seed
/// draws depends on the recording, so it is chosen again when the mirror's
/// start changes what is recorded (11 since the mirror reads the device's
/// versions first; it was 7).
const SEED: u64 = 11;
/// Rounds run by default; see the module docs.
const ROUNDS: usize = 200;
/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);
/// The most a notification flood sends.
const FLOOD_BYTES: usize = 64 << 20;
/// How long a damaged playback waits for the mirror to send the commands
/// a PDU answers before it gives up on the rest.
const STALL: Duration = Duration::from_millis(300);
/// How long the playback stays silent at its end.
const SILENCE: Duration = Duration::from_millis(300);
/// The keep-alive interval of the mirror under test: three silent
/// intervals close a connection.
const KEEP_ALIVE_MS: u32 = 200;

/// Panics seen by any thread since the hook was installed.
static PANICS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The panic hook as it was before [`count_panics`].
type Hook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Sync + Send + 'static>;

/// Puts the hook that was there before back when dropped.
struct CountingPanics(Arc<Hook>);

impl Drop for CountingPanics {
    fn drop(&mut self) {
        // `set_hook` panics on a panicking thread; the test has failed
        // then, and the process ends with it.
        if std::thread::panicking() {
            return;
        }
        // Drops the counting hook and with it its share of the old one.
        drop(std::panic::take_hook());
        let before = Arc::clone(&self.0);
        std::panic::set_hook(Box::new(move |info| before(info)));
    }
}

/// Counts every panic, then does what the hook did before, until the
/// guard is dropped.
fn count_panics() -> CountingPanics {
    let before: Arc<Hook> = Arc::new(std::panic::take_hook());
    let chained = Arc::clone(&before);
    std::panic::set_hook(Box::new(move |info| {
        PANICS.fetch_add(1, Ordering::SeqCst);
        chained(info);
    }));
    CountingPanics(before)
}

/// A PDU the device sent, and how many commands the mirror had sent
/// before it.
type Sent = (usize, Vec<u8>);

/// Command messages in `bytes`, framed by `framer`.
fn commands_in(framer: &mut Framer, bytes: &[u8]) -> usize {
    framer.push(bytes);
    let mut n = 0;
    while let Some(pdu) = framer.next_pdu().expect("the mirror's output frames") {
        if let Pdu::Commands { messages, .. } = decode_pdu(&pdu).expect("it decodes").pdu {
            n += messages.len();
        }
    }
    n
}

/// The session the virtual amp has with a mirror: sync, `watch_all` (asked
/// before the first turn, as the test's handle asks it), ten changes; and
/// how many of its PDUs come before the first change, the mirror being
/// Live after them.
fn recorded() -> (Vec<Sent>, usize) {
    let (mut dev, ch) = amp();
    let session = dev.connect(0).unwrap().session;
    let mut conn = Connection::new(Limits::default(), 0);
    let mut mirror = Mirror::new(MirrorLimits::default());
    let (mut from_mirror, mut from_dev) = (Framer::default(), Framer::default());
    let mut commands = 0;
    let mut sent = Vec::new();
    mirror.start(&mut conn, 0);
    mirror.watch_all(&mut conn, 0);
    let mut pump = |dev: &mut anyway_control_device::Device, sent: &mut Vec<Sent>| loop {
        mirror.turn(&mut conn, 0);
        let to_dev = conn.transmit();
        commands += commands_in(&mut from_mirror, &to_dev);
        if !to_dev.is_empty() {
            dev.receive(session, &to_dev, 0);
        }
        let mut to_conn = Vec::new();
        dev.transmit(session, &mut to_conn);
        from_dev.push(&to_conn);
        while let Some(pdu) = from_dev.next_pdu().unwrap() {
            sent.push((commands, pdu.to_vec()));
        }
        conn.receive(&to_conn, 0);
        let mut events = false;
        while let Some(e) = conn.poll_event() {
            events = true;
            mirror.handle(&mut conn, &e, 0);
        }
        while mirror.poll_change().is_some() {}
        if to_dev.is_empty() && to_conn.is_empty() && !events {
            return mirror.state();
        }
    };
    assert_eq!(pump(&mut dev, &mut sent), MirrorState::Live);
    let live_at = sent.len();
    for i in 0..10 {
        let c = ch[i % 2];
        if i % 3 == 0 {
            dev.with(c.level, |l, cx| l.set_reading(cx, -(i as f32)));
        } else {
            dev.with(c.gain, |g, cx| g.set(cx, -(i as f32))).unwrap();
        }
        pump(&mut dev, &mut sent);
    }
    (sent, live_at)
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

/// The session, damaged by one to four mutations, as the core test damages
/// it, touching only the PDUs from index `from` on (so `from` PDUs of the
/// sync are sent as recorded). PDU offsets: size at 3 (4 bytes), message count at 8 (2), the first
/// message's size at 10 (4), a response's parameter count at 19 (1). A PDU
/// moved or copied keeps the count it waits for.
fn mutated(session: &[Sent], from: usize, rng: &mut Rng) -> Vec<Sent> {
    let mut steps = session.to_vec();
    for _ in 0..=rng.below(4) {
        if steps.len() <= from {
            break;
        }
        let i = from + rng.below(steps.len() - from);
        let kind = rng.below(9);
        match kind {
            // A PDU sent again, somewhere else.
            0 => {
                let copy = steps[i].clone();
                let at = from + rng.below(steps.len() - from + 1);
                steps.insert(at, copy);
                continue;
            }
            // Two PDUs swapped.
            1 => {
                let j = from + rng.below(steps.len() - from);
                steps.swap(i, j);
                continue;
            }
            // The session cut short.
            2 => {
                steps.truncate(i);
                continue;
            }
            _ => {}
        }
        let pdu = &mut steps[i].1;
        if pdu.is_empty() {
            continue;
        }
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

/// The damage `revalued` can do, by name, in the order of its code: a hit
/// is counted once the damaged PDU has been re-encoded.
const REVALUED_BRANCHES: [&str; 15] = [
    "response params: bit flipped",
    "response params: cut short",
    "response params: bytes added",
    "response params: emptied",
    "response param count",
    "response status",
    "response handle",
    "notification data: bit flipped",
    "notification data: cut short",
    "notification data: bytes added",
    "notification data: emptied",
    "notification emitter",
    "notification event",
    "notification exception flag",
    "keep-alive of any interval sent",
];
const REVALUED_KEEP_ALIVE: usize = 14;
/// Hits per entry of [`REVALUED_BRANCHES`].
static REVALUED_HITS: [std::sync::atomic::AtomicUsize; REVALUED_BRANCHES.len()] =
    [const { std::sync::atomic::AtomicUsize::new(0) }; REVALUED_BRANCHES.len()];

/// `bytes` damaged in way `how` (0 bit flipped, 1 cut short, 2 random
/// bytes added, 3 emptied); empty bytes cannot have a bit flipped and are
/// given one instead.
fn damage(bytes: &[u8], how: usize, rng: &mut Rng) -> Vec<u8> {
    let mut out = bytes.to_vec();
    match how {
        0 if out.is_empty() => out.push(rng.next_u64() as u8),
        0 => {
            let at = rng.below(out.len());
            out[at] ^= 1 << rng.below(8);
        }
        1 => out.truncate(rng.below(out.len() + 1)),
        2 => out.extend((0..1 + rng.below(16)).map(|_| rng.next_u64() as u8)),
        _ => out.clear(),
    }
    out
}

/// The session with one to four damages inside valid framing: a PDU
/// re-encoded with a response's parameters, parameter count, status or
/// handle changed, or a notification's data, emitter, event or exception
/// flag; or a keep-alive of any interval sent in between. Every size field
/// is right; only the decoders can object. Each damage is first one of
/// the three sorts (response, notification, keep-alive), then one of its
/// kinds, all equally likely, so that the few notifications of the
/// recording are damaged as often as its many responses. PDUs from index
/// `from` on. Each damage done is counted in [`REVALUED_HITS`]. (The
/// mirror subscribes in the new style only, so the device sends no
/// old-style notification to damage.)
fn revalued(session: &[Sent], from: usize, rng: &mut Rng) -> Vec<Sent> {
    let mut steps = session.to_vec();
    for _ in 0..=rng.below(4) {
        if steps.len() <= from {
            break;
        }
        let sort = rng.below(3);
        if sort == 2 {
            let at = from + rng.below(steps.len() - from + 1);
            let waits = steps.get(at).map_or(steps[steps.len() - 1].0, |s| s.0);
            let interval = if rng.below(2) == 0 {
                KeepAlive::Seconds(rng.next_u64() as u16)
            } else {
                KeepAlive::Millis(rng.next_u64() as u32)
            };
            let mut bytes = Vec::new();
            encode_pdu(&Pdu::KeepAlive(interval), &mut bytes).unwrap();
            steps.insert(at, (waits, bytes));
            REVALUED_HITS[REVALUED_KEEP_ALIVE].fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let of_sort: Vec<usize> = (from..steps.len())
            .filter(|&i| {
                matches!(
                    (sort, decode_pdu(&steps[i].1).map(|d| d.pdu)),
                    (0, Ok(Pdu::Responses(_))) | (1, Ok(Pdu::Notifications2(_)))
                )
            })
            .collect();
        if of_sort.is_empty() {
            continue;
        }
        let i = of_sort[rng.below(of_sort.len())];
        let original = steps[i].1.clone();
        let Ok(decoded) = decode_pdu(&original) else {
            continue;
        };
        let owned: Vec<u8>;
        let branch = rng.below(7);
        let pdu = match decoded.pdu {
            Pdu::Responses(mut rs) if !rs.is_empty() => {
                let j = rng.below(rs.len());
                match branch {
                    0..=3 => {
                        owned = damage(rs[j].params, branch, rng);
                        rs[j].params = &owned;
                    }
                    4 => rs[j].param_count = rng.next_u64() as u8,
                    5 => rs[j].status = rng.next_u64() as u8,
                    _ => rs[j].handle = rs[j].handle.wrapping_add(1 + rng.below(4) as u32),
                }
                Pdu::Responses(rs)
            }
            Pdu::Notifications2(mut ns) if !ns.is_empty() => {
                let j = rng.below(ns.len());
                match branch {
                    0..=3 => {
                        owned = damage(ns[j].data, branch, rng);
                        ns[j].data = &owned;
                    }
                    4 => ns[j].emitter = ns[j].emitter.wrapping_add(1 + rng.below(4) as u32),
                    5 => ns[j].event.index = rng.next_u64() as u16,
                    _ => ns[j].exception = !ns[j].exception,
                }
                Pdu::Notifications2(ns)
            }
            _ => continue,
        };
        let mut bytes = Vec::new();
        if encode_pdu(&pdu, &mut bytes).is_ok() {
            steps[i].1 = bytes;
            REVALUED_HITS[sort * 7 + branch].fetch_add(1, Ordering::Relaxed);
        }
    }
    steps
}

/// `bytes` cut into random chunks, drawn before anything is written.
fn chunks<'a>(bytes: &'a [u8], rng: &mut Rng) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let largest = if rng.below(4) == 0 { 4096 } else { 48 };
        let n = 1 + rng.below(rest.len().min(largest));
        let (chunk, tail) = rest.split_at(n);
        out.push(chunk);
        rest = tail;
    }
    out
}

/// A number from environment variable `name`, else `default`.
fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(default)
}

/// Reads what the mirror sends until the socket closes, publishing how
/// many commands it has sent.
async fn count_commands(mut read: OwnedReadHalf, count: watch::Sender<Option<usize>>) {
    let mut framer = Framer::default();
    let mut buf = vec![0u8; 64 << 10];
    let mut total = 0;
    loop {
        match read.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                total += commands_in(&mut framer, &buf[..n]);
                count.send_replace(Some(total));
            }
        }
    }
    // The mirror's side is closed.
    count.send_replace(None);
}

/// What the hostile device does in a round.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// The recording, undamaged (the warm-up round only).
    Clean,
    /// Damaged anywhere, the sync included.
    Damaged,
    /// The sync as recorded, the changes after it damaged.
    DamagedLate,
    /// Damaged inside messages, re-encoded: valid framing and sizes.
    Revalued,
    Random,
    Flood,
    Nothing,
}

/// One round: a mirror, a connection accepted, the hostile device's part,
/// the changes drained; the task's end awaited. The mirror's state when
/// the device had sent all it was to send and fell quiet, why the
/// connection was lost, and how many bytes a flood wrote (0 otherwise).
/// The rounds whose first connection attempt failed and was made again.
static RETRIED: AtomicUsize = AtomicUsize::new(0);

async fn round(
    listener: &TcpListener,
    kind: Kind,
    session: &[Sent],
    live_at: usize,
    flood: &[u8],
    rng: &mut Rng,
) -> (MirrorState, Option<CloseReason>, usize) {
    let addr = listener.local_addr().unwrap();
    let mut options = MirrorOptions::default();
    options.reconnect = false;
    options.limits.command_timeout_ms = 500;
    options.limits.keep_alive_ms = KEEP_ALIVE_MS;
    // The mirror makes one attempt (no reconnecting), cut at its connect
    // timeout of 10 s. An attempt the system fails is not the mirror's
    // fault and is made again, twice at most: when this test failed on
    // 2026-12-22 the machine's connection tracking table was full for
    // those 40 s (the kernel log: "nf_conntrack: table full, dropping
    // packet"), the loopback SYN and its retries were dropped, the
    // attempt ended at 10 s and the test waited 30 s for a connection
    // nobody was making. A mirror that does not try, or that is still
    // trying after 30 s, fails the test, with what it says of itself.
    let mut attempts = 0;
    let (handle, token, stream) = loop {
        attempts += 1;
        let handle = mirror_tcp(addr.to_string(), options.clone());
        handle.watch_all();
        // Held by the waker, so by the task's shared state: back to one
        // holder once the task has ended and the handle is gone.
        let token = Arc::new(());
        let held = Arc::clone(&token);
        handle.set_waker(move || {
            let _ = &held;
        });
        let ended = async {
            while handle.is_running() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let accepted = tokio::select! {
            biased;
            accepted = listener.accept() => Some(accepted.expect("accept").0),
            () = ended => None,
            () = tokio::time::sleep(PATIENCE) => None,
        };
        if let Some(stream) = accepted {
            break (handle, token, stream);
        }
        let said = format!(
            "running {}, state {:?}, loss {:?}, failed attempts {}",
            handle.is_running(),
            handle.read(Mirror::state),
            handle.last_loss(),
            handle.failed_attempts()
        );
        // Only an attempt that failed before any connection is made again.
        let refused =
            !handle.is_running() && handle.last_loss().is_none() && handle.failed_attempts() == 1;
        assert!(
            refused && attempts < 3,
            "{kind:?}: the mirror did not connect (attempt {attempts}): {said}"
        );
        eprintln!("{kind:?}: the system failed the mirror's connection attempt {attempts}: {said}");
        if attempts == 1 {
            RETRIED.fetch_add(1, Ordering::Relaxed);
        }
    };
    // Small writes in turn with the mirror's: Nagle's wait for an
    // acknowledgement would add 40 ms to each.
    stream.set_nodelay(true).unwrap();
    let (read, mut write) = stream.into_split();
    let (count_tx, mut count) = watch::channel(Some(0));
    let reader = tokio::spawn(count_commands(read, count_tx));

    // Draws made before anything is written, so they do not depend on
    // timing.
    let close_after = rng.below(4) != 0;
    let plan: Vec<Sent> = match kind {
        Kind::Clean => session.to_vec(),
        Kind::Damaged => mutated(session, 0, rng),
        Kind::DamagedLate => mutated(session, live_at, rng),
        Kind::Revalued => revalued(session, 0, rng),
        Kind::Random => {
            let len = 1 + rng.below(64 << 10);
            vec![(0, (0..len).map(|_| rng.next_u64() as u8).collect())]
        }
        Kind::Flood | Kind::Nothing => Vec::new(),
    };
    let cut: Vec<Vec<Vec<u8>>> = plan
        .iter()
        .map(|(_, pdu)| chunks(pdu, rng).into_iter().map(<[u8]>::to_vec).collect())
        .collect();

    let device = async {
        match kind {
            Kind::Clean | Kind::Damaged | Kind::DamagedLate | Kind::Revalued | Kind::Random => {
                'pdus: for ((wait_for, _), pieces) in plan.iter().zip(&cut) {
                    // Until the mirror has sent the commands this PDU
                    // answers, or has closed.
                    let ready = count.wait_for(|c| c.is_none_or(|c| c >= *wait_for));
                    // The clean playback is patient; a damaged one that the
                    // mirror never answers is given up on.
                    let stall = if matches!(kind, Kind::Clean) {
                        PATIENCE
                    } else {
                        STALL
                    };
                    match tokio::time::timeout(stall, ready).await {
                        Ok(Ok(c)) if c.is_some() => {}
                        _ => break 'pdus,
                    }
                    for piece in pieces {
                        if write.write_all(piece).await.is_err() {
                            break 'pdus;
                        }
                    }
                }
                if matches!(kind, Kind::Clean) || !close_after {
                    // Silent from here: the mirror stays, or gives up.
                    let _ = tokio::time::timeout(SILENCE, count.wait_for(Option::is_none)).await;
                }
                let quiet = handle.read(Mirror::state);
                let _ = write.shutdown().await;
                (quiet, 0)
            }
            Kind::Flood => {
                let mut written = 0;
                while written < FLOOD_BYTES {
                    if write.write_all(flood).await.is_err() {
                        break;
                    }
                    written += flood.len();
                }
                let _ = write.shutdown().await;
                (handle.read(Mirror::state), written)
            }
            Kind::Nothing => {
                // The mirror's commands time out; it closes.
                let _ = tokio::time::timeout(PATIENCE, count.wait_for(Option::is_none)).await;
                (handle.read(Mirror::state), 0)
            }
        }
    };
    let drain = drained(&handle);
    let ((state, flooded), ()) = tokio::join!(device, drain);
    if matches!(kind, Kind::Flood) {
        // `drained` gives up after `SILENCE` without a change, and a flood
        // nobody subscribed to makes none: on a slow machine the mirror is
        // still reading the backlog the device wrote and shut down behind.
        // The device's shutdown is what ends the mirror, whenever it has
        // read that far: waited for here, so that the loss read next is
        // the end of the stream and not the lack of one yet. The time is
        // the same `PATIENCE` as every other wait for an end; a mirror
        // that stopped reading would still fail, with no loss.
        let deadline = Instant::now() + PATIENCE;
        while handle.is_running() && Instant::now() < deadline {
            handle.take_changes();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let loss = handle.last_loss();
    // Every end, with reconnecting off, is reported as a loss; a task that
    // ended without one died of a panic or an abort.
    assert!(
        loss.is_some() || handle.is_running(),
        "{kind:?}: the task ended without reporting a loss"
    );

    // Ended on its own, or ends now that the handle is dropped.
    drop(handle);
    let deadline = Instant::now() + PATIENCE;
    while Arc::strong_count(&token) != 1 {
        assert!(
            Instant::now() < deadline,
            "{kind:?}: the task has not ended 30 s after its handle was dropped"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(write);
    tokio::time::timeout(PATIENCE, reader)
        .await
        .expect("the mirror's side closes")
        .unwrap();
    (state, loss, flooded)
}

/// Takes the changes until the task has ended, or `SILENCE` after it went
/// quiet.
async fn drained(handle: &MirrorHandle) {
    loop {
        handle.take_changes();
        if !handle.is_running() {
            return;
        }
        if tokio::time::timeout(SILENCE, handle.changed())
            .await
            .is_err()
        {
            return;
        }
    }
}

/// A PDU of 32 valid notifications of 1 KiB each, from an object nobody
/// subscribed to.
fn flood_pdu() -> Vec<u8> {
    let data = vec![0x5a; 1024];
    let notifications = (0..32)
        .map(|_| Notification2 {
            emitter: 0x0bad_f00d,
            event: EVENT_PROPERTY_CHANGED,
            exception: false,
            data: &data,
        })
        .collect();
    let mut pdu = Vec::new();
    encode_pdu(&Pdu::Notifications2(notifications), &mut pdu).unwrap();
    pdu
}

#[tokio::test(flavor = "current_thread")]
async fn a_hostile_tcp_device_cannot_grow_or_hang_a_mirror() {
    let _counting = count_panics();
    let (session, live_at) = recorded();
    assert!(session.len() > 20 && live_at > 5 && live_at < session.len());
    let flood = flood_pdu().repeat(2);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();

    // The undamaged recording, played back over the socket, is the real
    // session; it also makes, before the baseline, what is made once.
    let mut rng = Rng::new(1);
    let (clean, _, _) = round(&listener, Kind::Clean, &session, live_at, &flood, &mut rng).await;
    assert_eq!(clean, MirrorState::Live, "the clean playback reaches Live");
    assert_eq!(
        PANICS.load(Ordering::SeqCst),
        0,
        "the warm-up round panicked"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let baseline = LIVE.load(Ordering::Relaxed);

    let bound = (MirrorLimits::default().max_total_bytes
        + Limits::default().max_queued_bytes
        + (8 << 20)) as isize;
    let flood_bound = (Limits::default().max_queued_bytes + (4 << 20)) as isize;
    let mut least_flooded = usize::MAX;
    let rounds = env_or("AES70_HOSTILE_ROUNDS", ROUNDS);
    let seed = env_or("AES70_HOSTILE_SEED", SEED);
    let mut rng = Rng::new(seed);
    let started = Instant::now();
    let (mut worst, mut worst_flood, mut worst_left) = (0isize, 0isize, 0isize);
    let mut kinds = [0usize; 6];
    let mut spent = [Duration::ZERO; 6];
    let mut live = [0usize; 6];
    let mut losses = std::collections::BTreeMap::new();
    for n in 0..rounds {
        let pick = rng.below(6);
        kinds[pick] += 1;
        let kind = [
            Kind::Damaged,
            Kind::DamagedLate,
            Kind::Revalued,
            Kind::Random,
            Kind::Flood,
            Kind::Nothing,
        ][pick];
        let start = LIVE.load(Ordering::Relaxed);
        PEAK.store(start, Ordering::Relaxed);
        let began = Instant::now();
        let (state, loss, flooded) =
            round(&listener, kind, &session, live_at, &flood, &mut rng).await;
        *losses
            .entry(format!("{kind:?}: {loss:?}"))
            .or_insert(0usize) += 1;
        spent[pick] += began.elapsed();
        live[pick] += usize::from(state == MirrorState::Live);
        assert_eq!(
            PANICS.load(Ordering::SeqCst),
            0,
            "round {n} ({kind:?}): a thread panicked"
        );
        let peak = PEAK.load(Ordering::Relaxed) - start;
        assert!(
            peak < bound,
            "round {n} ({kind:?}) peaked at {peak} B above its start, past {bound} B"
        );
        if matches!(kind, Kind::Flood) {
            assert!(
                peak < flood_bound,
                "round {n} (Flood) peaked at {peak} B above its start, past {flood_bound} B \
                 although nobody subscribed to what it sent"
            );
            // The flood must reach well past the bound, or a mirror that
            // kept it all would pass: all 64 MiB were written, and the
            // connection then ended at the end of the stream (the device's
            // shutdown after the last byte), not by a close of the
            // mirror's: so the mirror read every byte, whatever the
            // socket buffers hold.
            assert!(
                flooded >= FLOOD_BYTES && loss == Some(CloseReason::Transport),
                "round {n} (Flood): {flooded} B written, ended {loss:?}: the mirror did not \
                 read the whole flood, so the flood bound proves nothing"
            );
            least_flooded = least_flooded.min(flooded);
            worst_flood = worst_flood.max(peak);
        }
        worst = worst.max(peak);
        // What the runtime frees a moment later (a stream's shutdown
        // task) is given that moment.
        let deadline = Instant::now() + Duration::from_secs(5);
        let left = loop {
            let left = LIVE.load(Ordering::Relaxed) - baseline;
            if left.abs() <= 64 << 10 || Instant::now() >= deadline {
                break left;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        assert!(
            left.abs() <= 64 << 10,
            "round {n} ({kind:?}): live bytes {left} B away from the baseline once the task ended"
        );
        worst_left = worst_left.max(left.abs());
    }
    // A connection attempt the system failed is made again (see `round`),
    // and counted: a mirror whose every first attempt fails has a fault of
    // its own, which a line on stderr would hide.
    let retried = RETRIED.load(Ordering::Relaxed);
    println!(
        "rounds whose first connection attempt failed: {retried} of {}",
        rounds + 1
    );
    assert!(
        retried <= rounds / 2,
        "{retried} of {} rounds needed their connection made again: the mirror's first attempt fails",
        rounds + 1
    );
    let hits: Vec<(&str, usize)> = REVALUED_BRANCHES
        .iter()
        .zip(&REVALUED_HITS)
        .map(|(name, n)| (*name, n.load(Ordering::Relaxed)))
        .collect();
    println!("revalued damage done: {hits:?}");
    if seed == SEED && rounds == ROUNDS {
        for (name, n) in &hits {
            assert!(*n > 0, "seed {SEED}: revalued never did \"{name}\"");
        }
    }
    println!(
        "seed {seed}: {rounds} rounds (damaged, damaged late, revalued, random, flood, nothing: \
         {kinds:?}, taking {spent:?}) in {:?}; rounds Live when the device went quiet, by \
         kind: {live:?}; worst peak {worst} B above the round's start (bound {bound} B), \
         of a flood {worst_flood} B (bound {flood_bound} B), the least flood written \
         {least_flooded} B, read to its end; at most {worst_left} B away \
         from the baseline; losses {losses:?}",
        started.elapsed()
    );
}
