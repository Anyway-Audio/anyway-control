// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The discovery rules: TXT records, instance names, service types, the
//! merged device table and the picker.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use aes70_discovery::{
    instance_name, numbered_instance, Change, DeviceTable, NoWay, PathError, PickError, Seen,
    SeenError, ServiceTypeError, TableLimits, Transport, Txt, DEFAULT_INSTANCE, MAX_INSTANCE_LEN,
    MAX_PATH_LEN, MAX_TXT_STRINGS,
};

fn strings(txt: &Txt) -> Vec<Vec<u8>> {
    txt.to_strings()
}

const AMP: &str = "Stage Left Amp";

fn ip(d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(192, 0, 2, d))
}

fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

// ---- TXT ----------------------------------------------------------------

#[test]
fn txt_txtvers_then_protovers() {
    for &t in Transport::ALL {
        let txt = Txt::for_service(t, None).unwrap();
        assert_eq!(
            strings(&txt),
            [b"txtvers=1".to_vec(), b"protovers=3".to_vec()],
            "{t}"
        );
    }
    // Older Primo and others announce 1: read as it is.
    let back = Txt::parse([&b"txtvers=1"[..], b"protovers=1"]);
    assert_eq!(back.txtvers(), Some(1));
    assert_eq!(back.protovers(), Some(1));
    assert_eq!(back.dropped(), 0);
    assert_eq!(
        back.to_strings(),
        [b"txtvers=1".to_vec(), b"protovers=1".to_vec()]
    );
}

#[test]
fn txt_keeps_unknown_keys_case_insensitive() {
    let txt = Txt::parse([&b"txtvers=1"[..], b"protovers=1", b"modelGUID=abc"]);
    assert_eq!(txt.entries().len(), 3);
    let e = txt.get("MODELGUID").unwrap();
    assert_eq!(e.key(), "modelGUID");
    assert_eq!(e.value(), Some(&b"abc"[..]));
    assert_eq!(txt.get("ProtoVers").unwrap().value(), Some(&b"1"[..]));
    assert!(txt.get("absent").is_none());
}

#[test]
fn txt_missing_keys_are_none() {
    let txt = Txt::parse(Vec::<Vec<u8>>::new());
    assert_eq!(txt.txtvers(), None);
    assert_eq!(txt.protovers(), None);
    assert!(txt.entries().is_empty());
    assert_eq!(txt.ws_path(), Ok("/"));
}

#[test]
fn txt_duplicate_first_wins() {
    // RFC 6763 §6.4: all but the first occurrence are ignored, whatever
    // the case of the key.
    let txt = Txt::parse([&b"protovers=1"[..], b"PROTOVERS=2", b"protovers=3"]);
    assert_eq!(txt.protovers(), Some(1));
    assert_eq!(txt.entries().len(), 1);
    assert_eq!(txt.dropped(), 2);
}

#[test]
fn txt_values_odd_but_defined() {
    let cases: &[(&[u8], Option<u16>)] = &[
        (b"protovers", None),
        (b"protovers=", None),
        (b"protovers=01", Some(1)),
        (b"protovers=65535", Some(65535)),
        (b"protovers=65536", None),
        (b"protovers=99999999999999999999999", None),
        (b"protovers=+1", None),
        (b"protovers= 1", None),
        (b"protovers=1 ", None),
        (b"protovers=-1", None),
        (b"protovers=1.0", None),
        (b"protovers=\xff", None),
        (b"protovers=\x001", None),
        (b"protovers=\xd9\xa1", None), // ARABIC-INDIC DIGIT ONE: not ASCII
    ];
    for (s, want) in cases {
        let txt = Txt::parse([*s]);
        assert_eq!(txt.protovers(), *want, "{:?}", String::from_utf8_lossy(s));
        // The entry is kept with its bytes, whatever they are.
        assert_eq!(txt.entries().len(), 1);
        assert_eq!(txt.dropped(), 0);
    }
    let txt = Txt::parse([&b"protovers=\xff\xfe"[..]]);
    assert_eq!(
        txt.get("protovers").unwrap().value(),
        Some(&b"\xff\xfe"[..])
    );
    // A value may hold '='.
    let txt = Txt::parse([&b"k=a=b"[..]]);
    assert_eq!(txt.get("k").unwrap().value(), Some(&b"a=b"[..]));
}

#[test]
fn txt_bad_keys_dropped() {
    let txt = Txt::parse([
        &b"=value"[..],  // empty key
        b"=",            // empty key, empty value
        b"\xffkey=1",    // not ASCII
        b"k\x01y=1",     // control character
        b"k\x7fy=1",     // DEL
        b"k\xc3\xa9y=1", // UTF-8, not ASCII
        b"",             // empty: skipped, not counted
        b"spaced key=1", // a space is printable: kept
    ]);
    assert_eq!(txt.dropped(), 6);
    assert_eq!(txt.entries().len(), 1);
    assert_eq!(txt.entries()[0].key(), "spaced key");
}

#[test]
fn txt_bounds() {
    // A string longer than one length byte allows is dropped.
    let mut long = b"k=".to_vec();
    long.resize(256, b'v');
    let txt = Txt::parse([long.clone(), b"protovers=1".to_vec()]);
    assert_eq!(txt.dropped(), 1);
    assert_eq!(txt.protovers(), Some(1));
    long.truncate(255);
    assert_eq!(Txt::parse([long]).entries().len(), 1);

    // Past MAX_TXT_STRINGS strings, the rest are dropped, empty ones
    // included in the count of strings read.
    let many: Vec<Vec<u8>> = (0..200).map(|i| format!("k{i}=v").into_bytes()).collect();
    let txt = Txt::parse(&many);
    assert_eq!(txt.entries().len(), MAX_TXT_STRINGS);
    assert_eq!(txt.dropped(), 200 - MAX_TXT_STRINGS);
    assert_eq!(txt.entries()[0].key(), "k0");
}

#[test]
fn txt_never_panics_on_any_short_string() {
    // Every one- and two-byte string, and three-byte ones around '='.
    for a in 0..=255u8 {
        let _ = Txt::parse([[a]]);
        for b in 0..=255u8 {
            let t = Txt::parse([&[a, b][..], &[b'=', a], &[a, b'=', b]]);
            let _ = (t.protovers(), t.txtvers(), t.ws_path(), t.to_strings());
        }
    }
}

