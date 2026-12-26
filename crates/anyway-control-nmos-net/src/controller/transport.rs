// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! What the controller's tasks ask of the network.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyway_control_nmos::controller::link::At;
use anyway_control_nmos::controller::mirror::{CallId, Closed, Failure};
use tokio::task::JoinSet;

/// A future that a [`Transport`] gives.
pub type Later<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Told when the first byte of an answer is there, or the connection
/// stands.
pub type Heard = Arc<dyn Fn() + Send + Sync>;

/// One HTTP request, to an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpCall {
    /// Where to connect. Never another address: nothing is looked up.
    pub addr: At,
    /// `GET`, `POST`, `PATCH`.
    pub method: &'static str,
    /// Path and query.
    pub target: String,
    /// A JSON body.
    pub body: Option<Vec<u8>>,
    /// The most bytes of the answer's body.
    pub limit: usize,
    /// The time for all of it.
    pub timeout: Duration,
}

/// What of an answer's head a caller here acts on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    /// The status.
    pub status: u16,
    /// `X-Paging-Until`.
    pub paging_until: Option<String>,
    /// `Location`.
    pub location: Option<String>,
    /// `Retry-After`: what a busy device (`503`) asks, in seconds.
    pub retry_after: Option<String>,
}

/// How an HTTP call ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpEnd {
    /// An answer.
    Answer(Head, Vec<u8>),
    /// An answer whose body is over the call's limit, unread.
    TooLarge(Head),
    /// None.
    Failed(Failure),
}

/// An open WebSocket, as its text messages.
pub trait Socket: Send {
    /// The next text message, of at most `limit` bytes; a longer one ends
    /// the socket with [`Closed::TooLarge`], unread. Pings are answered
    /// and a peer that has gone silent is found by the implementation.
    /// Dropped half way, the socket is not used again.
    fn next(&mut self, limit: usize) -> Later<'_, Result<String, Closed>>;
}

/// The network. No call follows a redirect, looks a name up or takes
/// longer than its time; an address that this program may not call fails
/// as [`Failure::NoConnection`]. At most one large WebSocket message is
/// read at a time over all sockets: that is the implementation's part
/// too, since only it sees a message begin.
pub trait Transport: Send + Sync + 'static {
    /// Makes one HTTP request.
    fn http(&self, call: HttpCall, heard: Heard) -> Later<'static, HttpEnd>;

    /// Opens a WebSocket within `timeout`.
    fn open(
        &self,
        addr: At,
        target: String,
        timeout: Duration,
    ) -> Later<'static, Option<Box<dyn Socket>>>;
}

/// The calls that are out, each in a task of its own. A task that
/// panicked ends its call too: a call without an end would be waited for
/// for ever.
pub(crate) struct Calls<T> {
    tasks: JoinSet<T>,
    ids: HashMap<tokio::task::Id, CallId>,
}

impl<T> Default for Calls<T> {
    fn default() -> Calls<T> {
        Calls {
            tasks: JoinSet::new(),
            ids: HashMap::new(),
        }
    }
}

impl<T: Send + 'static> Calls<T> {
    pub(crate) fn spawn(&mut self, id: CallId, call: impl Future<Output = T> + Send + 'static) {
        let task = self.tasks.spawn(call);
        self.ids.insert(task.id(), id);
    }

    /// The next call that ends; `None` in place of its end when its task
    /// panicked. Waits for ever when none is out.
    pub(crate) async fn next(&mut self) -> Option<(CallId, Option<T>)> {
        loop {
            let Some(ended) = self.tasks.join_next_with_id().await else {
                return std::future::pending().await;
            };
            let (task, end) = match ended {
                Ok((task, end)) => (task, Some(end)),
                Err(e) => (e.id(), None),
            };
            if let Some(id) = self.ids.remove(&task) {
                return Some((id, end));
            }
        }
    }
}

/// Makes a request, and follows the one redirect that AMWA's APIs know:
/// a server may answer a `GET` for a path with a 301 to the same path
/// with, or without, a slash at its end (IS-04 v1.3 `docs/APIs.md`, "URLs:
/// Approach to Trailing Slashes"). Once, for a `GET`, to the same host and
/// port, with the same query. Any other 3xx is the answer.
pub(crate) async fn http(net: &dyn Transport, call: HttpCall, heard: Heard) -> HttpEnd {
    let from = tokio::time::Instant::now();
    let end = net.http(call.clone(), Arc::clone(&heard)).await;
    let (HttpEnd::Answer(head, _) | HttpEnd::TooLarge(head)) = &end else {
        return end;
    };
    if call.method != "GET" || head.status != 301 {
        return end;
    }
    let Some(target) = head
        .location
        .as_deref()
        .and_then(|to| other_slash(&call, to))
    else {
        return end;
    };
    let call = HttpCall {
        target,
        timeout: call.timeout.saturating_sub(from.elapsed()),
        ..call
    };
    net.http(call, heard).await
}

