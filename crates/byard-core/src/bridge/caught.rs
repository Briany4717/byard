//! A panic in a controller's code, as the answer to the call that ran it.
//!
//! The pool swallows a panicking task whole, reply and all, so the view that
//! made the call would wait for ever. A call has one answer whatever happens to
//! it: here the panic becomes the error its `err` arm reads.

use std::any::Any;
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::task::Poll;

use super::{BoxFuture, BoxStream, HostValue};

/// Runs `code`, a controller's own, and answers what it returned or the error
/// that says it panicked.
///
/// Nothing the engine owns is behind `code`, and a future or stream that
/// panicked is dropped and never polled again, so there is no half-made state
/// for anyone to find.
pub(super) fn caught<T>(method: &str, code: impl FnOnce() -> T) -> Result<T, HostValue> {
    catch_unwind(AssertUnwindSafe(code)).map_err(|payload| {
        let message = match said(&*payload) {
            Some(said) => format!("`{method}` panicked: {said}"),
            None => format!("`{method}` panicked"),
        };
        crate::cap::error("panicked", &message)
    })
}

/// What a panic said, when it said it in words.
fn said(payload: &(dyn Any + Send)) -> Option<&str> {
    payload
        .downcast_ref::<&'static str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
}

/// Runs `call` to its answer, which is an error if any poll of it panics.
pub(super) async fn answer(
    method: &str,
    mut call: BoxFuture<'static, Result<HostValue, HostValue>>,
) -> Result<HostValue, HostValue> {
    let result = poll_fn(|cx| match caught(method, || call.as_mut().poll(cx)) {
        Ok(poll) => poll,
        Err(panicked) => Poll::Ready(Err(panicked)),
    })
    .await;
    // What the method held is let go of before the view hears from it, and its
    // answer stands even if letting go panics.
    let _ = caught(method, || drop(call));
    result
}

/// The newest item of `stream` that is there already, `item` being the first
/// of them. What ends the stream is left in `after`, for once the item is sent.
///
/// It looks at [`STREAM_QUEUE`](super::STREAM_QUEUE) items at most, so a stream
/// that always has another one still gives some.
pub(super) async fn newest(
    method: &str,
    stream: &mut BoxStream,
    item: Option<Result<HostValue, HostValue>>,
    after: &mut Poll<Option<Result<HostValue, HostValue>>>,
) -> Option<Result<HostValue, HostValue>> {
    let mut newest = item;
    for _ in 1..super::STREAM_QUEUE {
        if !matches!(newest, Some(Ok(_))) {
            break;
        }
        let there = poll_fn(|cx| {
            Poll::Ready(match caught(method, || stream.as_mut().poll_next(cx)) {
                Ok(poll) => poll,
                Err(panicked) => Poll::Ready(Some(Err(panicked))),
            })
        })
        .await;
        match there {
            Poll::Ready(Some(Ok(newer))) => newest = Some(Ok(newer)),
            end => {
                *after = end;
                break;
            }
        }
    }
    newest
}

/// The next item of `stream`, which is an error if asking for it panics.
pub(super) async fn next_item(
    method: &str,
    stream: &mut BoxStream,
) -> Option<Result<HostValue, HostValue>> {
    poll_fn(
        |cx| match caught(method, || stream.as_mut().poll_next(cx)) {
            Ok(poll) => poll,
            Err(panicked) => Poll::Ready(Some(Err(panicked))),
        },
    )
    .await
}
