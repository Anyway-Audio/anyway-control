// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The rules of one device: its mode, its approved peers, its lock, the
//! sessions it serves and what each may do now.

use super::book::{Book, DeviceLock, Mode, Role as Stored, Roles, Terms};
use super::object::{AnywaySecurity, SECURITY_ONO, SECURITY_ROLE};
use super::trust::{
    Address, ApproveError, Approver, BookError, By, Challenge, Channel, Code, Decision, DeviceKey,
    Fingerprint, Hello, Invite, InviteId, Outcome, PairingError, Peer, Purpose, Request, RequestId,
    Reveal, Rotation, MAX_CHAIN,
};
use super::{rng, Folder, Identity};
use anyway_control_device::model::{
    oca_root, oca_subscription_manager, OCA_MANAGER, OCA_SUBSCRIPTION_MANAGER, ROOT_BLOCK_ONO,
};
use anyway_control_device::{
    Authorizer, AuthzRequest, Decision as Verdict, Device, Grant, Handle, Need, Principal,
    PrincipalKind, Refusal, Role, SessionId, Via,
};
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Waker;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Key changes one session may show, at most: a controller has one chain, and
/// shows it once.
const MAX_KEY_CHANGES: u8 = 4;

/// How often a controller's new address is by itself a reason to write the
/// store, at most: storage wears.
const SAVE_SEEN_EVERY: Duration = Duration::from_secs(600);

/// Events kept for the host between two turns of the server.
const MAX_EVENTS: usize = 256;

/// Where a device keeps its key and its store of approved peers
/// ([`Folder`] is one). Called in the server's task, or in the caller's
/// for a change the host makes; a change is made only once it is saved.
pub trait Keeper: Send {
    /// Replaces the store with `json`, whole or not at all.
    fn save_book(&mut self, json: &str) -> io::Result<()>;
    /// Replaces the device's key and the chain of its key changes.
    fn save_key(&mut self, key: &DeviceKey, rotations: &[Rotation]) -> io::Result<()>;
}

/// Keeps nothing: everything is forgotten when the program ends. For
/// tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct Memory;

impl Keeper for Memory {
    fn save_book(&mut self, _json: &str) -> io::Result<()> {
        Ok(())
    }
    fn save_key(&mut self, _key: &DeviceKey, _rotations: &[Rotation]) -> io::Result<()> {
        Ok(())
    }
}

/// Why a change was not made. Nothing changed.
#[derive(Debug)]
#[non_exhaustive]
pub enum ChangeError {
    /// It would leave nobody who may change the device back: no approved
    /// admin, and this machine cannot reach it as an admin. Approve an
    /// admin first.
    LastWayIn,
    /// There is no such peer.
    Unknown,
    /// The digits approved nothing.
    Code(ApproveError),
    /// The store refused it.
    Book(BookError),
    /// It could not be saved.
    Save(io::Error),
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChangeError::LastWayIn => {
                f.write_str("this would lock everyone out: approve an admin first")
            }
            ChangeError::Unknown => f.write_str("no such approved peer"),
            ChangeError::Code(e) => e.fmt(f),
            ChangeError::Book(e) => e.fmt(f),
            ChangeError::Save(e) => write!(f, "not saved, so not changed: {e}"),
        }
    }
}

impl std::error::Error for ChangeError {}

/// Something to write in the device's history or show its owner. Who did it
/// is a [`By`], whose `Display` never lets a peer's name pass for this
/// machine.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// A controller asks to be approved. `was_removed`: its key was
    /// approved once and then removed.
    Asked { request: Request, was_removed: bool },
    /// Digits were typed that no request has. `paused`: too many, and
    /// pairing pauses.
    WrongCode { by: By, paused: bool },
    /// A controller was approved.
    Approved { peer: Peer<Terms>, by: By },
    /// A controller was removed; its sessions are closed.
    Removed { peer: Peer<Terms>, by: By },
    /// A controller's role was changed.
    RoleChanged { peer: Peer<Terms>, by: By },
    /// A controller changed its key.
    PeerRotated { peer: Peer<Terms> },
    /// The mode was changed, on this machine.
    ModeChanged(Mode),
    /// The device lock was set (true) or taken off.
    Lock { on: bool, by: By },
    /// The device has a new key.
    KeyChanged(Fingerprint),
}

/// What the host has events told to.
type Tell = Arc<dyn Fn(&Event) + Send + Sync>;

/// What the server knows of a session.
pub(crate) struct Facts {
    /// What it would be granted without secure control.
    pub(crate) base: Grant,
    /// The keys and exporter, over the secure transport.
    pub(crate) channel: Option<Channel>,
    /// It comes from this machine, or the host vouched for it: its base
    /// grant holds in every mode.
    pub(crate) trusted: bool,
}

