// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::base::cut_text;
use crate::locks::{lock_changed, lock_method};
use crate::object::{inputs, inputs_end, outputs};
use crate::session::{Due, QueueError, Session};
use crate::subscriptions::Subscriptions;
use crate::{
    Access, AddError, Authorizer, AuthzRequest, Block, Context, Decision, DeviceInfo,
    DeviceManager, Grant, Handle, Limits, Object, Principal, RaisedEvent, Role, RoleAuthorizer,
    SessionId, SubscriptionManager, Tree,
};
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use anyway_control_model::{
    object_numbers, oca_root, ClassInfo, MethodId, OcaClassID, OcaClassIdentification,
    OcaLockState, OcaStatus, FIRST_FREE_ONO, ROOT_BLOCK_ONO,
};
use anyway_control_ocp1::{decode_pdu, Command, Encode, KeepAlive, Pdu, Response, MIN_PDU_LEN};
use core::fmt;

/// The managers' fixed object numbers, each with its manager class
/// (AES70-1-2024 8.2).
#[allow(deprecated)]
static MANAGER_NUMBERS: &[(u32, &ClassInfo)] = {
    use anyway_control_model as m;
    &[
        (object_numbers::DEVICE_MANAGER, &m::OCA_DEVICE_MANAGER),
        (object_numbers::SECURITY_MANAGER, &m::OCA_SECURITY_MANAGER),
        (object_numbers::FIRMWARE_MANAGER, &m::OCA_FIRMWARE_MANAGER),
        (
            object_numbers::SUBSCRIPTION_MANAGER,
            &m::OCA_SUBSCRIPTION_MANAGER,
        ),
        (object_numbers::POWER_MANAGER, &m::OCA_POWER_MANAGER),
        (object_numbers::NETWORK_MANAGER, &m::OCA_NETWORK_MANAGER),
        (
            object_numbers::MEDIA_CLOCK_MANAGER,
            &m::OCA_MEDIA_CLOCK_MANAGER,
        ),
        (object_numbers::LIBRARY_MANAGER, &m::OCA_LIBRARY_MANAGER),
        (
            object_numbers::AUDIO_PROCESSING_MANAGER,
            &m::OCA_AUDIO_PROCESSING_MANAGER,
        ),
        (
            object_numbers::DEVICE_TIME_MANAGER,
            &m::OCA_DEVICE_TIME_MANAGER,
        ),
        (object_numbers::TASK_MANAGER, &m::OCA_TASK_MANAGER),
        (object_numbers::CODING_MANAGER, &m::OCA_CODING_MANAGER),
        (
            object_numbers::DIAGNOSTIC_MANAGER,
            &m::OCA_DIAGNOSTIC_MANAGER,
        ),
        (object_numbers::LOCK_MANAGER, &m::OCA_LOCK_MANAGER),
    ]
};

/// A response message without its parameters: size, handle, status, count.
const RESPONSE_FIXED: usize = 10;

/// One command's answer: handle, status, output count and outputs.
type Answer = (u32, OcaStatus, u8, Vec<u8>);

/// The bytes an event held for delivery takes: its data and itself.
fn event_bytes(event: &RaisedEvent) -> usize {
    core::mem::size_of::<RaisedEvent>().saturating_add(event.data.len())
}

/// Role of the root block: empty, the value A1 8.3.1 reserves for it.
/// Provisional.
const ROOT_ROLE: &str = "";
/// Role (and name in `GetManagers`) of the device manager. Provisional.
const DEVICE_MANAGER_ROLE: &str = "DeviceManager";
/// Role (and name in `GetManagers`) of the subscription manager. Provisional.
const SUBSCRIPTION_MANAGER_ROLE: &str = "SubscriptionManager";

/// Who ended a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// Its connection is gone: nothing more can be sent on it.
    Peer,
    /// The device, on a connection that may still carry its last words.
    Device,
}

/// What [`Device::connect`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Admitted {
    /// The new session.
    pub session: SessionId,
    /// The session closed to make room for it; its transport is to be closed.
    pub evicted: Option<SessionId>,
}

/// An AES70 device: its objects, and the sessions of the controllers
/// talking to it. Bytes and time go in, bytes come out; it does no
/// networking of its own. Time is a monotonic count of milliseconds given by
/// the caller; a time earlier than one given before counts as the latest one
/// given (no time passed).
pub struct Device {
    limits: Limits,
    tree: Tree,
    objects: BTreeMap<u32, Box<dyn Object>>,
    sessions: BTreeMap<SessionId, Session>,
    subscriptions: Subscriptions,
    next_session: u32,
    next_ono: u32,
    dropped_events: u64,
    /// Blocks whose member list changed while a session wanted to know and
    /// has not been announced yet: announced, one notification per block
    /// with the list as it is then, before the device next queues anything
    /// for a session or hands out its bytes.
    stale_members: BTreeSet<u32>,
    /// The session most recently closed for malformed data, until asked
    /// about.
    bad_pdu: Option<SessionId>,
    /// The latest time given by the caller, in ms.
    clock: u64,
    /// For sessions the device ended itself, the Exception notifications
    /// that announce the end of their subscriptions, oldest first, until
    /// the transport takes them ([`Device::take_last_words`]).
    last_words: VecDeque<(SessionId, Vec<u8>)>,
    /// Asked about every command from a session.
    authorizer: Box<dyn Authorizer>,
}

impl fmt::Debug for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Device")
            .field("limits", &self.limits)
            .field("tree", &self.tree)
            .field("sessions", &self.sessions.len())
            .finish_non_exhaustive()
    }
}

impl Device {
    /// A device holding the root block (object 100), the device manager
    /// (object 1), described by `info`, and the subscription manager (object
    /// 4).
    pub fn new(info: DeviceInfo, limits: Limits) -> Device {
        let mut device = Device {
            subscriptions: Subscriptions::new(limits.max_subscriptions_per_session),
            limits,
            tree: Tree::new(),
            objects: BTreeMap::new(),
            sessions: BTreeMap::new(),
            next_session: 0,
            next_ono: FIRST_FREE_ONO,
            dropped_events: 0,
            stale_members: BTreeSet::new(),
            bad_pdu: None,
            clock: 0,
            last_words: VecDeque::new(),
            authorizer: Box::new(RoleAuthorizer),
        };
        device.place(ROOT_BLOCK_ONO, ROOT_ROLE, None, Box::new(Block::new()));
        device.place(
            object_numbers::DEVICE_MANAGER,
            DEVICE_MANAGER_ROLE,
            None,
            Box::new(DeviceManager::new(info)),
        );
        device.place(
            object_numbers::SUBSCRIPTION_MANAGER,
            SUBSCRIPTION_MANAGER_ROLE,
            None,
            Box::new(SubscriptionManager::new()),
        );
        device
    }

