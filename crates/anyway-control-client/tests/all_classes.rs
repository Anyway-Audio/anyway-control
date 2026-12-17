// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The generated call builders, proxies and notification decoders, checked
//! by value against the device crate: every method of every class goes over
//! a `Link` to an `Echo` of its class.

mod support;

use anyway_control_client::generated::{events, OcaGainProxy, ALL_CALLS, ALL_PROXIES};
use anyway_control_client::{Call, Caller, Error, Event, Limits, Notification, Proxy};
use anyway_control_device::controls::Gain;
use anyway_control_device::testing::Echo;
use anyway_control_device::{Device, DeviceInfo};
use anyway_control_model::{EventId, OcaStatus, PropertyId, TypeDesc};
use anyway_control_ocp1::{sample, to_bytes, DecodeError, PropertyChangedRaw, Reader, Rng};
use std::cell::RefCell;
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use support::Link;

/// Where each test puts its `Echo`.
const ONO: u32 = 20000;

/// A property-changed notification from `ONO` of property `id` to
/// `value` (change type 1, current value).
fn changed(id: PropertyId, value: &[u8]) -> Notification {
    let mut data = Vec::new();
    PropertyChangedRaw {
        property: id,
        value,
        change_type: 1,
    }
    .encode(&mut data);
    Notification {
        emitter: ONO,
        event: EventId { level: 1, index: 1 },
        data,
        exception: false,
    }
}

#[test]
fn typed_change_decodes() {
    let gain = PropertyId { level: 4, index: 1 };
    let n = changed(gain, &to_bytes(&-6.0f32).unwrap());
    assert_eq!(events::oca_gain::gain_changed(&n), Some(Ok(-6.0)));
    // A different property of the same notification is no match.
    assert_eq!(events::oca_root::role_changed(&n), None);
    assert_eq!(events::oca_gain_sensor::reading_changed(&n), Some(Ok(-6.0)));
    // OcaMute.State is property 4.1 too: a notification names the property
    // ID, not the emitter's class, so the decoder cannot tell the two apart
    // and the float's bytes do not decode as a mute state (0xC0 is none).
    assert_eq!(
        events::oca_mute::state_changed(&n),
        Some(Err(DecodeError::UnknownEnumValue {
            type_name: "OcaMuteState",
            value: 0xC0
        }))
    );
    // A notification of another property ID is not a change of State.
    let other = changed(PropertyId { level: 4, index: 2 }, &[1]);
    assert_eq!(events::oca_mute::state_changed(&other), None);
    // Nor is another event, whatever its data.
    let mut not_a_change = n.clone();
    not_a_change.event = EventId { level: 3, index: 1 };
    assert_eq!(events::oca_gain::gain_changed(&not_a_change), None);
    // The root's event gives the raw change, for any property.
    let raw = events::oca_root::property_changed(&n).unwrap().unwrap();
    assert_eq!(raw.property, gain);
    assert_eq!(raw.value_as::<f32>(), Ok(-6.0));
    assert_eq!(raw.change_type, 1);
    assert_eq!(
        events::oca_root::PROPERTY_CHANGED,
        EventId { level: 1, index: 1 }
    );
    assert_eq!(events::oca_root::property_changed(&not_a_change), None);
}

#[test]
fn typed_event_decodes() {
    // OcaCounterNotifier's CounterUpdate (3.1) carries a list of updates;
    // here an empty one: its count, 0.
    let n = Notification {
        emitter: ONO,
        event: events::oca_counter_notifier::COUNTER_UPDATE,
        data: vec![0, 0],
        exception: false,
    };
    assert_eq!(
        events::oca_counter_notifier::COUNTER_UPDATE,
        EventId { level: 3, index: 1 }
    );
    let got = events::oca_counter_notifier::counter_update(&n)
        .unwrap()
        .unwrap();
    assert!(got.updates.is_empty());
    let mut other = n.clone();
    other.event = EventId { level: 1, index: 1 };
    assert!(events::oca_counter_notifier::counter_update(&other).is_none());
    let mut short = n;
    short.data.pop();
    assert_eq!(
        events::oca_counter_notifier::counter_update(&short).map(|r| r.map(|_| ())),
        Some(Err(DecodeError::UnexpectedEnd))
    );
}