#[test]
fn txt_parse_then_strings_round_trip() {
    let input: Vec<Vec<u8>> = vec![
        b"txtvers=1".to_vec(),
        b"flag".to_vec(),
        b"empty=".to_vec(),
        b"bin=\x00\xff".to_vec(),
    ];
    assert_eq!(Txt::parse(&input).to_strings(), input);
}

// ---- WebSocket path -----------------------------------------------------

#[test]
fn ws_path_omitted_at_root() {
    let root = [b"txtvers=1".to_vec(), b"protovers=3".to_vec()];
    for path in [None, Some("/")] {
        let txt = Txt::for_service(Transport::WebSocket, path).unwrap();
        assert_eq!(strings(&txt), root, "{path:?}");
        assert_eq!(Txt::parse(txt.to_strings()).ws_path(), Ok("/"));
    }
    let txt = Txt::for_service(Transport::WebSocket, Some("/oca")).unwrap();
    assert_eq!(
        strings(&txt),
        [
            b"txtvers=1".to_vec(),
            b"protovers=3".to_vec(),
            b"path=/oca".to_vec()
        ]
    );
    assert_eq!(Txt::parse(txt.to_strings()).ws_path(), Ok("/oca"));
    // An explicit root path received is the root.
    assert_eq!(Txt::parse([&b"path=/"[..]]).ws_path(), Ok("/"));
    let p = "/a/b?x=1%20y";
    assert_eq!(
        Txt::parse(
            Txt::for_service(Transport::WebSocket, Some(p))
                .unwrap()
                .to_strings()
        )
        .ws_path(),
        Ok(p)
    );
}

#[test]
fn ws_path_only_on_websocket() {
    for &t in Transport::ALL {
        if t == Transport::WebSocket {
            continue;
        }
        assert_eq!(
            Txt::for_service(t, Some("/oca")),
            Err(PathError::NotWebSocket)
        );
        assert!(Txt::for_service(t, Some("/")).is_ok());
    }
}

#[test]
fn ws_path_invalid_refused() {
    let longest = format!("/{}", "a".repeat(MAX_PATH_LEN - 1));
    assert!(Txt::for_service(Transport::WebSocket, Some(&longest)).is_ok());
    let too_long = format!("/{}", "a".repeat(MAX_PATH_LEN));
    for bad in [
        "",
        "oca",
        "/a b",
        "/a#b",
        "/\u{e9}",
        "/a\tb",
        too_long.as_str(),
    ] {
        assert_eq!(
            Txt::for_service(Transport::WebSocket, Some(bad)),
            Err(PathError::Invalid),
            "{bad:?}"
        );
    }
    for bad in [
        &b"path"[..],
        b"path=",
        b"path=oca",
        b"path=/a b",
        b"path=/\xff",
        b"PATH=x",
    ] {
        assert_eq!(
            Txt::parse([bad]).ws_path(),
            Err(PathError::Invalid),
            "{bad:?}"
        );
    }
    // The first path key wins, even a bad one.
    assert_eq!(
        Txt::parse([&b"path=x"[..], b"path=/oca"]).ws_path(),
        Err(PathError::Invalid)
    );
}

// ---- Instance names -----------------------------------------------------

#[test]
fn instance_cut_63_on_char() {
    assert_eq!(MAX_INSTANCE_LEN, 63);
    assert_eq!(instance_name(&"a".repeat(70), ""), "a".repeat(63));
    assert_eq!(instance_name(&"a".repeat(63), ""), "a".repeat(63));
    // Two-byte characters: 31 of them, 62 bytes; never half of the 32nd.
    assert_eq!(instance_name(&"\u{e9}".repeat(40), ""), "\u{e9}".repeat(31));
    // Three-byte: 21, 63 bytes exactly.
    assert_eq!(
        instance_name(&"\u{20ac}".repeat(30), ""),
        "\u{20ac}".repeat(21)
    );
    // Four-byte: 15, 60 bytes.
    assert_eq!(
        instance_name(&"\u{1f39b}".repeat(16), ""),
        "\u{1f39b}".repeat(15)
    );
    // One byte, then four-byte ones: 1 + 15 * 4 = 61.
    let mixed = format!("a{}", "\u{1f39b}".repeat(20));
    assert_eq!(instance_name(&mixed, "").len(), 61);
    // A cut that ends on a space is trimmed.
    let spaced = format!("{} b", "a".repeat(62));
    assert_eq!(instance_name(&spaced, ""), "a".repeat(62));

    for name in [
        "a".repeat(100),
        "\u{e9}".repeat(100),
        "x\u{1f39b}".repeat(30),
        "\u{20ac}a".repeat(40),
    ] {
        let cut = instance_name(&name, "");
        assert!(cut.len() <= 63 && name.starts_with(&cut), "{cut}");
    }

    // The rename suffix still fits after cutting.
    assert_eq!(numbered_instance(AMP, 2), "Stage Left Amp (2)");
    assert_eq!(numbered_instance(AMP, 10), "Stage Left Amp (10)");
    for base in [
        "a".repeat(63),
        "\u{e9}".repeat(31),
        "\u{1f39b}".repeat(15),
        format!("{} b", "a".repeat(60)),
    ] {
        for n in [2, 9, 10, 99, 100, u32::MAX] {
            let name = numbered_instance(&base, n);
            let suffix = format!(" ({n})");
            assert!(name.len() <= 63, "{name}: {} bytes", name.len());
            assert!(name.ends_with(&suffix), "{name}");
            let stem = &name[..name.len() - suffix.len()];
            assert!(base.starts_with(stem), "{name}");
            assert!(!stem.ends_with(' ') && !stem.is_empty(), "{name}");
        }
    }
    assert_eq!(
        numbered_instance(&"a".repeat(63), 2),
        format!("{} (2)", "a".repeat(59))
    );
    assert_eq!(
        numbered_instance(&"\u{e9}".repeat(31), 2),
        format!("{} (2)", "\u{e9}".repeat(29))
    );
}