    /// The root block.
    pub fn root(&self) -> Handle<Block> {
        Handle::new(ROOT_BLOCK_ONO)
    }

    /// The device manager.
    pub fn device_manager(&self) -> Handle<DeviceManager> {
        Handle::new(object_numbers::DEVICE_MANAGER)
    }

    /// The object tree.
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// Events dropped so far, device-wide, because their data could not be
    /// encoded; see [`Context::dropped_events`].
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    /// Adds `object` as the last member of block `parent`, with role
    /// `role`, at the lowest free object number from [`FIRST_FREE_ONO`] up.
    ///
    /// Sessions subscribed to the block are told its new member list once
    /// for all the adds since they were last told, at the device's next call
    /// that can queue output: [`Device::transmit`], [`Device::receive`]
    /// (before each PDU), [`Device::handle_timeout`], [`Device::with`],
    /// [`Device::disconnect`] or a session closing, and
    /// [`Device::set_lockable`] when it ends a lock. So many adds in a row
    /// cost one notification carrying the final list. A subscriber whose
    /// queue that notification overflows is closed then, not during the add.
    pub fn add<T: Object>(
        &mut self,
        parent: Handle<Block>,
        role: &str,
        object: T,
    ) -> Result<Handle<T>, AddError> {
        self.check_parent(parent)?;
        Self::check_role(role)?;
        self.check_unique_role(parent.ono(), role)?;
        Self::check_class(&object)?;
        let mut ono = self.next_ono;
        while self.tree.contains(ono) {
            ono = ono.checked_add(1).ok_or(AddError::ObjectNumberInUse)?;
        }
        self.place(ono, role, Some(parent.ono()), Box::new(object));
        self.next_ono = ono.saturating_add(1);
        self.announce_members(parent.ono());
        Ok(Handle::new(ono))
    }

    /// Adds `object` at object number `ono`, as [`Device::add`] does.
    /// Numbers below [`FIRST_FREE_ONO`] are reserved, except that a manager
    /// class may be added at a manager's fixed number; a manager is then a
    /// member of no block (`parent` is checked but not recorded).
    pub fn add_at<T: Object>(
        &mut self,
        parent: Handle<Block>,
        ono: u32,
        role: &str,
        object: T,
    ) -> Result<Handle<T>, AddError> {
        self.check_parent(parent)?;
        Self::check_role(role)?;
        Self::check_class(&object)?;
        if self.tree.contains(ono) {
            return Err(AddError::ObjectNumberInUse);
        }
        let parent = if ono >= FIRST_FREE_ONO {
            self.check_unique_role(parent.ono(), role)?;
            Some(parent.ono())
        } else if let Some((_, manager)) = MANAGER_NUMBERS.iter().find(|(n, _)| *n == ono) {
            let class = object.class();
            if !class.is_a(&anyway_control_model::OCA_MANAGER) {
                return Err(AddError::ReservedObjectNumber);
            }
            if !class.is_a(manager) {
                return Err(AddError::WrongManager);
            }
            None
        } else {
            return Err(AddError::ReservedObjectNumber);
        };
        self.place(ono, role, parent, Box::new(object));
        if let Some(block) = parent {
            self.announce_members(block);
        }
        Ok(Handle::new(ono))
    }

