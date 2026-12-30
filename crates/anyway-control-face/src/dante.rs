// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The Dante lines on AnywayEngine (class version 5): a line is a stream
//! with an address and a session that never change, for one Dante receiver
//! that a person subscribes to it once, in Dante Controller. After that
//! only what its channels carry changes. This module holds the checks of
//! what a controller sends; the host keeps the lines.
//!
//! Class version 7 has Dante output blocks in their place: a block is one
//! stream of a fixed address, session and size, with a name, a label per
//! channel, a delay and a home engine, which a Dante receiver subscribes to
//! as one device. An engine that has blocks answers NotImplemented to the
//! lines' own members (GetDanteLines, AddDanteLine, AcceptDanteReceiver,
//! SetDanteDelay, SetDanteSetUp); RemoveDanteLine, SetDanteRoute,
//! SetDanteChain (with a rank for each engine) and the document work on its
//! blocks.
//!
//! Nothing here says that a Dante receiver plays or is connected: an
//! engine knows what it sends, never what the receiver does with it.

use alloc::vec::Vec;

use anyway_control_device::model::OcaStatus;
use anyway_control_device::MAX_TEXT_LEN;

use crate::control_network::cut;
use crate::numbers::dante_receiver;
use crate::transport::check_text;
use crate::wire::{
    DanteBlockEntry, DanteBlocksEntry, DanteLineEntry, DanteLinesEntry, DantePresenceEntry,
    DanteReceiverEntry, DanteSourceEntry,
};

/// The most lines one answer of GetDanteLines carries: with the longest
/// names they take half of what the smallest device queues for a session
/// (256 KiB).
pub const PAGE_MAX: u16 = 16;
/// The most blocks one answer of GetDanteBlocks carries: with the longest
/// names and labels they take under half of the same 256 KiB.
pub const BLOCKS_PAGE_MAX: u16 = 8;
/// The most channels of a line or a block.
pub const CHANNELS_MAX: u16 = 8;
/// The most blocks GetDantePresence names as sent, and the most streams it
/// says a fit of.
pub const SENDING_MAX: usize = 16;
pub const FITS_MAX: usize = 64;
/// The most blocks SetDanteBlockOrder names.
pub const ORDER_MAX: usize = 256;
/// The most computers in the chain.
pub const CHAIN_MAX: usize = 16;
/// The most bytes of a document: half of what a session of an engine
/// queues by default (`Limits::max_queued_bytes`, 1 MiB). A host whose
/// sessions queue less keeps its document below half of that itself, and
/// refuses a longer one: an answer that does not fit ends the session.
pub const DOCUMENT_MAX: usize = 512 * 1024;
/// The delays a line or a block can have, in milliseconds.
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

/// One page of the blocks as the engine tells of them, within what an
/// answer can hold; `total` counts them all.
pub(crate) fn page_of_blocks(mut d: DanteBlocksEntry, start: u32, count: u16) -> DanteBlocksEntry {
    d.total = u32::try_from(d.blocks.len()).unwrap_or(u32::MAX);
    let start = usize::try_from(start).unwrap_or(usize::MAX);
    d.blocks.drain(..start.min(d.blocks.len()));
    d.blocks.truncate(usize::from(count.min(BLOCKS_PAGE_MAX)));
    d.chain.truncate(CHAIN_MAX);
    within(&mut d.text);
    d.chain.iter_mut().for_each(|c| within(&mut c.name));
    for b in &mut d.blocks {
        b.channels.truncate(usize::from(CHANNELS_MAX));
        for c in &mut b.channels {
            for text in [
                &mut c.label,
                &mut c.source.stream,
                &mut c.source.origin,
                &mut c.text,
            ] {
                within(text);
            }
        }
        for text in [&mut b.name, &mut b.group, &mut b.text] {
            within(text);
        }
    }
    d
}

/// What the members kept from class version 5 work on: the blocks of an
/// engine that has them (class version 7), else its lines.
#[derive(Clone)]
pub(crate) enum Held {
    Lines(DanteLinesEntry),
    Blocks(DanteBlocksEntry),
}

impl Held {
    /// The lines; NotImplemented for an engine that has blocks.
    pub(crate) fn lines(&self) -> Result<&DanteLinesEntry, OcaStatus> {
        match self {
            Held::Lines(d) => Ok(d),
            Held::Blocks(_) => Err(OcaStatus::NotImplemented),
        }
    }

    /// The blocks; NotImplemented for an engine that has none.
    pub(crate) fn blocks(&self) -> Result<&DanteBlocksEntry, OcaStatus> {
        match self {
            Held::Blocks(d) => Ok(d),
            Held::Lines(_) => Err(OcaStatus::NotImplemented),
        }
    }

