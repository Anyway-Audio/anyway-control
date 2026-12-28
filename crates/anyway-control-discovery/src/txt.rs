// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The TXT record of an AES70 service (RFC 6763 §6).

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::Transport;

/// The `txtvers` this crate announces (RFC 6763 §6.7).
pub const TXTVERS: u16 = 1;

/// The `protovers` this crate announces: the AES70 version the device's
/// device manager reports (AES70-3-2024 8.5.5, Table 5), which is
/// [`anyway_control_model::OCA_VERSION`], the constant the device manager answers
/// with, so the two cannot differ. Up to 0.1.0-alpha.5 it was 1.
pub const PROTOVERS: u16 = anyway_control_model::OCA_VERSION;

/// The most strings of a received TXT record that are read; the rest are
/// dropped (and counted in [`Txt::dropped`]).
pub const MAX_TXT_STRINGS: usize = 64;

/// The longest string of a TXT record: its length is one byte on the wire
/// (RFC 6763 §6.1). A longer one handed to [`Txt::parse`] is dropped.
pub const MAX_TXT_STRING_LEN: usize = 255;

/// The most bytes a TXT record should hold on the wire: each string and
/// its length byte, summed (RFC 6763 §6.2 says a record SHOULD NOT pass
/// 1300 bytes, so that it fits one Ethernet frame; the hard limit is the
/// 65535 of a resource record's data). [`Txt::with_anyway`] refuses to
/// pass it.
pub const MAX_TXT_BYTES: usize = 1300;

/// The longest WebSocket path: `path=` and the path fit in one string of
/// [`MAX_TXT_STRING_LEN`] bytes.
pub const MAX_PATH_LEN: usize = MAX_TXT_STRING_LEN - 5;

/// One key of a TXT record, with its value as received.
///
/// ```
/// use anyway_control_discovery::Txt;
///
/// let txt = Txt::parse([&b"protovers=1"[..], b"flag"]);
/// assert_eq!(txt.entries()[0].key(), "protovers");
/// assert_eq!(txt.entries()[0].value(), Some(&b"1"[..]));
/// assert_eq!(txt.entries()[1].value(), None);
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxtEntry {
    key: String,
    value: Option<Vec<u8>>,
}

impl TxtEntry {
    /// The key, as received (printable ASCII, no `=`); keys compare
    /// case-insensitively.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The value's bytes, which may be any bytes (RFC 6763 §6.5); `None`
    /// for a key with no `=`, a boolean attribute (RFC 6763 §6.4), and
    /// `Some(b"")` for `key=`.
    pub fn value(&self) -> Option<&[u8]> {
        self.value.as_deref()
    }
}

/// A TXT record: the one an AES70 service announces, or one received and
/// read leniently.
///
/// Reading follows RFC 6763 §6: a string with no `=` is a key with no
/// value; keys compare case-insensitively and only the first of a key is
/// kept; a string with an empty key, a key outside printable ASCII, or
/// longer than [`MAX_TXT_STRING_LEN`] is dropped, and so is every string
/// past the first [`MAX_TXT_STRINGS`]; empty strings are skipped. Nothing
/// a peer sends makes it panic.
///
/// ```
/// use anyway_control_discovery::{Transport, Txt};
///
/// let txt = Txt::for_service(Transport::WebSocket, Some("/oca")).unwrap();
/// assert_eq!(
///     txt.to_strings(),
///     [&b"txtvers=1"[..], b"protovers=3", b"path=/oca"]
/// );
/// let back = Txt::parse(txt.to_strings());
/// assert_eq!(back.protovers(), Some(3));
/// assert_eq!(back.ws_path(), Ok("/oca"));
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Txt {
    entries: Vec<TxtEntry>,
    dropped: usize,
    truncated: bool,
}

