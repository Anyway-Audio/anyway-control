// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Resource identifiers: UUIDs as the NMOS schemas write them, and the
//! name-based scheme that derives every ID of a node from its node ID.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha1::{Digest, Sha1};

/// A UUID in the form every NMOS schema requires:
/// `^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$`
/// (lower case, version 1 to 5, the RFC 9562 variant).
///
/// Reading refuses anything else, upper case included, so every ID this
/// crate holds is one the schemas accept.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uuid([u8; 16]);

/// A string that is not an NMOS UUID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UuidError;

impl fmt::Display for UuidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a lower-case UUID of version 1 to 5 and the RFC 9562 variant")
    }
}

impl std::error::Error for UuidError {}

impl Uuid {
    /// A random (version 4) UUID from 16 random bytes the caller supplies:
    /// this crate reads no random source. The version and variant bits are
    /// set; the other 122 bits are the caller's.
    pub fn new_v4(random: [u8; 16]) -> Uuid {
        Uuid(stamp(random, 4))
    }

    /// The name-based (version 5, SHA-1) UUID of `name` in the namespace
    /// `namespace` (RFC 9562 section 5.5): the same inputs give the same ID
    /// on every machine and at every start.
    pub fn new_v5(namespace: &Uuid, name: &[u8]) -> Uuid {
        let mut h = Sha1::new();
        h.update(namespace.0);
        h.update(name);
        let digest = h.finalize();
        let mut b = [0u8; 16];
        b.copy_from_slice(&digest[..16]);
        Uuid(stamp(b, 5))
    }

    /// The 16 bytes, in network order.
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// The UUID of these bytes, if their version (1 to 5) and variant are
    /// ones the NMOS schemas accept.
    pub fn from_bytes(b: [u8; 16]) -> Result<Uuid, UuidError> {
        let version = b[6] >> 4;
        let variant = b[8] >> 6;
        if (1..=5).contains(&version) && variant == 0b10 {
            Ok(Uuid(b))
        } else {
            Err(UuidError)
        }
    }

    /// The version number (1 to 5).
    pub const fn version(&self) -> u8 {
        self.0[6] >> 4
    }
}

fn stamp(mut b: [u8; 16], version: u8) -> [u8; 16] {
    b[6] = (b[6] & 0x0f) | (version << 4);
    b[8] = (b[8] & 0x3f) | 0x80;
    b
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Uuid({self})")
    }
}

impl FromStr for Uuid {
    type Err = UuidError;

    fn from_str(s: &str) -> Result<Uuid, UuidError> {
        let s = s.as_bytes();
        if s.len() != 36 {
            return Err(UuidError);
        }
        let mut out = [0u8; 16];
        let mut n = 0;
        let mut i = 0;
        while i < 36 {
            if matches!(i, 8 | 13 | 18 | 23) {
                if s[i] != b'-' {
                    return Err(UuidError);
                }
                i += 1;
                continue;
            }
            let hi = hex(s[i])?;
            let lo = hex(s[i + 1])?;
            out[n] = (hi << 4) | lo;
            n += 1;
            i += 2;
        }
        Uuid::from_bytes(out)
    }
}

fn hex(c: u8) -> Result<u8, UuidError> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        _ => Err(UuidError),
    }
}