struct Open {
    facts: Facts,
    /// Its request was approved in this session.
    approved: bool,
    /// Its peer was removed: it is to be closed.
    ended: bool,
    /// Key changes it has shown.
    key_changes: u8,
}

struct State {
    key: DeviceKey,
    rotations: Vec<Rotation>,
    tls: Arc<rustls::ServerConfig>,
    name: String,
    book: Book,
    approver: Approver,
    keeper: Box<dyn Keeper>,
    trust_this_machine: bool,
    /// This machine can reach a listener, as an admin.
    reached_here: bool,
    /// Its object, once a server serves it.
    object: Option<Handle<AnywaySecurity>>,
    port: u16,
    sessions: BTreeMap<SessionId, Open>,
    /// When an address alone was last a reason to save.
    seen_saved: Option<Instant>,
    locks_to_break: Vec<u32>,
    break_every_lock: bool,
    events: Vec<Event>,
    tell: Option<Tell>,
    waker: Option<Waker>,
}

struct Shared {
    state: Mutex<State>,
    /// Something changed that the server has not acted on.
    dirty: AtomicBool,
    started: Instant,
    fault: Option<&'static str>,
}

/// What [`Server::secured`](crate::device::Server::secured)
/// takes: a [`Security`], or the answer of [`Security::open_folder`] as it
/// is, so that a store that did not open stops the server and is not passed
/// over.
pub struct Opened(pub(crate) io::Result<Security>);

impl From<Security> for Opened {
    fn from(security: Security) -> Opened {
        Opened(Ok(security))
    }
}

impl From<io::Result<Security>> for Opened {
    fn from(security: io::Result<Security>) -> Opened {
        Opened(security)
    }
}

/// A device's secure control: hand it to
/// [`Server::secured`](crate::device::Server::secured) and
/// keep a clone for the host's own commands. Its methods are the device's
/// own machine speaking: call them only for someone who has an account on
/// it (a local command, a settings window), never for a request that came
/// over the network.
#[derive(Clone)]
pub struct Security(Arc<Shared>);

impl fmt::Debug for Security {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.state();
        f.debug_struct("Security")
            .field("mode", &s.book.settings.mode)
            .field("key", &s.key)
            .field("peers", &s.book.peers().len())
            .finish_non_exhaustive()
    }
}

/// Seconds since 1970 by the system's clock: to show, never to decide.
fn today() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn role_of(r: Stored) -> Role {
    match r {
        Stored::Operator => Role::Operator,
        Stored::Admin => Role::Admin,
        // A role not known here gives the least.
        _ => Role::Viewer,
    }
}

impl State {
    fn way_in(&self, book: &Book) -> bool {
        book.settings.mode == Mode::Open
            || (self.trust_this_machine && self.reached_here)
            || book.has_admin()
    }

    /// Makes `book` the store: checked for a way in, saved, then in force.
    fn commit(&mut self, book: Book) -> Result<(), ChangeError> {
        // A device that already has no way in may still change (a peer
        // removed from a device that came up so).
        if !self.way_in(&book) && self.way_in(&self.book) {
            return Err(ChangeError::LastWayIn);
        }
        let text = book.to_json().map_err(ChangeError::Book)?;
        self.keeper.save_book(&text).map_err(ChangeError::Save)?;
        self.book = book;
        Ok(())
    }

    /// Remembers where an approved controller's session comes from, over a
    /// restart too: its address is written with the store, but by itself no
    /// more than once in [`SAVE_SEEN_EVERY`], and nothing hangs on whether
    /// that worked.
    fn saw(&mut self, key: &Fingerprint) {
        let from = self.sessions.values().find_map(|o| {
            let ours = o.facts.channel.as_ref().is_some_and(|c| c.peer == *key);
            o.facts.base.peer.filter(|_| ours)
        });
        let (Some(from), Some(_)) = (from, self.book.role(key)) else {
            return;
        };
        let news = self.book.saw(key, from.ip().to_canonical());
        let due = |at: Instant| at.elapsed() >= SAVE_SEEN_EVERY;
        if news && self.seen_saved.is_none_or(due) {
            self.seen_saved = Some(Instant::now());
            if let Ok(text) = self.book.to_json() {
                let _ = self.keeper.save_book(&text);
            }
        }
    }

