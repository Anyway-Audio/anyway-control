# aes70-device

The device side of AES70 (OCA), in Rust: what a device author implements so
that controllers can call the device's objects. It is `no_std` (with
`alloc`) and builds on `aes70-model` (the generated object model) and
`aes70-ocp1` (the wire protocol).

Not yet published (`publish = false`) and not yet usable on its own: the
object tree and the code that decodes a call and routes it to a trait
function are still to come.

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