impl Txt {
    /// The TXT record an AES70 service of type `transport` announces:
    /// `txtvers`, then `protovers`, then, for [`Transport::WebSocket`]
    /// only and only when `path` is given and is not the root `/`, `path`.
    ///
    /// # Errors
    ///
    /// [`PathError::NotWebSocket`] for a path other than `/` on another
    /// type; [`PathError::Invalid`] for a path that does not start with
    /// `/`, is longer than [`MAX_PATH_LEN`], or holds a byte outside `!`
    /// to `~` or a `#`.
    pub fn for_service(transport: Transport, path: Option<&str>) -> Result<Txt, PathError> {
        let mut entries = Vec::with_capacity(3);
        entries.push(TxtEntry::number("txtvers", TXTVERS));
        entries.push(TxtEntry::number("protovers", PROTOVERS));
        match path {
            None | Some("/") => {}
            Some(_) if transport != Transport::WebSocket => return Err(PathError::NotWebSocket),
            Some(p) if !is_path(p.as_bytes()) => return Err(PathError::Invalid),
            Some(p) => entries.push(TxtEntry {
                key: String::from("path"),
                value: Some(p.as_bytes().to_vec()),
            }),
        }
        Ok(Txt {
            entries,
            dropped: 0,
            truncated: false,
        })
    }

    /// Reads a received TXT record, given as its strings in order (each
    /// without its length byte).
    pub fn parse<I>(strings: I) -> Txt
    where
        I: IntoIterator,
        I::Item: AsRef<[u8]>,
    {
        Txt::parse_within(strings, usize::MAX)
    }

    /// As [`Txt::parse`], keeping at most `max_bytes` bytes as on the wire
    /// (each string kept and its length byte): the first string kept that
    /// would pass the bound, and every string after it, is dropped.
    pub(crate) fn parse_within<I>(strings: I, max_bytes: usize) -> Txt
    where
        I: IntoIterator,
        I::Item: AsRef<[u8]>,
    {
        let mut txt = Txt::default();
        let mut bytes = 0usize;
        let mut over = false;
        for (i, string) in strings.into_iter().enumerate() {
            let string = string.as_ref();
            if i >= MAX_TXT_STRINGS {
                txt.dropped += 1;
                txt.truncated = true;
                continue;
            }
            if string.is_empty() {
                continue;
            }
            if string.len() > MAX_TXT_STRING_LEN {
                txt.dropped += 1;
                txt.truncated = true;
                continue;
            }
            let (key, value) = match string.iter().position(|&b| b == b'=') {
                Some(eq) => (&string[..eq], Some(&string[eq + 1..])),
                None => (string, None),
            };
            // RFC 6763 §6.4: at least one printable US-ASCII byte, no '='.
            let printable = key.iter().all(|&b| (0x20..=0x7e).contains(&b));
            let Ok(key) = core::str::from_utf8(key) else {
                txt.dropped += 1;
                continue;
            };
            if key.is_empty() || !printable || txt.get(key).is_some() {
                txt.dropped += 1;
                continue;
            }
            bytes = bytes.saturating_add(string.len() + 1);
            if over || bytes > max_bytes {
                over = true;
                txt.dropped += 1;
                txt.truncated = true;
                continue;
            }
            txt.entries.push(TxtEntry {
                key: String::from(key),
                value: value.map(<[u8]>::to_vec),
            });
        }
        txt
    }

    /// The record's size on the wire: each string and its length byte
    /// (an empty record is the one byte RFC 6763 §6.1 requires, and is
    /// counted as 1).
    pub fn wire_len(&self) -> usize {
        let n: usize = self
            .entries
            .iter()
            .map(|e| e.key.len() + e.value.as_ref().map_or(0, |v| v.len() + 1) + 1)
            .sum();
        n.max(1)
    }

    /// The record's strings, `key=value` or `key`, in order, for the
    /// codec to write.
    pub fn to_strings(&self) -> Vec<Vec<u8>> {
        self.entries
            .iter()
            .map(|e| {
                let mut s = e.key.as_bytes().to_vec();
                if let Some(v) = &e.value {
                    s.push(b'=');
                    s.extend_from_slice(v);
                }
                s
            })
            .collect()
    }

    /// The keys kept, in the order received.
    pub fn entries(&self) -> &[TxtEntry] {
        &self.entries
    }

    /// The key `key`, compared case-insensitively. `None` means "not
    /// kept": when [`Txt::truncated`], the key may have been dropped.
    pub fn get(&self, key: &str) -> Option<&TxtEntry> {
        self.entries
            .iter()
            .find(|e| e.key.eq_ignore_ascii_case(key))
    }