#[test]
fn instance_empty_or_unusable_falls_back() {
    assert_eq!(instance_name(AMP, "Model 2"), AMP);
    assert_eq!(instance_name("", "Model 2"), "Model 2");
    assert_eq!(instance_name(" \t\r\n\u{7f}\u{0} ", "Model 2"), "Model 2");
    assert_eq!(instance_name("", ""), DEFAULT_INSTANCE);
    assert_eq!(instance_name("\u{1}", " "), "AES70 device");
    // Control characters become spaces; the ends are trimmed.
    assert_eq!(
        instance_name("  Stage\nLeft\u{7}Amp \t", ""),
        "Stage Left Amp"
    );
    // Unicode white space is trimmed too.
    assert_eq!(instance_name("\u{3000}Amp\u{a0}", ""), "Amp");
    // Dots and other printable characters stay (the codec escapes them).
    assert_eq!(instance_name("Amp. v2 (rack)", ""), "Amp. v2 (rack)");
    // n of 0 and 1 are the name itself; an empty base is the default.
    assert_eq!(numbered_instance(AMP, 0), AMP);
    assert_eq!(numbered_instance(AMP, 1), AMP);
    assert_eq!(numbered_instance("", 2), "AES70 device (2)");
    assert_eq!(numbered_instance(" Amp\n", 3), "Amp (3)");
}

// ---- Service types ------------------------------------------------------

#[test]
fn type_spellings_normalise() {
    let spellings = |base: &str| {
        let upper = base.to_ascii_uppercase();
        let mixed: String = base
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();
        let mut all = Vec::new();
        for b in [base.to_string(), upper, mixed] {
            for tail in ["", ".", ".local", ".local.", ".LOCAL", ".Local."] {
                all.push(format!("{b}{tail}"));
            }
        }
        all
    };
    for &t in Transport::ALL {
        assert_eq!(Transport::from_service_type(t.service_type()), Ok(t));
        for s in spellings(t.service_type()) {
            assert_eq!(Transport::from_service_type(&s), Ok(t), "{s}");
        }
    }
    let written: Vec<_> = Transport::ALL.iter().map(|t| t.service_type()).collect();
    assert_eq!(
        written,
        ["_oca._tcp", "_ocasec._tcp", "_oca._udp", "_ocaws._tcp"]
    );
    // AES70-3-2024 Table 4 has no secure UDP service type (8.4.3.3.6).
    assert_eq!(
        Transport::from_service_type("_ocasec._udp"),
        Err(ServiceTypeError::Unknown)
    );

    for unknown in [
        "",
        ".",
        "..",
        "_oca",
        "_oca.",
        "oca._tcp",
        "_oca.tcp",
        "_oca._sctp",
        "_http._tcp",
        "_ocaws._udp",
        "_ocawss._tcp",
        "_ocasecws._tcp",
        "_sub._oca._tcp",
        "_x._sub._oca._tcp",
        " _oca._tcp",
        "_oca._tcp ",
        "_oca\\._tcp",
        "_oca._tcp\u{0}",
        "_ocа._tcp", // Cyrillic a
        "_oca._tcp..",
        "_oca._tcp.local..",
        "_oca..local",
    ] {
        assert_eq!(
            Transport::from_service_type(unknown),
            Err(ServiceTypeError::Unknown),
            "{unknown:?}"
        );
    }
    for other_domain in [
        "_oca._tcp.example.com",
        "_oca._tcp.example.com.",
        "_oca._tcp.local.local",
        "_oca._tcp.lan",
    ] {
        assert_eq!(
            Transport::from_service_type(other_domain),
            Err(ServiceTypeError::Domain),
            "{other_domain:?}"
        );
    }
}

#[test]
fn table_refuses_unknown_types() {
    let mut table = DeviceTable::new(TableLimits::default());
    let s = Seen::new("_http._tcp", AMP, 1, "amp.local", 80);
    assert_eq!(
        table.seen(&s),
        Err(SeenError::ServiceType(ServiceTypeError::Unknown))
    );
    assert_eq!(
        table.lost("_http._tcp", AMP, 1),
        Err(ServiceTypeError::Unknown)
    );
    assert!(table.devices().is_empty());
    // Two spellings of one type are one way.
    let a = [ip(10)];
    assert_eq!(
        table.seen(&Seen::new("_OCA._TCP.local.", AMP, 1, "amp.local", 65000).with_addresses(&a)),
        Ok(Change::Added)
    );
    assert_eq!(
        table.seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&a)),
        Ok(Change::Unchanged)
    );
    assert_eq!(table.lost("_oca._tcp.", AMP, 1), Ok(Change::Removed));
}

// ---- The merged table ---------------------------------------------------

