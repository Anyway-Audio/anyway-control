# anyway-control-ocp1

The OCP.1 wire protocol of AES70 (OCA), in Rust: how values, messages and PDUs
look as bytes on a TCP or WebSocket connection. It is `no_std` (with `alloc`)
and its only dependency is `anyway-control-model`, the generated data types of the
standard. It does no networking and holds no connection state.

It is an alpha release. It has not been checked against real
devices, and the interop check against AES70py has not been run yet (see
"Checks" below).

## What it does

- `Encode` / `Decode`, `to_bytes` / `from_bytes`: every data type of the 2024 model, including the deprecated ones, with the standard's byte layout (big-endian; strings counted in code points; bitstrings, class IDs, maps, lists and so on). `from_bytes` requires that the value uses all the bytes.
- `encode_pdu` / `decode_pdu`: PDUs of every message type (command, command with response required, response, both notification forms, keep-alive in seconds or milliseconds). Parameters stay as raw bytes plus their count in the message types; `Params` turns a tuple of values into those bytes and back, and `Command::with_params` / `Response::with_params` and `params()` do so for a whole message.
- `Framer`: cuts a byte stream into whole PDUs, however the bytes arrive, with a limit on PDU size (`DEFAULT_MAX_PDU_LEN`) so a declared size never reserves memory.
- `PropertyChangedRaw`: the data of a property-changed event, with the new value left as bytes until the property's type is known (`value_as::<T>()` for a Rust type, `value_with(&TypeDesc)` for a model type).
- `Value`, `decode_value`, `encode_value`, `skip_value`: decode, encode or skip a value described at run time by the model's type descriptions, for cases where the type is only known from the model (for example a property's value, or an opaque value inside a list). `skip_value` decodes the value and discards it, so it allocates what `decode_value` does.
- Behind the `test-support` feature (for tests only): `Rng`, `sample`, `RoundTripError` and `ALL_TYPES`, which build a sample of every type and check that it survives encode and decode.

## Example

```rust
use anyway_control_model::{MethodId, OcaStatus};
use anyway_control_ocp1::{decode_pdu, encode_pdu, from_bytes, to_bytes, Command, Pdu, Response};

// A value: a string is a u16 count of code points, then UTF-8.
let bytes = to_bytes(&String::from("h\u{e9}")).unwrap();
assert_eq!(bytes, [0, 2, b'h', 0xc3, 0xa9]);
assert_eq!(from_bytes::<String>(&bytes).unwrap(), "h\u{e9}");

// A command: SetGain(-6.0) on object 10001, method 4.2, handle 7.
let mut params = Vec::new();
let command = Command::with_params(7, 10001, MethodId { level: 4, index: 2 }, &(-6.0f32,), &mut params).unwrap();
let pdu = Pdu::Commands { response_required: true, messages: vec![command] };
let mut wire = Vec::new();
encode_pdu(&pdu, &mut wire).unwrap();
assert_eq!(wire[0], 0x3b);
assert_eq!(decode_pdu(&wire).unwrap().pdu, pdu);

// A GetGain response: status OK, then gain, minimum and maximum.
let mut params = Vec::new();
let response = Response::with_params(7, OcaStatus::OK, &(-6.0f32, -80.0f32, 12.0f32), &mut params).unwrap();
let pdu = Pdu::Responses(vec![response]);
let mut wire = Vec::new();
encode_pdu(&pdu, &mut wire).unwrap();
let Pdu::Responses(responses) = decode_pdu(&wire).unwrap().pdu else { panic!() };
let (gain, min, max) = responses[0].params::<(f32, f32, f32)>().unwrap();
assert_eq!((gain, min, max), (-6.0, -80.0, 12.0));
```

## Behaviour worth knowing

