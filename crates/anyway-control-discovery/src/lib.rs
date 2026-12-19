// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
extern crate alloc;
#[cfg(feature = "net")]
extern crate std;

mod instance;
// The network side needs Rust 1.85 (anyway-dns's rust-version), above
// the crate's 1.81: its README and Cargo.toml say so.
#[cfg(feature = "net")]
#[clippy::msrv = "1.85"]
pub mod net;
mod table;
mod transport;
mod txt;

pub use instance::{instance_name, numbered_instance, DEFAULT_INSTANCE, MAX_INSTANCE_LEN};
pub use table::{
    Candidate, Change, DeviceRecord, DeviceTable, HostChoice, NoWay, PickError, Seen, SeenError,
    TableLimits, Way,
};
pub use transport::{ServiceTypeError, Transport};
pub use txt::{
    AnywayKeyError, AnywayKeys, PathError, Txt, TxtEntry, ANYWAY_VERSION, MAX_FW_LEN, MAX_PATH_LEN,
    MAX_TXT_BYTES, MAX_TXT_STRINGS, MAX_TXT_STRING_LEN, PROTOVERS, TXTVERS,
};

/// This crate's rules that neither the standard as this project has read it
/// nor the RFCs settle, one entry per rule; do not present them as settled.
/// The README lists the same entries.
pub const PROVISIONAL: &[&str] = &[
    "the path key of _ocaws._tcp carries the WebSocket path; absent means the root, unless a cap (string count, string length, bytes per way) dropped strings, when it is invalid; a value that is not a path (empty, a flag, no leading /, a byte outside ! to ~, a #) makes that way unusable",
    "a path value with no leading / is refused, not read as relative to the root: where path is defined (AES70-3, or AES70-4 Table 5) is not yet read, and guessing could send a controller to the wrong resource",
    "the secure WebSocket service type is not known, so no spelling of it is accepted",
    "the instance name is the device name, else the model name, else AES70 device; control characters become spaces, characters that show nothing (white space, zero-width, bidirectional controls) are trimmed from the ends, a name with nothing else is unusable, and it is cut to 63 bytes on a character boundary, before a character whose combining marks would be cut off (best effort, with no Unicode tables)",
    "a renamed instance is the name, cut so that the whole fits in 63 bytes, then a space and the number in parentheses, from (2)",
    "one record per instance name, whatever the interface: names that differ only in ASCII case are one name, others are compared byte for byte",
    "ways to connect are picked TCP first, then WebSocket; the secure types and UDP are never picked; among addresses, link-local (169.254/16) last, then the lowest address, then the lowest interface",
    "when the ways of one record name more than one host (ASCII case and one trailing dot aside), pick chooses none and lists each host (PickError::Ambiguous); pick_on and pick_host choose explicitly; this is an aid for the user interface, not authentication",
    "received IPv6 addresses are dropped and counted: the owner ruled IPv4 only for now",
    "a received port is any port but 0; the port range 49152 to 65535 that the compliance tool asks of devices is not checked",
    "find chooses 250 ms after it first sees the name (FindOptions::settle), not at its timeout: answers shared by several responders come 20 to 120 ms after a question (RFC 6762 §6), so a host that claims the name later than that is not seen by that find",
    "an announced device keeps one instance name for all its services: a conflict on one moves them all to the next number; a second port (or path) for a service type cannot share that name and is not announced",
    "the Anyway keys follow txtvers, protovers and path, in the order anyway, aid, caps, st, fw; anyway=1 is the version of the keys and of the device core contract, never a level letter",
    "aid is exactly 32 lower-case hex digits when written and read in either case; caps and st are lower-case hex without leading zeros when written and 1 to 8 hex digits when read; fw is major.minor.build, three runs of decimal digits, at most 23 bytes when written and any text of at most 23 bytes when read; only anyway=1 is written; a record whose anyway key is absent or not a number, or whose other Anyway keys do not read, has no Anyway keys",
    "the whole TXT record is at most 1300 bytes (RFC 6763 section 6.2 SHOULD, each string and its length byte); the Anyway keys are refused with AnywayKeyError::TooLong when it would pass that, and a listener whose record cannot take them is not announced",
    "a constrained responder (anyway-dns ResponderLimits::small, max_txt_len 200) takes the worst _oca record this crate writes (121 bytes) but may refuse a record with a long WebSocket path; the Anyway keys add about 100 bytes to a path",
    "capability and state bits a reader does not know are kept as received and ignored",
];
