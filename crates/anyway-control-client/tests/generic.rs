// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Generic access: reading, writing and calling on any object through the
//! class tables, with dynamic values, against a real device (`Link`), an
//! `Echo` of every class, and a `Script` for what is never transmitted.

mod support;

use anyway_control_client::generated::calls::{oca_block, oca_block_factory, oca_gain};
use anyway_control_client::generic::{
    class_of, invoke, invoke_with_rest, members, method_by_name, properties, property_by_id,
    property_by_name, read, role_of, write, Member, Reading,
};
use anyway_control_client::{Call, Connection, Error, Event, Limits};
use anyway_control_device::controls::Gain;
use anyway_control_device::testing::Echo;
use anyway_control_device::{Device, DeviceInfo};
use anyway_control_model::{
    ClassInfo, OcaClassID, OcaStatus, PropertyId, PropertyInfo, CLASSES, OCA_BLOCK,
    OCA_DEVICE_MANAGER, OCA_GAIN, OCA_ROOT,
};
use anyway_control_ocp1::{encode_value, DecodeError, EncodeError, Value};
use support::{Link, Script};

/// Where `amp` puts its gain, and each Echo goes.
const ONO: u32 = 4096;

/// A device whose root block holds one gain, "Main", -80 to +12 dB, at 0 dB.
fn amp() -> Link {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = dev
        .add(dev.root(), "Main", Gain::new("Main", -80.0..=12.0, 0.0))
        .unwrap();
    assert_eq!(gain.ono(), ONO);
    Link::new(dev, Limits::default())
}

/// Sends `call` over `link` and takes its answer.
fn run<R>(link: &mut Link, call: Call<R>) -> Result<R, Error> {
    let token = link.conn.send(call, link.now)?;
    link.pump();
    match link.conn.poll_event() {
        Some(Event::Answer { id, result }) if id == token.id() => token.finish(result),
        other => panic!("no answer: {other:?}"),
    }
}

