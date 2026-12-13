// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The generated `subscribe_<event>` methods work over any `Subscriber`,
//! not only the TCP client.

use aes70_controller::generated::OcaCounterNotifierProxy;
use aes70_controller::model::EventId;
use aes70_controller::{Call, Caller, Error, Proxy, Subscriber, TypedEvent};
use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use std::sync::Arc;
use std::task::Wake;

/// A client that is neither tokio nor TCP.
struct Fake;

impl Caller for Fake {
    async fn call<R: Send + 'static>(&self, _call: Call<R>) -> Result<R, Error> {
        Err(Error::Busy)
    }
}

impl Subscriber for Fake {
    type Typed<T: Send + 'static> = (u32, TypedEvent<T>);

    async fn subscribe_event<T: Send + 'static>(
        &self,
        emitter: u32,
        event: TypedEvent<T>,
    ) -> Result<Self::Typed<T>, Error> {
        Ok((emitter, event))
    }
}

/// A waker that does nothing (`Waker::noop` needs Rust 1.85; the cores
/// are headed for 1.82).
struct Noop;

#[allow(clippy::manual_noop_waker)]
impl Wake for Noop {
    fn wake(self: Arc<Self>) {}
}

/// Polls `future` to its end with a waker that does nothing; the futures
/// here are ready at once.
fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(Noop));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

#[test]
fn a_proxy_subscribes_through_any_subscriber() {
    let proxy = OcaCounterNotifierProxy::new(Fake, 4100);
    let (emitter, event) = block_on(proxy.subscribe_counter_update()).unwrap();
    assert_eq!(emitter, 4100);
    assert_eq!(event.id(), EventId { level: 3, index: 1 });
    assert!(core::ptr::eq(
        event.class(),
        &aes70_model::OCA_COUNTER_NOTIFIER
    ));
}