impl Serialize for Uuid {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Uuid {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Uuid, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// The namespace of a node ID derived from an Anyway device ID (`aid`):
/// `e25efd54-a575-49eb-bb0c-29a6bf29e2b4`, fixed in the register of the
/// device core (Provisional until 1.0, then never changed). It does not
/// involve the organisation ID, so registering one changes no NMOS
/// resource.
pub const DEVICE_ID_NAMESPACE: Uuid = Uuid([
    0xe2, 0x5e, 0xfd, 0x54, 0xa5, 0x75, 0x49, 0xeb, 0xbb, 0x0c, 0x29, 0xa6, 0xbf, 0x29, 0xe2, 0xb4,
]);

/// The namespace of an Anyway hardware device's ID made from its EUI-48:
/// `3fad98f0-0ef2-4bad-bc2c-067f3ecc10b1` (Provisional until 1.0).
pub const EUI48_NAMESPACE: Uuid = Uuid([
    0x3f, 0xad, 0x98, 0xf0, 0x0e, 0xf2, 0x4b, 0xad, 0xbc, 0x2c, 0x06, 0x7f, 0x3e, 0xcc, 0x10, 0xb1,
]);

impl Uuid {
    /// The device ID (`aid`) of a hardware device with EUI-48 `mac`: the
    /// version 5 UUID of the six bytes in [`EUI48_NAMESPACE`], so it needs
    /// no random source and survives a factory reset.
    pub fn device_id_from_eui48(mac: [u8; 6]) -> [u8; 16] {
        Uuid::new_v5(&EUI48_NAMESPACE, &mac).0
    }
}

/// Every ID of a node, derived from its node ID with name-based UUIDs, so
/// nothing but the node ID is stored and the IDs survive restarts,
/// renames and format changes (IS-04 "Data Model: Identifier Mapping").
///
/// The names are fixed here and must never change: `device`, then
/// `source:`, `flow:` or `sender:` followed by the send's own stable
/// identifier, and `receiver:` followed by the number of the receiver's
/// first output.
///
/// The names are under the node ID, not the Device ID: IS-04 has
/// Sources, Senders and Receivers owned by a Device, and with one Device
/// per node (as Anyway's engine has) the result is the same, while the IDs
/// stay put when the sound device changes. A node with two Devices would
/// need the Device in the names (two `receiver:1` would collide).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdScheme {
    node: Uuid,
}

impl IdScheme {
    /// The scheme of the node `node`.
    pub const fn new(node: Uuid) -> IdScheme {
        IdScheme { node }
    }

    /// The scheme of the node of the Anyway device whose device ID
    /// (`aid`, its 16 bytes) is `aid`: node ID = the version 5 UUID of the
    /// 16 bytes in [`DEVICE_ID_NAMESPACE`]. A proxy and the device itself
    /// derive the same IDs, and nothing but the `aid` is stored.
    pub fn from_device_id(aid: [u8; 16]) -> IdScheme {
        IdScheme::new(Uuid::new_v5(&DEVICE_ID_NAMESPACE, &aid))
    }

    /// The node ID.
    pub const fn node(&self) -> Uuid {
        self.node
    }

    /// The node's one Device.
    pub fn device(&self) -> Uuid {
        Uuid::new_v5(&self.node, b"device")
    }

    /// The Source of the send whose stable identifier is `send`.
    pub fn source(&self, send: &str) -> Uuid {
        self.named("source:", send)
    }

    /// The Flow of the send `send`.
    pub fn flow(&self, send: &str) -> Uuid {
        self.named("flow:", send)
    }

    /// The Sender of the send `send`.
    pub fn sender(&self, send: &str) -> Uuid {
        self.named("sender:", send)
    }

    /// The Receiver whose first output is `first_output` (counted from 1).
    pub fn receiver(&self, first_output: u32) -> Uuid {
        let mut name = String::from("receiver:");
        name.push_str(&first_output.to_string());
        Uuid::new_v5(&self.node, name.as_bytes())
    }

