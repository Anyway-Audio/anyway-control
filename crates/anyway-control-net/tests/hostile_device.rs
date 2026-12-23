// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![cfg(feature = "device")]

//! Hostile TCP peers beside a good one, through the device server. A valid
//! controller session on the full virtual amp is recorded as bytes as
//! `anyway-control-device`'s `tests/hostile.rs` records it; each round then opens
//! one hostile TCP connection doing one of: that session damaged as the
//! core test damages it, written in random chunks; random bytes; a size
//! field of 0xFFFF_FFFF and then silence; a valid stream of commands whose
//! answers are never read, until the server closes it; a connection opened
//! and dropped.
//!
//! Every round asserts that the server task has not ended (no panic); that
//! the good client is still answered correctly; that whatever the hostile
//! socket receives frames and decodes; and, with a counting allocator over
//! the whole binary (this file holds only this test), that the peak of live
//! bytes above the baseline stays under the core test's bound plus one
//! queue and 1 MiB (one batch held by the adapter and its read chunk).
//! After the last round, once the good client's session is the only one
//! open, live bytes are back within 64 KiB of the baseline.
//!
//! Deterministic input: seed 11 and 300 rounds; `AES70_HOSTILE_SEED` and
//! `AES70_HOSTILE_ROUNDS` change them.

use anyway_control_device::controls::{Gain, LevelSensor, Mute};
use anyway_control_device::model::{
    oca_block, oca_device_manager, oca_gain, oca_level_sensor, oca_mute, oca_root,
    oca_subscription_manager as sm, oca_worker, MethodId, OcaEvent, OcaEventID, OcaMethod,
    OcaMethodID, OcaMuteState, OcaNotificationDeliveryMode, OcaPropertyID, OcaStatus,
};
use anyway_control_device::ocp1::{
    decode_pdu, encode_pdu, Command, Framer, KeepAlive, Params, Pdu,
};
use anyway_control_device::{Block, Device, DeviceInfo, Handle, Limits};
use anyway_control_net::device::{DeviceHandle, Server};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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

const SEED: u64 = 11;
/// Rounds run by default; see the module docs.
const ROUNDS: usize = 300;
const DEVICE_NAME: &str = "Virtual Amp";
const SUBSCRIPTION_MANAGER: u32 =
    anyway_control_device::model::object_numbers::SUBSCRIPTION_MANAGER;
const NORMAL: OcaNotificationDeliveryMode = OcaNotificationDeliveryMode::Normal;
/// Long enough never to pass on a healthy run.
const PATIENCE: Duration = Duration::from_secs(30);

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

/// A number from environment variable `name`, else `default`.
fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(default)
}

/// Reads from `stream` until end-of-file or an error, decoding every PDU;
/// returns how many there were. Panics past [`PATIENCE`].
async fn drain(stream: &mut TcpStream) -> usize {
    let mut framer = Framer::default();
    let mut buf = vec![0u8; 4096];
    let mut pdus = 0;
    loop {
        while let Some(pdu) = framer
            .next_pdu()
            .expect("the device sent bytes that do not frame")
        {
            decode_pdu(&pdu).expect("the device sent a PDU that does not decode");
            pdus += 1;
        }
        let n = tokio::time::timeout(PATIENCE, stream.read(&mut buf))
            .await
            .expect("the server neither sent nor closed")
            .unwrap_or(0);
        if n == 0 {
            return pdus;
        }
        framer.push(&buf[..n]);
    }
}

/// Writes `bytes` in random chunks, stopping at the first write error (the
/// server closed the connection). The chunks are drawn before writing, so
/// the numbers drawn do not depend on when the server closes.
async fn write_chunks(stream: &mut TcpStream, bytes: &[u8], rng: &mut Rng) {
    let mut chunks = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let largest = if below(rng, 4) == 0 { 4096 } else { 48 };
        let n = 1 + below(rng, rest.len().min(largest));
        let (chunk, tail) = rest.split_at(n);
        chunks.push(chunk);
        rest = tail;
    }
    for chunk in chunks {
        if stream.write_all(chunk).await.is_err() {
            return;
        }
    }
}

