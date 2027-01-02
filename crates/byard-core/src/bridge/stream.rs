//! Controller streams (RFC-0070 §1).
//!
//! A controller method may produce values over time instead of one answer: a
//! download's bytes, a web view's title, a socket's messages. The byld call
//! form is the same one a one-shot call uses, with `each` and `done` arms, so
//! the boundary needs a stream-shaped counterpart for [`HostValue`]:
//!
//! - [`BoxStream`] is the erased stream a controller returns, already carrying
//!   `HostValue` items, so the registry can hold one object-safe `Controller`.
//! - [`StreamItem`], [`StreamEnd`] and [`StreamError`] are the messages the
//!   pool sends back over the relay's io-result channel, beside
//!   [`ControllerReply`](super::ControllerReply): the logic thread applies them
//!   at tick step 0, exactly where a reply is applied.
//! - [`feed`] builds a stream from a closure that pushes, for a controller
//!   that has a producer (a decoder, a watcher) rather than an iterator.
//!
//! The stream is polled on the async pool, never on the logic thread. A view
//! that writes `each` is subscribing to values, and the subscription belongs
//! to the block it is written in: when that block unmounts, the pool task is
//! aborted, which drops the stream, which is what tells a [`Sender`] its view
//! went away.

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::pin::Pin;
use std::sync::{Mutex, PoisonError};
use std::task::{Context, Poll};

use tokio::sync::OwnedSemaphorePermit;

use super::HostValue;

/// The stream trait a controller method returns.
///
/// Re-exported from `futures-core` (already in the build through the HTTP
/// capability) so an app writes `impl byard::Stream<Item = T>` without adding
/// a dependency of its own.
pub use futures_core::Stream;

/// A controller stream after type erasure: what [`Controller::invoke_stream`]
/// returns.
///
/// An item is `Ok(value)` for a value the `each` arm handles, or `Err(error)`
/// for a failure the `err` arm handles, which also ends the stream. The end of
/// the stream itself runs `done`.
///
/// [`Controller::invoke_stream`]: super::Controller::invoke_stream
pub type BoxStream = Pin<Box<dyn Stream<Item = Result<HostValue, HostValue>> + Send + 'static>>;

/// How many items one subscription may have queued and not yet applied.
///
/// The pool task stops polling the stream at this many, and the logic thread
/// releasing an item is what lets it poll again. A fast producer therefore
/// cannot fill memory, and a slow one is not slowed at all.
pub const STREAM_QUEUE: usize = 64;

/// How many items a [`feed`] producer may run ahead of the pool.
const FEED_QUEUE: usize = 64;

/// Something a controller hands out with an item, to be told when the item is
/// over: every copy is dropped once its `each` arm has run and every call the
/// arm made, and the arms of those calls made, has answered or was cancelled.
///
/// A stream that the arm starts does not count, since it may have no end.
pub type ItemGuard = std::sync::Arc<dyn Any + Send + Sync>;

/// Type-erased stream credit guard so `StreamItem::drop` does not statically
/// reference `bridge::process` in apps that never construct a process controller.
#[cfg(feature = "process-controllers")]
pub(crate) trait StreamPermit: Send {}

/// The backpressure slot held by a [`StreamItem`] until the logic thread
/// applies or discards it.
#[allow(
    dead_code,
    reason = "variants are held solely for their Drop side effects"
)]
enum StreamSlot {
    Semaphore(OwnedSemaphorePermit),
    #[cfg(feature = "process-controllers")]
    Custom(Box<dyn StreamPermit>),
}

/// One stream item on its way from the pool to the logic thread.
///
/// Sent over the relay's io-result channel as a `Box<dyn Any + Send>` and
/// downcast by `Interpreter::apply_io_results`. The slot is what enforces
/// [`STREAM_QUEUE`] (or process credit): it is released when the logic thread
/// has applied (or discarded) the item.
pub struct StreamItem {
    /// The continuation of the subscription this item belongs to.
    pub continuation_id: u64,
    /// The item, already converted to the boundary type.
    pub item: HostValue,
    /// What the controller holds until this item is over.
    pub guard: Option<ItemGuard>,
    /// The queue slot this item occupies, released on drop.
    _slot: Option<StreamSlot>,
}

impl StreamItem {
    /// An item with no queue slot behind it, for a harness that hands the
    /// interpreter a batch directly.
    #[must_use]
    pub fn new(continuation_id: u64, item: HostValue) -> Self {
        Self {
            continuation_id,
            item,
            guard: None,
            _slot: None,
        }
    }

    /// An item that holds one of the subscription's queue slots until it is
    /// dropped.
    pub(crate) fn with_permit(
        continuation_id: u64,
        item: HostValue,
        guard: Option<ItemGuard>,
        permit: OwnedSemaphorePermit,
    ) -> Self {
        Self {
            continuation_id,
            item,
            guard,
            _slot: Some(StreamSlot::Semaphore(permit)),
        }
    }

