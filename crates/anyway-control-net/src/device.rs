// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Serves a [`Device`](anyway_control_device::Device) to controllers over OCP.1, with tokio (feature
//! `device`): on any number of TCP listeners, and on any connected byte
//! stream handed over with [`DeviceHandle::accept_stream`](crate::device::DeviceHandle::accept_stream) (a TLS stream,
//! a pipe, a WebSocket shim).
//!
//! One task, the one running [`Server::run`](crate::device::Server::run), owns the device, every
//! listener and every connection: it accepts, reads, writes and keeps time
//! itself, so the device needs no lock. Local code reaches the device
//! through a [`DeviceHandle`](crate::device::DeviceHandle). Every listener and every handed-over stream
//! feeds the one session table of the device.
//!
//! A session that has set a keep-alive interval of at most
//! `Limits::max_trusted_keep_alive_ms` (default 60 s) is never evicted by
//! the idle rule of a full session table; one that set a longer interval
//! counts as having none (see `Device::connect`).
//!
//! A connection is read and written through `AsyncRead::poll_read` and
//! `AsyncWrite::poll_write` only (a batch fully written is followed by
//! `poll_flush`), so a stream that moves one byte at a time, with
//! `Pending` between, is served like a socket.
//!
//! The adapter holds, per connection, at most one batch of what the device
//! queued (taken only once the previous one is written and flushed), so a
//! peer that does not read leaves its bytes queued in the device, where
//! `Limits::max_queued_bytes` bounds them and closes the session.
//!
//! Lightweight notifications (AES70-3-2024 6.1, 8.4.3.1.3, 8.4.3.4.3) go
//! from a UDP socket the server binds at start, one for IPv4 and one for
//! IPv6 where the system has it, on ports the system chooses; they serve
//! every session, TCP and WebSocket alike, and receive nothing. Each
//! notification is one datagram, sent outside the session's queue; one the
//! system will not send is dropped, as UDP may drop it anyway.
//! [`ServerBuilder::lightweight`](crate::device::ServerBuilder::lightweight) turns them off.
//!
//! With feature `web`, a listener added with
//! [`ServerBuilder::web`](crate::device::ServerBuilder::web) serves a page's
//! files and the WebSocket upgrade on one HTTP port (see `web`); each
//! WebSocket, once its handshake is done, is a session like any other, in
//! the same session table and under the same bounds (a
//! [`WsStream`](crate::ws::WsStream) adds at most one message of 64 KiB and
//! its read buffers to what a TCP connection holds). The handshakes run in
//! the server's task, at most `WebOptions::max_handshakes` (8) at once per
//! listener; a connection accepted past that is closed at once.

use crate::bad_data::BadData;
use crate::peer::{report_to_stderr, Gate, Policy, Reporter};
pub use crate::peer::{Admission, IpPrefix, PeerFilter, PeerInfo, Refused};
#[cfg(feature = "web")]
use crate::web::WebOptions;
#[cfg(feature = "secure")]
use anyway_control_device::Via;
use anyway_control_device::{Access, Datagram, Device, Grant, SessionId};
use anyway_http::goodbye::Goodbye;
use std::collections::VecDeque;
use std::future::{poll_fn, Future};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, ToSocketAddrs, UdpSocket};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep_until, Instant, Sleep};

/// Bytes read from a connection at a time.
const READ_CHUNK: usize = 64 * 1024;

/// Calls from [`DeviceHandle`]s waiting for the server: as many as one
/// turn runs, so that calls queued together are run together.
const JOB_QUEUE: usize = JOBS_PER_TURN;

/// Jobs run in one turn of the server's loop, at most, before it writes
/// and reads its connections again: every job already queued runs before
/// the output is taken (so adds from many `with` calls queued together
/// share one member announcement), and a flood of jobs still leaves the
/// connections a turn every this many.
const JOBS_PER_TURN: usize = 256;

/// How long a listener stops accepting after an accept error that is
/// neither about one incoming connection nor fatal to the listener (running
/// out of file descriptors or memory, say).
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Connections a secure listener accepts in one turn, at most: each only
/// takes a place to wait, and the oldest makes room.
#[cfg(feature = "secure")]
const SECURE_ACCEPTS: usize = 32;

/// A connected byte stream the server can serve.
pub(crate) trait ByteStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> ByteStream for S {}

/// What a [`DeviceHandle`] asks of the server.
enum Job {
    /// Code to run on the device.
    Run(Box<dyn FnOnce(&mut Device) + Send>),
    /// A stream to serve as one session with this grant; the server says
    /// it took it.
    Stream(
        Box<dyn ByteStream>,
        oneshot::Sender<()>,
        Option<BadData>,
        Grant,
    ),
}

/// What a listener of a [`Server`] speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListenerKind {
    /// OCP.1 over TCP.
    Tcp,
    /// HTTP: a page's files, and OCP.1 over WebSocket (feature `web`).
    #[cfg(feature = "web")]
    WebSocket,
    /// OCP.1 over the secure transport (feature `secure`): not AES70's TLS
    /// session type, and never announced as an AES70 transport.
    #[cfg(feature = "secure")]
    Tls,
}

/// One listener of a [`Server`], as bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Bound {
    /// What it speaks.
    pub kind: ListenerKind,
    /// Its address, with the port chosen when port 0 was asked.
    pub addr: SocketAddr,
    /// A private web listener (`WebOptions::private`): not an AES70
    /// transport, never announced.
    pub private: bool,
}

/// The ports an OCP.1 TCP listener may use, and an OCP.1 WebSocket one
/// beside 80 (AES70-3-2024 8.4.3.1.1, 8.4.3.4.1): the IANA dynamic range
/// of RFC 6335.
pub const DYNAMIC_PORTS: core::ops::RangeInclusive<u16> = 49152..=65535;

/// The other port an OCP.1 WebSocket listener may use (AES70-3-2024
/// 8.4.3.4.1).
pub const WEB_SOCKET_HTTP_PORT: u16 = 80;

/// Ports tried, at most, when a listener asks for port 0 and the port is
/// chosen in [`DYNAMIC_PORTS`].
const PORT_TRIES: u16 = 256;

/// Whether an OCP.1 listener of `kind` may use `port` (AES70-3-2024
/// 8.4.3.1.1, 8.4.3.4.1).
pub fn port_allowed(kind: ListenerKind, port: u16) -> bool {
    match kind {
        ListenerKind::Tcp => DYNAMIC_PORTS.contains(&port),
        #[cfg(feature = "web")]
        ListenerKind::WebSocket => port == WEB_SOCKET_HTTP_PORT || DYNAMIC_PORTS.contains(&port),
        #[cfg(feature = "secure")]
        ListenerKind::Tls => DYNAMIC_PORTS.contains(&port),
    }
}

/// The error for a listener asked on a port AES70 does not allow it.
fn port_refused(kind: ListenerKind, port: u16) -> io::Error {
    let rule = match kind {
        ListenerKind::Tcp => "an OCP.1 TCP listener uses 49152 to 65535 (AES70-3-2024 8.4.3.1.1)",
        #[cfg(feature = "web")]
        ListenerKind::WebSocket => {
            "an OCP.1 WebSocket listener uses 80 or 49152 to 65535 (AES70-3-2024 8.4.3.4.1); a page's own listener is WebOptions::private"
        }
        #[cfg(feature = "secure")]
        ListenerKind::Tls => "a secure listener uses 49152 to 65535, as AES70's do",
    };
    io::Error::new(io::ErrorKind::InvalidInput, format!("port {port}: {rule}"))
}

/// A listener at `addr` for an OCP.1 listener of `kind`: at its port when
/// AES70 allows it ([`port_allowed`]; `InvalidInput` otherwise), or, for
/// port 0, at a free port of [`DYNAMIC_PORTS`], the system's own choice
/// being anywhere. Unless `private`: then at `addr` as asked.
async fn bind_listener(
    addr: SocketAddr,
    kind: ListenerKind,
    private: bool,
) -> io::Result<TcpListener> {
    if private {
        return TcpListener::bind(addr).await;
    }
    if addr.port() != 0 {
        if !port_allowed(kind, addr.port()) {
            return Err(port_refused(kind, addr.port()));
        }
        return TcpListener::bind(addr).await;
    }
    let span = u32::from(*DYNAMIC_PORTS.end() - *DYNAMIC_PORTS.start()) + 1;
    let mut at = start_port(span);
    let mut last = None;
    for _ in 0..PORT_TRIES {
        let port = *DYNAMIC_PORTS.start() + u16::try_from(at).unwrap_or(0);
        match TcpListener::bind(SocketAddr::new(addr.ip(), port)).await {
            Ok(l) => return Ok(l),
            // Taken, or kept from programs (Windows' excluded ranges
            // answer PermissionDenied): the next one.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) =>
            {
                last = Some(e);
            }
            Err(e) => return Err(e),
        }
        at = next_port(at, span);
    }
    Err(last.unwrap_or_else(|| io::Error::from(io::ErrorKind::AddrInUse)))
}