    fn event(&mut self, event: Event) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(event);
        }
    }

    /// What a session may do now, and who it is; `None`: it may not stay.
    /// Last, [`Grant::assigned`]: an approved peer's, once strangers have
    /// less than it; while everyone is an admin, an approved admin's only.
    fn grant(&self, facts: &Facts) -> Option<(Principal, Role, bool)> {
        let mut principal = facts.base.principal.clone();
        let Some(channel) = &facts.channel else {
            return match self.book.settings.mode {
                _ if facts.trusted => Some((principal, facts.base.role, facts.base.assigned)),
                Mode::Open => Some((principal, facts.base.role, facts.base.assigned)),
                Mode::Secure => Some((principal, facts.base.role.min(Role::Viewer), false)),
                // Strict, and any mode not known here.
                _ => None,
            };
        };
        principal.id = Some(channel.peer.0);
        let role = self.book.role(&channel.peer).map(role_of);
        if let Some(peer) = role.and(self.book.get(&channel.peer)) {
            principal.kind = PrincipalKind::Paired;
            principal.name = Some(peer.name.clone());
        }
        let assigned = match self.book.settings.mode {
            Mode::Open => role == Some(Role::Admin),
            _ => role.is_some(),
        };
        let role = match (self.book.settings.mode, role) {
            (Mode::Open, _) => facts.base.role,
            (_, Some(role)) => role,
            (_, None) if facts.trusted => facts.base.role,
            // In the strict mode the authorizer leaves it only the pairing.
            (_, None) => facts.base.role.min(Role::Viewer),
        };
        Some((principal, role, assigned))
    }

    /// Whether a session proved the key of an approved admin.
    fn is_approved_admin(&self, session: SessionId) -> bool {
        self.sessions.get(&session).is_some_and(|s| {
            let key = s.facts.channel.as_ref().map(|c| &c.peer);
            key.and_then(|k| self.book.role(k)) == Some(Stored::Admin)
        })
    }

    /// Whether a session may say who is approved, in any mode: this
    /// machine's (or one the host vouched for), or an approved admin's.
    fn speaks_for_the_owner(&self, session: SessionId) -> bool {
        self.sessions.get(&session).is_some_and(|s| {
            let key = s.facts.channel.as_ref().map(|c| &c.peer);
            match key.and_then(|k| self.book.role(k)) {
                Some(role) => role == Stored::Admin,
                None => s.facts.trusted,
            }
        })
    }

    /// Whether a stranger over the secure transport is kept from
    /// everything but asking to pair.
    fn only_pairing(&self, session: SessionId) -> bool {
        self.book.settings.mode == Mode::SecureStrict
            && self.sessions.get(&session).is_none_or(|s| {
                !s.facts.trusted
                    && !s
                        .facts
                        .channel
                        .as_ref()
                        .is_some_and(|c| self.book.role(&c.peer).is_some())
            })
    }
}

/// Why a key change was not followed. Not told in more detail: anyone may
/// ask.
pub(super) enum FollowError {
    /// It does not lead from an approved key here, or was not saved.
    Refused,
    /// This session has shown too many.
    TooMany,
}

/// Whether a command acts on every other controller at once: silencing the
/// device's notifications, or locking the root block or a manager (a lock on
/// the device manager locks the whole device, AES70-1-2024 26 rule 10).
fn acts_on_everyone(req: &AuthzRequest<'_>) -> bool {
    let locks = [
        oca_root::SET_LOCK_NO_WRITE,
        oca_root::SET_LOCK_NO_READ_WRITE,
    ];
    (locks.contains(&req.method) && (req.ono == ROOT_BLOCK_ONO || req.class.is_a(&OCA_MANAGER)))
        || (req.method == oca_subscription_manager::DISABLE_NOTIFICATIONS
            && req.class.is_a(&OCA_SUBSCRIPTION_MANAGER))
}

/// The rule asked before the device's own: strangers in the strict mode,
/// who may say who is approved, and the device lock.
struct Rule {
    security: Security,
    before: Box<dyn Authorizer>,
}

impl Authorizer for Rule {
    fn decide(&self, req: &AuthzRequest<'_>) -> Verdict {
        let (locked, only_pairing, owner, approved_admin) = {
            let s = self.security.state();
            (
                s.book.settings.lock.is_some(),
                s.only_pairing(req.session),
                s.speaks_for_the_owner(req.session),
                s.is_approved_admin(req.session),
            )
        };
        let asks = req.ono == SECURITY_ONO;
        if (only_pairing && !(asks && req.need == Need::Read))
            // In the open mode everyone is an admin of the device, but not
            // of this: a stranger would approve its own key, and be there
            // after the owner secures the device.
            || (asks && req.need != Need::Read && !owner)
            // Never for the label `Local`: loopback is where a session
            // comes from, not a person's approval.
            || (acts_on_everyone(req) && !approved_admin)
        {
            return Verdict::Deny(Refusal::PermissionDenied);
        }
        // The role first: a stranger is told it may not, not that the
        // device is locked.
        match self.before.decide(req) {
            Verdict::Allow
                if locked && req.need == Need::Operate && req.grant.role != Role::Admin =>
            {
                Verdict::Deny(Refusal::Locked)
            }
            verdict => verdict,
        }
    }

