# aes70-device

The device side of AES70 (OCA), in Rust: what a device author implements so
that controllers can call the device's objects. It is `no_std` (with
`alloc`) and builds on `aes70-model` (the generated object model) and
`aes70-ocp1` (the wire protocol).

Not yet published (`publish = false`). With
feature `tokio` (which brings in `std`) it serves a device over TCP.

## What it does

- `generated`: one trait per class of the model (`OcaRoot`, `OcaWorker`,
  `OcaGain`, ...), each extending its parent class's trait. Each method of
  the class is a function taking a `Context` and the method's inputs, and
  returning its outputs (`()`, one value, or a tuple) or an `OcaStatus`.
  Every function answers `NotImplemented` until it is implemented. Old
  method names that share an ID with a renamed method get no function of
  their own. A method whose last input has no fixed layout (class-specific
  construction parameters, for example) takes `rest_count` and `rest`, the
  parameter count and bytes from that input on, in its place. A method named
  like a different method of an ancestor class gets the class name appended
  (`OcaMediaClock.GetLockState` is `get_lock_state_media_clock`).
- `Context`: the object being called, the calling session, and raising
  events (`property_changed` for `OcaRoot.PropertyChanged`, `event` for
  any other). An event whose data cannot be encoded is dropped and counted
  (`dropped_events`), never a panic.
- `Object`: the trait the device calls every object through.
- `Device`: the object tree and the controllers' sessions, with no
  networking of its own: bytes and time in, bytes out. It answers the
  `OcaRoot` methods of every object itself, locks included (a lock belongs
  to the session that set it and ends with it; user objects are lockable,
  the root block and managers are not, and `set_lockable` changes that), and holds the root block (100) and a
  `DeviceManager` (1) filled in from `DeviceInfo`. `Block` is a
  ready-made block that lists its members.
- `controls`: ready-made `Gain`, `Mute`, `Polarity`, `Delay`, `Switch`,
  `LevelSensor` and the basic actuators and sensors (`BooleanActuator`,
  `Int8Actuator` ... `Float64Sensor`, `StringActuator`, `BitstringSensor`,
  ...). Each keeps its own state, refuses values outside its range with
  `ParameterOutOfRange`, and raises `PropertyChanged` on every change,
  whether a controller or local code (`Device::with`) made it.
- `WorkerBase` and `impl_worker!`, `AgentBase` and `impl_agent!`:
  ready-made state for the properties every worker (enabled, label,
  latency) or agent (label) has, answering owner and path from the tree.
- `SubscriptionManager` (4), always present: controllers subscribe to
  events in the old style (PDU type 2, with subscriber method and context)
  or the new style (PDU type 5), and the events objects raise are sent to
  every matching subscription over its own session, after the responses of
  the command that raised them.
- `tcp` (feature `tokio`): `serve_tcp` binds a port for a `Device`;
  `Server::run` serves it, one session per connection, and keeps its time
  (keep-alives, time-outs) with or without traffic; a `DeviceHandle` runs
  local code on the device. Objects are `Send`.
- `testing::Peer` (feature `test-support`): a scripted controller for tests.

The `virtual-amp` example serves a bare amplifier (two empty channel
blocks) on port 65000:
`cargo run -p aes70-device --features tokio --example virtual-amp -- --port 65000`.
`scripts/device-check.sh` walks it with AES70py as the controller.

## Example

```rust
use aes70_device::{generated::*, Context};
use aes70_model::{OcaDB, OcaStatus};

struct Gain(OcaDB);
impl OcaRoot for Gain {}
impl OcaWorker for Gain {}
impl OcaActuator for Gain {}
impl OcaGain for Gain {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.0, -80.0, 12.0))
    }
}

let mut events = Vec::new();
let mut cx = Context::for_test(10001, &mut events);
let mut gain = Gain(-6.0);
assert_eq!(gain.get_gain(&mut cx), Ok((-6.0, -80.0, 12.0)));
assert_eq!(gain.set_gain(&mut cx, 0.0), Err(OcaStatus::NotImplemented));
```