/// Between one port tried and the next. Odd, so that the walk meets every
/// port of a range of a power of two; and wide, so that the tries for one
/// listener are spread: Windows keeps runs of hundreds of ports in this
/// range from programs, and a walk of one port at a time that began in
/// such a run spent every try there.
const PORT_STEP: u32 = 61;

/// The port to try after `at`, both counted from the start of a range of
/// `span` ports.
fn next_port(at: u32, span: u32) -> u32 {
    (at + PORT_STEP) % span
}

/// Where in a range of `span` ports to start looking: varies from call to
/// call and from process to process, so that servers started together do
/// not all try the same ports first.
fn start_port(span: u32) -> u32 {
    use std::hash::{BuildHasher, Hasher};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(CALLS.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    (h.finish() % u64::from(span)) as u32
}

/// A listener to bind, as the builder was given it.
enum Wanted {
    Tcp(SocketAddr),
    TcpListener(TcpListener),
    /// A web listener at the first address, else at the second.
    #[cfg(feature = "web")]
    Web(SocketAddr, Option<SocketAddr>, Box<WebOptions>),
    #[cfg(feature = "secure")]
    Tls(SocketAddr),
}

/// What a [`Server`] is to bind; [`ServerBuilder::start`] binds it.
pub struct ServerBuilder {
    device: Device,
    wanted: Vec<Wanted>,
    filter: PeerFilter,
    reporter: Reporter,
    policy: Option<Policy>,
    lightweight: bool,
    security: Choice,
    streams_only: bool,
    closing: (usize, usize),
}

impl core::fmt::Debug for ServerBuilder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ServerBuilder")
            .field("device", &self.device)
            .field("listeners", &self.wanted.len())
            .field("filter", &self.filter)
            .finish_non_exhaustive()
    }
}

/// A device with its listeners bound; [`Server::run`] serves it.
pub struct Server {
    listeners: Vec<(TcpListener, Web)>,
    bound: Vec<Bound>,
    udp: Option<Udp>,
    device: Device,
    jobs: mpsc::Receiver<Job>,
    gate: Gate,
    policy: Option<Policy>,
    security: Secured,
    closing: (usize, usize),
}

