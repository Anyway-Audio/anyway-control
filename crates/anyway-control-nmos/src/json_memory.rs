// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What JSON takes in memory, which its text does not say: `{"":0}`, 7
//! bytes with its comma, takes over 600 once it is read.
//!
//! The figures are for a 64-bit machine and the standard library's
//! `BTreeMap`: a `Value` is 32 bytes; a map allocates a node of 632 bytes
//! for up to 11 entries, and past that has at least 5 entries in each node.
//!
//! A program that turns on serde_json's `preserve_order` anywhere in its
//! build gets another map: a hash table beside a list that doubles, and a
//! `Value` of 72 bytes. The size of a `Value` tells which it is.

use serde_json::Value;

use crate::is05::NmosError;

const VALUE: usize = size_of::<Value>();
const PRESERVES_ORDER: bool = VALUE > 32;

/// The most memory a request's body may take while it is read: 8 MiB (18
/// with `preserve_order`). 256 KiB of ordinary registrations, patches or
/// bulk elements are within it.
pub(crate) const MAX_BODY_MEMORY: usize = 256 * 1024 * VALUE;

/// The most memory a Device's answer may take while a controller reads it:
/// 32 MiB. A Device with as many Inputs, Outputs and channels as
/// `is08::client` reads is within it, with 64 Inputs listed for each Output.
pub(crate) const MAX_ANSWER_MEMORY: usize = 1024 * 1024 * VALUE;

/// The default of the memory one resource of the registry may take.
#[cfg(feature = "registry")]
pub(crate) const MAX_RESOURCE_MEMORY: usize = 128 * 1024 * VALUE;

/// The first node of a map, and for each entry after the first, its share
/// of the nodes that follow; or of the list, the one it grew out of, and
/// the table.
const MAP: usize = 640;
const ENTRY: usize = if PRESERVES_ORDER {
    3 * (VALUE + 32) + 32
} else {
    160
};

/// At least the bytes `text` takes while it is read as JSON, before it is:
/// one pass, which allocates nothing. An array starts with 4 values and
/// doubles, beside the half it grew out of.
pub(crate) fn reading(text: &[u8]) -> usize {
    let (mut sum, mut quoted, mut escaped) = (text.len(), false, false);
    for &b in text {
        if quoted {
            quoted = escaped || b != b'"';
            escaped = !escaped && b == b'\\';
            continue;
        }
        sum += match b {
            b'"' => {
                quoted = true;
                0
            }
            b'{' => MAP,
            b'[' => 4 * VALUE,
            b',' => ENTRY,
            _ => 0,
        };
    }
    sum
}

/// Refuses (413) a body that would take more than [`MAX_BODY_MEMORY`]. To
/// be asked before it is parsed.
pub(crate) fn check_body(body: &[u8]) -> Result<(), NmosError> {
    if reading(body) > MAX_BODY_MEMORY {
        return Err(NmosError::new(413, "the body has too many values"));
    }
    Ok(())
}

/// Whether an answer takes no more than [`MAX_ANSWER_MEMORY`]. To be asked
/// before it is parsed.
pub(crate) fn answer_fits(body: &[u8]) -> bool {
    reading(body) <= MAX_ANSWER_MEMORY
}

/// At least the bytes a copy of `v` holds beyond the value itself, each
/// allocation with 16 more for the allocator's own.
#[cfg(feature = "registry")]
pub(crate) fn held(v: &Value) -> usize {
    let block = |bytes: usize| if bytes == 0 { 0 } else { bytes + 16 };
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(s) => block(s.len()),
        Value::Array(a) => block(a.len() * VALUE) + a.iter().map(held).sum::<usize>(),
        Value::Object(o) => {
            let nodes = match o.len() {
                0 => 0,
                // A copy's list has the room of its table: 3 entries at
                // least, at most twice as many as there are.
                n if PRESERVES_ORDER => MAP / 2 + n * (2 * (VALUE + 32) + 32),
                1..=11 => MAP + 16,
                n => MAP + n * ENTRY,
            };
            let entries = o.iter().map(|(k, v)| block(k.len()) + held(v));
            nodes + entries.sum::<usize>()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_bodies_of_256_kib_are_read() {
        let id = "5c5c5c5c-0000-4000-8000-000000000001";
        for params in [
            r#"{"master_enable":true}"#,
            r#"{"activation":{"mode":"activate_immediate"}}"#,
            r#"{"master_enable":true,"activation":{"mode":"activate_immediate"},"transport_params":[{"rtp_enabled":true},{"rtp_enabled":true}]}"#,
        ] {
            let one = format!(r#"{{"id":"{id}","params":{params}}}"#);
            let all = vec![one.as_str(); 256 * 1024 / (one.len() + 1)].join(",");
            assert!(
                check_body(format!("[{all}]").as_bytes()).is_ok(),
                "{params}"
            );
        }
        // A Device with as many Senders as there is room for.
        let all = vec![format!("\"{id}\""); 256 * 1024 / 39].join(",");
        assert!(check_body(format!("[{all}]").as_bytes()).is_ok());
        let hostile = vec![r#"{"":0}"#; 20_000].join(",");
        let e = check_body(format!("[{hostile}]").as_bytes()).unwrap_err();
        assert_eq!(e.code, 413);
    }
}
