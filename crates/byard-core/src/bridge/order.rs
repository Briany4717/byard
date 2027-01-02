//! The order calls start in (RFC-0028 §5).
//!
//! The logic thread makes calls one after the other, and the pool picks up the
//! tasks that run them in whatever order it likes. Two writes made by one
//! action would then reach the controller either way round. So each call takes
//! a [`Place`] on the logic thread, and its task waits for its
//! [`turn`](Place::turn) before it polls the controller's future.
//!
//! A call's turn comes when the one made before it has got to its first
//! `.await`, or to its end. What a method does before it first waits is then
//! done in the order the program wrote, and past that point calls overlap as
//! they like.
//!
//! A method that blocks its thread gets to neither, and must not hold up every
//! call after it. [`HOLD`] is how long it is waited for.

use crate::time::{Duration, Instant};
use std::collections::BTreeMap;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

/// Drop even a detached read when the shared grace period begins.
pub(super) async fn until_exit(
    mut quit: tokio::sync::watch::Receiver<bool>,
    work: impl Future<Output = ()>,
) {
    let mut quit = pin!(quit.wait_for(|quitting| *quitting));
    let mut work = pin!(work);
    poll_fn(|cx| {
        if quit.as_mut().poll(cx).is_ready() {
            std::task::Poll::Ready(())
        } else {
            work.as_mut().poll(cx)
        }
    })
    .await;
}

/// How long a call that is starting holds up the ones made after it. Long
/// enough that only a method that blocks its thread reaches it, and short
/// enough that such a method costs the calls after it a pause, not a wait: they
/// then run beside it, as they would if they had been made a moment later.
const HOLD: Duration = Duration::from_millis(50);

/// The calls of one controller, in the order they were made.
#[derive(Clone, Default)]
pub(super) struct StartOrder(Arc<Orders>);

#[derive(Default)]
struct Orders {
    running: std::sync::atomic::AtomicUsize,
    line: Mutex<Line>,
    // Separate from the start order. Spawning on a closed pool can drop
    // the task immediately, which gives its place back under the line lock.
    tail: Mutex<Option<crate::task::JoinHandle<()>>>,
}

#[derive(Default)]
struct Line {
    /// How many places have been given out.
    given: u64,
    /// The calls that have not started, oldest first, and how to wake each.
    waiting: BTreeMap<u64, Arc<Notify>>,
    /// The last call to start and when, until it lets go.
    starting: Option<(u64, Instant)>,
}

impl Line {
    /// Tells the oldest waiting call to look again.
    fn wake_next(&self) {
        if let Some((_, woken)) = self.waiting.first_key_value() {
            woken.notify_one();
        }
    }
}

