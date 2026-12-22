// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The discovery inputs: a DNS-SD answer as a browser hands it over (a
//! service type, an instance name, a host, a port, TXT strings and
//! addresses, all the sender's) into `Txt::parse`, `Seen` and
//! `DeviceTable::seen`, then lost again; and the names a device makes
//! from a device name it is given. The table never passes its limits, a
//! TXT record read is written and read back the same, and an instance
//! name is never longer than a DNS label.

#![no_main]

use anyway_control_discovery::{
    instance_name, numbered_instance, DeviceTable, Seen, TableLimits, Transport, Txt,
    MAX_INSTANCE_LEN,
};
use libfuzzer_sys::fuzz_target;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Takes a length byte and that many bytes.
fn take<'a>(rest: &mut &'a [u8]) -> &'a [u8] {
    let Some((&n, tail)) = rest.split_first() else {
        return &[];
    };
    let n = usize::from(n).min(tail.len());
    let (out, tail) = tail.split_at(n);
    *rest = tail;
    out
}

const TYPES: [&str; 5] = [
    "_oca._tcp.local.",
    "_ocasec._tcp.local.",
    "_ocaws._tcp.local.",
    "_oca._udp.local.",
    "_http._tcp.local.",
];

fuzz_target!(|data: &[u8]| {
    let mut limits = TableLimits::default();
    limits.max_devices = 4;
    limits.max_ways = 3;
    limits.max_addresses = 2;
    limits.max_txt_bytes = 200;
    let mut table = DeviceTable::new(limits);
    let mut rest = data;
    let mut seen_types = Vec::new();
    while !rest.is_empty() {
        let head = take(&mut rest);
        let (pick, interface, port) = match head {
            [a, b, c, d, ..] => (*a, u32::from(*b), u16::from_be_bytes([*c, *d])),
            _ => (0, 0, 0),
        };
        let service = String::from_utf8_lossy(take(&mut rest)).into_owned();
        let service = if pick & 0x80 != 0 {
            service
        } else {
            TYPES[usize::from(pick) % TYPES.len()].to_string()
        };
        let _ = Transport::from_service_type(&service);
        let instance = String::from_utf8_lossy(take(&mut rest)).into_owned();
        let host = String::from_utf8_lossy(take(&mut rest)).into_owned();
        let mut txt = Vec::new();
        for _ in 0..pick & 7 {
            txt.push(take(&mut rest).to_vec());
        }
        let mut addresses = Vec::new();
        for _ in 0..(pick >> 3) & 7 {
            let a = take(&mut rest);
            addresses.push(match a {
                [a, b, c, d] => IpAddr::V4(Ipv4Addr::new(*a, *b, *c, *d)),
                _ => {
                    let mut x = [0u8; 16];
                    for (to, from) in x.iter_mut().zip(a) {
                        *to = *from;
                    }
                    IpAddr::V6(Ipv6Addr::from(x))
                }
            });
        }

        // The TXT record alone.
        let parsed = Txt::parse(&txt);
        let again = Txt::parse(parsed.to_strings());
        assert_eq!(again.entries(), parsed.entries());
        let _ = (
            parsed.txtvers(),
            parsed.protovers(),
            parsed.ws_path(),
            parsed.anyway(),
            parsed.wire_len(),
        );

        let seen = Seen::new(&service, &instance, interface, &host, port)
            .with_addresses(&addresses)
            .with_txt(&txt)
            .with_loopback_interface(pick & 0x40 != 0);
        if table.seen(&seen).is_ok() {
            seen_types.push((service, instance.clone(), interface));
        }
        assert!(table.devices().len() <= 4);
        for d in table.devices() {
            assert!(d.ways().len() <= 3);
            for w in d.ways() {
                assert!(w.addresses().len() <= 2);
                assert!(w.txt().wire_len() <= 200);
            }
            let _ = (d.candidates(), d.pick(), d.pick_on(interface), d.hosts());
            let _ = d.pick_host(&host);
        }

        // The names a device makes from a name it is given.
        let name = instance_name(&instance, &host);
        assert!(name.len() <= MAX_INSTANCE_LEN && !name.is_empty());
        let numbered = numbered_instance(&name, u32::from(port));
        assert!(numbered.len() <= MAX_INSTANCE_LEN);
    }
    for (service, instance, interface) in seen_types {
        let _ = table.lost(&service, &instance, interface);
    }
    assert!(
        table.devices().is_empty(),
        "a device stayed after its ways were lost"
    );
});
