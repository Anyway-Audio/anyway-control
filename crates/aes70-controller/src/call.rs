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
        Call {
            target,
            method,
            param_count,
            params: Ok(params),
            decode: Box::new(decode),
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
