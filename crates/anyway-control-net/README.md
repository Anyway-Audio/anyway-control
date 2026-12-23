# anyway-control-net

AES70 (OCA) over the network, with tokio: the adapters that put the
networking-free cores `anyway-control-device` and `anyway-control-client` on a socket. It
serves a device over TCP, from one server with any number of listeners, and
over any connected byte stream you hand it (a TLS stream, a pipe, a
WebSocket shim). It holds no rule of the standard of its own:
sessions, keep-alives, limits and every other protocol rule live in the
cores; this crate moves bytes and keeps time. The only rules it adds are
the mirror supervisor's reconnection and write queue, listed under
"Provisional rules" below.

This crate is early: expect its API to change between alpha releases.

## Features

| Feature | Module | What it brings |
|---|---|---|
| `device` | `anyway_control_net::device` | `Server`, `ServerBuilder`, `DeviceHandle`: a device served over TCP and any byte stream; `PeerFilter`, `IpPrefix`, `Refused`, `PeerInfo`: who may connect and what each session may do |
| `controller` | `anyway_control_net::controller` | `Client`, `connect_tcp`, `connect_stream`: a controller connected over TCP and any byte stream; `mirror_tcp`, `mirror`, `MirrorHandle`, `MirrorOptions`: the live mirror over either, with reconnection |
| `websocket` (with `device`) | `anyway_control_net::ws` | `WsStream` (made with `WsStream::from_raw`): a WebSocket, its handshake done, as a byte stream for `DeviceHandle::accept_stream`; `SUBPROTOCOL`, `MAX_MESSAGE_BYTES`, `TEXT_CLOSE_CODE`, `BAD_DATA_CLOSE_CODE`; `DeviceHandle::accept_ws_stream` |
| `unstable-tungstenite` (with `websocket`) | `anyway_control_net::ws` | `WsStream::new`, `WsStream::into_inner`, `config` and the re-export `ws::tokio_tungstenite`: tungstenite's own types, exempt from semver (they change when this crate moves to another tokio-tungstenite) |
| `websocket` with `controller` | `anyway_control_net::controller` | `connect_ws`, `mirror_ws`, `check_ws_url`, `WsConnectError`, `WsUrlError`, `WS_CONNECT_TIMEOUT`, `WS_MAX_RESPONSE_HEAD_BYTES`, `MAX_URL_BYTES`: a controller and the live mirror over a WebSocket to a device's web listener (`ws://host[:port][/path]`) |
| `web` (with `websocket`) | `anyway_control_net::web` | `WebOptions`, `File`, `OriginPolicy`, `OriginList`, `BadOrigin`; `ServerBuilder::web` and `web_or`, `ListenerKind::WebSocket`: a web listener serving a page's files and the WebSocket upgrade on one HTTP port, to pages from the local network only |
| `secure` (with `device`, `controller` or both) | `anyway_control_net::secure` | `Security`, `Mode`, `Event`, `Keeper`, `Folder`; `Server::secured` and `ServerBuilder::secure_tcp`, `ListenerKind::Tls`; `secure::controller`: approved controllers only, over TLS 1.3 (rustls on ring) |

No feature is on by default. Each feature brings in tokio (`net`,
`rt`, `sync`, `time`); with no feature the crate is empty but for
`PROVISIONAL`. `device` also brings in `if-addrs` 0.13.4 (MIT OR
BSD-3-Clause), which reads the machine's interface addresses and netmasks
for the peer filter; it is already in the workspace through `anyway-dns`. `websocket` also brings in `tokio-tungstenite` 0.30.0
(handshake only: no connect helper, no TLS), 32 packages more than `device`
alone (`cargo tree -e normal`); `web` adds no package beyond those
(`httparse`, already among them, is named directly).

## Serving a device

`Server::open_to_everyone` lets everyone who may connect change the device;
`Server::secured` (feature `secure`) lets approved controllers only, once the
device's owner has turned that on with `Security::set_mode`, and until then
everyone as well: every server says which. `ServerBuilder::start` binds its listeners; `Server::run` serves the device until
a listener becomes unusable. Local code reaches the device through the
`DeviceHandle`, in the server's task, so the device needs no lock.