    /// How many strings of the received record were dropped: a repeated
    /// key, an empty or unprintable key, a string too long, or past
    /// [`MAX_TXT_STRINGS`].
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Whether a cap dropped strings that could have held any key: past
    /// [`MAX_TXT_STRINGS`], longer than [`MAX_TXT_STRING_LEN`], or past a
    /// byte bound. Repeated keys and bad keys do not count.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// `txtvers` as a decimal number, if present and one. `None` is never
    /// a default: it says only that no number was kept (see
    /// [`Txt::truncated`]).
    pub fn txtvers(&self) -> Option<u16> {
        self.number("txtvers")
    }

    /// `protovers` as a decimal number, if present and one: ASCII digits
    /// only (leading zeros allowed), at most 65535; anything else (a key
    /// with no value, an empty value, a sign, a space, bytes that are not
    /// digits) is `None`. `None` is never a default (see
    /// [`Txt::truncated`]).
    pub fn protovers(&self) -> Option<u16> {
        self.number("protovers")
    }

    /// The WebSocket path of an `_ocaws._tcp` record: `/` when the key is
    /// absent from a record no cap cut (see [`Txt::truncated`]).
    ///
    /// # Errors
    ///
    /// [`PathError::Invalid`] when the key is there but is not a path as
    /// [`Txt::for_service`] defines one (including a key with no value or
    /// an empty value), and when it is absent from a record a cap cut: the
    /// path may have been dropped, and the root is not assumed.
    pub fn ws_path(&self) -> Result<&str, PathError> {
        match self.get("path") {
            None if self.truncated => Err(PathError::Invalid),
            None => Ok("/"),
            Some(e) => match e.value() {
                Some(v) if is_path(v) => core::str::from_utf8(v).map_err(|_| PathError::Invalid),
                _ => Err(PathError::Invalid),
            },
        }
    }

    fn number(&self, key: &str) -> Option<u16> {
        let v = self.get(key)?.value()?;
        if v.is_empty() || !v.iter().all(u8::is_ascii_digit) {
            return None;
        }
        // ASCII digits only, so this is UTF-8 and has no sign.
        core::str::from_utf8(v).ok()?.parse().ok()
    }
}

impl TxtEntry {
    fn number(key: &str, n: u16) -> TxtEntry {
        TxtEntry {
            key: String::from(key),
            value: Some(n.to_string().into_bytes()),
        }
    }
}

/// A WebSocket path as this crate takes one: `/`, then bytes from `!` to
/// `~` other than `#`, at most [`MAX_PATH_LEN`] in all.
fn is_path(p: &[u8]) -> bool {
    p.first() == Some(&b'/')
        && p.len() <= MAX_PATH_LEN
        && p.iter().all(|&b| (0x21..=0x7e).contains(&b) && b != b'#')
}

/// Why a WebSocket path was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PathError {
    /// A path other than `/` for a service type that is not
    /// [`Transport::WebSocket`].
    NotWebSocket,
    /// Not a path: see [`Txt::for_service`].
    Invalid,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PathError::NotWebSocket => "a path on a service type other than _ocaws._tcp",
            PathError::Invalid => "not a WebSocket path",
        })
    }
}

impl core::error::Error for PathError {}

/// The version of the Anyway keys, and of the device core contract, that
/// [`Txt::with_anyway`] announces as `anyway=1`. (Provisional.)
pub const ANYWAY_VERSION: u16 = 1;

/// The longest `fw=` value: `major.minor.build`, at most 23 characters.
pub const MAX_FW_LEN: usize = 23;