#[test]
fn every_class_has_a_proxy() {
    assert_eq!(ALL_PROXIES.len(), 123);
    let mut names: Vec<&str> = anyway_control_model::CLASSES
        .iter()
        .map(|c| c.name)
        .collect();
    names.sort_unstable();
    let proxies: Vec<&str> = ALL_PROXIES.iter().map(|c| c.name).collect();
    assert_eq!(proxies, names, "model (name) order, every class once");
}

#[test]
fn every_method_has_a_call() {
    // One case per method ID of every class (an old name is not one).
    let mut want = Vec::new();
    for c in anyway_control_model::CLASSES {
        for m in c.methods.iter().filter(|m| m.alias_of.is_none()) {
            want.push(format!("{}.{} {}", c.name, m.name, m.id));
        }
    }
    let mut got: Vec<String> = ALL_CALLS
        .iter()
        .map(|c| format!("{} {}", c.name, c.method))
        .collect();
    want.sort();
    got.sort();
    assert_eq!(got, want);
}

/// The sampled bytes of a method's inputs (an opaque last input as two fixed
/// bytes, as the device crate's Echo test does); `None` when one cannot be
/// drawn.
fn sample_inputs(inputs: &[anyway_control_model::ParamInfo], rng: &mut Rng) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    for (i, p) in inputs.iter().enumerate() {
        match (&p.ty, i + 1 == inputs.len()) {
            (TypeDesc::Opaque(_), true) => bytes.extend([0xAA, 0xBB]),
            (ty, _) => bytes.extend(sample(ty, rng)?),
        }
    }
    Some(bytes)
}

#[test]
fn every_method_round_trips_by_value() {
    let mut rng = Rng::new(5);
    let (mut answered, mut refused, mut by_device, mut unsampleable) = (0, 0, 0, 0);
    let mut refused_names = Vec::new();
    for (seed, class) in (1u64..).zip(anyway_control_model::CLASSES.iter()) {
        let mut dev = Device::new(
            DeviceInfo::default(),
            anyway_control_device::Limits::default(),
        );
        let root = dev.root();
        let h = dev
            .add_at(root, ONO, "echo", Echo::new(class, seed))
            .unwrap();
        let mut link = Link::new(dev, Limits::default());
        for case in ALL_CALLS.iter().filter(|c| core::ptr::eq(c.class, *class)) {
            let info = class
                .methods
                .iter()
                .find(|m| m.id == case.method && m.alias_of.is_none())
                .unwrap();
            let Some(inputs) = sample_inputs(info.inputs, &mut rng) else {
                unsampleable += 1;
                continue;
            };
            let mut r = Reader::new(&inputs);
            let call = (case.build)(ONO, &mut r)
                .unwrap_or_else(|e| panic!("{}: inputs do not decode: {e:?}", case.name));
            assert_eq!(r.remaining(), 0, "{}", case.name);
            assert_eq!(
                (call.target, call.method),
                (ONO, case.method),
                "{}",
                case.name
            );
            let before = link.dev.with(h, |e, _| (e.calls.len(), e.answers.len()));
            let token = link.conn.send(call, link.now).unwrap();
            link.pump();
            let result = match link.conn.poll_event() {
                Some(Event::Answer { id, result }) if id == token.id() => token.finish(result),
                other => panic!("{}: no answer: {other:?}", case.name),
            };
            let (calls, answers) = link
                .dev
                .with(h, |e, _| (e.calls.clone(), e.answers.clone()));
            if case.method.level == 1 {
                // The device answers OcaRoot's methods itself, from its
                // tree; the Echo never sees them.
                assert_eq!((calls.len(), answers.len()), before, "{}", case.name);
                let bytes = result.unwrap_or_else(|e| panic!("{}: {e:?}", case.name));
                bytes.unwrap_or_else(|e| panic!("{}: {e:?}", case.name));
                by_device += 1;
                continue;
            }
            assert_eq!(calls.len(), before.0 + 1, "{}", case.name);
            assert_eq!(
                calls.last(),
                Some(&(case.method, inputs.clone())),
                "{}",
                case.name
            );
            if Echo::unsampled().contains(&case.name) {
                assert_eq!(
                    result,
                    Err(Error::Status(OcaStatus::NotImplemented)),
                    "{}",
                    case.name
                );
                assert_eq!(answers.len(), before.1, "{}", case.name);
                refused += 1;
                refused_names.push(case.name);
                continue;
            }
            let bytes = result
                .unwrap_or_else(|e| panic!("{}: {e:?}", case.name))
                .unwrap_or_else(|e| panic!("{}: re-encode: {e:?}", case.name));
            assert_eq!(answers.len(), before.1 + 1, "{}", case.name);
            assert_eq!(answers.last(), Some(&(case.method, bytes)), "{}", case.name);
            answered += 1;
        }
        assert_eq!(link.conn.closed(), None, "{}", class.name);
    }
    // Every case is one of these.
    assert_eq!(
        answered + refused + by_device + unsampleable,
        ALL_CALLS.len()
    );
    assert_eq!(refused, Echo::unsampled().len());
    refused_names.sort_unstable();
    assert_eq!(refused_names, Echo::unsampled());
    // OcaRoot's seven methods.
    assert_eq!(by_device, 7);
    // Methods whose inputs `sample` cannot draw: pinned, so a change shows.
    assert_eq!(unsampleable, UNSAMPLEABLE_INPUTS);
    // Every other method, answered by value.
    assert_eq!(answered, 809);
}