    fn observe(&self, req: &AuthzRequest<'_>, decision: &Verdict) {
        self.before.observe(req, decision);
    }
}

impl Security {
    /// A device's secure control from its key, the chain of its key
    /// changes, its store and where they are kept. `name` is the device's,
    /// shown to a controller that pairs.
    pub fn new(
        name: &str,
        key: DeviceKey,
        rotations: Vec<Rotation>,
        book: Book,
        keeper: impl Keeper + 'static,
    ) -> io::Result<Security> {
        Security::build(name, key, rotations, book, Box::new(keeper), None)
    }

    fn build(
        name: &str,
        key: DeviceKey,
        rotations: Vec<Rotation>,
        book: Book,
        keeper: Box<dyn Keeper>,
        fault: Option<&'static str>,
    ) -> io::Result<Security> {
        let tls = Identity::new(&key)?.server()?;
        Ok(Security(Arc::new(Shared {
            state: Mutex::new(State {
                key,
                rotations,
                tls,
                name: name.into(),
                book,
                approver: Approver::new(),
                keeper,
                trust_this_machine: true,
                reached_here: false,
                object: None,
                port: 0,
                sessions: BTreeMap::new(),
                seen_saved: None,
                locks_to_break: Vec::new(),
                break_every_lock: false,
                events: Vec::new(),
                tell: None,
                waker: None,
            }),
            dirty: AtomicBool::new(false),
            started: Instant::now(),
            fault,
        })))
    }

    /// A device's secure control kept in the folder at `path`: a new folder
    /// gets a key and an open store ([`Mode::Open`]). A store that does not
    /// read is never taken as open ([`Security::fault`]); a key that does
    /// not read, a folder that is not this account's alone to write, or a
    /// file others can read is an error. **Do not serve without it then**:
    /// that would be a device open to everyone. Pass the answer, the error
    /// too, to [`Server::secured`](crate::device::Server::secured),
    /// which refuses to start.
    #[must_use = "a server without it is open to everyone: pass it to Server::secured, the error too"]
    pub fn open_folder(name: &str, path: impl Into<PathBuf>) -> io::Result<Security> {
        let mut folder = Folder::new(path)?;
        let l = folder.load()?;
        Security::build(name, l.key, l.rotations, l.book, Box::new(folder), l.fault)
    }

    /// Whether a loopback session is this machine's owner's (the default).
    /// Say false where strangers reach the device through this machine: a
    /// reverse proxy, a container's port forward, a computer many people
    /// log in to. Then only an approved admin, or the host's own commands,
    /// may change a secured device.
    pub fn trust_this_machine(self, yes: bool) -> Security {
        self.state().trust_this_machine = yes;
        self
    }