#[test]
fn types_merge_per_instance() {
    let mut table = DeviceTable::new(TableLimits::default());
    let a1 = [ip(10)];
    let a2 = [ip(20)];
    let txt = Txt::for_service(Transport::Tcp, None).unwrap().to_strings();
    let tcp1 = Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000)
        .with_addresses(&a1)
        .with_txt(&txt);
    assert_eq!(table.seen(&tcp1), Ok(Change::Added));
    assert_eq!(table.seen(&tcp1), Ok(Change::Unchanged));
    let ws1 = Seen::new("_ocaws._tcp", AMP, 1, "amp.local", 65001).with_addresses(&a1);
    assert_eq!(table.seen(&ws1), Ok(Change::Updated));
    let udp1 = Seen::new("_oca._udp", AMP, 1, "amp.local", 65002).with_addresses(&a1);
    assert_eq!(table.seen(&udp1), Ok(Change::Updated));
    let sec1 = Seen::new("_ocasec._tcp", AMP, 1, "amp.local", 65003).with_addresses(&a1);
    assert_eq!(table.seen(&sec1), Ok(Change::Updated));
    // The same type on a second interface: its own way, its own addresses.
    let tcp2 = Seen::new("_oca._tcp", AMP, 2, "amp.local", 65000).with_addresses(&a2);
    assert_eq!(table.seen(&tcp2), Ok(Change::Updated));
    // Another device is another record.
    let other =
        Seen::new("_oca._tcp", "Stage Right Amp", 1, "amp2.local", 65000).with_addresses(&a2);
    assert_eq!(table.seen(&other), Ok(Change::Added));
    assert_eq!(table.devices().len(), 2);

    let amp = table.get(AMP).unwrap();
    assert_eq!(amp.instance(), AMP);
    let ways: Vec<_> = amp
        .ways()
        .iter()
        .map(|w| (w.transport(), w.interface(), w.port()))
        .collect();
    assert_eq!(
        ways,
        [
            (Transport::Tcp, 1, 65000),
            (Transport::Tcp, 2, 65000),
            (Transport::TcpSecure, 1, 65003),
            (Transport::Udp, 1, 65002),
            (Transport::WebSocket, 1, 65001),
        ]
    );
    assert_eq!(amp.ways()[0].addresses(), a1);
    assert_eq!(amp.ways()[1].addresses(), a2);
    assert_eq!(amp.ways()[0].txt().protovers(), Some(3));
    assert_eq!(amp.ways()[0].host(), "amp.local");

    // A change of a way's port, host, addresses or TXT is an update.
    let moved = Seen::new("_oca._tcp", AMP, 1, "amp.local", 65010).with_addresses(&a1);
    assert_eq!(table.seen(&moved), Ok(Change::Updated));
    assert_eq!(table.get(AMP).unwrap().ways()[0].port(), 65010);
    assert_eq!(table.get(AMP).unwrap().ways().len(), 5);

    // Names differing in ASCII case are one instance (RFC 6762 §16).
    assert_eq!(table.get("stage left AMP").unwrap().instance(), AMP);
    let upper = Seen::new("_oca._udp", "STAGE LEFT AMP", 2, "amp.local", 65002);
    assert_eq!(table.seen(&upper), Ok(Change::Updated));
    assert_eq!(table.get(AMP).unwrap().ways().len(), 6);
    assert_eq!(
        table.lost("_oca._udp", "stage left amp", 2),
        Ok(Change::Updated)
    );

    // A way going removes only that way.
    assert_eq!(table.lost("_oca._udp", AMP, 1), Ok(Change::Updated));
    assert_eq!(table.lost("_oca._udp", AMP, 1), Ok(Change::Unchanged));
    assert_eq!(table.lost("_oca._tcp", AMP, 3), Ok(Change::Unchanged));
    assert_eq!(table.lost("_oca._tcp", "Nobody", 1), Ok(Change::Unchanged));
    assert_eq!(table.lost("_oca._tcp", AMP, 2), Ok(Change::Updated));
    assert_eq!(table.lost("_ocasec._tcp", AMP, 1), Ok(Change::Updated));
    assert_eq!(table.lost("_ocaws._tcp", AMP, 1), Ok(Change::Updated));
    assert_eq!(table.get(AMP).unwrap().ways().len(), 1);
    // The record goes with its last way; the other device stays.
    assert_eq!(table.lost("_oca._tcp", AMP, 1), Ok(Change::Removed));
    assert!(table.get(AMP).is_none());
    assert_eq!(table.devices().len(), 1);
    assert_eq!(table.devices()[0].instance(), "Stage Right Amp");
}

#[test]
fn non_ascii_case_is_another_instance() {
    // RFC 6762 §16: only ASCII letters compare case-insensitively.
    let mut table = DeviceTable::new(TableLimits::default());
    let a = [ip(10)];
    let s1 = Seen::new("_oca._tcp", "\u{c4}mp", 1, "a.local", 65000).with_addresses(&a);
    let s2 = Seen::new("_oca._tcp", "\u{e4}mp", 1, "b.local", 65000).with_addresses(&a);
    assert_eq!(table.seen(&s1), Ok(Change::Added));
    assert_eq!(table.seen(&s2), Ok(Change::Added));
    assert_eq!(table.devices().len(), 2);
}

#[test]
fn seen_refuses_unusable_records() {
    let mut table = DeviceTable::new(TableLimits::default());
    let long_instance = "a".repeat(64);
    let ok_instance = "\u{e9}".repeat(31);
    let long_host = "h".repeat(256);
    let cases = [
        (
            Seen::new("_oca._tcp", "", 1, "amp.local", 1),
            SeenError::Instance,
        ),
        (
            Seen::new("_oca._tcp", &long_instance, 1, "amp.local", 1),
            SeenError::Instance,
        ),
        (
            Seen::new("_oca._tcp", "a\nb", 1, "amp.local", 1),
            SeenError::Instance,
        ),
        (
            Seen::new("_oca._tcp", "a\u{7f}", 1, "amp.local", 1),
            SeenError::Instance,
        ),
        (Seen::new("_oca._tcp", AMP, 1, "", 1), SeenError::Host),
        (
            Seen::new("_oca._tcp", AMP, 1, &long_host, 1),
            SeenError::Host,
        ),
        (
            Seen::new("_oca._tcp", AMP, 1, "a\u{0}.local", 1),
            SeenError::Host,
        ),
        (
            Seen::new("_oca._tcp", AMP, 1, "amp.local", 0),
            SeenError::Port,
        ),
    ];
    for (s, e) in cases {
        assert_eq!(table.seen(&s), Err(e), "{s:?}");
    }
    assert!(table.devices().is_empty());
    let s = Seen::new("_oca._tcp", &ok_instance, 1, &long_host[..255], 1);
    assert_eq!(table.seen(&s), Ok(Change::Added));
    // A refused update leaves the way as it was.
    let bad = Seen::new("_oca._tcp", &ok_instance, 1, &long_host[..255], 0);
    assert_eq!(table.seen(&bad), Err(SeenError::Port));
    assert_eq!(table.get(&ok_instance).unwrap().ways()[0].port(), 1);
}

#[test]
fn addresses_filtered_sorted_bounded() {
    let mut limits = TableLimits::default();
    limits.max_addresses = 3;
    let mut table = DeviceTable::new(limits);
    let addrs = [
        v4(169, 254, 7, 7),
        ip(30),
        v4(0, 0, 0, 0),
        v4(255, 255, 255, 255),
        v4(224, 0, 0, 251),
        ip(30),
        ip(5),
        ip(200),
        v4(10, 1, 1, 1),
    ];
    let s = Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&addrs);
    table.seen(&s).unwrap();
    // Link-local kept, but last; the bound keeps the first three.
    assert_eq!(
        table.get(AMP).unwrap().ways()[0].addresses(),
        [v4(10, 1, 1, 1), ip(5), ip(30)]
    );
    // A way with no address yet is held, and gains them later.
    let s = Seen::new("_oca._udp", AMP, 1, "amp.local", 65000);
    table.seen(&s).unwrap();
    assert!(table.get(AMP).unwrap().ways()[1].addresses().is_empty());
}

