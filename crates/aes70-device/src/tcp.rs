// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Serves a [`Device`] to controllers over OCP.1 on TCP, with tokio
//! (feature `tokio`).
//!
//! One task, the one running [`Server::run`](crate::tcp::Server::run), owns
//! the device and every connection: it accepts, reads, writes and keeps
//! time itself, so the device needs no lock. Local code reaches the device
//! through a [`DeviceHandle`](crate::tcp::DeviceHandle).
//!
//! The adapter holds, per connection, at most one batch of what the device
//! queued (taken only once the previous one is written), so a peer that
//! does not read leaves its bytes queued in the device, where
//! `Limits::max_queued_bytes` bounds them and closes the session.

use crate::{Device, SessionId};
use core::future::{poll_fn, Future};
use core::pin::Pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::boxed::Box;
use std::io;
use std::net::SocketAddr;
use std::vec;
use std::vec::Vec;
use tokio::net::{TcpListener, TcpStream, ToSocketAddrs};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep_until, Instant, Sleep};

/// Bytes read from a socket at a time.
const READ_CHUNK: usize = 64 * 1024;

/// Calls from [`DeviceHandle`]s waiting for the server: as many as one
/// turn runs, so that calls queued together are run together.
const JOB_QUEUE: usize = JOBS_PER_TURN;

/// Jobs run in one turn of the server's loop, at most, before it writes
/// and reads its sockets again: every job already queued runs before the
/// output is taken (so adds from many `with` calls queued together share
/// one member announcement), and a flood of jobs still leaves the sockets
/// a turn every this many.
const JOBS_PER_TURN: usize = 256;

/// How long the server stops accepting after an accept error that is
/// neither about one incoming connection nor fatal to the listener (running
/// out of file descriptors or memory, say).
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

type Job = Box<dyn FnOnce(&mut Device) + Send>;

/// A device listening on a TCP port; [`Server::run`] serves it.
pub struct Server {
    listener: TcpListener,
    local_addr: SocketAddr,
    device: Device,
    jobs: mpsc::Receiver<Job>,
}

impl core::fmt::Debug for Server {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Server")
            .field("local_addr", &self.local_addr)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

/// Runs code on the device served by a [`Server`], in the server's task.
#[derive(Clone, Debug)]
pub struct DeviceHandle {
    jobs: mpsc::Sender<Job>,
}

/// Binds `addr` for `device`. Nothing is accepted until
/// [`Server::run`] runs.
pub async fn serve_tcp(
    device: Device,
    addr: impl ToSocketAddrs,
) -> io::Result<(Server, DeviceHandle)> {
    let listener = TcpListener::bind(addr).await?;
    let local_addr = listener.local_addr()?;
    let (tx, rx) = mpsc::channel(JOB_QUEUE);
    Ok((
        Server {
            listener,
            local_addr,
            device,
            jobs: rx,
        },
        DeviceHandle { jobs: tx },
    ))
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
    /// It waits until [`Server::run`] is being polled: called before the
    /// server runs (or from the task that is to run it, before it does), it
    /// waits for good.
    pub async fn with<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Device) -> R + Send + 'static,
    ) -> Option<R> {
        let (tx, rx) = oneshot::channel();
        let job: Job = Box::new(move |device| {
            // The caller may have stopped waiting; the work is done anyway.
            let _ = tx.send(f(device));
        });
        self.jobs.send(job).await.ok()?;
        rx.await.ok()
    }
}

/// One controller's connection and its session on the device.
struct Connection {
    session: SessionId,
    stream: TcpStream,
    /// One batch taken from the device; `out[sent..]` is still to write.
    out: Vec<u8>,
    sent: usize,
    open: bool,
}

impl Connection {
    /// Writes what is pending, taking the device's next batch once the last
    /// one is written; notices a session the device closed.
    fn flush(&mut self, device: &mut Device) {
        if !self.open {
            return;
        }
        if !device.is_open(self.session) {
            self.open = false;
            return;
        }
        if self.sent == self.out.len() {
            self.out.clear();
            self.sent = 0;
            // Taking the batch announces pending member changes first,
            // which can close this session (or another).
            device.transmit(self.session, &mut self.out);
            if !device.is_open(self.session) {
                self.open = false;
                return;
            }
        }
        while self.sent < self.out.len() {
            match self.stream.try_write(&self.out[self.sent..]) {
                Ok(0) => return self.close(device),
                Ok(n) => self.sent += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return self.close(device),
            }
        }
    }

    /// Reads once, up to `buf.len()` bytes, into the device.
    fn read(&mut self, device: &mut Device, buf: &mut [u8], now: u64) {
        if !self.open {
            return;
        }
        match self.stream.try_read(buf) {
            Ok(0) => self.close(device),
            Ok(n) => device.receive(self.session, buf.get(..n).unwrap_or_default(), now),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => self.close(device),
        }
    }

    /// The peer is gone: ends the session. The socket closes when the
    /// connection is dropped.
    fn close(&mut self, device: &mut Device) {
        device.disconnect(self.session);
        self.open = false;
    }
}

/// What woke the server.
enum Wake {
    Accepted(TcpStream),
    AcceptFailed(io::Error),
    /// The pause after an accept error is over.
    AcceptResumed,
    Job(Job),
    JobsEnded,
    Timeout,
    Readable(usize),
    Writable,
}