    /// How many channels the line or block `uid` has.
    fn channels_of(&self, uid: &[u8; 16]) -> Result<usize, OcaStatus> {
        match self {
            Held::Lines(d) => line(d, uid).map(|l| l.channels.len()),
            Held::Blocks(d) => block(d, uid).map(|b| b.channels.len()),
        }
    }

    /// The line or block `uid` is there.
    pub(crate) fn has(&self, uid: &[u8; 16]) -> Result<(), OcaStatus> {
        self.channels_of(uid).map(drop)
    }
}

pub(crate) fn block<'a>(
    d: &'a DanteBlocksEntry,
    uid: &[u8; 16],
) -> Result<&'a DanteBlockEntry, OcaStatus> {
    let found = d.blocks.iter().find(|b| b.uid == *uid);
    found.ok_or(OcaStatus::ParameterOutOfRange)
}

/// A presence within what an answer can hold: at most `SENDING_MAX`
/// blocks and `FITS_MAX` fits, each stream name cut to the text limit.
pub(crate) fn within_presence(mut d: DantePresenceEntry) -> DantePresenceEntry {
    d.sending.truncate(SENDING_MAX);
    d.fits.truncate(FITS_MAX);
    d.fits.iter_mut().for_each(|f| within(&mut f.stream));
    d
}

/// The blocks, top first: each UID once, none zero, at most `ORDER_MAX`.
pub(crate) fn check_order(uids: &[[u8; 16]]) -> Result<(), OcaStatus> {
    in_range(uids.len() <= ORDER_MAX)?;
    let mut seen: Vec<&[u8; 16]> = Vec::new();
    for uid in uids {
        if *uid == NONE || seen.contains(&uid) {
            return Err(OcaStatus::ParameterError);
        }
        seen.push(uid);
    }
    Ok(())
}

/// A block's name: text a person gave, not empty.
pub(crate) fn check_name(name: &str) -> Result<(), OcaStatus> {
    check_text(name)?;
    if name.is_empty() {
        return Err(OcaStatus::ParameterError);
    }
    Ok(())
}

/// A channel's label: text a person gave, which may be empty, without a
/// comma (labels are written in a list of them).
pub(crate) fn check_label(label: &str) -> Result<(), OcaStatus> {
    check_text(label)?;
    if label.contains(',') {
        return Err(OcaStatus::ParameterError);
    }
    Ok(())
}

/// A rank for each engine of the chain (`numbers::dante_rank`), at most
/// one primary and one secondary.
pub(crate) fn check_ranks(ids: &[[u8; 16]], ranks: &[u8]) -> Result<(), OcaStatus> {
    use crate::numbers::dante_rank::{PRIMARY, SECONDARY};
    if ranks.len() != ids.len() {
        return Err(OcaStatus::ParameterError);
    }
    in_range(ranks.iter().all(|r| *r <= SECONDARY))?;
    for rank in [PRIMARY, SECONDARY] {
        if ranks.iter().filter(|r| **r == rank).count() > 1 {
            return Err(OcaStatus::ParameterError);
        }
    }
    Ok(())
}

/// An engine named by its device ID: not zero.
pub(crate) fn check_engine(id: &[u8; 16]) -> Result<(), OcaStatus> {
    if *id == NONE {
        return Err(OcaStatus::ParameterError);
    }
    Ok(())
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

/// 1 to 8: which sizes a block can have is the engine's to say.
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

/// A channel of the line or block `uid`, from 1.
pub(crate) fn check_channel(d: &Held, uid: &[u8; 16], channel: u16) -> Result<(), OcaStatus> {
    let channels = d.channels_of(uid)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn uids(n: u16) -> Vec<[u8; 16]> {
        (1..=n)
            .map(|n| {
                let mut u = [1u8; 16];
                u[..2].copy_from_slice(&n.to_be_bytes());
                u
            })
            .collect()
    }

    #[test]
    fn an_order_of_256_is_fine_and_of_257_is_not() {
        assert_eq!(check_order(&uids(256)), Ok(()));
        assert_eq!(check_order(&[]), Ok(()));
        assert_eq!(check_order(&uids(257)), Err(OcaStatus::ParameterOutOfRange));
        let twice = [uids(1)[0], uids(1)[0]];
        assert_eq!(check_order(&twice), Err(OcaStatus::ParameterError));
        assert_eq!(check_order(&[NONE]), Err(OcaStatus::ParameterError));
    }
}