```rust
# #[cfg(feature = "device")]
# fn main() -> std::io::Result<()> {
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::Server;

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let mut info = DeviceInfo::default();
info.name = "Amp 1".into();
let device = Device::new(info, Limits::default());
// Port 0: a free port of 49152 to 65535; 65000 is the usual OCP.1 port.
let (server, handle) = Server::open_to_everyone(device)
    .tcp(([127, 0, 0, 1], 0).into())
    .start()
    .await?;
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
stays bound. `Server::bound()` lists the listeners with the ports chosen.

**Ports.** AES70-3-2024 8.4.3.1.1 and 8.4.3.4.1 give the ports: an OCP.1
TCP listener uses 49152 to 65535 (`DYNAMIC_PORTS`), a WebSocket one 80 or
that range. `start` fails with `InvalidInput` for a listener asked on any
other port (an already bound `tcp_listener` included), and binds port 0 at
a free port of the range, not wherever the system would. A web listener
that serves a page and that page's own WebSocket, and is not announced, is
`WebOptions::private()`: any port, `Bound::private`, and discovery's
`announce_server` passes it over.

**Lightweight notifications.** A subscription in Lightweight mode
(AES70-3-2024 8.4.3.1.3, 8.4.3.4.3) has its notifications sent as UDP
datagrams, one PDU each, to the address it gives (`Ocp1IPNetworkAddress`:
an `OcaString` address, then the port; a null address means the
subscriber). `start` binds a UDP socket for IPv4 and one for IPv6 (where
the system has it) on ports of the system's choice
(`Server::lightweight_addrs`), receives nothing on them, and sends from
them outside every session's queue; `ServerBuilder::lightweight(false)`
binds none, and the device then answers such a subscription
`NotImplemented`.

```rust
# #[cfg(feature = "device")]
# fn main() -> std::io::Result<()> {
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::{ListenerKind, Server};
use std::net::SocketAddr;

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let v4: SocketAddr = "127.0.0.1:0".parse().unwrap();
let v6: SocketAddr = "[::1]:0".parse().unwrap();
# // No IPv6 loopback on this machine: nothing to show.
# if std::net::TcpListener::bind(v6).is_err() { return Ok(()); }
let device = Device::new(DeviceInfo::default(), Limits::default());
let (server, _handle) = Server::open_to_everyone(device).tcp(v4).tcp(v6).start().await?;
assert_eq!(server.bound().len(), 2);
assert!(server.bound().iter().all(|b| b.kind == ListenerKind::Tcp));
tokio::spawn(server.run());
# Ok(())
# })
# }
# #[cfg(not(feature = "device"))]
# fn main() {}
```

## Who may connect, and what they may do

Every listener of a server checks each connection as it is accepted,
before reading or writing a byte: `ServerBuilder::peer_filter` takes a
`PeerFilter`.

- `PeerFilter::LocalSubnets`, the default: loopback peers (this machine),
  and peers on the subnet of the address the connection arrived at (some
  interface holds a prefix, its address and netmask, containing both the
  peer and that local address). Link-local peers (169.254.0.0/16,
  fe80::/10) reaching a link-local address are accepted as well. The
  interfaces are read with `if-addrs` (`getifaddrs` on Linux and macOS,
  `GetAdaptersAddresses` on Windows), again at most once a second. The
  default is tested end to end on Linux, without root, in an unprivileged
  user and network namespace with a dummy interface
  (`tests/peer_filter.rs`; skipped where such namespaces are not
  allowed); on macOS and Windows only as far as CI builds it (UNVERIFIED
  there).
- `PeerFilter::Loopback`: this machine only.
- `PeerFilter::Prefixes(vec![...])`: exactly the `IpPrefix`es given
  (`IpPrefix::new`, `IpPrefix::from_netmask`, `IpPrefix::local_subnets`).
- `PeerFilter::Any`: everybody, as before the filter existed. Use it for a
  device that must be reached across routers or a VPN.

A refused connection is closed at once, counted
(`DeviceHandle::refused_connections`) and reported: by default one line on
standard error, at most one every 10 s, carrying how many more were
refused meanwhile; `ServerBuilder::on_refused` takes the reports instead
(`|_| {}` drops them). Streams handed to `DeviceHandle::accept_stream`
have no address and are not filtered. The filter trusts the source
address, which a host on the same network can forge: it keeps out the
rest of the world, not a neighbour.

Each admitted session also gets an access level from the access policy
(`ServerBuilder::access_policy`, asked with the peer's address and the
listener; by default every session is full). `network_access(Access::ReadOnly)`
gives loopback peers full control and everyone else read-only: reads,
searches and subscriptions answer as usual, and every other method answers
`PermissionDenied` (status 15) with the session left open (see
"Read-only sessions" in the `anyway-control-device` README). Read-only sessions
hold at most half of the session table by default, so they cannot keep a
full controller out.

Loopback means this machine to both the filter and `network_access`: a
remote peer arriving through a proxy or forward on the device's machine (a
container runtime's userland proxy, an SSH `-L` forward, a reverse proxy)
comes from 127.0.0.1 and is accepted with full access (feature `secure` has
`Security::trust_this_machine` for such a machine), and a local program
that connects to one of the machine's network addresses is treated as the
network. An IPv4 peer on a dual-stack listener counts as its IPv4 address,
so `Prefixes` needs IPv4 prefixes for it (`::/0` does not hold it). A
refusal report counts the refusals since the previous report, so the tail
of a burst followed by silence is only in `refused_connections`. `DeviceHandle::accept_stream_with` hands over a
stream with the access you choose.

**The full policy** (Provisional). `ServerBuilder::admission_policy` is
asked, as each session opens, with an `Admission`: the peer (`PeerInfo`:
address and listener), its port, the WebSocket upgrade's `Origin` as sent
(`None` over TCP or when there is none; it has passed the origin rule
already) and the fingerprint of the key the peer proved, over the secure
transport (feature `secure`; `None` over any other). It answers the session's `Grant` (see "Read-only
sessions" in the `anyway-control-device` README): who it is, its role
(viewer, operator, admin), how it came. `Admission::grant(access)` is the
grant a server gives today: a local principal from loopback, else an
anonymous one; the role of `access`; `Via::Tcp` or `Via::WebSocket`; the
peer's address. Such a grant is the default every peer gets, so its Admin
role has no claim to the seat the device keeps for an admin
(`Limits::admin_seats`): only a loopback peer has, or a peer whose grant a
policy marks with `Grant::assigned()` because it knows that peer. One
address holds at most four sessions (`Limits::max_sessions_per_address`):
a fifth session from it is refused unless one of its own sessions sends no
keep-alive and has been silent for 30 s (`Limits::min_idle_evict_ms`),
which the newcomer then replaces. The addresses of one IPv6 /64 hold
together at most three quarters of the sessions, 12 of 16
(`Limits::max_sessions_per_ipv6_subnet`), under the same rule. That share
grows with `Limits::max_sessions`; a site whose controllers are all in one
IPv6 /64, a common LAN, gets three quarters of the table and no more unless
it sets that limit (`Some(usize::MAX)` for none) or makes the table a third
larger. Loopback is
not counted. `access_policy` and `network_access` are this with today's
two levels, so nothing changes for a server that sets neither. The device's
authorizer then decides each command from the grant
(`Device::set_authorizer`). `DeviceHandle::accept_stream_as` hands over a
stream with a grant you choose.

```rust
# #[cfg(feature = "device")]
# fn main() -> std::io::Result<()> {
use anyway_control_device::{Access, Device, DeviceInfo, Limits};
use anyway_control_net::device::{PeerFilter, Server};

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let device = Device::new(DeviceInfo::default(), Limits::default());
let (server, handle) = Server::open_to_everyone(device)
    .tcp("127.0.0.1:0".parse().unwrap())
    // The default: loopback, and the subnet each connection arrives on.
    .peer_filter(PeerFilter::LocalSubnets)
    // This machine keeps full control; the network may only read.
    .network_access(Access::ReadOnly)
    .on_refused(|refused| eprintln!("amp: {refused}"))
    .start()
    .await?;
tokio::spawn(server.run());
assert_eq!(handle.refused_connections(), 0);
# Ok(())
# })
# }
# #[cfg(not(feature = "device"))]
# fn main() {}
```

## Approved controllers only (feature `secure`)

Give the server a `secure::Security` and a secure listener. **That alone
protects nothing**: a new `Security` is in `Mode::Open`, and the device
takes changes from everyone until its owner calls `set_mode` (below).

```rust
# #[cfg(all(feature = "secure", feature = "device"))]
async fn serve(device: anyway_control_device::Device) -> std::io::Result<()> {
    use anyway_control_net::{device::Server, secure::Security};

    // The device's key and its approved controllers, kept in this folder.
    // Not opened: do not serve at all, as without it everyone may do anything.
    let security = Security::open_folder("Hall rack", "/var/lib/hall-rack")?;
    if let Some(fault) = security.fault() {
        eprintln!("{fault}");
    }
    let (server, _handle) = Server::secured(device, security.clone())
        .tcp(([0, 0, 0, 0], 50000).into())
        .secure_tcp(([0, 0, 0, 0], 50001).into())
        .start()
        .await?;
    // From the device's own commands, later:
    //   security.requests()                            who asks
    //   security.approve(&"482913".parse()?, role)     the digits they show
    //   security.set_mode(Mode::Secure)                now it counts
    //   security.recover()                             the way back
    server.run().await
}
# fn main() {}
```

**Until `set_mode`, one thing changes.** In `Mode::Open` everyone who can
reach the device controls it, as without this, but only an approved admin
may silence it for all controllers (DisableNotifications) or
lock the root block or a manager. Controllers can already be approved. In `Mode::Secure` an approved controller has its role over the
secure transport, this machine (loopback) stays an admin, and everybody
else, any other maker's controller included, reads and subscribes over
plain AES70 but changes nothing. `Mode::SecureStrict` shows strangers
nothing. `set_mode` refuses to lock everyone out.

A controller (features `secure` and `controller`) calls
`secure::controller::ask_to_pair`, shows the six digits of `Asking::code`,
waits in `Asking::answer`, asks the person whether the device said yes, and
keeps the key `Pairing::confirm` gives. From then on
`secure::controller::connect_known` connects, and refuses any other device
in its place. Keep approved devices off `connect_tcp`: nothing in this crate
falls back to it.

The keys, the digits and the store are the crate `anyway-trust`. The
protocol, what all this stops and what it does not are in
[`docs/design/secure-control.md`](https://github.com/Anyway-Audio/anyway-control/blob/main/docs/design/secure-control.md).

## Connecting a controller

`controller::connect_tcp(addr, limits)` connects to a device
(`TCP_NODELAY` on) and spawns one task that owns the socket and the
`Connection` of `anyway-control-client`. The `Client` it returns is
cloneable, `Send` and `Sync`, and a `Caller` and `Subscriber`, so the
generated proxies work over it and their futures can be spawned:

```rust,no_run
# #[cfg(feature = "controller")]
# async fn example(gain_ono: u32) -> Result<(), Box<dyn std::error::Error>> {
use anyway_control_client::generated::{events::oca_gain, OcaGainProxy};
use anyway_control_client::Limits;
use anyway_control_net::controller::{connect_tcp, Client};