impl core::fmt::Debug for Server {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Server")
            .field("bound", &self.bound)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

/// Runs code on the device served by a [`Server`], in the server's task,
/// and hands it streams to serve.
#[derive(Clone, Debug)]
pub struct DeviceHandle {
    jobs: mpsc::Sender<Job>,
    refused: Arc<AtomicU64>,
}

/// Binds `addr` for `device`, open to everyone who may connect
/// ([`Server::open_to_everyone`]), with one TCP listener, at the first of the addresses `addr` resolves to that binds,
/// under the port rule of [`ServerBuilder::tcp`]. Nothing is accepted
/// until [`Server::run`] runs.
#[deprecated(
    since = "0.1.0-beta.8",
    note = "say who may change the device: `Server::secured(device, security).tcp(addr).start()` for approved controllers only once the owner turns that on (feature `secure`), or `Server::open_to_everyone(device).tcp(addr).start()` for what this does"
)]
pub async fn serve_tcp(
    device: Device,
    addr: impl ToSocketAddrs,
) -> io::Result<(Server, DeviceHandle)> {
    let mut last = None;
    for a in tokio::net::lookup_host(addr).await? {
        match bind_listener(a, ListenerKind::Tcp, false).await {
            Ok(listener) => {
                return Server::open_to_everyone(device)
                    .tcp_listener(listener)
                    .start()
                    .await
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address to bind")))
}

impl ServerBuilder {
    /// Adds a TCP listener to bind at `addr`. Its port must be one of
    /// 49152 to 65535 ([`DYNAMIC_PORTS`], AES70-3-2024 8.4.3.1.1), else
    /// [`ServerBuilder::start`] fails with `InvalidInput`; port 0 binds a
    /// free one of those.
    pub fn tcp(mut self, addr: SocketAddr) -> Self {
        self.wanted.push(Wanted::Tcp(addr));
        self
    }

    /// Adds a TCP listener already bound. Its port must be one of 49152 to
    /// 65535, as for [`ServerBuilder::tcp`], else [`ServerBuilder::start`]
    /// fails with `InvalidInput`.
    pub fn tcp_listener(mut self, listener: TcpListener) -> Self {
        self.wanted.push(Wanted::TcpListener(listener));
        self
    }

    /// Adds a web listener to bind at `addr` (feature `web`): HTTP, serving
    /// the files of `options` and the WebSocket upgrade to OCP.1, to pages
    /// of the local network only (see `web`). [`Server::bound`] gives its
    /// port as [`ListenerKind::WebSocket`]. Its port must be 80 or one of
    /// 49152 to 65535 (AES70-3-2024 8.4.3.4.1), else
    /// [`ServerBuilder::start`] fails with `InvalidInput`; port 0 binds a
    /// free one of the range. A private listener (`WebOptions::private`)
    /// may use any port.
    #[cfg(feature = "web")]
    pub fn web(mut self, addr: SocketAddr, options: WebOptions) -> Self {
        self.wanted.push(Wanted::Web(addr, None, Box::new(options)));
        self
    }

    /// As [`ServerBuilder::web`], at `addr`, or at `fallback` when `addr`
    /// cannot be bound (port 80 refused to a program without the right to
    /// it, say, or taken): [`Server::bound`] tells which, and the caller
    /// prints it. Only a failure to bind `fallback` fails
    /// [`ServerBuilder::start`], or a port either address may not use
    /// (as for [`ServerBuilder::web`]).
    #[cfg(feature = "web")]
    pub fn web_or(mut self, addr: SocketAddr, fallback: SocketAddr, options: WebOptions) -> Self {
        self.wanted
            .push(Wanted::Web(addr, Some(fallback), Box::new(options)));
        self
    }

    /// Sets who may connect to the listeners (default
    /// [`PeerFilter::LocalSubnets`]: loopback and the local subnet the
    /// connection arrived on). Checked at accept, before a byte is read or
    /// written, on TCP and web listeners; a refused connection is closed at
    /// once, counted ([`DeviceHandle::refused_connections`]) and reported
    /// ([`ServerBuilder::on_refused`]). [`PeerFilter::Any`] accepts
    /// everyone, as every server did before the filter existed. Streams
    /// given to [`DeviceHandle::accept_stream`] are not filtered.
    pub fn peer_filter(mut self, filter: PeerFilter) -> Self {
        self.filter = filter;
        self
    }

    /// Sets what a refused connection is reported to, instead of the
    /// default, one line on standard error (`anyway-control-net: refused a
    /// connection from ...`). Called in the server's task, so it must
    /// return quickly; at most once every 10 s, the report carrying how many
    /// refusals since the last one went unreported (the count of every
    /// refusal is [`DeviceHandle::refused_connections`]). Those unreported
    /// are carried only by a later report: after a burst followed by
    /// silence, only the counter has them. `|_| {}` reports nothing. The
    /// default line is written in the server's task: standard error that
    /// blocks (a full pipe nobody reads) stalls the server, at most once
    /// every 10 s.
    pub fn on_refused(mut self, report: impl FnMut(&Refused) + Send + 'static) -> Self {
        self.reporter = Box::new(report);
        self
    }

    /// Sets what each accepted connection's session may do, from its peer
    /// (address and listener), asked once as its session opens (for a
    /// WebSocket, once its handshake is done). The default gives every
    /// session [`Access::Full`]. A read-only session is answered
    /// `PermissionDenied` for every method that is not a read (see
    /// `anyway_control_device::is_read`), and has its own share of the session table
    /// (`Limits::max_read_only_sessions`). Called in the server's task:
    /// it must return quickly. Streams given to
    /// [`DeviceHandle::accept_stream`] are not asked about
    /// ([`DeviceHandle::accept_stream_with`] says their access).
    pub fn access_policy(self, policy: impl Fn(&PeerInfo) -> Access + Send + 'static) -> Self {
        self.admission_policy(move |a: &Admission<'_>| a.grant(policy(&a.peer)))
    }

    /// Sets the access policy in full: asked, as [`ServerBuilder::access_policy`]
    /// is, with the peer, the listener, a WebSocket upgrade's `Origin` and
    /// (reserved) the peer's key ([`Admission`]), it answers the session's
    /// [`Grant`]: who it is, its role, how it came. The device's authorizer
    /// decides each command from that grant
    /// (`anyway_control_device::Device::set_authorizer`). The default gives
    /// every session [`Admission::grant`] of [`Access::Full`].
    /// (Provisional.)
    pub fn admission_policy(
        mut self,
        policy: impl Fn(&Admission<'_>) -> Grant + Send + 'static,
    ) -> Self {
        self.policy = Some(Box::new(policy));
        self
    }

    /// The access policy that gives loopback peers (this machine)
    /// [`Access::Full`] and every other peer `network`: with
    /// [`Access::ReadOnly`], a device the network may read but only this
    /// machine may change. A remote peer that arrives through a proxy or
    /// forward on this machine (a container runtime's userland proxy, an
    /// SSH `-L` forward, a reverse proxy) comes from loopback and gets full
    /// access; a local program that connects to one of the machine's
    /// network addresses gets `network`.
    pub fn network_access(self, network: Access) -> Self {
        self.access_policy(move |peer| {
            if peer.addr.is_loopback() {
                Access::Full
            } else {
                network
            }
        })
    }

    /// Adds a secure listener to bind at `addr`: OCP.1 over TLS 1.3 with
    /// both ends' keys proved (feature `secure`). It needs
    /// [`Server::secured`]; the port rule is
    /// [`ServerBuilder::tcp`]'s.
    #[cfg(feature = "secure")]
    pub fn secure_tcp(mut self, addr: SocketAddr) -> Self {
        self.wanted.push(Wanted::Tls(addr));
        self
    }

    /// Whether Lightweight notifications are sent (default yes): UDP
    /// datagrams to the address a subscription gives, as AES70-3-2024 6.1,
    /// 8.4.3.1.3 and 8.4.3.4.3 have every OCP.1 transport offer. With
    /// `false` no UDP socket is bound, and the device answers a Lightweight
    /// subscription `NotImplemented`. A failure to bind both sockets also
    /// leaves them off; it does not fail [`ServerBuilder::start`].
    pub fn lightweight(mut self, on: bool) -> Self {
        self.lightweight = on;
        self
    }

    /// Says that this server has no listener on purpose: it serves only
    /// the streams [`DeviceHandle::accept_stream`] gives it, and whoever
    /// embeds it does the listening (a tunnel, a test, another server's
    /// socket). Without it, [`ServerBuilder::start`] refuses a server with
    /// no listener, since an AES70 device listens on at least one port
    /// (AES70-3-2024 8.4.2). With a listener it changes nothing.
    pub fn streams_only(mut self) -> Self {
        self.streams_only = true;
        self
    }

    /// What the streams being closed may hold, for a device with little
    /// memory: at most `streams` of them at once (default
    /// [`DEFAULT_MAX_CLOSING`]; past it the oldest is dropped without
    /// waiting; 0 counts as 1), each given at most `last_bytes` to write
    /// before it is shut down (default [`DEFAULT_MAX_LAST_BYTES`]): what
    /// the session had not yet been sent and the device's last words to it
    /// (the Exception notifications of AES70-3-2024 6.2.4.7). A session
    /// whose last bytes pass the limit is closed without any of them, so
    /// with 0 no closing stream holds anything and nobody is sent an
    /// Exception notification over its connection. The closing streams
    /// hold `streams` times `last_bytes` at most, each for up to 5 s.
    pub fn closing_limits(mut self, streams: usize, last_bytes: usize) -> Self {
        self.closing = (streams.max(1), last_bytes);
        self
    }

    /// Binds everything asked for, in the order given. The first failure
    /// is returned and nothing stays bound; the device goes with the
    /// builder, so a retry (on another port, say) needs a new one. A
    /// server with no listener is refused (`InvalidInput`; AES70-3-2024
    /// 8.4.2) unless [`ServerBuilder::streams_only`] was called. Nothing is
    /// accepted until [`Server::run`] runs.
    pub async fn start(self) -> io::Result<(Server, DeviceHandle)> {
        let ServerBuilder {
            mut device,
            wanted,
            filter,
            reporter,
            policy,
            lightweight,
            security,
            streams_only,
            closing,
        } = self;
        // Before anything is bound: a store that did not open is no reason
        // to serve without one.
        #[cfg(feature = "secure")]
        let security = security.transpose()?;
        if wanted.is_empty() && !streams_only {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no listener: an AES70 device listens on at least one port \
                 (AES70-3-2024 8.4.2); add one, or call streams_only() when \
                 the streams come from elsewhere",
            ));
        }
        let mut listeners = Vec::with_capacity(wanted.len());
        let mut bound = Vec::with_capacity(wanted.len());
        for w in wanted {
            #[cfg(feature = "secure")]
            let w = match w {
                Wanted::Tls(addr) if security.is_some() => {
                    let listener = bind_listener(addr, ListenerKind::Tls, false).await?;
                    bound.push(Bound {
                        kind: ListenerKind::Tls,
                        addr: listener.local_addr()?,
                        private: false,
                    });
                    listeners.push((listener, None));
                    continue;
                }
                Wanted::Tls(_) => {
                    let e = "a secure listener needs Server::secured";
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, e));
                }
                w => w,
            };
            // On an error the listeners bound so far are dropped: closed.
            let (listener, web) = match w {
                Wanted::Tcp(addr) => (bind_listener(addr, ListenerKind::Tcp, false).await?, None),
                Wanted::TcpListener(listener) => {
                    let port = listener.local_addr()?.port();
                    if !port_allowed(ListenerKind::Tcp, port) {
                        return Err(port_refused(ListenerKind::Tcp, port));
                    }
                    (listener, None)
                }
                #[cfg(feature = "web")]
                Wanted::Web(addr, fallback, options) => {
                    let (kind, private) = (ListenerKind::WebSocket, options.private);
                    // A port the rule refuses is an error in the asking,
                    // never a reason to fall back.
                    for a in std::iter::once(addr).chain(fallback) {
                        if !private && a.port() != 0 && !port_allowed(kind, a.port()) {
                            return Err(port_refused(kind, a.port()));
                        }
                    }
                    let listener = match (bind_listener(addr, kind, private).await, fallback) {
                        (Ok(l), _) => l,
                        (Err(_), Some(fallback)) => bind_listener(fallback, kind, private).await?,
                        (Err(e), None) => return Err(e),
                    };
                    let options = WebOptions {
                        secure: security.is_some(),
                        ..*options
                    };
                    (listener, Some(options))
                }
                // Taken above.
                #[cfg(feature = "secure")]
                Wanted::Tls(_) => continue,
            };
            bound.push(Bound {
                kind: match &web {
                    None => ListenerKind::Tcp,
                    #[cfg(feature = "web")]
                    Some(_) => ListenerKind::WebSocket,
                    #[cfg(not(feature = "web"))]
                    Some(never) => match *never {},
                },
                addr: listener.local_addr()?,
                #[cfg(feature = "web")]
                private: web.as_ref().is_some_and(|o| o.private),
                #[cfg(not(feature = "web"))]
                private: false,
            });
            listeners.push((listener, web));
        }
        let udp = if lightweight { Udp::bind().await } else { None };
        device.set_lightweight(udp.is_some());
        let (tx, rx) = mpsc::channel(JOB_QUEUE);
        let refused = Arc::new(AtomicU64::new(0));
        let gate = Gate::new(filter, reporter, Arc::clone(&refused));
        #[cfg(feature = "secure")]
        if let Some(security) = &security {
            // This machine has a way in when a listener takes loopback
            // connections and the host's own policy makes them admins.
            let here = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
            let reached_here = bound.iter().any(|&b| {
                gate.admits_this_machine(b.addr.ip())
                    && grant_of(&policy, here, b, None, None).role
                        == anyway_control_device::Role::Admin
            });
            let port = bound.iter().find(|b| b.kind == ListenerKind::Tls);
            security.attach(&mut device, port.map_or(0, |b| b.addr.port()), reached_here)?;
        }
        Ok((
            Server {
                listeners,
                bound,
                udp,
                device,
                jobs: rx,
                gate,
                policy,
                security,
                closing,
            },
            DeviceHandle { jobs: tx, refused },
        ))
    }
}

impl DeviceHandle {
    /// Runs `f` on the device in the server's task, between the server's
    /// other work, and returns what it returns; `None` once the server has
    /// stopped. What `f` makes the device queue (notifications, say) is
    /// sent as any other output. Calls already queued together run
    /// together (up to 256 a turn) before the output is taken, so their
    /// adds to a watched block are announced once; calls each awaited before
    /// the next is made are announced one by one.
    ///
    /// `f` runs inside the poll of [`Server::run`] and is not caught: if it
    /// panics, the panic unwinds out of `Server::run`, which ends it and
    /// every session with it (the connections and listeners it owns are
    /// dropped).
    ///
    /// It waits until [`Server::run`] is being polled: called before the
    /// server runs (or from the task that is to run it, before it does), it
    /// waits for good.
    pub async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Device) -> R + Send + 'static,
    ) -> Option<R> {
        let (tx, rx) = oneshot::channel();
        let job = Job::Run(Box::new(move |device| {
            // The caller may have stopped waiting; the work is done anyway.
            let _ = tx.send(f(device));
        }));
        self.jobs.send(job).await.ok()?;
        rx.await.ok()
    }

    /// Gives the server a connected byte stream to serve as one session (a
    /// TLS stream, a pipe, a WebSocket shim), as it serves an accepted TCP
    /// connection. True once the server has taken it; false once the
    /// server has stopped (the stream is then dropped). A stream the device
    /// has no session for (`Device::connect` is `None`: the table is full
    /// and nobody may be evicted) is dropped, closed at once, and still
    /// counts as taken.
    ///
    /// Like [`DeviceHandle::with`], it waits until [`Server::run`] is being
    /// polled.
    pub async fn accept_stream<S>(&self, stream: S) -> bool
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        self.accept_stream_with(stream, Access::Full).await
    }

    /// As [`DeviceHandle::accept_stream`], the session holding `grant` (who
    /// it is, its role, how it came): the access policy is not asked.
    /// (Provisional.)
    pub async fn accept_stream_as<S>(&self, stream: S, grant: Grant) -> bool
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        if self
            .jobs
            .send(Job::Stream(Box::new(stream), tx, None, grant))
            .await
            .is_err()
        {
            return false;
        }
        rx.await.is_ok()
    }

    /// As [`DeviceHandle::accept_stream`], the session getting `access`
    /// (`accept_stream` gives [`Access::Full`]): the access policy is not
    /// asked, as the stream has no address the server knows.
    pub async fn accept_stream_with<S>(&self, stream: S, access: Access) -> bool
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        self.accept_stream_as(stream, Grant::from(access)).await
    }

    /// As [`DeviceHandle::accept_stream`], for a [`WsStream`](crate::ws::WsStream)
    /// (feature `websocket`): a session that ends for malformed OCP.1 data
    /// closes the WebSocket with 1007 ([`BAD_DATA_CLOSE_CODE`](crate::ws::BAD_DATA_CLOSE_CODE))
    /// instead of 1000, as AES70-3-2024 8.4.3.4.4 requires. `accept_stream`
    /// cannot tell a `WsStream` from any other stream and closes it with 1000.
    #[cfg(feature = "websocket")]
    pub async fn accept_ws_stream<S>(&self, stream: crate::ws::WsStream<S>) -> bool
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let bad_data = Some(stream.bad_data());
        if self
            .jobs
            .send(Job::Stream(
                Box::new(stream),
                tx,
                bad_data,
                Grant::from(Access::Full),
            ))
            .await
            .is_err()
        {
            return false;
        }
        rx.await.is_ok()
    }

    /// How many connections the peer filter has refused since the server
    /// started ([`ServerBuilder::peer_filter`]); readable before, during
    /// and after [`Server::run`].
    pub fn refused_connections(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }
}

