//! The browser's side of [`task`](super): one thread, the page's event loop,
//! and one `setTimeout` for every timer there is.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::sync::oneshot;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::Closure;

pub use crate::time::Instant;

/// The page's event loop, which is already running: there is nothing to start
/// and nothing to stop.
#[derive(Debug)]
pub struct Pool(Handle);

impl Pool {
    /// The page's event loop.
    ///
    /// # Errors
    ///
    /// None. The signature is the native pool's, which starts threads.
    pub fn new() -> Result<Self, crate::ByardError> {
        Ok(Self(Handle(())))
    }

    /// A handle that spawns onto the event loop.
    #[must_use]
    pub fn handle(&self) -> &Handle {
        &self.0
    }
}

/// Spawns onto the page's event loop.
#[derive(Clone, Debug)]
pub struct Handle(());

impl Handle {
    /// Runs `work` on the event loop, starting after the code that called
    /// this returns.
    pub fn spawn<F>(&self, work: F) -> JoinHandle<F::Output>
    where
        F: Future + 'static,
        F::Output: 'static,
    {
        let (done, result) = oneshot::channel();
        let state = Arc::new(State::default());
        wasm_bindgen_futures::spawn_local(Abortable {
            work: Some(Box::pin(async move {
                // Nobody has to be waiting for it.
                let _ = done.send(work.await);
            })),
            state: Arc::clone(&state),
        });
        JoinHandle { state, result }
    }

    /// The context a task runs in. The event loop is always at hand, so this
    /// holds nothing.
    #[must_use]
    pub const fn enter(&self) -> Entered {
        Entered(())
    }
}

/// What [`Handle::enter`] returns.
#[derive(Debug)]
pub struct Entered(());

/// What a task and the handles to it share.
#[derive(Debug, Default)]
struct State {
    aborted: AtomicBool,
    finished: AtomicBool,
    /// Wakes the task, so that an abort is acted on even while it waits.
    waker: Mutex<Option<Waker>>,
}

/// A task that ends, dropping its work, as soon as it is aborted.
struct Abortable {
    work: Option<Pin<Box<dyn Future<Output = ()>>>>,
    state: Arc<State>,
}

impl Future for Abortable {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.state.aborted.load(Ordering::Relaxed) {
            self.work = None;
        }
        let ended = match self.work.as_mut() {
            None => true,
            Some(work) => work.as_mut().poll(cx).is_ready(),
        };
        if ended {
            self.work = None;
            self.state.finished.store(true, Ordering::Relaxed);
            return Poll::Ready(());
        }
        let mut waker = self
            .state
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !waker.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
            waker.replace(Waker::clone(cx.waker()));
        }
        Poll::Pending
    }
}

/// A task's result, to wait for, and the way to stop it. Dropping it leaves
/// the task running.
#[derive(Debug)]
pub struct JoinHandle<T> {
    state: Arc<State>,
    result: oneshot::Receiver<T>,
}

impl<T> JoinHandle<T> {
    /// A handle that stops the task and does not hold its result.
    #[must_use]
    pub fn abort_handle(&self) -> AbortHandle {
        AbortHandle(Arc::clone(&self.state))
    }

    /// Whether the task has ended, by itself or aborted.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state.finished.load(Ordering::Relaxed)
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.result)
            .poll(cx)
            .map(|r| r.map_err(|_| JoinError(())))
    }
}

/// The task was aborted before it had a result.
#[derive(Debug)]
pub struct JoinError(());

impl std::fmt::Display for JoinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the task was cancelled")
    }
}

impl std::error::Error for JoinError {}

/// Stops a task: its future is dropped the next time the event loop turns.
#[derive(Clone, Debug)]
pub struct AbortHandle(Arc<State>);

