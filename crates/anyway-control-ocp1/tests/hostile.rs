// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A seeded mutation test: damaged PDUs and values go through every decoder.
//! It asserts that nothing panics; that for every value the typed decoder
//! (`from_bytes`) and `decode_value` agree on accepting or rejecting, in both
//! directions, and that when both accept, re-encoding each result gives the
//! same bytes; and that no round allocates more than 16 KiB plus 8 bytes per
//! byte of input. Some mutations repeat part of the input up to 16 KiB, so the
//! per-byte bound is exercised. A hang shows as the test not finishing.
//! Deterministic (seed 3); a failing round prints its number and the bytes.
//!
//! A counting global allocator measures what each decode allocates, on the
//! thread that asked, so the tests of this file can run side by side.

mod common;
use anyway_control_model::{type_desc, EventId, MethodId, TypeDesc};
use anyway_control_ocp1::{
    decode_pdu, decode_value, encode_pdu, encode_value, Command, DecodeError, Framer,
    Notification1, Params, Pdu, Reader, Rng, RoundTripError, Value, ALL_TYPES, DEFAULT_MAX_PDU_LEN,
};
use common::hex;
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
    /// The largest single request, in bytes.
    largest: usize,
}

const OFF: Stats = Stats {
    on: false,
    live: 0,
    peak: 0,
    largest: 0,
};

thread_local! {
    static STATS: Cell<Stats> = const { Cell::new(OFF) };
}

/// The system allocator, counting for threads inside [`measure`].
struct Counting;

fn record(delta: isize, requested: usize) {
    let _ = STATS.try_with(|cell| {
        let mut s = cell.get();
        if s.on {
            s.live += delta;
            s.peak = s.peak.max(s.live);
            s.largest = s.largest.max(requested);
            cell.set(s);
        }
    });
}

// SAFETY: every call is passed on to `System` unchanged; the counters are
// thread-local cells that never allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize, layout.size());
        System.alloc(layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size() as isize, layout.size());
        System.alloc_zeroed(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(-(layout.size() as isize), 0);
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size as isize - layout.size() as isize, new_size);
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

/// Allowance on top of the input's own size: what a decode may allocate
/// beyond memory that bytes actually present could justify.
const SLACK: usize = 16 * 1024;

/// What a mutation round may allocate per byte of input, on top of `SLACK`:
/// both decodes and both re-encodes of a value count (the worst round seen
/// with seed 3 is under 4 bytes per input byte). Rounds of 1 to 16 KiB make
/// it bite: an amplification like the 8000-fold one of the zero-column grids
/// fails here.
const PER_INPUT_BYTE: usize = 8;

/// Fails unless the peak and the largest request are within the input's
/// length plus `SLACK`.
fn assert_bounded(what: &str, input_len: usize, s: Stats) {
    let bound = input_len + SLACK;
    println!(
        "{what}: input {input_len} B, peak {} B, largest request {} B",
        s.peak, s.largest
    );
    assert!(
        s.peak.max(0) as usize <= bound && s.largest <= bound,
        "{what}: peak {} B, largest request {} B, bound {bound} B",
        s.peak,
        s.largest
    );
}

const SEED: u64 = 3;
const ROUNDS: usize = 20_000;
const V1: &str = "3b 0001 0000001a 01 0001 00000011 00000001 00002711 0004 0001 00";
const V2: &str = "3b 0001 00000013 03 0001 0000000a 0000002a 00 00";
const V3: &str = "3b 0001 0000000b 04 0001 0005";
const V4: &str = "3b 0004 0000001c 05 0001 00000013 00001013 0001 0001 00 0004 0001 01 01";

fn below(rng: &mut Rng, n: usize) -> usize {
    (rng.next_u64() % n as u64) as usize
}

/// The bytes in hex, the first 256 of them for a longer input.
fn to_hex(bytes: &[u8]) -> String {
    let shown: String = bytes.iter().take(256).map(|b| format!("{b:02x}")).collect();
    match bytes.len() {
        0..=256 => shown,
        n => format!("{shown}... ({n} bytes)"),
    }
}

fn random_bytes(rng: &mut Rng, len: usize) -> Vec<u8> {
    (0..len).map(|_| rng.next_u64() as u8).collect()
}

