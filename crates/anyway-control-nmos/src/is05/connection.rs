// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The staging and activation state machine of one Sender or Receiver.

use super::constraints::Constraints;
use super::resource::{Activation, ActivationMode, ActivationResponse, Endpoint, Response};
use super::NmosError;
use crate::tai::TaiTime;

/// A scheduled activation waiting for its time. While one is pending the
/// resource is locked: a `PATCH` that does not cancel it is answered 423.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    /// `ScheduledAbsolute` or `ScheduledRelative`.
    pub mode: ActivationMode,
    /// The time or interval the client asked for.
    pub requested_time: TaiTime,
    /// The absolute TAI time it is to take effect.
    pub activation_time: TaiTime,
}

impl Pending {
    /// As `activation` shows it in `/staged` and in the 202 answer.
    pub fn response(&self) -> ActivationResponse {
        ActivationResponse {
            mode: Some(self.mode),
            requested_time: Some(self.requested_time),
            activation_time: Some(self.activation_time),
        }
    }
}

/// What a `PATCH /staged` that was accepted asks of the caller.
#[derive(Clone, Debug, PartialEq)]
pub enum Staging<E> {
    /// Staged only, or a pending activation cancelled: answer 200 with
    /// [`Connection::staged_response`].
    Staged,
    /// Activate now. Apply these parameters to the Sender or Receiver
    /// (resolving `auto`), then answer 200 with
    /// [`Connection::immediate_response`] and the time it took effect. The
    /// parameters stay staged until the activation is refused, then
    /// [`staged_back`](Connection::staged_back) puts the old ones back;
    /// nothing is pending.
    Immediate(E),
    /// Scheduled: answer 202 with [`Connection::staged_response`]. Call
    /// [`Connection::take_due`] at or after [`Pending::activation_time`].
    Scheduled(Pending),
}

impl<E> Staging<E> {
    /// The HTTP status of the answer: 200, or 202 for a scheduled
    /// activation.
    pub fn status(&self) -> u16 {
        match self {
            Staging::Scheduled(_) => 202,
            _ => 200,
        }
    }
}

/// One Sender's or Receiver's staged parameters and pending activation.
///
/// It holds only what IS-05 says is the Connection API's own: the staged
/// parameters and a pending scheduled activation. What is active is kept
/// beside it, by the caller or by [`Api`](crate::api::Api).
///
/// It reads no clock: [`patch`](Self::patch) takes the time of the
/// request, and the caller asks [`take_due`](Self::take_due) when the time
/// comes (its timer runs on the node's TAI time).
#[derive(Clone, Debug)]
pub struct Connection<E: Endpoint> {
    staged: E,
    pending: Option<Pending>,
    constraints: Constraints,
}

impl<E: Endpoint> Connection<E> {
    /// A resource whose staged parameters are `initial` (at start: the
    /// active ones), constrained by `constraints`. Refuses `initial` if
    /// its legs do not meet the constraints.
    pub fn new(initial: E, constraints: Constraints) -> Result<Connection<E>, NmosError> {
        constraints.supported()?;
        constraints.check(initial.legs())?;
        Ok(Connection {
            staged: initial,
            pending: None,
            constraints,
        })
    }

    /// The number of legs (for
    /// [`ReceiverPatch::fill_from_transport_file`](super::ReceiverPatch::fill_from_transport_file)).
    pub fn leg_count(&self) -> usize {
        self.constraints.legs()
    }

    /// The staged parameters.
    pub fn staged(&self) -> &E {
        &self.staged
    }

    /// Puts the staged parameters back to `before` after an immediate
    /// activation (staged as `ours`, returned by [`patch_with`](Self::patch_with))
    /// was refused, so that what an earlier request staged survives and
    /// the refused request leaves nothing behind. It does so only while
    /// the staged parameters still are `ours`: if anything staged more in
    /// between, that newer staging is kept and nothing is put back. Returns
    /// whether it put them back.
    pub fn staged_back(&mut self, before: E, ours: &E) -> bool
    where
        E: PartialEq,
    {
        if self.staged == *ours {
            self.staged = before;
            true
        } else {
            false
        }
    }

    /// The pending scheduled activation, if any.
    pub fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    /// Whether a scheduled activation is pending (the resource answers 423
    /// to staging that does not cancel it).
    pub fn locked(&self) -> bool {
        self.pending.is_some()
    }

    /// The constraints, for `/constraints`.
    pub fn constraints(&self) -> &Constraints {
        &self.constraints
    }

    /// `/staged` as served by `GET`, and by the answer to a `PATCH` that
    /// staged or scheduled: the pending activation, or three nulls.
    pub fn staged_response(&self) -> Response<E> {
        Response {
            params: self.staged.clone(),
            activation: self
                .pending
                .map_or(ActivationResponse::NONE, |p| p.response()),
        }
    }

    /// The answer to a `PATCH` with an immediate activation that took
    /// effect at `at`.
    pub fn immediate_response(&self, at: TaiTime) -> Response<E> {
        Response {
            params: self.staged.clone(),
            activation: ActivationResponse::immediate(at),
        }
    }

    /// `PATCH /staged` at TAI time `now`, with no check beyond the
    /// crate's own: [`patch_with`](Self::patch_with) with a validator that
    /// accepts everything.
    pub fn patch(&mut self, patch: &E::Patch, now: TaiTime) -> Result<Staging<E>, NmosError> {
        self.patch_with(patch, now, |_| Ok(()))
    }