#[test]
fn table_bounded_against_floods() {
    let mut limits = TableLimits::default();
    limits.max_devices = 2;
    limits.max_ways = 2;
    let mut table = DeviceTable::new(limits);
    let a = [ip(10)];
    let s = |inst: &'static str, iface: u32| {
        Seen::new("_oca._tcp", inst, iface, "amp.local", 65000).with_addresses(&a)
    };
    assert_eq!(table.seen(&s("A", 1)), Ok(Change::Added));
    assert_eq!(table.seen(&s("B", 1)), Ok(Change::Added));
    assert_eq!(table.seen(&s("C", 1)), Err(SeenError::Full));
    assert_eq!(table.seen(&s("A", 2)), Ok(Change::Updated));
    assert_eq!(table.seen(&s("A", 3)), Err(SeenError::Full));
    // Existing ways still update when full.
    let moved = Seen::new("_oca._tcp", "A", 2, "amp.local", 65001).with_addresses(&a);
    assert_eq!(table.seen(&moved), Ok(Change::Updated));
    // Room again once one goes.
    assert_eq!(table.lost("_oca._tcp", "B", 1), Ok(Change::Removed));
    assert_eq!(table.seen(&s("C", 1)), Ok(Change::Added));

    // A flood of names never grows the default table past its bound.
    let mut table = DeviceTable::new(TableLimits::default());
    for i in 0..10_000 {
        let name = format!("spoof {i}");
        let _ = table.seen(&Seen::new("_oca._tcp", &name, 1, "x.local", 1));
    }
    assert_eq!(table.devices().len(), TableLimits::default().max_devices);
}

// ---- The picker ---------------------------------------------------------

#[test]
fn pick_prefers_tcp() {
    let mut table = DeviceTable::new(TableLimits::default());
    let a = [ip(10)];
    let path = Txt::for_service(Transport::WebSocket, Some("/oca"))
        .unwrap()
        .to_strings();
    let ws = Seen::new("_ocaws._tcp", AMP, 1, "amp.local", 65001)
        .with_addresses(&a)
        .with_txt(&path);
    let sec = Seen::new("_ocasec._tcp", AMP, 1, "amp.local", 65003).with_addresses(&a);
    table.seen(&ws).unwrap();
    table.seen(&sec).unwrap();
    // WebSocket when there is no TCP; never the secure type.
    let p = table.get(AMP).unwrap().pick().unwrap();
    assert_eq!(
        (p.transport, p.address, p.port, p.path.as_deref()),
        (Transport::WebSocket, ip(10), 65001, Some("/oca"))
    );
    let tcp = Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&a);
    table.seen(&tcp).unwrap();
    let rec = table.get(AMP).unwrap();
    let p = rec.pick().unwrap();
    assert_eq!(
        (p.transport, p.address, p.port, p.path),
        (Transport::Tcp, ip(10), 65000, None)
    );
    let all: Vec<_> = rec.candidates().iter().map(|c| c.transport).collect();
    assert_eq!(all, [Transport::Tcp, Transport::WebSocket]);
}

#[test]
fn pick_never_secure_or_udp_and_says_so() {
    let mut table = DeviceTable::new(TableLimits::default());
    let a = [ip(10)];
    for t in ["_oca._udp", "_ocasec._tcp"] {
        table
            .seen(&Seen::new(t, AMP, 1, "amp.local", 65000).with_addresses(&a))
            .unwrap();
    }
    let rec = table.get(AMP).unwrap();
    assert!(rec.candidates().is_empty());
    let PickError::NoWay(e) = rec.pick().unwrap_err() else {
        panic!("not NoWay")
    };
    assert_eq!(e.unsupported, [Transport::TcpSecure, Transport::Udp]);
    assert!(!e.without_address && !e.bad_path && !e.addresses_dropped);
    let text = rec.pick().unwrap_err().to_string();
    assert!(
        text.contains("_ocasec._tcp") && text.contains("_oca._udp"),
        "{text}"
    );
    for &t in Transport::ALL {
        assert_eq!(
            t.usable(),
            matches!(t, Transport::Tcp | Transport::WebSocket),
            "{t}"
        );
    }
}

fn no_way(table: &DeviceTable) -> NoWay {
    match table.get(AMP).unwrap().pick() {
        Err(PickError::NoWay(e)) => e,
        other => panic!("not NoWay: {other:?}"),
    }
}

#[test]
fn pick_skips_ways_without_address_or_with_bad_path() {
    let mut table = DeviceTable::new(TableLimits::default());
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000))
        .unwrap();
    let e = no_way(&table);
    assert!(e.without_address && e.unsupported.is_empty());

    let a = [ip(10)];
    let bad = [b"path=oca".to_vec()];
    table
        .seen(
            &Seen::new("_ocaws._tcp", AMP, 1, "amp.local", 65001)
                .with_addresses(&a)
                .with_txt(&bad),
        )
        .unwrap();
    let e = no_way(&table);
    assert!(e.without_address && e.bad_path);

    // The WebSocket way at its root, with an address: picked, path "/".
    table
        .seen(&Seen::new("_ocaws._tcp", AMP, 1, "amp.local", 65001).with_addresses(&a))
        .unwrap();
    let p = table.get(AMP).unwrap().pick().unwrap();
    assert_eq!(
        (p.transport, p.path.as_deref()),
        (Transport::WebSocket, Some("/"))
    );
}

#[test]
fn pick_deterministic_among_addresses() {
    let ll = v4(169, 254, 1, 1);
    let sets: [(u32, &[IpAddr]); 3] = [(3, &[ip(20), ll]), (2, &[ip(9), ip(5)]), (1, &[ip(9)])];
    let mut orders = Vec::new();
    for rev in [false, true] {
        let mut table = DeviceTable::new(TableLimits::default());
        let mut sets = sets;
        if rev {
            sets.reverse();
        }
        for (iface, addrs) in sets {
            let s = Seen::new("_oca._tcp", AMP, iface, "amp.local", 65000).with_addresses(addrs);
            table.seen(&s).unwrap();
        }
        let c: Vec<_> = table
            .get(AMP)
            .unwrap()
            .candidates()
            .iter()
            .map(|c| (c.address, c.interface))
            .collect();
        orders.push(c);
    }
    assert_eq!(orders[0], orders[1]);
    assert_eq!(
        orders[0],
        [(ip(5), 2), (ip(9), 1), (ip(9), 2), (ip(20), 3), (ll, 3)]
    );
}

#[test]
fn errors_display() {
    assert!(!ServiceTypeError::Unknown.to_string().is_empty());
    assert!(!PathError::Invalid.to_string().is_empty());
    assert!(!SeenError::Full.to_string().is_empty());
    fn is_error<E: std::error::Error>(_: &E) {}
    is_error(&ServiceTypeError::Domain);
    is_error(&PathError::NotWebSocket);
    is_error(&SeenError::Port);
}

