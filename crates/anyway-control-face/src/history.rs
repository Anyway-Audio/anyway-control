// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The history ring: what happened, newest last, each line with who made it
//! (its [`Source`]). Its capacity is the host's (32 on a device); a line
//! past it drops the oldest.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;

use anyway_control_device::{Grant, PrincipalKind, Role, Via};

use crate::model::FaceTime;
use crate::numbers::{source_kind, via};

/// Who made a change, as a history line and an event carry it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Source {
    /// [`source_kind`]: 0 the device itself.
    pub kind: u8,
    /// The principal's ID, its first 8 bytes as 16 lower-case hex digits;
    /// empty when it has none.
    pub principal: String,
    pub name: String,
    /// [`via`]: 0 none.
    pub via: u8,
    /// The peer, `a.b.c.d:port`; empty when there is none.
    pub peer: String,
}

impl Source {
    /// The device itself (its own code, a timer, the button).
    pub fn device() -> Source {
        Source::default()
    }

    /// The session holding `grant`.
    pub fn of(grant: &Grant) -> Source {
        let p = &grant.principal;
        let kind = match p.kind {
            PrincipalKind::Local => source_kind::LOCAL,
            PrincipalKind::Anonymous => source_kind::ANONYMOUS,
            PrincipalKind::Paired => source_kind::PAIRED,
            PrincipalKind::SiteMember => source_kind::SITE_MEMBER,
            PrincipalKind::Engine => source_kind::ENGINE,
            PrincipalKind::Token => source_kind::TOKEN,
            _ => source_kind::OTHER,
        };
        let principal = p.id.map_or(String::new(), |id| {
            id[..8].iter().map(|b| format!("{b:02x}")).collect()
        });
        Source {
            kind,
            principal,
            name: p.name.clone().unwrap_or_default(),
            via: via_number(grant.via),
            peer: grant.peer.map_or(String::new(), |a| format!("{a}")),
        }
    }
}

/// The register's number of a way in.
pub fn via_number(v: Via) -> u8 {
    match v {
        Via::Tcp => via::TCP,
        Via::WebSocket => via::WEBSOCKET,
        Via::Tls => via::TLS,
        Via::WebSocketTls => via::WEBSOCKET_TLS,
        Via::Nmos => via::NMOS,
        Via::Local => via::LOCAL,
        _ => via::OTHER,
    }
}

/// The register's number of a role, in GetMyAccess.
pub fn role_number(r: Role) -> u8 {
    use crate::numbers::access_role;
    match r {
        Role::Viewer => access_role::VIEWER,
        Role::Operator => access_role::OPERATOR,
        _ => access_role::ADMIN,
    }
}

/// One line of the history.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryLine {
    /// From 1, never reused while the device runs.
    pub seq: u64,
    pub time: FaceTime,
    /// The endpoint it is about; 0 the device.
    pub endpoint: u32,
    pub line: String,
    pub source: Source,
}

/// The ring.
#[derive(Clone, Debug)]
pub struct History {
    capacity: usize,
    lines: VecDeque<HistoryLine>,
    next_seq: u64,
}

impl History {
    /// An empty ring of `capacity` lines (at least 1).
    pub fn new(capacity: usize) -> History {
        let capacity = capacity.max(1);
        History {
            capacity,
            lines: VecDeque::with_capacity(capacity),
            next_seq: 1,
        }
    }

    /// The most lines it keeps.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Adds a line; returns its sequence number.
    pub fn push(
        &mut self,
        time: FaceTime,
        endpoint: u32,
        line: impl Into<String>,
        source: Source,
    ) -> u64 {
        if self.lines.len() == self.capacity {
            self.lines.pop_front();
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.lines.push_back(HistoryLine {
            seq,
            time,
            endpoint,
            line: line.into(),
            source,
        });
        seq
    }

    /// The lines kept, oldest first.
    pub fn lines(&self) -> impl DoubleEndedIterator<Item = &HistoryLine> + '_ {
        self.lines.iter()
    }

    /// The lines after sequence number `seq`, oldest first.
    pub fn since(&self, seq: u64) -> impl Iterator<Item = &HistoryLine> + '_ {
        self.lines.iter().filter(move |l| l.seq > seq)
    }

    /// The newest line's sequence number; 0 when there is none.
    pub fn last_seq(&self) -> u64 {
        self.next_seq - 1
    }

    /// How many lines are kept.
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Whether no line is kept.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Drops every line (a restart); sequence numbers go on.
    pub fn clear(&mut self) {
        self.lines.clear();
    }
}

impl Default for History {
    /// A ring of 32 lines, a device's.
    fn default() -> History {
        History::new(32)
    }
}
