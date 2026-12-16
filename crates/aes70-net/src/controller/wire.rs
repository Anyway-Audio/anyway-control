// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The one place the connection's task touches the transport. It has one
//! variant on purpose: it is where a datagram link would go, and nothing
//! outside this file matches on it.

use crate::bad_data::BadData;
use aes70_controller::{CloseReason, Connection};
use core::future::poll_fn;
use core::pin::Pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Bytes read from the stream at a time.
const READ_CHUNK: usize = 64 * 1024;

/// How long a stream may take to shut down, once the connection is
/// closed, before it is dropped anyway.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Streams being shut down at once, at most, in the whole process: past
/// it a stream is dropped without a shutdown, so connections that close
/// faster than their streams shut down cannot pile up tasks without
/// bound (as the device server's closing list is bounded).
///
/// The count is one static, shared by every tokio runtime in the
/// process, not one per runtime. A seat is given back when its task ends
/// (shutdown done, failed or out of its 5 s) or is dropped with its
/// runtime: a runtime that is parked, not being driven, holds the seats
/// of its shutdown tasks until it runs them or is dropped, and its 5 s do
/// not run out meanwhile (they are measured by its own timer).
///
/// PROVISIONAL: listed in `aes70_net::PROVISIONAL`.
const MAX_SHUTTING_DOWN: usize = 256;

/// Shutdown tasks running now.
static SHUTTING_DOWN: AtomicUsize = AtomicUsize::new(0);

/// One place among the [`MAX_SHUTTING_DOWN`], given back when dropped
/// (the task ended, or was dropped with its runtime).
struct ShutdownSeat;

impl ShutdownSeat {
    fn take() -> Option<ShutdownSeat> {
        if SHUTTING_DOWN.fetch_add(1, Ordering::AcqRel) < MAX_SHUTTING_DOWN {
            Some(ShutdownSeat)
        } else {
            SHUTTING_DOWN.fetch_sub(1, Ordering::AcqRel);
            None
        }
    }
}

impl Drop for ShutdownSeat {
    fn drop(&mut self) {
        SHUTTING_DOWN.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A connected byte stream the task can run a connection over.
pub(crate) trait ByteStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> ByteStream for S {}

/// The transport of one connection.
pub(crate) enum Wire {
    /// A connected byte stream (TCP, TLS, a pipe, a WebSocket shim).
    Stream(Stream),
}

/// A byte stream, with the batch being written to it and the read buffer.
pub(crate) struct Stream {
    stream: Box<dyn ByteStream>,
    /// Raised when the connection closes for a malformed PDU, for a
    /// WebSocket to close with 1007.
    bad_data: Option<BadData>,
    /// One batch taken from the connection; `out[sent..]` is still to write.
    out: Vec<u8>,
    sent: usize,
    /// The batch is written and `poll_flush` has not yet finished.
    flushing: bool,
    /// Non-empty batches taken from the connection so far.
    batches: u64,
    /// The stream failed (an I/O error, or a write of 0 bytes): it is
    /// dropped without being shut down.
    failed: bool,
    /// `Interrupted` results in a row, with no byte read or written.
    interrupted: u32,
    buf: Vec<u8>,
}

impl Wire {
    /// A WebSocket as the wire: a connection that closes for a malformed
    /// PDU closes it with 1007.
    #[cfg(feature = "websocket")]
    pub(crate) fn ws<S>(ws: crate::ws::WsStream<S>) -> Wire
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let bad_data = Some(ws.bad_data());
        match Wire::stream(ws) {
            Wire::Stream(stream) => Wire::Stream(Stream { bad_data, ..stream }),
        }
    }

    /// A connected byte stream as the wire.
    pub(crate) fn stream<S>(stream: S) -> Wire
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Wire::Stream(Stream {
            stream: Box::new(stream),
            bad_data: None,
            out: Vec::new(),
            sent: 0,
            flushing: false,
            batches: 0,
            failed: false,
            interrupted: 0,
            buf: vec![0u8; READ_CHUNK],
        })
    }