// ---- Fix round 1: intake, ambiguity, bounds -----------------------------

#[test]
fn intake_drops_addresses_pointing_elsewhere() {
    // The reviewer's cases: a loopback address beside a real one, and an
    // address in 0.0.0.0/8, both from the network.
    let mut table = DeviceTable::new(TableLimits::default());
    let a = [v4(127, 0, 0, 1), ip(50)];
    let s = Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&a);
    table.seen(&s).unwrap();
    let way = &table.get(AMP).unwrap().ways()[0];
    assert_eq!(way.addresses(), [ip(50)]);
    assert_eq!(way.dropped_addresses(), 1);
    assert_eq!(table.get(AMP).unwrap().pick().unwrap().address, ip(50));

    let mut table = DeviceTable::new(TableLimits::default());
    let a = [v4(0, 0, 6, 101)];
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&a))
        .unwrap();
    let e = no_way(&table);
    assert!(e.addresses_dropped && !e.without_address, "{e:?}");
    let text = table.get(AMP).unwrap().pick().unwrap_err().to_string();
    assert!(text.contains("dropped"), "{text}");

    // Every range that does not name a peer on the link.
    let mut table = DeviceTable::new(TableLimits::default());
    let a = [
        v4(127, 1, 2, 3),
        v4(0, 0, 0, 0),
        v4(0, 255, 255, 255),
        v4(240, 0, 0, 1),
        v4(255, 255, 255, 254),
        v4(255, 255, 255, 255),
        v4(224, 0, 0, 251),
        v4(239, 1, 1, 1),
        ip(7),
    ];
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&a))
        .unwrap();
    let way = &table.get(AMP).unwrap().ways()[0];
    assert_eq!(way.addresses(), [ip(7)]);
    assert_eq!(way.dropped_addresses(), 8);
}

#[test]
fn loopback_kept_only_on_a_loopback_interface() {
    let mut table = DeviceTable::new(TableLimits::default());
    let a = [
        v4(127, 0, 0, 1),
        v4(127, 9, 9, 9),
        v4(0, 0, 0, 1),
        v4(240, 0, 0, 1),
    ];
    let s = Seen::new("_oca._tcp", AMP, 7, "amp.local", 65000)
        .with_addresses(&a)
        .with_loopback_interface(true);
    assert!(s.loopback_interface);
    assert!(!Seen::new("_oca._tcp", AMP, 7, "amp.local", 65000).loopback_interface);
    table.seen(&s).unwrap();
    let way = &table.get(AMP).unwrap().ways()[0];
    assert_eq!(way.addresses(), [v4(127, 0, 0, 1), v4(127, 9, 9, 9)]);
    assert_eq!(way.dropped_addresses(), 2);
}

#[test]
fn ipv6_dropped_and_counted() {
    let mut table = DeviceTable::new(TableLimits::default());
    let a = [
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
        IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
        ip(10),
    ];
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&a))
        .unwrap();
    let way = &table.get(AMP).unwrap().ways()[0];
    assert_eq!(way.addresses(), [ip(10)]);
    assert_eq!(way.dropped_addresses(), 3);
}

#[test]
fn differing_hosts_are_ambiguous() {
    let mut table = DeviceTable::new(TableLimits::default());
    let real = [ip(10)];
    let spoof = [ip(1)];
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&real))
        .unwrap();
    // Another spelling of the same host is the same host.
    table
        .seen(&Seen::new("_ocaws._tcp", AMP, 1, "AMP.local.", 65001).with_addresses(&real))
        .unwrap();
    assert_eq!(table.get(AMP).unwrap().hosts(), ["amp.local"]);
    assert_eq!(table.get(AMP).unwrap().pick().unwrap().address, ip(10));

    // A second host claims the name on another link.
    table
        .seen(&Seen::new("_oca._tcp", AMP, 2, "spoof.local", 65000).with_addresses(&spoof))
        .unwrap();
    let rec = table.get(AMP).unwrap();
    assert_eq!(rec.hosts(), ["amp.local", "spoof.local"]);
    let Err(PickError::Ambiguous(choices)) = rec.pick() else {
        panic!("not Ambiguous: {:?}", rec.pick())
    };
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[0].host, "amp.local");
    assert_eq!(choices[0].interfaces, [1]);
    let c0: Vec<_> = choices[0]
        .candidates
        .iter()
        .map(|c| (c.transport, c.address))
        .collect();
    assert_eq!(
        c0,
        [(Transport::Tcp, ip(10)), (Transport::WebSocket, ip(10))]
    );
    assert_eq!(choices[1].host, "spoof.local");
    assert_eq!(choices[1].interfaces, [2]);
    assert_eq!(choices[1].candidates[0].address, ip(1));
    let text = rec.pick().unwrap_err().to_string();
    assert!(
        text.contains("amp.local") && text.contains("spoof.local"),
        "{text}"
    );

    // The caller chooses explicitly.
    assert_eq!(rec.pick_on(1).unwrap().address, ip(10));
    assert_eq!(rec.pick_on(2).unwrap().address, ip(1));
    assert!(matches!(rec.pick_on(3), Err(PickError::NoWay(_))));
    assert_eq!(rec.pick_host("Amp.Local.").unwrap().address, ip(10));
    assert_eq!(rec.pick_host("spoof.local").unwrap().address, ip(1));
    assert!(matches!(
        rec.pick_host("other.local"),
        Err(PickError::NoWay(_))
    ));

    // Two hosts on one interface: pick_on is ambiguous too.
    table
        .seen(&Seen::new("_ocaws._tcp", AMP, 2, "amp.local", 65001).with_addresses(&real))
        .unwrap();
    let rec = table.get(AMP).unwrap();
    assert!(matches!(rec.pick_on(2), Err(PickError::Ambiguous(_))));
    assert_eq!(rec.pick_host("amp.local").unwrap().interface, 1);

    // A host whose only ways cannot be used still makes it ambiguous.
    let mut table = DeviceTable::new(TableLimits::default());
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_addresses(&real))
        .unwrap();
    table
        .seen(&Seen::new("_ocasec._tcp", AMP, 1, "other.local", 65000).with_addresses(&spoof))
        .unwrap();
    let Err(PickError::Ambiguous(choices)) = table.get(AMP).unwrap().pick() else {
        panic!("not Ambiguous")
    };
    assert!(choices[1].candidates.is_empty());
    // Once the second host's way goes, the name is plain again.
    table.lost("_ocasec._tcp", AMP, 1).unwrap();
    assert_eq!(table.get(AMP).unwrap().pick().unwrap().address, ip(10));
}