/// Every source that is ready, or `Pending` with a waker registered on
/// each of them. While `accept_pause` is given, the listener is left alone
/// and the pause is polled instead.
fn poll_wakes(
    cx: &mut Context<'_>,
    listener: &TcpListener,
    accept_pause: Option<Pin<&mut Sleep>>,
    jobs: Option<&mut mpsc::Receiver<Job>>,
    timer: Option<Pin<&mut Sleep>>,
    connections: &[Connection],
) -> Poll<Vec<Wake>> {
    let mut wakes = Vec::new();
    if let Some(pause) = accept_pause {
        if pause.poll(cx).is_ready() {
            wakes.push(Wake::AcceptResumed);
        }
    } else {
        match listener.poll_accept(cx) {
            Poll::Ready(Ok((stream, _))) => wakes.push(Wake::Accepted(stream)),
            Poll::Ready(Err(e)) => wakes.push(Wake::AcceptFailed(e)),
            Poll::Pending => {}
        }
    }
    if let Some(jobs) = jobs {
        // Every job already queued, up to the bound: the output is taken
        // only after them.
        for _ in 0..JOBS_PER_TURN {
            match jobs.poll_recv(cx) {
                Poll::Ready(Some(job)) => wakes.push(Wake::Job(job)),
                Poll::Ready(None) => {
                    wakes.push(Wake::JobsEnded);
                    break;
                }
                Poll::Pending => break,
            }
        }
    }
    if let Some(timer) = timer {
        if timer.poll(cx).is_ready() {
            wakes.push(Wake::Timeout);
        }
    }
    for (i, c) in connections.iter().enumerate() {
        // An error shows as ready; the read that follows meets it.
        if c.stream.poll_read_ready(cx).is_ready() {
            wakes.push(Wake::Readable(i));
        }
        if c.sent < c.out.len() && c.stream.poll_write_ready(cx).is_ready() {
            wakes.push(Wake::Writable);
        }
    }
    if wakes.is_empty() {
        Poll::Pending
    } else {
        Poll::Ready(wakes)
    }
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
    /// stop accepting for [`ACCEPT_PAUSE`], serving the open connections
    /// meanwhile, then try again.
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

impl Server {
    /// The address the server listens on (with the port chosen when the
    /// address gave port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Serves the device until the listener itself is unusable (an accept
    /// error of kind `InvalidInput` or `Unsupported`, which is returned).
    /// An accept error about one incoming connection (aborted, reset,
    /// refused, interrupted) is skipped; any other (running out of file
    /// descriptors or memory, say) stops accepting for 100 ms, the open
    /// connections still served, and is not reported. Each connection gets a
    /// session (`TCP_NODELAY` on); a connection past
    /// `Limits::max_sessions` is closed at once. The socket is closed when
    /// the device closes the session, and the session when the peer closes
    /// the socket. Keep-alives and session time-outs are handled when due,
    /// with or without traffic; the device's clock counts milliseconds from
    /// the start of `run`.
    pub async fn run(self) -> io::Result<()> {
        let Server {
            listener,
            mut device,
            jobs,
            ..
        } = self;
        let mut jobs = Some(jobs);
        let start = Instant::now();
        let mut connections: Vec<Connection> = Vec::new();
        let mut buf = vec![0u8; READ_CHUNK];
        let mut timer = Box::pin(sleep_until(start));
        let mut accept_pause = Box::pin(sleep_until(start));
        let mut accept_paused = false;
        loop {
            for c in &mut connections {
                c.flush(&mut device);
            }
            // A flush can close a session flushed before it in this pass.
            connections.retain(|c| c.open && device.is_open(c.session));

            let deadline = device
                .next_timeout()
                .and_then(|ms| start.checked_add(Duration::from_millis(ms)));
            if let Some(deadline) = deadline {
                timer.as_mut().reset(deadline);
            }
            let wakes = poll_fn(|cx| {
                poll_wakes(
                    cx,
                    &listener,
                    accept_paused.then_some(accept_pause.as_mut()),
                    jobs.as_mut(),
                    deadline.map(|_| timer.as_mut()),
                    &connections,
                )
            })
            .await;

            let now = millis_since(start);
            for wake in wakes {
                match wake {
                    Wake::Accepted(stream) => {
                        // Without it the session still works, only slower.
                        let _ = stream.set_nodelay(true);
                        // Past the session limit the stream is dropped:
                        // closed at once.
                        // An evicted session's stream is dropped by the
                        // loop's `retain`, as for any closed session.
                        if let Some(session) = device.connect(now).map(|a| a.session) {
                            connections.push(Connection {
                                session,
                                stream,
                                out: Vec::new(),
                                sent: 0,
                                open: true,
                            });
                        }
                    }
                    Wake::AcceptFailed(e) => match accept_error(&e) {
                        AcceptError::Skip => {}
                        AcceptError::Fatal => return Err(e),
                        AcceptError::Pause => {
                            accept_pause.as_mut().reset(Instant::now() + ACCEPT_PAUSE);
                            accept_paused = true;
                        }
                    },
                    Wake::AcceptResumed => accept_paused = false,
                    Wake::Job(job) => job(&mut device),
                    // Every handle is gone; the device is served on.
                    Wake::JobsEnded => jobs = None,
                    Wake::Timeout => device.handle_timeout(now),
                    Wake::Readable(i) => {
                        if let Some(c) = connections.get_mut(i) {
                            c.read(&mut device, &mut buf, now);
                        }
                    }
                    // The flush at the top of the loop writes.
                    Wake::Writable => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