/// One controller's connection and its session on the device.
struct Connection {
    session: SessionId,
    stream: Box<dyn ByteStream>,
    /// Told when the session ends for malformed data (WebSocket only).
    bad_data: Option<BadData>,
    /// One batch taken from the device; `out[sent..]` is still to write.
    out: Vec<u8>,
    sent: usize,
    /// The batch is written and `poll_flush` has not yet finished.
    flushing: bool,
    open: bool,
    /// The stream failed: it is dropped without being shut down.
    failed: bool,
    /// `Interrupted` results in a row, with no byte read or written.
    interrupted: u32,
}

impl Connection {
    fn new(
        session: SessionId,
        stream: Box<dyn ByteStream>,
        bad_data: Option<BadData>,
    ) -> Connection {
        Connection {
            session,
            stream,
            bad_data,
            out: Vec::new(),
            sent: 0,
            flushing: false,
            open: true,
            failed: false,
            interrupted: 0,
        }
    }

    /// Writes what is pending, taking the device's next batch once the last
    /// one is written and flushed, until the stream is not ready or the
    /// device has nothing more; notices a session the device closed.
    /// Returns whether it closed the session.
    fn poll_flush(&mut self, cx: &mut Context<'_>, device: &mut Device) -> bool {
        loop {
            if !self.open {
                return false;
            }
            if !device.is_open(self.session) {
                self.open = false;
                return false;
            }
            if self.sent < self.out.len() {
                match Pin::new(&mut self.stream)
                    .poll_write(cx, crate::piece(&self.out[self.sent..]))
                {
                    Poll::Ready(Ok(0)) => return self.fail(device),
                    // A stream that says it wrote more than it was given is
                    // taken as having written all of it.
                    Poll::Ready(Ok(n)) => {
                        self.interrupted = 0;
                        self.sent = self.sent.saturating_add(n).min(self.out.len());
                        if self.sent == self.out.len() {
                            self.flushing = true;
                        }
                    }
                    Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {
                        return self.interrupted(cx, device)
                    }
                    Poll::Ready(Err(_)) => return self.fail(device),
                    Poll::Pending => return false,
                }
                continue;
            }
            if self.flushing {
                match Pin::new(&mut self.stream).poll_flush(cx) {
                    Poll::Ready(Ok(())) => {
                        self.interrupted = 0;
                        self.flushing = false;
                    }
                    Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {
                        return self.interrupted(cx, device)
                    }
                    Poll::Ready(Err(_)) => return self.fail(device),
                    Poll::Pending => return false,
                }
                continue;
            }
            self.out.clear();
            self.sent = 0;
            // Taking the batch announces pending member changes first,
            // which can close this session (or another).
            device.transmit(self.session, &mut self.out);
            if !device.is_open(self.session) {
                self.open = false;
                return false;
            }
            if self.out.is_empty() {
                return false;
            }
        }
    }

    /// Reads once, up to `buf.len()` bytes, into the device. Returns
    /// whether anything happened (bytes, end of stream or an error).
    fn poll_read(
        &mut self,
        cx: &mut Context<'_>,
        device: &mut Device,
        buf: &mut [u8],
        now: u64,
        looked: u64,
    ) -> bool {
        if !self.open {
            return false;
        }
        let mut read = ReadBuf::new(buf);
        match Pin::new(&mut self.stream).poll_read(cx, &mut read) {
            Poll::Ready(Ok(())) => {
                self.interrupted = 0;
                let bytes = read.filled();
                if bytes.is_empty() {
                    // The peer ended its side: ours is shut down in turn.
                    device.disconnect(self.session);
                    self.open = false;
                } else {
                    device.receive(self.session, bytes, now);
                    if !device.is_open(self.session) && device.take_bad_pdu(self.session) {
                        if let Some(signal) = &self.bad_data {
                            signal.raise();
                        }
                    }
                }
                true
            }
            Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {
                self.interrupted(cx, device)
            }
            Poll::Ready(Err(_)) => self.fail(device),
            Poll::Pending => {
                // Nothing waiting, as of what the runtime last looked at (see
                // `State::looked`): what silence is judged by.
                device.read_empty(self.session, looked);
                false
            }
        }
    }

    /// The stream failed: ends the session; the stream is dropped without
    /// being shut down. Returns true.
    fn fail(&mut self, device: &mut Device) -> bool {
        device.disconnect(self.session);
        self.open = false;
        self.failed = true;
        true
    }

    /// An `Interrupted` error from the stream: tried again on a later turn,
    /// as if the stream were not ready, with the task woken so that it
    /// comes. Not retried at once, so that a stream interrupted for ever
    /// cannot hold the task inside one poll; and not for ever: past
    /// [`MAX_INTERRUPTED`] in a row with no byte read or written, the
    /// stream is taken as failed (which returns true). Otherwise returns
    /// false (nothing happened).
    fn interrupted(&mut self, cx: &mut Context<'_>, device: &mut Device) -> bool {
        self.interrupted = self.interrupted.saturating_add(1);
        if self.interrupted > MAX_INTERRUPTED {
            return self.fail(device);
        }
        cx.waker().wake_by_ref();
        false
    }
}

/// `Interrupted` results in a row, with no byte read or written, after
/// which a stream is taken as failed: retrying it at once for ever would
/// keep the server's task busy for good.
const MAX_INTERRUPTED: u32 = 1024;

