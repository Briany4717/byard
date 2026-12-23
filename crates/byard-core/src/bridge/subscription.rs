//! One stream on the pool, from its first poll to its end.

use std::sync::Arc;
use std::task::Poll;

use tokio::sync::Semaphore;

use super::contract::MethodRef;
use super::{BoxStream, Controller, STREAM_QUEUE, StreamEnd, StreamError, StreamItem};
use super::{caught, order, strict};
use crate::task::{Instant, timeout_at, yield_now};
use crate::time::Duration;

/// A stream a view reads, and where what it gives goes.
pub(super) struct Subscription {
    pub controller: Arc<dyn Controller>,
    pub method: String,
    pub stream: BoxStream,
    pub continuation_id: u64,
    pub contract: Option<&'static MethodRef>,
    pub tx: crate::relay::IoSender,
    /// Whether the view gets only the newest item of each tick: an older one
    /// that waits for the logic thread is memory spent on nothing.
    pub newest_only: bool,
}

impl Subscription {
    /// Polls the stream from its turn until it ends, its view is gone or
    /// `limit` has passed.
    pub async fn run(mut self, place: order::Place, limit: Option<Duration>) {
        let starting = place.turn().await;
        let end = limit.map(|limit| Instant::now() + limit);
        let finished = match end {
            None => self.pump(starting, None).await,
            Some(at) => timeout_at(at, self.pump(starting, end))
                .await
                .unwrap_or(false),
        };
        if !finished {
            self.fail(crate::cap::error("timed_out", "controller deadline passed"));
        }
    }

    /// Whether it got to its end before `end`.
    async fn pump(&mut self, starting: order::Starting, end: Option<Instant>) -> bool {
        let permits = Arc::new(Semaphore::new(if self.newest_only {
            1
        } else {
            STREAM_QUEUE
        }));
        let mut starting = Some(starting);
        // What came right after the item that was sent, when that was the end.
        let mut after = Poll::Pending;
        loop {
            // One slot before the poll, so that no more items than the queue
            // holds are waiting for the logic thread.
            let Ok(permit) = Arc::clone(&permits).acquire_owned().await else {
                return true;
            };
            let next = if let Poll::Ready(end) = std::mem::replace(&mut after, Poll::Pending) {
                end
            } else {
                let next = caught::next_item(&self.method, &mut self.stream);
                match starting.take() {
                    Some(starting) => {
                        let first = starting.begin(next).await;
                        // The call after this one was woken on this thread, and
                        // runs when it is given back.
                        yield_now().await;
                        first
                    }
                    None => next.await,
                }
            };
            let next = if self.newest_only {
                caught::newest(&self.method, &mut self.stream, next, &mut after).await
            } else {
                next
            };
            if end.is_some_and(|at| Instant::now() >= at) {
                return false;
            }
            match next.map(|result| strict::answer(self.contract, result)) {
                Some(Ok(item)) => {
                    let guard = self.controller.follow_item(&self.method, &item);
                    let message =
                        StreamItem::with_permit(self.continuation_id, item, guard, permit);
                    if self.tx.send(Box::new(message)).is_err() {
                        return true;
                    }
                }
                Some(Err(error)) => {
                    drop(permit);
                    self.fail(error);
                    return true;
                }
                None => {
                    drop(permit);
                    let _ = self.tx.send(Box::new(StreamEnd {
                        continuation_id: self.continuation_id,
                    }));
                    return true;
                }
            }
        }
    }

    fn fail(&self, error: super::HostValue) {
        let _ = self.tx.send(Box::new(StreamError {
            continuation_id: self.continuation_id,
            error,
        }));
    }
}
