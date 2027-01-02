// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the device's texts say, as numbers and details: the bounds,
//! GetTextDetails and GetRefusal (AnywayDevice class version 4).

use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::ocp1::{Decode, Encode, Reader};
use anyway_control_device::Context;

use crate::host::{with, DynCell, Host};
use crate::wire::{PartEntry, ReasonEntry, RefusalEntry, TextDetailsEntry};

/// The most bytes one answer takes: 15 KiB, so that four answers asked for
/// at once fit what the smallest device queues for a session.
pub const BYTES_MAX: usize = 15 * 1024;
/// The most bytes one entry takes encoded. A longer one has no parts, as has
/// one with more parts or details than below: nothing is ever cut.
pub const ENTRY_BYTES_MAX: usize = 4 * 1024;
/// The most parts of an entry.
pub const PARTS_MAX: usize = 16;
/// The most details of a part.
pub const PART_DETAILS_MAX: usize = 12;
/// The most texts one GetTextDetails answers.
pub const TEXTS_MAX: usize = 16;

/// The encoded length of `entry`, which holds `parts`; `None` past the
/// bounds.
pub(crate) fn within<E: Encode>(parts: &[PartEntry], entry: &E) -> Option<usize> {
    let counts =
        parts.len() <= PARTS_MAX && parts.iter().all(|p| p.details.len() <= PART_DETAILS_MAX);
    let mut bytes = Vec::new();
    let encodes = counts && entry.encode(&mut bytes).is_ok();
    (encodes && bytes.len() <= ENTRY_BYTES_MAX).then_some(bytes.len())
}

/// An entry for each of `texts` in their order, from the first; it ends
/// after [`TEXTS_MAX`], or before the entry that would pass [`BYTES_MAX`].
pub(crate) fn of_texts(h: &dyn Host, texts: &[String]) -> Option<Vec<TextDetailsEntry>> {
    let asked = texts.get(..TEXTS_MAX).unwrap_or(texts);
    let mut found = h.text_details(asked)?.into_iter();
    // The list's own count.
    let mut bytes = 2;
    let mut out = Vec::new();
    for _ in asked {
        let parts = found.next().unwrap_or_default();
        let mut entry = TextDetailsEntry { parts };
        let len = within(&entry.parts, &entry).unwrap_or_else(|| {
            entry.parts.clear();
            2
        });
        bytes += len;
        if bytes > BYTES_MAX {
            break;
        }
        out.push(entry);
    }
    Some(out)
}

/// Why the host refused the change just asked for, encoded for
/// [`anyway_control_device::Object::reason`]. Past the bounds the number goes, then the
/// words.
pub(crate) fn reason(cell: &dyn DynCell) -> Option<Vec<u8>> {
    let mut why = with(cell, |h| h.refusal())?;
    if within(&why.parts, &why).is_none() {
        why.parts.clear();
        within(&why.parts, &why)?;
    }
    let mut out = Vec::new();
    why.encode(&mut out).ok()?;
    Some(out)
}

/// The calling session's last refused command.
pub(crate) fn refusal(cx: &Context<'_>) -> RefusalEntry {
    let Some(r) = cx.refused() else {
        return RefusalEntry::default();
    };
    let reason = r.reason.as_deref();
    let reason = reason.and_then(|b| ReasonEntry::decode(&mut Reader::new(b)).ok());
    RefusalEntry {
        ono: r.target,
        level: r.method.level,
        index: r.method.index,
        status: r.status as u8,
        reason: reason.unwrap_or_default(),
    }
}
