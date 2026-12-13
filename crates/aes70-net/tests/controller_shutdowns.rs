// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg(feature = "controller")]

//! Streams of closed connections being shut down are bounded in number.
//! A file of its own: the bound is shared by the whole process, and a test
//! beside it that waits for one shutdown's 5 s would see its stream
//! dropped early.

use aes70_controller::{CloseReason, Limits};
use aes70_net::controller::connect_stream;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::timeout;

/// A stream at its end (a read gives 0 bytes, so the connection closes at
/// once, the stream not failed) that takes every write, whose
/// `poll_shutdown` never ends, and that counts itself while it lives.
struct Stuck(Arc<AtomicUsize>);

impl Stuck {
    fn new(alive: &Arc<AtomicUsize>) -> Stuck {
        alive.fetch_add(1, Ordering::SeqCst);
        Stuck(Arc::clone(alive))
    }
}

impl Drop for Stuck {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AsyncRead for Stuck {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Stuck {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Pending
    }
}

/// Connections that close faster than their streams shut down do not pile
/// up shutdowns without bound: past 256 at once, a stream is dropped
/// without one. Real time: well inside the 5 s each shutdown is given.
#[tokio::test]
async fn shutdowns_of_closed_connections_are_bounded() {
    let alive = Arc::new(AtomicUsize::new(0));
    let mut clients = Vec::new();
    for _ in 0..600 {
        clients.push(connect_stream(Stuck::new(&alive), Limits::default()));
    }
    for client in &clients {
        let reason = timeout(Duration::from_secs(2), client.closed())
            .await
            .expect("closed at once");
        assert_eq!(reason, CloseReason::Transport);
    }
    // Every shutdown task has had its first poll.
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Exactly the bound: no more are held, and up to it every stream is
    // given its shutdown (the only streams in this process are ours).
    let held = alive.load(Ordering::SeqCst);
    assert_eq!(held, 256, "streams being shut down at once");
}