/// Damages `bytes` in one of six ways. The last repeats a slice of the
/// input until it is 1 to 16 KiB long, the shape of a list whose items
/// multiply what they cost (many copies of one header).
fn mutate(bytes: &mut Vec<u8>, rng: &mut Rng) {
    match below(rng, 6) {
        5 if !bytes.is_empty() => {
            let start = below(rng, bytes.len());
            let end = start + 1 + below(rng, bytes.len() - start);
            let slice = bytes[start..end].to_vec();
            let target = 1024 * (1 + below(rng, 16));
            while bytes.len() < target {
                bytes.extend_from_slice(&slice);
            }
        }
        0 if !bytes.is_empty() => {
            let i = below(rng, bytes.len());
            bytes[i] ^= 1 << below(rng, 8);
        }
        1 if !bytes.is_empty() => {
            let len = below(rng, bytes.len());
            bytes.truncate(len);
        }
        2 => {
            let n = 1 + below(rng, 8);
            let extra = random_bytes(rng, n);
            bytes.extend(extra);
        }
        3 if bytes.len() >= 2 => {
            let i = below(rng, bytes.len() - 1);
            bytes[i] = 0xff;
            bytes[i + 1] = 0xff;
        }
        _ => {
            let len = below(rng, 65);
            *bytes = random_bytes(rng, len);
        }
    }
}

/// Fails when a decoded value holds a vector reserved far beyond the input.
fn check_reservations(v: &Value, input_len: usize) {
    let bound = input_len * 8 + 64;
    match v {
        Value::Bytes(b) => assert!(b.capacity() <= bound, "bytes capacity {}", b.capacity()),
        Value::Bits(b) => assert!(b.capacity() <= bound, "bits capacity {}", b.capacity()),
        Value::ClassId(b) => assert!(b.capacity() <= bound, "class id capacity {}", b.capacity()),
        Value::String(s) => assert!(s.capacity() <= bound, "string capacity {}", s.capacity()),
        Value::List(items) | Value::Struct(items) => {
            assert!(
                items.capacity() <= bound,
                "list capacity {}",
                items.capacity()
            );
            items.iter().for_each(|i| check_reservations(i, input_len));
        }
        Value::Grid(rows) => {
            assert!(
                rows.capacity() <= bound,
                "grid capacity {}",
                rows.capacity()
            );
            rows.iter()
                .flatten()
                .for_each(|i| check_reservations(i, input_len));
            rows.iter().for_each(|row| {
                assert!(row.capacity() <= bound, "row capacity {}", row.capacity())
            });
        }
        Value::Map(entries) => {
            assert!(
                entries.capacity() <= bound,
                "map capacity {}",
                entries.capacity()
            );
            for (k, v) in entries {
                check_reservations(k, input_len);
                check_reservations(v, input_len);
            }
        }
        Value::Variant(_, inner) => check_reservations(inner, input_len),
        _ => {}
    }
}

fn feed_pdu(bytes: &[u8], split: usize) {
    let _ = decode_pdu(bytes);
    let mut framer = Framer::new(DEFAULT_MAX_PDU_LEN);
    let (a, b) = bytes.split_at(split.min(bytes.len()));
    for part in [a, b] {
        framer.push(part);
        while let Ok(Some(pdu)) = framer.next_pdu() {
            let _ = decode_pdu(&pdu);
        }
    }
    let _ = framer.buffered();
}

type ShapeA = (u32, String, Vec<u16>);
type ShapeB = (
    bool,
    anyway_control_model::OcaList32<u8>,
    Vec<Vec<u8>>,
    [u16; 2],
);

/// Feeds parameter bytes to two tuple shapes with a declared count of 0 to 4.
fn feed_params(bytes: &[u8], found: u8) {
    let _ = <ShapeA as Params>::decode_params(found, bytes);
    let _ = <ShapeB as Params>::decode_params(found, bytes);
}

/// Decodes `bytes` as the type both ways. The typed decoder (`from_bytes`)
/// and `decode_value` (which must then have used every byte) must agree on
/// accepting or rejecting, and when both accept, re-encoding each result must
/// give the same bytes.
fn feed_type(
    name: &str,
    desc: &TypeDesc,
    typed: fn(&[u8]) -> Result<Vec<u8>, RoundTripError>,
    bytes: &[u8],
) {
    let typed = typed(bytes);
    let mut r = Reader::new(bytes);
    let dynamic = decode_value(desc, &mut r);
    if let Ok(v) = &dynamic {
        check_reservations(v, bytes.len());
    }
    let dynamic = dynamic.and_then(|v| match r.remaining() {
        0 => Ok(v),
        _ => Err(DecodeError::TrailingBytes),
    });
    // An enum value the model does not list: the typed decoder refuses it,
    // the dynamic one keeps it (AES70-1-2024 0.2, Compatibility), and its
    // re-encoding refuses it. Nothing more to compare.
    if matches!(
        typed,
        Err(RoundTripError::Decode(DecodeError::UnknownEnumValue { .. }))
    ) && dynamic.is_ok()
    {
        return;
    }
    let typed_accepts = !matches!(typed, Err(RoundTripError::Decode(_)));
    assert_eq!(
        typed_accepts,
        dynamic.is_ok(),
        "{name}: the decoders disagree: typed {typed:?}, dynamic {dynamic:?}"
    );
    if let Ok(v) = dynamic {
        let typed = typed.unwrap_or_else(|e| panic!("{name}: typed re-encode failed: {e:?}"));
        let mut out = Vec::new();
        encode_value(desc, &v, &mut out)
            .unwrap_or_else(|e| panic!("{name}: dynamic re-encode failed: {e:?}"));
        assert_eq!(typed, out, "{name}: the re-encodings differ");
    }
}