    /// Reads what is ready into the connection, once, at `now`.
    /// `Ready(Ok)` when bytes were read; `Ready(Err)` on end-of-file or
    /// an I/O error; `Pending` (with the waker registered) when the stream
    /// has nothing. `Interrupted` is tried again on a later poll, the task
    /// woken so that it comes, never at once: a stream interrupted for ever
    /// cannot hold the task inside one poll. Past [`MAX_INTERRUPTED`] in a
    /// row with no byte read or written, the stream is taken as failed
    /// (`Ready(Err)`), so that it cannot keep the task busy for good.
    pub(crate) fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        conn: &mut Connection,
        now: u64,
    ) -> Poll<io::Result<()>> {
        match self {
            Wire::Stream(s) => s.poll_recv(cx, conn, now),
        }
    }

    /// Writes what the connection has to send, then flushes, taking its
    /// next batch once the last one is written and flushed. `Ready(Ok)`
    /// once everything is written and flushed and the connection has
    /// nothing more; `Pending` (with the waker registered) while the stream
    /// takes no more; `Ready(Err)` when it failed. `Interrupted` as for
    /// [`Wire::poll_recv`].
    pub(crate) fn poll_send(
        &mut self,
        cx: &mut Context<'_>,
        conn: &mut Connection,
    ) -> Poll<io::Result<()>> {
        match self {
            Wire::Stream(s) => s.poll_send(cx, conn),
        }
    }

    /// Whether bytes taken from the connection are still to be written or
    /// flushed.
    pub(crate) fn sending(&self) -> bool {
        match self {
            Wire::Stream(s) => s.sent < s.out.len() || s.flushing,
        }
    }

    /// Non-empty batches taken from the connection so far.
    pub(crate) fn batches(&self) -> u64 {
        match self {
            Wire::Stream(s) => s.batches,
        }
    }

    /// The connection is closed: a stream that has not failed is shut down
    /// (so that a TLS stream, say, can send its close) in a task of its own,
    /// given up to 5 s, then dropped; a failed one is dropped at once, and
    /// so is one closed while 256 others are being shut down.
    pub(crate) fn close(self, reason: &CloseReason) {
        match self {
            Wire::Stream(s) => {
                if s.failed {
                    return;
                }
                if let (CloseReason::BadPdu(_), Some(bad_data)) = (reason, &s.bad_data) {
                    bad_data.raise();
                }
                let Some(seat) = ShutdownSeat::take() else {
                    return;
                };
                let mut stream = s.stream;
                tokio::spawn(async move {
                    let _seat = seat;
                    let mut interrupted = 0u32;
                    let shutdown = poll_fn(|cx| match Pin::new(&mut stream).poll_shutdown(cx) {
                        Poll::Ready(Err(e))
                            if e.kind() == io::ErrorKind::Interrupted
                                && interrupted < MAX_INTERRUPTED =>
                        {
                            interrupted += 1;
                            cx.waker().wake_by_ref();
                            Poll::Pending
                        }
                        other => other,
                    });
                    // Done, failed or out of time: dropped either way.
                    let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, shutdown).await;
                });
            }
        }
    }
}

impl Stream {
    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        conn: &mut Connection,
        now: u64,
    ) -> Poll<io::Result<()>> {
        let mut read = ReadBuf::new(&mut self.buf);
        match Pin::new(&mut self.stream).poll_read(cx, &mut read) {
            Poll::Ready(Ok(())) => {
                self.interrupted = 0;
                let bytes = read.filled();
                if bytes.is_empty() {
                    // The peer ended its side: ours is shut down in turn.
                    return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                }
                conn.receive(bytes, now);
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {
                self.interrupted(cx, e)
            }
            Poll::Ready(Err(e)) => {
                self.failed = true;
                Poll::Ready(Err(e))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_send(&mut self, cx: &mut Context<'_>, conn: &mut Connection) -> Poll<io::Result<()>> {
        loop {
            if self.sent < self.out.len() {
                let rest = self.out.get(self.sent..).unwrap_or_default();
                match Pin::new(&mut self.stream).poll_write(cx, rest) {
                    Poll::Ready(Ok(0)) => {
                        self.failed = true;
                        return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                    }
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
                        return self.interrupted(cx, e)
                    }
                    Poll::Ready(Err(e)) => {
                        self.failed = true;
                        return Poll::Ready(Err(e));
                    }
                    Poll::Pending => return Poll::Pending,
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
                        return self.interrupted(cx, e)
                    }
                    Poll::Ready(Err(e)) => {
                        self.failed = true;
                        return Poll::Ready(Err(e));
                    }
                    Poll::Pending => return Poll::Pending,
                }
                continue;
            }
            self.out = conn.transmit();
            self.sent = 0;
            if self.out.is_empty() {
                return Poll::Ready(Ok(()));
            }
            self.batches = self.batches.wrapping_add(1);
        }
    }
}

impl Stream {
    /// An `Interrupted` error `e` from the stream: tried again on a later
    /// poll, as if the stream were not ready, with the task woken so that
    /// it comes; past [`MAX_INTERRUPTED`] in a row, the stream has failed
    /// with `e`.
    fn interrupted<T>(&mut self, cx: &mut Context<'_>, e: io::Error) -> Poll<io::Result<T>> {
        self.interrupted = self.interrupted.saturating_add(1);
        if self.interrupted > MAX_INTERRUPTED {
            self.failed = true;
            return Poll::Ready(Err(e));
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// `Interrupted` results in a row, with no byte read or written (or in
/// one shutdown), after which a stream is taken as failed (or its
/// shutdown as over): retrying it at once for ever would keep the task
/// busy for good.
const MAX_INTERRUPTED: u32 = 1024;