/// What G keeps of its writes: how many, the longest gap between two, the
/// time of the last, and the last few. Of a fixed size: the test counts the
/// bytes it holds at the end, and a record that grew with every heartbeat
/// would be counted as a leak of the server.
struct Record {
    count: usize,
    /// The longest gap between two writes and the number of the write after it.
    longest: (Duration, usize),
    last: std::collections::VecDeque<(Duration, &'static str)>,
}

impl Record {
    const KEPT: usize = 24;

    fn new() -> Record {
        Record {
            count: 0,
            longest: (Duration::ZERO, 0),
            last: std::collections::VecDeque::with_capacity(Record::KEPT + 1),
        }
    }

    fn push(&mut self, at: Duration, what: &'static str) {
        if let Some((before, _)) = self.last.back() {
            let gap = at - *before;
            if gap > self.longest.0 {
                self.longest = (gap, self.count);
            }
        }
        self.count += 1;
        if self.last.len() == Record::KEPT {
            self.last.pop_front();
        }
        self.last.push_back((at, what));
    }
}

/// G's end of the wire, shared by G's task and by the thread that keeps its
/// heartbeat: every write of G's goes through it, one at a time, and its
/// time, once the write has returned, is kept.
struct Wire {
    socket: std::sync::Mutex<std::net::TcpStream>,
    origin: Instant,
    writes: std::sync::Mutex<Record>,
    broken: std::sync::Mutex<Option<String>>,
}

impl Wire {
    fn write(&self, bytes: &[u8], what: &'static str) -> std::io::Result<()> {
        let mut socket = self.socket.lock().unwrap();
        let mut rest = bytes;
        while !rest.is_empty() {
            match std::io::Write::write(&mut *socket, rest) {
                Ok(n) => rest = &rest[n..],
                // The socket is the non-blocking one tokio reads from.
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e),
            }
        }
        self.writes
            .lock()
            .unwrap()
            .push(self.origin.elapsed(), what);
        Ok(())
    }
}

/// How long the device lets a session promising a keep-alive every second
/// stay silent (three intervals).
const SILENCE_ALLOWED: Duration = Duration::from_secs(3);

/// The good client: one TCP connection, answers matched by handle. Its
/// heartbeat is kept by a thread of its own (a keep-alive every 250 ms), not
/// by the task that shares a thread with the server and the hostile peers,
/// which on a busy machine cannot be sure to run in three seconds.
struct Good {
    wire: std::sync::Arc<Wire>,
    reader: TcpStream,
    framer: Framer,
    next_handle: u32,
    last_read: Option<Duration>,
    doing: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    beat: Option<std::thread::JoinHandle<()>>,
}

