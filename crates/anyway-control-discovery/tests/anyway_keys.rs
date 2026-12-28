// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Anyway keys of the device core in an AES70 service's TXT record:
//! their order, their lengths and forms, and a reader that ignores what it
//! does not know.

use anyway_control_discovery::{
    AnywayKeyError, AnywayKeys, Transport, Txt, MAX_PATH_LEN, MAX_TXT_BYTES, MAX_TXT_STRING_LEN,
};

fn keys() -> AnywayKeys {
    let mut aid = [0u8; 16];
    aid[0] = 0x0a;
    aid[15] = 0x3f;
    AnywayKeys::new(aid, 0x1003, 0x1, "1.2.345")
}

#[test]
fn the_keys_follow_txtvers_and_protovers_in_order() {
    for (t, path) in [(Transport::Tcp, None), (Transport::WebSocket, Some("/oca"))] {
        let txt = Txt::for_service(t, path)
            .unwrap()
            .with_anyway(&keys())
            .unwrap();
        let strings: Vec<String> = txt
            .to_strings()
            .into_iter()
            .map(|s| String::from_utf8(s).unwrap())
            .collect();
        let keys: Vec<&str> = strings
            .iter()
            .map(|s| s.split('=').next().unwrap())
            .collect();
        let mut want = vec!["txtvers", "protovers"];
        if path.is_some() {
            want.push("path");
        }
        want.extend(["anyway", "aid", "caps", "st", "fw"]);
        assert_eq!(keys, want);
        // Every key at most 9 characters.
        assert!(keys.iter().all(|k| k.len() <= 9));
        let back = Txt::parse(txt.to_strings());
        assert_eq!(back.txtvers(), Some(1));
        assert_eq!(back.protovers(), Some(3));
    }
}

#[test]
fn values_are_lower_case_hex_without_leading_zeros() {
    let txt = Txt::for_service(Transport::Tcp, None)
        .unwrap()
        .with_anyway(&keys())
        .unwrap();
    let strings = txt.to_strings();
    assert_eq!(strings[2], b"anyway=1");
    assert_eq!(strings[3], b"aid=0a00000000000000000000000000003f");
    assert_eq!(strings[3].len(), 4 + 32);
    assert_eq!(strings[4], b"caps=1003");
    assert_eq!(strings[5], b"st=1");
    assert_eq!(strings[6], b"fw=1.2.345");
    let zero = AnywayKeys::new([0; 16], 0, 0, "0.0.1");
    let txt = Txt::for_service(Transport::Tcp, None)
        .unwrap()
        .with_anyway(&zero)
        .unwrap();
    assert_eq!(txt.to_strings()[4], b"caps=0");
}

#[test]
fn the_keys_read_back() {
    let txt = Txt::for_service(Transport::Tcp, None)
        .unwrap()
        .with_anyway(&keys())
        .unwrap();
    let back = Txt::parse(txt.to_strings()).anyway().unwrap();
    assert_eq!(back, keys());
    assert!(back.has_cap(0) && back.has_cap(1) && back.has_cap(12));
    assert!(!back.has_cap(2) && !back.has_cap(40));
    assert!(back.has_state(0));
}

#[test]
fn unknown_bits_and_keys_are_ignored() {
    let txt = Txt::parse([
        &b"txtvers=1"[..],
        b"protovers=3",
        b"anyway=2",
        b"aid=0A00000000000000000000000000003F",
        b"caps=ffffffff",
        b"st=80000000",
        b"fw=9.9.9",
        b"future=yes",
    ]);
    let k = txt.anyway().unwrap();
    assert_eq!(k.version, 2);
    assert_eq!(k.aid[0], 0x0a);
    assert_eq!(k.caps, u32::MAX);
    assert!(k.has_cap(31));
    assert_eq!(k.st, 1 << 31);
}

