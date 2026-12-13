// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What the generated proxies build on: the `Caller` that carries their
//! calls, the `Proxy` trait every proxy implements, and the helpers the
//! generated code calls.

use crate::{Call, Error};
use aes70_model::ClassInfo;

/// Whatever carries a call to a device and brings the answer back.
pub trait Caller {
    fn call<R: Send + 'static>(
        &self,
        call: Call<R>,
    ) -> impl core::future::Future<Output = Result<R, Error>> + Send;
}

/// A Caller that can also subscribe to typed events: what a client of a running connection is.
///
/// The generated proxies' `subscribe_<event>` methods are on
/// `<Class>Proxy<C>` for every `C: Subscriber`; they return `C::Typed<T>`,
/// whatever the client yields the event's data through.
pub trait Subscriber: Caller {
    /// The client's typed subscription to events carrying a T.
    type Typed<T: Send + 'static>: Send;
    /// Subscribes to "event" of object "emitter".
    fn subscribe_event<T: Send + 'static>(
        &self,
        emitter: u32,
        event: TypedEvent<T>,
    ) -> impl core::future::Future<Output = Result<Self::Typed<T>, Error>> + Send;
}

/// What every generated proxy implements.
pub trait Proxy<C>: Sized {
    /// The class the proxy is for.
    const CLASS: &'static ClassInfo;
    /// A proxy for object `ono`, calling through `caller`.
    fn new(caller: C, ono: u32) -> Self;
    /// The object number the proxy's calls go to.
    fn ono(&self) -> u32;
}

/// The names the generated code uses.
pub(crate) mod support {
    pub(crate) use super::{
        changed, event, one, raw_change, Caller, Proxy, Subscriber, TypedEvent,
    };
    pub(crate) use crate::{Call, Error, Notification};
    pub(crate) use aes70_model::{ClassInfo, EventId, MethodId, PropertyId};
    pub(crate) use aes70_ocp1::{DecodeError, Params, PropertyChangedRaw};
    pub(crate) use alloc::vec::Vec;
}

use aes70_model::{EventId, PropertyId};
use aes70_ocp1::{Decode, DecodeError, Encode, Params, PropertyChangedRaw};

/// Decodes a method's one output as itself (not a one-tuple).
pub(crate) fn one<T: Encode + Decode>(found: u8, bytes: &[u8]) -> Result<T, DecodeError> {
    <(T,)>::decode_params(found, bytes).map(|(value,)| value)
}

/// The data of `n` decoded as a `T` when it is event `id` and not an
/// exception notification (whose data is exception data).
pub(crate) fn event<T: Decode>(
    n: &crate::Notification,
    id: EventId,
) -> Option<Result<T, DecodeError>> {
    (n.event == id && !n.exception).then(|| aes70_ocp1::from_bytes(&n.data))
}

/// One event of a class and how to read its data: what
/// `generated::events::<class>::<EVENT>_EVENT` holds for every event of
/// the model but OcaRoot's PropertyChanged (whose reader borrows the
/// notification; `watch_property` reads it typed). Only the generated
/// code makes them. Code generic over events takes one, as
/// [`Subscriber::subscribe_event`] does.
///
/// An event ID names an event only within a class and its subclasses:
/// 3.1 is CounterUpdate on an OcaCounterNotifier and StatusChange on an
/// OcaGrouper. A notification does not name the emitter's class, so a
/// `TypedEvent` used on an object of another class reads that class's
/// event as this one's type: usually `Error::Decode`, and for events
/// with no data (`OcaEmptyEventData`) a silent `Ok`. Nothing checks it.
/// [`TypedEvent::class`] says which class it belongs to; the generated
/// proxies' `subscribe_<event>` methods (over any [`Subscriber`]) pick the event
/// from the proxy's class, so they cannot pick another class's.
pub struct TypedEvent<T> {
    class: &'static ClassInfo,
    id: EventId,
    decode: fn(&crate::Notification) -> Option<Result<T, DecodeError>>,
}

impl<T> TypedEvent<T> {
    /// Event `id` of `class`, read by `decode`, which must answer
    /// `Some` for every notification of `id` that is not an exception
    /// (a subscription skips those it answers `None` for).
    pub(crate) const fn new(
        class: &'static ClassInfo,
        id: EventId,
        decode: fn(&crate::Notification) -> Option<Result<T, DecodeError>>,
    ) -> Self {
        TypedEvent { class, id, decode }
    }

    /// The class that defines the event; it is the event of this ID on
    /// objects of that class and its subclasses only.
    pub const fn class(&self) -> &'static ClassInfo {
        self.class
    }

    /// The event's ID.
    pub const fn id(&self) -> EventId {
        self.id
    }

    /// The data of `n` when it is this event and not an exception
    /// notification, else `None`.
    pub fn decode(&self, n: &crate::Notification) -> Option<Result<T, DecodeError>> {
        (self.decode)(n)
    }

    /// The reader, as a function.
    pub const fn reader(&self) -> fn(&crate::Notification) -> Option<Result<T, DecodeError>> {
        self.decode
    }
}

// By hand: the derives would ask `T` for the same.
impl<T> Clone for TypedEvent<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for TypedEvent<T> {}

impl<T> core::fmt::Debug for TypedEvent<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TypedEvent")
            .field("class", &self.class.name)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The event ID of OcaRoot's PropertyChanged.
const PROPERTY_CHANGED: EventId = EventId { level: 1, index: 1 };

/// The change `n` carries when it is a property-changed event (1.1) and
/// not an exception notification.
pub(crate) fn raw_change(
    n: &crate::Notification,
) -> Option<Result<PropertyChangedRaw<'_>, DecodeError>> {
    (n.event == PROPERTY_CHANGED && !n.exception).then(|| PropertyChangedRaw::parse(&n.data))
}

/// The new value, as a `T`, when `n` is a property-changed event for
/// property `id`; data that does not parse names no property, so is
/// `None` too.
pub(crate) fn changed<T: Decode>(
    n: &crate::Notification,
    id: PropertyId,
) -> Option<Result<T, DecodeError>> {
    let raw = raw_change(n)?.ok()?;
    (raw.property == id).then(|| raw.value_as())
}

/// One method as data, for tests: its class and ID, and a function
/// building its call on object `ono` from encoded inputs read from `r`
/// (an opaque last input is the rest of `r`, counted as one parameter);
/// the call's result is the typed answer encoded again.
#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug)]
pub struct CallCase {
    /// The class that defines the method.
    pub class: &'static ClassInfo,
    pub method: aes70_model::MethodId,
    /// `"Class.Method"`, as `aes70_device::testing::Echo::unsampled` names it.
    pub name: &'static str,
    #[allow(clippy::type_complexity)]
    pub build:
        fn(
            u32,
            &mut aes70_ocp1::Reader<'_>,
        )
            -> Result<Call<Result<alloc::vec::Vec<u8>, aes70_ocp1::EncodeError>>, DecodeError>,
}

/// `call` with its typed answer encoded again by `encode`.
#[cfg(feature = "test-support")]
pub(crate) fn answer_bytes<R: 'static>(
    call: Call<R>,
    encode: fn(&R, &mut alloc::vec::Vec<u8>) -> Result<(), aes70_ocp1::EncodeError>,
) -> Call<Result<alloc::vec::Vec<u8>, aes70_ocp1::EncodeError>> {
    call.map(move |value| {
        let mut out = alloc::vec::Vec::new();
        encode(&value, &mut out).map(|()| out)
    })
}
