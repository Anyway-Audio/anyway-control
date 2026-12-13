// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use aes70_model::object_numbers as n;

#[test]
fn manager_numbers() {
    assert_eq!(n::DEVICE_MANAGER, 1);
    assert_eq!(n::SUBSCRIPTION_MANAGER, 4);
    assert_eq!(aes70_model::ROOT_BLOCK_ONO, 100);
}
