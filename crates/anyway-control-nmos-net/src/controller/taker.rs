// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The task that carries out a Take.

use std::sync::Arc;
use std::time::Duration;

use anyway_control_nmos::controller::connect::{Call, CallId, Reply, Shown};
use anyway_control_nmos::controller::mirror::Failure;
use anyway_control_nmos::controller::take::Take;
use anyway_control_nmos::Uuid;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::transport::{http, Calls, HttpCall, HttpEnd, Transport};

/// Carries out a Take until every change has its outcome, and gives it
/// back: its report, and what an undo needs.
///
/// `start`: the moment that is zero on the clock of the Take's
/// [`When::At`](anyway_control_nmos::controller::connect::When::At) `due`.
/// `is`: each Sender as it is held now; it is asked again before anything
/// is sent, so that a Sender that has changed meanwhile stops its change.
/// `progress` sees the Take after each step.
///
/// Dropping the future stops it where it is. **What was sent stays sent**:
/// a program that wants to stop lets it end, and undoes.
pub async fn carry_out(
    net: Arc<dyn Transport>,
    mut take: Take,
    start: Instant,
    is: impl Fn(Uuid) -> Option<Shown>,
    mut progress: impl FnMut(&Take),
) -> Take {
    let mut calls: Calls<Reply> = Calls::default();
    let (to_us, mut heard) = mpsc::unbounded_channel::<CallId>();
    loop {
        loop {
            // Again before each call: one of them is the request.
            take.compare(&is);
            let Some(call) = take.poll(start.elapsed()) else {
                break;
            };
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