/// A stream whose session has ended, being shut down (so that a TLS
/// stream, say, can send its close) before it is dropped.
struct Closing {
    stream: Box<dyn ByteStream>,
    /// Dropped at this time if its shutdown has not finished.
    until: Instant,
    /// The session's last bytes, written before the shutdown: what was
    /// being written when it ended, then the device's last words (the
    /// Exception notifications of its subscriptions, AES70-3-2024 6.2.4.7).
    last: Vec<u8>,
    /// How many bytes of `last` are written.
    sent: usize,
    /// Whether `last` is written and flushed (true when it is empty).
    flushed: bool,
    /// Whether the stream is shut down.
    shut: bool,
    /// Then its peer is waited for: a socket closed with bytes unread is
    /// reset, and Windows takes what was said last from a peer that has not
    /// read it.
    goodbye: Goodbye,
}

impl Closing {
    /// Writes the last bytes, shuts the stream down, then waits for the peer
    /// to close (1 s and 1 MiB at most); whether there is more to do (`false`: drop the stream). A stream that fails is
    /// dropped; one that is not ready is waited for until `until`.
    fn poll(&mut self, cx: &mut Context<'_>) -> bool {
        while !self.flushed {
            let Some(rest) = self.last.get(self.sent..).filter(|r| !r.is_empty()) else {
                match Pin::new(&mut self.stream).poll_flush(cx) {
                    Poll::Ready(Ok(())) => self.flushed = true,
                    Poll::Ready(Err(_)) => return false,
                    Poll::Pending => return true,
                }
                continue;
            };
            match Pin::new(&mut self.stream).poll_write(cx, crate::piece(rest)) {
                Poll::Ready(Ok(n)) if n > 0 => self.sent = self.sent.saturating_add(n),
                // Failed, or interrupted: the last words are given up, not
                // tried for ever.
                Poll::Ready(_) => return false,
                Poll::Pending => return true,
            }
        }
        if !self.shut {
            match Pin::new(&mut self.stream).poll_shutdown(cx) {
                Poll::Ready(Ok(())) => self.shut = true,
                Poll::Ready(Err(_)) => return false,
                Poll::Pending => return true,
            }
        }
        self.goodbye.poll(&mut self.stream, cx).is_pending()
    }
}

/// The most last bytes a closing stream is given unless
/// [`ServerBuilder::closing_limits`] says otherwise: a session whose
/// unwritten output and last words together pass it is closed without
/// them, so that the streams being closed hold a bounded amount.
pub const DEFAULT_MAX_LAST_BYTES: usize = 128 * 1024;

/// How long a stream may take to shut down before it is dropped anyway.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Streams shutting down at once, at most, unless
/// [`ServerBuilder::closing_limits`] says otherwise: past it the oldest is
/// dropped without waiting.
pub const DEFAULT_MAX_CLOSING: usize = 256;

/// The streams being closed and what they may hold.
struct ClosingList {
    list: Vec<Closing>,
    /// Streams at once, at least 1.
    max: usize,
    /// Last bytes a stream is given, at most.
    max_last: usize,
}

/// Puts a stream whose session has ended on the closing list, to be
/// written `last` and shut down.
fn retire(closing: &mut ClosingList, stream: Box<dyn ByteStream>, last: Vec<u8>) {
    if closing.list.len() >= closing.max {
        closing.list.remove(0);
    }
    closing.list.push(Closing {
        stream,
        until: Instant::now() + SHUTDOWN_TIMEOUT,
        flushed: last.is_empty(),
        last,
        sent: 0,
        shut: false,
        goodbye: Goodbye::default(),
    });
}

/// Retires the connection of a session that has ended. When the device
/// ended it and has last words for it ([`Device::take_last_words`]), they
/// follow what was being written; a stream that failed is dropped.
fn retire_connection(device: &mut Device, closing: &mut ClosingList, c: Connection) {
    let mut words = Vec::new();
    let any = device.take_last_words(c.session, &mut words);
    if c.failed {
        return;
    }
    let unwritten = c.out.get(c.sent..).unwrap_or_default();
    let last = if any && unwritten.len().saturating_add(words.len()) <= closing.max_last {
        [unwritten, &words].concat()
    } else {
        Vec::new()
    };
    retire(closing, c.stream, last);
}

/// What a listener serves beside OCP.1 over TCP: `None` for that, the web
/// options for a web listener.
#[cfg(feature = "web")]
type Web = Option<WebOptions>;
#[cfg(not(feature = "web"))]
type Web = Option<core::convert::Infallible>;

/// The server's secure control, when it has one.
#[cfg(feature = "secure")]
type Secured = Option<crate::secure::Security>;
#[cfg(not(feature = "secure"))]
type Secured = Option<core::convert::Infallible>;

/// What the builder was given for it: perhaps why it did not open.
#[cfg(feature = "secure")]
type Choice = Option<io::Result<crate::secure::Security>>;
#[cfg(not(feature = "secure"))]
type Choice = Secured;

/// One TCP listener and its pause after an accept error.
struct Listener {
    listener: TcpListener,
    /// What it is, as bound.
    bound: Bound,
    pause: Pin<Box<Sleep>>,
    paused: bool,
    /// For a web listener, its options and its connections not yet
    /// sessions.
    #[cfg(feature = "web")]
    web: Option<crate::web::Pool>,
}

/// Milliseconds since `start`, the device's clock.
fn millis_since(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// What the server does after an accept error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AcceptError {
    /// It concerns one incoming connection only: accept the next at once.
    Skip,
    /// The listener itself is unusable (it is not a listening socket, or
    /// the system does not support accepting on it): `run` returns it.
    Fatal,
    /// Anything else, such as running out of file descriptors or memory:
    /// stop accepting on that listener for [`ACCEPT_PAUSE`], serving the
    /// open connections meanwhile, then try again.
    Pause,
}

fn accept_error(e: &io::Error) -> AcceptError {
    match e.kind() {
        io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::Interrupted
        | io::ErrorKind::WouldBlock => AcceptError::Skip,
        io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported => AcceptError::Fatal,
        _ => AcceptError::Pause,
    }
}

/// The sockets Lightweight notifications go from, and those taken from
/// the device and not yet sent.
struct Udp {
    v4: Option<UdpSocket>,
    v6: Option<UdpSocket>,
    /// Taken from the device, oldest first; more are taken only once these
    /// are sent, so the device's bound holds.
    pending: VecDeque<Datagram>,
    taken: Vec<Datagram>,
}

impl Udp {
    /// A socket for each address family the system has, on a port it
    /// chooses; `None` when neither binds.
    async fn bind() -> Option<Udp> {
        let v4 = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok();
        let v6 = UdpSocket::bind((std::net::Ipv6Addr::UNSPECIFIED, 0))
            .await
            .ok();
        if v4.is_none() && v6.is_none() {
            return None;
        }
        Some(Udp {
            v4,
            v6,
            pending: VecDeque::new(),
            taken: Vec::new(),
        })
    }

    /// The addresses the sockets are bound to.
    fn local_addrs(&self) -> Vec<SocketAddr> {
        [&self.v4, &self.v6]
            .into_iter()
            .flatten()
            .filter_map(|s| s.local_addr().ok())
            .collect()
    }

    /// Sends what the device has waiting until a socket is not ready;
    /// whether anything was sent or dropped. A datagram the system refuses
    /// (no route, too long, no socket of its family) is dropped.
    fn poll_send(&mut self, cx: &mut Context<'_>, device: &mut Device) -> bool {
        let mut progressed = false;
        loop {
            if self.pending.is_empty() {
                device.take_datagrams(&mut self.taken);
                self.pending.extend(self.taken.drain(..));
            }
            let Some(d) = self.pending.front() else {
                return progressed;
            };
            // An IPv4-mapped IPv6 address goes by IPv4.
            let to = SocketAddr::new(d.to.ip().to_canonical(), d.to.port());
            let socket = match to {
                SocketAddr::V4(_) => self.v4.as_ref().or(self.v6.as_ref()),
                SocketAddr::V6(_) => self.v6.as_ref(),
            };
            let to = match (socket, to) {
                // Only the IPv6 socket: an IPv4 address in mapped form.
                (Some(s), SocketAddr::V4(v4)) if s.local_addr().is_ok_and(|a| a.is_ipv6()) => {
                    SocketAddr::new(v4.ip().to_ipv6_mapped().into(), v4.port())
                }
                _ => to,
            };
            match socket.map(|s| s.poll_send_to(cx, &d.bytes, to)) {
                Some(Poll::Pending) => return progressed,
                _ => {
                    self.pending.pop_front();
                    progressed = true;
                }
            }
        }
    }
}

/// How long after the runtime last looked at the sockets it is made to look
/// again, after a turn, in ms.
const LOOK_EVERY_MS: u64 = 100;

