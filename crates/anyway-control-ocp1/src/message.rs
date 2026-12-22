// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

use crate::basic::reserve;
use crate::{Decode, DecodeError, Encode, EncodeError, Params, Reader};
use alloc::vec::Vec;
use anyway_control_model::{EventId, MethodId, OcaStatus, PropertyId, UnknownValue};

/// First byte of every PDU.
pub const SYNC: u8 = 0x3B;
/// The protocol version this crate sends.
pub const PROTOCOL_VERSION: u16 = 1;
/// Sync byte, version, size, type and message count.
pub const MIN_PDU_LEN: usize = 10;

const COMMAND_FIXED: usize = 17;
const RESPONSE_FIXED: usize = 10;
const NOTIFICATION1_FIXED: usize = 23;
const NOTIFICATION2_FIXED: usize = 13;

impl Encode for MethodId {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.level.encode(out)?;
        self.index.encode(out)
    }
}

impl Decode for MethodId {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(MethodId {
            level: u16::decode(r)?,
            index: u16::decode(r)?,
        })
    }
}

impl Encode for PropertyId {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.level.encode(out)?;
        self.index.encode(out)
    }
}

impl Decode for PropertyId {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(PropertyId {
            level: u16::decode(r)?,
            index: u16::decode(r)?,
        })
    }
}

impl Encode for EventId {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.level.encode(out)?;
        self.index.encode(out)
    }
}

impl Decode for EventId {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(EventId {
            level: u16::decode(r)?,
            index: u16::decode(r)?,
        })
    }
}

/// A command; parameters are raw bytes plus their count.
#[derive(Clone, Debug, PartialEq)]
pub struct Command<'a> {
    pub handle: u32,
    pub target: u32,
    pub method: MethodId,
    pub param_count: u8,
    pub params: &'a [u8],
}

impl<'a> Command<'a> {
    /// Builds a command whose parameters are `params`, encoded into `buf` (cleared
    /// first); `param_count` is `P::COUNT`.
    pub fn with_params<P: Params>(
        handle: u32,
        target: u32,
        method: MethodId,
        params: &P,
        buf: &'a mut Vec<u8>,
    ) -> Result<Command<'a>, EncodeError> {
        buf.clear();
        params.encode_params(buf)?;
        let params: &'a [u8] = buf;
        Ok(Command {
            handle,
            target,
            method,
            param_count: P::COUNT,
            params,
        })
    }
}

impl Command<'_> {
    /// Decodes the parameters as the tuple `P`; see [`Params::decode_params`].
    pub fn params<P: Params>(&self) -> Result<P, DecodeError> {
        P::decode_params(self.param_count, self.params)
    }
}

/// A response to a command.
#[derive(Clone, Debug, PartialEq)]
pub struct Response<'a> {
    pub handle: u32,
    pub status: u8,
    pub param_count: u8,
    pub params: &'a [u8],
}

impl<'a> Response<'a> {
    /// Builds a response whose parameters are `params`, encoded into `buf` (cleared
    /// first); `param_count` is `P::COUNT`.
    pub fn with_params<P: Params>(
        handle: u32,
        status: OcaStatus,
        params: &P,
        buf: &'a mut Vec<u8>,
    ) -> Result<Response<'a>, EncodeError> {
        buf.clear();
        params.encode_params(buf)?;
        let params: &'a [u8] = buf;
        Ok(Response {
            handle,
            status: status as u8,
            param_count: P::COUNT,
            params,
        })
    }
}

impl Response<'_> {
    /// Decodes the parameters as the tuple `P`; see [`Params::decode_params`].
    pub fn params<P: Params>(&self) -> Result<P, DecodeError> {
        P::decode_params(self.param_count, self.params)
    }

    /// The `status` byte as a model value; `Err` carries a value the model
    /// does not list.
    pub fn oca_status(&self) -> Result<OcaStatus, UnknownValue> {
        OcaStatus::try_from(self.status)
    }
}

/// An old-style notification (PDU type 2).
#[derive(Clone, Debug, PartialEq)]
pub struct Notification1<'a> {
    pub target: u32,
    pub method: MethodId,
    pub param_count: u8,
    pub context: &'a [u8],
    pub emitter: u32,
    pub event: EventId,
    pub data: &'a [u8],
}

/// A new-style notification (PDU type 5).
#[derive(Clone, Debug, PartialEq)]
pub struct Notification2<'a> {
    pub emitter: u32,
    pub event: EventId,
    pub exception: bool,
    pub data: &'a [u8],
}

/// Exception notification data (AES70-3-2024 6.2.4.7). Provisional: kind
/// u8, try-again bool, blob.
#[derive(Clone, Debug, PartialEq)]
pub struct ExceptionData {
    /// The exception type: one of [`ExceptionData::UNSPECIFIED`],
    /// [`ExceptionData::CANCELLED_BY_DEVICE`],
    /// [`ExceptionData::OBJECT_DELETED`] and
    /// [`ExceptionData::DEVICE_ERROR`], or a value a later edition adds.
    pub kind: u8,
    pub try_again: bool,
    pub data: Vec<u8>,
}

