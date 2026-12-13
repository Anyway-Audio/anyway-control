// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Ready-made worker and agent state (`WorkerBase`, `AgentBase`), driven
//! through `testing::Peer`.

use aes70_device::generated::*;
use aes70_device::testing::Peer;
use aes70_device::{
    impl_agent, impl_object, impl_worker, AgentBase, Block, Context, Device, DeviceInfo, Limits,
    WorkerBase,
};
use aes70_model::{
    oca_agent, oca_subscription_manager as sm, oca_worker, OcaDB, OcaEvent, OcaEventID,
    OcaNotificationDeliveryMode, OcaStatus, PropertyId,
};
use aes70_ocp1::{decode_pdu, Pdu, PropertyChangedRaw};

const SUBSCRIPTION_MANAGER: u32 = aes70_model::object_numbers::SUBSCRIPTION_MANAGER;

/// A gain built on `WorkerBase`.
struct Gain {
    base: WorkerBase,
    gain: f32,
}
impl OcaRoot for Gain {}
impl OcaActuator for Gain {}
impl OcaGain for Gain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.gain, -80.0, 12.0))
    }
}
impl_worker!(Gain, base);
impl_object!(Gain, OcaGain, aes70_model::OCA_GAIN);

fn gain() -> Gain {
    Gain {
        base: WorkerBase::new("Gain"),
        gain: 0.0,
    }
}

/// A physical position (an agent) built on `AgentBase`.
struct Position {
    base: AgentBase,
}
impl OcaRoot for Position {}
impl OcaPhysicalPosition for Position {}
impl_agent!(Position, base);
impl_object!(
    Position,
    OcaPhysicalPosition,
    aes70_model::OCA_PHYSICAL_POSITION
);

fn device() -> Device {
    Device::new(DeviceInfo::default(), Limits::default())
}

/// 3.8 on event 1.1 of `ono`, delivery mode Normal, no destination.
fn subscribe(p: &mut Peer, dev: &mut Device, ono: u32) {
    let event = OcaEvent {
        emitter_o_no: ono,
        event_id: OcaEventID {
            def_level: 1,
            event_index: 1,
        },
    };
    let () = p
        .call(
            dev,
            SUBSCRIPTION_MANAGER,
            sm::ADD_SUBSCRIPTION2,
            &(event, OcaNotificationDeliveryMode::Normal, Vec::<u8>::new()),
        )
        .unwrap();
}

/// The (property, value bytes) of every `PropertyChanged` sent to `p` since
/// it last looked.
fn changes(p: &mut Peer, dev: &mut Device) -> Vec<(PropertyId, Vec<u8>)> {
    p.poll(dev);
    let mut all = Vec::new();
    for pdu in p.take_notifications() {
        let Pdu::Notifications2(ns) = decode_pdu(&pdu).unwrap().pdu else {
            panic!("a new-style notification")
        };
        for n in ns {
            let data = PropertyChangedRaw::parse(n.data).unwrap();
            assert_eq!(data.change_type, 1);
            all.push((data.property, data.value.to_vec()));
        }
    }
    all
}

#[test]
fn label_get_set_notifies() {
    let mut dev = device();
    let g = dev.add(dev.root(), "Gain", gain()).unwrap().ono();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, g);
    let (label,): (String,) = p.call(&mut dev, g, oca_worker::GET_LABEL, &()).unwrap();
    assert_eq!(label, "Gain");
    let () = p
        .call(&mut dev, g, oca_worker::SET_LABEL, &("Main".to_string(),))
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_worker::PROP_LABEL, vec![0, 4, b'M', b'a', b'i', b'n'])]
    );
    let (label,): (String,) = p.call(&mut dev, g, oca_worker::GET_LABEL, &()).unwrap();
    assert_eq!(label, "Main");
    // The same label again changes nothing.
    let () = p
        .call(&mut dev, g, oca_worker::SET_LABEL, &("Main".to_string(),))
        .unwrap();
    assert!(changes(&mut p, &mut dev).is_empty());
    // A block's label starts empty.
    let (label,): (String,) = p.call(&mut dev, 100, oca_worker::GET_LABEL, &()).unwrap();
    assert_eq!(label, "");
}

