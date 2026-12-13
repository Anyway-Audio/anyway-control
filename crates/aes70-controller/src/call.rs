// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_model::MethodId;
use aes70_ocp1::{DecodeError, EncodeError, Params};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::fmt;

/// Turns an answer's parameter count and bytes into the typed result.
pub(crate) type Decoder<R> = Box<dyn Fn(u8, &[u8]) -> Result<R, DecodeError> + Send>;

/// One command to send: its target, method and encoded parameters, and how
/// to decode its answer as an `R`. Hand it to
/// [`Connection::send`](crate::Connection::send).
pub struct Call<R> {
    /// The object number the command is for.
    pub target: u32,
    pub method: MethodId,
    /// How many parameters the encoded bytes hold.
    pub param_count: u8,
    /// The encoded parameters, or why they did not encode (reported by
    /// `send`).
    params: Result<Vec<u8>, EncodeError>,
    decode: Decoder<R>,
}

impl<R> Call<R> {
    /// A call whose parameters are `params`, encoded now; an encoding
    /// failure is reported when the call is sent. `decode` takes the
    /// answer's parameter count and bytes.
    pub fn new<P: Params>(
        target: u32,
        method: MethodId,
        params: &P,
        decode: impl Fn(u8, &[u8]) -> Result<R, DecodeError> + Send + 'static,
    ) -> Call<R> {
        let mut bytes = Vec::new();
        let params = params.encode_params(&mut bytes).map(|()| bytes);
        Call {
            target,
            method,
            param_count: P::COUNT,
            params,
            decode: Box::new(decode),
        }
    }

    /// A call whose parameters are already encoded: `param_count` values
    /// in `params`, sent as they are.
    pub fn raw(
        target: u32,
        method: MethodId,
        param_count: u8,
        params: Vec<u8>,
        decode: impl Fn(u8, &[u8]) -> Result<R, DecodeError> + Send + 'static,
    ) -> Call<R> {
        Call::encoded(target, method, param_count, Ok(params), decode)
    }

    /// A call whose parameters were encoded already, or failed to; a
    /// failure is reported when the call is sent.
    pub(crate) fn encoded(
        target: u32,
        method: MethodId,
        param_count: u8,
        params: Result<Vec<u8>, EncodeError>,
        decode: impl Fn(u8, &[u8]) -> Result<R, DecodeError> + Send + 'static,
    ) -> Call<R> {
        Call {
            target,
            method,
            param_count,
            params,
            decode: Box::new(decode),
        }
    }

    /// A call whose parameters are `params`, encoded now, followed by
    /// `rest_count` more already encoded in `rest` (a trailing input with
    /// no fixed layout). Too many parameters in all fail as `params` that
    /// do not encode would.
    pub(crate) fn with_rest<P: Params>(
        target: u32,
        method: MethodId,
        params: &P,
        rest_count: u8,
        rest: &[u8],
        decode: impl Fn(u8, &[u8]) -> Result<R, DecodeError> + Send + 'static,
    ) -> Call<R> {
        let mut call = Call::new(target, method, params, decode);
        match P::COUNT.checked_add(rest_count) {
            Some(count) => {
                call.param_count = count;
                if let Ok(bytes) = &mut call.params {
                    bytes.extend_from_slice(rest);
                }
            }
            None => {
                call.params = Err(EncodeError::TooLong {
                    what: "parameters",
                    len: usize::from(P::COUNT) + usize::from(rest_count),
                });
            }
        }
        call
    }

    /// The same call with its result passed through `f`.
    pub(crate) fn map<S>(self, f: impl Fn(R) -> S + Send + 'static) -> Call<S>
    where
        R: 'static,
    {
        let decode = self.decode;
        Call {
            target: self.target,
            method: self.method,
            param_count: self.param_count,
            params: self.params,
            decode: Box::new(move |count, bytes| decode(count, bytes).map(&f)),
        }
    }

    /// The encoded parameters and the decoder.
    pub(crate) fn into_parts(self) -> (Result<Vec<u8>, EncodeError>, Decoder<R>) {
        (self.params, self.decode)
    }
}

impl<R> fmt::Debug for Call<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Call")
            .field("target", &self.target)
            .field("method", &self.method)
            .field("param_count", &self.param_count)
            .field("params", &self.params)
            .finish_non_exhaustive()
    }
}
