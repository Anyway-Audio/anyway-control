// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Who a session is ([`Principal`], [`Via`], [`Grant`]) and the one hook
//! every command passes ([`Authorizer`]).
//!
//! Every command from a session is put to the device's [`Authorizer`]
//! before the lock check and before any object code runs: the session's
//! [`Grant`], the target and the method's [`Need`]. The default,
//! [`RoleAuthorizer`], allows what the session's role meets, which is the
//! read-only rule as it was: a viewer ([`Access::ReadOnly`](crate::Access))
//! may read, an admin ([`Access::Full`](crate::Access)) may do everything.
//! A host replaces it with [`Device::set_authorizer`](crate::Device::set_authorizer)
//! (a device lock, a log of decisions). (Provisional.)

use crate::{Access, Need, Role, SessionId};
use alloc::string::String;
use anyway_control_model::{ClassInfo, MethodId, OcaStatus};
use core::net::SocketAddr;

/// What kind of party a [`Principal`] is. (Provisional.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PrincipalKind {
    /// A program on this machine (loopback, or the host's own command
    /// line). A label, not proof: a remote peer that reaches the device
    /// through a forward or proxy on this machine (an SSH `-L` forward, a
    /// container runtime's userland proxy, a reverse proxy) or a page in a
    /// browser on this machine also arrives from loopback and is labelled
    /// `Local` by `anyway-control-net`'s default grant. What a session may do
    /// is its [`Grant::role`]; never grant more for the kind alone.
    Local,
    /// A peer that presented no key: plain AES70, a plain WebSocket.
    Anonymous,
    /// A controller whose key is approved on this device
    /// (`anyway-control-net`, feature `secure`).
    Paired,
    /// A controller with a credential signed by this device's site
    /// (reserved).
    SiteMember,
    /// Another engine of the site (reserved).
    Engine,
    /// A client with an access token (reserved, for NMOS IS-10).
    Token,
}

/// Who a session speaks for. (Provisional.)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Principal {
    /// What kind of party it is.
    pub kind: PrincipalKind,
    /// Its key's fingerprint; `None` when it presented no key.
    pub id: Option<[u8; 32]>,
    /// A name to show for it ("Kitchen phone"), when one is known.
    pub name: Option<String>,
}

impl Principal {
    /// A principal of `kind` with no key and no name.
    pub fn new(kind: PrincipalKind) -> Principal {
        Principal {
            kind,
            id: None,
            name: None,
        }
    }

    /// A program on this machine.
    pub fn local() -> Principal {
        Principal::new(PrincipalKind::Local)
    }

    /// A peer that presented no key.
    pub fn anonymous() -> Principal {
        Principal::new(PrincipalKind::Anonymous)
    }

    /// The same principal, named `name`.
    pub fn with_name(mut self, name: impl Into<String>) -> Principal {
        self.name = Some(name.into());
        self
    }
}

/// The way a session reached the device. (Provisional.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Via {
    /// OCP.1 over TCP.
    Tcp,
    /// OCP.1 over a WebSocket (a page).
    WebSocket,
    /// OCP.1 over the secure transport (TLS 1.3 over TCP).
    Tls,
    /// OCP.1 over TLS inside a WebSocket (a page's secure session).
    WebSocketTls,
    /// An NMOS request (reserved).
    Nmos,
    /// The host itself (its command line, its own code).
    Local,
    /// Anything else: a stream the host handed over, a test.
    Other,
}

/// What a session was granted as it opened: who, with which role, by which
/// way, from where. Held by the device for the session's life;
/// [`Device::set_role`](crate::Device::set_role) changes its role.
/// (Provisional.)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Grant {
    /// Who the session speaks for.
    pub principal: Principal,
    /// What it may do.
    pub role: Role,
    /// How it came.
    pub via: Via,
    /// The peer's address, when it has one.
    pub peer: Option<SocketAddr>,
    /// The role was given to this peer by a decision about it (a policy
    /// that knows the peer, a pairing), not by a default every peer gets.
    /// Only such an admin, one on a loopback address or one with no
    /// address has a claim to the seats kept for admins
    /// ([`Limits::admin_seats`](crate::Limits)), and only such a peer, of
    /// any role, is not held to its address's share of the seats
    /// ([`Limits::max_sessions_per_address`](crate::Limits)). False unless
    /// [`Grant::assigned`] says so.
    pub assigned: bool,
}

impl Grant {
    /// A grant of `role` to `principal`, come by `via`, with no address.
    pub fn new(principal: Principal, role: Role, via: Via) -> Grant {
        Grant {
            principal,
            role,
            via,
            peer: None,
            assigned: false,
        }
    }

    /// The same grant, its role assigned to this peer by a decision about
    /// it (see [`Grant::assigned`](Grant#structfield.assigned)): what a
    /// policy says of a peer it knows, never of every peer alike.
    pub fn assigned(mut self) -> Grant {
        self.assigned = true;
        self
    }

    /// Whether this grant has a claim to a seat kept for admins: an admin
    /// that was assigned the role, is on a loopback address, or has no
    /// address (it is inside this process).
    pub(crate) fn kept_seat(&self) -> bool {
        self.role == Role::Admin
            && (self.assigned
                || self
                    .peer
                    .is_none_or(|p| p.ip().to_canonical().is_loopback()))
    }