    /// An item from a process controller that returns one credit when dropped.
    #[cfg(feature = "process-controllers")]
    pub(crate) fn with_credit(
        continuation_id: u64,
        item: HostValue,
        guard: Box<dyn StreamPermit>,
    ) -> Self {
        Self {
            continuation_id,
            item,
            guard: None,
            _slot: Some(StreamSlot::Custom(guard)),
        }
    }
}

impl fmt::Debug for StreamItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamItem")
            .field("continuation_id", &self.continuation_id)
            .field("item", &self.item)
            .finish_non_exhaustive()
    }
}

/// A stream ended normally: the `done` arm runs, if one was written.
pub struct StreamEnd {
    /// The continuation of the subscription that ended.
    pub continuation_id: u64,
}

/// A stream failed: the `err` arm runs, if one was written, and the stream
/// ends either way.
pub struct StreamError {
    /// The continuation of the subscription that failed.
    pub continuation_id: u64,
    /// The error, already converted to the boundary type.
    pub error: HostValue,
}

/// A [`feed`]'s view went away: the receiver is dropped, so nothing will read
/// another item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamClosed;

impl fmt::Display for StreamClosed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the view that was reading this stream is gone")
    }
}

impl std::error::Error for StreamClosed {}

/// The writing half of a [`feed`], handed to the closure that produces items.
///
/// `send` awaits while the channel is full, so a producer is paced by the
/// pool and never runs ahead of it without bound. It fails once the view has
/// gone away, which is the signal to stop producing.
pub struct Sender<T> {
    tx: tokio::sync::mpsc::Sender<T>,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
        }
    }
}

impl<T> Sender<T> {
    /// Sends one item, waiting while the channel is full.
    ///
    /// # Errors
    ///
    /// Returns [`StreamClosed`] when the view that was reading the stream has
    /// gone away; the producer should then stop.
    pub async fn send(&self, item: T) -> Result<(), StreamClosed> {
        self.tx.send(item).await.map_err(|_| StreamClosed)
    }

    /// Whether the reading side is already gone, without sending.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// A stream fed by a producer closure: what [`feed`] returns.
///
/// Poll it like any other `Stream`. The producer future runs inside the same
/// poll, so no task is spawned for it, and dropping the stream drops the
/// producer: a [`Sender`] it kept then finds the channel closed.
///
/// If the producer panics, the items it had sent still come out, and the poll
/// after the last of them panics.
pub struct Feed<T, Fut: ?Sized> {
    rx: tokio::sync::mpsc::Receiver<T>,
    producer: Option<Pin<Box<Fut>>>,
    /// The panic that ended the producer, until every item sent before it has
    /// been read. Never locked: the mutex is what lets a feed be shared between
    /// threads whenever its producer can.
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

impl<T, Fut> Stream for Feed<T, Fut>
where
    Fut: Future<Output = ()> + ?Sized,
{
    type Item = T;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let this = self.get_mut();
        let panic = this.panic.get_mut().unwrap_or_else(PoisonError::into_inner);
        // What the producer already made comes first, so a full channel never
        // hides a ready item behind a pending send.
        match this.rx.poll_recv(cx) {
            Poll::Ready(None) if panic.is_some() => {}
            Poll::Ready(item) => return Poll::Ready(item),
            Poll::Pending => {}
        }
        if let Some(producer) = this.producer.as_mut() {
            // Held back while there are items to read: one poll of the
            // producer can send several and then panic.
            match catch_unwind(AssertUnwindSafe(|| producer.as_mut().poll(cx))) {
                Ok(Poll::Pending) => {}
                Ok(Poll::Ready(())) => this.producer = None,
                Err(payload) => {
                    *panic = Some(payload);
                    this.producer = None;
                }
            }
        }
        let next = this.rx.poll_recv(cx);
        if !matches!(next, Poll::Ready(Some(_)))
            && let Some(payload) = panic.take()
        {
            resume_unwind(payload);
        }
        next
    }
}

impl<T, Fut: ?Sized> Unpin for Feed<T, Fut> {}

/// Builds a stream from a closure that pushes items into it.
///
/// The closure receives a [`Sender`] and returns the future that produces
/// items with it. The future is polled as part of the stream, on whatever task
/// polls it (the async pool for a controller stream), so no task is spawned
/// for it, and it is dropped when the stream is.
///
/// ```rust,ignore
/// fn progress(&self, id: i64) -> impl byard::Stream<Item = Progress> {
///     byard::feed(move |tx| async move {
///         while let Some(p) = next_chunk(id).await {
///             if tx.send(p).await.is_err() { return } // the view went away
///         }
///     })
/// }
/// ```
#[must_use]
pub fn feed<T, F, Fut>(make: F) -> Feed<T, Fut>
where
    T: Send + 'static,
    F: FnOnce(Sender<T>) -> Fut,
    Fut: Future<Output = ()>,
{
    let (tx, rx) = tokio::sync::mpsc::channel(FEED_QUEUE);
    Feed {
        rx,
        producer: Some(Box::pin(make(Sender { tx }))),
        panic: Mutex::new(None),
    }
}

/// An item of a [`BoxStream`].
type Crossing = Result<HostValue, HostValue>;

/// [`feed`] for the stream a controller's method returns, which is what
/// `#[byard_controller]` writes around each.
///
/// What reads the channel and runs the producer is compiled here, once, and not
/// again for every method there is.
#[doc(hidden)]
pub fn feed_boxed<F, Fut>(make: F) -> BoxStream
where
    F: FnOnce(Sender<Crossing>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = crossing();
    boxed(rx, Box::pin(make(tx)))
}

fn crossing() -> (Sender<Crossing>, tokio::sync::mpsc::Receiver<Crossing>) {
    let (tx, rx) = tokio::sync::mpsc::channel(FEED_QUEUE);
    (Sender { tx }, rx)
}

fn boxed(
    rx: tokio::sync::mpsc::Receiver<Crossing>,
    producer: super::BoxFuture<'static, ()>,
) -> BoxStream {
    Box::pin(Feed {
        rx,
        producer: Some(producer),
        panic: Mutex::new(None),
    })
}

/// The stream of a call that was refused: `error`, and it is over.
#[doc(hidden)]
pub fn refused_stream(error: HostValue) -> BoxStream {
    Box::pin(Refused(Some(error)))
}

struct Refused(Option<HostValue>);

impl Stream for Refused {
    type Item = Crossing;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Crossing>> {
        Poll::Ready(self.0.take().map(Err))
    }
}

/// Awaits the next item of `stream`.
///
/// `futures-core` is the trait only, with no combinators, so this is the one
/// operation the interpreter's generated code needs: the `Stream` half of
/// what an async iterator would give.
pub async fn next_item<S>(stream: &mut S) -> Option<S::Item>
where
    S: Stream + Unpin,
{
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("a test runtime")
    }