#[test]
fn txt_bytes_bounded_per_way() {
    assert_eq!(TableLimits::default().max_txt_bytes, 1300);
    let mut table = DeviceTable::new(TableLimits::default());
    // 20 strings of 100 bytes, 101 on the wire with the length byte: 12
    // fit in 1300, the rest are dropped.
    let txt: Vec<Vec<u8>> = (0..20)
        .map(|i| {
            let mut s = format!("k{i:02}=").into_bytes();
            s.resize(100, b'v');
            s
        })
        .collect();
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_txt(&txt))
        .unwrap();
    let t = table.get(AMP).unwrap().ways()[0].txt();
    assert_eq!(t.entries().len(), 12);
    assert_eq!(t.dropped(), 8);
    assert_eq!(t.entries()[11].key(), "k11");

    let mut limits = TableLimits::default();
    limits.max_txt_bytes = 22;
    let mut table = DeviceTable::new(limits);
    let txt = Txt::for_service(Transport::Tcp, None).unwrap().to_strings();
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_txt(&txt))
        .unwrap();
    // txtvers=1 is 10 bytes on the wire, protovers=3 12: both fit in 22.
    assert_eq!(table.get(AMP).unwrap().ways()[0].txt().protovers(), Some(3));
    limits.max_txt_bytes = 21;
    let mut table = DeviceTable::new(limits);
    table
        .seen(&Seen::new("_oca._tcp", AMP, 1, "amp.local", 65000).with_txt(&txt))
        .unwrap();
    let t = table.get(AMP).unwrap().ways()[0].txt();
    assert_eq!(
        (t.txtvers(), t.protovers(), t.dropped()),
        (Some(1), None, 1)
    );
}

#[test]
fn full_table_refuses_and_counts() {
    let mut limits = TableLimits::default();
    limits.max_devices = 1;
    let mut table = DeviceTable::new(limits);
    assert!(!table.is_full());
    assert_eq!(table.full_refusals(), 0);
    table
        .seen(&Seen::new("_oca._tcp", "A", 1, "a.local", 1))
        .unwrap();
    assert!(table.is_full());
    for _ in 0..3 {
        assert_eq!(
            table.seen(&Seen::new("_oca._tcp", "B", 1, "b.local", 1)),
            Err(SeenError::Full)
        );
    }
    assert_eq!(table.full_refusals(), 3);
    // Nothing was evicted.
    assert!(table.get("A").is_some());
    // Other refusals are not counted there.
    let _ = table.seen(&Seen::new("_oca._tcp", "A", 1, "a.local", 0));
    assert_eq!(table.full_refusals(), 3);
    table.lost("_oca._tcp", "A", 1).unwrap();
    assert!(!table.is_full());
}

#[test]
fn instance_without_visible_character_is_unusable() {
    for invisible in [
        "\u{200b}",
        "\u{200c}\u{200d}",
        "\u{2060}",
        "\u{feff}",
        "\u{202e}\u{202a}",
        "\u{2066}\u{2069}",
        "\u{200e}\u{200f}\u{61c}",
        " \u{200b}\t\u{feff}\u{1} ",
    ] {
        assert_eq!(
            instance_name(invisible, "Model 2"),
            "Model 2",
            "{invisible:?}"
        );
        assert_eq!(
            instance_name("", invisible),
            DEFAULT_INSTANCE,
            "{invisible:?}"
        );
    }
    // Stripped from the ends; kept inside.
    assert_eq!(
        instance_name("\u{200b}\u{202e}Amp\u{2060}\u{feff}", ""),
        "Amp"
    );
    assert_eq!(instance_name("A\u{200d}B", ""), "A\u{200d}B");
    // A cut that leaves an invisible character at the end drops it.
    let name = format!("{}\u{200b}xyz", "a".repeat(62));
    assert_eq!(instance_name(&name, ""), "a".repeat(62));
}

#[test]
fn cut_keeps_combining_marks_with_their_base() {
    // "a", then 21 times e + U+0301 (3 bytes): 64 bytes. A cut at 63
    // would strip the last e of its accent: the whole e goes.
    let name = format!("a{}", "e\u{301}".repeat(21));
    assert_eq!(
        instance_name(&name, ""),
        format!("a{}", "e\u{301}".repeat(20))
    );
    // Exactly 63 bytes: kept whole.
    let name = "e\u{301}".repeat(21);
    assert_eq!(instance_name(&name, ""), name);
    // A base with two marks, the cut between them.
    let name = format!("{}o\u{308}\u{304}", "a".repeat(59));
    assert_eq!(instance_name(&name, ""), "a".repeat(59));
    // Variation selector, ZWJ sequence, skin tone, enclosing keycap.
    for tail in [
        "\u{2764}\u{fe0f}",
        "\u{1f468}\u{200d}\u{1f3a4}",
        "\u{1f44d}\u{1f3fd}",
        "1\u{20e3}",
        "x\u{fe20}\u{fe21}",
        "x\u{1ab0}",
        "x\u{1dc0}",
    ] {
        let name = format!("{}{tail}", "a".repeat(60));
        let cut = instance_name(&name, "");
        assert!(name.len() > 63 || cut == name, "{tail:?}");
        if name.len() > 63 {
            assert_eq!(cut, "a".repeat(60), "{tail:?}");
        }
    }
    // With the suffix too.
    let base = format!("{}e\u{301}", "a".repeat(58));
    assert_eq!(
        numbered_instance(&base, 2),
        format!("{} (2)", "a".repeat(58))
    );
    // Best effort: a name that is one base and only marks past 63 bytes is
    // cut between marks rather than emptied.
    let name = format!("a{}", "\u{301}".repeat(40));
    let cut = instance_name(&name, "");
    assert!(cut.len() <= 63 && cut.starts_with('a') && name.starts_with(&cut));
}

/// The marks the cut keeps with their base character (the test's own copy
/// of the crate's list).
fn attached(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff
        | 0xfe20..=0xfe2f | 0xfe00..=0xfe0f | 0xe0100..=0xe01ef | 0x200d
        | 0x1f3fb..=0x1f3ff)
}

