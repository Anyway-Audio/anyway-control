// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

/// Connecting a controller, and running the live mirror, over TCP and any
/// byte stream (feature `controller`).
#[cfg(any(feature = "controller", feature = "device"))]
mod bad_data;

/// The most bytes offered to a stream in one write. Windows takes one write
/// whole whatever its size when its send buffer is not full, and then holds
/// what a peer that never reads does not take, where no bound of ours counts
/// it. Offered in pieces it holds its send buffer and about one piece more.
#[cfg(any(feature = "controller", feature = "device"))]
pub(crate) const MAX_WRITE_BYTES: usize = 64 * 1024;

/// At most [`MAX_WRITE_BYTES`] of `bytes`, from the start.
#[cfg(any(feature = "controller", feature = "device"))]
pub(crate) fn piece(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.len().min(MAX_WRITE_BYTES)]
}

#[cfg(feature = "controller")]
pub mod controller;

/// Serving a device over TCP and any byte stream (feature `device`).
#[cfg(feature = "device")]
pub mod device;

// The peer filter and the access policy of the device server (feature
// `device`); its items are re-exported by `device`.
#[cfg(feature = "device")]
mod peer;

// Approved controllers only (feature `secure`): its doc is the module's own.
#[cfg(all(feature = "secure", any(feature = "controller", feature = "device")))]
pub mod secure;

// OCP.1 over WebSocket (feature `websocket`): its doc is the module's own.
#[cfg(feature = "websocket")]
pub mod ws;

// The web listener's files, policy and handshake (feature `web`).
#[cfg(feature = "web")]
pub mod web;