    /// Has `tell` called for each [`Event`], in the server's task: it must
    /// return quickly.
    pub fn on_event(self, tell: impl Fn(&Event) + Send + Sync + 'static) -> Security {
        self.state().tell = Some(Arc::new(tell));
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // A panic while it was held came from the host's Keeper: every
        // change is made after it is saved, so what is there is whole.
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> u64 {
        u64::try_from(self.0.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Has the server act on what changed.
    fn changed(&self, mut state: MutexGuard<'_, State>) {
        self.0.dirty.store(true, Ordering::Release);
        let waker = state.waker.take();
        drop(state);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// What was wrong with what was kept, when something was: show it to
    /// the owner.
    pub fn fault(&self) -> Option<&'static str> {
        self.0.fault
    }

    /// The device's key, by its fingerprint.
    pub fn fingerprint(&self) -> Fingerprint {
        self.state().key.fingerprint()
    }

    /// Who may change the device.
    pub fn mode(&self) -> Mode {
        self.state().book.settings.mode
    }

    /// Whether someone may change the device back: always while open; else
    /// an approved admin, or this machine by a loopback session.
    pub fn has_way_in(&self) -> bool {
        let s = self.state();
        s.way_in(&s.book)
    }

    /// Changes who may change the device, at once and for good; sessions
    /// open now are held to it too. Refused when it would lock everyone out
    /// ([`ChangeError::LastWayIn`]). There is no way to do this over the
    /// network, not even for an admin.
    pub fn set_mode(&self, mode: Mode) -> Result<(), ChangeError> {
        let mut s = self.state();
        if s.book.settings.mode == mode {
            return Ok(());
        }
        let mut book = s.book.clone();
        book.settings.mode = mode;
        s.commit(book)?;
        s.event(Event::ModeChanged(mode));
        self.changed(s);
        Ok(())
    }

    /// The way back for an owner who is locked out: [`Mode::Open`] and no
    /// device lock, the approved peers kept, and every AES70 lock broken.
    /// For a local command only.
    pub fn recover(&self) -> Result<(), ChangeError> {
        self.break_locks();
        self.set_device_lock_by(By::ThisMachine, false)?;
        self.set_mode(Mode::Open)
    }

    /// The device lock, when on.
    pub fn device_lock(&self) -> Option<DeviceLock> {
        self.state().book.settings.lock.clone()
    }

    /// Sets or takes off the device lock: while on, operators change
    /// nothing; admins still can.
    pub fn set_device_lock(&self, on: bool) -> Result<(), ChangeError> {
        self.set_device_lock_by(By::ThisMachine, on)
    }

    pub(super) fn set_device_lock_by(&self, by: By, on: bool) -> Result<(), ChangeError> {
        let mut s = self.state();
        if s.book.settings.lock.is_some() == on {
            return Ok(());
        }
        let mut book = s.book.clone();
        book.settings.lock = on.then(|| DeviceLock::new(by.clone(), today()));
        s.commit(book)?;
        s.event(Event::Lock { on, by });
        self.changed(s);
        Ok(())
    }

    /// Opens a pairing line (to paste or show as a QR code) for a
    /// controller of this device at `addresses` (the secure listener's),
    /// for `life_ms` at most and one pairing. `None` when the addresses do
    /// not fit ([`trust::MAX_ADDRESSES`](super::trust::MAX_ADDRESSES)). It
    /// lapses when this program ends.
    pub fn open_line(&self, addresses: Vec<Address>, life_ms: u64) -> Option<(InviteId, Invite)> {
        let now = self.now();
        let mut s = self.state();
        let device = s.key.fingerprint();
        s.approver.open_line(
            now,
            Purpose::Control,
            device,
            addresses,
            life_ms,
            &mut rng(),
        )
    }

    /// Closes a pairing line; whether it was open.
    pub fn close_line(&self, id: InviteId) -> bool {
        self.state().approver.close_line(id)
    }

    /// The controllers waiting for their digits to be typed.
    pub fn requests(&self) -> Vec<Request> {
        let now = self.now();
        self.state().approver.requests(now)
    }

    /// Whether `key` was approved once and then removed.
    pub fn was_removed(&self, key: &Fingerprint) -> bool {
        self.state().book.removed_at(key).is_some()
    }

    /// Approves the controller that shows `code`, with `role`. Its open
    /// session has the role at once.
    pub fn approve(&self, code: &Code, role: Stored) -> Result<Peer<Terms>, ChangeError> {
        self.approve_by(By::ThisMachine, code, role)
    }

    pub(super) fn approve_by(
        &self,
        by: By,
        code: &Code,
        role: Stored,
    ) -> Result<Peer<Terms>, ChangeError> {
        let now = self.now();
        let mut s = self.state();
        let approval = match s.approver.approve(now, code) {
            Ok(a) => a,
            Err(e) => {
                if e != ApproveError::NothingAsks {
                    let paused = e == ApproveError::Paused;
                    s.event(Event::WrongCode { by, paused });
                    self.changed(s);
                }
                return Err(ChangeError::Code(e));
            }
        };
        let peer = approval.peer(Terms::new(role), today(), by.clone());
        let mut book = s.book.clone();
        book.approve(peer.clone()).map_err(ChangeError::Book)?;
        s.commit(book)?;
        for open in s.sessions.values_mut() {
            open.approved |= open.facts.channel.as_ref() == Some(&approval.channel);
        }
        s.saw(&approval.channel.peer);
        s.event(Event::Approved {
            peer: peer.clone(),
            by,
        });
        self.changed(s);
        Ok(peer)
    }

    /// Refuses a request; whether it was waiting.
    pub fn deny(&self, id: RequestId) -> bool {
        let mut s = self.state();
        let denied = s.approver.deny(id);
        self.changed(s);
        denied
    }

    /// The approved peers.
    pub fn peers(&self) -> Vec<Peer<Terms>> {
        self.state().book.peers().to_vec()
    }

    /// Removes the peer that holds or ever held `key`, and closes its
    /// sessions. It is a stranger from then on.
    pub fn remove(&self, key: &Fingerprint) -> Result<Peer<Terms>, ChangeError> {
        self.remove_by(By::ThisMachine, key)
    }

    pub(super) fn remove_by(&self, by: By, key: &Fingerprint) -> Result<Peer<Terms>, ChangeError> {
        let mut s = self.state();
        let mut book = s.book.clone();
        let peer = book.remove(key, today()).ok_or(ChangeError::Unknown)?;
        s.commit(book)?;
        s.event(Event::Removed {
            peer: peer.clone(),
            by,
        });
        // Closed, not lowered: a stolen laptop's session ends.
        for open in s.sessions.values_mut() {
            let gone = |c: &Channel| c.peer == peer.key || peer.was.contains(&c.peer);
            if open.facts.channel.as_ref().is_some_and(gone) {
                open.ended = true;
            }
        }
        self.changed(s);
        Ok(peer)
    }

    /// Changes an approved controller's role, its open sessions' too.
    pub fn set_role(&self, key: &Fingerprint, role: Stored) -> Result<(), ChangeError> {
        self.set_role_by(By::ThisMachine, key, role)
    }

    pub(super) fn set_role_by(
        &self,
        by: By,
        key: &Fingerprint,
        role: Stored,
    ) -> Result<(), ChangeError> {
        let mut s = self.state();
        let mut book = s.book.clone();
        if !book.set_role(key, role) {
            return Err(ChangeError::Unknown);
        }
        s.commit(book)?;
        if let Some(peer) = s.book.get(key).cloned() {
            s.event(Event::RoleChanged { peer, by });
        }
        self.changed(s);
        Ok(())
    }

    /// Gives the device a new key, which the old one signs for:
    /// controllers follow it by themselves at their next connection
    /// (up to 8 changes back). For a key that may be out,
    /// [`Security::start_over`] is right instead: whoever holds the old key
    /// can sign for a key of their own.
    pub fn rotate_key(&self) -> Result<Fingerprint, ChangeError> {
        let mut s = self.state();
        let new = DeviceKey::generate(&mut rng());
        let mut chain = s.rotations.clone();
        chain.push(Rotation::sign(&s.key, &new));
        let over = chain.len().saturating_sub(MAX_CHAIN);
        chain.drain(..over);
        self.new_key(&mut s, new, chain)?;
        let key = s.key.fingerprint();
        self.changed(s);
        Ok(key)
    }

    /// A new key that nothing vouches for, nobody approved, every line and
    /// request dropped, every session over the secure transport closed: for
    /// a device given away or whose key may be out. Controllers refuse it
    /// until they pair again. The mode stays, unless that would lock
    /// everyone out: then it is refused.
    pub fn start_over(&self) -> Result<Fingerprint, ChangeError> {
        let mut s = self.state();
        let mut book = Book::default();
        book.settings.mode = s.book.settings.mode;
        // The peers go first: a crash between leaves the old key and
        // nobody approved.
        s.commit(book)?;
        self.new_key(&mut s, DeviceKey::generate(&mut rng()), Vec::new())?;
        s.approver = Approver::new();
        for open in s.sessions.values_mut() {
            open.ended |= open.facts.channel.is_some();
        }
        let key = s.key.fingerprint();
        self.changed(s);
        Ok(key)
    }

    fn new_key(
        &self,
        s: &mut State,
        key: DeviceKey,
        rotations: Vec<Rotation>,
    ) -> Result<(), ChangeError> {
        let tls = Identity::new(&key)
            .and_then(|i| i.server())
            .map_err(ChangeError::Save)?;
        s.keeper
            .save_key(&key, &rotations)
            .map_err(ChangeError::Save)?;
        s.tls = tls;
        s.key = key;
        s.rotations = rotations;
        let fingerprint = s.key.fingerprint();
        s.event(Event::KeyChanged(fingerprint));
        Ok(())
    }

    // ---- What the object asks, for a session ----

    /// The channel of a session that came over the secure transport.
    fn channel(s: &State, session: SessionId) -> Option<Channel> {
        s.sessions.get(&session)?.facts.channel.clone()
    }

    pub(super) fn hello(
        &self,
        session: SessionId,
        hello: Hello,
    ) -> Result<Challenge, PairingError> {
        let now = self.now();
        let mut s = self.state();
        let channel = Self::channel(&s, session).ok_or(PairingError::Broken)?;
        if let Some(open) = s.sessions.get_mut(&session) {
            open.approved = false;
        }
        let answer = s.approver.hello(now, &channel, hello, &mut rng());
        answer.map(|(_, challenge)| challenge)
    }

    pub(super) fn reveal(&self, session: SessionId, reveal: &Reveal) -> Result<(), PairingError> {
        let now = self.now();
        let mut s = self.state();
        let channel = Self::channel(&s, session).ok_or(PairingError::Broken)?;
        let id = s.approver.reveal(now, &channel, reveal)?;
        let request = s.approver.requests(now).into_iter().find(|r| r.id == id);
        if let Some(request) = request {
            let was_removed = s.book.removed_at(&request.fingerprint).is_some();
            s.event(Event::Asked {
                request,
                was_removed,
            });
        }
        self.changed(s);
        Ok(())
    }

    pub(super) fn decision(&self, session: SessionId) -> Decision {
        let now = self.now();
        let mut s = self.state();
        let approved = s.sessions.get(&session).is_some_and(|o| o.approved);
        let channel = Self::channel(&s, session);
        let outcome = if approved {
            Outcome::Approved
        } else if channel.is_some_and(|c| s.approver.waits(now, &c)) {
            Outcome::Waiting
        } else {
            Outcome::Refused
        };
        Decision::new(outcome, s.name.clone())
    }

    pub(super) fn follow(&self, session: SessionId, chain: &[u8]) -> Result<(), FollowError> {
        let mut s = self.state();
        let open = s.sessions.get_mut(&session).ok_or(FollowError::Refused)?;
        if open.key_changes >= MAX_KEY_CHANGES {
            return Err(FollowError::TooMany);
        }
        open.key_changes += 1;
        let channel = open.facts.channel.clone().ok_or(FollowError::Refused)?;
        let mut book = s.book.clone();
        book.rotate(&channel.peer, chain)
            .map_err(|_| FollowError::Refused)?;
        if book == s.book {
            return Ok(());
        }
        s.commit(book).map_err(|_| FollowError::Refused)?;
        s.saw(&channel.peer);
        if let Some(peer) = s.book.get(&channel.peer).cloned() {
            s.event(Event::PeerRotated { peer });
        }
        self.changed(s);
        Ok(())
    }

    /// Breaks the AES70 lock on object `ono`, whoever holds it. This is
    /// the way past a lock on the device manager (object 1), which keeps
    /// everyone but its holder from every object, this device's own
    /// AnywaySecurity included: it does not go through AES70.
    pub fn break_lock(&self, ono: u32) {
        let mut s = self.state();
        s.locks_to_break.push(ono);
        self.changed(s);
    }

    /// Breaks every AES70 lock, as [`Security::break_lock`].
    pub fn break_locks(&self) {
        let mut s = self.state();
        s.break_every_lock = true;
        self.changed(s);
    }

    pub(super) fn info(&self) -> super::object::SecurityInfo {
        let s = self.state();
        let by = s.book.settings.lock.as_ref().map(|l| &l.by);
        super::object::SecurityInfo {
            mode: match s.book.settings.mode {
                Mode::Open => 0,
                Mode::Secure => 1,
                // Mode has no other: a new one is to be numbered here.
                _ => 2,
            },
            fingerprint: s.key.fingerprint().to_string(),
            port: s.port,
            locked: s.book.settings.lock.is_some(),
            locked_by: by.map(By::to_string).unwrap_or_default(),
            locked_by_kind: super::object::by_kind(by),
            has_admin: s.book.has_admin(),
        }
    }

    pub(super) fn rotations(&self) -> Vec<u8> {
        let s = self.state();
        s.rotations.iter().flat_map(Rotation::encode).collect()
    }

    // ---- What the server asks ----

    pub(crate) fn tls(&self) -> (Arc<rustls::ServerConfig>, Fingerprint) {
        let s = self.state();
        (Arc::clone(&s.tls), s.key.fingerprint())
    }

    /// Whether a connection from `ip` has one of the places kept for this
    /// machine and for where approved controllers were last seen.
    pub(crate) fn keeps_a_place(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        let s = self.state();
        (ip.is_loopback() && s.trust_this_machine) || s.book.controller_seen_at(ip)
    }

    /// Puts the rule and the object on the device, as its server starts.
    /// `port`: the secure listener's; `reached_here`: this machine can
    /// reach a listener and would be an admin.
    pub(crate) fn attach(
        &self,
        device: &mut Device,
        port: u16,
        reached_here: bool,
    ) -> io::Result<()> {
        {
            let mut s = self.state();
            if s.object.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "one Security serves one server",
                ));
            }
            s.port = port;
            s.reached_here = reached_here;
        }
        let object = AnywaySecurity::new(self.clone());
        let root = device.root();
        let object = device
            .add_at(root, SECURITY_ONO, SECURITY_ROLE, object)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        self.state().object = Some(object);
        let security = self.clone();
        device.wrap_authorizer(move |before| Box::new(Rule { security, before }));
        Ok(())
    }

