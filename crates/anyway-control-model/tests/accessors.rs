// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use anyway_control_model::{Getter, MethodId, Setter, CLASSES};

#[test]
fn gain_links() {
    let p = &anyway_control_model::OCA_GAIN.properties[0];
    assert_eq!(p.name, "Gain");
    assert_eq!(
        p.getter,
        Some(Getter {
            method: MethodId { level: 4, index: 1 },
            value: 0,
            min: Some(1),
            max: Some(2)
        })
    );
    assert_eq!(
        p.setter,
        Some(Setter {
            method: MethodId { level: 4, index: 2 }
        })
    );
}

#[test]
fn role_is_read_only() {
    let p = anyway_control_model::OCA_ROOT
        .properties
        .iter()
        .find(|p| p.name == "Role")
        .unwrap();
    assert_eq!(
        p.getter.map(|g| g.method),
        Some(MethodId { level: 1, index: 5 })
    );
    assert_eq!(p.setter, None);
}

#[test]
fn block_members_read_by_get_action_objects() {
    let block = &anyway_control_model::OCA_BLOCK;
    for name in ["ActionObjects", "Members"] {
        let p = block.properties.iter().find(|p| p.name == name).unwrap();
        assert_eq!(
            p.getter,
            Some(Getter {
                method: MethodId { level: 3, index: 5 },
                value: 0,
                min: None,
                max: None
            }),
            "{name}"
        );
        assert_eq!(p.setter, None, "{name}");
    }
}

#[test]
fn renamed_accessors_linked_by_override() {
    let p = anyway_control_model::OCA_FILTER_PARAMETRIC
        .properties
        .iter()
        .find(|p| p.name == "InBandGain")
        .unwrap();
    assert_eq!(
        p.getter,
        Some(Getter {
            method: MethodId { level: 4, index: 7 },
            value: 0,
            min: Some(1),
            max: Some(2)
        })
    );
    assert_eq!(
        p.setter,
        Some(Setter {
            method: MethodId { level: 4, index: 8 }
        })
    );
}

#[test]
fn unlinked_list_is_pinned() {
    let mut unlinked: Vec<String> = CLASSES
        .iter()
        .flat_map(|c| {
            c.properties
                .iter()
                .filter(|p| p.getter.is_none())
                .map(move |p| format!("{}.{}\n", c.name, p.name))
        })
        .collect();
    unlinked.sort();
    let found: String = unlinked.concat();
    assert_eq!(found, include_str!("unlinked_properties.txt"));
}
