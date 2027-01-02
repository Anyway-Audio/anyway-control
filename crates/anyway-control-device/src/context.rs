// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::subscriptions::Subscriptions;
use crate::{Grant, Tree};
use alloc::vec::Vec;
use anyway_control_model::{oca_root, EventId, OcaPropertyChangeType, PropertyId};
use anyway_control_ocp1::{to_bytes, Encode, EncodeError};

/// A controller's session with the device: one per connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u32);

/// An event an object raised during a call, its data already encoded: the
/// device sends it to the event's subscribers once the call is done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RaisedEvent {
    /// The object number of the object that raised it.
    pub emitter: u32,
    pub event: EventId,
    pub data: Vec<u8>,
}

static EMPTY_TREE: Tree = Tree::new();

/// The last command of a session that was refused: what an object tells of
/// it, as an OCP.1 response that is no success carries its status alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusedCommand {
    pub target: u32,
    pub method: anyway_control_model::MethodId,
    pub status: anyway_control_model::OcaStatus,
    /// What the object said ([`Object::reason`](crate::Object::reason)).
    pub reason: Option<Vec<u8>>,
}

/// What a method call can see and do beyond its own object: which object
/// and session it serves, the rest of the tree, and raising events.
#[derive(Debug)]
pub struct Context<'a> {
    this: u32,
    session: Option<SessionId>,
    tree: &'a Tree,
    events: &'a mut Vec<RaisedEvent>,
    subscriptions: Option<&'a mut Subscriptions>,
    dropped: u32,
    grant: Option<&'a Grant>,
    keep_alive_ms: Option<u64>,
    refused: Option<&'a RefusedCommand>,
}

