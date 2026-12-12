//! A seeded mutation test: damaged PDUs and values go through every decoder.
//! It asserts that nothing panics or hangs, that the typed and the dynamic
//! decoders agree, and that nothing reserves memory from a hostile count.
//! Deterministic (seed 3); a failing round prints its number and the bytes.

mod common;
use aes70_model::{type_desc, TypeDesc};
use aes70_ocp1::{
    decode_pdu, decode_value, skip_value, Framer, Params, Reader, Rng, Value, ALL_TYPES,
    DEFAULT_MAX_PDU_LEN,
};
use common::hex;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

const SEED: u64 = 3;
const ROUNDS: usize = 20_000;
const V1: &str = "3b 0001 0000001a 01 0001 00000011 00000001 00002711 0004 0001 00";
const V2: &str = "3b 0001 00000013 03 0001 0000000a 0000002a 00 00";
const V3: &str = "3b 0001 0000000b 04 0001 0005";
const V4: &str = "3b 0004 0000001c 05 0001 00000013 00001013 0001 0001 00 0004 0001 01 01";

fn below(rng: &mut Rng, n: usize) -> usize {
    (rng.next_u64() % n as u64) as usize
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_bytes(rng: &mut Rng, len: usize) -> Vec<u8> {
    (0..len).map(|_| rng.next_u64() as u8).collect()
}

/// Damages `bytes` in one of five ways.
fn mutate(bytes: &mut Vec<u8>, rng: &mut Rng) {
    match below(rng, 5) {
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
type ShapeB = (bool, aes70_model::OcaList32<u8>, Vec<Vec<u8>>, [u16; 2]);

/// Feeds parameter bytes to two tuple shapes with a declared count of 0 to 4.
fn feed_params(bytes: &[u8], found: u8) {
    let _ = <ShapeA as Params>::decode_params(found, bytes);
    let _ = <ShapeB as Params>::decode_params(found, bytes);
}

fn feed_type(
    name: &str,
    desc: &TypeDesc,
    typed: fn(&[u8]) -> Result<Vec<u8>, aes70_ocp1::RoundTripError>,
    bytes: &[u8],
) {
    let typed_ok = typed(bytes).is_ok();
    let mut r = Reader::new(bytes);
    let dynamic = decode_value(desc, &mut r);
    if let Ok(v) = &dynamic {
        check_reservations(v, bytes.len());
    }
    let skipped = skip_value(desc, &mut Reader::new(bytes));
    assert_eq!(
        dynamic.is_ok(),
        skipped.is_ok(),
        "{name}: skip and decode disagree"
    );
    if typed_ok {
        assert!(
            dynamic.is_ok(),
            "{name}: typed decoder accepted, decode_value refused: {dynamic:?}"
        );
        assert_eq!(
            r.remaining(),
            0,
            "{name}: decode_value left bytes the typed decoder used"
        );
    }
}

#[test]
fn mutated_pdus_and_values_never_panic() {
    let started = Instant::now();
    let pdus: Vec<Vec<u8>> = [V1, V2, V3, V4].iter().map(|v| hex(v)).collect();
    let mut rng = Rng::new(SEED);
    let (mut pdu_rounds, mut type_rounds, mut params_rounds, mut typed_ok) = (0, 0, 0, 0);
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
            let bytes = aes70_ocp1::sample(&desc, &mut rng).unwrap_or_default();
            (name, bytes, Some((desc, typed)))
        };
        mutate(&mut bytes, &mut rng);
        let outcome = catch_unwind(AssertUnwindSafe(|| match &entry {
            None if params_shaped => feed_params(&bytes, (split % 5) as u8),
            None => feed_pdu(&bytes, split),
            Some((desc, typed)) => feed_type(name, desc, *typed, &bytes),
        }));
        if outcome.is_err() {
            panic!(
                "round {round} ({name}, split {split}) failed on bytes {}",
                to_hex(&bytes)
            );
        }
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
    assert!(elapsed < Duration::from_secs(60), "took {elapsed:?}");
}