/// The Anyway keys of an AES70 service's TXT record, after `txtvers` and
/// `protovers` (and `path`): `anyway=1`, `aid=` (the device ID, exactly 32
/// lower-case hex digits), `caps=` and `st=` (the capability and state
/// bits, lower-case hex without leading zeros) and `fw=` (the firmware
/// version, at most [`MAX_FW_LEN`] characters). A reader ignores the bits
/// it does not know: they are kept here as received. (Provisional.)
///
/// ```
/// use anyway_control_discovery::{AnywayKeys, Transport, Txt};
///
/// let keys = AnywayKeys::new([0x3f; 16], 0b11, 0, "1.0.7");
/// let txt = Txt::for_service(Transport::Tcp, None)
///     .unwrap()
///     .with_anyway(&keys)
///     .unwrap();
/// assert_eq!(txt.to_strings()[2], b"anyway=1");
/// assert_eq!(txt.to_strings()[4], b"caps=3");
/// assert_eq!(Txt::parse(txt.to_strings()).anyway(), Some(keys));
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnywayKeys {
    /// `anyway=`: the version of the keys and of the device core.
    pub version: u16,
    /// `aid=`: the device ID.
    pub aid: [u8; 16],
    /// `caps=`: the capability bits.
    pub caps: u32,
    /// `st=`: the state bits.
    pub st: u32,
    /// `fw=`: the firmware version.
    pub fw: String,
    /// `place=`: the number of the computer's place; 0, not written: the
    /// place was never taken.
    pub place: u64,
}

impl AnywayKeys {
    /// The keys of version [`ANYWAY_VERSION`].
    pub fn new(aid: [u8; 16], caps: u32, st: u32, fw: impl Into<String>) -> AnywayKeys {
        AnywayKeys {
            version: ANYWAY_VERSION,
            aid,
            caps,
            st,
            fw: fw.into(),
            place: 0,
        }
    }

    /// Whether the keys can be announced: `version` is
    /// [`ANYWAY_VERSION`], and `fw` is A.2's `major.minor.build`: three
    /// non-empty runs of ASCII digits separated by dots, at most
    /// [`MAX_FW_LEN`] bytes. The other keys cannot be malformed: `aid`,
    /// `caps` and `st` are written in the one form A.2 gives them.
    ///
    /// # Errors
    ///
    /// [`AnywayKeyError::Version`], [`AnywayKeyError::Fw`].
    pub fn validate(&self) -> Result<(), AnywayKeyError> {
        if self.version != ANYWAY_VERSION {
            return Err(AnywayKeyError::Version);
        }
        let fw = self.fw.as_bytes();
        let mut fields = 0;
        let shaped = fw.split(|&b| b == b'.').all(|f| {
            fields += 1;
            !f.is_empty() && f.iter().all(u8::is_ascii_digit)
        });
        if fw.len() > MAX_FW_LEN || !shaped || fields != 3 {
            return Err(AnywayKeyError::Fw);
        }
        Ok(())
    }

    /// Whether capability bit `bit` is set.
    pub fn has_cap(&self, bit: u32) -> bool {
        bit < 32 && self.caps & (1 << bit) != 0
    }

    /// Whether state bit `bit` is set.
    pub fn has_state(&self, bit: u32) -> bool {
        bit < 32 && self.st & (1 << bit) != 0
    }
}

/// Why [`Txt::with_anyway`] refused the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnywayKeyError {
    /// `fw` is not `major.minor.build` (digits and two dots) of at most
    /// [`MAX_FW_LEN`] bytes.
    Fw,
    /// `version` is not [`ANYWAY_VERSION`]: this crate writes only that.
    Version,
    /// The path of a service cannot be written ([`PathError`]).
    BadPath(PathError),
    /// The record already has an Anyway key.
    Repeated,
    /// The record with the keys would pass [`MAX_TXT_BYTES`] (RFC 6763
    /// §6.2) or a string would pass [`MAX_TXT_STRING_LEN`].
    TooLong,
}

impl fmt::Display for AnywayKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AnywayKeyError::Fw => {
                "the firmware version is not major.minor.build of at most 23 bytes"
            }
            AnywayKeyError::Version => "the version of the Anyway keys is not one this writes",
            AnywayKeyError::BadPath(_) => "the service's WebSocket path cannot be written",
            AnywayKeyError::Repeated => "the record already has the Anyway keys",
            AnywayKeyError::TooLong => "the record would be longer than 1300 bytes",
        })
    }
}

impl core::error::Error for AnywayKeyError {}