    /// The address the seat limit counts this grant under
    /// ([`Limits::max_sessions_per_address`](crate::Limits)): the peer's,
    /// an IPv4-mapped IPv6 address as its IPv4 address; none for loopback
    /// or no address.
    pub(crate) fn seat_address(&self) -> Option<core::net::IpAddr> {
        let ip = self.peer?.ip().to_canonical();
        (!ip.is_loopback()).then_some(ip)
    }

    /// The IPv6 /64 the subnet limit counts this grant under
    /// ([`Limits::max_sessions_per_ipv6_subnet`](crate::Limits)), as its
    /// first 64 bits: a host on an IPv6 subnet can give itself any number
    /// of addresses in it. None for an IPv4 peer (the mapped form too),
    /// loopback or no address.
    pub(crate) fn seat_subnet(&self) -> Option<u64> {
        match self.seat_address()? {
            core::net::IpAddr::V6(a) => Some((u128::from(a) >> 64) as u64),
            core::net::IpAddr::V4(_) => None,
        }
    }

    /// The same grant, from `peer`.
    pub fn with_peer(mut self, peer: SocketAddr) -> Grant {
        self.peer = Some(peer);
        self
    }
}

impl From<Access> for Grant {
    /// An anonymous principal by [`Via::Other`], with the role of `access`
    /// (what [`Device::connect_with`](crate::Device::connect_with) grants).
    fn from(access: Access) -> Grant {
        Grant::new(Principal::anonymous(), Role::from(access), Via::Other)
    }
}

/// Why the [`Authorizer`] refused a command: the status the command is
/// answered with. Not `Copy`, so that a later variant may carry data (who
/// holds a lock, say). (Provisional.)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Refusal {
    /// The session's role does not meet the need: `PermissionDenied` (15).
    PermissionDenied,
    /// The device is locked against this change: `Locked` (3).
    Locked,
    /// The device does not have this method: `NotImplemented` (8). For a
    /// method the standard does not require of the class, which by
    /// AES70-2-2024 B.3.0 is still there and answers so; a host that
    /// chooses not to have one the device core implements
    /// (DisableNotifications, say, which silences the device for every
    /// controller) answers it here, for every session alike.
    NotImplemented,
}

impl Refusal {
    /// The status the refused command is answered with.
    pub fn status(&self) -> OcaStatus {
        match self {
            Refusal::PermissionDenied => OcaStatus::PermissionDenied,
            Refusal::Locked => OcaStatus::Locked,
            Refusal::NotImplemented => OcaStatus::NotImplemented,
        }
    }
}

/// What the [`Authorizer`] decided for one command. Not `Copy`, as
/// [`Refusal`]. (Provisional.)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Decision {
    /// The command goes on to the lock check and the object.
    Allow,
    /// The command is answered with the refusal's status; nothing runs.
    Deny(Refusal),
}

/// One command put to the [`Authorizer`]. (Provisional.)
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct AuthzRequest<'a> {
    /// The calling session.
    pub session: SessionId,
    /// What the session was granted.
    pub grant: &'a Grant,
    /// The target object.
    pub ono: u32,
    /// The target's class.
    pub class: &'static ClassInfo,
    /// The method called.
    pub method: MethodId,
    /// What the method needs on this object
    /// ([`Object::method_access`](crate::Object::method_access)).
    pub need: Need,
}

impl<'a> AuthzRequest<'a> {
    /// A request from `session` holding `grant`, calling `method` (which
    /// needs `need`) on object `ono` of class `class`: what the device puts
    /// to its authorizer, made by hand to test one.
    pub fn new(
        session: SessionId,
        grant: &'a Grant,
        ono: u32,
        class: &'static ClassInfo,
        method: MethodId,
        need: Need,
    ) -> AuthzRequest<'a> {
        AuthzRequest {
            session,
            grant,
            ono,
            class,
            method,
            need,
        }
    }
}

/// The hook every command from a session passes, before the lock check and
/// before any object code runs. Local code ([`Device::with`](crate::Device::with))
/// is never asked. Called in the device's own call (`receive`): it must
/// return quickly. (Provisional.)
pub trait Authorizer: Send {
    /// Whether the command may go on.
    fn decide(&self, req: &AuthzRequest<'_>) -> Decision;

    /// Told every decision, after [`Authorizer::decide`] (to log them, say).
    /// Does nothing by default.
    fn observe(&self, req: &AuthzRequest<'_>, decision: &Decision) {
        let _ = (req, decision);
    }
}

impl Authorizer for alloc::boxed::Box<dyn Authorizer> {
    fn decide(&self, req: &AuthzRequest<'_>) -> Decision {
        (**self).decide(req)
    }

    fn observe(&self, req: &AuthzRequest<'_>, decision: &Decision) {
        (**self).observe(req, decision);
    }
}

/// The default [`Authorizer`]: allows what the session's role meets
/// ([`Role::meets`]) and refuses the rest with `PermissionDenied`. With
/// today's grants (viewer or admin) it decides exactly as the read-only rule
/// did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoleAuthorizer;

impl Authorizer for RoleAuthorizer {
    fn decide(&self, req: &AuthzRequest<'_>) -> Decision {
        if req.grant.role.meets(req.need) {
            Decision::Allow
        } else {
            Decision::Deny(Refusal::PermissionDenied)
        }
    }
}
