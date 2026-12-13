// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod common;
use aes70_ocp1::{DecodeError, Framer, DEFAULT_MAX_PDU_LEN};
use common::hex;

const V1: &str = "3b 0001 0000001a 01 0001 00000011 00000001 00002711 0004 0001 00";
const V3: &str = "3b 0001 0000000b 04 0001 0005";
const V4: &str = "3b 0004 0000001c 05 0001 00000013 00001013 0001 0001 00 0004 0001 01 01";

fn pdus() -> Vec<Vec<u8>> {
    vec![hex(V1), hex(V3), hex(V4)]
}

fn drain(f: &mut Framer, out: &mut Vec<Vec<u8>>) {
    while let Some(p) = f.next_pdu().unwrap() {
        out.push(p);
    }
}

#[test]
fn one_byte_at_a_time() {
    let stream: Vec<u8> = pdus().concat();
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    let mut out = Vec::new();
    for b in &stream {
        f.push(&[*b]);
        drain(&mut f, &mut out);
    }
    assert_eq!(out, pdus());
    assert_eq!(f.next_pdu(), Ok(None));
    assert_eq!(f.buffered(), 0);
}

#[test]
fn all_in_one_push() {
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    f.push(&pdus().concat());
    let mut out = Vec::new();
    drain(&mut f, &mut out);
    assert_eq!(out, pdus());
    assert_eq!(f.buffered(), 0);
}

#[test]
fn split_at_every_point() {
    let stream: Vec<u8> = pdus().concat();
    for cut in 0..=stream.len() {
        let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
        let mut out = Vec::new();
        f.push(&stream[..cut]);
        drain(&mut f, &mut out);
        f.push(&stream[cut..]);
        drain(&mut f, &mut out);
        assert_eq!(out, pdus(), "cut at {cut}");
        assert_eq!(f.buffered(), 0);
    }
}

#[test]
fn oversize_is_reported_from_the_header_and_sticks() {
    let mut f = Framer::new(1 << 20);
    f.push(&hex("3b 0001 00200000 01 0001"));
    assert_eq!(f.next_pdu(), Err(DecodeError::PduTooLarge(0x0020_0000)));
    assert_eq!(f.next_pdu(), Err(DecodeError::PduTooLarge(0x0020_0000)));
    f.push(&hex(V3));
    assert_eq!(f.next_pdu(), Err(DecodeError::PduTooLarge(0x0020_0000)));
    assert_eq!(f.buffered(), 0);
}

#[test]
fn oversize_decided_with_only_the_header() {
    let mut f = Framer::new(1 << 20);
    f.push(&hex("3b 0001 ffffffff"));
    assert_eq!(f.next_pdu(), Err(DecodeError::PduTooLarge(u32::MAX)));
}

#[test]
fn limit_is_inclusive() {
    let v3 = hex(V3);
    let mut f = Framer::new(v3.len());
    f.push(&v3);
    assert_eq!(f.next_pdu(), Ok(Some(v3.clone())));
    let mut f = Framer::new(v3.len() - 1);
    f.push(&v3);
    assert_eq!(f.next_pdu(), Err(DecodeError::PduTooLarge(11)));
}

#[test]
fn bad_sync() {
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    f.push(&[0x00]);
    assert_eq!(f.next_pdu(), Err(DecodeError::BadSync(0)));
    assert_eq!(f.next_pdu(), Err(DecodeError::BadSync(0)));
}

#[test]
fn bad_sync_after_a_good_pdu() {
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    let mut s = hex(V3);
    s.push(0x42);
    f.push(&s);
    assert_eq!(f.next_pdu(), Ok(Some(hex(V3))));
    assert_eq!(f.next_pdu(), Err(DecodeError::BadSync(0x42)));
}

#[test]
fn size_too_small_for_a_header() {
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    f.push(&hex("3b 0001 00000008"));
    assert_eq!(f.next_pdu(), Err(DecodeError::BadSize));
    assert_eq!(f.next_pdu(), Err(DecodeError::BadSize));
}

#[test]
fn smallest_size_is_accepted() {
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    let p = hex("3b 0001 00000009 04 0000");
    f.push(&p);
    assert_eq!(f.next_pdu(), Ok(Some(p)));
}

#[test]
fn many_small_pdus_in_one_chunk() {
    let one = hex(V3);
    let n = 100_000;
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    f.push(&one.repeat(n));
    let mut count = 0;
    while let Some(p) = f.next_pdu().unwrap() {
        assert_eq!(p, one);
        count += 1;
    }
    assert_eq!(count, n);
    assert_eq!(f.buffered(), 0);
}

#[test]
fn buffered_is_exact_mid_stream() {
    let one = hex(V3);
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    f.push(&one.repeat(3));
    f.push(&one[..5]);
    assert_eq!(f.buffered(), 41);
    f.next_pdu().unwrap().unwrap();
    assert_eq!(f.buffered(), 29);
    f.next_pdu().unwrap().unwrap();
    f.next_pdu().unwrap().unwrap();
    assert_eq!(f.next_pdu(), Ok(None));
    assert_eq!(f.buffered(), 5);
}

#[test]
fn partial_header_waits() {
    let mut f = Framer::new(DEFAULT_MAX_PDU_LEN);
    f.push(&hex("3b 0001 00"));
    assert_eq!(f.next_pdu(), Ok(None));
    assert_eq!(f.buffered(), 4);
}
