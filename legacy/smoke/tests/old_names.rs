// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Code written against the old names builds and gives the new crates'
//! own types and values.

// A macro_export macro through the glob re-export of the shim.
#[allow(unused_imports)]
use aes70_device::impl_object;

fn same_type<T>(_: &T, _: &T) {}

#[test]
fn model_is_the_new_crate() {
    assert_eq!(aes70_model::OCA_VERSION, anyway_control_model::OCA_VERSION);
    assert_eq!(aes70_model::ROOT_BLOCK_ONO, 100);
    let old = aes70_model::OcaMap::<u8, u8>(vec![(1, 2)]);
    let new = anyway_control_model::OcaMap::<u8, u8>(vec![(1, 2)]);
    same_type(&old, &new);
    assert_eq!(old, new);
    // A static of the model, by both names, is the same item.
    assert!(std::ptr::eq(
        &aes70_model::OCA_GAIN,
        &anyway_control_model::OCA_GAIN
    ));
}

#[test]
fn ocp1_and_device_reach_the_model() {
    assert_eq!(aes70_ocp1::DEFAULT_MAX_PDU_LEN, anyway_control_ocp1::DEFAULT_MAX_PDU_LEN);
    // A device built through the old name: the feature std and test-support were forwarded.
    let _: Option<aes70_device::Block> = None;
    let _: Option<aes70_device::Device> = None;
}


#[test]
fn controller_is_the_client() {
    let old = aes70_controller::Limits::default();
    let new = anyway_control_client::Limits::default();
    same_type(&old, &new);
    assert_eq!(old.max_pdu_len, new.max_pdu_len);
    let id = aes70_controller::Identity::default();
    let _: &anyway_control_client::Identity = &id;
}

#[test]
fn net_and_web() {
    // A type crossing the old/new boundary: the old shim's Client is the new one.
    fn takes_new(_: Option<anyway_control_net::controller::Client>) {}
    let none: Option<aes70_net::controller::Client> = None;
    takes_new(none);
    // The web crate's own re-export of the client is the same crate as the shim of it.
    let _: Option<aes70_web::controller::Limits> = None;
    let _: Option<aes70_controller::Limits> = None;
    let _ = std::any::type_name::<aes70_web::Engine>();
}