    /// Whether a plain connection is dropped as it is accepted: in the
    /// strict mode, unless it is this machine's.
    pub(crate) fn drops_plain(&self, this_machine: bool) -> bool {
        let s = self.state();
        s.book.settings.mode == Mode::SecureStrict && !(this_machine && s.trust_this_machine)
    }

    /// The facts of a session about to open; `channel`: what its handshake
    /// proved, and the way it came; `vouched`: the host said who
    /// it is; `foreign_page`: a page that another host may have served
    /// opened it. Such a page in a browser on this machine reaches the
    /// device over loopback (by a `.local` name its server points at
    /// 127.0.0.1, or from the list of other engines' pages) and is no more
    /// this machine's than its server is.
    pub(crate) fn facts(
        &self,
        mut base: Grant,
        channel: Option<(Channel, Via)>,
        vouched: bool,
        foreign_page: bool,
    ) -> Facts {
        // Whatever the host's policy calls it: the pairing asks by it, and
        // no session under TLS is told anything in clear (over UDP).
        if let Some((_, way)) = channel {
            base.via = way;
        }
        let here = !foreign_page
            && base
                .peer
                .is_some_and(|p| p.ip().to_canonical().is_loopback());
        Facts {
            trusted: vouched || (here && self.state().trust_this_machine),
            base,
            channel: channel.map(|(channel, _)| channel),
        }
    }

