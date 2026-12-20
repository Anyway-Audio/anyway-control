// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

// The tests end a context's borrow of the event list with drop(cx).
#![allow(clippy::drop_non_drop)]

use anyway_control_device::testing::{Echo, Peer};
use anyway_control_device::{
    generated::*, impl_object, Context, Device, DeviceInfo, Limits, Object, RaisedEvent,
};
use anyway_control_model::{MethodId, OcaClassID, OcaDB, OcaStatus, PropertyId};
use anyway_control_ocp1::{Params, Rng};

struct G(f32);
impl OcaRoot for G {}
impl OcaWorker for G {}
impl OcaActuator for G {}
impl OcaGain for G {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 12.0))
    }
    fn set_gain(&mut self, cx: &mut Context<'_>, gain: OcaDB) -> Result<(), OcaStatus> {
        self.0 = gain;
        cx.property_changed(PropertyId { level: 4, index: 1 }, &gain);
        Ok(())
    }
}
impl_object!(G, OcaGain, anyway_control_model::OCA_GAIN);

/// Dispatches method `level`.`index` to `obj` as object 10001, through
/// `Object`: the status, or the output count and bytes.
fn call(
    obj: &mut dyn Object,
    level: u16,
    index: u16,
    param_count: u8,
    params: &[u8],
) -> Result<(u8, Vec<u8>), OcaStatus> {
    let mut ev = Vec::new();
    let mut cx = Context::for_test(10001, &mut ev);
    let mut out = Vec::new();
    let n = obj.dispatch(
        &mut cx,
        MethodId { level, index },
        param_count,
        params,
        &mut out,
    )?;
    Ok((n, out))
}

#[test]
fn object_reports_its_class() {
    let g = G(0.0);
    assert_eq!(g.class().name, "OcaGain");
}

#[test]
fn get_gain_encodes_three_floats() {
    let mut g = G(-6.0);
    // dispatch 4.1 with no parameters
    assert_eq!(
        call(&mut g, 4, 1, 0, &[]),
        Ok((
            3,
            vec![0xC0, 0xC0, 0, 0, 0xC2, 0xA0, 0, 0, 0x41, 0x40, 0, 0]
        ))
    );
}

#[test]
fn set_gain_decodes_and_extra_parameters_are_ignored() {
    let mut g = G(-6.0);
    // 3.0 dB, one extra parameter
    assert_eq!(
        call(&mut g, 4, 2, 2, &[0x40, 0x40, 0, 0, 0xFF]),
        Ok((0, vec![]))
    );
    assert_eq!(g.0, 3.0);
}

#[test]
fn set_gain_raises_property_changed() {
    let mut g = G(-6.0);
    let mut ev = Vec::new();
    let mut cx = Context::for_test(10001, &mut ev);
    let mut out = Vec::new();
    let id = MethodId { level: 4, index: 2 };
    assert_eq!(
        dispatch_oca_gain(&mut g, &mut cx, id, 1, &[0x40, 0x40, 0, 0], &mut out),
        Ok(0)
    );
    drop(cx);
    assert_eq!(
        ev,
        [RaisedEvent {
            emitter: 10001,
            event: anyway_control_model::EventId { level: 1, index: 1 },
            data: vec![0, 4, 0, 1, 0x40, 0x40, 0, 0, 1],
        }]
    );
}

/// A parameter missing is ParameterError; one whose bytes are cut short
/// is in an invalid format, BadFormat (the model's OcaStatus meanings,
/// AES70-2-2024 Annex A).
#[test]
fn too_few_or_short_parameters() {
    let mut g = G(-6.0);
    assert_eq!(call(&mut g, 4, 2, 0, &[]), Err(OcaStatus::ParameterError));
    assert_eq!(
        call(&mut g, 4, 2, 1, &[0x40, 0x40]),
        Err(OcaStatus::BadFormat)
    );
    assert_eq!(g.0, -6.0);
}