/// PDUs beyond V1 to V4 for the corpus: a command with parameters, a PDU of
/// two commands, and an old-style notification with a context.
fn extra_pdus() -> Vec<Vec<u8>> {
    let mut params = Vec::new();
    (7u32, "h\u{e9}llo".to_string(), vec![1u16, 2])
        .encode_params(&mut params)
        .unwrap();
    let command = |handle, params: &'static [u8], param_count| Command {
        handle,
        target: 10001,
        method: MethodId { level: 4, index: 2 },
        param_count,
        params,
    };
    let params: &'static [u8] = Box::leak(params.into_boxed_slice());
    let pdus = [
        Pdu::Commands {
            response_required: true,
            messages: vec![command(2, params, 3)],
        },
        Pdu::Commands {
            response_required: false,
            messages: vec![command(3, params, 3), command(4, &[0x3f, 0x80, 0, 0], 1)],
        },
        Pdu::Notifications1(vec![Notification1 {
            target: 9,
            method: MethodId { level: 3, index: 2 },
            param_count: 2,
            context: &[0xaa, 0xbb, 0xcc],
            emitter: 4115,
            event: EventId { level: 1, index: 1 },
            data: &[0, 4, 0, 1, 1, 1],
        }]),
    ];
    pdus.iter()
        .map(|pdu| {
            let mut out = Vec::new();
            encode_pdu(pdu, &mut out).unwrap();
            out
        })
        .collect()
}

#[test]
fn mutated_pdus_and_values_never_panic() {
    let started = Instant::now();
    let mut pdus: Vec<Vec<u8>> = [V1, V2, V3, V4].iter().map(|v| hex(v)).collect();
    pdus.extend(extra_pdus());
    let mut rng = Rng::new(SEED);
    let (mut pdu_rounds, mut type_rounds, mut params_rounds, mut typed_ok) = (0, 0, 0, 0);
    let (mut worst_peak, mut worst_largest) = (0isize, 0usize);
    let (mut long_rounds, mut worst_per_byte) = (0usize, 0f64);
    for round in 0..ROUNDS {
        let kind = below(&mut rng, 10);
        let pdu_shaped = kind < 4;
        let params_shaped = kind >= 8;
        let split = below(&mut rng, 64);
        let (name, mut bytes, entry) = if params_shaped {
            let valid: ShapeA = (7, "h\u{e9}llo".to_string(), vec![1, 2]);
            (
                "params",
                {
                    let mut out = Vec::new();
                    valid.encode_params(&mut out).unwrap();
                    out
                },
                None,
            )
        } else if pdu_shaped {
            ("pdu", pdus[below(&mut rng, pdus.len())].clone(), None)
        } else {
            let (name, typed) = ALL_TYPES[below(&mut rng, ALL_TYPES.len())];
            let desc = type_desc(name).expect("every ALL_TYPES name is in TYPES");
            let bytes = anyway_control_ocp1::sample(&desc, &mut rng).unwrap_or_default();
            (name, bytes, Some((desc, typed)))
        };
        mutate(&mut bytes, &mut rng);
        let (outcome, stats) = measure(|| {
            catch_unwind(AssertUnwindSafe(|| match &entry {
                None if params_shaped => feed_params(&bytes, (split % 5) as u8),
                None => feed_pdu(&bytes, split),
                Some((desc, typed)) => feed_type(name, desc, *typed, &bytes),
            }))
        });
        if outcome.is_err() {
            panic!(
                "round {round} ({name}, split {split}) failed on bytes {}",
                to_hex(&bytes)
            );
        }
        let bound = SLACK + PER_INPUT_BYTE * bytes.len();
        assert!(
            stats.peak.max(0) as usize <= bound && stats.largest <= bound,
            "round {round} ({name}) allocated peak {} B, largest request {} B, bound {bound} B, on bytes {}",
            stats.peak,
            stats.largest,
            to_hex(&bytes)
        );
        worst_peak = worst_peak.max(stats.peak);
        if bytes.len() >= 1024 {
            long_rounds += 1;
            worst_per_byte = worst_per_byte.max(stats.peak.max(0) as f64 / bytes.len() as f64);
        }
        worst_largest = worst_largest.max(stats.largest);
        if let Some((_, typed)) = &entry {
            type_rounds += 1;
            typed_ok += usize::from(typed(&bytes).is_ok());
        } else if pdu_shaped {
            pdu_rounds += 1;
        } else {
            params_rounds += 1;
        }
    }
    let elapsed = started.elapsed();
    println!(
        "{pdu_rounds} PDU rounds, {params_rounds} params rounds, {type_rounds} type rounds ({typed_ok} still valid), {elapsed:?}"
    );
    println!("worst round: peak {worst_peak} B, largest request {worst_largest} B");
    println!(
        "{long_rounds} rounds of 1 KiB or more, worst peak per input byte {worst_per_byte:.2}"
    );
}