    /// What a session about to open is granted; `None`: it may not open.
    pub(crate) fn admits(&self, facts: &Facts) -> Option<Grant> {
        let (principal, role, assigned) = self.state().grant(facts)?;
        let mut grant = facts.base.clone();
        grant.principal = principal;
        grant.role = role;
        grant.assigned = assigned;
        Some(grant)
    }

    pub(crate) fn opened(&self, session: SessionId, facts: Facts) {
        let open = Open {
            facts,
            approved: false,
            ended: false,
            key_changes: 0,
        };
        let key = open.facts.channel.as_ref().map(|c| c.peer);
        let mut s = self.state();
        s.sessions.insert(session, open);
        if let Some(key) = key {
            s.saw(&key);
        }
    }

    /// Has [`Security::settle`] called again when something changes from
    /// outside the server's task.
    pub(crate) fn wake_by(&self, waker: &Waker) {
        let mut s = self.state();
        if !s.waker.as_ref().is_some_and(|w| w.will_wake(waker)) {
            s.waker = Some(waker.clone());
        }
    }

    /// Acts on what changed since the last time: every session is held to
    /// the rules as they are now, locks are broken, subscribers and the
    /// host are told. Whether anything had changed.
    pub(crate) fn settle(&self, device: &mut Device) -> bool {
        if !self.0.dirty.swap(false, Ordering::AcqRel) {
            return false;
        }
        // Nothing of the device is called while the state is held: its
        // objects and rule take it too.
        let (object, grants, locks, every_lock, events, tell) = {
            let mut s = self.state();
            self.forget_closed(&mut s, device);
            let grants: Vec<_> = s
                .sessions
                .iter()
                .map(|(&id, o)| (id, (!o.ended).then(|| s.grant(&o.facts)).flatten()))
                .collect();
            (
                s.object,
                grants,
                std::mem::take(&mut s.locks_to_break),
                std::mem::take(&mut s.break_every_lock),
                std::mem::take(&mut s.events),
                s.tell.clone(),
            )
        };
        for (session, grant) in grants {
            match grant {
                None => device.disconnect(session),
                Some((principal, role, assigned)) => {
                    let same = device.grant(session).is_some_and(|g| {
                        g.role == role && g.principal == principal && g.assigned == assigned
                    });
                    if !same {
                        device.set_principal(session, principal, role, assigned);
                    }
                }
            }
        }
        for ono in locks {
            device.release_lock(ono);
        }
        if every_lock {
            device.release_locks();
        }
        let waiting = u16::try_from(self.requests().len()).unwrap_or(u16::MAX);
        let info = self.info();
        if let Some(object) = object {
            device.with(object, |o, cx| o.tell(cx, &info, waiting));
        }
        if let Some(tell) = tell {
            events.iter().for_each(|e| tell(e));
        }
        true
    }

    /// Forgets the sessions the device closed, and their requests.
    fn forget_closed(&self, s: &mut State, device: &Device) {
        let closed: Vec<SessionId> = s
            .sessions
            .keys()
            .filter(|&&id| !device.is_open(id))
            .copied()
            .collect();
        for id in closed {
            if let Some(channel) = s.sessions.remove(&id).and_then(|o| o.facts.channel) {
                s.approver.closed(&channel);
            }
        }
    }

    /// As sessions close: see [`Security::forget_closed`].
    pub(crate) fn closed(&self, device: &Device) {
        let mut s = self.state();
        self.forget_closed(&mut s, device);
        self.changed(s);
    }
}
