#![no_std]
extern crate alloc;

#[rustfmt::skip]
mod generated;

pub use generated::types::*;

/// A map carried as its entries in wire order (`OcaMap<K, V>`).
#[derive(Clone, Debug, PartialEq)]
pub struct OcaMap<K, V>(pub alloc::vec::Vec<(K, V)>);

/// A map whose keys may repeat, carried as its entries in wire order
/// (`OcaMultiMap<K, V>`).
#[derive(Clone, Debug, PartialEq)]
pub struct OcaMultiMap<K, V>(pub alloc::vec::Vec<(K, V)>);

/// A value of one of two types (`OcaVariant<A, B>`).
#[derive(Clone, Debug, PartialEq)]
pub enum OcaVariant<A, B> {
    First(A),
    Second(B),
}

/// A number that names no item of the enum it was converted to; the error type
/// of every generated `TryFrom`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownValue(pub u32);