- The framer only cuts the stream into PDUs; the caller decodes each one. After a framing error the connection must be closed: OCP.1 over TCP cannot resynchronise, so the framer returns the same error from then on and discards what it holds.
- A PDU with protocol version 1 or higher is accepted (real devices send others, for example 4); version 0 is an error. This crate sends version 1.
- An opaque value takes every byte left, which may be none. In a list, map or 2-D value, an item that consumes no bytes after an opaque value has taken the rest is a decode error (`UnexpectedEnd`), so a list of two opaque values cannot decode as everything, then nothing.
- Items that take no bytes on the wire (a struct with no fields, such as `OcaEmptyEventData`) decode whatever follows them, but one decode may produce at most 4096 of them plus one per byte of its input (`EMPTY_ITEMS_BASE` plus the length given to `Reader::new`); the budget is shared by every list, array, map and 2-D value in that decode, typed or dynamic, and running out is `DecodeError::TooManyEmptyItems`. Each call of `from_bytes`, `decode_params` or `Reader::new` starts a fresh budget.
- A dynamic decode (`decode_value`) makes at most 262,144 values through one reader (`VALUE_ITEMS_DEFAULT`; `Reader::with_value_items` sets another number), each item of a list and each field of a struct counted, and fails with `DecodeError::TooManyValues` past it: a `Value` is 32 bytes in memory on a 64-bit target whatever its wire size, so the default bounds one decode to 8 MiB of them. `skip_value` is charged alike; the typed decoders are not. `OcaBoolean` reads any non-zero byte as true (AES70-3-2024 Table 2).
- An `OcaArray2D` with no columns has at most one row. More is `DecodeError::RowsWithoutColumns`, and the encoder refuses such a value with `EncodeError::RowsWithoutColumns`, so everything that encodes also decodes. No rows with a non-zero column count is accepted (and re-encodes as 0 by 0).
- A count larger than the bytes that follow is a decode error (`UnexpectedEnd`) for items that take bytes. A count never sizes an allocation on its own: a list, map or 2-D value reserves at most 4096 bytes, and at most one item per byte left, ahead of the items it has read, and grows only as items are decoded (each from bytes that are present, or charged to the budget above); a blob, string or bitstring allocates only after its bytes are known to be present. So what a decode allocates is at most 4 KiB per level of nesting plus an amount proportional to its input's length, the factor being set by the in-memory size of the decoded types.
- Extra parameters beyond those a method declares are ignored on decode; fewer is an error.
- An enum value the 2024 model does not list is a decode error that names the type and value, except in the ranges the model marks as proprietary, and in `OcaComponent` every value but the boot loader's (device-specific, opened by an override in `tools/anyway-control-gen/overrides.toml`); those are accepted and encoded back unchanged.
- Duplicate keys in a map are all kept.
- `decode_pdu` accepts a keep-alive of interval zero (AES70-3-2024 gives it no meaning, so what it means is the session's call; the device turns that session's heartbeat off); `encode_pdu` still refuses to write one (`EncodeError::BadKeepAlive`).
- A command, response or notification PDU with a message count of 0 is `DecodeError::NoMessages` on decode and `EncodeError::NoMessages` on encode (AES70-3-2024 6.2.1.2: at least one). The keep-alive PDU has its own form and is not affected.
- `DecodeError` and `EncodeError` implement `Display` and `core::error::Error`, and are `#[non_exhaustive]`: match them with a wildcard arm.
- `Response::oca_status()` reads the `status` byte as an `OcaStatus`.

## Encodings checked against AES70-3-2024

The standard's text was read for these (Table 2 of 6.3.2.3, and the clauses named). Clause numbers only; the text is not reproduced.

- Confirmed: `OcaLongBlob` (u32 length then the bytes) and `OcaList32` (u32 count, unsigned, then the items), Table 2.
- Corrected, as of 0.1.0-alpha.6 (Table 2): `OcaVariant` has a 16-bit selector (it was one byte); `OcaArray2D` writes the column count, then the row count, then the items row by row (it wrote rows first); `OcaList2D` is a list of lists with the column list outermost, each column a counted list (it was two counts and a flat body); an unsized `OcaArray1D` has no count of its own (it had a u16 count; see the Provisional list for its length rule).
- Also, 6.2.1.2: a PDU holds at least one message; a keep-alive of zero is not specified (see above).

## Provisional encodings

`anyway_control_ocp1::PROVISIONAL` lists these. They are not settled by the text of the standard that was read; do not rely on them.

