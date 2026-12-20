// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Device IDs without std: the version 5 (name-based, SHA-1) UUID of RFC
//! 9562 section 5.5, the device ID a unit derives from its EUI-48, and
//! the node ID NMOS derives from a device ID. The same numbers as
//! `anyway-control-nmos` (`Uuid::device_id_from_eui48`,
//! `IdScheme::from_device_id`), for a device that cannot take that crate:
//! a test keeps them equal.

/// The namespace of the device ID derived from a unit's EUI-48
/// (`3fad98f0-0ef2-4bad-bc2c-067f3ecc10b1`).
pub const EUI48_NAMESPACE: [u8; 16] = [
    0x3f, 0xad, 0x98, 0xf0, 0x0e, 0xf2, 0x4b, 0xad, 0xbc, 0x2c, 0x06, 0x7f, 0x3e, 0xcc, 0x10, 0xb1,
];

/// The namespace of an NMOS node ID derived from a device ID
/// (`e25efd54-a575-49eb-bb0c-29a6bf29e2b4`).
pub const DEVICE_ID_NAMESPACE: [u8; 16] = [
    0xe2, 0x5e, 0xfd, 0x54, 0xa5, 0x75, 0x49, 0xeb, 0xbb, 0x0c, 0x29, 0xa6, 0xbf, 0x29, 0xe2, 0xb4,
];

/// The version 5 UUID of `name` in `namespace`.
pub fn uuid_v5(namespace: &[u8; 16], name: &[u8]) -> [u8; 16] {
    let mut h = Sha1::new();
    h.update(namespace);
    h.update(name);
    let digest = h.finish();
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest[..16]);
    id[6] = (id[6] & 0x0f) | 0x50;
    id[8] = (id[8] & 0x3f) | 0x80;
    id
}

/// The device ID of a unit whose EUI-48 is `mac`: needs no random source
/// and survives a factory reset.
pub fn device_id_from_eui48(mac: [u8; 6]) -> [u8; 16] {
    uuid_v5(&EUI48_NAMESPACE, &mac)
}

/// The NMOS node ID of device ID `aid`.
pub fn nmos_node_id(aid: &[u8; 16]) -> [u8; 16] {
    uuid_v5(&DEVICE_ID_NAMESPACE, aid)
}

/// SHA-1 (FIPS 180-4), only as the version 5 UUID needs it: not for
/// security.
struct Sha1 {
    state: [u32; 5],
    block: [u8; 64],
    filled: usize,
    length: u64,
}

impl Sha1 {
    fn new() -> Sha1 {
        Sha1 {
            state: [
                0x6745_2301,
                0xefcd_ab89,
                0x98ba_dcfe,
                0x1032_5476,
                0xc3d2_e1f0,
            ],
            block: [0; 64],
            filled: 0,
            length: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64 * 8);
        while !data.is_empty() {
            let n = (64 - self.filled).min(data.len());
            self.block[self.filled..self.filled + n].copy_from_slice(&data[..n]);
            self.filled += n;
            data = &data[n..];
            if self.filled == 64 {
                let block = self.block;
                self.compress(&block);
                self.filled = 0;
            }
        }
    }

    fn finish(mut self) -> [u8; 20] {
        let length = self.length;
        self.update(&[0x80]);
        while self.filled != 56 {
            self.update(&[0]);
        }
        // The length is the message's, not the padding's.
        self.block[56..].copy_from_slice(&length.to_be_bytes());
        let block = self.block;
        self.compress(&block);
        let mut out = [0u8; 20];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 80];
        for (i, c) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_known_answers() {
        let hex = |d: [u8; 20]| {
            d.iter()
                .map(|b| alloc::format!("{b:02x}"))
                .collect::<alloc::string::String>()
        };
        let mut h = Sha1::new();
        h.update(b"abc");
        assert_eq!(hex(h.finish()), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let mut h = Sha1::new();
        h.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(hex(h.finish()), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        let h = Sha1::new();
        assert_eq!(hex(h.finish()), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[test]
    fn the_rfc_9562_version_5_example() {
        // RFC 9562 Appendix A.4: www.example.com in the DNS namespace.
        let dns = [
            0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4,
            0x30, 0xc8,
        ];
        assert_eq!(
            uuid_v5(&dns, b"www.example.com"),
            [
                0x2e, 0xd6, 0x65, 0x7d, 0xe9, 0x27, 0x56, 0x8b, 0x95, 0xe1, 0x26, 0x65, 0xa8, 0xae,
                0xa6, 0xa2
            ]
        );
    }
}
