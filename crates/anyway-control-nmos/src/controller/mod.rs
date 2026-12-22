// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The controller's side of NMOS, with no I/O (feature `controller`):
//! what a program that shows and connects other people's devices needs.
//!
//! Every piece here is a state machine. It is told the time, it gives
//! out the calls it wants made, and it is given their answers; it opens
//! no socket and reads no clock. A registry, a Node, and every answer
//! they give are untrusted input: each piece has a `Config` of bounds,
//! and what is over a bound is left out and counted, never kept.
//!
//! - [`link`]: the one reader of every link a source gives, and what it
//!   refuses.
//! - [`mirror`]: a copy of what one registry's Query API, or one Node's
//!   Node API, holds, kept up to date, and said to be stale when it is
//!   not.

pub mod link;
pub mod mirror;

/// One of the six kinds of IS-04 resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A Node.
    Node,
    /// A Device.
    Device,
    /// A Source.
    Source,
    /// A Flow.
    Flow,
    /// A Sender.
    Sender,
    /// A Receiver.
    Receiver,
}

impl Kind {
    /// Every kind, parents before children.
    pub const ALL: [Kind; 6] = [
        Kind::Node,
        Kind::Device,
        Kind::Source,
        Kind::Flow,
        Kind::Sender,
        Kind::Receiver,
    ];

    /// The name in a path: `nodes`, `devices`, ...
    pub const fn plural(self) -> &'static str {
        match self {
            Kind::Node => "nodes",
            Kind::Device => "devices",
            Kind::Source => "sources",
            Kind::Flow => "flows",
            Kind::Sender => "senders",
            Kind::Receiver => "receivers",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}