    /// Runs `f` on the object behind `h` with a context for local code (no
    /// session). Events it raises are handled as a command's would be. It
    /// takes no time of its own: it uses the latest time the caller gave.
    /// No lock blocks local code.
    ///
    /// # Panics
    ///
    /// If `h` comes from another device and this one has no object of type
    /// `T` at its number.
    pub fn with<T: Object, R>(
        &mut self,
        h: Handle<T>,
        f: impl FnOnce(&mut T, &mut Context<'_>) -> R,
    ) -> R {
        let mut events = Vec::new();
        let object = self
            .objects
            .get_mut(&h.ono())
            .and_then(|o| (**o).as_any_mut().downcast_mut::<T>())
            .expect("the handle belongs to another device");
        let mut cx = Context::new(
            h.ono(),
            None,
            &self.tree,
            &mut events,
            Some(&mut self.subscriptions),
        );
        let result = f(object, &mut cx);
        let dropped = cx.dropped_events();
        self.count_dropped(dropped);
        self.deliver(&events);
        result
    }

    /// Sets whether object `ono` can be locked. Objects are lockable when
    /// added. Making a locked object not lockable ends its lock. No effect
    /// on an object that does not exist.
    pub fn set_lockable(&mut self, ono: u32, lockable: bool) {
        if !self.tree.set_lockable(ono, lockable) || lockable {
            return;
        }
        self.release_lock(ono);
    }

    /// Opens a session at `now` with [`Access::Full`]: as
    /// [`Device::connect_with`]`(now, Access::Full)`.
    ///
    /// With fewer than `Limits::max_sessions` open it is always admitted,
    /// and nobody is evicted. With the table full, the session without a
    /// heartbeat that has been silent longest (lowest id on a tie) is closed
    /// to make room, as [`Device::disconnect`] would close it, if it has
    /// been silent at least `Limits::min_idle_evict_ms`; it is
    /// [`Admitted::evicted`], and its transport is to be closed. A session
    /// whose heartbeat is longer than `Limits::max_trusted_keep_alive_ms`
    /// counts as one without. A session with a heartbeat within that
    /// length is never evicted: its own timeout ends it, so it can hold its
    /// seat for up to three of its own intervals (3 minutes by default)
    /// without sending anything. While any read-only session is open, the
    /// full newcomer takes a read-only session's place instead, never a
    /// full one's: the idle read-only session silent longest, else the
    /// read-only session silent longest, whatever its heartbeat. `None`
    /// when the table is full and nobody may be evicted. (Provisional.)
    pub fn connect(&mut self, now: u64) -> Option<Admitted> {
        self.connect_with(now, Access::Full)
    }

    /// Opens a session at `now` that may do what `access` allows: a
    /// [`Access::ReadOnly`] session is answered `PermissionDenied` for every
    /// method its target object does not open to it
    /// ([`Object::method_access`], by default [`crate::is_read`]).
    ///
    /// A full session is admitted as [`Device::connect`] says. A read-only
    /// one is under two more rules, so that read-only peers cannot keep
    /// full ones out (Provisional):
    ///
    /// - with [`Limits::read_only_seats`] read-only sessions open already,
    ///   it may take only the place of one of them, under the idle rule
    ///   (no trusted heartbeat, silent at least `min_idle_evict_ms`), and is
    ///   refused otherwise;
    /// - with the table full, it may take only the place of a read-only
    ///   session, under the same rule: never a full one.
    pub fn connect_with(&mut self, now: u64, access: Access) -> Option<Admitted> {
        self.connect_as(now, Grant::from(access))
    }

    /// Opens a session at `now` holding `grant`: who it is, its role, how
    /// it came. [`Device::connect_with`] and [`Device::connect`] are this
    /// with an anonymous principal. A [`Role::Viewer`] is admitted under the
    /// rules of a read-only session ([`Device::connect_with`]); an operator
    /// or admin as a full one. What each command may do is the
    /// [`Authorizer`]'s to decide ([`Device::set_authorizer`]; by default
    /// [`RoleAuthorizer`]). (Provisional.)
    pub fn connect_as(&mut self, now: u64, grant: Grant) -> Option<Admitted> {
        let now = self.advance(now);
        let read_only = grant.role == Role::Viewer;
        let mut evicted = None;
        let read_only_open = self.read_only_sessions_open();
        // PROVISIONAL: seats kept for admins, less the admins open, are
        // not a non-admin's to take; nor an admin's whose role is the
        // default every peer gets (see `Grant::kept_seat`).
        let kept = if grant.kept_seat() {
            0
        } else {
            let admins = self
                .sessions
                .values()
                .filter(|s| s.grant.kept_seat())
                .count();
            self.limits
                .admin_seats
                // The last seat is anyone's.
                .min(self.limits.max_sessions.saturating_sub(1))
                .saturating_sub(admins)
        };
        // One address holds `max_sessions_per_address` sessions at most:
        // past it the newcomer may take only the place of a dead session
        // of its own address. Not for a peer someone decided about (an
        // approved controller): strangers behind its address (one NAT)
        // would keep it out.
        let limited = !grant.assigned;
        let crowd = grant
            .seat_address()
            .filter(|_| limited)
            .zip(self.limits.max_sessions_per_address)
            .filter(|&(ip, most)| self.sessions_from(ip).count() >= most.max(1))
            .map(|(ip, _)| ip);
        // One key holds `max_sessions_per_key` at most, whoever it is.
        let key = grant.principal.id;
        let by_key = |s: &Session| key.is_some() && s.grant.principal.id == key;
        let key_full = self.limits.max_sessions_per_key.is_some_and(|most| {
            self.sessions.values().filter(|s| by_key(s)).count() >= most.max(1)
        });
        // One IPv6 /64 holds `ipv6_subnet_sessions` at most, whatever
        // its addresses: the same rule, among the sessions of that /64.
        let subnet_crowd = grant.seat_subnet().filter(|_| limited).filter(|&net| {
            let held = self
                .sessions
                .values()
                .filter(|s| s.grant.seat_subnet() == Some(net))
                .count();
            held >= self.limits.ipv6_subnet_sessions()
        });
        if key_full {
            evicted = Some(self.idle_session_of(now, by_key)?);
        } else if let Some(ip) = crowd {
            evicted = Some(self.idle_session_of(now, |s| s.grant.seat_address() == Some(ip))?);
        } else if let Some(net) = subnet_crowd {
            evicted = Some(self.idle_session_of(now, |s| s.grant.seat_subnet() == Some(net))?);
        } else if read_only && read_only_open >= self.limits.read_only_seats() {
            evicted = Some(self.idle_session(now, true)?);
        } else if self.sessions.len() + kept >= self.limits.max_sessions {
            // PROVISIONAL: a read-only newcomer may take only an idle
            // read-only seat. A full newcomer takes a read-only seat first
            // (an idle one, else the one silent longest), and a full
            // session's seat only when no read-only session is open, by
            // the idle rule.
            evicted = Some(if read_only {
                self.idle_session(now, true)?
            } else {
                match self.idle_session(now, true) {
                    Some(s) => s,
                    None => match self.quietest_read_only() {
                        Some(s) => s,
                        None => self.idle_session(now, false)?,
                    },
                }
            });
        }
        if let Some(oldest) = evicted {
            // Closing it can close others too (a queue its lock release
            // overflows): they are told by `is_open`, as after any close.
            self.close(oldest, End::Device);
        }
        // Fewer sessions are open than there are ids, so this ends.
        let mut id = SessionId(self.next_session);
        while self.sessions.contains_key(&id) {
            id = SessionId(id.0.wrapping_add(1));
        }
        self.next_session = id.0.wrapping_add(1);
        if self.bad_pdu == Some(id) {
            self.bad_pdu = None;
        }
        // What an earlier session of this number left is not this one's.
        self.last_words.retain(|(s, _)| *s != id);
        self.sessions
            .insert(id, Session::new(self.limits.max_pdu_len, now, grant));
        Some(Admitted {
            session: id,
            evicted,
        })
    }

    /// The session the idle rule may evict at `now` (read-only ones only
    /// when `read_only`): without a trusted heartbeat, silent longest
    /// (lowest id on a tie), and silent at least `min_idle_evict_ms`.
    fn idle_session(&self, now: u64, read_only: bool) -> Option<SessionId> {
        self.idle_session_of(now, |session| !read_only || session.read_only())
    }

    /// The open sessions the seat limit counts under address `ip` (see
    /// `Grant::seat_address`).
    fn sessions_from(&self, ip: core::net::IpAddr) -> impl Iterator<Item = &Session> + '_ {
        self.sessions
            .values()
            .filter(move |s| s.grant.seat_address() == Some(ip))
    }

    /// The session among those `among` accepts that the idle rule may
    /// evict at `now`.
    fn idle_session_of(&self, now: u64, among: impl Fn(&Session) -> bool) -> Option<SessionId> {
        let (&oldest, session) = self
            .sessions
            .iter()
            .filter(|(_, session)| among(session))
            // A heartbeat longer than trusted shields nobody.
            .filter(|(_, session)| {
                session
                    .heartbeat_ms()
                    .is_none_or(|ms| ms > self.limits.max_trusted_keep_alive_ms)
            })
            // min_by_key keeps the first of equals: the lowest id.
            .min_by_key(|(_, session)| session.last_received())?;
        if now.saturating_sub(session.last_received()) < self.limits.min_idle_evict_ms {
            return None;
        }
        Some(oldest)
    }

    /// The read-only session silent longest (lowest id on a tie), whatever
    /// its heartbeat.
    fn quietest_read_only(&self) -> Option<SessionId> {
        self.sessions
            .iter()
            .filter(|(_, session)| session.read_only())
            .min_by_key(|(_, session)| session.last_received())
            .map(|(&s, _)| s)
    }

    /// What session `s` may do; `None` once it is closed:
    /// [`Access::ReadOnly`] for a viewer, [`Access::Full`] for any other
    /// role ([`Device::role`] tells them apart).
    pub fn access(&self, s: SessionId) -> Option<Access> {
        self.role(s).map(Access::from)
    }

    /// The role of session `s`; `None` once it is closed.
    pub fn role(&self, s: SessionId) -> Option<Role> {
        self.sessions.get(&s).map(|session| session.grant.role)
    }