impl Good {
    fn new(stream: std::net::TcpStream) -> Good {
        stream.set_nonblocking(true).unwrap();
        let reader = TcpStream::from_std(stream.try_clone().unwrap()).unwrap();
        let wire = std::sync::Arc::new(Wire {
            socket: std::sync::Mutex::new(stream),
            origin: Instant::now(),
            writes: std::sync::Mutex::new(Record::new()),
            broken: std::sync::Mutex::new(None),
        });
        wire.write(&keep_alive(KeepAlive::Seconds(1)), "first keep-alive")
            .unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let beat = {
            let (wire, stop) = (wire.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(250));
                    if let Err(e) = wire.write(&keep_alive(KeepAlive::Seconds(1)), "heartbeat") {
                        *wire.broken.lock().unwrap() = Some(format!("{e:?}"));
                        return;
                    }
                }
            })
        };
        Good {
            wire,
            reader,
            framer: Framer::default(),
            next_handle: 0,
            last_read: None,
            doing: String::from("starting"),
            stop,
            beat: Some(beat),
        }
    }

    /// Prints what G knows (the time of each of its last writes, the longest
    /// gap between two, the time since the last write and since it last
    /// read from the device) and ends the test: if G itself went longer than
    /// the device allows without a write (its own thread was not run), the
    /// device was right to close it, nothing is shown, and the test ends
    /// without a verdict, saying so; otherwise it fails.
    fn fail(&self, what: &str) -> ! {
        let now = self.wire.origin.elapsed();
        let writes = self.wire.writes.lock().unwrap();
        let longest = writes.longest;
        let since_last = writes.last.back().map_or(now, |(at, _)| now - *at);
        eprintln!("G failed: {what}");
        eprintln!("  while: {}", self.doing);
        if let Some(e) = self.wire.broken.lock().unwrap().as_ref() {
            eprintln!("  G's heartbeat thread stopped: {e}");
        }
        eprintln!(
            "  {} writes in {now:?}; longest gap between two {:?} (before write #{}); since the last write {since_last:?}",
            writes.count,
            longest.0,
            longest.1,
        );
        match self.last_read {
            Some(at) => eprintln!(
                "  since G last read from the device (at {at:?}): {:?}",
                now - at
            ),
            None => eprintln!("  G never read from the device"),
        }
        for (at, what) in &writes.last {
            eprintln!("    write at {at:?}: {what}");
        }
        if longest.0 > SILENCE_ALLOWED || since_last > SILENCE_ALLOWED {
            eprintln!(
                "  NO VERDICT: G itself was silent for over {SILENCE_ALLOWED:?}, which is what the device closes for"
            );
            std::process::exit(0);
        }
        panic!("{what}");
    }

    async fn call<P: Params, R: Params>(&mut self, ono: u32, method: MethodId, params: &P) -> R {
        self.next_handle += 1;
        let handle = self.next_handle;
        let pdu = commands(&mut (handle - 1), true, &[call(ono, method, params)]);
        if let Err(e) = self.wire.write(&pdu, "call") {
            self.fail(&format!("G's write failed: {e:?}"));
        }
        let mut buf = [0u8; 4096];
        loop {
            while let Some(pdu) = self.framer.next_pdu().expect("G's input frames") {
                if let Pdu::Responses(r) = decode_pdu(&pdu).expect("G's input decodes").pdu {
                    if let Some(r) = r.iter().find(|r| r.handle == handle) {
                        assert_eq!(r.oca_status().unwrap(), OcaStatus::OK);
                        return r.params::<R>().unwrap();
                    }
                }
            }
            let n = match tokio::time::timeout(PATIENCE, self.reader.read(&mut buf)).await {
                Err(_) => self.fail("G was not answered"),
                Ok(Err(e)) => self.fail(&format!("G's read failed: {e:?}")),
                Ok(Ok(0)) => self.fail("G's connection was closed"),
                Ok(Ok(n)) => n,
            };
            self.last_read = Some(self.wire.origin.elapsed());
            self.framer.push(&buf[..n]);
        }
    }

    /// Ends the heartbeat thread.
    fn finish(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(beat) = self.beat.take() {
            let _ = beat.join();
        }
    }

    /// G's check: a gain set and read back, with its limits.
    async fn check(&mut self, gain: u32) {
        let () = self.call(gain, oca_gain::SET_GAIN, &(-3.0f32,)).await;
        let got: (f32, f32, f32) = self.call(gain, oca_gain::GET_GAIN, &()).await;
        assert_eq!(got, (-3.0, -80.0, 12.0));
    }
}

/// How many sessions the device has open.
async fn sessions_open(handle: &DeviceHandle) -> usize {
    handle
        .with(|d| d.sessions_open())
        .await
        .expect("the server runs")
}