fn prop(class: &'static ClassInfo, name: &str) -> &'static PropertyInfo {
    property_by_name(class, name).unwrap_or_else(|| panic!("{}.{name}", class.name))
}

#[test]
fn reads_gain_with_limits() {
    let mut link = amp();
    let gain = prop(&OCA_GAIN, "Gain");
    let reading = run(&mut link, read(ONO, &OCA_GAIN, gain).unwrap()).unwrap();
    assert_eq!(
        reading,
        Reading {
            value: Value::F32(0.0),
            min: Some(Value::F32(-80.0)),
            max: Some(Value::F32(12.0)),
        }
    );
}

#[test]
fn writes_gain() {
    let mut link = amp();
    let gain = prop(&OCA_GAIN, "Gain");
    let call = write(ONO, &OCA_GAIN, gain, &Value::F32(-6.0)).unwrap();
    assert_eq!(call.param_count, 1);
    assert_eq!(run(&mut link, call), Ok(()));
    assert_eq!(
        run(&mut link, oca_gain::get_gain(ONO)),
        Ok((-6.0, -80.0, 12.0))
    );
    // Out of range: the device's refusal comes back as it is.
    let call = write(ONO, &OCA_GAIN, gain, &Value::F32(99.0)).unwrap();
    assert_eq!(
        run(&mut link, call),
        Err(Error::Status(OcaStatus::ParameterOutOfRange))
    );
}

#[test]
fn write_wrong_type_is_encode_error() {
    let mut conn = Connection::new(
        {
            let mut limits = Limits::default();
            limits.keep_alive_ms = 60_000;
            limits
        },
        0,
    );
    let gain = prop(&OCA_GAIN, "Gain");
    let call = write(ONO, &OCA_GAIN, gain, &Value::String("loud".into())).unwrap();
    assert_eq!(
        conn.send(call, 0).map(|_| ()),
        Err(Error::Encode(EncodeError::Untyped))
    );
    // Wrong input counts for `invoke` fail the same way.
    let (_, set_gain) = method_by_name(&OCA_GAIN, "SetGain").unwrap();
    for inputs in [&[][..], &[Value::F32(0.0), Value::F32(1.0)][..]] {
        assert_eq!(
            conn.send(invoke(ONO, set_gain, inputs), 0).map(|_| ()),
            Err(Error::Encode(EncodeError::Untyped))
        );
    }
    let mut script = Script::new();
    assert!(script.read(&mut conn).is_empty(), "nothing transmitted");
}

#[test]
fn read_only_property_has_no_writer() {
    let role = prop(&OCA_GAIN, "Role");
    assert!(role.getter.is_some());
    assert!(write(ONO, &OCA_GAIN, role, &Value::String("x".into())).is_none());
    // A property of another class, not of this one or its ancestors.
    let members = prop(&OCA_BLOCK, "ActionObjects");
    assert!(read(ONO, &OCA_GAIN, members).is_none());
}

#[test]
fn inherited_property_reads_through_child() {
    let mut link = amp();
    let role = prop(&OCA_GAIN, "role");
    assert_eq!(role.id, PropertyId { level: 1, index: 5 });
    let reading = run(&mut link, read(ONO, &OCA_GAIN, role).unwrap()).unwrap();
    assert_eq!(
        reading,
        Reading {
            value: Value::String("Main".into()),
            min: None,
            max: None,
        }
    );
    assert_eq!(run(&mut link, role_of(ONO)), Ok("Main".into()));
    assert_eq!(run(&mut link, class_of(ONO)), Ok(vec![1, 1, 1, 5]));
}

#[test]
fn invoke_by_name() {
    let mut link = amp();
    let (class, get_gain) = method_by_name(&OCA_GAIN, "GetGain").unwrap();
    assert_eq!((class.name, get_gain.name), ("OcaGain", "GetGain"));
    assert_eq!(
        run(&mut link, invoke(ONO, get_gain, &[])),
        Ok(vec![Value::F32(0.0), Value::F32(-80.0), Value::F32(12.0)])
    );
    let (class, set_gain) = method_by_name(&OCA_GAIN, "OcaGain.SetGain").unwrap();
    assert_eq!((class.name, set_gain.name), ("OcaGain", "SetGain"));
    assert_eq!(
        run(&mut link, invoke(ONO, set_gain, &[Value::F32(-3.0)])),
        Ok(vec![])
    );
    assert_eq!(
        run(&mut link, oca_gain::get_gain(ONO)),
        Ok((-3.0, -80.0, 12.0))
    );
    // An ancestor's method, by either spelling, any case.
    let (class, get_role) = method_by_name(&OCA_GAIN, "ocaroot.getrole").unwrap();
    assert_eq!((class.name, get_role.name), ("OcaRoot", "GetRole"));
    assert!(core::ptr::eq(
        get_role,
        method_by_name(&OCA_GAIN, "GetRole").unwrap().1
    ));
    assert_eq!(
        run(&mut link, invoke(ONO, get_role, &[])),
        Ok(vec![Value::String("Main".into())])
    );
    // Not a method of the class, nor a class of its line.
    assert!(method_by_name(&OCA_GAIN, "GetMembers").is_none());
    assert!(method_by_name(&OCA_GAIN, "OcaBlock.GetRole").is_none());
    assert!(method_by_name(&OCA_GAIN, "OcaGain.").is_none());
    // An old name finds the current method.
    let (_, old) = method_by_name(&OCA_BLOCK, "GetMembers").unwrap();
    assert_eq!(old.name, "GetActionObjects");
}

#[test]
fn members_of_root() {
    let mut link = amp();
    let root = link.dev.root().ono();
    let got = run(&mut link, members(root)).unwrap();
    assert!(got.contains(&Member {
        ono: ONO,
        class_id: vec![1, 1, 1, 5],
    }));
    let typed = run(&mut link, oca_block::get_action_objects(root)).unwrap();
    let want: Vec<Member> = typed
        .into_iter()
        .map(|m| Member {
            ono: m.o_no,
            class_id: m.class_identification.class_id.0,
        })
        .collect();
    assert_eq!(got, want);
    assert_eq!(run(&mut link, class_of(root)), Ok(vec![1, 1, 3]));
}

#[test]
fn short_answer_is_decode_error() {
    let mut conn = Connection::new(Limits::default(), 0);
    let mut script = Script::new();
    let gain = prop(&OCA_GAIN, "Gain");
    let token = conn.send(read(ONO, &OCA_GAIN, gain).unwrap(), 0).unwrap();
    let sent = script.read(&mut conn);
    // Two of GetGain's three outputs.
    let mut two = Vec::new();
    two.extend((-6.0f32).to_be_bytes());
    two.extend((-80.0f32).to_be_bytes());
    conn.receive(&Script::answer(sent[0].handle, 0, 2, &two), 0);
    let Some(Event::Answer { result, .. }) = conn.poll_event() else {
        panic!("no answer")
    };
    assert_eq!(
        token.finish(result),
        Err(Error::Decode(DecodeError::ParameterCount {
            expected: 3,
            found: 2
        }))
    );
    // Three claimed, two sent.
    let token = conn.send(read(ONO, &OCA_GAIN, gain).unwrap(), 0).unwrap();
    let sent = script.read(&mut conn);
    conn.receive(&Script::answer(sent[0].handle, 0, 3, &two), 0);
    let Some(Event::Answer { result, .. }) = conn.poll_event() else {
        panic!("no answer")
    };
    assert_eq!(
        token.finish(result),
        Err(Error::Decode(DecodeError::UnexpectedEnd))
    );
    // A fourth, extra output is ignored.
    let token = conn.send(read(ONO, &OCA_GAIN, gain).unwrap(), 0).unwrap();
    let sent = script.read(&mut conn);
    let mut four = two.clone();
    four.extend(12.0f32.to_be_bytes());
    four.extend([1, 2, 3]);
    conn.receive(&Script::answer(sent[0].handle, 0, 4, &four), 0);
    let Some(Event::Answer { result, .. }) = conn.poll_event() else {
        panic!("no answer")
    };
    assert_eq!(
        token.finish(result),
        Ok(Reading {
            value: Value::F32(-6.0),
            min: Some(Value::F32(-80.0)),
            max: Some(Value::F32(12.0)),
        })
    );
}

#[test]
fn lookups() {
    // Root's properties first, the class's own last, no old names.
    let all = properties(&OCA_GAIN);
    assert!(core::ptr::eq(
        *all.first().unwrap(),
        OCA_ROOT
            .properties
            .iter()
            .find(|p| p.alias_of.is_none())
            .unwrap()
    ));
    assert_eq!(all.last().unwrap().name, "Gain");
    assert!(all.iter().all(|p| p.alias_of.is_none()));
    let root_count = OCA_ROOT
        .properties
        .iter()
        .filter(|p| p.alias_of.is_none())
        .count();
    assert_eq!(properties(&OCA_ROOT).len(), root_count);
    assert_eq!(property_by_name(&OCA_GAIN, "GAIN").unwrap().name, "Gain");
    assert!(property_by_name(&OCA_GAIN, "Nope").is_none());
    let gain = property_by_id(&OCA_GAIN, PropertyId { level: 4, index: 1 }).unwrap();
    assert_eq!(gain.name, "Gain");
    assert!(property_by_id(&OCA_GAIN, PropertyId { level: 9, index: 1 }).is_none());
    // Every old property name finds its current one, by name and by ID.
    let mut aliases = 0;
    for class in CLASSES {
        for old in class.properties.iter().filter(|p| p.alias_of.is_some()) {
            let current = property_by_name(class, old.name).unwrap();
            assert_eq!(
                Some(current.name),
                old.alias_of,
                "{}.{}",
                class.name,
                old.name
            );
            assert!(current.alias_of.is_none());
            assert!(core::ptr::eq(
                current,
                property_by_id(class, old.id).unwrap()
            ));
            aliases += 1;
        }
    }
    assert!(aliases > 0, "the model has old property names");
}

/// The class among `class` and its ancestors that defines method `p`'s getter.
fn getter_class(class: &'static ClassInfo, p: &PropertyInfo) -> &'static ClassInfo {
    let id = p.getter.unwrap().method;
    let mut level = Some(class);
    while let Some(k) = level {
        if k.methods.iter().any(|m| m.id == id) {
            return k;
        }
        level = k.parent;
    }
    panic!("no getter for {}", p.name);
}

#[test]
fn every_linked_getter_decodes_against_echo() {
    let (mut ok, mut by_device, mut refused, mut compared, mut by_invoke) = (0, 0, 0, 0, 0);
    for (seed, class) in (1u64..).zip(CLASSES.iter()) {
        let mut dev = Device::new(
            DeviceInfo::default(),
            anyway_control_device::Limits::default(),
        );
        let root = dev.root();
        let h = dev
            .add_at(root, ONO, "echo", Echo::new(class, seed))
            .unwrap();
        let mut link = Link::new(dev, Limits::default());
        for p in properties(class) {
            let Some(getter) = p.getter else { continue };
            let name = format!("{}.{}", class.name, p.name);
            let defining = getter_class(class, p);
            let method = defining
                .methods
                .iter()
                .find(|m| m.id == getter.method && m.alias_of.is_none())
                .unwrap();
            let call = read(ONO, class, p).unwrap_or_else(|| panic!("{name}: no reader"));
            assert_eq!((call.target, call.method), (ONO, getter.method), "{name}");
            let before = link.dev.with(h, |e, _| e.answers.len());
            let result = run(&mut link, call);
            if getter.method.level == 1 {
                // OcaRoot's methods are the device's own.
                result.unwrap_or_else(|e| panic!("{name}: {e:?}"));
                by_device += 1;
                continue;
            }
            let method_name = format!("{}.{}", defining.name, method.name);
            if Echo::unsampled().contains(&method_name.as_str()) {
                assert_eq!(
                    result,
                    Err(Error::Status(OcaStatus::NotImplemented)),
                    "{name}"
                );
                refused += 1;
                continue;
            }
            let reading = result.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let answers = link.dev.with(h, |e, _| e.answers.clone());
            assert_eq!(answers.len(), before + 1, "{name}");
            let (id, bytes) = answers.last().unwrap();
            assert_eq!(*id, getter.method, "{name}");
            // When the outputs are exactly value, min and max in that
            // order, they re-encode to the bytes the Echo answered.
            // When they are not, every output is checked through invoke.
            let picked = [Some(getter.value), getter.min, getter.max];
            let picked: Vec<u8> = picked.iter().flatten().copied().collect();
            let in_order: Vec<u8> = (0..method.outputs.len() as u8).collect();
            if picked == in_order {
                let mut again = Vec::new();
                let values = [
                    Some(&reading.value),
                    reading.min.as_ref(),
                    reading.max.as_ref(),
                ];
                for (v, i) in values.into_iter().flatten().zip(&picked) {
                    encode_value(&method.outputs[usize::from(*i)].ty, v, &mut again)
                        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
                }
                assert_eq!(&again, bytes, "{name}");
                compared += 1;
            } else {
                let outputs = run(&mut link, invoke(ONO, method, &[]))
                    .unwrap_or_else(|e| panic!("{name}: invoke: {e:?}"));
                let answers = link.dev.with(h, |e, _| e.answers.clone());
                assert_eq!(answers.len(), before + 2, "{name}");
                let mut again = Vec::new();
                for (v, p) in outputs.iter().zip(method.outputs) {
                    encode_value(&p.ty, v, &mut again).unwrap_or_else(|e| panic!("{name}: {e:?}"));
                }
                assert_eq!(outputs.len(), method.outputs.len(), "{name}");
                assert_eq!(answers.last(), Some(&(getter.method, again)), "{name}");
                by_invoke += 1;
            }
            ok += 1;
        }
        assert_eq!(link.conn.closed(), None, "{}", class.name);
    }
    // Pinned, so a change in the model or the Echo shows.
    assert_eq!(ok, 885);
    assert_eq!(compared, 882);
    // The getters whose linked outputs are not all outputs in order.
    assert_eq!(by_invoke, 3);
    // OcaRoot's linked getters, through every class.
    assert_eq!(by_device, 369);
    // Library.Volumes and StreamConnector.Streams.
    assert_eq!(refused, Echo::unsampled().len());
}

/// The command `call` puts on the wire, without its handle.
fn sent<R>(call: Call<R>) -> (u32, anyway_control_model::MethodId, u8, Vec<u8>) {
    let mut conn = Connection::new(Limits::default(), 0);
    let mut script = Script::new();
    conn.send(call, 0).expect("the call encodes");
    let sent = script.read(&mut conn);
    assert_eq!(sent.len(), 1);
    let s = sent.into_iter().next().unwrap();
    (s.target, s.method, s.param_count, s.params)
}

// The methods with an opaque last input are of deprecated classes.
#[test]
#[allow(deprecated)]
fn opaque_last_input_takes_rest() {
    let (_, define) = method_by_name(
        &anyway_control_model::OCA_BLOCK_FACTORY,
        "DefineProtoControlObject",
    )
    .unwrap();
    let rest = [0xAA, 0xBB, 0xCC];
    let typed =
        oca_block_factory::define_proto_control_object(ONO, OcaClassID(vec![1, 1, 1, 5]), 2, &rest);
    let generic = invoke_with_rest(ONO, define, &[Value::ClassId(vec![1, 1, 1, 5])], 2, &rest);
    let wire = sent(generic);
    assert_eq!(wire.2, 3, "one typed input and two from the rest");
    assert_eq!(wire, sent(typed));

    let mut conn = Connection::new(Limits::default(), 0);
    let refused = |conn: &mut Connection, call: Call<Vec<Value>>| conn.send(call, 0).map(|_| ());
    // Plain invoke cannot count the opaque input's parameters.
    assert_eq!(
        refused(
            &mut conn,
            invoke(
                ONO,
                define,
                &[Value::ClassId(vec![1]), Value::Bytes(vec![])]
            )
        ),
        Err(Error::Encode(EncodeError::Untyped))
    );
    assert_eq!(
        refused(&mut conn, invoke(ONO, define, &[Value::ClassId(vec![1])])),
        Err(Error::Encode(EncodeError::Untyped))
    );
    // The rest form needs a method with an opaque last input, the inputs
    // before it, and a count that fits.
    let (_, set_gain) = method_by_name(&OCA_GAIN, "SetGain").unwrap();
    assert_eq!(
        refused(&mut conn, invoke_with_rest(ONO, set_gain, &[], 1, &[0; 4])),
        Err(Error::Encode(EncodeError::Untyped))
    );
    assert_eq!(
        refused(&mut conn, invoke_with_rest(ONO, define, &[], 1, &[0])),
        Err(Error::Encode(EncodeError::Untyped))
    );
    assert_eq!(
        refused(
            &mut conn,
            invoke_with_rest(ONO, define, &[Value::ClassId(vec![1])], 255, &[])
        ),
        Err(Error::Encode(EncodeError::TooLong {
            what: "parameters",
            len: 256
        }))
    );
    let mut script = Script::new();
    assert!(script.read(&mut conn).is_empty(), "nothing transmitted");
}

#[test]
fn qualified_property_names() {
    // OcaDeviceManager has a Role of its own besides OcaRoot's.
    let own = property_by_name(&OCA_DEVICE_MANAGER, "Role").unwrap();
    assert_eq!(own.id.level, 3);
    assert!(core::ptr::eq(
        own,
        property_by_name(&OCA_DEVICE_MANAGER, "ocadevicemanager.role").unwrap()
    ));
    let root = property_by_name(&OCA_DEVICE_MANAGER, "OcaRoot.Role").unwrap();
    assert_eq!(root.id, PropertyId { level: 1, index: 5 });
    assert!(property_by_name(&OCA_DEVICE_MANAGER, "OcaGain.Gain").is_none());
    assert!(property_by_name(&OCA_DEVICE_MANAGER, "OcaRoot.").is_none());
}
