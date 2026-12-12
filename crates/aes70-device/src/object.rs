use crate::Context;
use aes70_model::{ClassInfo, MethodId, OcaStatus};
use alloc::vec::Vec;

/// An object in the device's tree, as the device calls it.
pub trait Object: core::any::Any {
    /// The object's class.
    fn class(&self) -> &'static ClassInfo;

    /// Calls method `method` with `param_count` parameters encoded in
    /// `params`. `Ok(n)`: the call succeeded and wrote its `n` output
    /// parameters to `out`; `Err(status)`: it failed with that status.
    fn dispatch(
        &mut self,
        cx: &mut Context<'_>,
        method: MethodId,
        param_count: u8,
        params: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus>;

    /// The object as `Any`, to reach its concrete type.
    fn as_any_mut(&mut self) -> &mut dyn core::any::Any;
}
