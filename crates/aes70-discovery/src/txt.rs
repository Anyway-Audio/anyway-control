// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The TXT record of an AES70 service (RFC 6763 §6).

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::Transport;

/// The `txtvers` this crate announces (RFC 6763 §6.7).
pub const TXTVERS: u16 = 1;

/// The `protovers` this crate announces: the protocol version the OCP.1
/// codec puts in every PDU it writes (`aes70_ocp1::PROTOCOL_VERSION`), so
/// the two cannot differ. Provisional (see
/// [`PROVISIONAL`](crate::PROVISIONAL)): which number AES70-3-2024 Table 5
/// means is not settled.
pub const PROTOVERS: u16 = aes70_ocp1::PROTOCOL_VERSION;

/// The most strings of a received TXT record that are read; the rest are
/// dropped (and counted in [`Txt::dropped`]).
pub const MAX_TXT_STRINGS: usize = 64;

/// The longest string of a TXT record: its length is one byte on the wire
/// (RFC 6763 §6.1). A longer one handed to [`Txt::parse`] is dropped.
pub const MAX_TXT_STRING_LEN: usize = 255;

/// The longest WebSocket path: `path=` and the path fit in one string of
/// [`MAX_TXT_STRING_LEN`] bytes.
pub const MAX_PATH_LEN: usize = MAX_TXT_STRING_LEN - 5;

/// One key of a TXT record, with its value as received.
///
/// ```
/// use aes70_discovery::Txt;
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
/// use aes70_discovery::{Transport, Txt};
///
/// let txt = Txt::for_service(Transport::WebSocket, Some("/oca")).unwrap();
/// assert_eq!(
///     txt.to_strings(),
///     [&b"txtvers=1"[..], b"protovers=1", b"path=/oca"]
/// );
/// let back = Txt::parse(txt.to_strings());
/// assert_eq!(back.protovers(), Some(1));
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