let client = connect_tcp("192.0.2.10:65000", Limits::default()).await?;
let gain: OcaGainProxy<Client> = client.object(gain_ono);
gain.set_gain(-6.0).await?;
let mut changes = client.watch_property(gain_ono, oca_gain::gain_changed).await?;
while let Some(value) = changes.next().await {
    println!("{:?}", value?);
}
# Ok(())
# }
# fn main() {}
```

- `Client::subscribe(emitter, event)` gives a `Subscription` once the
  device has answered; each one gets every notification for its pair, and
  dropping it unsubscribes. `watch_property(ono, reader)` subscribes to
  the object's property-changed event and yields the values the reader
  takes. `subscribe_event(ono, events::<class>::<EVENT>_EVENT)` does the
  same for any other event, yielding its data typed; the object must be of
  the event's class or a subclass, which is not checked, so prefer the
  proxy's `subscribe_<event>()`. An exception notification is
  `Err(Error::Exception(data))`, never decoded as a value.
- A subscription buffers up to `SUBSCRIPTION_BUFFER` (256) notifications
  and `SUBSCRIPTION_BUFFER_BYTES` (1 MiB) of their data; past either the
  oldest are dropped, and the reader's next item is `Err(Lagged(n))`
  (`Err(Error::Lagged(n))` for a typed one).
- An I/O error or end of stream closes with `CloseReason::Transport`;
  `Client::close` with `CloseReason::Local`, as does dropping every
  `Client`. `closed()` resolves with the reason, and a call made once
  closed is `Err(Error::Closed(reason))` at once.
- The connection's clock counts milliseconds of tokio's `Instant` from the
  connect.

### Over WebSocket (features `controller` and `websocket`)

`controller::connect_ws(url, limits)` does the same over a WebSocket to a
device's web listener, for a URL `ws://host[:port][/path]` (port 80 and
path `/` when absent; the `Client` it returns is the same). The URL is
read strictly: `wss://` is refused (this client has no TLS), as are a URL
over 2048 bytes, user information, a fragment, a path or query that is not a
valid request target (`<`, `>`, `` ` ``, `{`, `"`...), an IPv4 address
written as IPv6 and the unspecified address, a port with leading zeros, `127.1` and the other
spellings of an address that a device would refuse as `Host`. It sends
`Host` as the URL's host (and port, unless 80), the subprotocol
`AES70-OCP.1` (a device that does not echo it is refused) and no `Origin`:
a program, not a browser, which the web listener accepts. The listener
checks `Host` on every request, so **a URL with a public name is refused
by the device (403)**, even when the name resolves to it: dial a device by
its private or loopback address, a `.local` name, or a name its owner has
listed. The connect is cut at `WS_CONNECT_TIMEOUT` (10 s, name lookup and
handshake included); the response head is read up to 16 KiB; messages are
at most 64 KiB, as on the device's side. Text from a URL or a server that an error echoes is shown as visible
ASCII only (the rest as `\u{..}`) and capped. The device must also echo no
extension (none is offered) and exactly one `Sec-WebSocket-Protocol`.
Failures are `WsConnectError`
(`Url`, `Connect` with the OS error, `Timeout`, `Refused { status }` for a
403, 503, 404 or a plain web server's 200, `Handshake` for anything else
that is not a WebSocket server's answer), each with a sentence that says
what to do, and each converts to `io::Error`. Commands, subscriptions,
keep-alives and close work as over TCP. `controller::mirror_ws(url,
options)` is `mirror_tcp` over it, with the same reconnection; it returns
`Err(WsUrlError)` at once for a URL that cannot be opened. `check_ws_url`
only reads a URL.

```rust,no_run
# #[cfg(all(feature = "controller", feature = "websocket"))]
# async fn example() -> Result<(), Box<dyn std::error::Error>> {
use anyway_control_client::generated::OcaDeviceManagerProxy;
use anyway_control_client::Limits;
use anyway_control_net::controller::{connect_ws, Client};

// A device's web listener, by its address (the address is an example).
let client = connect_ws("ws://192.0.2.10:65080/", Limits::default()).await?;
let manager: OcaDeviceManagerProxy<Client> = client.object(1);
println!("{}", manager.get_device_name().await?);
# Ok(())
# }
# fn main() {}
```

## The live mirror over the network

`controller::mirror_tcp(addr, options)` starts a task that connects to
the device (`TCP_NODELAY` on), runs `anyway-control-client`'s `Mirror` on the
connection and, with `MirrorOptions::reconnect` (on by default),
connects again after a failed attempt or a loss, waiting
`first_retry_ms` (doubled after each attempt that does not stay `Live`
for 10 s, up to `max_retry_ms`, each wait less a random part of up to a
quarter of it). The schedule is `anyway_control_client::reconnect`'s
`Reconnect`, the one the browser's session keeps, so desktop, phone and
page controllers come back to a flapping device the same way. The `MirrorHandle` it returns reads the
copy and asks for work from any thread, async or not: `read`,
`take_changes`, `watch`, `unwatch`, `watch_all`, `set`, `changed`,
`set_waker`, `client` (a `Client` sharing the mirrored connection),
`is_running`, `last_loss` and `failed_attempts`. A graphical program runs
the mirror on a tokio runtime and reads it from its own thread; the waker
asks for a redraw (the address is an example):

```rust,no_run
# #[cfg(feature = "controller")]
# fn main() {
use anyway_control_client::mirror::{Change, MirrorState};
use anyway_control_client::model::oca_gain;
use anyway_control_client::ocp1::Value;
use anyway_control_net::controller::{mirror_tcp, MirrorOptions};

let runtime = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .expect("a runtime");
let _inside = runtime.enter();
let mirror = mirror_tcp("192.0.2.10:65000".into(), MirrorOptions::default());
mirror.set_waker(|| { /* ask the user interface for a redraw */ });
mirror.watch_all();

// On each redraw:
for change in mirror.take_changes() {
    match change {
        Change::State(MirrorState::Live) => { /* draw the whole tree */ }
        Change::Property { ono, id } => {
            let value = mirror.read(|m| m.object(ono)?.property(id).map(|p| p.state.clone()));
            println!("#{ono} {id:?}: {value:?}");
        }
        _ => {}
    }
}
if let Ok(gain) = mirror.read(|m| m.find("Ch 1/Gain")) {
    if let Err(e) = mirror.set(gain, oca_gain::PROP_GAIN, Value::F32(-6.0)) {
        eprintln!("not written: {e}");
    }
}
# }
# #[cfg(not(feature = "controller"))]
# fn main() {}
```

`controller::mirror(connect, options)` is the same over any stream: the
task calls `connect` for every attempt and runs the mirror on the
`AsyncRead + AsyncWrite + Unpin + Send` stream its future gives. That
closure is where the address is resolved (it may give another one each
time) and where a TLS handshake, or any other wrapping, goes. The closure
is called in the mirror's task and must not block; only its future is cut
at `connect_timeout_ms`, so blocking work goes inside the future (through
`spawn_blocking`, say). An attempt
fails when the future is `Err`, takes longer than `connect_timeout_ms`
(it is then dropped), or when the connection is lost before it has
stayed `Live` for 10 s; `failed_attempts()` counts them since a
connection last did, and without `reconnect` the first one ends the task
(`Change::Ended`). The stream is used as `connect_stream` uses it; its
shutdown (up to 5 s) runs in a task of its own and never holds the next
attempt.

```rust,no_run
# #[cfg(feature = "controller")]
# fn main() {
use anyway_control_net::controller::{mirror, MirrorOptions};
use tokio::net::TcpStream;

let runtime = tokio::runtime::Builder::new_multi_thread()
    .enable_all()
    .build()
    .expect("a runtime");
let _inside = runtime.enter();
let handle = mirror(
    || async {
        // Resolved again on every attempt: a discovery lookup could go here.
        let tcp = TcpStream::connect("192.0.2.10:65000").await?;
        tcp.set_nodelay(true)?;
        // A TLS handshake goes here: return the wrapped stream instead.
        Ok(tcp)
    },
    MirrorOptions::default(),
);
handle.watch_all();
# }
# #[cfg(not(feature = "controller"))]
# fn main() {}
```

`tests/hostile_controller.rs` plays a hostile device over TCP (the
recorded session of a real amp damaged, random bytes, an endless flood of
notifications nobody asked for, silence) against `mirror_tcp` and checks
that nothing panics or hangs and that memory stays bounded and returns to
its baseline.

## Your own stream (TLS)

`DeviceHandle::accept_stream` serves any connected stream that is
`AsyncRead + AsyncWrite + Unpin + Send` as one session, as an accepted TCP
connection is served: accept TLS (or anything else) yourself and hand the
wrapped stream over. It is read and written through `poll_read` /
`poll_write` / `poll_flush` only, so a stream that moves one byte at a time
works. It returns false once the server has stopped. A server with no
listener at all serves only what it is handed.

On the controller side, `controller::connect_stream(stream, limits)` runs
a connection over any such stream (`+ 'static`), as `connect_tcp` does
over the socket it opens, and returns the `Client` at once; it must be
called inside a tokio runtime. The stream is used as it is (for a
`TcpStream`, turn `TCP_NODELAY` on first) and is read and written the same
way, `poll_read` / `poll_write` / `poll_flush` only. When the connection
closes, the stream is shut down (`poll_shutdown`, in a task of its own, up
to 5 s) unless it failed; `closed()` does not wait for that. At most 256
such shutdowns run at once in the process, across all its runtimes; a
stream closed past that is dropped without one, and a runtime that is not
being driven keeps its shutdowns' places until it runs them or is
dropped. The same two
rules hold: a read of 0 bytes ends the connection, and an always-ready
stream does not hold the runtime (the task takes one unit of work budget
per turn); `Interrupted` is retried on a later poll, but after 1024 in a
row with no byte read or written the stream is taken as failed
(`CloseReason::Transport`).

A read that gives 0 bytes is the end of the stream and ends the session: a
stream with no data for now (a WebSocket shim after a ping frame, say) must
return `Pending`, not an empty `Ready`. When the session ends otherwise
(the device closed it, or evicted it), the server calls `poll_shutdown`,
so a TLS stream can send its close, and drops the stream once that is done
or after 5 s; a stream that failed is dropped at once. A stream that is
always ready does not hold the server's task: the task takes one unit of
tokio's work budget per turn and yields when it is spent. `Interrupted` is
retried on a later turn; after 1024 in a row with no byte read or written
the stream is taken as failed and its session ended.

```rust
# #[cfg(feature = "device")]
# fn main() -> std::io::Result<()> {
use anyway_control_device::ocp1::{decode_pdu, encode_pdu, Command, Framer, Pdu};
use anyway_control_device::model::{oca_device_manager, OcaStatus};
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::Server;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let mut info = DeviceInfo::default();
info.name = "Amp 1".into();
let (server, handle) = Server::open_to_everyone(Device::new(info, Limits::default()))
    .streams_only()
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

## A page and OCP.1 over WebSocket (feature `web`)

`ServerBuilder::web(addr, options)` adds a web listener: one HTTP port
serving the files of `WebOptions::files` (a table in memory, filled with
`include_bytes!`; there is no file system behind it) and, on
`WebOptions::ws_path` (`/` by default), the WebSocket upgrade to OCP.1
with the subprotocol `AES70-OCP.1`. Each WebSocket is a session of the
device like a TCP connection, in the same session table.
`ServerBuilder::web_or(addr, fallback, options)` binds `fallback` when
`addr` cannot be bound (port 80 without the right to it); `Server::bound`
lists the listener as `ListenerKind::WebSocket` with the port it got.

```rust
# #[cfg(feature = "web")]
# fn main() -> std::io::Result<()> {
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::{ListenerKind, Server};
use anyway_control_net::web::{File, WebOptions};

static FILES: &[File] = &[
    File::new("/index.html", "text/html; charset=utf-8", b"<!doctype html><title>Amp</title>"),
    // A gzipped file is sent as it is, with Content-Encoding: gzip:
    // File::gzip("/app.wasm", "application/wasm", include_bytes!("app.wasm.gz")),
];

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let device = Device::new(DeviceInfo::default(), Limits::default());
// An engine would bind 0.0.0.0:80, falling back to a high port.
let (server, _handle) = Server::open_to_everyone(device)
    .tcp("127.0.0.1:0".parse().unwrap())
    .web_or(
        "127.0.0.1:80".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        WebOptions::new(FILES).allow_host("studio.example"),
    )
    .start()
    .await?;
let web = server.bound()[1];
assert_eq!(web.kind, ListenerKind::WebSocket);
println!("open http://{}/", web.addr);
tokio::spawn(server.run());
# Ok(())
# })
# }
# #[cfg(not(feature = "web"))]
# fn main() {}
```

Who may connect (the owner's ruling: control only from pages served by
engines on the local network). Every request's `Host` must be an IPv4
literal in 10/8, 172.16/12, 192.168/16, 169.254/16 or 127/8, a bracketed
IPv6 literal in fc00::/7, fe80::/10 or `::1`, a name ending in `.local`,
`localhost`, or a host listed with `WebOptions::allow_host` (exact names
or literals only; 100.64/10, carrier NAT and some mesh VPNs, is refused
unless listed); anything else is 403. This stops DNS rebinding. On the
upgrade, `WebOptions::origin_policy` decides which pages may open the
WebSocket:

| `OriginPolicy` | Accepts an `Origin` of |
|---|---|
| `SameHost` (default) | the engine's own page: the same host and port as the request's `Host` |
| `Listed` | that, the exact `host:port` origins given with `WebOptions::allow_origin`, and the origins of an `OriginList` (`WebOptions::listed`), which may change while the server runs (other engines, from their peer list or DNS-SD) |
| `LocalNetwork` | any `http://` page whose host passes the `Host` rule, any port: wider than "pages served by engines" (a router's or NAS's page qualifies), for reaching an engine from another engine's page before peer lists exist |

Under `SameHost` a page must build its WebSocket URL from `location.host`
(`"ws://" + location.host + "/"`): a page loaded by name that dials the
engine by address (or the other way round) sends an `Origin` other than
the `Host` and is refused.

An `OriginList` is a handle to one shared list, cheap to clone: give one
clone to `WebOptions::listed` (which also sets `OriginPolicy::Listed`) and
keep another to change it with `insert`, `remove`, `set` (the whole list
at once, all or nothing), `set_lossy` (the whole list at once, from the
valid entries; the refused ones are returned) and `clear`. It takes
`http://host[:port]` or `host[:port]`, the port 80 when not written, drops
one trailing dot of a name or IPv4 literal (an SRV target such as `engine-2.local.`; an
`Origin` with a dot is still refused), reads the host by the strict rules
below and stores it normalised as `http://host:port` (`Engine-2.Local` is
`engine-2.local`, `[fd00:0::7]` is `[fd00::7]`). `https`, `ws`, `null`, a
path, user information, or a name that is not ASCII is refused with
`BadOrigin`: there is no IDNA conversion here, so convert an
internationalised name to its punycode form (`xn--…`, what a browser
sends) first. An `Origin` matches an entry when it reads to the same host
and port: no wildcard, no sub-domain. The fixed origins of
`WebOptions::allow_origin` are compared in the same normalised form.

Feed the list from DNS-SD with `set_lossy`, once per change, built from
the whole set of engines found (both forms of each: its address and its
`.local` name): one bad record then neither blocks the update nor leaves
engines that have left in the list, and an upgrade never sees part of
the old list and part of the new (as `clear` followed by `insert` would
show). The entries come from the network: make the list with
`OriginList::with_limit(n)` (past `n`, `insert` and `set` refuse and
`set_lossy` keeps the first `n`), or cap what you feed it; `new()` has no
bound. Under a limit, put the entries you know first and log the refusals
whose `list_full()` is true, or a full list leaves engines out silently. The list is only as trustworthy as what feeds it: DNS-SD is not
authenticated, so any host of the local network that announces itself as
an engine gets its page listed. The `Origin` check keeps out pages of
remote web sites and unannounced local pages, not hosts of the local
network, which can connect without a browser and send no `Origin`.

Each upgrade reads the list as it checks its `Origin`, so a change applies
to every upgrade after it. A session already open is not closed when its
origin is removed: the origin is checked at the upgrade only and a session
keeps no record of it, so there is no way to close the sessions of one
origin. Every session ends only with the server, by aborting the task that
runs `Server::run`; that drops the `Device` and its state, and a new
listener may get another port (port 0, or `web_or`'s fallback). The
engine's own page needs no entry, whatever port the listener got: under
`Listed` the request's own `Host` is accepted as under `SameHost`. To
accept the own page under another name as well, insert that origin after
`start`, with the port from `Server::bound`.

```rust
# #[cfg(feature = "web")]
# fn main() -> std::io::Result<()> {
use anyway_control_device::{Device, DeviceInfo, Limits};
use anyway_control_net::device::Server;
use anyway_control_net::web::{OriginList, WebOptions};

# tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
let engines = OriginList::new();
let device = Device::new(DeviceInfo::default(), Limits::default());
let (server, _handle) = Server::open_to_everyone(device)
    .web("127.0.0.1:0".parse().unwrap(), WebOptions::new(&[]).listed(engines.clone()))
    .start()
    .await?;
let port = server.bound()[0].addr.port();
tokio::spawn(server.run());
// Later, whenever the engines found change: both forms of each engine.
let refused = engines.set_lossy(["http://192.168.1.20:65080", "engine-2.local.:65080"]);
assert!(refused.is_empty());
// This engine's page by name, beside its own Host (accepted already).
engines.insert(&format!("amp-1.local:{port}")).expect("an http origin");
assert!(engines.contains("http://Engine-2.local:65080"));
assert!(engines.insert("https://engine-3.local").is_err());
# Ok(())
# })
# }
# #[cfg(not(feature = "web"))]
# fn main() {}
```

Under every policy an upgrade with no `Origin` (a program, not a
browser) is accepted, `Origin` must be `http://` (an `https` page cannot
open `ws://` anyway), and `Origin: null` is refused unless
`WebOptions::allow_null_origin`. Hosts are read strictly after
lower-casing: no trailing dot, no user information, no IPv6 zone, an IPv4
literal only as four plain decimal parts (`2130706433` and `0x7f.1` are
refused).

Two limits of the refusals, from the server review: a refusal that is
still being written can be cut by a newcomer from the same address (the
newcomers displace refusals first, by design), and on a real network a
reset could overtake a refusal while the client is still sending, so that
the client sees a reset and not the 403 (unverified; loopback tests do not
show it).

Files: `GET` and `HEAD` only (405 otherwise, with `Allow`), the path
matched exactly (404), `/` served as `WebOptions::index`
(`/index.html`); gzip when the request takes it, 406 when only a gzipped
form exists and it does not. A file has an `ETag` of its bytes, and a
request that names it in `If-None-Match` is answered 304 with no body, so
a browser that holds a file does not fetch it again. Every answer but a
304 has `Content-Length`; every answer has
`Cache-Control: no-cache`, `X-Content-Type-Options: nosniff` and
`Referrer-Policy: no-referrer`, `Cross-Origin-Resource-Policy:
same-origin` and `Connection: close`; files have the `Content-Security-Policy`
`web::CONTENT_SECURITY_POLICY` (the page's own scripts, styles and
WebAssembly, `connect-src 'self' ws:` so the page reaches other engines,
nothing else, no framing). A page must therefore keep its scripts, styles
and images in files of its own: no inline script, no `<style>` element or
`style=` attribute, no `data:` image; serve `.wasm` as `application/wasm`
(`File::wasm`, `File::wasm_gzip`).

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
  After the shutdown it reads and drops what the peer still sends until
  the peer closes, for at most 1 s and 1 MiB: a socket closed with bytes
  unread is reset, and on Windows the peer then loses what was said last
  (a WebSocket's close code, an Exception notification). The session's
  place is free meanwhile.
- A full session table: a newcomer is refused (its stream closed at once;
  a WebSocket after its 101, with close code 1013, try again later: the
  handshake is done before the device is asked for a seat) while every
  session is fresh. Once a session without heartbeat has been
  silent `Limits::min_idle_evict_ms`, the device evicts it for the
  newcomer: the server shuts down the evicted session's stream in the same
  turn (over TCP its peer sees end-of-file) and serves the newcomer. A session with a
  heartbeat of at most `Limits::max_trusted_keep_alive_ms` (default 60 s) is
  never the one evicted; a longer heartbeat counts as none.
- A connection the peer filter refuses is dropped as it is accepted: it
  holds nothing, and `tests/peer_filter.rs` finds the process's live heap
  exactly at its baseline after 10,000 refused connections. Reports of
  refusals are at most one every 10 s.
- An accept error about one incoming connection is skipped; running out of
  file descriptors or memory pauses that listener for 100 ms; a listener
  that is unusable ends `Server::run` with its error.

- The web listener (feature `web`): a request head within 8 KiB
  (`web::MAX_HEAD_BYTES`, 431 past it) and 64 fields, and within 5 s
  (`web::HEAD_TIMEOUT`, 408) of the whole head, however slowly it comes;
  an answer written within 30 s (`web::RESPONSE_TIMEOUT`); one request per
  connection, the head's time counted from the accept. At most 16
  connections between accept and session at once per listener
  (`WebOptions::max_handshakes`, `web::MAX_HANDSHAKES`). From one
  address: at most 4 that have not sent a whole head
  (`max_headless_per_address`, `web::MAX_HEADLESS_PER_ADDRESS`; past it a
  newcomer closes that address's oldest such, once 100 ms old,
  `headless_grace`, `web::HEADLESS_GRACE`), and at most 8 being answered
  (`max_answering_per_address`, `web::MAX_ANSWERING_PER_ADDRESS`; one more
  whose head comes is answered `503` with `Retry-After: 1`, an upgrade
  too, before any 101). Idle sockets older than the 100 ms grace from an
  address past its bound of 4 are closed unanswered (a browser's
  preconnects: 4 sockets, 4 more 150 ms later, heads only at 400 ms, lose
  the first 4); browsers are believed to retry on a fresh connection,
  unverified. A refusal (400, 403, 404, 405, 406, 408, 426, 431, 503) is
  written within 250 ms (`web::REFUSAL_TIMEOUT`), then shut down and
  dropped at once with no linger, its place given back; while it is
  written it counts against its address's bound of connections without a
  head, so a flood of refused requests from one address displaces only
  itself (`tests/web_listener.rs`: 8 never-reading downloads and a refused
  GET every 20 ms from one address for 10 s, another address's GETs 20 of
  20 within 1 s, connect and answer). A connection whose whole head has come is never
  closed early, and a newcomer is never closed for its address's
  connections being answered, so a browser's page load (6 connections at
  once and its preconnects; `tests/web_listener.rs`: 2 preconnects and 6
  GETs, two of them 8 MiB read slowly, all 200) is never cut. With every
  place taken a newcomer takes the place of the oldest connection still
  sending its head of the address with the most of them; when every place
  is being answered it waits, and the listener accepts nothing more until
  a place frees (the system's backlog queues). A flood of silent
  connections (one every 20 ms) leaves GETs answered, 20 of 20 within 1 s,
  from another address or from the flood's own; beside a burst of 200 at
  once, another address's GET is answered in under 1 ms. Files share the
  places: a client that never reads its answer holds its place up to 30 s,
  so two addresses (8 answers each) can hold off new pages that long
  (before, with one bound of 4, it took four): the trade made so that a
  page load is never cut. Beside 8 never-reading downloads from one
  address, its ninth GET is answered 503 and another address's GET 200 in
  under 1 ms. Before its session, a connection holds its 8 KiB head buffer
  and its handshake's state; `tests/hostile_web.rs` measured 173 KB above
  the baseline for 1,000 idle connections at once from one address (16 of
  them held).
- A WebSocket session holds a seat of the device's session table under
  the same idle rule as TCP: with the table full, one silent for 30 s
  (`Limits::min_idle_evict_ms`) without a heartbeat is evicted for a
  newcomer.
- A WebSocket session is under the TCP session's bounds (the device's
  queue, one batch held by the server) plus what `ws::WsStream` holds: at
  most one message of 64 KiB (`ws::MAX_MESSAGE_BYTES`) coming in, one
  being assembled from fragments, one going out (and two control frames)
  and a 4 KiB read buffer, under 261 KiB. A message or frame over 64 KiB
  closes the WebSocket with 1009. A peer that does not read leaves its
  bytes queued in the device until `Limits::max_queued_bytes` closes the
  session, as over TCP.

`tests/hostile_device.rs` sends damaged, oversized and endless input over
TCP beside a well-behaved client and checks that nothing panics, the
well-behaved client is still answered, and memory stays bounded and returns
to its baseline. `tests/hostile_web.rs` does the same for the web
listener: 1,000 idle connections, a head a byte at a time, 64 KiB + 1 in
one message, fragments for ever, empty fragments, a peer that never
reads.

## What is not there

- No TLS but feature `secure`'s own transport, and not AES70's TLS session
  type: hand a TLS stream to `accept_stream` or
  `connect_stream`.
- No OCP.1 over UDP (`_oca._udp`); UDP carries Lightweight notifications
  only.
- No WebSocket client (the controller side), and no `wss://`: hand a
  TLS WebSocket of your own to `accept_stream` as a `WsStream`
  (`WsStream::from_raw` over the TLS stream, its handshake done).
- No HTTP keep-alive, no ranges, no conditional requests, no directory
  listing, no file system: the web listener serves a fixed table.
- No discovery (mDNS / DNS-SD).
- No test with a real browser yet: every web test is a program on
  loopback. Still to be seen with one: how it retries a connection closed
  for a newcomer (an idle preconnect past its address's bound), a 503 and
  a WebSocket closed with 1013; the
  `location.host` rule under `SameHost`; a page under the default CSP,
  its WebAssembly included.

## Changes in 0.1.0-alpha.9

One change of behaviour, the second entry
(`allow_origin`'s fixed origins are compared normalised); the rest are
additions.

- `web::OriginList`: the origins `OriginPolicy::Listed` accepts, changeable
  while the server runs (`new`, `with_limit`, `limit`, `insert`, `remove`,
  `set`, `set_lossy`, `clear`, `contains`, `len`, `is_empty`, `to_vec`),
  with `BadOrigin` (`text`, `list_full`) for an origin refused. New field
  `WebOptions::origin_list` (an empty list by default) and
  `WebOptions::listed(list)`, which sets `Listed` and the list. Read at
  each upgrade; open sessions are not closed when their origin is removed.
- `allow_origin`'s fixed origins are now compared normalised, as the
  list's: `engine.local` (no port) means port 80 and matches
  `http://engine.local`, `[FD00:0::7]:80` matches `http://[fd00::7]`, and
  `http://` before the host is taken. Entries that matched before still
  match; entries that could never match (no port, IPv6 written longer)
  now do.

## Changes in 0.1.0-alpha.8

None to this crate's code or API (the workspace version only).

## Changes in 0.1.0-alpha.7

One change of behaviour, the first entry; the rest are additions.

- **Behaviour change:** a server's listeners now refuse connections from
  outside loopback and the local subnet the connection arrived on
  (`PeerFilter::LocalSubnets`, the new default; see "Who may connect, and
  what they may do"). A device that must be reached across routers or a
  VPN sets `ServerBuilder::peer_filter(PeerFilter::Any)`, which accepts
  everybody as before. Each refusal is counted
  (`DeviceHandle::refused_connections`) and reported, by default one line
  on standard error at most every 10 s (`ServerBuilder::on_refused`).
  New `PeerFilter`, `IpPrefix` (with `local_subnets`, from `if-addrs`,
  a new dependency of feature `device`) and `Refused`. Provisional.
- Access levels: `ServerBuilder::access_policy` and `network_access`,
  `PeerInfo`, and `DeviceHandle::accept_stream_with`; the default policy
  gives every session full access, as before. Provisional.

## Changes in 0.1.0-alpha.6

Released 2026-12-16. Breaking: the WebSocket close codes below.

- WebSocket close codes now follow AES70-3-2024 8.4.3.4.4. Breaking
  (value): `ws::TEXT_CLOSE_CODE` is 1011 (was 1003). New
  `ws::BAD_DATA_CLOSE_CODE` (1007): a session that ends for malformed
  OCP.1 data (bytes that do not frame, a PDU that does not decode)
  closes the WebSocket with it (was 1000), on the web listener, on a
  stream given to the new `DeviceHandle::accept_ws_stream`, and on the
  controller's WebSocket connections (`connect_ws`, `mirror_ws`).
  `accept_stream` cannot tell a `WsStream` from other streams and still
  closes it with 1000. The text-message rule leaves the Provisional list.

- With features `controller` and `websocket`: `controller::connect_ws`,
  `mirror_ws` and `check_ws_url` for `ws://host[:port][/path]` URLs, the
  errors `WsUrlError` and `WsConnectError`, and the bounds
  `WS_CONNECT_TIMEOUT` (10 s) and `WS_MAX_RESPONSE_HEAD_BYTES` (16 KiB);
  see "Over WebSocket" above. The client offers the subprotocol and sends
  no `Origin`: PROVISIONAL (below).

- New feature `websocket`, module `ws`: `WsStream`, a WebSocket (from
  `tokio-tungstenite` 0.30.0) served as one session through
  `DeviceHandle::accept_stream`, made from a stream whose handshake is
  done with `WsStream::from_raw`; feature `unstable-tungstenite` (exempt
  from semver) adds `WsStream::new` and `into_inner`, `ws::config` and the
  re-export `ws::tokio_tungstenite`. Binary
  messages are one byte stream; text closes with 1003; a message or frame
  over 64 KiB closes with 1009; the device's bytes go out in binary
  messages of at most 64 KiB. These rules are PROVISIONAL (below).
- New feature `web`, module `web`: `WebOptions`, `File` and
  `OriginPolicy`, the files, Host and Origin policy and limits of a web
  listener (one request per connection; the head within 8 KiB and 5 s; at
  most 16 connections before their sessions, from one address 4 without
  a head and 8 being answered (then 503); the
  WebSocket upgrade with the subprotocol `AES70-OCP.1`, PROVISIONAL; by
  default only the engine's own page may open it).
- `ServerBuilder::web(addr, options)` and `web_or(addr, fallback,
  options)` add a web listener to a server (feature `web`);
  `ListenerKind::WebSocket` names it in `Server::bound`. A WebSocket
  session shares the device's session table with TCP; one refused for a
  full table is closed with 1013 (try again later) after its 101.

- `controller`: at most 256 streams of closed connections are shut down
  at once in the process (the device server already had this bound); a
  stream closed past it is dropped without a shutdown. Before, every
  closed connection spawned a shutdown task of up to 5 s, so connections
  closing faster than their streams shut down piled tasks up without
  bound.
- `device` and `controller`: a stream that answers `Interrupted` 1024
  times in a row, with no byte read or written between, is taken as
  failed (the session ended, the connection closed with
  `CloseReason::Transport`) and dropped; a controller-side shutdown stops
  retrying after as many. Before, such a stream was retried on every poll
  for ever, keeping the server's or the connection's task busy (one core)
  for as long as it lived. A TCP socket from tokio does not do this; a
  stream of your own could.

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
- Module `controller` (feature `controller`) is the client of
  `aes70_controller::tcp` (feature `tokio`), moved: `connect_tcp`,
  `Client` (`object`, `subscribe`, `watch_property`, `subscribe_event`,
  `closed`, `close`, `Caller`, `Subscriber`), `Subscription`,
  `TypedSubscription`, `Lagged`, `SUBSCRIPTION_BUFFER` and
  `SUBSCRIPTION_BUFFER_BYTES` keep their signatures and behaviour.
- New in the move: `controller::connect_stream(stream, limits)`, a
  connection over any connected byte stream. A closed connection's stream
  is shut down (`poll_shutdown`, up to 5 s, without holding `closed()`)
  unless it failed.
- The live mirror of `aes70_controller::tcp` (feature `tokio`), moved:
  `controller::mirror_tcp`, `MirrorHandle` (`read`, `take_changes`,
  `watch`, `unwatch`, `watch_all`, `set`, `is_running`, `last_loss`,
  `failed_attempts`, `set_waker`, `client`, `changed`) and
  `MirrorOptions` keep their signatures and behaviour.
- New in the move: `controller::mirror(connect, options)`, the live
  mirror over any connected byte stream, `connect` called for every
  attempt (an `Err`, a future past `connect_timeout_ms` or a stream lost
  before `Live` is a failed attempt).

## Moving from 0.1.0-alpha.4

The lines an outside user changes in `Cargo.toml`:

```toml
# before
anyway-control-device = { version = "=0.1.0-alpha.4", features = ["tokio"] }
anyway-control-client = { version = "=0.1.0-alpha.4", features = ["tokio"] }
# after
anyway-control-device = "=0.1.0-alpha.5"
anyway-control-client = "=0.1.0-alpha.5"
anyway-control-net = { version = "=0.1.0-alpha.5", features = ["device", "controller"] }
```

What else changes:

| Before | Now |
|---|---|
| `anyway_control_device::tcp::X` | `anyway_control_net::device::X` |
| `anyway_control_client::tcp::X` | `anyway_control_net::controller::X` |
| `device.connect(now)` gave `Option<SessionId>` | `Option<Admitted>`: take `.session`; when you drive the core yourself, close the transport of `.evicted` |
| a full session table refused every newcomer | it may close a session that sends no keep-alive and has been silent 30 s (`Limits::min_idle_evict_ms`), so a controller that wants its seat sends keep-alives |
| `tcp::TypedSubscription<T>` written out as the return of a generated `subscribe_<event>` | `anyway_control_net::controller::TypedSubscription<T>` |
| `cargo run -p anyway-control-device --features tokio --example virtual-amp` | `cargo run -p anyway-control-net --features device --example virtual-amp` |

`anyway-control-net` needs Rust 1.85; `anyway-control-device` alone needs 1.82 and
`anyway-control-client` alone 1.83.

## Rust version

Rust 1.95, the workspace's `rust-version` (every Anyway repository uses
the same one). `scripts/msrv.sh` checks the crate on 1.95.0.

## Provisional rules

`anyway_control_net::PROVISIONAL` lists the adapters' rules that neither the
standard nor the wire-format notes settle, one line each. They are the
mirror supervisor's, then the streams' (shutdowns and `Interrupted`),
then OCP.1 over WebSocket's, taken from other implementations' reading of
AES70-3 (its text is not in hand):

- mirror and mirror_tcp reconnect by anyway_control_client::reconnect::Reconnect, the browser session's schedule: the wait after a failed attempt or a loss starts at first_retry_ms and doubles after each attempt that does not stay Live for STABLE_LIVE_MS (10 s), up to max_retry_ms; staying Live that long starts it again from first_retry_ms and failed_attempts from 0; each wait is shortened by a random part of up to a quarter of it, seeded by MirrorOptions::seed (drawn when the task starts when None)
- MirrorHandle keeps watch, unwatch and watch_all as each object's latest wish, watch_all clearing those before it, until the task hands them to the mirror on a connection
- a write MirrorHandle::set queued that the mirror then refuses ends with WriteFailed carrying the mirror's error; one still queued when the connection is lost carries Closed with the connection's reason
- MirrorHandle::set queues one value per property, a newer value replacing the queued one in its place; the properties queued count against max_changes with the mirror's own writes
- an attempt to connect fails when the connect closure returns an error (for mirror_tcp, when the connection is refused or the address does not resolve), past connect_timeout_ms, or when its connection is lost before the sync reaches Live; MirrorHandle::failed_attempts counts them since the mirror was last Live, and each wakes the wake function
- a write MirrorHandle::set queued, or the mirror held, when the task ends (panic, abort, runtime shutdown, even before its first poll) ends with WriteFailed carrying TaskEnded, then Change::Ended is queued; from then on is_running() is false, set() is TaskEnded at once, watch, unwatch and watch_all do nothing, and changed() resolves at once
- a controller connection's stream is shut down in a task of its own, given up to 5 s, unless it failed; at most 256 such shutdowns run at once in the whole process, across every tokio runtime in it, and a stream closed past that is dropped without a shutdown; a shutdown task on a runtime that is not being driven holds its place until that runtime runs it to its end or is dropped
- a stream that gives Interrupted 1024 times in a row, with no byte read or written between, is taken as failed (the device ends its session; the controller closes with CloseReason::Transport) and dropped without a shutdown; a controller-side shutdown stops retrying Interrupted after 1024
- over WebSocket the payloads of the binary messages, in order, are one byte stream of OCP.1 PDUs: a message may hold several PDUs or part of one, and an empty message adds nothing; ws::WsStream sends the device's bytes as binary messages of at most 64 KiB, cut wherever that falls
- over WebSocket each side takes 60 pings, pongs and empty messages from a new connection and 10 more each second, keeping up to 600, and closes one that sends more with 1008
- the WebSocket subprotocol of OCP.1 is AES70-OCP.1 (ws::SUBPROTOCOL): the web listener echoes it when the client offers it, accepts a client that offers no subprotocol, and refuses with 400 one that offers others but not it
- the WebSocket client (controller::connect_ws, mirror_ws) offers the subprotocol AES70-OCP.1 and refuses a server that does not echo it, sends no Origin, and sends Host as the URL's host and port (no port for 80): the device's web listener refuses a Host that is not on the local network with 403
- the peer filter is checked as a connection is accepted, before anything is read from it or written to it, and a refused connection is dropped at once; PeerFilter::LocalSubnets (the default) accepts loopback peers, link-local peers on a connection to a link-local address of the same family, and peers in an interface prefix that also holds the connection's local address; the interfaces are read again at most once a second, and prefixes shorter than /8 (IPv4) or /16 (IPv6) are ignored
- refused connections are reported at most once every 10 s, each report carrying how many were refused since the previous one without a report; the default report is one line on standard error
- streams handed to DeviceHandle::accept_stream are not filtered and get Access::Full (accept_stream_with sets their access, accept_stream_as their grant); the access policy is asked once per accepted session, as it opens (for a WebSocket, once its handshake is done, with its upgrade's Origin); the default policy gives Admission::grant of Access::Full: a local principal from loopback, else an anonymous one, by Via::Tcp or Via::WebSocket
- the WebSocket subprotocol x-anyway-ocp1-tls (ws::SECURE_SUBPROTOCOL) carries the secure transport inside a WebSocket, for a page: the payloads of its binary messages, in order, are the bytes of one TLS 1.3 connection, cut anywhere into messages of at most 20 KiB (a larger one closes it with 1009); a WebSocket that is not yet a session is closed after 8 pings, pongs or empty messages; a web listener whose server has a secure::Security takes it, also where AES70-OCP.1 is offered beside it and in whatever order, and one without refuses it with 400 and the body "this device has no secure control", unless AES70-OCP.1 is offered too
- a listener asked on port 0 binds the first free port of 49152 to 65535 from a start that varies from call to call, trying at most 256, each 61 ports after the last so that a run of ports kept from programs (Windows' excluded ranges) cannot take every try (passing over ports taken or refused with PermissionDenied), then fails with the last error
- Lightweight notifications are sent from one UDP socket per address family, bound at start to the unspecified address on a port the system chooses; an IPv4 destination goes from the IPv4 socket (from the IPv6 one, mapped, when there is no IPv4 socket), and a datagram the system refuses is dropped
- secure control (feature secure) is off until a server is given a secure::Security, and a new one is in Mode::Open, where a server is as it was without but for what acts on every controller at once (below); the mode is changed on the device's own machine only, never over AES70
- the secure transport is TLS 1.3 with a self-signed certificate on a P-256 key at both ends, ALPN anyway-ocp1/1, no session resumption, on a port of its own in 49152 to 65535; it is not AES70's TLS session type (AES70-3-2024 8.4.3.2) and is not announced as _ocasec._tcp; strangers have 80 places to wait for their whole first message for 1 s (40 from one address) and 32 to run a handshake in 5 s (16 from one address), and loopback and the addresses approved controllers were last seen at have 40 and 16 of their own; when places are taken, the oldest connection of the address with the most goes; one handshake is begun in a turn of the server
- in Mode::Secure a session is what its approved key's role allows, a loopback one what the access policy gives (unless Security::trust_this_machine is false), and any other at most read-only, streams handed over with an anonymous grant included; Mode::SecureStrict closes other plain connections at once and leaves an unknown key only the AnywaySecurity object's reads
- the AnywaySecurity object is number 64000; its changes and lists are for an approved admin or this machine in every mode, the open one included, so that a stranger cannot approve itself before the device is secured
- a change of mode, role or peer that would leave no approved admin and no loopback admin is refused (ChangeError::LastWayIn); every change is saved before it holds, and one that cannot be saved is not made
- Lightweight subscriptions are answered NotImplemented on a session over the secure transport, as their datagrams are in clear (AES70-3-2024 8.4.3.2.4)
- silencing the device (DisableNotifications) and locking the root block or a manager are for an approved admin in every mode, the open one included, and answered PermissionDenied to anyone else, a loopback session too; Security::break_lock and break_locks end any AES70 lock from the device's own program, past a lock on the device manager too
- Server::secured takes what Security::open_folder answered as it is; given its error, start fails with it before anything is bound
- a server closes a session for silence only after reading what is waiting for it, so that its own stall (a sleeping or busy machine) closes nobody whose keep-alives have arrived