/// Bytes past the parameters given are an invalid format: BadFormat
/// (AES70-2-2024 Annex A, OcaStatus).
#[test]
fn bytes_beyond_the_stated_parameters_are_bad_format() {
    let mut g = G(-6.0);
    assert_eq!(
        call(&mut g, 4, 2, 1, &[0x40, 0x40, 0, 0, 0xFF]),
        Err(OcaStatus::BadFormat)
    );
    assert_eq!(call(&mut g, 4, 1, 0, &[0xFF]), Err(OcaStatus::BadFormat));
    assert_eq!(g.0, -6.0);
}

#[test]
fn levels_route_to_parents_and_unknown_is_bad_method() {
    let mut g = G(-6.0);
    assert_eq!(call(&mut g, 2, 8, 0, &[]), Err(OcaStatus::NotImplemented)); // OcaWorker.GetLabel default
    assert_eq!(call(&mut g, 4, 99, 0, &[]), Err(OcaStatus::BadMethod));
    assert_eq!(call(&mut g, 5, 1, 0, &[]), Err(OcaStatus::BadMethod));
    assert_eq!(call(&mut g, 0, 1, 0, &[]), Err(OcaStatus::BadMethod));
    assert_eq!(call(&mut g, 1, 99, 0, &[]), Err(OcaStatus::BadMethod));
}

/// A worker whose label cannot be encoded.
struct L;
impl OcaRoot for L {}
impl OcaWorker for L {
    fn get_label(&mut self, _cx: &mut Context<'_>) -> Result<String, OcaStatus> {
        // A string's count is 16 bits: this one cannot be encoded.
        Ok("x".repeat(70_000))
    }
}
impl_object!(L, OcaWorker, anyway_control_model::OCA_WORKER);

#[test]
fn unencodable_output_is_device_error_and_out_is_restored() {
    let mut ev = Vec::new();
    let mut cx = Context::for_test(10001, &mut ev);
    let mut out = vec![1, 2, 3];
    // OcaWorker.GetLabel
    let r = L.dispatch(&mut cx, MethodId { level: 2, index: 8 }, 0, &[], &mut out);
    assert_eq!(r, Err(OcaStatus::DeviceError));
    assert_eq!(out, [1, 2, 3]);
}

struct F(Option<(OcaClassID, u8, Vec<u8>)>);
impl OcaRoot for F {}
impl OcaWorker for F {}
// The model's methods with an opaque last input are all in deprecated classes.
#[allow(deprecated)]
impl OcaBlockFactory for F {
    fn define_proto_control_object(
        &mut self,
        _cx: &mut Context<'_>,
        class_identification: OcaClassID,
        rest_count: u8,
        rest: &[u8],
    ) -> Result<anyway_control_model::OcaProtoONo, OcaStatus> {
        self.0 = Some((class_identification, rest_count, rest.to_vec()));
        Ok(7)
    }
}

#[test]
fn opaque_last_input_gets_the_remaining_parameters() {
    let mut f = F(None);
    let mut ev = Vec::new();
    let mut cx = Context::for_test(5, &mut ev);
    let mut out = Vec::new();
    let id = MethodId { level: 3, index: 4 };
    // Class ID 1.1.1.5, then two opaque parameters.
    let params = [0, 4, 0, 1, 0, 1, 0, 1, 0, 5, 0xAA, 0xBB];
    assert_eq!(
        dispatch_oca_block_factory(&mut f, &mut cx, id, 3, &params, &mut out),
        Ok(1)
    );
    assert_eq!(out, [0, 0, 0, 7]);
    assert_eq!(
        f.0,
        Some((OcaClassID(vec![1, 1, 1, 5]), 2, vec![0xAA, 0xBB]))
    );
    // The opaque input itself is required.
    let mut f = F(None);
    assert_eq!(
        dispatch_oca_block_factory(&mut f, &mut cx, id, 1, &params[..10], &mut out),
        Err(OcaStatus::ParameterError)
    );
    assert_eq!(f.0, None);
}

#[test]
fn every_class_has_a_trait_and_dispatch() {
    let names: Vec<_> = anyway_control_model::CLASSES
        .iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names.len(), 123);
    assert_eq!(
        anyway_control_device::generated::class_traits_generated(),
        &names[..]
    );
}

