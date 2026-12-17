// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use anyway_control_model::object_numbers as n;

#[test]
fn manager_numbers() {
    assert_eq!(n::DEVICE_MANAGER, 1);
    assert_eq!(n::SUBSCRIPTION_MANAGER, 4);
    assert_eq!(anyway_control_model::ROOT_BLOCK_ONO, 100);
}