impl<'a> Context<'a> {
    /// A context for a call on object `this` made by `session` (`None`:
    /// the device's own code), raised events pushed onto `events`, the
    /// device's subscription table at hand.
    pub(crate) fn new(
        this: u32,
        session: Option<SessionId>,
        tree: &'a Tree,
        events: &'a mut Vec<RaisedEvent>,
        subscriptions: Option<&'a mut Subscriptions>,
    ) -> Context<'a> {
        Context {
            this,
            session,
            tree,
            events,
            subscriptions,
            dropped: 0,
            grant: None,
            keep_alive_ms: None,
            refused: None,
        }
    }

    /// The same context, the calling session's last refused command being
    /// `refused`.
    pub(crate) fn with_refused(mut self, refused: Option<&'a RefusedCommand>) -> Context<'a> {
        self.refused = refused;
        self
    }

    /// The calling session's last command that was refused, whatever
    /// refused it; `None` when none was, or the device's own code made the
    /// call.
    pub fn refused(&self) -> Option<&RefusedCommand> {
        self.refused
    }

    /// The same context, for a call made by a session holding `grant`.
    pub(crate) fn with_grant(mut self, grant: &'a Grant) -> Context<'a> {
        self.grant = Some(grant);
        self
    }

    /// The same context, the calling session's keep-alive interval being
    /// `ms` (`None`: it has set none).
    pub(crate) fn with_keep_alive(mut self, ms: Option<u64>) -> Context<'a> {
        self.keep_alive_ms = ms;
        self
    }

    /// The calling session's keep-alive interval in ms, as its last
    /// KeepAlive set it (AES70-3-2024 8.4.3.1.2); `None` when it has set
    /// none (or turned it off), or the device's own code made the call. A
    /// session silent for three intervals is closed, so an object that ties
    /// something to the session's life can ask that it be short.
    pub fn keep_alive_ms(&self) -> Option<u64> {
        self.keep_alive_ms
    }

    /// The object number of the object being called.
    pub fn this(&self) -> u32 {
        self.this
    }

    /// The session that made the call; `None` when the device's own code did.
    pub fn session(&self) -> Option<SessionId> {
        self.session
    }

    /// What the calling session was granted (who, which role, by which
    /// way, from where); `None` when the device's own code made the call.
    /// An object that must decide by role (a change refused while the
    /// device is locked unless the caller is an admin, say) reads it here.
    pub fn grant(&self) -> Option<&Grant> {
        self.grant
    }

    /// The device's object tree.
    pub fn tree(&self) -> &Tree {
        self.tree
    }

    /// Raises `OcaRoot.PropertyChanged` (event 1.1) from this object: property
    /// `id` has the current value `value` (change type `CurrentChanged`).
    ///
    /// When no subscription matches the change, nothing is encoded or kept;
    /// but for a property of which a lock withheld an earlier change, which
    /// this one replaces.
    pub fn property_changed<T: Encode>(&mut self, id: PropertyId, value: &T) {
        if let Some(s) = self.subscriptions.as_deref() {
            if !s.wants_change(self.this, id) {
                return;
            }
        }
        let data = property_changed_data(id, value);
        if data.is_err() {
            if let Some(s) = self.subscriptions.as_deref_mut() {
                s.change_lost(self.this, id);
            }
        }
        self.raise(oca_root::EVENT_PROPERTY_CHANGED, data);
    }

    /// Raises event `id` from this object with `data` as its data.
    pub fn event<T: Encode>(&mut self, id: EventId, data: &T) {
        let data = to_bytes(data);
        self.raise(id, data);
    }

    /// Whether event `id` of this object, raised now, would be sent to
    /// anybody: a session is subscribed to it, and no controller has turned
    /// the device's notifications off. An object that raises an event many
    /// times a second need not make its data otherwise. (For
    /// `PropertyChanged`, [`Context::property_changed`] looks by itself.)
    pub fn subscribed(&self, id: EventId) -> bool {
        self.subscriptions
            .as_deref()
            .is_none_or(|s| s.would_tell(self.this, id))
    }

    /// Events dropped so far through this context because their data could
    /// not be encoded (a value too long for its count, for example). A debug
    /// aid: such an event is never sent, and raising it never panics. A
    /// property change no subscription matches is never encoded, so never
    /// counted here.
    pub fn dropped_events(&self) -> u32 {
        self.dropped
    }

    /// Counts one event dropped without being raised (see
    /// [`Context::dropped_events`]).
    pub(crate) fn count_dropped(&mut self) {
        self.dropped = self.dropped.saturating_add(1);
    }

    /// A context for tests: object `this`, no session, an empty tree, raised
    /// events pushed onto `events`.
    #[doc(hidden)]
    pub fn for_test(this: u32, events: &'a mut Vec<RaisedEvent>) -> Context<'a> {
        Context::new(this, None, &EMPTY_TREE, events, None)
    }

    /// The device's subscription table; `None` in a test context.
    pub(crate) fn subscriptions(&mut self) -> Option<&mut Subscriptions> {
        self.subscriptions.as_deref_mut()
    }

    /// Keeps event `event` with `data` for delivery, unless no
    /// subscription matches it (it would reach no one); data that did not
    /// encode is counted as dropped.
    fn raise(&mut self, event: EventId, data: Result<Vec<u8>, EncodeError>) {
        let data = match data {
            Ok(data) => data,
            Err(_) => {
                self.dropped = self.dropped.saturating_add(1);
                return;
            }
        };
        let wanted = match self.subscriptions.as_deref() {
            Some(s) => s.wants(self.this, event, &data),
            None => true,
        };
        if wanted {
            self.events.push(RaisedEvent {
                emitter: self.this,
                event,
                data,
            });
        }
    }
}

/// `OcaPropertyChangedEventData`: property ID, value, change type.
fn property_changed_data<T: Encode>(id: PropertyId, value: &T) -> Result<Vec<u8>, EncodeError> {
    let mut data = Vec::new();
    id.encode(&mut data)?;
    value.encode(&mut data)?;
    OcaPropertyChangeType::CurrentChanged.encode(&mut data)?;
    Ok(data)
}