#[test]
fn owner_and_path() {
    let mut dev = device();
    let ch1 = dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
    let g = dev.add(ch1, "Gain", gain()).unwrap().ono();
    let mut p = Peer::connect(&mut dev);
    let (owner,): (u32,) = p.call(&mut dev, g, oca_worker::GET_OWNER, &()).unwrap();
    assert_eq!(owner, ch1.ono());
    let (roles, onos): (Vec<String>, Vec<u32>) =
        p.call(&mut dev, g, oca_worker::GET_PATH, &()).unwrap();
    assert_eq!(roles, ["Ch 1", "Gain"]);
    assert_eq!(onos, [ch1.ono(), g]);
    // A block is a worker too.
    let (owner,): (u32,) = p
        .call(&mut dev, ch1.ono(), oca_worker::GET_OWNER, &())
        .unwrap();
    assert_eq!(owner, 100);
    // The root block is in no block: owner 0, empty paths.
    let (owner,): (u32,) = p.call(&mut dev, 100, oca_worker::GET_OWNER, &()).unwrap();
    assert_eq!(owner, 0);
    let (roles, onos): (Vec<String>, Vec<u32>) =
        p.call(&mut dev, 100, oca_worker::GET_PATH, &()).unwrap();
    assert!(roles.is_empty() && onos.is_empty());
}

#[test]
fn enabled_round_trip() {
    let mut dev = device();
    let g = dev.add(dev.root(), "Gain", gain()).unwrap().ono();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, g);
    let (enabled,): (bool,) = p.call(&mut dev, g, oca_worker::GET_ENABLED, &()).unwrap();
    assert!(enabled);
    let () = p
        .call(&mut dev, g, oca_worker::SET_ENABLED, &(false,))
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_worker::PROP_ENABLED, vec![0])]
    );
    let (enabled,): (bool,) = p.call(&mut dev, g, oca_worker::GET_ENABLED, &()).unwrap();
    assert!(!enabled);
    let () = p
        .call(&mut dev, g, oca_worker::SET_ENABLED, &(false,))
        .unwrap();
    assert!(changes(&mut p, &mut dev).is_empty());
}

/// A worker without latency answers NotImplemented for it; one with latency
/// reads and sets it.
#[test]
fn latency_only_when_present() {
    let mut dev = device();
    let g = dev.add(dev.root(), "Gain", gain()).unwrap();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, g.ono());
    let r: Result<(f32,), _> = p.call(&mut dev, g.ono(), oca_worker::GET_LATENCY, &());
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    let r: Result<(), _> = p.call(&mut dev, g.ono(), oca_worker::SET_LATENCY, &(0.5f32,));
    assert_eq!(r, Err(OcaStatus::NotImplemented));
    dev.with(g, |t, _| t.base.latency = Some(0.001));
    let (latency,): (f32,) = p
        .call(&mut dev, g.ono(), oca_worker::GET_LATENCY, &())
        .unwrap();
    assert_eq!(latency, 0.001);
    let () = p
        .call(&mut dev, g.ono(), oca_worker::SET_LATENCY, &(0.5f32,))
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_worker::PROP_LATENCY, 0.5f32.to_be_bytes().to_vec())]
    );
    for bad in [-1.0f32, f32::NAN, f32::INFINITY] {
        let r: Result<(), _> = p.call(&mut dev, g.ono(), oca_worker::SET_LATENCY, &(bad,));
        assert_eq!(r, Err(OcaStatus::ParameterOutOfRange), "{bad}");
    }
    assert!(changes(&mut p, &mut dev).is_empty());
}

#[test]
fn agent_label_owner_and_path() {
    let mut dev = device();
    let ch1 = dev.add(dev.root(), "Ch 1", Block::new()).unwrap();
    let pos = dev
        .add(
            ch1,
            "Position",
            Position {
                base: AgentBase {
                    label: "Front".into(),
                },
            },
        )
        .unwrap()
        .ono();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, pos);
    let (label,): (String,) = p.call(&mut dev, pos, oca_agent::GET_LABEL, &()).unwrap();
    assert_eq!(label, "Front");
    let () = p
        .call(&mut dev, pos, oca_agent::SET_LABEL, &("Rear".to_string(),))
        .unwrap();
    assert_eq!(
        changes(&mut p, &mut dev),
        [(oca_agent::PROP_LABEL, vec![0, 4, b'R', b'e', b'a', b'r'])]
    );
    let (owner,): (u32,) = p.call(&mut dev, pos, oca_agent::GET_OWNER, &()).unwrap();
    assert_eq!(owner, ch1.ono());
    let (roles, onos): (Vec<String>, Vec<u32>) =
        p.call(&mut dev, pos, oca_agent::GET_PATH, &()).unwrap();
    assert_eq!(roles, ["Ch 1", "Position"]);
    assert_eq!(onos, [ch1.ono(), pos]);
}