- `OcaArray1D` (unsized): no count on the wire, as the type table gives it; how a reader finds its length is not in the standard, so the rule is this crate's own: it is written only as the last value of a parameter list (`EncodeError::UnsizedArrayNotLast` otherwise, also inside a list, array, map or before the last field of a described struct) and read as everything left.
- Notification exception data: exception kind u8, try-again boolean, then a blob. The field order and types are confirmed by 6.2.4.7; the width of the exception-kind enum on the wire is not in AES70-3 (it is in the external model), so `kind` stays a raw `u8` (`ExceptionData::CANCELLED_BY_DEVICE` and the three other values of 6.2.4.7 are constants). `anyway-control-device` sends them from 0.1.0-beta.8 on, with the type in one byte, as the two other enumerations of AES70-3 (the PDU type and the notification type) are written.
- Extra parameters ignored: more parameters than the method declares are skipped rather than rejected. AES70-3 6.2.2.5 binds only the sender; no receiver rule was found.
- Unknown enum values read dynamically: `decode_value` reads an enum value the model does not list as `Value::Enum` with the number received, so that a controller keeps reading what a device of a newer edition sends (AES70-1-2024 0.2); the typed decoders refuse it (`DecodeError::UnknownEnumValue`), and `encode_value` will not write it.

## Not implemented

- Notifications over UDP (Lightweight delivery) are not this crate's: `anyway-control-device` makes the datagrams and `anyway-control-net` sends them.

## Where the format came from

The layouts were read from two open-source implementations, SwiftOCA (Apache-2.0) and AES70py (MIT), and from the OCA Alliance's OCAMicro reference code, and then written fresh; no code was copied. One real-device capture (a property-changed notification with protocol version 4) is among the test vectors; it is the message in AES70py's test suite (`tests/test_ocp1.py`), used with thanks. The standard's text (AES70-3-2024) was read afterwards for the encodings listed under "Encodings checked" above; the rest still matches what those sources agree on.

## Checks

- `cargo test -p anyway-control-ocp1` and the workspace check (`AES70_REQUIRE_MODEL=1 scripts/check.sh`) cover round trips for every type, the pinned test vectors, split and batched PDUs, and hostile input (huge counts, cut strings, bad sizes).
- `scripts/interop.sh` feeds the bytes printed by `cargo run -p anyway-control-ocp1 --example vectors` to AES70py (decode then encode must reproduce them). It copies and installs nothing: it reads AES70py from a checkout in `reference/aes70py`, or from the Python's own packages (`pip install aes70py==1.2`, as CI does), needs Python 3.12 or newer, and exits with code 3 and a message if no such Python is found (or, with `AES70_REQUIRE_AES70PY=1`, no AES70py). Run on 2026-12-17 at AES70py commit f6bd999 (a checkout; CI installs the PyPI release 1.2, which differs from that commit in some controller files, not checked for the codec's files until CI has run): 10 OK, 6 LIBRARY-FAULT, 0 MISMATCH, exit 0. The six faults are defects in AES70py (both command PDUs, the old-format notification, `OcaBlob`, `OcaMap` and `OcaList2D` among them), so a clean run confirms less than its exit code suggests: ten of the sixteen vectors are confirmed by an independent decoder and encoder, six are not. A mismatch on a settled encoding is a bug here; a mismatch on a Provisional one is recorded, not fixed without a second source.
- `scripts/device-check.sh` drives the `virtual-amp` example with AES70py over TCP on 127.0.0.1 (11 steps, 11 OK on 2026-12-17). It exchanges command, response and notification PDUs with an independent peer, which confirms those layouts in use, but none of the three Provisional encodings above: the interop vectors and the device check contain no unsized `OcaArray1D`, no notification with exception data and no command with extra parameters. All three stay Provisional (gate M-B-12, checked 2026-12-17).

## Changes in 0.1.0-alpha.6

Released 2026-12-16. Breaking, on the wire: the `OcaVariant`, `OcaArray2D`,
`OcaList2D` and unsized `OcaArray1D` encodings above. Breaking, in the
API: `DecodeError::BadVariantIndex` carries a `u16` (was `u8`); `OcaList2D`
and `Value::Grid` of a `List2D` hold the columns (they held rows). New:
`DecodeError::NoMessages`, `EncodeError::NoMessages`; `decode_pdu` accepts
a keep-alive of zero. `PROVISIONAL` has three entries (was eight). New: `EncodeError::UnsizedArrayNotLast`, `Encode::is_unsized_array`.

## Changes in 0.1.0-alpha.5

None to the crate's code or API: the version, and the exact pin on
`aes70-model`, are `0.1.0-alpha.5`, like every crate of the library.