fn invisible_end(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c as u32,
            0x200b..=0x200f | 0x2060 | 0xfeff | 0x061c | 0x202a..=0x202e | 0x2066..=0x2069)
}

#[test]
fn cut_and_suffix_rule_sampled() {
    let alphabet = [
        'a',
        'Z',
        ' ',
        '\t',
        '\u{e9}',
        '\u{20ac}',
        '\u{1f39b}',
        '\u{301}',
        '\u{200d}',
        '\u{fe0f}',
        '\u{200b}',
        '\u{202e}',
        '\u{0}',
        '.',
        '(',
        '2',
        ')',
        '\u{1f3fd}',
    ];
    let ns = [0, 1, 2, 9, 10, 99, 100, 12345, u32::MAX];
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };
    for _ in 0..20_000 {
        let len = next() % 48;
        let base: String = (0..len)
            .map(|_| alphabet[next() % alphabet.len()])
            .collect();
        let n = ns[next() % ns.len()];
        let plain = instance_name(&base, "");
        let name = numbered_instance(&base, n);
        for (stem, whole) in [(plain.as_str(), plain.as_str()), {
            let suffix = format!(" ({n})");
            if n >= 2 {
                assert!(name.ends_with(&suffix), "{base:?} {n}: {name:?}");
                (&name[..name.len() - suffix.len()], name.as_str())
            } else {
                assert_eq!(name, plain);
                (name.as_str(), name.as_str())
            }
        }] {
            assert!(whole.len() <= 63, "{base:?} {n}: {whole:?}");
            assert!(!stem.is_empty(), "{base:?} {n}");
            let first = stem.chars().next().unwrap();
            let last = stem.chars().next_back().unwrap();
            assert!(
                !invisible_end(first) && !invisible_end(last),
                "{base:?} {n}: {stem:?}"
            );
            if plain == DEFAULT_INSTANCE {
                assert!(DEFAULT_INSTANCE.starts_with(stem));
                continue;
            }
            assert!(
                plain.starts_with(stem),
                "{base:?} {n}: {stem:?} of {plain:?}"
            );
            // The cut never strips a base of its marks, unless the base is
            // the first character and only marks follow it (best effort).
            if let Some(after) = plain[stem.len()..].chars().next() {
                // A trailing invisible character trimmed away is not a mark
                // stripped of its base.
                if attached(after) && !invisible_end(after) {
                    assert!(
                        stem.chars().skip(1).all(attached),
                        "{base:?} {n}: {stem:?} then {after:?}"
                    );
                }
            }
        }
    }
}

// ---- Fix round 2: no silent root after a cap ----------------------------

#[test]
fn ws_path_invalid_when_a_cap_dropped_strings() {
    // Under the string-count cap: the path, if any, could be past it.
    let mut many: Vec<Vec<u8>> = (0..MAX_TXT_STRINGS)
        .map(|i| format!("k{i}=v").into_bytes())
        .collect();
    assert_eq!(Txt::parse(&many).ws_path(), Ok("/"));
    assert!(!Txt::parse(&many).truncated());
    many.push(b"path=/oca".to_vec());
    let txt = Txt::parse(&many);
    assert!(txt.truncated());
    assert_eq!(txt.ws_path(), Err(PathError::Invalid));
    // A string too long for its length byte could be the path.
    let mut long = b"path=/".to_vec();
    long.resize(256, b'a');
    let txt = Txt::parse([long]);
    assert!(txt.truncated());
    assert_eq!(txt.ws_path(), Err(PathError::Invalid));
    // A path kept before the cap is still read.
    let mut first = vec![b"path=/oca".to_vec()];
    first.extend((0..100).map(|i| format!("k{i}=v").into_bytes()));
    assert_eq!(Txt::parse(&first).ws_path(), Ok("/oca"));
    // Drops that cannot hide a path key (repeats, bad keys) are not a cap.
    let txt = Txt::parse([&b"=x"[..], b"\xffk=1", b"k=1", b"K=2"]);
    assert_eq!(txt.dropped(), 3);
    assert!(!txt.truncated());
    assert_eq!(txt.ws_path(), Ok("/"));

    // The table's byte cap: the WebSocket way is not picked, and says why.
    let mut limits = TableLimits::default();
    limits.max_txt_bytes = 22;
    let mut table = DeviceTable::new(limits);
    let a = [ip(10)];
    let txt = Txt::for_service(Transport::WebSocket, Some("/oca"))
        .unwrap()
        .to_strings();
    table
        .seen(
            &Seen::new("_ocaws._tcp", AMP, 1, "amp.local", 65001)
                .with_addresses(&a)
                .with_txt(&txt),
        )
        .unwrap();
    let way = &table.get(AMP).unwrap().ways()[0];
    assert!(way.txt().truncated());
    assert_eq!(way.txt().ws_path(), Err(PathError::Invalid));
    assert!(no_way(&table).bad_path);
}

/// `protovers` is the AES70 version the device's device manager answers to
/// `GetOcaVersion` (AES70-3-2024 8.5.5, Table 5): one constant, two readers.
#[test]
fn protovers_is_what_the_device_manager_answers() {
    use aes70_device::testing::Peer;
    use aes70_device::{Device, DeviceInfo, Limits};
    use aes70_model::{object_numbers::DEVICE_MANAGER, oca_device_manager};
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let mut peer = Peer::connect(&mut dev);
    let (version,): (u16,) = peer
        .call(
            &mut dev,
            DEVICE_MANAGER,
            oca_device_manager::GET_OCA_VERSION,
            &(),
        )
        .unwrap();
    assert_eq!(aes70_discovery::PROTOVERS, version);
    let txt = Txt::for_service(Transport::Tcp, None).unwrap();
    assert_eq!(txt.protovers(), Some(version));
    assert_eq!(
        strings(&txt)[1],
        format!("protovers={version}").into_bytes()
    );
}

/// A peer that announces another number (1, from older Primo and others) is
/// read as it is: the number is never a reason to refuse it.
#[test]
fn a_received_protovers_of_any_number_is_kept() {
    for n in ["1", "2", "3", "99"] {
        let txt = Txt::parse([&b"txtvers=1"[..], format!("protovers={n}").as_bytes()]);
        assert_eq!(txt.protovers(), n.parse().ok());
    }
}