    #[test]
    fn a_feed_produces_in_order() {
        let rt = runtime();
        rt.block_on(async {
            let mut stream = feed(|tx| async move {
                for n in 0..3 {
                    if tx.send(n).await.is_err() {
                        return;
                    }
                }
            });
            let mut seen = Vec::new();
            while let Some(item) = next_item(&mut stream).await {
                seen.push(item);
            }
            assert_eq!(seen, [0, 1, 2]);
        });
    }

    #[test]
    fn what_a_feed_sent_before_it_panicked_is_read_first() {
        let rt = runtime();
        rt.block_on(async {
            let mut stream = feed(|tx| async move {
                for n in 0..3 {
                    let _ = tx.send(n).await;
                }
                panic!("out of numbers");
            });
            for n in 0..3 {
                assert_eq!(next_item(&mut stream).await, Some(n));
            }
            let after = catch_unwind(AssertUnwindSafe(|| {
                let mut cx = Context::from_waker(std::task::Waker::noop());
                Pin::new(&mut stream).poll_next(&mut cx)
            }));
            let said = after.err().and_then(|p| p.downcast_ref::<&str>().copied());
            assert_eq!(said, Some("out of numbers"));
        });
    }

    #[test]
    fn the_stream_of_a_method_gives_what_was_sent_and_then_its_panic() {
        let mut stream = feed_boxed(|tx| async move {
            let _ = tx.send(Ok(HostValue::Int(1))).await;
            let _ = tx.send(Err(HostValue::Int(2))).await;
            panic!("out of numbers");
        });
        runtime().block_on(async {
            assert_eq!(next_item(&mut stream).await, Some(Ok(HostValue::Int(1))));
            assert_eq!(next_item(&mut stream).await, Some(Err(HostValue::Int(2))));
        });
        let after = catch_unwind(AssertUnwindSafe(|| {
            let mut cx = Context::from_waker(std::task::Waker::noop());
            stream.as_mut().poll_next(&mut cx)
        }));
        let said = after.err().and_then(|p| p.downcast_ref::<&str>().copied());
        assert_eq!(said, Some("out of numbers"));
    }

    #[test]
    fn the_stream_of_a_refused_call_is_its_error_alone() {
        let mut stream = refused_stream(HostValue::Int(1));
        runtime().block_on(async {
            assert_eq!(next_item(&mut stream).await, Some(Err(HostValue::Int(1))));
            assert_eq!(next_item(&mut stream).await, None);
        });
    }

    #[test]
    fn dropping_the_stream_closes_a_kept_sender() {
        let rt = runtime();
        rt.block_on(async {
            let kept: Arc<Mutex<Option<Sender<i64>>>> = Arc::new(Mutex::new(None));
            let slot = Arc::clone(&kept);
            let mut stream = feed(move |tx| async move {
                *slot.lock().expect("slot") = Some(tx.clone());
                if tx.send(1).await.is_err() {
                    return;
                }
                // Keep the producer alive until the stream is dropped.
                std::future::pending::<()>().await;
            });
            assert_eq!(next_item(&mut stream).await, Some(1));
            let sender = kept.lock().expect("slot").clone().expect("kept sender");
            drop(stream);
            assert!(
                sender.send(2).await.is_err(),
                "a kept sender must see the reader gone"
            );
        });
    }
}
