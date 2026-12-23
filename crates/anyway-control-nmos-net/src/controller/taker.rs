// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The task that carries out a Take.

use std::sync::Arc;
use std::time::Duration;

use anyway_control_nmos::controller::connect::{
    AsHeld, Call, CallId, Now, Reply, Shown, Side, Target,
};
use anyway_control_nmos::controller::link::PeerFilter;
use anyway_control_nmos::controller::mirror::Failure;
use anyway_control_nmos::controller::take::Take;
use anyway_control_nmos::Uuid;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::reader::Reader;
use super::transport::{http, Calls, HttpCall, HttpEnd, Transport};

/// How often all that is still to be sent is compared with what is held
/// now, for a change to end as soon as that is known. What must hold when a
/// request goes out is compared right before it, whatever this is.
const COMPARE_EVERY: Duration = Duration::from_millis(250);

/// What a [`Reader`] holds now, for a Take. Each look-up locks its list for
/// a moment.
#[derive(Clone)]
pub struct Live {
    /// Who holds it.
    pub reader: Reader,
    /// The addresses that may be called.
    pub peers: Arc<dyn PeerFilter + Send + Sync>,
}

impl Live {
    fn look<T>(&self, look: impl FnOnce(&AsHeld<'_>) -> T) -> T {
        self.reader.with(|held| {
            look(&AsHeld {
                held,
                peers: &*self.peers,
            })
        })
    }
}

impl Now for Live {
    fn sender(&self, id: Uuid) -> Option<Shown> {
        self.look(|held| held.sender(id))
    }

    fn target(&self, side: Side, id: Uuid) -> Option<Target> {
        self.look(|held| held.target(side, id))
    }
}

/// Carries out a Take until every change has its outcome, and gives it
/// back: its report, and what an undo needs.
///
/// `start`: the moment that is zero on the clock of the Take's
/// [`When::At`](anyway_control_nmos::controller::connect::When::At) `due`.
/// `is`: what is held now ([`Live`]); a change is compared with it right
/// before it is sent, so that a Sender or a Receiver that is another by
/// then stops it.
/// `progress` sees the Take after each step.
///
/// Dropping the future stops it where it is: no call is begun after that,
/// and those that are out are dropped too. **What was sent stays sent**, and
/// what an undo needs is lost with the Take: a program that wants to stop
/// lets it end, and undoes.
pub async fn carry_out(
    net: Arc<dyn Transport>,
    mut take: Take,
    start: Instant,
    is: impl Now,
    mut progress: impl FnMut(&Take),
) -> Take {
    let mut calls: Calls<Reply> = Calls::default();
    let (to_us, mut heard) = mpsc::unbounded_channel::<CallId>();
    let mut compared = start.elapsed();
    loop {
        if start.elapsed() >= compared + COMPARE_EVERY {
            take.compare(&is);
            compared = start.elapsed();
        }
        while let Some(call) = take.poll_compared(start.elapsed(), &is) {
            let (net, to_us) = (Arc::clone(&net), to_us.clone());
            calls.spawn(call.id, async move {
                let Call {
                    id,
                    addr,
                    method,
                    target,
                    body,
                    limit,
                    timeout,
                } = call;
                let call = HttpCall {
                    addr,
                    method,
                    target,
                    body,
                    limit,
                    timeout,
                };
                let late = timeout + Duration::from_secs(1);
                let told = Arc::new(move || {
                    let _ = to_us.send(id);
                });
                let end = tokio::time::timeout(late, http(&*net, call, told))
                    .await
                    .unwrap_or(HttpEnd::Failed(Failure::Timeout));
                reply(end)
            });
        }
        progress(&take);
        if take.is_done() {
            return take;
        }
        let wake = take.wake_at(start.elapsed());
        let sleep = async {
            match wake {
                Some(at) => tokio::time::sleep_until(start + at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some((id, ended)) = calls.next() => {
                let reply = ended.unwrap_or(Reply::Failed(Failure::Unreadable));
                take.answer(start.elapsed(), id, reply);
            }
            Some(id) = heard.recv() => take.heard(start.elapsed(), id),
            () = sleep => {}
        }
    }
}

fn reply(end: HttpEnd) -> Reply {
    match end {
        HttpEnd::Answer(head, body) => Reply::Answer {
            status: head.status,
            body,
        },
        HttpEnd::TooLarge(_) => Reply::Failed(Failure::TooLarge),
        HttpEnd::Failed(failure) => Reply::Failed(failure),
    }
}