/// Rules of the network adapters that neither the standard nor the
/// wire-format notes settle, one entry per rule; do not present them as
/// settled. These are the mirror supervisor's (`controller::mirror`,
/// `controller::mirror_tcp`, `controller::MirrorHandle`), the streams'
/// (shutdowns and `Interrupted`, both modules) and OCP.1 over WebSocket's
/// (`ws`, `web`, and the client in `controller`), which rest on other implementations' reading of AES70-3,
/// and the peer filter's and access policy's (`device`), which are Anyway Control's own;
/// the rules of the
/// cores themselves are in `anyway_control_device::PROVISIONAL` and
/// `anyway_control_client::PROVISIONAL`. The README lists the same entries.
pub const PROVISIONAL: &[&str] = &[
    "mirror and mirror_tcp reconnect by anyway_control_client::reconnect::Reconnect, the browser session's schedule: the wait after a failed attempt or a loss starts at first_retry_ms and doubles after each attempt that does not stay Live for STABLE_LIVE_MS (10 s), up to max_retry_ms; staying Live that long starts it again from first_retry_ms and failed_attempts from 0; each wait is shortened by a random part of up to a quarter of it, seeded by MirrorOptions::seed (drawn when the task starts when None)",
    "MirrorHandle keeps watch, unwatch and watch_all as each object's latest wish, watch_all clearing those before it, until the task hands them to the mirror on a connection",
    "a write MirrorHandle::set queued that the mirror then refuses ends with WriteFailed carrying the mirror's error; one still queued when the connection is lost carries Closed with the connection's reason",
    "MirrorHandle::set queues one value per property, a newer value replacing the queued one in its place; the properties queued count against max_changes with the mirror's own writes",
    "an attempt to connect fails when the connect closure returns an error (for mirror_tcp, when the connection is refused or the address does not resolve), past connect_timeout_ms, or when its connection is lost before the sync reaches Live; MirrorHandle::failed_attempts counts them since the mirror was last Live, and each wakes the wake function",
    "a write MirrorHandle::set queued, or the mirror held, when the task ends (panic, abort, runtime shutdown, even before its first poll) ends with WriteFailed carrying TaskEnded, then Change::Ended is queued; from then on is_running() is false, set() is TaskEnded at once, watch, unwatch and watch_all do nothing, and changed() resolves at once",
    "a controller connection's stream is shut down in a task of its own, given up to 5 s, unless it failed; at most 256 such shutdowns run at once in the whole process, across every tokio runtime in it, and a stream closed past that is dropped without a shutdown; a shutdown task on a runtime that is not being driven holds its place until that runtime runs it to its end or is dropped",
    "a stream that gives Interrupted 1024 times in a row, with no byte read or written between, is taken as failed (the device ends its session; the controller closes with CloseReason::Transport) and dropped without a shutdown; a controller-side shutdown stops retrying Interrupted after 1024",
    "over WebSocket the payloads of the binary messages, in order, are one byte stream of OCP.1 PDUs: a message may hold several PDUs or part of one, and an empty message adds nothing; ws::WsStream sends the device's bytes as binary messages of at most 64 KiB, cut wherever that falls",
    "over WebSocket each side takes 60 pings, pongs and empty messages from a new connection and 10 more each second, keeping up to 600, and closes one that sends more with 1008",
    "the WebSocket subprotocol of OCP.1 is AES70-OCP.1 (ws::SUBPROTOCOL): the web listener echoes it when the client offers it, accepts a client that offers no subprotocol, and refuses with 400 one that offers others but not it",
    "the WebSocket client (controller::connect_ws, mirror_ws) offers the subprotocol AES70-OCP.1 and refuses a server that does not echo it, sends no Origin, and sends Host as the URL's host and port (no port for 80): the device's web listener refuses a Host that is not on the local network with 403",
    "the peer filter is checked as a connection is accepted, before anything is read from it or written to it, and a refused connection is dropped at once; PeerFilter::LocalSubnets (the default) accepts loopback peers, link-local peers on a connection to a link-local address of the same family, and peers in an interface prefix that also holds the connection's local address; the interfaces are read again at most once a second, and prefixes shorter than /8 (IPv4) or /16 (IPv6) are ignored",
    "refused connections are reported at most once every 10 s, each report carrying how many were refused since the previous one without a report; the default report is one line on standard error",
    "streams handed to DeviceHandle::accept_stream are not filtered and get Access::Full (accept_stream_with sets their access, accept_stream_as their grant); the access policy is asked once per accepted session, as it opens (for a WebSocket, once its handshake is done, with its upgrade's Origin); the default policy gives Admission::grant of Access::Full: a local principal from loopback, else an anonymous one, by Via::Tcp or Via::WebSocket",
    "the WebSocket subprotocol x-anyway-ocp1-tls (ws::SECURE_SUBPROTOCOL) carries the secure transport inside a WebSocket, for a page: the payloads of its binary messages, in order, are the bytes of one TLS 1.3 connection, cut anywhere into messages of at most 20 KiB (a larger one closes it with 1009); a WebSocket that is not yet a session is closed after 8 pings, pongs or empty messages; a web listener whose server has a secure::Security takes it, also where AES70-OCP.1 is offered beside it and in whatever order, and one without refuses it with 400 and the body \"this device has no secure control\", unless AES70-OCP.1 is offered too",
    "a listener asked on port 0 binds the first free port of 49152 to 65535 from a start that varies from call to call, trying at most 256, each 61 ports after the last so that a run of ports kept from programs (Windows' excluded ranges) cannot take every try (passing over ports taken or refused with PermissionDenied), then fails with the last error",
    "Lightweight notifications are sent from one UDP socket per address family, bound at start to the unspecified address on a port the system chooses; an IPv4 destination goes from the IPv4 socket (from the IPv6 one, mapped, when there is no IPv4 socket), and a datagram the system refuses is dropped",
    "secure control (feature secure) is off until a server is given a secure::Security, and a new one is in Mode::Open, where a server is as it was without but for what acts on every controller at once (below); the mode is changed on the device's own machine only, never over AES70",
    "the secure transport is TLS 1.3 with a self-signed certificate on a P-256 key at both ends, ALPN anyway-ocp1/1, no session resumption, on a port of its own in 49152 to 65535; it is not AES70's TLS session type (AES70-3-2024 8.4.3.2) and is not announced as _ocasec._tcp; strangers have 80 places to wait for their whole first message for 1 s (40 from one address) and 32 to run a handshake in 5 s (16 from one address), and loopback and the addresses approved controllers were last seen at have 40 and 16 of their own; when places are taken, the oldest connection of the address with the most goes; one handshake is begun in a turn of the server",
    "in Mode::Secure a session is what its approved key's role allows, a loopback one what the access policy gives (unless Security::trust_this_machine is false), and any other at most read-only, streams handed over with an anonymous grant included; Mode::SecureStrict closes other plain connections at once and leaves an unknown key only the AnywaySecurity object's reads",
    "the AnywaySecurity object is number 64000; its changes and lists are for an approved admin or this machine in every mode, the open one included, so that a stranger cannot approve itself before the device is secured",
    "a change of mode, role or peer that would leave no approved admin and no loopback admin is refused (ChangeError::LastWayIn); every change is saved before it holds, and one that cannot be saved is not made",
    "Lightweight subscriptions are answered NotImplemented on a session over the secure transport, as their datagrams are in clear (AES70-3-2024 8.4.3.2.4)",
    "silencing the device (DisableNotifications) and locking the root block or a manager are for an approved admin in every mode, the open one included, and answered PermissionDenied to anyone else, a loopback session too; Security::break_lock and break_locks end any AES70 lock from the device's own program, past a lock on the device manager too",
    "Server::secured takes what Security::open_folder answered as it is; given its error, start fails with it before anything is bound",
    "a server closes a session for silence only after reading what is waiting for it, so that its own stall (a sleeping or busy machine) closes nobody whose keep-alives have arrived",
];