    /// `PATCH /staged` at TAI time `now`.
    ///
    /// The whole patch is checked before anything changes; an error
    /// leaves the staged parameters and any pending activation as they
    /// were. In order:
    /// 1. A scheduled mode needs a `requested_time` (400).
    /// 2. While an activation is pending, only a patch whose activation
    ///    mode is null may proceed (423 otherwise); it cancels the pending
    ///    activation and its other keys are staged.
    /// 3. The legs: the resource's count, its parameters only, within
    ///    constraints and schema (400). A transport file needs both keys
    ///    or neither (400).
    /// 4. A relative time that overflows (400).
    /// 5. `validate`, given the staged parameters as they would be after
    ///    the patch: the caller's own checks (for Anyway, the face's
    ///    refusals: blocked groups and ports, a unicast address on a
    ///    multicast Sender). Its error is the answer.
    ///
    /// Then the keys are staged and the activation, if any, is returned
    /// for the caller to carry out. A scheduled absolute time already past
    /// is accepted and due at once (the clock is at or beyond it, which is
    /// when IS-05 says it activates); its `activation_time` is `now`, the
    /// time it will actually transition, as the 202 answer asks, and its
    /// `requested_time` the time asked for.
    pub fn patch_with<F>(
        &mut self,
        patch: &E::Patch,
        now: TaiTime,
        validate: F,
    ) -> Result<Staging<E>, NmosError>
    where
        F: FnOnce(&E) -> Result<(), NmosError>,
    {
        let activation: Option<Activation> = E::patch_activation(patch).copied();
        let mode = activation.and_then(|a| a.mode);
        let cancels = matches!(activation, Some(Activation { mode: None, .. }));

        let requested = match mode {
            Some(ActivationMode::ScheduledAbsolute | ActivationMode::ScheduledRelative) => {
                Some(activation.and_then(|a| a.requested_time).ok_or_else(|| {
                    NmosError::bad_request("a scheduled activation needs requested_time")
                })?)
            }
            _ => None,
        };
        if self.pending.is_some() && !cancels {
            return Err(NmosError::locked());
        }
        if let Some(legs) = E::patch_legs(patch) {
            self.constraints.check(legs)?;
        }
        E::check_patch(patch)?;
        let pending = match (mode, requested) {
            (Some(ActivationMode::ScheduledAbsolute), Some(t)) => Some(Pending {
                mode: ActivationMode::ScheduledAbsolute,
                requested_time: t,
                activation_time: t.max(now),
            }),
            (Some(ActivationMode::ScheduledRelative), Some(t)) => Some(Pending {
                mode: ActivationMode::ScheduledRelative,
                requested_time: t,
                activation_time: now.checked_add(t).ok_or_else(|| {
                    NmosError::bad_request("requested_time: the relative time overflows")
                })?,
            }),
            _ => None,
        };
        let mut next = self.staged.clone();
        next.apply(patch);
        validate(&next)?;

        // Checked: now change.
        if cancels {
            self.pending = None;
        }
        self.staged = next;
        Ok(match (mode, pending) {
            (Some(ActivationMode::Immediate), _) => Staging::Immediate(self.staged.clone()),
            (_, Some(p)) => {
                self.pending = Some(p);
                Staging::Scheduled(p)
            }
            _ => Staging::Staged,
        })
    }

    /// The pending activation's time, for the caller's timer.
    pub fn deadline(&self) -> Option<TaiTime> {
        self.pending.map(|p| p.activation_time)
    }

    /// At TAI time `now`: if the pending activation is due, ends it and
    /// returns the staged parameters for the caller to apply, with the
    /// activation (for `/active`'s `activation`). Afterwards the resource
    /// is unlocked and `/staged` shows no activation.
    pub fn take_due(&mut self, now: TaiTime) -> Option<(E, Pending)> {
        let p = self.pending?;
        if now < p.activation_time {
            return None;
        }
        self.pending = None;
        Some((self.staged.clone(), p))
    }

    /// Drops any pending activation and makes `params` the staged
    /// parameters: for a change made outside IS-05 that must replace what
    /// is staged (the legacy IS-04 `/target`, IS-05 "Support For Legacy
    /// IS-04 Connection Management"), or a pending activation that can
    /// no longer happen. Refuses `params` that break the constraints.
    pub fn reset(&mut self, params: E) -> Result<(), NmosError> {
        self.constraints.check(params.legs())?;
        self.staged = params;
        self.pending = None;
        Ok(())
    }

    /// Replaces the constraints (an interface came or went). A pending
    /// activation is kept; the staged parameters are not checked against
    /// the new constraints (they may have been staged under the old ones),
    /// so the caller's activation checks them. Refuses constraints with a
    /// `pattern` this crate cannot check (see [`Constraints::supported`]),
    /// or with a different leg count (the legs are the
    /// resource's shape: make a new `Connection` for that).
    pub fn set_constraints(&mut self, constraints: Constraints) -> Result<(), NmosError> {
        constraints.supported()?;
        if constraints.legs() != self.constraints.legs() {
            return Err(NmosError::internal(
                "new constraints with another leg count",
            ));
        }
        self.constraints = constraints;
        Ok(())
    }
}