#[test]
fn worker_base_starts_enabled_without_latency() {
    let base = WorkerBase::new("Out");
    assert!(base.enabled);
    assert_eq!(base.label, "Out");
    assert_eq!(base.latency, None);
}

/// A label is at most 255 bytes: the constructors cut a longer one at a
/// character boundary, and SetLabel (here called by local code) refuses it.
#[test]
fn labels_fit_the_wire() {
    let long = "é".repeat(70_000);
    // 255 is odd: the cut stops before the half of an é it would split.
    assert_eq!(WorkerBase::new(long.clone()).label.len(), 254);
    assert_eq!(AgentBase::new(long.clone()).label.len(), 254);
    assert_eq!(WorkerBase::new("x".repeat(300)).label.len(), 255);
    assert_eq!(aes70_device::MAX_TEXT_LEN, 255);
    assert_eq!(AgentBase::new("Front").label, "Front");

    let mut dev = device();
    let g = dev.add(dev.root(), "Gain", gain()).unwrap();
    let pos = dev
        .add(
            dev.root(),
            "Position",
            Position {
                base: AgentBase::new("Front"),
            },
        )
        .unwrap();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, g.ono());
    subscribe(&mut p, &mut dev, pos.ono());
    let too_long = "x".repeat(256);
    let longest = "x".repeat(255);
    let r = dev.with(g, |t, cx| OcaWorker::set_label(t, cx, too_long.clone()));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    let r = dev.with(pos, |t, cx| OcaAgent::set_label(t, cx, too_long.clone()));
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    assert!(changes(&mut p, &mut dev).is_empty());
    assert_eq!(dev.with(g, |t, _| t.base.label.clone()), "Gain");
    assert_eq!(dev.with(pos, |t, _| t.base.label.clone()), "Front");
    let r = dev.with(g, |t, cx| OcaWorker::set_label(t, cx, longest.clone()));
    assert_eq!(r, Ok(()));
    let r = dev.with(pos, |t, cx| OcaAgent::set_label(t, cx, longest.clone()));
    assert_eq!(r, Ok(()));
    assert_eq!(changes(&mut p, &mut dev).len(), 2);
}

/// A label set over the network longer than 255 bytes is refused: the label
/// is unchanged and no notification goes out.
#[test]
fn set_label_longer_than_limit_is_out_of_range() {
    let mut dev = device();
    let g = dev.add(dev.root(), "Gain", gain()).unwrap();
    let mut p = Peer::connect(&mut dev);
    subscribe(&mut p, &mut dev, g.ono());
    let r: Result<(), OcaStatus> = p.call(
        &mut dev,
        g.ono(),
        oca_worker::SET_LABEL,
        &("x".repeat(256),),
    );
    assert_eq!(r, Err(OcaStatus::ParameterOutOfRange));
    let (label,): (String,) = p
        .call(&mut dev, g.ono(), oca_worker::GET_LABEL, &())
        .unwrap();
    assert_eq!(label, "Gain");
    assert!(changes(&mut p, &mut dev).is_empty());
    let longest = "y".repeat(255);
    let () = p
        .call(
            &mut dev,
            g.ono(),
            oca_worker::SET_LABEL,
            &(longest.clone(),),
        )
        .unwrap();
    let (label,): (String,) = p
        .call(&mut dev, g.ono(), oca_worker::GET_LABEL, &())
        .unwrap();
    assert_eq!(label, longest);
    assert_eq!(changes(&mut p, &mut dev).len(), 1);
}

#[test]
fn worker_rules_are_provisional() {
    let p = aes70_device::PROVISIONAL;
    for needle in [
        "answers owner 0",
        "empty role and object-number paths",
        "from the root block's member down",
        "no latency answers NotImplemented",
        "negative or non-finite latency is ParameterOutOfRange",
        "SetLabel refuses a label longer than 255 bytes",
        "cut a label to its first 255 bytes",
        "text the device holds (identity, roles, labels) is at most 255 bytes",
    ] {
        assert!(p.iter().any(|r| r.contains(needle)), "{needle}: {p:#?}");
    }
}