impl ExceptionData {
    /// Exception type 0: no reason given.
    pub const UNSPECIFIED: u8 = 0;
    /// Exception type 1: the device cancelled the subscription.
    pub const CANCELLED_BY_DEVICE: u8 = 1;
    /// Exception type 2: the emitting object was deleted.
    pub const OBJECT_DELETED: u8 = 2;
    /// Exception type 3: something went wrong in the device.
    pub const DEVICE_ERROR: u8 = 3;
}

impl Encode for ExceptionData {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.kind.encode(out)?;
        self.try_again.encode(out)?;
        self.data.encode(out)
    }
}

impl Decode for ExceptionData {
    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(ExceptionData {
            kind: u8::decode(r)?,
            try_again: bool::decode(r)?,
            data: Vec::<u8>::decode(r)?,
        })
    }
}

/// A keep-alive heartbeat; remembers which width it arrived in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepAlive {
    Seconds(u16),
    Millis(u32),
}

/// The contents of one PDU.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Pdu<'a> {
    Commands {
        response_required: bool,
        messages: Vec<Command<'a>>,
    },
    Responses(Vec<Response<'a>>),
    Notifications1(Vec<Notification1<'a>>),
    Notifications2(Vec<Notification2<'a>>),
    KeepAlive(KeepAlive),
}

/// A decoded PDU with the protocol version it announced.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded<'a> {
    pub version: u16,
    pub pdu: Pdu<'a>,
}

/// Reads the size field of a message and returns the message's bytes after it.
/// `fixed` is the whole fixed part, size field included.
fn message_body<'a>(r: &mut Reader<'a>, fixed: usize) -> Result<Reader<'a>, DecodeError> {
    let size = u32::decode(r).map_err(|_| DecodeError::BadSize)? as usize;
    if size < fixed || size - 4 > r.remaining() {
        return Err(DecodeError::BadSize);
    }
    Ok(Reader::new(r.take(size - 4)?))
}

fn read_messages<'a, T>(
    r: &mut Reader<'a>,
    count: u16,
    fixed: usize,
    mut one: impl FnMut(&mut Reader<'a>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    // Never size the allocation from the declared count: at most one message
    // per `fixed` bytes left, and at most 4096 bytes reserved.
    let mut out = reserve(usize::from(count), r.remaining() / fixed);
    for _ in 0..count {
        let mut body = message_body(r, fixed)?;
        out.push(one(&mut body)?);
    }
    Ok(out)
}

/// Decodes one PDU; the input must be exactly that PDU.
pub fn decode_pdu(bytes: &[u8]) -> Result<Decoded<'_>, DecodeError> {
    if bytes.len() < MIN_PDU_LEN {
        return Err(DecodeError::UnexpectedEnd);
    }
    let mut r = Reader::new(bytes);
    let sync = u8::decode(&mut r)?;
    if sync != SYNC {
        return Err(DecodeError::BadSync(sync));
    }
    let version = u16::decode(&mut r)?;
    if version == 0 {
        return Err(DecodeError::BadVersion(0));
    }
    let size = u32::decode(&mut r)? as usize;
    if size.checked_add(1) != Some(bytes.len()) {
        return Err(DecodeError::BadSize);
    }
    let kind = u8::decode(&mut r)?;
    if kind > 5 {
        return Err(DecodeError::BadPduType(kind));
    }
    let count = u16::decode(&mut r)?;
    // The keep-alive PDU has its own form, checked below.
    if count == 0 && kind != 4 {
        return Err(DecodeError::NoMessages);
    }

    let pdu = match kind {
        0 | 1 => Pdu::Commands {
            response_required: kind == 1,
            messages: read_messages(&mut r, count, COMMAND_FIXED, |b| {
                Ok(Command {
                    handle: u32::decode(b)?,
                    target: u32::decode(b)?,
                    method: MethodId::decode(b)?,
                    param_count: u8::decode(b)?,
                    params: b.rest(),
                })
            })?,
        },
        3 => Pdu::Responses(read_messages(&mut r, count, RESPONSE_FIXED, |b| {
            Ok(Response {
                handle: u32::decode(b)?,
                status: u8::decode(b)?,
                param_count: u8::decode(b)?,
                params: b.rest(),
            })
        })?),
        2 => Pdu::Notifications1(read_messages(&mut r, count, NOTIFICATION1_FIXED, |b| {
            let target = u32::decode(b)?;
            let method = MethodId::decode(b)?;
            let param_count = u8::decode(b)?;
            let context_len = usize::from(u16::decode(b)?);
            // The context, then emitter and event (8 bytes) must fit in the message.
            if context_len + 8 > b.remaining() {
                return Err(DecodeError::BadSize);
            }
            let context = b.take(context_len)?;
            Ok(Notification1 {
                target,
                method,
                param_count,
                context,
                emitter: u32::decode(b)?,
                event: EventId::decode(b)?,
                data: b.rest(),
            })
        })?),
        5 => Pdu::Notifications2(read_messages(&mut r, count, NOTIFICATION2_FIXED, |b| {
            let emitter = u32::decode(b)?;
            let event = EventId::decode(b)?;
            let exception = match u8::decode(b)? {
                0 => false,
                1 => true,
                v => {
                    return Err(DecodeError::UnknownEnumValue {
                        type_name: "NotificationKind",
                        value: u32::from(v),
                    })
                }
            };
            Ok(Notification2 {
                emitter,
                event,
                exception,
                data: b.rest(),
            })
        })?),
        _ => {
            if count != 1 {
                return Err(DecodeError::BadKeepAlive);
            }
            let keep = match r.remaining() {
                2 => KeepAlive::Seconds(u16::decode(&mut r)?),
                4 => KeepAlive::Millis(u32::decode(&mut r)?),
                _ => return Err(DecodeError::BadKeepAlive),
            };
            // An interval of zero decodes: AES70-3-2024 gives it no meaning.
            Pdu::KeepAlive(keep)
        }
    };
    if r.remaining() != 0 {
        return Err(DecodeError::TrailingBytes);
    }
    Ok(Decoded { version, pdu })
}

