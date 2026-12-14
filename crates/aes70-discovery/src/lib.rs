// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
extern crate alloc;

mod instance;
mod table;
mod transport;
mod txt;

pub use instance::{instance_name, numbered_instance, DEFAULT_INSTANCE, MAX_INSTANCE_LEN};
pub use table::{
    Candidate, Change, DeviceRecord, DeviceTable, PickError, Seen, SeenError, TableLimits, Way,
};
pub use transport::{ServiceTypeError, Transport};
pub use txt::{
    PathError, Txt, TxtEntry, MAX_PATH_LEN, MAX_TXT_STRINGS, MAX_TXT_STRING_LEN, PROTOVERS, TXTVERS,
};

/// This crate's rules that neither the standard as this project has read it
/// nor the RFCs settle, one entry per rule; do not present them as settled.
/// The README lists the same entries.
pub const PROVISIONAL: &[&str] = &[
    "an announced TXT record is txtvers=1, then protovers=1, then (for _ocaws._tcp only, and not at the root) path= and the path, in that order; protovers=1 is the owner's ruling, not yet checked against the discovery clause of AES70-3-2024",
    "the path key of _ocaws._tcp carries the WebSocket path; absent means the root; a value that is not a path (empty, a flag, no leading /, a byte outside ! to ~, a #) makes that way unusable",
    "the secure WebSocket service type is not known, so no spelling of it is accepted",
    "the instance name is the device name, else the model name, else AES70 device; control characters become spaces, the ends are trimmed of white space, and it is cut to 63 bytes on a character boundary",
    "a renamed instance is the name, cut so that the whole fits in 63 bytes, then a space and the number in parentheses, from (2)",
    "one record per instance name, whatever the interface: names that differ only in ASCII case are one name, others are compared byte for byte",
    "ways to connect are picked TCP first, then WebSocket; the secure types and UDP are never picked; among addresses, link-local (169.254/16) last, then the lowest address, then the lowest interface",
    "a received port is any port but 0; the port range 49152 to 65535 that the compliance tool asks of devices is not checked",
];