/// The hostile inputs of the final review, each measured: a count read off
/// the wire must not size an allocation, typed or dynamic.
#[test]
fn hostile_counts_allocate_little() {
    use anyway_control_model::{OcaArray2D, OcaList32, OcaMediaStreamEndpoint};
    use anyway_control_ocp1::from_bytes;

    // A 16-bit count of ffff of a large struct, then 64 KiB of junk on which
    // the first item fails (its blob length runs past the end).
    let mut list16 = hex("ffff");
    list16.extend(vec![0xff; 64 * 1024]);
    // A 32-bit count, then 1 MiB of the same junk.
    let mut list32 = hex("ffffffff");
    list32.extend(vec![0xff; 1024 * 1024]);
    // The review's input: a list of 16640 grids of 65535 rows and no columns
    // (66,562 bytes), which once allocated about 535 MB.
    let mut grids = (16640u16).to_be_bytes().to_vec();
    (0..16640).for_each(|_| grids.extend(hex("0000 ffff")));

    let (r, s) = measure(|| from_bytes::<Vec<OcaMediaStreamEndpoint>>(&list16));
    assert!(r.is_err());
    assert_bounded("typed list16 of OcaMediaStreamEndpoint", list16.len(), s);
    let (r, s) = measure(|| from_bytes::<OcaList32<OcaMediaStreamEndpoint>>(&list32));
    assert!(r.is_err());
    assert_bounded("typed list32 of OcaMediaStreamEndpoint", list32.len(), s);
    let (r, s) = measure(|| from_bytes::<Vec<OcaArray2D<u8>>>(&grids));
    assert_small("typed list of 16640 zero-column grids", s);
    assert_eq!(r, Err(DecodeError::RowsWithoutColumns));

    let endpoint: &'static TypeDesc =
        Box::leak(Box::new(type_desc("OcaMediaStreamEndpoint").unwrap()));
    static GRID: TypeDesc = TypeDesc::Array2D(&TypeDesc::U8);
    for (what, desc, bytes) in [
        (
            "dynamic list16 of OcaMediaStreamEndpoint",
            TypeDesc::List(endpoint),
            &list16,
        ),
        (
            "dynamic list32 of OcaMediaStreamEndpoint",
            TypeDesc::List32(endpoint),
            &list32,
        ),
    ] {
        let (r, s) = measure(|| decode_value(&desc, &mut Reader::new(bytes)));
        assert!(r.is_err(), "{what}: {r:?}");
        assert_bounded(what, bytes.len(), s);
    }
    let (r, s) = measure(|| decode_value(&TypeDesc::List(&GRID), &mut Reader::new(&grids)));
    assert_small("dynamic list of 16640 zero-column grids", s);
    assert_eq!(r, Err(DecodeError::RowsWithoutColumns));
}

/// Fails unless the peak and the largest request are under 64 KiB, whatever
/// the input's length.
fn assert_small(what: &str, s: Stats) {
    const SMALL: usize = 64 * 1024;
    println!("{what}: peak {} B, largest request {} B", s.peak, s.largest);
    assert!(
        (s.peak.max(0) as usize) < SMALL && s.largest < SMALL,
        "{what}: peak {} B, largest request {} B, bound {SMALL} B",
        s.peak,
        s.largest
    );
}