/// Every method ID of every class, its own and inherited, reaches a trait
/// function: a do-nothing implementor answers NotImplemented to a method
/// without inputs and ParameterError to one with inputs given none.
#[test]
fn every_method_of_every_class_is_routed() {
    let mut checked = 0;
    for class in anyway_control_model::CLASSES {
        let mut level = Some(*class);
        while let Some(k) = level {
            for m in k.methods.iter().filter(|m| m.alias_of.is_none()) {
                let mut ev = Vec::new();
                let mut cx = Context::for_test(1, &mut ev);
                let mut out = Vec::new();
                let got = dispatch_default_by_class(class.name, &mut cx, m.id, 0, &[], &mut out);
                let want = if m.inputs.is_empty() {
                    OcaStatus::NotImplemented
                } else {
                    OcaStatus::ParameterError
                };
                assert_eq!(
                    got,
                    Some(Err(want)),
                    "{}: {}.{}",
                    class.name,
                    k.name,
                    m.name
                );
                checked += 1;
            }
            level = k.parent;
        }
    }
    assert!(checked > 1000, "{checked}");
    let mut ev = Vec::new();
    let mut cx = Context::for_test(1, &mut ev);
    let id = MethodId { level: 1, index: 1 };
    assert_eq!(
        dispatch_default_by_class("OcaNothing", &mut cx, id, 0, &[], &mut Vec::new()),
        None
    );
}

#[test]
fn alias_ids_answer_in_the_current_form() {
    assert!(anyway_control_device::PROVISIONAL[0].contains("deprecated"));
    // Every alias shares its ID with a current method, which takes the call.
    for class in anyway_control_model::CLASSES {
        for m in class.methods.iter().filter(|m| m.alias_of.is_some()) {
            let current = class
                .methods
                .iter()
                .find(|c| c.id == m.id && c.alias_of.is_none());
            assert!(current.is_some(), "{}.{}", class.name, m.name);
        }
    }
}

#[test]
fn claimed_parameters_without_bytes_are_a_parameter_error() {
    let mut g = G(-6.0);
    // Every OCP.1 value takes at least one byte.
    assert_eq!(call(&mut g, 4, 1, 1, &[]), Err(OcaStatus::ParameterError));
    assert_eq!(call(&mut g, 4, 2, 1, &[]), Err(OcaStatus::ParameterError));
    // Gain given, one more parameter claimed but no bytes for it.
    assert_eq!(
        call(&mut g, 4, 2, 2, &[0x40, 0x40, 0, 0]),
        Err(OcaStatus::ParameterError)
    );
    assert_eq!(g.0, -6.0);
}

#[test]
fn opaque_input_without_bytes_is_a_parameter_error() {
    let mut f = F(None);
    let mut ev = Vec::new();
    let mut cx = Context::for_test(5, &mut ev);
    let mut out = Vec::new();
    let id = MethodId { level: 3, index: 4 };
    // Class ID 1.1.1.5, and a claimed opaque parameter with no bytes.
    let params = [0, 4, 0, 1, 0, 1, 0, 1, 0, 5];
    assert_eq!(
        dispatch_oca_block_factory(&mut f, &mut cx, id, 2, &params, &mut out),
        Err(OcaStatus::ParameterError)
    );
    assert_eq!(f.0, None);
    assert!(out.is_empty());
}

#[test]
fn dispatch_rules_are_provisional() {
    let p = anyway_control_device::PROVISIONAL;
    assert!(p.iter().any(|r| r.contains("leftover bytes")), "{p:#?}");
    assert!(
        p.iter()
            .any(|r| r.contains("parameters beyond those a method takes are ignored")),
        "{p:#?}"
    );
    assert!(p.iter().any(|r| r.contains("no bytes")), "{p:#?}");
}

