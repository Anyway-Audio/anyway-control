// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The task: connecting, riding each connection with the mirror, waiting
//! between attempts.

use super::{Inner, MirrorOptions, Shared};
use crate::mirror::MirrorState;
use crate::tcp::{runner, Rider};
use crate::{CloseReason, Connection, Error, Event};
use core::future::{poll_fn, Future};
use core::pin::pin;
use core::task::{Context, Poll};
use core::time::Duration;
use std::io;
use std::string::String;
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

/// The mirror on one connection.
struct MirrorRider<'a> {
    shared: &'a Shared,
    rings: &'a mut mpsc::Receiver<()>,
    started: bool,
    reached_live: bool,
    /// Every handle is gone.
    gone: bool,
}

impl MirrorRider<'_> {
    fn note(&mut self, inner: &mut Inner) {
        if inner.mirror.state() == MirrorState::Live {
            self.reached_live = true;
            inner.failed_attempts = 0;
        }
    }
}

impl Rider for MirrorRider<'_> {
    fn turn(&mut self, conn: &mut Connection, now: u64) {
        {
            let mut inner = self.shared.lock();
            if !core::mem::replace(&mut self.started, true) {
                inner.mirror.start(conn, now);
            }
            inner.hand_over(conn, now);
            inner.mirror.turn(conn, now);
            self.note(&mut inner);
        }
        self.shared.tell(false);
    }

    fn event(&mut self, conn: &mut Connection, event: &Event, now: u64) -> bool {
        let mut inner = self.shared.lock();
        let mine = inner.mirror.handle(conn, event, now);
        self.note(&mut inner);
        mine
    }

    fn poll_wake(&mut self, cx: &mut Context<'_>) -> Poll<bool> {
        match self.rings.poll_recv(cx) {
            Poll::Ready(Some(())) => Poll::Ready(true),
            Poll::Ready(None) => {
                self.gone = true;
                Poll::Ready(false)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// `fut`'s output, or `None` once every handle is gone (rings meanwhile
/// are dropped: the next connection hands everything over anyway).
async fn unless_gone<F: Future>(rings: &mut mpsc::Receiver<()>, fut: F) -> Option<F::Output> {
    let mut fut = pin!(fut);
    poll_fn(|cx| {
        if let Poll::Ready(out) = fut.as_mut().poll(cx) {
            return Poll::Ready(Some(out));
        }
        loop {
            match rings.poll_recv(cx) {
                Poll::Ready(Some(())) => {}
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    })
    .await
}

/// The task: connects, rides the connection, waits, again.
pub(super) async fn supervise<C, F>(
    shared: Arc<Shared>,
    mut rings: mpsc::Receiver<()>,
    addr: String,
    options: MirrorOptions,
    connect: C,
) where
    C: Fn(String) -> F,
    F: Future<Output = io::Result<TcpStream>>,
{
    let _ended = Ended(Arc::clone(&shared));
    let first = options.first_retry_ms.max(1);
    let connect_timeout = Duration::from_millis(options.connect_timeout_ms.max(1));
    let mut delay = first;
    loop {
        let attempt = tokio::time::timeout(connect_timeout, connect(addr.clone()));
        let Some(attempt) = unless_gone(&mut rings, attempt).await else {
            return;
        };
        match attempt {
            Ok(Ok(stream)) => {
                // Without it the connection still works, only slower.
                let _ = stream.set_nodelay(true);
                let (client, runner) = runner(options.limits.clone());
                shared.lock().client = Some(client);
                let mut rider = MirrorRider {
                    shared: &shared,
                    rings: &mut rings,
                    started: false,
                    reached_live: false,
                    gone: false,
                };
                let reason = runner.run(stream, Some(&mut rider as &mut dyn Rider)).await;
                let (reached_live, gone) = (rider.reached_live, rider.gone);
                lost(&shared, reason, !reached_live && !gone);
                if gone {
                    return;
                }
                if reached_live {
                    delay = first;
                }
            }
            // Refused, or no answer in time.
            Ok(Err(_)) | Err(_) => {
                {
                    let mut inner = shared.lock();
                    inner.failed_attempts = inner.failed_attempts.saturating_add(1);
                }
                shared.tell(true);
            }
        }
        if !options.reconnect {
            return;
        }
        let wait = tokio::time::sleep(Duration::from_millis(delay));
        if unless_gone(&mut rings, wait).await.is_none() {
            return;
        }
        delay = delay.saturating_mul(2).min(options.max_retry_ms.max(first));
    }
}

/// The connection is gone, for `reason`: the copy is `Lost` (if it was
/// not already) and the writes still queued fail; `failed` when it never
/// reached `Live`.
fn lost(shared: &Shared, reason: CloseReason, failed: bool) {
    {
        let mut inner = shared.lock();
        inner.client = None;
        inner.mirror.connection_lost_with(reason.clone());
        inner.last_loss = Some(reason.clone());
        for (ono, id, _, _) in inner.take_writes() {
            let error = Error::Closed(reason.clone());
            inner.mirror.write_refused(ono, id, error);
        }
        if failed {
            inner.failed_attempts = inner.failed_attempts.saturating_add(1);
        }
    }
    shared.tell(failed);
}

/// Dropped when the task ends, however it ends: the copy is `Lost` and
/// there is no client. (After a loss, or with every handle gone, it
/// changes nothing anyone sees.)
struct Ended(Arc<Shared>);

impl Drop for Ended {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.client = None;
        inner.mirror.connection_lost();
        drop(inner);
        self.0.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::super::start;
    use super::*;
    use crate::mirror::Mirror;
    use std::vec::Vec;
    use tokio::sync::Notify;
    use tokio::time::Instant;

    /// Each attempt ends at the connect timeout, counted as failed, and
    /// wakes; the waits between are the retry delays.
    #[tokio::test(start_paused = true)]
    async fn each_attempt_is_bounded_by_the_connect_timeout() {
        let options = MirrorOptions {
            connect_timeout_ms: 100,
            first_retry_ms: 10,
            max_retry_ms: 10,
            ..MirrorOptions::default()
        };
        let started = Instant::now();
        let handle = start(String::from("never"), options, |_| {
            core::future::pending::<io::Result<TcpStream>>()
        });
        let woken = Arc::new(Notify::new());
        let w = Arc::clone(&woken);
        handle.set_waker(move || w.notify_one());
        let mut ends = Vec::new();
        while ends.len() < 3 {
            woken.notified().await;
            ends.push((handle.failed_attempts(), started.elapsed().as_millis()));
        }
        assert_eq!(ends, [(1, 100), (2, 210), (3, 320)]);
        assert_eq!(handle.read(Mirror::state), MirrorState::Connecting);
    }
}