/// How many times the runtime must look at the sockets before a read that
/// finds nothing means that nothing is waiting. Elsewhere once. On Windows
/// one look can miss waiting bytes: when a read finds nothing, mio cancels
/// the socket's pending poll if that one did not ask for reads, the next
/// look collects only the cancellation, and the look after it asks anew and
/// gets the answer. That is two; the third is a margin.
const LOOKS: u32 = if cfg!(windows) { 3 } else { 1 };

/// Whether the server yields now, so that the runtime looks at the sockets
/// (see `State::looked`): after a turn that took long; and when a
/// deadline of the device has passed that no look began after, since silence
/// is shown only by a look that began after the deadline: without that the
/// task would go round its loop, ready at once, until the next regular look.
fn must_look(now: u64, looked: u64, next_timeout: Option<u64>) -> bool {
    now.saturating_sub(looked) > LOOK_EVERY_MS
        || next_timeout.is_some_and(|due| due <= now && due > looked)
}

/// Everything the server's task owns while it runs.
struct State {
    /// When the runtime last looked at the sockets, in ms of `start`, at
    /// the latest: before a turn that ends in a yield, this time. A read
    /// that finds nothing is `Poll::Pending` from what the runtime knew when
    /// it last looked; while a turn held the thread (a very slow command), the
    /// bytes that came in meanwhile were not known yet, so such a read found
    /// nothing only as of then, and silence is judged by that time, not by
    /// the clock of the read (B-2026-12-23-i).
    looked: u64,
    device: Device,
    listeners: Vec<Listener>,
    udp: Option<Udp>,
    jobs: Option<mpsc::Receiver<Job>>,
    gate: Gate,
    policy: Option<Policy>,
    security: Secured,
    /// The secure transport's connections not yet sessions, however they
    /// came.
    #[cfg(feature = "secure")]
    handshakes: crate::secure::Handshakes,
    connections: Vec<Connection>,
    /// Streams of ended sessions, oldest first, being shut down.
    closing: ClosingList,
    /// Wakes the task when the oldest closing stream's time is up.
    closing_timer: Pin<Box<Sleep>>,
    closing_timer_at: Option<Instant>,
    buf: Vec<u8>,
    start: Instant,
    timer: Pin<Box<Sleep>>,
    /// The deadline `timer` is set to, when one is.
    timer_at: Option<Instant>,
}

/// Who a session is opened for.
struct Newcomer<'a> {
    /// What the access policy, or who handed the stream over, grants.
    grant: Grant,
    security: &'a Secured,
    /// What its handshake proved, and the way it came.
    #[cfg(feature = "secure")]
    channel: Option<(crate::secure::trust::Channel, Via)>,
    /// The host handed the stream over and said who it is.
    #[cfg(feature = "secure")]
    vouched: bool,
    /// The page that opened it, when one did, is not this machine's own.
    #[cfg(feature = "secure")]
    foreign_page: bool,
}