/// The target of a `Location` that differs from the call's by the slash at
/// the end of its path alone.
fn other_slash(call: &HttpCall, to: &str) -> Option<String> {
    let target = match to.split_once("://") {
        None => to,
        Some((scheme, rest)) => {
            let (host, _) = rest.split_once('/')?;
            let port = match host.parse::<SocketAddr>() {
                Ok(addr) => addr.port(),
                Err(_) => 80,
            };
            let ip = match host.parse::<SocketAddr>() {
                Ok(addr) => addr.ip(),
                Err(_) => host.trim_matches(['[', ']']).parse().ok()?,
            };
            let same = ip == call.addr.ip() && port == call.addr.port();
            (scheme.eq_ignore_ascii_case("http") && same).then_some(&rest[host.len()..])?
        }
    };
    let cut = |t: &str| match t.split_once('?') {
        Some((path, query)) => (path.to_owned(), Some(query.to_owned())),
        None => (t.to_owned(), None),
    };
    let ((path, query), (new, new_query)) = (cut(&call.target), cut(target));
    // (A server may leave the query out of its `Location`: ours stays.)
    if new_query.is_some() && new_query != query {
        return None;
    }
    let other = match path.strip_suffix('/') {
        Some(bare) => bare.to_owned(),
        None => format!("{path}/"),
    };
    (new == other && !new.is_empty()).then(|| match query {
        Some(query) => format!("{new}?{query}"),
        None => new,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Has `/a/` and sends whoever asks for `/a` there, a second later.
    #[derive(Default)]
    struct Slash(Mutex<Vec<(String, Duration)>>);

    impl Transport for Slash {
        fn http(&self, call: HttpCall, _: Heard) -> Later<'static, HttpEnd> {
            let bare = call.target == "/a";
            self.0.lock().unwrap().push((call.target, call.timeout));
            let head = Head {
                status: if bare { 301 } else { 200 },
                location: bare.then(|| "/a/".into()),
                ..Head::default()
            };
            Box::pin(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                HttpEnd::Answer(head, Vec::new())
            })
        }

        fn open(&self, _: At, _: String, _: Duration) -> Later<'static, Option<Box<dyn Socket>>> {
            Box::pin(async { None })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_other_slash_is_asked_for_once_in_the_time_that_is_left() {
        let net = Slash::default();
        let call = HttpCall {
            addr: "192.0.2.1:8010".parse().unwrap(),
            method: "GET",
            target: "/a".into(),
            body: None,
            limit: 0,
            timeout: Duration::from_secs(5),
        };
        let end = http(&net, call, Arc::new(|| {})).await;
        assert!(matches!(end, HttpEnd::Answer(head, _) if head.status == 200));
        let asked = net.0.into_inner().unwrap();
        let secs = Duration::from_secs;
        assert_eq!(asked, [("/a".into(), secs(5)), ("/a/".into(), secs(4))]);
    }

    #[test]
    fn only_the_slash_may_differ() {
        let of = |target: &str, to: &str| {
            let call = HttpCall {
                addr: "192.0.2.1:8010".parse().unwrap(),
                method: "GET",
                target: target.into(),
                body: None,
                limit: 0,
                timeout: Duration::ZERO,
            };
            other_slash(&call, to)
        };
        let yes = |t: &str| Some(t.to_string());
        assert_eq!(of("/a/b", "/a/b/"), yes("/a/b/"));
        assert_eq!(of("/a/b/", "/a/b"), yes("/a/b"));
        assert_eq!(of("/a?x=1", "/a/?x=1"), yes("/a/?x=1"));
        assert_eq!(of("/a?x=1", "/a/"), yes("/a/?x=1"));
        assert_eq!(of("/a", "http://192.0.2.1:8010/a/"), yes("/a/"));
        for (target, to) in [
            ("/a", "/a"),
            ("/a", "/b/"),
            ("/a", "/a//"),
            ("/a", "a/"),
            ("/", ""),
            ("/a?x=1", "/a/?x=2"),
            ("/a", "http://192.0.2.1/a/"),
            ("/a", "http://192.0.2.2:8010/a/"),
            ("/a", "https://192.0.2.1:8010/a/"),
            ("/a", "http://u@192.0.2.1:8010/a/"),
            ("/a", "http://registry.example:8010/a/"),
            ("/a", "//192.0.2.1:8010/a/"),
        ] {
            assert_eq!(of(target, to), None, "{target} {to}");
        }
    }
}