impl AbortHandle {
    /// Stops the task. One that has ended is left alone.
    pub fn abort(&self) {
        self.0.aborted.store(true, Ordering::Relaxed);
        let waker = self
            .0
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

/// Runs `work`, which computes and does not wait, between two frames. It still
/// has the page's one thread to itself while it runs, so it is for work of a
/// few milliseconds.
///
/// Each piece gets a turn of the event loop of its own: a promise's callbacks
/// all run before the browser may draw again, so ten of these started together
/// would hold up a frame for as long as all ten take.
pub fn background(work: impl FnOnce() + 'static) {
    wasm_bindgen_futures::spawn_local(async move {
        let turn = js_sys::Promise::new(&mut |resolve, _| {
            if let Some(window) = web_sys::window() {
                let _ = window.set_timeout_with_callback(&resolve);
            }
        });
        let _ = wasm_bindgen_futures::JsFuture::from(turn).await;
        work();
    });
}

/// Lets every other task that is ready run first.
pub async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// The longest `setTimeout` waits: it takes a signed 32-bit number of
/// milliseconds, and one past the end fires at once.
const LONGEST: Duration = Duration::from_millis(i32::MAX as u64);

/// Every timer in the page, behind one `setTimeout` armed for the earliest.
///
/// One and not one each, for two reasons. A page with nothing left to wait for
/// has no timeout pending, so an idle app costs its tab nothing. And a
/// [`Sleep`] is then plain data, which a controller's future, `Send` on every
/// target, may hold.
#[derive(Default)]
struct Timers {
    /// By deadline, then by number, so two for one moment are two entries.
    waiting: RefCell<BTreeMap<(Instant, u64), Waker>>,
    next: Cell<u64>,
    /// The pending timeout's id, and the moment it is for.
    armed: Cell<Option<(i32, Instant)>>,
    /// What the timeout calls, made once.
    ring: RefCell<Option<Closure<dyn FnMut()>>>,
}

thread_local! {
    static TIMERS: Timers = Timers::default();
}

impl Timers {
    /// Wakes what is due and arms the timeout for what is not.
    fn ring(&self) {
        self.armed.set(None);
        let now = Instant::now();
        let later = self.waiting.borrow_mut().split_off(&(now, u64::MAX));
        // Taken out before any of them runs: a waker may register a timer.
        for waker in self.waiting.replace(later).into_values() {
            waker.wake();
        }
        self.arm();
    }

    /// Makes the pending timeout the one for the earliest deadline, or none.
    fn arm(&self) {
        let earliest = self.waiting.borrow().keys().next().map(|&(at, _)| at);
        if self.armed.get().map(|(_, at)| at) == earliest {
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        if let Some((id, _)) = self.armed.take() {
            window.clear_timeout_with_handle(id);
        }
        let Some(at) = earliest else {
            return;
        };
        let mut ring = self.ring.borrow_mut();
        let ring = ring.get_or_insert_with(|| Closure::new(|| TIMERS.with(Self::ring)));
        // Rounded up: a timeout that comes a fraction early finds nothing due
        // and has to be armed again.
        let wait = at.saturating_duration_since(Instant::now()).min(LONGEST);
        let ms = wait.as_micros().div_ceil(1000);
        let ms = i32::try_from(ms).unwrap_or(i32::MAX);
        let id = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            ring.as_ref().unchecked_ref(),
            ms,
        );
        if let Ok(id) = id {
            self.armed.set(Some((id, at)));
        }
    }
}

/// A wait for a moment. Dropping it takes its timer away.
#[derive(Debug)]
pub struct Sleep {
    at: Instant,
    /// Its number in [`Timers::waiting`], once polled.
    number: Option<u64>,
}

/// Waits for `duration`.
#[must_use]
pub fn sleep(duration: Duration) -> Sleep {
    Sleep {
        at: Instant::now() + duration,
        number: None,
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if Instant::now() >= self.at {
            return Poll::Ready(());
        }
        TIMERS.with(|timers| {
            let number = *self.number.get_or_insert_with(|| {
                let number = timers.next.get();
                timers.next.set(number + 1);
                number
            });
            timers
                .waiting
                .borrow_mut()
                .insert((self.at, number), Waker::clone(cx.waker()));
            timers.arm();
        });
        Poll::Pending
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        let Some(number) = self.number else {
            return;
        };
        TIMERS.with(|timers| {
            let waiting = timers.waiting.borrow_mut().remove(&(self.at, number));
            if waiting.is_some() {
                timers.arm();
            }
        });
    }
}

/// Nothing came in time.
#[derive(Debug)]
pub struct Elapsed(());

/// Waits for `work`, but no longer than `at_most`.
///
/// # Errors
///
/// [`Elapsed`] when the time ran out first.
pub async fn timeout<F: Future>(at_most: Duration, work: F) -> Result<F::Output, Elapsed> {
    timeout_at(Instant::now() + at_most, work).await
}

/// Waits for `work`, but not past `end`.
///
/// # Errors
///
/// [`Elapsed`] when that moment came first.
pub async fn timeout_at<F: Future>(end: Instant, work: F) -> Result<F::Output, Elapsed> {
    let mut work = std::pin::pin!(work);
    let mut clock = std::pin::pin!(Sleep {
        at: end,
        number: None,
    });
    std::future::poll_fn(|cx| {
        if let Poll::Ready(output) = work.as_mut().poll(cx) {
            return Poll::Ready(Ok(output));
        }
        clock.as_mut().poll(cx).map(|()| Err(Elapsed(())))
    })
    .await
}

/// A tick at a steady interval, the first one a whole interval from now. Ticks
/// missed while the page was asleep are skipped, not delivered in a burst.
#[derive(Debug)]
pub struct Every {
    next: Instant,
    period: Duration,
}

impl Every {
    /// Ticks every `period`, which is not zero.
    #[must_use]
    pub fn new(period: Duration) -> Self {
        Self {
            next: Instant::now() + period,
            period,
        }
    }

    /// Waits for the next tick.
    pub async fn tick(&mut self) {
        let wait = self.next.saturating_duration_since(Instant::now());
        sleep(wait).await;
        let late = Instant::now().saturating_duration_since(self.next);
        let missed = late.as_nanos() / self.period.as_nanos().max(1);
        let missed = u32::try_from(missed).unwrap_or(u32::MAX - 1);
        self.next += self.period * (missed + 1);
    }
}
