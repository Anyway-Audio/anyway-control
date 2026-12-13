// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! `resolve_class`: exact IDs, a maker's subclass, and IDs the model has
//! no prefix of.

use aes70_controller::resolve_class;

#[test]
fn resolves_exact_and_prefix() {
    let gain = resolve_class(&[1, 1, 1, 5]);
    assert!(gain.exact);
    assert_eq!(gain.class.name, "OcaGain");
    // A maker's subclass of OcaGain.
    let r = resolve_class(&[1, 1, 1, 5, 0xFFFF, 0x1234, 1]);
    assert_eq!((r.class.name, r.exact), ("OcaGain", false));
    let none = resolve_class(&[9, 9]);
    assert_eq!((none.class.name, none.exact), ("OcaRoot", false));
    let empty = resolve_class(&[]);
    assert_eq!((empty.class.name, empty.exact), ("OcaRoot", false));
    let root = resolve_class(&[1]);
    assert_eq!((root.class.name, root.exact), ("OcaRoot", true));
}