/// The Anyway keys, in the order they are written.
const ANYWAY_KEYS: [&str; 6] = ["anyway", "aid", "caps", "st", "fw", "place"];

fn hex_digit(n: u8) -> u8 {
    b"0123456789abcdef"[usize::from(n & 15)]
}

impl Txt {
    /// The record with the Anyway keys of `keys` added after those it has,
    /// in the order `anyway`, `aid`, `caps`, `st`, `fw`, and `place` when it
    /// is not 0.
    ///
    /// # Errors
    ///
    /// [`AnywayKeyError::Fw`] or [`AnywayKeyError::Version`], as
    /// [`AnywayKeys::validate`]; [`AnywayKeyError::Repeated`]
    /// when the record holds one of the keys already;
    /// [`AnywayKeyError::TooLong`] when the result would pass
    /// [`MAX_TXT_BYTES`].
    pub fn with_anyway(mut self, keys: &AnywayKeys) -> Result<Txt, AnywayKeyError> {
        keys.validate()?;
        let fw = keys.fw.as_bytes();
        if ANYWAY_KEYS.iter().any(|k| self.get(k).is_some()) {
            return Err(AnywayKeyError::Repeated);
        }
        let mut aid = Vec::with_capacity(32);
        for b in keys.aid {
            aid.push(hex_digit(b >> 4));
            aid.push(hex_digit(b));
        }
        let entry = |key: &str, value: Vec<u8>| TxtEntry {
            key: String::from(key),
            value: Some(value),
        };
        self.entries.push(TxtEntry::number("anyway", keys.version));
        self.entries.push(entry("aid", aid));
        self.entries.push(entry(
            "caps",
            alloc::format!("{:x}", keys.caps).into_bytes(),
        ));
        self.entries
            .push(entry("st", alloc::format!("{:x}", keys.st).into_bytes()));
        self.entries.push(entry("fw", fw.to_vec()));
        if keys.place != 0 {
            let place = alloc::format!("{}", keys.place).into_bytes();
            self.entries.push(entry("place", place));
        }
        if self.wire_len() > MAX_TXT_BYTES
            || self.entries.iter().any(|e| {
                e.key.len() + e.value.as_ref().map_or(0, |v| v.len() + 1) > MAX_TXT_STRING_LEN
            })
        {
            return Err(AnywayKeyError::TooLong);
        }
        Ok(self)
    }

    /// The Anyway keys of a received record, read leniently: `None` when
    /// `anyway` is absent or not a decimal number, or when `aid` is not 32
    /// hex digits (either case), `caps` or `st` not 1 to 8 hex digits, or
    /// `fw` absent or longer than [`MAX_FW_LEN`]. A `place` that is not a
    /// decimal number reads as 0, and the other keys stand. Bits not known to the
    /// reader are kept as received, for it to ignore.
    pub fn anyway(&self) -> Option<AnywayKeys> {
        let version = self.number("anyway")?;
        let aid_text = self.get("aid")?.value()?;
        if aid_text.len() != 32 {
            return None;
        }
        let mut aid = [0u8; 16];
        for (i, pair) in aid_text.chunks(2).enumerate() {
            let hi = (pair[0] as char).to_digit(16)?;
            let lo = (pair[1] as char).to_digit(16)?;
            aid[i] = (hi * 16 + lo) as u8;
        }
        let hex32 = |key: &str| -> Option<u32> {
            let v = self.get(key)?.value()?;
            if v.is_empty() || v.len() > 8 || !v.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            u32::from_str_radix(core::str::from_utf8(v).ok()?, 16).ok()
        };
        let fw = self.get("fw")?.value()?;
        if fw.len() > MAX_FW_LEN {
            return None;
        }
        let digits = |v: &&[u8]| !v.is_empty() && v.iter().all(u8::is_ascii_digit);
        let place = self.get("place").and_then(TxtEntry::value).filter(digits);
        let place = place.and_then(|v| core::str::from_utf8(v).ok()?.parse().ok());
        Some(AnywayKeys {
            version,
            aid,
            caps: hex32("caps")?,
            st: hex32("st")?,
            fw: String::from(core::str::from_utf8(fw).ok()?),
            place: place.unwrap_or(0),
        })
    }
}