impl<'a> Newcomer<'a> {
    fn new(grant: Grant, security: &'a Secured) -> Newcomer<'a> {
        Newcomer {
            grant,
            security,
            #[cfg(feature = "secure")]
            channel: None,
            #[cfg(feature = "secure")]
            vouched: false,
            #[cfg(feature = "secure")]
            foreign_page: false,
        }
    }

    /// For a stream handed over: an anonymous grant vouches for nobody.
    fn handed_over(grant: Grant, security: &'a Secured) -> Newcomer<'a> {
        Newcomer {
            #[cfg(feature = "secure")]
            vouched: grant.principal.kind != anyway_control_device::PrincipalKind::Anonymous,
            ..Newcomer::new(grant, security)
        }
    }
}

/// Gives a stream a session, as for every accepted connection: past the
/// session limit (nobody to evict) it is shut down and dropped at once; a
/// session evicted for it has its connection's stream shut down now.
fn admit(
    device: &mut Device,
    connections: &mut Vec<Connection>,
    closing: &mut ClosingList,
    stream: Box<dyn ByteStream>,
    bad_data: Option<BadData>,
    who: Newcomer<'_>,
    now: u64,
) {
    match seat(device, connections, closing, who, now) {
        Some(session) => connections.push(Connection::new(session, stream, bad_data)),
        None => retire(closing, stream, Vec::new()),
    }
}

/// What a session from `from` on `listener` (its upgrade's `origin`, for
/// a WebSocket) is granted, by `policy` (none: full).
fn grant_of(
    policy: &Option<Policy>,
    from: SocketAddr,
    listener: Bound,
    origin: Option<&str>,
    peer_key: Option<[u8; 32]>,
) -> Grant {
    let admission = Admission {
        peer: PeerInfo {
            addr: from.ip().to_canonical(),
            listener,
        },
        port: from.port(),
        origin,
        peer_key,
    };
    match policy {
        None => admission.grant(Access::Full),
        Some(policy) => policy(&admission),
    }
}

/// A session for a newcomer, the connection of a session evicted for it
/// shut down now; `None` past the session limit with nobody to evict, or
/// when secure control does not let it in.
fn seat(
    device: &mut Device,
    connections: &mut Vec<Connection>,
    closing: &mut ClosingList,
    who: Newcomer<'_>,
    now: u64,
) -> Option<SessionId> {
    #[cfg(feature = "secure")]
    let (grant, facts) = match who.security {
        Some(security) => {
            let facts = security.facts(who.grant, who.channel, who.vouched, who.foreign_page);
            (security.admits(&facts)?, Some((security, facts)))
        }
        None => (who.grant, None),
    };
    #[cfg(not(feature = "secure"))]
    let grant = match who.security {
        None => who.grant,
        Some(never) => match *never {},
    };
    let admitted = device.connect_as(now, grant)?;
    if let Some(evicted) = admitted.evicted {
        if let Some(i) = connections.iter().position(|c| c.session == evicted) {
            let c = connections.remove(i);
            retire_connection(device, closing, c);
        }
    }
    #[cfg(feature = "secure")]
    if let Some((security, facts)) = facts {
        if admitted.evicted.is_some() {
            security.closed(device);
        }
        security.opened(admitted.session, facts);
    }
    Some(admitted.session)
}

impl State {
    /// One turn: writes what can be written, then polls every source and
    /// handles what is ready. `Ready` when anything happened (the loop
    /// turns again at once), `Pending` with a waker registered on every
    /// source otherwise; `Ready(Err)` for a fatal accept error.
    fn poll_turn(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut progressed = false;
        // First, so that a change made since the last turn holds for all
        // that follows.
        #[cfg(feature = "secure")]
        if let Some(security) = &self.security {
            security.wake_by(cx.waker());
            progressed |= security.settle(&mut self.device);
        }
        for c in &mut self.connections {
            progressed |= c.poll_flush(cx, &mut self.device);
        }
        // A flush can close a session flushed before it in this pass.
        #[cfg(feature = "secure")]
        let served = self.connections.len();
        let mut i = 0;
        while let Some(c) = self.connections.get(i) {
            if c.open && self.device.is_open(c.session) {
                i += 1;
                continue;
            }
            let c = self.connections.remove(i);
            retire_connection(&mut self.device, &mut self.closing, c);
        }
        #[cfg(feature = "secure")]
        if let Some(security) = &self.security {
            if self.connections.len() < served {
                security.closed(&self.device);
            }
        }

        let now = millis_since(self.start);
        for l in &mut self.listeners {
            if l.paused {
                if l.pause.as_mut().poll(cx).is_pending() {
                    continue;
                }
                l.paused = false;
                progressed = true;
            }
            // A web listener whose places are all held by connections
            // being answered takes nothing more: the system's backlog
            // queues them.
            #[cfg(feature = "web")]
            if l.web.as_ref().is_some_and(|w| !w.accepting()) {
                continue;
            }
            match l.listener.poll_accept(cx) {
                Poll::Ready(Ok((stream, from))) => {
                    progressed = true;
                    // Before anything is read or written: a refused
                    // connection is closed (dropped) at once.
                    if !self.gate.admit(from, stream.local_addr().ok(), l.bound) {
                        drop(stream);
                        continue;
                    }
                    #[cfg(feature = "secure")]
                    if let Some(security) = &self.security {
                        if l.bound.kind == ListenerKind::Tls {
                            let _ = stream.set_nodelay(true);
                            self.handshakes.offer(stream, from, l.bound, security);
                            // More of them at once: left in the system's
                            // queue, a flood would fill it and the system
                            // would drop whoever comes, known or not. An
                            // error comes again at the next turn.
                            for _ in 1..SECURE_ACCEPTS {
                                let Poll::Ready(Ok((stream, from))) = l.listener.poll_accept(cx)
                                else {
                                    break;
                                };
                                let local = stream.local_addr().ok();
                                if self.gate.admit(from, local, l.bound) {
                                    let _ = stream.set_nodelay(true);
                                    self.handshakes.offer(stream, from, l.bound, security);
                                }
                            }
                            continue;
                        }
                        if security.drops_plain(from.ip().to_canonical().is_loopback()) {
                            self.gate.count();
                            continue;
                        }
                    }
                    // Without it the session still works, only slower.
                    let _ = stream.set_nodelay(true);
                    #[cfg(feature = "web")]
                    if let Some(pool) = &mut l.web {
                        pool.offer(stream, from);
                        continue;
                    }
                    let grant = grant_of(&self.policy, from, l.bound, None, None);
                    admit(
                        &mut self.device,
                        &mut self.connections,
                        &mut self.closing,
                        Box::new(stream),
                        None,
                        Newcomer::new(grant, &self.security),
                        now,
                    );
                }
                Poll::Ready(Err(e)) => {
                    progressed = true;
                    match accept_error(&e) {
                        AcceptError::Skip => {}
                        AcceptError::Fatal => return Poll::Ready(Err(e)),
                        AcceptError::Pause => {
                            l.pause.as_mut().reset(Instant::now() + ACCEPT_PAUSE);
                            l.paused = true;
                        }
                    }
                }
                Poll::Pending => {}
            }
        }

        // Handshakes: finished ones are sessions.
        #[cfg(feature = "secure")]
        if let Some(rules) = &self.security {
            let (device, connections, closing) =
                (&mut self.device, &mut self.connections, &mut self.closing);
            let (policy, security) = (&self.policy, &self.security);
            progressed |= self
                .handshakes
                .poll(cx, rules, |stream, from, way, channel| {
                    let crate::secure::Way {
                        bound,
                        origin,
                        close,
                    } = way;
                    let origin = origin.as_deref();
                    let key = Some(channel.peer.0);
                    let way = match bound.kind {
                        #[cfg(feature = "web")]
                        ListenerKind::WebSocket => Via::WebSocketTls,
                        _ => Via::Tls,
                    };
                    let who = Newcomer {
                        channel: Some((channel, way)),
                        #[cfg(feature = "web")]
                        foreign_page: origin.is_some_and(|o| !crate::secure::is_own_page(o)),
                        ..Newcomer::new(grant_of(policy, from, bound, origin, key), security)
                    };
                    match seat(device, connections, closing, who, now) {
                        Some(session) => {
                            #[cfg(feature = "web")]
                            if let Some(close) = &close {
                                close.session();
                            }
                            connections.push(Connection::new(session, Box::new(stream), close))
                        }
                        None => {
                            #[cfg(feature = "web")]
                            if let Some(close) = close {
                                close.no_seat();
                            }
                            retire(closing, Box::new(stream), Vec::new());
                        }
                    }
                });
        }

        // Web connections: answered, or handed over as sessions. Polled
        // after the accepts, so that a new one registers its wakers now.
        #[cfg(feature = "web")]
        for l in &mut self.listeners {
            let Some(pool) = &mut l.web else {
                continue;
            };
            let (device, connections, closing, policy, security) = (
                &mut self.device,
                &mut self.connections,
                &mut self.closing,
                &self.policy,
                &self.security,
            );
            let bound = l.bound;
            #[cfg(feature = "secure")]
            let handshakes = &mut self.handshakes;
            progressed |= pool.poll(cx, |mut ws, from, origin, secure| {
                // Not a session yet: it waits in the same places as those of
                // the secure listener, and is polled at the next turn.
                if secure {
                    #[cfg(feature = "secure")]
                    if let Some(security) = security {
                        ws.waits();
                        let close = ws.bad_data();
                        handshakes.offer_ws(Box::new(ws), close, from, bound, origin, security);
                    }
                    // Without secure control none is agreed: were one, it
                    // ends here, and is never a plain session.
                    return;
                }
                let who = Newcomer {
                    #[cfg(feature = "secure")]
                    foreign_page: origin.is_some_and(|o| !crate::secure::is_own_page(o)),
                    ..Newcomer::new(grant_of(policy, from, bound, origin, None), security)
                };
                match seat(device, connections, closing, who, now) {
                    Some(session) => {
                        let bad_data = Some(ws.bad_data());
                        connections.push(Connection::new(session, Box::new(ws), bad_data))
                    }
                    // No seat: closed with 1013, try again later.
                    None => {
                        ws.refuse();
                        retire(closing, Box::new(ws), Vec::new());
                    }
                }
            });
        }

        // Every job already queued, up to the bound: the output is taken
        // only after them.
        for _ in 0..JOBS_PER_TURN {
            let Some(jobs) = self.jobs.as_mut() else {
                break;
            };
            match jobs.poll_recv(cx) {
                Poll::Ready(Some(Job::Run(job))) => {
                    progressed = true;
                    job(&mut self.device);
                }
                Poll::Ready(Some(Job::Stream(stream, taken, bad_data, grant))) => {
                    progressed = true;
                    // The caller may have stopped waiting; the stream is
                    // served anyway.
                    let _ = taken.send(());
                    admit(
                        &mut self.device,
                        &mut self.connections,
                        &mut self.closing,
                        stream,
                        bad_data,
                        Newcomer::handed_over(grant, &self.security),
                        now,
                    );
                }
                // Every handle is gone; the device is served on.
                Poll::Ready(None) => {
                    progressed = true;
                    self.jobs = None;
                }
                Poll::Pending => break,
            }
        }

        // Streams shutting down: dropped once their shutdown ends (well or
        // not) or their time is up.
        let at = Instant::now();
        self.closing.list.retain_mut(|c| c.until > at && c.poll(cx));
        if let Some(first) = self.closing.list.first() {
            if self.closing_timer_at != Some(first.until) {
                self.closing_timer.as_mut().reset(first.until);
                self.closing_timer_at = Some(first.until);
            }
            if self.closing_timer.as_mut().poll(cx).is_ready() {
                progressed = true;
            }
        }

        // Each connection is read at the time of its own read: a job, or a
        // machine that slept, or an earlier connection's slow command, may
        // have taken long since the turn's start. What it sends is stamped
        // with that time, and silence is judged by reads of its own socket
        // that found nothing (`Device::read_empty`), never by a clock that
        // moved on while others were served.
        for c in &mut self.connections {
            let now = millis_since(self.start);
            progressed |= c.poll_read(cx, &mut self.device, &mut self.buf, now, self.looked);
            // At once: a controller removed by this one's command does
            // nothing more, whatever it has sent already.
            #[cfg(feature = "secure")]
            if let Some(security) = &self.security {
                progressed |= security.settle(&mut self.device);
            }
        }

        // After the reads: a server that did not run for a while (a sleeping
        // machine, a busy one) finds its controllers' keep-alives waiting, and
        // must not close them for its own silence.
        let deadline = self
            .device
            .next_timeout()
            .and_then(|ms| self.start.checked_add(Duration::from_millis(ms)));
        if let Some(deadline) = deadline {
            if self.timer_at != Some(deadline) {
                self.timer.as_mut().reset(deadline);
                self.timer_at = Some(deadline);
            }
            if self.timer.as_mut().poll(cx).is_ready() {
                progressed = true;
                // Silence closes a session only when a read of its own
                // connection, begun after its deadline, found nothing
                // (`Device::read_empty`, above): one that is due and not yet
                // shown is judged by the next turn, which reads first.
                self.device.handle_timeout(millis_since(self.start));
            }
        }

        // Last, so that what this turn raised goes now.
        if let Some(udp) = &mut self.udp {
            progressed |= udp.poll_send(cx, &mut self.device);
        }

        if progressed {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }
}

impl Server {
    /// A server for `device` that approved controllers only may change
    /// **once its owner turns that on**
    /// ([`Security::set_mode`](crate::secure::Security::set_mode)); until
    /// then everyone who may connect can change it, as with
    /// [`Server::open_to_everyone`]. `security` says who is approved and
    /// whether it is on ([`Security`](crate::secure::Security), feature
    /// `secure`). Add its listeners to the builder.
    ///
    /// Give it what [`Security::open_folder`](crate::secure::Security::open_folder)
    /// answered as it is, the error too: [`ServerBuilder::start`] then fails
    /// with it and binds nothing. A host whose store does not open must not
    /// fall back to [`Server::open_to_everyone`].
    ///
    /// A new `Security` leaves the device open until its owner turns it on
    /// ([`Mode::Open`](crate::secure::Mode)), but lets only an approved admin
    /// silence it or lock its managers or root block. Once on, it decides
    /// over the access policy: a peer that is neither approved nor this
    /// machine gets at most a read-only session, a stream handed over with
    /// [`DeviceHandle::accept_stream`] included (say who it is with
    /// [`DeviceHandle::accept_stream_as`]). Its rule is asked before the
    /// device's authorizer, and its object is added to the device.
    #[cfg(feature = "secure")]
    pub fn secured(device: Device, security: impl Into<crate::secure::Opened>) -> ServerBuilder {
        ServerBuilder {
            security: Some(security.into().0),
            ..Server::open_to_everyone(device)
        }
    }

    /// A server for `device` that **everyone who may connect can change**,
    /// with no login: by default this machine and every host on its local
    /// subnets. Add its listeners to the builder.
    /// [`ServerBuilder::peer_filter`] and [`ServerBuilder::access_policy`]
    /// narrow it by address, which a host on the same network can forge. For
    /// approved controllers only, `Server::secured` (feature `secure`),
    /// once its owner has turned that on.
    pub fn open_to_everyone(device: Device) -> ServerBuilder {
        ServerBuilder {
            device,
            wanted: Vec::new(),
            filter: PeerFilter::default(),
            reporter: report_to_stderr(),
            policy: None,
            lightweight: true,
            security: None,
            streams_only: false,
            closing: (DEFAULT_MAX_CLOSING, DEFAULT_MAX_LAST_BYTES),
        }
    }

    /// [`Server::open_to_everyone`], under the name it had.
    #[deprecated(
        since = "0.1.0-beta.8",
        note = "say who may change the device: `Server::secured(device, security)` for approved controllers only once the owner turns that on (feature `secure`), or `Server::open_to_everyone(device)` for what this does"
    )]
    pub fn builder(device: Device) -> ServerBuilder {
        Server::open_to_everyone(device)
    }

    /// Every listener, in the order the builder was given them, with the
    /// ports the system chose.
    pub fn bound(&self) -> &[Bound] {
        &self.bound
    }

    /// The addresses Lightweight notifications are sent from (one per
    /// address family bound); empty when they are off
    /// ([`ServerBuilder::lightweight`]).
    pub fn lightweight_addrs(&self) -> Vec<SocketAddr> {
        self.udp.as_ref().map(Udp::local_addrs).unwrap_or_default()
    }

    /// The first listener's address (with the port chosen when the address
    /// gave port 0); 0.0.0.0:0 when the server has none.
    pub fn local_addr(&self) -> SocketAddr {
        self.bound
            .first()
            .map(|b| b.addr)
            .unwrap_or_else(|| SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
    }

    /// Serves the device until a listener itself is unusable (an accept
    /// error of kind `InvalidInput` or `Unsupported`, which is returned).
    /// An accept error about one incoming connection (aborted, reset,
    /// refused, interrupted) is skipped; any other (running out of file
    /// descriptors or memory, say) stops that listener accepting for 100 ms,
    /// the open connections still served, and is not reported. Each
    /// connection, accepted (`TCP_NODELAY` on) or handed over with
    /// [`DeviceHandle::accept_stream`], gets a session; one the device has
    /// no session for (past `Limits::max_sessions`, nobody to evict) is
    /// closed at once, and a session evicted to make room has its
    /// connection closed. The connection is closed when the device closes
    /// the session (its stream shut down with `poll_shutdown`, given up to
    /// 5 s, then dropped; a stream that failed is dropped at once), and the session when the peer ends the stream (a read
    /// of 0 bytes) or the stream fails. Keep-alives and session time-outs
    /// are handled when due, with or without traffic; the device's clock
    /// counts milliseconds from the start of `run`.
    pub async fn run(self) -> io::Result<()> {
        let Server {
            listeners,
            bound,
            udp,
            device,
            jobs,
            gate,
            policy,
            security,
            closing,
        } = self;
        let start = Instant::now();
        let mut state = State {
            looked: 0,
            device,
            listeners: listeners
                .into_iter()
                .zip(bound)
                .map(|((listener, web), bound)| {
                    #[cfg(not(feature = "web"))]
                    let _: Web = web;
                    Listener {
                        listener,
                        bound,
                        pause: Box::pin(sleep_until(start)),
                        paused: false,
                        #[cfg(feature = "web")]
                        web: web.map(crate::web::Pool::new),
                    }
                })
                .collect(),
            udp,
            jobs: Some(jobs),
            gate,
            policy,
            security,
            #[cfg(feature = "secure")]
            handshakes: Default::default(),
            connections: Vec::new(),
            closing: ClosingList {
                list: Vec::new(),
                max: closing.0,
                max_last: closing.1,
            },
            closing_timer: Box::pin(sleep_until(start)),
            closing_timer_at: None,
            buf: vec![0u8; READ_CHUNK],
            start,
            timer: Box::pin(sleep_until(start)),
            timer_at: None,
        };
        loop {
            poll_fn(|cx| state.poll_turn(cx)).await?;
            // The runtime looks at the sockets when this task yields. After a
            // turn that took long, `LOOKS` times, so that the reads that
            // follow see the bytes that came in while it went on.
            let now = millis_since(state.start);
            if must_look(now, state.looked, state.device.next_timeout()) {
                // Stamped before the yield: another task of this thread may
                // hold it for long once it is woken, and the look began no
                // later than `now`; a stamp after it would be a look that
                // never was.
                for _ in 0..LOOKS {
                    tokio::task::yield_now().await;
                }
                state.looked = now;
            }
            // A turn that did something returns at once; a stream that is
            // always ready (one that takes no part in tokio's work budget,
            // as a user's stream need not) would keep the task in the loop
            // for good. One unit of budget per turn makes the task yield to
            // the runtime once the budget is spent.
            tokio::task::coop::consume_budget().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deadline lying within `LOOK_EVERY_MS` of the last look, now passed,
    /// is shown by a look of its own, not after 100 ms of going round.
    #[test]
    fn a_deadline_passed_since_the_last_look_makes_the_server_look() {
        // Nothing due, and the last look was lately.
        assert!(!must_look(10_050, 10_000, None));
        assert!(!must_look(10_050, 10_000, Some(10_300)));
        // Long since the last look.
        assert!(must_look(10_101, 10_000, None));
        // A deadline that lies 20 ms after the last look, passed now.
        assert!(must_look(10_050, 10_000, Some(10_020)));
        assert!(must_look(10_020, 10_000, Some(10_020)));
        // The look was after it: shown already.
        assert!(!must_look(10_050, 10_030, Some(10_020)));
        assert!(!must_look(10_050, 10_020, Some(10_020)));
    }

    /// Windows keeps runs of ports from programs (a host with Hyper-V or
    /// WSL has runs of 100 side by side, 300 and more in a row; a bind in
    /// one is PermissionDenied). The ports tried for one listener are
    /// spread over the range, so that no run of 1024 ports holds more
    /// than a sixteenth of them, wherever the search starts; walking up
    /// one port at a time, a start inside such a run spent every try in it.
    #[test]
    fn the_ports_tried_are_spread_over_the_range() {
        let span = u32::from(*DYNAMIC_PORTS.end() - *DYNAMIC_PORTS.start()) + 1;
        for start in (0..span).step_by(97) {
            let mut tried = Vec::new();
            let mut at = start;
            for _ in 0..PORT_TRIES {
                // Never past the range's last port, 65535.
                assert!(at < span, "{at} from {start}");
                assert!(u32::from(*DYNAMIC_PORTS.start()) + at <= u32::from(u16::MAX));
                tried.push(at);
                at = next_port(at, span);
            }
            let mut sorted = tried.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), tried.len(), "a port tried twice from {start}");
            for &from in &tried {
                let inside = tried
                    .iter()
                    .filter(|&&p| (p + span - from) % span < 1024)
                    .count();
                assert!(
                    inside <= usize::from(PORT_TRIES) / 16 + 1,
                    "{inside} tries in the 1024 ports from {from} (start {start})"
                );
            }
        }
    }

    #[test]
    fn accept_errors_are_sorted() {
        for kind in [
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::Interrupted,
        ] {
            assert_eq!(accept_error(&kind.into()), AcceptError::Skip, "{kind:?}");
        }
        for kind in [io::ErrorKind::InvalidInput, io::ErrorKind::Unsupported] {
            assert_eq!(accept_error(&kind.into()), AcceptError::Fatal, "{kind:?}");
        }
        for kind in [io::ErrorKind::OutOfMemory, io::ErrorKind::Other] {
            assert_eq!(accept_error(&kind.into()), AcceptError::Pause, "{kind:?}");
        }
        // EMFILE and ENFILE: out of file descriptors.
        #[cfg(unix)]
        for errno in [24, 23] {
            let e = io::Error::from_raw_os_error(errno);
            assert_eq!(accept_error(&e), AcceptError::Pause, "{e}");
        }
    }
}