/// Held by the task, even after a complete call has timed out.
pub(super) struct Running(Arc<Orders>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0
            .running
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl StartOrder {
    pub(super) fn reserve(&self, strict: bool) -> Result<Running, super::HostValue> {
        use std::sync::atomic::Ordering::Relaxed;
        let slot = Running(Arc::clone(&self.0));
        if self.0.running.fetch_add(1, Relaxed) >= 1024 && strict {
            return Err(crate::cap::error("busy", "1024 calls are already running"));
        }
        Ok(slot)
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        // Nothing here panics while it holds the lock, and a line left by a
        // thread that did is still a line.
        self.0.line.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Link writes at placement time, before the pool can reorder them.
    /// Only the head takes a place among ordinary calls. A queued write
    /// would otherwise block every later call until its predecessor ends.
    pub(super) fn write<F: Future<Output = ()> + Send + 'static>(
        &self,
        pool: &crate::task::Handle,
        run: impl FnOnce(Place) -> F + Send + 'static,
    ) {
        let mut tail = self.0.tail.lock().unwrap_or_else(PoisonError::into_inner);
        *tail = Some(match tail.take().filter(|task| !task.is_finished()) {
            None => pool.spawn(run(self.place())),
            Some(previous) => {
                let order = Self(Arc::clone(&self.0));
                pool.spawn(async move {
                    // Even a failed write gives the next one its turn.
                    let _ = previous.await;
                    run(order.place()).await;
                })
            }
        });
    }

    /// Takes the next place, for the call being made now.
    pub(super) fn place(&self) -> Place {
        let woken = Arc::new(Notify::new());
        let mut line = self.line();
        line.given += 1;
        let number = line.given;
        line.waiting.insert(number, Arc::clone(&woken));
        Place {
            order: Self(Arc::clone(&self.0)),
            number,
            woken,
        }
    }
}

/// Where one call stands. Dropping it before its turn, as a cancelled call
/// does, gives the place up.
pub(super) struct Place {
    order: StartOrder,
    number: u64,
    woken: Arc<Notify>,
}

impl Place {
    /// Waits until every call made before this one has started.
    pub(super) async fn turn(self) -> Starting {
        loop {
            let look_again = match self.start() {
                Ok(starting) => return starting,
                Err(after) => after,
            };
            wait_for(self.woken.notified(), look_again).await;
        }
    }

    /// Starts the call if it is its turn, or says how long to wait before
    /// looking again if nobody wakes it first.
    ///
    /// The time is there as well as the wake because a method that blocks its
    /// thread wakes nobody.
    fn start(&self) -> Result<Starting, Duration> {
        let mut line = self.order.line();
        let held = line.starting.map_or(Duration::ZERO, |(_, since)| {
            HOLD.saturating_sub(since.elapsed())
        });
        let is_next = line
            .waiting
            .first_key_value()
            .is_some_and(|(number, _)| *number == self.number);
        if !is_next {
            return Err(HOLD);
        }
        if !held.is_zero() {
            return Err(held);
        }
        line.waiting.remove(&self.number);
        line.starting = Some((self.number, Instant::now()));
        Ok(Starting {
            order: StartOrder(Arc::clone(&self.order.0)),
            number: self.number,
        })
    }
}

#[cfg(all(test, feature = "runtime-io"))]
impl Place {
    /// Whether no call made before this one is waiting to start.
    pub(super) fn is_next(&self) -> bool {
        let line = self.order.line();
        line.starting.is_none()
            && line
                .waiting
                .first_key_value()
                .is_some_and(|(number, _)| *number == self.number)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut line = self.order.line();
        if line.waiting.remove(&self.number).is_some() {
            line.wake_next();
        }
    }
}

/// A call whose turn has come. The next one waits until this is dropped, which
/// [`begin`](Self::begin) does.
pub(super) struct Starting {
    order: StartOrder,
    number: u64,
}

impl Starting {
    /// Runs `work`, and lets the next call start once `work` has got to its
    /// first `.await`, or to its end.
    pub(super) async fn begin<F: Future>(self, work: F) -> F::Output {
        let mut work = pin!(work);
        let mut starting = Some(self);
        poll_fn(|cx| {
            let polled = work.as_mut().poll(cx);
            starting = None;
            polled
        })
        .await
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        let mut line = self.order.line();
        // One that was held for too long has been passed by a later call.
        if line
            .starting
            .is_some_and(|(number, _)| number == self.number)
        {
            line.starting = None;
            line.wake_next();
        }
    }
}

/// Waits for `woken`, or for `at_most` to go by.
#[cfg(feature = "runtime-io")]
async fn wait_for(woken: impl Future<Output = ()>, at_most: Duration) {
    // Either way the caller looks again.
    let _ = crate::task::timeout(at_most, woken).await;
}

/// Without `runtime-io`, waits for `woken` directly.
#[cfg(not(feature = "runtime-io"))]
async fn wait_for(woken: impl Future<Output = ()>, _at_most: Duration) {
    woken.await;
}

#[cfg(all(test, feature = "runtime-io"))]
mod tests {
    use super::*;

    fn block_on<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap_or_else(|e| panic!("no runtime: {e}"))
            .block_on(work)
    }

    #[test]
    fn a_place_given_up_is_passed_over() {
        let order = StartOrder::default();
        let (first, second, third) = (order.place(), order.place(), order.place());
        assert!(third.start().is_err());
        drop(second);
        assert!(third.start().is_err(), "the first has not begun");
        assert!(first.start().is_ok());
        assert!(third.start().is_ok());
        assert!(order.line().waiting.is_empty());
    }

    #[test]
    fn a_call_waits_for_the_one_before_it_to_begin() {
        block_on(async {
            let order = StartOrder::default();
            let (first, second) = (order.place(), order.place());
            // The later one looks first, as when the pool picks it up first.
            let second = tokio::spawn(second.turn());
            tokio::task::yield_now().await;
            let since = Instant::now();
            let first = first.turn().await;
            tokio::task::yield_now().await;
            // A machine that stops for that long lets it through, as it should.
            assert!(!second.is_finished() || since.elapsed() >= HOLD);
            drop(first);
            assert!(second.await.is_ok());
        });
    }

    #[test]
    fn one_that_never_lets_go_is_passed_and_letting_go_late_changes_nothing() {
        block_on(async {
            let order = StartOrder::default();
            let (stuck, second, third) = (order.place(), order.place(), order.place());
            let stuck = stuck.turn().await;
            let began = Instant::now();
            let second = second.turn().await;
            assert!(began.elapsed() >= HOLD);
            // The third is behind the second now, not behind the stuck one.
            drop(stuck);
            let began = Instant::now();
            let third = tokio::spawn(third.turn());
            tokio::task::yield_now().await;
            assert!(!third.is_finished() || began.elapsed() >= HOLD);
            drop(second);
            assert!(third.await.is_ok());
        });
    }
}
