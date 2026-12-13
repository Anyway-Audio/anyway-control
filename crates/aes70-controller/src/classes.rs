// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Naming the class of an object a device reports, including classes the
//! model does not know.

use aes70_model::{class_by_id, ClassInfo, OCA_ROOT};

/// The class [`resolve_class`] found for a class ID.
#[derive(Clone, Copy, Debug)]
pub struct Resolved {
    /// The class with the ID, or the nearest one the model knows.
    pub class: &'static ClassInfo,
    /// True when `class` has exactly the ID asked about; false for a
    /// class the model does not know (a maker's own subclass, say), named
    /// by its nearest known ancestor.
    pub exact: bool,
}

/// The class with this ID, else the longest known prefix of it; OcaRoot when nothing matches.
pub fn resolve_class(id: &[u16]) -> Resolved {
    if let Some(class) = class_by_id(id) {
        return Resolved { class, exact: true };
    }
    let class = (1..id.len())
        .rev()
        .find_map(|len| class_by_id(&id[..len]))
        .unwrap_or(&OCA_ROOT);
    Resolved {
        class,
        exact: false,
    }
}