/// An `Echo` of class OcaGain in a device: SetGain is recorded with its
/// input as sent; GetGain answers three floats, and `answers` holds them as
/// the peer received them.
#[test]
fn echo_records_calls_and_answers_sampled_values() {
    let mut dev = Device::new(DeviceInfo::default(), Limits::default());
    let root = dev.root();
    let h = dev
        .add_at(
            root,
            20000,
            "echo",
            Echo::new(&anyway_control_model::OCA_GAIN, 7),
        )
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    let set = MethodId { level: 4, index: 2 };
    let get = MethodId { level: 4, index: 1 };
    let () = p.call(&mut dev, 20000, set, &(-6.0f32,)).unwrap();
    dev.with(h, |e, _| {
        assert_eq!(e.class().name, "OcaGain");
        assert_eq!(e.calls, [(set, vec![0xC0, 0xC0, 0, 0])]);
        assert_eq!(e.answers, [(set, vec![])]);
    });
    let got: (f32, f32, f32) = p.call(&mut dev, 20000, get, &()).unwrap();
    let mut bytes = Vec::new();
    got.encode_params(&mut bytes).unwrap();
    dev.with(h, |e, _| {
        assert_eq!(e.calls, [(set, vec![0xC0, 0xC0, 0, 0]), (get, vec![])]);
        assert_eq!(e.answers.len(), 2);
        assert_eq!(e.answers[1], (get, bytes));
    });
}

/// Every method of every class, its own and inherited, called on an `Echo`
/// of the class with sampled inputs: the inputs are recorded as sent (an
/// opaque last input as its raw bytes), and the answer is the outputs
/// recorded in `answers`, or NotImplemented exactly for the methods
/// `Echo::unsampled` lists.
#[test]
fn echo_answers_every_method_of_every_class() {
    let mut rng = Rng::new(3);
    let (mut answered, mut refused) = (0, 0);
    let mut unsampled_seen = std::collections::BTreeSet::new();
    for class in anyway_control_model::CLASSES {
        let mut level = Some(*class);
        while let Some(k) = level {
            for m in k.methods.iter().filter(|m| m.alias_of.is_none()) {
                let site = format!("{}.{}", k.name, m.name);
                let mut params = Vec::new();
                let mut ok = true;
                for (i, input) in m.inputs.iter().enumerate() {
                    let last = i + 1 == m.inputs.len();
                    match (&input.ty, last) {
                        // An opaque input gets fixed bytes: it must not be empty.
                        (anyway_control_model::TypeDesc::Opaque(_), true) => {
                            params.extend([0xAA, 0xBB])
                        }
                        (ty, _) => match anyway_control_ocp1::sample(ty, &mut rng) {
                            Some(b) => params.extend(b),
                            None => ok = false,
                        },
                    }
                }
                if !ok {
                    continue;
                }
                let count = u8::try_from(m.inputs.len()).unwrap();
                let mut echo = Echo::new(class, 11);
                let mut ev = Vec::new();
                let mut cx = Context::for_test(1, &mut ev);
                let mut out = Vec::new();
                let got = echo.dispatch(&mut cx, m.id, count, &params, &mut out);
                drop(cx);
                assert_eq!(echo.calls, [(m.id, params)], "{}: {site}", class.name);
                if Echo::unsampled().contains(&site.as_str()) {
                    assert_eq!(
                        got,
                        Err(OcaStatus::NotImplemented),
                        "{}: {site}",
                        class.name
                    );
                    assert!(echo.answers.is_empty(), "{}: {site}", class.name);
                    unsampled_seen.insert(site);
                    refused += 1;
                } else {
                    let n = u8::try_from(m.outputs.len()).unwrap();
                    assert_eq!(got, Ok(n), "{}: {site}", class.name);
                    assert_eq!(echo.answers, [(m.id, out)], "{}: {site}", class.name);
                    answered += 1;
                }
            }
            level = k.parent;
        }
    }
    assert!(answered > 1000, "{answered}");
    assert!(refused > 0, "{refused}");
    // Every listed method was reached by some class.
    let listed: std::collections::BTreeSet<String> =
        Echo::unsampled().iter().map(|s| s.to_string()).collect();
    assert_eq!(unsampled_seen, listed);
}

/// The methods an `Echo` cannot answer, because `sample` cannot draw one of
/// their outputs: pinned, so a change to the model or to `sample` shows.
#[test]
fn echo_unsampled_methods_are_pinned() {
    let list = Echo::unsampled();
    assert_eq!(list.len(), 2, "{list:#?}");
    // Both answer a list of a struct holding an OcaAnyValue.
    assert_eq!(
        list,
        ["OcaLibrary.GetVolumes", "OcaStreamConnector.GetStreams"]
    );
}
