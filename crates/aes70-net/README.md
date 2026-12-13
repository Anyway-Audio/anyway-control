# aes70-net

AES70 (OCA) over the network, with tokio: the adapters that put the
networking-free cores `aes70-device` and `aes70-controller` on a socket. It
serves a device over TCP, from one server with any number of listeners, and
over any connected byte stream you hand it (a TLS stream, a pipe, a
WebSocket shim). It holds no protocol rule of its own: sessions,
keep-alives, limits and every other rule live in the cores; this crate only
moves bytes and keeps time.

Not yet published (`publish = false`), and early.

## Features

| Feature | Module | What it brings |
|---|---|---|
| `device` | `aes70_net::device` | `Server`, `ServerBuilder`, `DeviceHandle`, `serve_tcp`: a device served over TCP and any byte stream |

No feature is on by default. Feature `device` brings in tokio (`net`,
`rt`, `sync`, `time`); with no feature the crate is empty but for
`PROVISIONAL`.

## Serving a device

`serve_tcp` binds one TCP listener; `Server::run` serves the device until
a listener becomes unusable. Local code reaches the device through the
`DeviceHandle`, in the server's task, so the device needs no lock.

```rust
# #[cfg(feature = "device")]
# fn main() -> std::io::Result<()> {
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_net::device::serve_tcp;

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let mut info = DeviceInfo::default();
info.name = "Amp 1".into();
let device = Device::new(info, Limits::default());
// Port 0: the system chooses; 65000 is the usual OCP.1 port.
let (server, handle) = serve_tcp(device, "127.0.0.1:0").await?;
println!("serving on {}", server.local_addr());
tokio::spawn(server.run());
let open = handle.with(|device| device.sessions_open()).await;
assert_eq!(open, Some(0));
# Ok(())
# })
# }
# #[cfg(not(feature = "device"))]
# fn main() {}
```

A server with several listeners comes from the builder: every listener feeds
the one session table, so a seat taken on one port is taken on all.
`start` binds in the order given; the first failure is returned and nothing
stays bound. `Server::bound()` lists the listeners with the ports the system
chose.

```rust
# #[cfg(feature = "device")]
# fn main() -> std::io::Result<()> {
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_net::device::{ListenerKind, Server};
use std::net::SocketAddr;

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let v4: SocketAddr = "127.0.0.1:0".parse().unwrap();
let v6: SocketAddr = "[::1]:0".parse().unwrap();
# // No IPv6 loopback on this machine: nothing to show.
# if std::net::TcpListener::bind(v6).is_err() { return Ok(()); }
let device = Device::new(DeviceInfo::default(), Limits::default());
let (server, _handle) = Server::builder(device).tcp(v4).tcp(v6).start().await?;
assert_eq!(server.bound().len(), 2);
assert!(server.bound().iter().all(|b| b.kind == ListenerKind::Tcp));
tokio::spawn(server.run());
# Ok(())
# })
# }
# #[cfg(not(feature = "device"))]
# fn main() {}
```

## Your own stream (TLS)

`DeviceHandle::accept_stream` serves any connected stream that is
`AsyncRead + AsyncWrite + Unpin + Send` as one session, as an accepted TCP
connection is served: accept TLS (or anything else) yourself and hand the
wrapped stream over. It is read and written through `poll_read` /
`poll_write` / `poll_flush` only, so a stream that moves one byte at a time
works. It returns false once the server has stopped. A server with no
listener at all serves only what it is handed.

A read that gives 0 bytes is the end of the stream and ends the session: a
stream with no data for now (a WebSocket shim after a ping frame, say) must
return `Pending`, not an empty `Ready`. When the session ends otherwise
(the device closed it, or evicted it), the server calls `poll_shutdown`,
so a TLS stream can send its close, and drops the stream once that is done
or after 5 s; a stream that failed is dropped at once. A stream that is
always ready does not hold the server's task: the task takes one unit of
tokio's work budget per turn and yields when it is spent.