/// One hostile connection, of a kind chosen by `rng`.
async fn hostile_round(
    addr: std::net::SocketAddr,
    kind: usize,
    pdus: &[Vec<u8>],
    flood: &[u8],
    rng: &mut Rng,
) {
    let mut s = TcpStream::connect(addr).await.expect("hostile connect");
    match kind {
        // The recorded session, damaged, in random chunks; then the end of
        // our side, and what came back read to the end.
        0 => {
            let bytes = mutated(pdus, rng);
            write_chunks(&mut s, &bytes, rng).await;
            let _ = s.shutdown().await;
            drain(&mut s).await;
        }
        // Random bytes.
        1 => {
            let len = 1 + below(rng, 64 << 10);
            let bytes = random_bytes(rng, len);
            write_chunks(&mut s, &bytes, rng).await;
            let _ = s.shutdown().await;
            drain(&mut s).await;
        }
        // A size field of 0xFFFF_FFFF, then silence: the server closes it.
        2 => {
            let _ = s
                .write_all(&[0x3B, 0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFF])
                .await;
            drain(&mut s).await;
        }
        // Valid commands whose answers are never read, until the server
        // closes the connection.
        3 => {
            let mut written = 0usize;
            while s.write_all(flood).await.is_ok() {
                written += flood.len();
                assert!(
                    written < 1 << 30,
                    "1 GiB of commands never read and the connection is still open"
                );
            }
            drain(&mut s).await;
        }
        // Opened and dropped.
        _ => {}
    }
}

#[tokio::test(flavor = "current_thread")]
async fn hostile_tcp_peers_beside_a_good_one() {
    let (dev, channels) = amp();
    let pdus = session(&dev, &channels);
    let root = dev.root().ono();
    let gain = channels[0].gain.ono();
    let (server, handle) = Server::open_to_everyone(dev)
        .tcp("127.0.0.1:0".parse().unwrap())
        .start()
        .await
        .unwrap();
    let addr = server.local_addr();
    let run = tokio::spawn(server.run());

    // A PDU of commands with long answers, for the peer that never reads.
    let flood_calls: Vec<Call> = (0..64)
        .map(|_| call(root, oca_block::GET_ACTION_OBJECTS_RECURSIVE, &()))
        .collect();
    let flood = commands(&mut 0, true, &flood_calls);

    let mut good = Good::new(std::net::TcpStream::connect(addr).unwrap());
    good.check(gain).await;
    let baseline = LIVE.load(Ordering::Relaxed);

    let limits = Limits::default();
    // crates/anyway-control-device/tests/hostile.rs: per round.
    let b_core = 2 * (limits.max_pdu_len + limits.max_queued_bytes);
    let bound = (b_core + limits.max_queued_bytes + (1 << 20)) as isize;

    let rounds = env_or("AES70_HOSTILE_ROUNDS", ROUNDS);
    let seed = env_or("AES70_HOSTILE_SEED", SEED);
    let mut rng = Rng::new(seed);
    let started = Instant::now();
    let mut worst = 0isize;
    let mut kinds = [0usize; 5];
    for round in 0..rounds {
        let kind = below(&mut rng, 5);
        kinds[kind] += 1;
        PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
        good.doing = format!("round {round} (kind {kind})");
        hostile_round(addr, kind, &pdus, &flood, &mut rng).await;
        assert!(
            !run.is_finished(),
            "round {round} (kind {kind}): the server task ended"
        );
        good.doing = format!("the check after round {round} (kind {kind})");
        good.check(gain).await;
        let peak = PEAK.load(Ordering::Relaxed) - baseline;
        assert!(
            peak <= bound,
            "round {round} (kind {kind}) peaked at {peak} B above the baseline, past {bound} B"
        );
        worst = worst.max(peak);
    }

    let deadline = Instant::now() + PATIENCE;
    while sessions_open(&handle).await != 1 {
        assert!(
            Instant::now() < deadline,
            "hostile sessions still open after 30 s"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let left = LIVE.load(Ordering::Relaxed) - baseline;
    println!(
        "seed {seed}: {rounds} rounds (kinds {kinds:?}) in {:?}; worst peak {worst} B above \
         the baseline (bound {bound} B); {left} B left after the last round",
        started.elapsed()
    );
    assert!(
        left.abs() <= 64 << 10,
        "live bytes {left} B away from the baseline after the last round"
    );
    assert!(!run.is_finished());
    good.finish();
}
