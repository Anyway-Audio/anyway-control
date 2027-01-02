// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::{Context, Need};
use alloc::vec::Vec;
use anyway_control_model::{ClassInfo, MethodId, OcaStatus};
use anyway_control_ocp1::{Decode, EncodeError, Reader};

/// An object in the device's tree, as the device calls it. `Send`, so that
/// a device can be moved to the task or thread that serves it.
pub trait Object: core::any::Any + Send {
    /// The object's class.
    fn class(&self) -> &'static ClassInfo;

    /// Calls method `method` with `param_count` parameters encoded in
    /// `params`. `Ok(n)`: the call succeeded and wrote its `n` output
    /// parameters to `out`; `Err(status)`: it failed with that status.
    /// `DeviceError` can also mean the trait function ran (and acted) but
    /// its outputs could not be encoded; `out` is then left as it was.
    fn dispatch(
        &mut self,
        cx: &mut Context<'_>,
        method: MethodId,
        param_count: u8,
        params: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus>;

    /// Why the call just failed, in the object's own encoding: asked once
    /// after a [`Object::dispatch`] that answered `Err`, and kept for the
    /// session that called ([`Context::refused`]). None by default.
    fn reason(&mut self) -> Option<Vec<u8>> {
        None
    }

    /// The object as `Any`, to reach its concrete type.
    fn as_any_mut(&mut self) -> &mut dyn core::any::Any;

    /// What calling `method` on this object needs: the device's
    /// [`Authorizer`](crate::Authorizer) is asked with it before the lock
    /// check and before [`Object::dispatch`] runs, and by default refuses a
    /// session whose role does not meet it with `PermissionDenied`. The
    /// default is the rule of [`crate::method_access`] for the object's
    /// class: reads ([`crate::is_read`]) need [`Need::Read`], everyday
    /// changes [`Need::Operate`], everything else [`Need::Administer`]. An
    /// extension class overrides it to sort its own methods (to open a
    /// method that is not a read to viewers, or to close a read); keep the
    /// default for any method it does not mean to change, so that a method
    /// it does not know stays [`Need::Administer`].
    fn method_access(&self, method: MethodId) -> Need {
        crate::method_access(self.class(), method)
    }
}

/// The dispatch function of class trait `C`, given as `dyn C`: every
/// implementor of `OcaGain` implements `ClassDispatch<dyn OcaGain>` by
/// calling `generated::dispatch_oca_gain`. This is how [`impl_object!`](crate::impl_object)
/// reaches a class's dispatch function from the trait's name.
pub trait ClassDispatch<C: ?Sized> {
    /// Calls method `method` as an object of class `C`; see
    /// [`Object::dispatch`].
    fn dispatch_class(
        &mut self,
        cx: &mut Context<'_>,
        method: MethodId,
        param_count: u8,
        params: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus>;
}

/// Implements [`Object`] for a type: `impl_object!(Type, TraitName,
/// CLASS_INFO_STATIC)`, as in `impl_object!(MyGain, OcaGain,
/// anyway_control_model::OCA_GAIN)`. `Type` must implement `TraitName`, the
/// generated trait of the class, and the class's `ClassInfo` static names its
/// class. Calls go through the class's generated dispatch function.
#[macro_export]
macro_rules! impl_object {
    ($ty:ty, $class_trait:path, $class_info:expr $(, { $($more:tt)* })? $(,)?) => {
        impl $crate::Object for $ty {
            fn class(&self) -> &'static $crate::__private::ClassInfo {
                &$class_info
            }

            fn dispatch(
                &mut self,
                cx: &mut $crate::Context<'_>,
                method: $crate::__private::MethodId,
                param_count: u8,
                params: &[u8],
                out: &mut $crate::__private::Vec<u8>,
            ) -> ::core::result::Result<u8, $crate::__private::OcaStatus> {
                <Self as $crate::ClassDispatch<dyn $class_trait>>::dispatch_class(
                    self,
                    cx,
                    method,
                    param_count,
                    params,
                    out,
                )
            }

            fn as_any_mut(&mut self) -> &mut dyn ::core::any::Any {
                self
            }

            $($($more)*)?
        }
    };
}

// Helpers of the generated dispatch functions.

/// The reader over a call's parameters, when it gave at least the `needed`
/// ones; `ParameterError` otherwise.
pub(crate) fn inputs(param_count: u8, params: &[u8], needed: u8) -> Result<Reader<'_>, OcaStatus> {
    if param_count < needed {
        return Err(OcaStatus::ParameterError);
    }
    Ok(Reader::new(params))
}

/// The next input: `ParameterError` when no byte of it is there (a
/// parameter missing), `BadFormat` when its bytes do not decode (a
/// parameter in an invalid format: a value cut short, text that is not
/// UTF-8, an enum value the model does not list). The two statuses' meanings
/// are the model's (`OcaStatus`, Annex A of AES70-2-2024).
pub(crate) fn input<T: Decode>(r: &mut Reader<'_>) -> Result<T, OcaStatus> {
    let none_left = r.remaining() == 0;
    T::decode(r).map_err(|_| {
        if none_left {
            OcaStatus::ParameterError
        } else {
            OcaStatus::BadFormat
        }
    })
}

/// After the `typed` inputs: a call that gave exactly that many parameters
/// may have no bytes left, and one that claims more (extra parameters, or an
/// opaque last input) must have bytes left, since every OCP.1 value takes at
/// least one byte. Extra parameters that have bytes are ignored. Bytes
/// past the parameters given are `BadFormat`; parameters claimed with no
/// bytes for them are missing: `ParameterError`.
pub(crate) fn inputs_end(r: &Reader<'_>, param_count: u8, typed: u8) -> Result<(), OcaStatus> {
    let bytes_left = r.remaining() != 0;
    match (bytes_left, param_count > typed) {
        (true, false) => Err(OcaStatus::BadFormat),
        (false, true) => Err(OcaStatus::ParameterError),
        _ => Ok(()),
    }
}

/// Encodes `count` outputs to `out` with `encode`: `Ok(count)`, or
/// `DeviceError` with `out` cut back to its length before.
pub(crate) fn outputs(
    out: &mut Vec<u8>,
    count: u8,
    encode: impl FnOnce(&mut Vec<u8>) -> Result<(), EncodeError>,
) -> Result<u8, OcaStatus> {
    let start = out.len();
    match encode(out) {
        Ok(()) => Ok(count),
        Err(_) => {
            out.truncate(start);
            Err(OcaStatus::DeviceError)
        }
    }
}
