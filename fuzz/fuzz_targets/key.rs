// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A device key for the targets and the seeds: always the same, and worth
//! nothing.

use anyway_control_net::secure::trust::rand_core::{TryCryptoRng, TryRng};
use anyway_control_net::secure::trust::DeviceKey;
use std::convert::Infallible;

/// Not random, so that a run can be done again: the key is worth nothing.
struct Count(u8);

impl TryRng for Count {
    type Error = Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut b = [0; 4];
        self.try_fill_bytes(&mut b).map(|()| u32::from_le_bytes(b))
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut b = [0; 8];
        self.try_fill_bytes(&mut b).map(|()| u64::from_le_bytes(b))
    }
    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), Infallible> {
        for b in out {
            self.0 = self.0.wrapping_add(1);
            *b = self.0;
        }
        Ok(())
    }
}

impl TryCryptoRng for Count {}

pub fn made_up() -> DeviceKey {
    DeviceKey::generate(&mut Count(0))
}
