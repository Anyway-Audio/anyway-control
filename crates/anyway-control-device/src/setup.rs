// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use alloc::string::String;
use anyway_control_ocp1::DEFAULT_MAX_PDU_LEN;

/// What the device manager reports about the device.
///
/// Built from [`Default`], fields set one by one: more may come, so it
/// cannot be written as a struct literal outside this crate.
///
/// ```
/// let mut info = anyway_control_device::DeviceInfo::default();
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
/// let mut limits = anyway_control_device::Limits::default();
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
    /// Seats kept for admin sessions ([`Role::Admin`](crate::Role)), at
    /// most (default 1; 0: none kept). While fewer such admins than this
    /// are open, any other newcomer sees the table as full that many seats
    /// early, less those admins open: it is admitted only by taking a seat
    /// under the rules of a full table, so an admin can always reach a
    /// device that others have filled. The admins a seat is kept for are
    /// those whose grant is assigned ([`Grant::assigned`](crate::Grant):
    /// a decision about that peer), comes from a loopback address or has
    /// no address. An Admin role that every peer gets by default (a server
    /// with no policy) is no claim to it: such a session neither takes a
    /// kept seat nor counts as an admin open. Never more than
    /// `max_sessions` less one: the last seat is anyone's, so a device of
    /// one session serves whoever comes. (Provisional.)
    pub admin_seats: usize,
    /// Sessions one network address may hold at once (default `Some(4)`;
    /// `None`: no limit), so that one peer cannot hold every seat by
    /// keeping its sessions busy. Counted by the address of the session's
    /// grant ([`Grant::peer`](crate::Grant), the port left out, an
    /// IPv4-mapped IPv6 address as its IPv4 address, any other IPv6
    /// address as its /64: a host can give itself any number of addresses
    /// in its subnet, so all the IPv6 peers of one subnet, link-local ones
    /// too, share this limit; raise it where many controllers come by
    /// IPv6). Several IPv4 addresses on one host cannot be told from
    /// several hosts: such a host holds the limit once for each, up to
    /// every seat not kept for an admin, and only knowing who the peers
    /// are (a policy that assigns roles) closes that. A session from a
    /// loopback address, or whose grant has no address, is not counted: a
    /// proxy or forward on this machine may carry many controllers. A
    /// newcomer from an address at its limit takes the place of that
    /// address's own session without a trusted heartbeat that has been
    /// silent longest, if silent at least `min_idle_evict_ms` (a
    /// controller that crashed and came back), and is refused otherwise;
    /// nobody else's session is closed for it. A limit of 0 counts as 1.
    /// (Provisional.)
    pub max_sessions_per_address: Option<usize>,
    /// How long a session that holds a lock may stay silent (nothing
    /// received), in ms, before its locks are released and their end
    /// announced (default `Some(300_000)`, 5 minutes; `None`: never). The
    /// session stays open. AES70-1-2024 26 has a controller's locks end
    /// when communication with it fails; a controller with a heartbeat is
    /// closed after three of its intervals anyway, and this rule reaches
    /// one that set none. (Provisional.)
    pub lock_silence_ms: Option<u64>,
    /// Whether [`Device::add`](crate::Device::add) and
    /// [`Device::add_at`](crate::Device::add_at) refuse a role another
    /// member of the block has, with `AddError::RoleInUse` (default
    /// `true`; AES70-1-2024 8.3.1 has roles unique within a block). Off,
    /// for building the trees of other makers' devices in tests.
    pub unique_roles: bool,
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

    /// The limits of a small device, the device core's minimum (all
    /// Provisional): 8 sessions, at most 4 of them read-only, 256
    /// subscriptions per session, 64 KiB queued per session, one seat kept
    /// for an admin; keep-alive and idle eviction as the defaults.
    ///
    /// ```
    /// let limits = anyway_control_device::Limits::small();
    /// assert_eq!(limits.max_sessions, 8);
    /// assert_eq!(limits.read_only_seats(), 4);
    /// assert_eq!(limits.admin_seats, 1);
    /// ```
    pub fn small() -> Limits {
        Limits {
            max_sessions: 8,
            max_subscriptions_per_session: 256,
            max_queued_bytes: 64 << 10,
            max_read_only_sessions: Some(4),
            admin_seats: 1,
            ..Limits::default()
        }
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
            admin_seats: 1,
            max_sessions_per_address: Some(4),
            lock_silence_ms: Some(300_000),
            unique_roles: true,
        }
    }
}