/// How many methods have an input `sample` cannot draw.
const UNSAMPLEABLE_INPUTS: usize = 0;

/// A `Caller` over a `Link`: each call is sent, pumped and answered
/// before its future is first polled.
struct LinkCaller(RefCell<Link>);

impl Caller for LinkCaller {
    fn call<R: Send + 'static>(
        &self,
        call: Call<R>,
    ) -> impl Future<Output = Result<R, Error>> + Send {
        let mut link = self.0.borrow_mut();
        let now = link.now;
        let result = link.conn.send(call, now).and_then(|token| {
            link.pump();
            match link.conn.poll_event() {
                Some(Event::Answer { id, result }) if id == token.id() => token.finish(result),
                other => panic!("no answer: {other:?}"),
            }
        });
        std::future::ready(result)
    }
}

/// A waker that does nothing (`Waker::noop` needs Rust 1.85; this crate
/// declares 1.83).
struct Noop;

#[allow(clippy::manual_noop_waker)]
impl Wake for Noop {
    fn wake(self: Arc<Self>) {}
}

/// The output of a future that is ready when first polled.
fn ready<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let waker = Waker::from(Arc::new(Noop));
    match f.as_mut().poll(&mut Context::from_waker(&waker)) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the future is not ready"),
    }
}

#[test]
fn proxy_calls_end_to_end() {
    let mut dev = Device::new(
        DeviceInfo::default(),
        anyway_control_device::Limits::default(),
    );
    let gain = dev
        .add(dev.root(), "Main", Gain::new("Main", -80.0..=12.0, 0.0))
        .unwrap()
        .ono();
    let link = Link::new(dev, Limits::default());
    let proxy = OcaGainProxy::new(LinkCaller(RefCell::new(link)), gain);
    assert_eq!(proxy.ono(), gain);
    assert_eq!(
        <OcaGainProxy<LinkCaller> as Proxy<_>>::CLASS.name,
        "OcaGain"
    );
    assert_eq!(ready(proxy.get_gain()), Ok((0.0, -80.0, 12.0)));
    assert_eq!(ready(proxy.set_gain(-6.0)), Ok(()));
    assert_eq!(ready(proxy.get_gain()), Ok((-6.0, -80.0, 12.0)));
    assert_eq!(
        ready(proxy.set_gain(99.0)),
        Err(Error::Status(OcaStatus::ParameterOutOfRange))
    );
    // OcaRoot's GetRole and OcaWorker's GetLabel, through `Deref`.
    assert_eq!(ready(proxy.get_role()), Ok("Main".to_string()));
    assert_eq!(ready(proxy.get_label()), Ok("Main".to_string()));
}