    /// What session `s` was granted; `None` once it is closed.
    pub fn grant(&self, s: SessionId) -> Option<&Grant> {
        self.sessions.get(&s).map(|session| &session.grant)
    }

    /// How many read-only sessions (viewers) are open.
    pub fn read_only_sessions_open(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.read_only())
            .count()
    }

    /// Changes what open session `s` may do, from its next command on
    /// (a pairing approved, say): [`Device::set_role`] with the role of
    /// `access`. Whether the session is open.
    ///
    /// Lowering a session to [`Access::ReadOnly`] also ends what only a
    /// full session could have set: its locks are released (and their end
    /// announced), and notifications it turned off are turned on again, as
    /// when it closes. Its subscriptions stay. The bound of
    /// [`Limits::read_only_seats`] applies to newcomers only: a session
    /// lowered here is never refused or evicted for it.
    pub fn set_access(&mut self, s: SessionId, access: Access) -> bool {
        self.set_role(s, Role::from(access))
    }

    /// Changes the role of open session `s`, from its next command on.
    /// Whether the session is open. By an explicit rule, not by any order
    /// of roles: when the new role loses [`Need::Administer`](crate::Need)
    /// or [`Need::Operate`](crate::Need) that the old one met, the
    /// session's locks are released (their end announced) and notifications
    /// it turned off are turned on again, as when it closes; its
    /// subscriptions stay. (Provisional.)
    pub fn set_role(&mut self, s: SessionId, role: Role) -> bool {
        let Some(session) = self.sessions.get_mut(&s) else {
            return false;
        };
        let was = core::mem::replace(&mut session.grant.role, role);
        let loses = |need: crate::Need| was.meets(need) && !role.meets(need);
        if loses(crate::Need::Administer) || loses(crate::Need::Operate) {
            let mut events = Vec::new();
            if self.subscriptions.disabler() == Some(s) {
                if let Some(object_list) = self.subscriptions.enable() {
                    events.extend(synchronize_state(object_list));
                }
            }
            for ono in self.tree.locks_mut().release_session(s) {
                lock_changed(&self.tree, ono, OcaLockState::NoLock, &mut events);
            }
            // An update the session ran is abandoned with it.
            if let Some(fm) = self
                .objects
                .get_mut(&anyway_control_model::object_numbers::FIRMWARE_MANAGER)
                .and_then(|o| o.as_any_mut().downcast_mut::<crate::FirmwareManager>())
            {
                fm.session_closed(s);
            }
            self.deliver(&events);
        }
        true
    }

    /// Sets the hook every command from a session passes, before the lock
    /// check and before any object code runs, in place of the one set
    /// before (by default [`RoleAuthorizer`], the read-only rule).
    /// (Provisional.)
    pub fn set_authorizer(&mut self, authorizer: impl Authorizer + 'static) {
        self.authorizer = Box::new(authorizer);
    }

    /// As [`Device::set_authorizer`], keeping the one set before: `wrap`
    /// gets it and answers the one to use (one more rule asked first, say).
    /// (Provisional.)
    pub fn wrap_authorizer(
        &mut self,
        wrap: impl FnOnce(Box<dyn Authorizer>) -> Box<dyn Authorizer>,
    ) {
        let before = core::mem::replace(&mut self.authorizer, Box::new(RoleAuthorizer));
        self.authorizer = wrap(before);
    }

    /// Changes who open session `s` speaks for and its role, from its next
    /// command on (a pairing approved, a mode changed): [`Device::set_role`]
    /// and the grant's principal. `assigned`: as [`Grant::assigned`]. Its way
    /// and peer stay. Whether the session is open. (Provisional.)
    pub fn set_principal(
        &mut self,
        s: SessionId,
        principal: Principal,
        role: Role,
        assigned: bool,
    ) -> bool {
        if let Some(session) = self.sessions.get_mut(&s) {
            session.grant.principal = principal;
            session.grant.assigned = assigned;
        }
        self.set_role(s, role)
    }

    /// Ends the lock on object `ono`, whichever session holds it, and
    /// announces it; whether there was one. For the device's own code (an
    /// admin asking to break a lock left behind): AES70 itself lets only the
    /// holder unlock (AES70-1-2024 26). (Provisional.)
    pub fn release_lock(&mut self, ono: u32) -> bool {
        let released = self.tree.locks_mut().release(ono);
        if released {
            let mut events = Vec::new();
            lock_changed(&self.tree, ono, OcaLockState::NoLock, &mut events);
            self.deliver(&events);
        }
        released
    }

    /// Ends every lock, as [`Device::release_lock`] ends one. (Provisional.)
    pub fn release_locks(&mut self) {
        for ono in self.tree.locks().objects() {
            self.release_lock(ono);
        }
    }

    /// Takes bytes received on session `s`. Each whole PDU is handled in
    /// turn; bytes that do not frame, or a PDU that does not decode, close
    /// the session. Every whole PDU counts as activity on the session.
    pub fn receive(&mut self, s: SessionId, bytes: &[u8], now: u64) {
        let now = self.advance(now);
        let Some(session) = self.sessions.get_mut(&s) else {
            return;
        };
        session.framer.push(bytes);
        loop {
            let Some(session) = self.sessions.get_mut(&s) else {
                return;
            };
            match session.framer.next_pdu() {
                Ok(Some(pdu)) => {
                    session.received(now);
                    // Member changes made before this PDU are announced
                    // before its answers.
                    self.deliver(&[]);
                    if !self.sessions.contains_key(&s) {
                        return;
                    }
                    if self.handle_pdu(s, &pdu).is_err() {
                        self.close_bad_pdu(s);
                        return;
                    }
                }
                Ok(None) => return,
                Err(_) => {
                    self.close_bad_pdu(s);
                    return;
                }
            }
        }
    }

    /// Appends the bytes queued for session `s` to `out` and forgets them,
    /// after queueing, for every subscribed session, the member lists of
    /// blocks changed since they were last announced (see [`Device::add`]).
    /// That can close any session whose queue it overflows, `s` or another:
    /// check [`Device::is_open`] after it.
    pub fn transmit(&mut self, s: SessionId, out: &mut Vec<u8>) {
        self.deliver(&[]);
        if let Some(session) = self.sessions.get_mut(&s) {
            out.append(&mut session.out);
        }
    }

    /// Tells the device whether its transport sends Lightweight
    /// notifications, UDP datagrams to the address a subscription gives
    /// (AES70-3-2024 6.1, 8.4.3.1.3, 8.4.3.4.3); off by default, when
    /// Lightweight subscriptions are answered `NotImplemented`. With it on,
    /// the transport takes them with [`Device::take_datagrams`] and sends
    /// each as one datagram. Turned off, subscriptions held keep their
    /// datagrams coming until they end. (Provisional.)
    pub fn set_lightweight(&mut self, on: bool) {
        self.subscriptions.set_lightweight(on);
    }

    /// Whether Lightweight subscriptions are taken ([`Device::set_lightweight`]).
    pub fn lightweight(&self) -> bool {
        self.subscriptions.lightweight()
    }

    /// Moves the Lightweight notifications waiting, oldest first, to the
    /// end of `out`, after announcing pending member changes as
    /// [`Device::transmit`] does. Each is one whole PDU for one UDP
    /// datagram; they never pass through a session's queue. At most
    /// `Limits::max_queued_bytes` of them wait: past that, and for one
    /// longer than a datagram can carry, they are dropped and counted
    /// ([`Device::dropped_datagrams`]).
    pub fn take_datagrams(&mut self, out: &mut Vec<crate::Datagram>) {
        self.deliver(&[]);
        self.subscriptions.take_datagrams(out);
    }

    /// Lightweight notifications dropped so far, device-wide, because too
    /// many were waiting or one was too long for a datagram.
    pub fn dropped_datagrams(&self) -> u64 {
        self.subscriptions.dropped_datagrams()
    }

    /// Tells the device that a read of session `s`'s own connection, begun
    /// at `at` (the same clock as `now` in [`Device::receive`]), found
    /// nothing waiting. A host that calls it for each of its sessions at each
    /// read has silence judged as it should be: a session is closed for
    /// silence, or its locks released, only when a read begun after its
    /// deadline found nothing. A server that was slow to run, so that a
    /// controller's keep-alives wait unread in a socket, then reads before it
    /// judges, and a slow turn delays the judgement by one read but never
    /// replaces it. A host that never calls it has silence judged by the
    /// `now` of [`Device::handle_timeout`] alone, as before. (Provisional.)
    pub fn read_empty(&mut self, s: SessionId, at: u64) {
        if let Some(session) = self.sessions.get_mut(&s) {
            session.read_empty(at);
        }
    }

    /// The earliest time at which [`Device::handle_timeout`] has something
    /// to do; `None` when no session has a heartbeat.
    ///
    /// A session has one once its controller sends a keep-alive: the device
    /// then queues a keep-alive of its own after one interval with nothing
    /// queued for the session, and closes the session after three intervals
    /// with nothing received.
    ///
    /// A session holding a lock also has one: when it has been silent for
    /// `Limits::lock_silence_ms`, its locks are released.
    pub fn next_timeout(&self) -> Option<u64> {
        let heartbeats = self.sessions.values().filter_map(Session::next_due).min();
        let silences = self.lock_deadlines().map(|(_, at)| at).min();
        heartbeats.into_iter().chain(silences).min()
    }

    /// For each session holding a lock, when its silence ends its locks
    /// (`Limits::lock_silence_ms`); none when that is off or no lock is in
    /// force.
    fn lock_deadlines(&self) -> impl Iterator<Item = (SessionId, u64)> + '_ {
        let silence = self
            .limits
            .lock_silence_ms
            .filter(|_| self.tree.locks().any());
        // One pass over the locks, then a lookup per holder: not a scan of
        // every lock for every session.
        let holders = silence
            .map(|_| self.tree.locks().holders())
            .unwrap_or_default();
        holders.into_iter().filter_map(move |s| {
            let session = self.sessions.get(&s)?;
            let at = session.last_received().checked_add(silence?)?;
            Some((s, at))
        })
    }

    /// Does what is due at `now`: queues keep-alives, closes sessions
    /// that have been silent for three intervals, and releases the locks
    /// of sessions silent for `Limits::lock_silence_ms` (AES70-1-2024 26),
    /// announcing their end. A keep-alive that would take a session's queue
    /// past `Limits::max_queued_bytes` closes it.
    pub fn handle_timeout(&mut self, now: u64) {
        let now = self.advance(now);
        self.deliver(&[]);
        let silent: Vec<SessionId> = self
            .lock_deadlines()
            .filter(|&(s, at)| {
                now >= at && self.sessions.get(&s).is_some_and(|x| x.silence_shown(at))
            })
            .map(|(s, _)| s)
            .collect();
        if !silent.is_empty() {
            let mut events = Vec::new();
            for s in silent {
                for ono in self.tree.locks_mut().release_session(s) {
                    lock_changed(&self.tree, ono, OcaLockState::NoLock, &mut events);
                }
            }
            self.deliver(&events);
        }
        let limit = self.limits.max_queued_bytes;
        let mut closing = Vec::new();
        for (&s, session) in &mut self.sessions {
            match session.tick(now) {
                Due::Nothing => {}
                Due::Close => closing.push(s),
                Due::KeepAlive(k) => {
                    if session.queue(&Pdu::KeepAlive(k), limit, now).is_err() {
                        closing.push(s);
                    }
                }
            }
        }
        for s in closing {
            self.close(s, End::Device);
        }
    }

    /// How many subscriptions session `s` holds (none once it is closed).
    #[cfg(feature = "test-support")]
    pub fn subscriptions_held(&self, s: SessionId) -> usize {
        self.subscriptions.held(s)
    }

    /// Each open session and what it was granted, in session order: for a
    /// host that ties something to the session that asked for it (by its
    /// grant's peer, say) and ends it once that session is gone.
    pub fn grants(&self) -> impl Iterator<Item = (SessionId, &Grant)> + '_ {
        self.sessions
            .iter()
            .map(|(&s, session)| (s, &session.grant))
    }

    /// Session `s`'s keep-alive interval in ms as it stands now (its last
    /// KeepAlive; AES70-3-2024 8.4.3.1.2): `None` when it has set none, has
    /// turned it off (an interval of 0), or is not open. A session may change
    /// it at any time, so a host that needs a short one while something of
    /// the session's lasts reads it again ([`Context::keep_alive_ms`] is the
    /// value at one call).
    pub fn keep_alive_ms(&self, s: SessionId) -> Option<u64> {
        self.sessions.get(&s)?.heartbeat_ms()
    }

    /// Whether any session holds a subscription to any event of object
    /// `ono`, `PropertyChanged` included: a device that measures something
    /// only for whoever watches it asks this (and
    /// [`Device::notifications_on`]). One lookup.
    pub fn subscribed(&self, ono: u32) -> bool {
        self.subscriptions.any_of(ono)
    }

    /// Whether the device sends notifications: false while a controller
    /// has them turned off for everyone (OcaSubscriptionManager's
    /// `DisableNotifications`).
    pub fn notifications_on(&self) -> bool {
        self.subscriptions.disabler().is_none()
    }

    /// How many sessions are open.
    pub fn sessions_open(&self) -> usize {
        self.sessions.len()
    }

    /// Whether session `s` is open.
    pub fn is_open(&self, s: SessionId) -> bool {
        self.sessions.contains_key(&s)
    }

    /// Ends session `s`, dropping what was queued for it and its
    /// subscriptions: for the transport to call when the session's
    /// connection is gone (the controller closed it, or it failed), so
    /// nothing more can be sent on it. Its Lightweight subscriptions, which
    /// do not go by that connection, still end with an Exception
    /// notification ([`Device::take_datagrams`]).
    pub fn disconnect(&mut self, s: SessionId) {
        self.close(s, End::Peer);
    }

    /// For a session the device ended itself (evicted for a newcomer,
    /// silent past its heartbeat, sent malformed data, or its queue
    /// overflowed): appends to `out` the Exception notifications that
    /// announce the end of its Normal new-style subscriptions (AES70-3-2024
    /// 6.2.4.7; AES70-1-2024 9.2.3), as whole PDUs, and forgets them; whether
    /// there were any. The transport writes them on the session's
    /// connection, after the bytes it has already taken for it, and then
    /// closes it. Nothing for a session that is open, that
    /// [`Device::disconnect`] ended, or that held no such subscription.
    ///
    /// Each says type 1 (the device cancelled the subscription), that it
    /// may be made again, and carries no data. What was queued for the
    /// session and not yet taken is dropped, as before. At most
    /// `Limits::max_queued_bytes` wait, device-wide, for at most as many
    /// ended sessions as `Limits::max_sessions`: past either the oldest
    /// are dropped, so a transport that never asks costs nothing more.
    /// (Provisional.)
    pub fn take_last_words(&mut self, s: SessionId, out: &mut Vec<u8>) -> bool {
        let Some(i) = self.last_words.iter().position(|(id, _)| *id == s) else {
            return false;
        };
        let taken = self.last_words.remove(i);
        if self.last_words.is_empty() {
            // Nothing is held while nothing waits.
            self.last_words = VecDeque::new();
        }
        match taken {
            Some((_, mut bytes)) => {
                out.append(&mut bytes);
                true
            }
            None => false,
        }
    }

    /// Whether session `s` was the latest to be closed for malformed OCP.1
    /// data (bytes that do not frame, or a PDU that does not decode), once:
    /// it forgets the answer when it gives it. Ask right after
    /// [`Device::receive`]; the transport layer can then say why it closed (a
    /// WebSocket closes with 1007, AES70-3-2024 8.4.3.4.4). `false` for a
    /// session that is open or was closed otherwise.
    pub fn take_bad_pdu(&mut self, s: SessionId) -> bool {
        if self.bad_pdu == Some(s) {
            self.bad_pdu = None;
            true
        } else {
            false
        }
    }

    /// Ends session `s` as `receive` does for malformed data.
    fn close_bad_pdu(&mut self, s: SessionId) {
        if self.sessions.contains_key(&s) {
            self.bad_pdu = Some(s);
        }
        self.close(s, End::Device);
    }

    /// Records an object; the caller has checked the number and parent.
    /// Every object starts lockable: the model says all concrete managers
    /// are, and A2 B.3.1 lets only read-only objects answer False.
    fn place(&mut self, ono: u32, role: &str, parent: Option<u32>, object: Box<dyn Object>) {
        self.tree
            .insert(ono, object.class(), cut_text(role.to_string()), parent);
        self.objects.insert(ono, object);
    }

    /// Marks block `block`'s member list to be announced, when a session
    /// wants to know; nothing is kept or built otherwise.
    fn announce_members(&mut self, block: u32) {
        if self
            .subscriptions
            .wants_change(block, anyway_control_model::oca_block::PROP_ACTION_OBJECTS)
        {
            self.stale_members.insert(block);
        }
    }

    /// The member list changes of the blocks marked by
    /// [`Device::announce_members`], in block number order, each the list as
    /// it is now (see [`crate::block::members_changed`]); the marks are
    /// cleared.
    fn member_events(&mut self) -> Vec<RaisedEvent> {
        let mut events = Vec::new();
        for block in core::mem::take(&mut self.stale_members) {
            let mut cx = Context::new(
                block,
                None,
                &self.tree,
                &mut events,
                Some(&mut self.subscriptions),
            );
            crate::block::members_changed(&mut cx);
            let dropped = cx.dropped_events();
            self.count_dropped(dropped);
        }
        events
    }

    /// The empty role is the root block's alone (AES70-1-2024 8.3.1).
    fn check_role(role: &str) -> Result<(), AddError> {
        if role.is_empty() {
            Err(AddError::EmptyRole)
        } else {
            Ok(())
        }
    }

    /// AES70-1-2024 8.3.1: roles are unique within a block. The role is
    /// compared as it would be stored (cut to the text limit).
    fn check_unique_role(&self, block: u32, role: &str) -> Result<(), AddError> {
        if !self.limits.unique_roles {
            return Ok(());
        }
        let role = cut_text(role.to_string());
        let taken = self
            .tree
            .children(block)
            .iter()
            .any(|&m| self.tree.role(m) == Some(role.as_str()));
        if taken {
            Err(AddError::RoleInUse)
        } else {
            Ok(())
        }
    }

    /// AES70-1-2024 6.2.2.5: the object's class ID keeps the Lineage Key
    /// rules.
    fn check_class<T: Object>(object: &T) -> Result<(), AddError> {
        object
            .class()
            .check_class_id()
            .map_err(AddError::BadClassId)
    }

    fn check_parent(&self, parent: Handle<Block>) -> Result<(), AddError> {
        let class = self
            .tree
            .class(parent.ono())
            .ok_or(AddError::UnknownParent)?;
        if !class.is_a(&anyway_control_model::OCA_BLOCK) {
            return Err(AddError::NotABlock);
        }
        Ok(())
    }

    /// Ends session `s` and frees what it held: its queue, its
    /// subscriptions and its locks. The end of each lock is announced; a
    /// session that announcement would take past `Limits::max_queued_bytes`
    /// is closed in turn. The end of each new-style subscription is
    /// announced with an Exception notification where one can still be
    /// delivered (see [`Device::take_last_words`]).
    fn close(&mut self, s: SessionId, end: End) {
        let mut closing = alloc::vec![(s, end)];
        while let Some((s, end)) = closing.pop() {
            let was_open = self.sessions.remove(&s).is_some();
            let was_disabler = self.subscriptions.disabler() == Some(s);
            let last_words = self.subscriptions.remove_session(
                s,
                was_open && end == End::Device,
                self.limits.max_queued_bytes,
            );
            self.keep_last_words(s, last_words);
            let mut events = Vec::new();
            if was_disabler {
                // Its notifications-off ends with it, as ReEnableNotifications
                // would end it.
                if let Some(object_list) = self.subscriptions.enable() {
                    events.extend(synchronize_state(object_list));
                }
            }
            for ono in self.tree.locks_mut().release_session(s) {
                lock_changed(&self.tree, ono, OcaLockState::NoLock, &mut events);
            }
            // An update the session ran is abandoned with it.
            if let Some(fm) = self
                .objects
                .get_mut(&anyway_control_model::object_numbers::FIRMWARE_MANAGER)
                .and_then(|o| o.as_any_mut().downcast_mut::<crate::FirmwareManager>())
            {
                fm.session_closed(s);
            }
            // A queue the announcements overflow is the device's to close.
            closing.extend(
                self.queue_events(&events)
                    .into_iter()
                    .map(|s| (s, End::Device)),
            );
        }
    }

    /// Keeps `bytes`, the last words of ended session `s`, for
    /// [`Device::take_last_words`], within its bounds.
    fn keep_last_words(&mut self, s: SessionId, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.last_words.retain(|(id, _)| *id != s);
        self.last_words.push_back((s, bytes));
        let mut held: usize = self.last_words.iter().map(|(_, b)| b.len()).sum();
        while self.last_words.len() > self.limits.max_sessions
            || held > self.limits.max_queued_bytes
        {
            match self.last_words.pop_front() {
                Some((_, dropped)) => held = held.saturating_sub(dropped.len()),
                None => break,
            }
        }
    }

    /// Takes the caller's time; one earlier than the latest given counts as
    /// the latest (no time passed).
    fn advance(&mut self, now: u64) -> u64 {
        self.clock = self.clock.max(now);
        self.clock
    }

    fn count_dropped(&mut self, dropped: u32) {
        self.dropped_events = self.dropped_events.saturating_add(u64::from(dropped));
    }

    /// Queues notifications of the pending member list changes, then of
    /// `events`, for their subscribers; a session whose queue they would
    /// take past `Limits::max_queued_bytes` is closed.
    fn deliver(&mut self, events: &[RaisedEvent]) {
        for s in self.queue_events(events) {
            self.close(s, End::Device);
        }
    }

    /// Queues notifications as [`Device::deliver`] does, the pending member
    /// list changes first; the sessions to close, left open.
    fn queue_events(&mut self, events: &[RaisedEvent]) -> Vec<SessionId> {
        let mut members = self.member_events();
        let events = if members.is_empty() {
            events
        } else {
            members.extend_from_slice(events);
            &members
        };
        if events.is_empty() {
            return Vec::new();
        }
        let (full, dropped) = self.subscriptions.deliver(
            events,
            &mut self.sessions,
            self.tree.locks(),
            self.limits.max_queued_bytes,
            self.clock,
        );
        self.count_dropped(dropped);
        full
    }

    /// Handles one whole PDU from session `s`; `Err` when it does not decode.
    fn handle_pdu(&mut self, s: SessionId, bytes: &[u8]) -> Result<(), ()> {
        // A type the protocol does not define is ignored (Provisional).
        if bytes.get(7).is_some_and(|&kind| kind > 5) {
            return Ok(());
        }
        let decoded = decode_pdu(bytes).map_err(|_| ())?;
        match decoded.pdu {
            Pdu::Commands {
                response_required,
                messages,
            } => self.run_commands(s, response_required, &messages),
            Pdu::KeepAlive(k) => {
                // An interval of zero has no meaning in AES70-3-2024; the
                // session is left without a heartbeat (Provisional).
                let heartbeat = match k {
                    KeepAlive::Seconds(0) | KeepAlive::Millis(0) => None,
                    k => Some(k),
                };
                if let Some(session) = self.sessions.get_mut(&s) {
                    session.set_heartbeat(heartbeat);
                }
            }
            // Responses and notifications from a controller are ignored
            // (Provisional), as a kind of PDU a later version adds is.
            _ => {}
        }
        Ok(())
    }

    /// Executes `commands` in order; when a response is required, queues
    /// one response PDU answering all of them. Should that PDU, with what is
    /// already queued for the session, pass `Limits::max_queued_bytes`, the
    /// remaining commands are not executed and the session is closed. Events
    /// raised are delivered after the responses are queued, and before the
    /// session is closed, so that the end of its locks is announced last.
    ///
    /// Should the events raised and not yet delivered pass
    /// `Limits::max_queued_bytes` (counting their data and their own size),
    /// they are delivered early: the responses so far are queued as a
    /// response PDU of their own, then the events, and the rest of the PDU
    /// runs on, answered in a later response PDU. An early delivery that
    /// closes the session stops the PDU.
    fn run_commands(&mut self, s: SessionId, response_required: bool, commands: &[Command<'_>]) {
        let limit = self.limits.max_queued_bytes;
        let mut events = Vec::new();
        // The bytes held by `events`.
        let mut pending: usize = 0;
        let mut answers: Vec<Answer> = Vec::new();
        let mut flushed = false;
        // The size the response PDU would have, against the room left.
        let mut room = self.room(s);
        let mut total = MIN_PDU_LEN;
        for c in commands {
            let raised = events.len();
            let mut out = Vec::new();
            let mut reason = None;
            let result = self.execute(s, c, &mut events, &mut out, &mut reason);
            if let (Err(status), Some(session)) = (&result, self.sessions.get_mut(&s)) {
                session.refused = Some(crate::RefusedCommand {
                    target: c.target,
                    method: c.method,
                    status: *status,
                    reason,
                });
            }
            pending = events
                .get(raised..)
                .unwrap_or_default()
                .iter()
                .fold(pending, |n, e| n.saturating_add(event_bytes(e)));
            if response_required {
                let answer = match result {
                    Ok(count) => (c.handle, OcaStatus::OK, count, out),
                    Err(status) => (c.handle, status, 0, Vec::new()),
                };
                total = total.saturating_add(RESPONSE_FIXED.saturating_add(answer.3.len()));
                if total > room {
                    // The responses would not fit: the events still go out,
                    // then the session is closed.
                    drop(answers);
                    self.deliver(&events);
                    self.close(s, End::Device);
                    return;
                }
                answers.push(answer);
            }
            if pending > limit {
                let answered = response_required.then_some(answers.as_slice());
                if !self.settle(s, answered, &mut events) {
                    return;
                }
                answers.clear();
                flushed = true;
                pending = 0;
                room = self.room(s);
                total = MIN_PDU_LEN;
            }
        }
        // After an early delivery, a PDU whose last command was answered
        // then has no response PDU left to queue.
        let answered =
            (response_required && !(flushed && answers.is_empty())).then_some(answers.as_slice());
        self.settle(s, answered, &mut events);
    }

    /// How many more bytes may be queued for session `s`; 0 when it is
    /// closed.
    fn room(&self, s: SessionId) -> usize {
        self.sessions
            .get(&s)
            .map_or(0, |session| session.room(self.limits.max_queued_bytes))
    }

    /// Queues `answers`, when given, as one response PDU for session `s`,
    /// then delivers `events` (leaving it empty); a response PDU that does
    /// not fit closes the session once the events are delivered. Whether
    /// session `s` is still open.
    fn settle(
        &mut self,
        s: SessionId,
        answers: Option<&[Answer]>,
        events: &mut Vec<RaisedEvent>,
    ) -> bool {
        let fits = match answers {
            Some(answers) => self.queue_responses(s, answers),
            None => true,
        };
        let raised = core::mem::take(events);
        self.deliver(&raised);
        if !fits {
            self.close(s, End::Device);
        }
        self.sessions.contains_key(&s)
    }

    /// Queues one response PDU for session `s`. Should it not encode, every
    /// command is answered `DeviceError` instead; `false` when that does not
    /// encode or fit either, and the session is to be closed.
    fn queue_responses(&mut self, s: SessionId, answers: &[Answer]) -> bool {
        let limit = self.limits.max_queued_bytes;
        let Some(session) = self.sessions.get_mut(&s) else {
            return true;
        };
        let responses = answers
            .iter()
            .map(|(handle, status, count, params)| Response {
                handle: *handle,
                status: *status as u8,
                param_count: *count,
                params,
            })
            .collect();
        let now = self.clock;
        let queued = match session.queue(&Pdu::Responses(responses), limit, now) {
            Err(QueueError::Encode) => {
                session.queue(&Pdu::Responses(failed_answers(answers)), limit, now)
            }
            other => other,
        };
        queued.is_ok()
    }

    /// Executes one command from session `s`: `Ok(n)` with `n` output
    /// parameters written to `out`, or the failure status, and the object's
    /// `reason` for it.
    fn execute(
        &mut self,
        s: SessionId,
        c: &Command<'_>,
        events: &mut Vec<RaisedEvent>,
        out: &mut Vec<u8>,
        reason: &mut Option<Vec<u8>>,
    ) -> Result<u8, OcaStatus> {
        let class = self.tree.class(c.target).ok_or(OcaStatus::BadONo)?;
        // The authorizer first (deny by default), so that a refused session
        // learns nothing from Locked and no object code runs for it.
        let grant = &self
            .sessions
            .get(&s)
            .ok_or(OcaStatus::PermissionDenied)?
            .grant;
        let need = self
            .objects
            .get(&c.target)
            .map_or(crate::Need::Administer, |o| o.method_access(c.method));
        let req = AuthzRequest {
            session: s,
            grant,
            ono: c.target,
            class,
            method: c.method,
            need,
        };
        let decision = self.authorizer.decide(&req);
        self.authorizer.observe(&req, &decision);
        if let Decision::Deny(refusal) = decision {
            return Err(refusal.status());
        }
        self.tree.locks().check(c.target, class, s, c.method)?;
        if c.method.level == 1 {
            return self.root_method(s, c, events, out);
        }
        let object = self.objects.get_mut(&c.target).ok_or(OcaStatus::BadONo)?;
        let session = self.sessions.get(&s).ok_or(OcaStatus::PermissionDenied)?;
        let mut cx = Context::new(
            c.target,
            Some(s),
            &self.tree,
            events,
            Some(&mut self.subscriptions),
        )
        .with_grant(&session.grant)
        .with_keep_alive(session.heartbeat_ms())
        .with_refused(session.refused.as_ref());
        let result = object.dispatch(&mut cx, c.method, c.param_count, c.params, out);
        if result.is_err() {
            *reason = object.reason();
        }
        let dropped = cx.dropped_events();
        self.count_dropped(dropped);
        result
    }

    /// Answers an `OcaRoot` (level 1) method from session `s` from the
    /// tree, which holds the locks. None of them takes inputs; the parameter
    /// rules are those of the generated dispatch.
    fn root_method(
        &mut self,
        s: SessionId,
        c: &Command<'_>,
        events: &mut Vec<RaisedEvent>,
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus> {
        const KNOWN: [MethodId; 7] = [
            oca_root::GET_CLASS_IDENTIFICATION,
            oca_root::GET_LOCKABLE,
            oca_root::SET_LOCK_NO_READ_WRITE,
            oca_root::UNLOCK,
            oca_root::GET_ROLE,
            oca_root::SET_LOCK_NO_WRITE,
            oca_root::GET_LOCK_STATE,
        ];
        if !KNOWN.contains(&c.method) {
            return Err(OcaStatus::BadMethod);
        }
        let r = inputs(c.param_count, c.params, 0)?;
        inputs_end(&r, c.param_count, 0)?;
        let ono = c.target;
        let class = self.tree.class(ono).ok_or(OcaStatus::BadONo)?;
        match c.method {
            oca_root::GET_CLASS_IDENTIFICATION => outputs(out, 1, |o| {
                OcaClassIdentification {
                    class_id: OcaClassID::from(class.class_id),
                    class_version: class.version,
                }
                .encode(o)
            }),
            oca_root::GET_LOCKABLE => {
                let lockable = self.tree.lockable(ono).unwrap_or(false);
                outputs(out, 1, |o| lockable.encode(o))
            }
            oca_root::GET_ROLE => {
                let role = String::from(self.tree.role(ono).unwrap_or_default());
                outputs(out, 1, |o| role.encode(o))
            }
            oca_root::GET_LOCK_STATE => {
                let (state, _) = self.tree.lock(ono);
                outputs(out, 1, |o| state.encode(o))
            }
            // 1.3, 1.4, 1.6.
            _ => lock_method(&mut self.tree, ono, s, c.method, events).map(|()| 0),
        }
    }
}

/// Every command of `answers` answered `DeviceError`, with no outputs.
fn failed_answers(answers: &[Answer]) -> Vec<Response<'static>> {
    answers
        .iter()
        .map(|(handle, ..)| Response {
            handle: *handle,
            status: OcaStatus::DeviceError as u8,
            param_count: 0,
            params: &[],
        })
        .collect()
}

/// The `SynchronizeState` event of the subscription manager for
/// `object_list`, as `ReEnableNotifications` raises it; `None` when it does
/// not encode.
fn synchronize_state(object_list: Vec<u32>) -> Option<RaisedEvent> {
    let data = anyway_control_ocp1::to_bytes(&anyway_control_model::OcaObjectListEventData {
        object_list,
    })
    .ok()?;
    Some(RaisedEvent {
        emitter: object_numbers::SUBSCRIPTION_MANAGER,
        event: anyway_control_model::oca_subscription_manager::EVENT_SYNCHRONIZE_STATE,
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds to a block no session watches mark nothing to announce.
    #[test]
    fn unwatched_adds_keep_nothing() {
        let mut dev = Device::new(DeviceInfo::default(), Limits::default());
        let root = dev.root();
        for i in 0..1000 {
            dev.add(root, &alloc::format!("m{i}"), Block::new())
                .unwrap();
        }
        assert!(dev.stale_members.is_empty());
    }
}
