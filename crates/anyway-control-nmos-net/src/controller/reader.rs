// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The task that reads registries and Nodes.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyway_control_nmos::controller::mirror::{
    Call, Closed, Config, Failure, HttpAnswer, Outcome, SocketId,
};
use anyway_control_nmos::controller::sources::{Found, Limits, Sources};
use anyway_control_nmos::controller::Kind;
use anyway_control_nmos::Uuid;
use tokio::sync::{mpsc, watch, Notify};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::Instant;

use super::transport::{http, Calls, HttpCall, HttpEnd, Transport};

/// The one list of what registries and Nodes hold, kept current by a task
/// for as long as this lives. Cheap to clone; the task ends, and closes
/// its connections, when the last clone is dropped.
#[derive(Clone)]
pub struct Reader(Arc<Handle>);

struct Handle {
    shared: Arc<Shared>,
    changed: watch::Receiver<u64>,
    task: AbortHandle,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Shared {
    sources: Mutex<Sources>,
    start: Instant,
    /// Something was set from outside: the task looks again.
    set: Notify,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Sources> {
        // A panic of somebody who held it leaves whole resources: the
        // machine has no half-made state between its calls.
        self.sources.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> Duration {
        self.start.elapsed()
    }
}

impl Reader {
    /// Starts the task on the current tokio runtime, with no source yet.
    /// `seed`: any number, to spread the waits of many programs.
    pub fn start(net: Arc<dyn Transport>, config: Config, limits: Limits, seed: u64) -> Reader {
        let shared = Arc::new(Shared {
            sources: Mutex::new(Sources::new(config, limits, seed)),
            start: Instant::now(),
            set: Notify::new(),
        });
        let (tell, changed) = watch::channel(0);
        let task = tokio::spawn(run(net, Arc::clone(&shared), tell)).abort_handle();
        Reader(Arc::new(Handle {
            shared,
            changed,
            task,
        }))
    }

    /// The registries there are now ([`Sources::set_registries`]).
    pub fn set_registries(&self, found: &[Found]) {
        let shared = &self.0.shared;
        shared.lock().set_registries(shared.now(), found);
        shared.set.notify_one();
    }

    /// The Nodes that announce themselves ([`Sources::set_nodes`]).
    pub fn set_nodes(&self, found: &[SocketAddr]) {
        let shared = &self.0.shared;
        shared.lock().set_nodes(shared.now(), found);
        shared.set.notify_one();
    }

    /// Whether Nodes are to be read themselves now
    /// ([`Sources::wants_nodes`]).
    pub fn wants_nodes(&self) -> bool {
        let now = self.0.shared.now();
        self.with(|s| s.wants_nodes(now))
    }

    /// What this program uses itself ([`Sources::set_pinned`]).
    pub fn set_pinned(&self, pinned: &[(Kind, Uuid)]) {
        self.0.shared.lock().set_pinned(pinned);
        self.0.shared.set.notify_one();
    }

    /// Looks at the list. It is locked meanwhile, and the reading waits:
    /// `look` copies out what it needs and returns.
    pub fn with<T>(&self, look: impl FnOnce(&Sources) -> T) -> T {
        look(&self.0.shared.lock())
    }

    /// How old what is read may be, by the oldest of its sources
    /// (`Duration::MAX`: one was never read whole), for the `list_age` of a
    /// Take; `None` when nothing is read.
    pub fn age(&self) -> Option<Duration> {
        let now = self.0.shared.now();
        self.with(|s| {
            let ages = s.mirrors().map(|m| m.as_of(now).age(now));
            ages.map(|age| age.unwrap_or(Duration::MAX)).max()
        })
    }

    /// The changes since this was last called
    /// ([`Sources::take_events`]). For one caller: another's would miss
    /// them.
    pub fn take_events(&self) -> anyway_control_nmos::controller::mirror::Events {
        self.0.shared.lock().take_events()
    }

    /// Changes its number whenever the list may have changed.
    pub fn changed(&self) -> watch::Receiver<u64> {
        self.0.changed.clone()
    }
}

enum Told {
    Opened,
    Text(String),
    Closed(Closed),
}

async fn run(net: Arc<dyn Transport>, shared: Arc<Shared>, tell: watch::Sender<u64>) {
    let mut calls: Calls<Outcome> = Calls::default();
    let mut sockets: JoinSet<()> = JoinSet::new();
    let mut open: HashMap<SocketId, AbortHandle> = HashMap::new();
    let mut ids: HashMap<tokio::task::Id, SocketId> = HashMap::new();
    // One message waits at a time: a socket reads its next one when this
    // one has been taken in.
    let (to_us, mut told) = mpsc::channel::<(SocketId, Told)>(1);
    loop {
        let mut due = Vec::new();
        let wake = {
            let mut sources = shared.lock();
            let now = shared.now();
            while let Some(call) = sources.poll(now) {
                let addr = match &call {
                    Call::Http { id, .. } => sources.addr_of(*id),
                    _ => None,
                };
                due.push((call, addr));
            }
            sources.wake_at(shared.now())
        };
        for (call, addr) in due {
            match call {
                Call::Http {
                    id,
                    method,
                    target,
                    body,
                    limit,
                    timeout,
                } => {
                    let Some(addr) = addr else { continue };
                    let call = HttpCall {
                        addr,
                        method,
                        target,
                        body,
                        limit,
                        timeout,
                    };
                    let net = Arc::clone(&net);
                    calls.spawn(id, async move {
                        // The transport keeps the call's time; this is
                        // for one that does not.
                        let late = timeout + Duration::from_secs(1);
                        let end = http(&*net, call, Arc::new(|| ()));
                        let end = tokio::time::timeout(late, end)
                            .await
                            .unwrap_or(HttpEnd::Failed(Failure::Timeout));
                        outcome(end)
                    });
                }
                Call::Open {
                    socket,
                    addr,
                    target,
                    first_message_limit,
                    message_limit,
                    timeout,
                } => {
                    let opening = net.open(addr, target, timeout);
                    let to_us = to_us.clone();
                    let task = sockets.spawn(async move {
                        let late = timeout + Duration::from_secs(1);
                        let opened = tokio::time::timeout(late, opening).await;
                        let Ok(Some(mut s)) = opened else {
                            let _ = to_us.send((socket, Told::Closed(Closed::Other))).await;
                            return;
                        };
                        if to_us.send((socket, Told::Opened)).await.is_err() {
                            return;
                        }
                        let mut limit = first_message_limit;
                        loop {
                            let told = match s.next(limit).await {
                                Ok(text) => Told::Text(text),
                                Err(why) => Told::Closed(why),
                            };
                            limit = message_limit;
                            let over = matches!(told, Told::Closed(_));
                            if to_us.send((socket, told)).await.is_err() || over {
                                return;
                            }
                        }
                    });
                    ids.insert(task.id(), socket);
                    open.insert(socket, task);
                }
                Call::Close { socket } => {
                    if let Some(task) = open.remove(&socket) {
                        task.abort();
                    }
                }
            }
        }
        let sleep = async {
            match wake {
                Some(at) => tokio::time::sleep_until(shared.start + at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some((id, ended)) = calls.next() => {
                let outcome = ended.unwrap_or(Outcome::Failed(Failure::Unreadable));
                shared.lock().answer(shared.now(), id, outcome);
            }
            Some(ended) = sockets.join_next_with_id(), if !sockets.is_empty() => {
                let (task, panicked) = match ended {
                    Ok((task, ())) => (task, false),
                    Err(e) => (e.id(), e.is_panic()),
                };
                // One that ends says why. One that panicked could not, and
                // its registry would be live for ever.
                if let Some(socket) = ids.remove(&task).filter(|_| panicked) {
                    if open.remove(&socket).is_some() {
                        shared.lock().closed(shared.now(), socket, Closed::Other);
                    }
                }
            }
            Some((socket, what)) = told.recv() => {
                let mut sources = shared.lock();
                let now = shared.now();
                match what {
                    Told::Opened => sources.opened(now, socket),
                    Told::Text(text) => sources.grain(now, socket, &text),
                    Told::Closed(why) => {
                        sources.closed(now, socket, why);
                        open.remove(&socket);
                    }
                }
            }
            () = shared.set.notified() => {}
            () = sleep => {}
        }
        tell.send_modify(|n| *n = n.wrapping_add(1));
    }
}

fn outcome(end: HttpEnd) -> Outcome {
    match end {
        HttpEnd::Answer(head, body) => Outcome::Answer(HttpAnswer {
            status: head.status,
            paging_until: head.paging_until,
            body,
        }),
        HttpEnd::TooLarge(head) => Outcome::TooLarge {
            paging_until: head.paging_until,
        },
        HttpEnd::Failed(failure) => Outcome::Failed(failure),
    }
}