    fn named(&self, prefix: &str, id: &str) -> Uuid {
        let mut name = String::with_capacity(prefix.len() + id.len());
        name.push_str(prefix);
        name.push_str(id);
        Uuid::new_v5(&self.node, name.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 9562 Appendix A.4: the version 5 UUID of "www.example.com" in
    // the DNS namespace.
    #[test]
    fn version_5_matches_rfc_9562() {
        let dns: Uuid = "6ba7b810-9dad-11d1-80b4-00c04fd430c8".parse().unwrap();
        let id = Uuid::new_v5(&dns, b"www.example.com");
        assert_eq!(id.to_string(), "2ed6657d-e927-568b-95e1-2665a8aea6a2");
        assert_eq!(id.version(), 5);
    }

    #[test]
    fn version_4_sets_only_the_version_and_variant() {
        let id = Uuid::new_v4([0xff; 16]);
        assert_eq!(id.to_string(), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let id = Uuid::new_v4([0; 16]);
        assert_eq!(id.to_string(), "00000000-0000-4000-8000-000000000000");
    }

    #[test]
    fn reads_only_the_schema_form() {
        let ok = "3b8be755-08ff-452b-b217-c9151eb21193";
        assert_eq!(ok.parse::<Uuid>().unwrap().to_string(), ok);
        for bad in [
            "3B8BE755-08FF-452B-B217-C9151EB21193",
            "3b8be755-08ff-052b-b217-c9151eb21193",
            "3b8be755-08ff-652b-b217-c9151eb21193",
            "3b8be755-08ff-452b-c217-c9151eb21193",
            "3b8be75508ff452bb217c9151eb21193",
            "3b8be755-08ff-452b-b217-c9151eb2119",
            "3b8be755-08ff-452b-b217-c9151eb211933",
            "3b8be755+08ff-452b-b217-c9151eb21193",
            "{3b8be755-08ff-452b-b217-c9151eb21193}",
        ] {
            assert!(bad.parse::<Uuid>().is_err(), "{bad}");
        }
    }

    #[test]
    fn the_scheme_is_stable_and_distinct() {
        let node = Uuid::new_v4([7; 16]);
        let ids = IdScheme::new(node);
        let again = IdScheme::new(node);
        let send = "0123456789abcdef0123456789abcdef";
        assert_eq!(ids.sender(send), again.sender(send));
        let all = [
            ids.node(),
            ids.device(),
            ids.source(send),
            ids.flow(send),
            ids.sender(send),
            ids.receiver(1),
            ids.receiver(3),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        // Another node, the same names: other IDs.
        let other = IdScheme::new(Uuid::new_v4([8; 16]));
        assert_ne!(other.device(), ids.device());
        assert_ne!(other.sender(send), ids.sender(send));
    }

    #[test]
    fn ids_from_a_device_id_are_stable_across_schemes() {
        let aid = [0x5a; 16];
        let a = IdScheme::from_device_id(aid);
        let b = IdScheme::from_device_id(aid);
        assert_eq!(a, b);
        assert_eq!(a.node(), Uuid::new_v5(&DEVICE_ID_NAMESPACE, &aid));
        assert_eq!(a.sender("s1"), b.sender("s1"));
        assert_eq!(a.receiver(1), b.receiver(1));
        // A version 5 ID, and another device gives others.
        assert_eq!(a.node().as_bytes()[6] >> 4, 5);
        assert_ne!(IdScheme::from_device_id([0x5b; 16]).node(), a.node());
        // The namespaces are the register's.
        assert_eq!(
            DEVICE_ID_NAMESPACE.to_string(),
            "e25efd54-a575-49eb-bb0c-29a6bf29e2b4"
        );
        assert_eq!(
            EUI48_NAMESPACE.to_string(),
            "3fad98f0-0ef2-4bad-bc2c-067f3ecc10b1"
        );
    }

    #[test]
    fn a_hardware_device_id_comes_from_its_eui48() {
        let mac = [0x02, 0x00, 0x5e, 0x10, 0x00, 0x01];
        let aid = Uuid::device_id_from_eui48(mac);
        assert_eq!(aid, Uuid::device_id_from_eui48(mac));
        assert_ne!(aid, Uuid::device_id_from_eui48([0x02, 0, 0x5e, 0x10, 0, 2]));
        assert_eq!(aid, *Uuid::new_v5(&EUI48_NAMESPACE, &mac).as_bytes());
    }
}
