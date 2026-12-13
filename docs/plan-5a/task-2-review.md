# Task 2 review: Subscriber trait (aad4dc3)

Read only; nothing compiled or run. Basis: brief, report, diff, and greps of the source tree.

## Verdicts
1. Spec compliance: PASS. Everything the brief lists is present with the brief's exact signatures and text. Nothing extra beyond the report's stated rulings (no-op waker via std::task::Wake, async fn in the Fake impl; both equivalent to the brief's contract).
2. Quality: PASS with minor findings. No Critical, no Important.

## Spec check
- Trait: proxy.rs Subscriber: Caller, type Typed<T: Send + 'static>: Send, subscribe_event(&self, u32, TypedEvent<T>) -> impl Future<Output = Result<Self::Typed<T>, Error>> + Send. Identical to the brief; doc strings match.
- Export: lib.rs "pub use proxy::{Caller, Proxy, Subscriber, TypedEvent}"; support re-exports it (generated code resolves Subscriber through support::*).
- tcp.rs: impl Subscriber for Client, Typed<T> = TypedSubscription<T>, delegates with Client::subscribe_event(self, ..), which is the inherent method (inherent wins in path resolution), so no recursion. Inherent method unchanged, tests/tcp.rs unchanged.
- Emitter (emit/controller.rs class_events): "impl<C: Subscriber> crate::generated::XProxy<C>", no cfg attribute, returns Result<C::Typed<#ty>, Error>, body Subscriber::subscribe_event(self.caller(), self.ono(), #typed).await; doc text and the two comments updated. Deref to ancestors still works (Deref impls are generic over C, subscribe impls are on every ancestor's Proxy<C: Subscriber>).
- Generated diff pattern is consistent in the sampled hunks (no remaining crate::tcp:: or cfg tokio in the hunks I saw). Cannot verify from diff: the first ~20,000 lines of generated.rs are cut; I grepped generated.rs: no "tcp::Client" remains.
- Tests: gen test asserts replaced by exactly the four in the brief; tests/subscriber.rs matches the brief (Fake, block_on without runtime, same three assertions).
- Docs: controller README bullet rewritten, new "Changes in 0.1.0-alpha.5" section, root README bullet. Matches Step 5.
- Not run / cannot verify: cargo test results, --check cleanliness, scripts/check.sh exit 0, no_std/thumbv7em build (trait uses only core::future; looks fine).

## Findings
### Critical
None.
### Important
None.
### Minor
1. crates/aes70-controller/src/proxy.rs:23-35 (trait) and generated subscribe_* methods: the generated async fn holds &Proxy<C> (so &C) across the await, so its future is Send only when C: Sync. The trait does not require Sync, and the Caller trait did not either. A generic client C (not Sync) can implement Subscriber but cannot tokio::spawn proxy.subscribe_x() in generic code. Concrete Client is Sync, so nothing fails today. Failing input: struct NotSync(Cell<u8>) implementing Subscriber, then spawn(proxy.subscribe_counter_update()). Either document "C: Sync to spawn" or leave; no test covers it.
2. Documentation lost a contract line: the old generated doc said "Dropping the subscription unsubscribes." The new generated doc and the Subscriber::Typed doc say nothing about what dropping does. Still true for tcp::TypedSubscription (tcp.rs docs); for other clients it is unspecified. Add a sentence to Subscriber::Typed or state it is client-defined.
3. crates/aes70-controller/tests/subscriber.rs:62: the test exercises one class, one event and the class's own proxy. It does not cover (a) subscribe through Deref from a subclass proxy (e.g. a subclass of OcaAgent reaching an ancestor's subscribe_*), (b) that the returned future is Send (a "fn assert_send<T: Send>(_: T)" on proxy.subscribe_counter_update() with a Sync Fake would pin the "+ Send" part of the contract at the generic level), (c) the error path (Fake only returns Ok). Only the concrete Client is covered for these by tests/tcp.rs.
4. Trait is not object-safe (GAT plus RPITIT), same as Caller; fine for the stated use (static generics), but worth one doc line so a user does not try Box<dyn Subscriber>.
5. Commit trailer: accepted by owner, not reported.
