// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_ocp1::DEFAULT_MAX_PDU_LEN;
use alloc::string::String;

/// What the device manager reports about the device.
///
/// Built from [`Default`], fields set one by one: more may come, so it
/// cannot be written as a struct literal outside this crate.
///
/// ```
/// let mut info = aes70_device::DeviceInfo::default();
/// info.model = "Virtual Amp".into();
/// info.name = "Amp 1".into();
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceInfo {
    /// The product's model name.
    pub model: String,
    pub manufacturer: String,
    pub serial: String,
    /// The device's name; controllers may change it.
    pub name: String,
    /// The product's revision.
    pub version: String,
    /// The manufacturer's IEEE company ID (OUI); `GetManufacturer` and the
    /// deprecated `GetModelGUID` answer it. Zeros when not set.
    pub organization_id: [u8; 3],
    /// The manufacturer's own code for the model, which the deprecated
    /// `GetModelGUID` answers. Zeros when not set.
    pub model_code: [u8; 4],
}

/// Bounds on what peers can make the device hold.
///
/// Built from [`Default`], fields set one by one: more may come, so it
/// cannot be written as a struct literal outside this crate.
///
/// ```
/// let mut limits = aes70_device::Limits::default();
/// limits.max_sessions = 4;
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Limits {
    /// Sessions open at once (default 16).
    pub max_sessions: usize,
    /// The largest PDU accepted, sync byte included (default
    /// [`DEFAULT_MAX_PDU_LEN`]).
    pub max_pdu_len: usize,
    /// Subscriptions one session may hold (default 4096).
    pub max_subscriptions_per_session: usize,
    /// Bytes queued for a session that is not reading (default 1 MiB).
    pub max_queued_bytes: usize,
    /// How long a session must have been silent before a newcomer may take
    /// its place in a full table, in ms (default 30_000).
    ///
    /// Only a session without a heartbeat (no keep-alive received, or one of
    /// zero), or with one longer than `max_trusted_keep_alive_ms`, can be
    /// taken: with `max_sessions` open, a new session replaces
    /// the one of those whose last PDU (or opening) is oldest, lowest
    /// [`SessionId`](crate::SessionId) first on a tie, if that is at least
    /// this long ago; otherwise it is refused.
    pub min_idle_evict_ms: u64,
    /// The longest keep-alive interval, in ms, that shields a session
    /// from the idle rule of a full table (default 60_000).
    ///
    /// The wire allows intervals up to 65535 s, or 4294967295 ms in the
    /// millisecond form. A session whose controller announced one longer
    /// than this counts, for the rule of `min_idle_evict_ms`, as one
    /// without a heartbeat: once the table is full a newcomer can take its
    /// place when it has been silent longest and long enough, even if it
    /// keeps to its interval. An interval of exactly this length is
    /// trusted. Nothing else changes: its heartbeat and its own
    /// three-interval timeout run as announced, and while seats are free
    /// nobody is evicted.
    pub max_trusted_keep_alive_ms: u64,
    /// Read-only sessions open at once ([`Access::ReadOnly`](crate::Access)),
    /// at most; `None` (the default) means half of `max_sessions`, rounded
    /// down. So read-only peers can never take every seat: a read-only
    /// newcomer past it may take only the place of a read-only session
    /// under the idle rule of `min_idle_evict_ms`, and is refused
    /// otherwise; see [`Device::connect_with`](crate::Device::connect_with).
    pub max_read_only_sessions: Option<usize>,
}

impl Limits {
    /// The bound on read-only sessions in force:
    /// `max_read_only_sessions`, or half of `max_sessions` when it is
    /// `None`. Never more than `max_sessions`.
    pub fn read_only_seats(&self) -> usize {
        self.max_read_only_sessions
            .unwrap_or(self.max_sessions / 2)
            .min(self.max_sessions)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_sessions: 16,
            max_pdu_len: DEFAULT_MAX_PDU_LEN,
            max_subscriptions_per_session: 4096,
            max_queued_bytes: 1 << 20,
            min_idle_evict_ms: 30_000,
            max_trusted_keep_alive_ms: 60_000,
            max_read_only_sessions: None,
        }
    }
}
