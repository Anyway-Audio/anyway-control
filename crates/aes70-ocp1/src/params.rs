// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use crate::{Decode, DecodeError, Encode, EncodeError, Reader};
use alloc::vec::Vec;

/// A method's or event's parameters as a tuple of 0 to 12 values.
pub trait Params: Sized {
    /// How many parameters the tuple holds.
    const COUNT: u8;
    fn encode_params(&self, out: &mut Vec<u8>) -> Result<(), EncodeError>;
    /// The first argument is the message's parameter count. Fewer than `COUNT` is an
    /// error; more is allowed and the bytes after the last expected value are ignored.
    fn decode_params(found: u8, bytes: &[u8]) -> Result<Self, DecodeError>;
}

fn check_count(expected: u8, found: u8) -> Result<(), DecodeError> {
    if found < expected {
        return Err(DecodeError::ParameterCount { expected, found });
    }
    Ok(())
}

impl Params for () {
    const COUNT: u8 = 0;

    fn encode_params(&self, _out: &mut Vec<u8>) -> Result<(), EncodeError> {
        Ok(())
    }

    fn decode_params(found: u8, bytes: &[u8]) -> Result<Self, DecodeError> {
        if found == 0 && !bytes.is_empty() {
            return Err(DecodeError::TrailingBytes);
        }
        Ok(())
    }
}

macro_rules! tuple_params {
    ($($T:ident $i:tt),+) => {
        impl<$($T: Encode + Decode),+> Params for ($($T,)+) {
            const COUNT: u8 = [$(stringify!($T)),+].len() as u8;

            fn encode_params(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
                // An unsized array has no count: only the last may be one.
                let unsized_at = [$(self.$i.is_unsized_array()),+];
                if unsized_at[..unsized_at.len() - 1].contains(&true) {
                    return Err(EncodeError::UnsizedArrayNotLast);
                }
                $(self.$i.encode(out)?;)+
                Ok(())
            }

            fn decode_params(found: u8, bytes: &[u8]) -> Result<Self, DecodeError> {
                check_count(Self::COUNT, found)?;
                let mut r = Reader::new(bytes);
                let value = ($($T::decode(&mut r)?,)+);
                if found == Self::COUNT && r.remaining() != 0 {
                    return Err(DecodeError::TrailingBytes);
                }
                Ok(value)
            }
        }
    };
}

tuple_params!(A 0);
tuple_params!(A 0, B 1);
tuple_params!(A 0, B 1, C 2);
tuple_params!(A 0, B 1, C 2, D 3);
tuple_params!(A 0, B 1, C 2, D 3, E 4);
tuple_params!(A 0, B 1, C 2, D 3, E 4, F 5);
tuple_params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuple_params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
tuple_params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
tuple_params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
tuple_params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
tuple_params!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);
