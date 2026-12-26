// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Dante lines on AnywayEngine (class version 5): a line is a stream
//! with an address and a session that never change, for one Dante receiver
//! that a person subscribes to it once, in Dante Controller. After that
//! only what its channels carry changes. This module holds the checks of
//! what a controller sends; the host keeps the lines.
//!
//! Nothing here says that a Dante receiver plays or is connected: an
//! engine knows what it sends, never what the receiver does with it.

use alloc::vec::Vec;

use anyway_control_device::model::OcaStatus;
use anyway_control_device::MAX_TEXT_LEN;

use crate::control_network::cut;
use crate::numbers::dante_receiver;
use crate::transport::check_text;
use crate::wire::{DanteLineEntry, DanteLinesEntry, DanteReceiverEntry, DanteSourceEntry};

/// The most lines one answer of GetDanteLines carries: with the longest
/// names they take half of what the smallest device queues for a session.
pub const PAGE_MAX: u16 = 16;
/// The most channels of a line.
pub const CHANNELS_MAX: u16 = 8;
/// The most computers in the chain.
pub const CHAIN_MAX: usize = 16;
/// The most bytes of a document: half of what a session of an engine
/// queues by default (`Limits::max_queued_bytes`, 1 MiB). A host whose
/// sessions queue less keeps its document below half of that itself, and
/// refuses a longer one: an answer that does not fit ends the session.
pub const DOCUMENT_MAX: usize = 512 * 1024;
/// The delays a line can have, in milliseconds.
pub const DELAYS_MS: [u16; 2] = [5, 10];

const NONE: [u8; 16] = [0; 16];

fn within(text: &mut alloc::string::String) {
    let end = cut(text, MAX_TEXT_LEN).len();
    text.truncate(end);
}

/// One page of the lines as the engine tells of them, within what an answer
/// can hold; `total` counts them all.
pub(crate) fn page_of(mut d: DanteLinesEntry, start: u32, count: u16) -> DanteLinesEntry {
    d.total = u32::try_from(d.lines.len()).unwrap_or(u32::MAX);
    let start = usize::try_from(start).unwrap_or(usize::MAX);
    d.lines.drain(..start.min(d.lines.len()));
    d.lines.truncate(usize::from(count.min(PAGE_MAX)));
    d.chain.truncate(CHAIN_MAX);
    within(&mut d.text);
    d.chain.iter_mut().for_each(|c| within(&mut c.name));
    for l in &mut d.lines {
        l.channels.truncate(usize::from(CHANNELS_MAX));
        for c in &mut l.channels {
            for text in [&mut c.source.stream, &mut c.source.origin, &mut c.text] {
                within(text);
            }
        }
        for text in [
            &mut l.name,
            &mut l.group,
            &mut l.text,
            &mut l.receiver.name,
            &mut l.receiver.model,
        ] {
            within(text);
        }
        // Only another device under the receiver's name can be accepted.
        if l.receiver_state != dante_receiver::OTHER_UNIT {
            l.heard = NONE;
        }
    }
    d
}

pub(crate) fn line<'a>(
    d: &'a DanteLinesEntry,
    uid: &[u8; 16],
) -> Result<&'a DanteLineEntry, OcaStatus> {
    let found = d.lines.iter().find(|l| l.uid == *uid);
    found.ok_or(OcaStatus::ParameterOutOfRange)
}

pub(crate) fn check_receiver(r: &DanteReceiverEntry) -> Result<(), OcaStatus> {
    check_text(&r.name)?;
    check_text(&r.model)?;
    // A receiver without an identity could never be told from another of
    // its name.
    if r.name.is_empty() || r.device_id == NONE {
        return Err(OcaStatus::ParameterError);
    }
    Ok(())
}

pub(crate) fn check_channels(channels: u16) -> Result<(), OcaStatus> {
    in_range((1..=CHANNELS_MAX).contains(&channels))
}

fn in_range(ok: bool) -> Result<(), OcaStatus> {
    ok.then_some(()).ok_or(OcaStatus::ParameterOutOfRange)
}

/// The source given; `None` for no source (channel 0 and nothing else).
pub(crate) fn check_source(s: DanteSourceEntry) -> Result<Option<DanteSourceEntry>, OcaStatus> {
    if s == DanteSourceEntry::default() {
        return Ok(None);
    }
    check_text(&s.stream)?;
    let origin = s.origin.is_empty() || s.origin.parse::<core::net::Ipv4Addr>().is_ok();
    if s.stream.is_empty() || !origin {
        return Err(OcaStatus::ParameterError);
    }
    in_range(s.channel != 0)?;
    Ok(Some(s))
}

pub(crate) fn check_channel(
    d: &DanteLinesEntry,
    uid: &[u8; 16],
    channel: u16,
) -> Result<(), OcaStatus> {
    let channels = line(d, uid)?.channels.len();
    in_range(channel != 0 && usize::from(channel) <= channels)
}

/// Only the device the controller read: another may have come to that name
/// since.
pub(crate) fn check_accept(
    d: &DanteLinesEntry,
    uid: &[u8; 16],
    device_id: &[u8; 16],
) -> Result<(), OcaStatus> {
    let l = line(d, uid)?;
    if l.receiver_state != dante_receiver::OTHER_UNIT {
        return Err(OcaStatus::InvalidRequest);
    }
    in_range(*device_id != NONE && l.heard == *device_id)
}

pub(crate) fn check_delay(ms: u16) -> Result<(), OcaStatus> {
    in_range(DELAYS_MS.contains(&ms))
}

pub(crate) fn check_chain(ids: &[[u8; 16]]) -> Result<(), OcaStatus> {
    let mut seen: Vec<&[u8; 16]> = Vec::new();
    for id in ids {
        if *id == NONE || seen.contains(&id) {
            return Err(OcaStatus::ParameterError);
        }
        seen.push(id);
    }
    in_range(!ids.is_empty() && ids.len() <= CHAIN_MAX)
}

pub(crate) fn check_document(document: &[u8]) -> Result<(), OcaStatus> {
    in_range(!document.is_empty() && document.len() <= DOCUMENT_MAX)
}