#[test]
fn malformed_keys_give_no_keys() {
    let base: Vec<&[u8]> = vec![
        b"anyway=1",
        b"aid=0a00000000000000000000000000003f",
        b"caps=3",
        b"st=0",
        b"fw=1.0.0",
    ];
    assert!(Txt::parse(base.clone()).anyway().is_some());
    for (i, bad) in [
        (0, &b"anyway=one"[..]),
        (1, b"aid=0a"),
        (1, b"aid=0g00000000000000000000000000003f"),
        (2, b"caps=123456789"),
        (2, b"caps="),
        (3, b"st=x"),
        (4, b"fw=123456789012345678901234"),
    ] {
        let mut strings = base.clone();
        strings[i] = bad;
        assert_eq!(
            Txt::parse(strings).anyway(),
            None,
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
    // Without anyway= there are no Anyway keys.
    assert_eq!(Txt::parse(&base[1..]).anyway(), None);
}

#[test]
fn a_bad_firmware_version_or_a_second_set_is_refused() {
    let t = || Txt::for_service(Transport::Tcp, None).unwrap();
    for fw in [
        "",
        "1.0 beta",
        "123456789012345678901234",
        // A.2: major.minor.build.
        "1.0",
        "1.0.0.0",
        "1..2",
        "1.0.x",
        "v1.0.0",
        "1.0.0-beta",
    ] {
        let k = AnywayKeys::new([0; 16], 0, 0, fw);
        assert_eq!(t().with_anyway(&k), Err(AnywayKeyError::Fw), "{fw:?}");
    }
    let twice = t().with_anyway(&keys()).unwrap().with_anyway(&keys());
    assert_eq!(twice, Err(AnywayKeyError::Repeated));
    // 23 characters is the longest.
    let k = AnywayKeys::new([0; 16], 0, 0, "4294967295.4294967.2949");
    assert_eq!(k.fw.len(), 23);
    assert!(t().with_anyway(&k).is_ok());
}

#[test]
fn the_record_with_the_keys_is_far_inside_the_rfc_6763_size() {
    // The worst case this crate writes: the longest path and fw.
    let path = format!("/{}", "p".repeat(MAX_PATH_LEN - 1));
    let k = AnywayKeys::new([0xff; 16], u32::MAX, u32::MAX, "4294967295.4294967.2949");
    let txt = Txt::for_service(Transport::WebSocket, Some(&path))
        .unwrap()
        .with_anyway(&k)
        .unwrap();
    assert!(txt.wire_len() <= MAX_TXT_BYTES, "{}", txt.wire_len());
    // Each string is within one length byte.
    assert!(txt
        .to_strings()
        .iter()
        .all(|s| s.len() <= MAX_TXT_STRING_LEN));
    // wire_len counts each string and its length byte.
    let one = Txt::for_service(Transport::Tcp, None).unwrap();
    assert_eq!(
        one.wire_len(),
        (b"txtvers=1".len() + 1) + (b"protovers=3".len() + 1)
    );
}

#[test]
fn a_record_that_would_pass_1300_bytes_is_refused() {
    // RFC 6763 section 6.2: the record SHOULD NOT pass 1300 bytes.
    let filler: Vec<Vec<u8>> = (0..34)
        .map(|i| format!("k{i:02}={}", "x".repeat(32)).into_bytes())
        .collect();
    let big = Txt::parse(filler);
    assert!(big.wire_len() > MAX_TXT_BYTES - 100 && big.wire_len() <= MAX_TXT_BYTES);
    assert_eq!(
        big.clone().with_anyway(&keys()),
        Err(AnywayKeyError::TooLong)
    );
    // Just inside it is accepted.
    let small = Txt::parse((0..30).map(|i| format!("k{i:02}={}", "x".repeat(32)).into_bytes()));
    assert!(small.with_anyway(&keys()).is_ok());
}

#[test]
fn the_keys_validate_without_a_record() {
    assert_eq!(keys().validate(), Ok(()));
    assert_eq!(
        AnywayKeys::new([0; 16], 0, 0, "").validate(),
        Err(AnywayKeyError::Fw)
    );
    assert_eq!(
        AnywayKeys::new([0; 16], 0, 0, "1.0\u{e9}").validate(),
        Err(AnywayKeyError::Fw)
    );
}

#[test]
fn only_version_1_of_the_keys_is_written() {
    let mut k = keys();
    k.version = 2;
    assert_eq!(k.validate(), Err(AnywayKeyError::Version));
    let t = Txt::for_service(Transport::Tcp, None).unwrap();
    assert_eq!(t.with_anyway(&k), Err(AnywayKeyError::Version));
}

#[test]
fn the_worst_oca_record_fits_a_constrained_responder_of_200_bytes() {
    // anyway-dns ResponderLimits::small(): max_txt_len 200.
    let k = AnywayKeys::new([0xff; 16], u32::MAX, u32::MAX, "4294967295.4294967.2949");
    let txt = Txt::for_service(Transport::Tcp, None)
        .unwrap()
        .with_anyway(&k)
        .unwrap();
    assert!(txt.wire_len() <= 200, "{}", txt.wire_len());
    // A long WebSocket path does not, and that profile may refuse it.
    let path = format!("/{}", "p".repeat(100));
    let ws = Txt::for_service(Transport::WebSocket, Some(&path))
        .unwrap()
        .with_anyway(&k)
        .unwrap();
    assert!(ws.wire_len() > 200);
}

#[test]
fn the_number_of_a_place_is_the_last_key_and_absent_when_it_is_0() {
    let txt = |k: &AnywayKeys| {
        let t = Txt::for_service(Transport::Tcp, None).unwrap();
        t.with_anyway(k).unwrap().to_strings()
    };
    let none = txt(&keys());
    assert!(!none.iter().any(|s| s.starts_with(b"place")));
    let mut k = keys();
    k.place = u64::MAX;
    let with = txt(&k);
    assert_eq!(with[..none.len()], none[..]);
    assert_eq!(with[none.len()..], [b"place=18446744073709551615".to_vec()]);
    assert_eq!(Txt::parse(with).anyway(), Some(k));
    // One that is no number does not hide the device.
    for bad in [
        "place=",
        "place",
        "place=-1",
        "place=1f",
        "place=18446744073709551616",
    ] {
        let mut all = none.clone();
        all.push(bad.as_bytes().to_vec());
        assert_eq!(Txt::parse(all).anyway(), Some(keys()), "{bad}");
    }
}