fn size32(what: &'static str, len: usize) -> Result<u32, EncodeError> {
    u32::try_from(len).map_err(|_| EncodeError::TooLong { what, len })
}

fn len16(what: &'static str, len: usize) -> Result<u16, EncodeError> {
    u16::try_from(len).map_err(|_| EncodeError::TooLong { what, len })
}

/// Appends a message: its size (counting itself) then the body written by `body`.
fn message(
    out: &mut Vec<u8>,
    what: &'static str,
    body: impl FnOnce(&mut Vec<u8>) -> Result<(), EncodeError>,
) -> Result<(), EncodeError> {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    body(out)?;
    let size = size32(what, out.len() - start)?;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
    Ok(())
}

fn write_pdu(pdu: &Pdu<'_>, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    let (kind, count) = match pdu {
        Pdu::Commands {
            response_required,
            messages,
        } => (u8::from(*response_required), messages.len()),
        Pdu::Notifications1(m) => (2, m.len()),
        Pdu::Responses(m) => (3, m.len()),
        Pdu::KeepAlive(_) => (4, 1),
        Pdu::Notifications2(m) => (5, m.len()),
    };
    if count == 0 {
        return Err(EncodeError::NoMessages);
    }
    let start = out.len();
    SYNC.encode(out)?;
    PROTOCOL_VERSION.encode(out)?;
    out.extend_from_slice(&[0; 4]);
    kind.encode(out)?;
    len16("messages", count)?.encode(out)?;
    match pdu {
        Pdu::Commands { messages, .. } => {
            for m in messages {
                message(out, "command", |o| {
                    m.handle.encode(o)?;
                    m.target.encode(o)?;
                    m.method.encode(o)?;
                    m.param_count.encode(o)?;
                    o.extend_from_slice(m.params);
                    Ok(())
                })?;
            }
        }
        Pdu::Responses(messages) => {
            for m in messages {
                message(out, "response", |o| {
                    m.handle.encode(o)?;
                    m.status.encode(o)?;
                    m.param_count.encode(o)?;
                    o.extend_from_slice(m.params);
                    Ok(())
                })?;
            }
        }
        Pdu::Notifications1(messages) => {
            for m in messages {
                message(out, "notification", |o| {
                    m.target.encode(o)?;
                    m.method.encode(o)?;
                    m.param_count.encode(o)?;
                    len16("context", m.context.len())?.encode(o)?;
                    o.extend_from_slice(m.context);
                    m.emitter.encode(o)?;
                    m.event.encode(o)?;
                    o.extend_from_slice(m.data);
                    Ok(())
                })?;
            }
        }
        Pdu::Notifications2(messages) => {
            for m in messages {
                message(out, "notification", |o| {
                    m.emitter.encode(o)?;
                    m.event.encode(o)?;
                    u8::from(m.exception).encode(o)?;
                    o.extend_from_slice(m.data);
                    Ok(())
                })?;
            }
        }
        Pdu::KeepAlive(KeepAlive::Seconds(0) | KeepAlive::Millis(0)) => {
            return Err(EncodeError::BadKeepAlive)
        }
        Pdu::KeepAlive(KeepAlive::Seconds(s)) => s.encode(out)?,
        Pdu::KeepAlive(KeepAlive::Millis(ms)) => ms.encode(out)?,
    }
    let size = size32("pdu", out.len() - start - 1)?;
    out[start + 3..start + 7].copy_from_slice(&size.to_be_bytes());
    Ok(())
}

/// Appends one PDU (protocol version 1) to `out`. On error `out` is left as it was.
/// A PDU of no messages is `EncodeError::NoMessages`, as `decode_pdu` refuses it; a
/// keep-alive of zero is `EncodeError::BadKeepAlive` (the device never sends one).
pub fn encode_pdu(pdu: &Pdu<'_>, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    let start = out.len();
    let result = write_pdu(pdu, out);
    if result.is_err() {
        out.truncate(start);
    }
    result
}