```rust
# #[cfg(feature = "device")]
# fn main() -> std::io::Result<()> {
use aes70_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Pdu};
use aes70_device::model::{oca_device_manager, OcaStatus};
use aes70_device::{Device, DeviceInfo, Limits};
use aes70_net::device::Server;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let mut info = DeviceInfo::default();
info.name = "Amp 1".into();
let (server, handle) = Server::builder(Device::new(info, Limits::default()))
    .start()
    .await?;
tokio::spawn(server.run());

// Stands in for a TLS stream: one end to the server, the other ours.
let (mut ours, theirs) = tokio::io::duplex(4096);
assert!(handle.accept_stream(theirs).await);

// GetDeviceName on the device manager (object 1), as raw OCP.1.
let mut params = Vec::new();
let command = Command::with_params(1, 1, oca_device_manager::GET_DEVICE_NAME, &(), &mut params)
    .unwrap();
let mut pdu = Vec::new();
encode_pdu(&Pdu::Commands { response_required: true, messages: vec![command] }, &mut pdu)
    .unwrap();
ours.write_all(&pdu).await?;
let mut framer = Framer::default();
let mut buf = [0u8; 1024];
let answer = loop {
    if let Some(pdu) = framer.next_pdu().unwrap() {
        break pdu;
    }
    let n = ours.read(&mut buf).await?;
    framer.push(&buf[..n]);
};
let Pdu::Responses(responses) = decode_pdu(&answer).unwrap().pdu else { panic!() };
assert_eq!(responses[0].oca_status().unwrap(), OcaStatus::OK);
let (name,): (String,) = responses[0].params().unwrap();
assert_eq!(name, "Amp 1");
# Ok(())
# })
# }
# #[cfg(not(feature = "device"))]
# fn main() {}
```

## Limits

- Per connection the server holds at most one batch taken from the device
  (and the task one 64 KiB read buffer for all): it takes the next batch
  only once the last one is written and flushed. A peer that does not read
  leaves its bytes queued in the device, where `Limits::max_queued_bytes`
  bounds them and the device closes the session.
- The device decides who is closed: bytes that do not frame, a PDU that
  does not decode, a queue past its limit, three silent keep-alive
  intervals. The server shuts down (`poll_shutdown`, up to 5 s, at most
  256 streams at once) and drops the stream of every session the device
  closed, and ends the session of every stream that ends (a read of 0
  bytes) or fails.
- A full session table: a newcomer is refused (its stream closed at once)
  while every session is fresh. Once a session without heartbeat has been
  silent `Limits::min_idle_evict_ms`, the device evicts it for the
  newcomer: the server shuts down the evicted session's stream in the same
  turn (over TCP its peer sees end-of-file) and serves the newcomer. A session with a
  heartbeat is never the one evicted.
- An accept error about one incoming connection is skipped; running out of
  file descriptors or memory pauses that listener for 100 ms; a listener
  that is unusable ends `Server::run` with its error.

`tests/hostile_device.rs` sends damaged, oversized and endless input over
TCP beside a well-behaved client and checks that nothing panics, the
well-behaved client is still answered, and memory stays bounded and returns
to its baseline.

## What is not there

- No TLS itself: hand a TLS stream to `accept_stream`.
- No UDP.
- No WebSocket (a shim can be handed to `accept_stream`).
- No discovery (mDNS / DNS-SD).
- The controller side is not here yet.

## Changes in 0.1.0-alpha.5

- New crate. Module `device` (feature `device`) is the TCP server of
  `aes70_device::tcp` (feature `tokio`), moved: `serve_tcp`, `Server`
  (`local_addr`, `run`) and `DeviceHandle::with` keep their signatures
  and behaviour.
- New in the move: `Server::builder` and `ServerBuilder` (`tcp`,
  `tcp_listener`, `start`, which returns `(Server, DeviceHandle)`) for a
  server with any number of listeners, or none; `Server::bound()`, every
  listener as `Bound { kind, addr }` with `ListenerKind::Tcp` (both
  `#[non_exhaustive]`); `DeviceHandle::accept_stream`, any connected byte
  stream served as one session. A session evicted by the device's idle rule
  has its connection closed. A stream whose session ends is shut down
  (`poll_shutdown`, up to 5 s) before it is dropped.

## Rust version

`aes70-net` declares Rust 1.85, the version tokio 1.54 declares.

## Provisional rules

`aes70_net::PROVISIONAL` lists the adapters' rules that neither the
standard nor the wire-format notes settle, one line each. There are none:
the adapters add no rule of their own.
