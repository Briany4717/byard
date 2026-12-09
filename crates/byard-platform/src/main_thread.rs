//! Asking the main thread for a window (RFC-0069 §1).
//!
//! A controller runs on the logic thread and the platform's windows live on
//! the main thread. [`on_main`] carries a closure to the main thread, runs it
//! where the window handles are valid, and returns the closure's result to the
//! caller as a future. The closure receives [`Windows`] for that one call; a
//! [`WindowContext`](byard_core::window::WindowContext) it takes borrows the
//! window and never crosses a thread.
//!
//! One dispatcher exists per process, installed by the host that runs the
//! event loop ([`WinitHost`](crate::WinitHost) or the Wayland shell host).
//! Calling [`on_main`] with no host running answers
//! [`MainThreadClosed`] rather than waiting forever.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use byard_core::window::Windows;

/// A closure the main thread runs with the windows open at that moment.
pub(crate) type Job = Box<dyn for<'a> FnOnce(&Windows<'a>) + Send>;

/// Why a main-thread call did not produce a result.
///
/// The only cause today is that no host is running the event loop, which is
/// what a call made before an app starts or after it exits sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MainThreadClosed;

impl std::fmt::Display for MainThreadClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the main thread is not running")
    }
}

impl std::error::Error for MainThreadClosed {}

/// The result of [`on_main`], ready once the main thread has run the closure.
///
/// Await it from the controller that asked. It is `Send` when the closure's
/// result is, which is what lets a raw handle stay on the main thread: a
/// closure that wants to keep a handle returns owned data from it instead.
pub struct MainReply<T> {
    state: Arc<ReplyState<T>>,
}

impl<T> MainReply<T> {
    fn pending() -> (Self, Arc<ReplyState<T>>)
    where
        T: Send,
    {
        let state = Arc::new(ReplyState {
            inner: Mutex::new(ReplyInner {
                value: None,
                closed: false,
                waker: None,
            }),
        });
        (
            Self {
                state: Arc::clone(&state),
            },
            state,
        )
    }

    fn closed() -> Self
    where
        T: Send,
    {
        let (reply, state) = Self::pending();
        state.close();
        reply
    }
}

impl<T> Future for MainReply<T> {
    type Output = Result<T, MainThreadClosed>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut inner) = self.state.inner.lock() else {
            return Poll::Ready(Err(MainThreadClosed));
        };
        if let Some(value) = inner.value.take() {
            return Poll::Ready(Ok(value));
        }
        if inner.closed {
            return Poll::Ready(Err(MainThreadClosed));
        }
        inner.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl<T> std::fmt::Debug for MainReply<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MainReply").finish_non_exhaustive()
    }
}

struct ReplyState<T> {
    inner: Mutex<ReplyInner<T>>,
}

impl<T> ReplyState<T> {
    fn complete(&self, value: T) {
        let waker = {
            let Ok(mut inner) = self.inner.lock() else {
                return;
            };
            inner.value = Some(value);
            inner.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn close(&self) {
        let waker = {
            let Ok(mut inner) = self.inner.lock() else {
                return;
            };
            inner.closed = true;
            inner.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

struct ReplyInner<T> {
    value: Option<T>,
    closed: bool,
    waker: Option<Waker>,
}

/// The queue a host drains on its main thread, and how it wakes itself.
pub(crate) struct Dispatcher {
    jobs: Mutex<Vec<Job>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Dispatcher {
    /// A dispatcher that wakes the event loop with `wake`.
    pub(crate) fn make(wake: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            jobs: Mutex::new(Vec::new()),
            wake: Box::new(wake),
        })
    }

    /// Queues a job and wakes the main thread.
    pub(crate) fn post(&self, job: Job) {
        let Ok(mut jobs) = self.jobs.lock() else {
            return;
        };
        jobs.push(job);
        drop(jobs);
        (self.wake)();
    }

    /// Takes every job queued since the last drain.
    pub(crate) fn drain(&self) -> Vec<Job> {
        let Ok(mut jobs) = self.jobs.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut *jobs)
    }
}

static DISPATCHER: Mutex<Option<Arc<Dispatcher>>> = Mutex::new(None);

/// Removes the installed dispatcher when dropped.
pub(crate) struct MainThreadGuard;

impl Drop for MainThreadGuard {
    fn drop(&mut self) {
        uninstall();
    }
}

/// Installs the dispatcher a host drains. A later host replaces it, which is
/// what a process that runs one app at a time expects.
pub(crate) fn install(dispatcher: Arc<Dispatcher>) -> MainThreadGuard {
    if let Ok(mut slot) = DISPATCHER.lock() {
        *slot = Some(dispatcher);
    }
    MainThreadGuard
}

/// Removes the installed dispatcher when its event loop ends.
pub(crate) fn uninstall() {
    if let Ok(mut slot) = DISPATCHER.lock() {
        *slot = None;
    }
}

fn dispatcher() -> Option<Arc<Dispatcher>> {
    DISPATCHER.lock().ok().and_then(|slot| slot.clone())
}

/// Takes the jobs the installed host has not run yet.
pub(crate) fn drain() -> Vec<Job> {
    if let Some(dispatcher) = dispatcher() {
        dispatcher.drain()
    } else {
        Vec::new()
    }
}

/// Runs `f` on the main thread, with the windows open at that moment, and
/// answers its result on the calling thread (RFC-0069 §1).
///
/// A controller uses this to reach a window by its `as` name:
///
/// ```ignore
/// let has_window = byard::on_main(|windows| {
///     windows
///         .get("settings")
///         .and_then(|window| window.window_handle().ok())
///         .is_some()
/// })
/// .await;
/// ```
///
/// `f` runs on the main thread, where the platform's window objects may be
/// touched. Anything it returns must be `Send`, so a handle cannot be smuggled
/// out: use it inside `f` and return owned data about it.
///
/// Call it from the logic thread. Awaiting it on the main thread would wait
/// for the thread that is already running the closure.
///
/// # Errors
///
/// [`MainThreadClosed`] when no host is running, which is a call made before
/// an app starts or after its event loop ends.
#[must_use]
pub fn on_main<F, T>(f: F) -> MainReply<T>
where
    F: for<'a> FnOnce(&Windows<'a>) -> T + Send + 'static,
    T: Send + 'static,
{
    with_dispatcher(dispatcher(), f)
}

struct ReplyGuard<T> {
    state: Option<Arc<ReplyState<T>>>,
}

impl<T> ReplyGuard<T> {
    fn complete(mut self, value: T) {
        if let Some(state) = self.state.take() {
            state.complete(value);
        }
    }
}

impl<T> Drop for ReplyGuard<T> {
    fn drop(&mut self) {
        if let Some(state) = self.state.take() {
            state.close();
        }
    }
}

fn with_dispatcher<F, T>(dispatcher: Option<Arc<Dispatcher>>, f: F) -> MainReply<T>
where
    F: for<'a> FnOnce(&Windows<'a>) -> T + Send + 'static,
    T: Send + 'static,
{
    let Some(dispatcher) = dispatcher else {
        return MainReply::closed();
    };
    let (reply, state) = MainReply::pending();
    let guard = ReplyGuard { state: Some(state) };
    let job: Job = Box::new(move |windows| {
        guard.complete(f(windows));
    });
    dispatcher.post(job);
    reply
}

#[cfg(test)]
#[allow(unsafe_code, reason = "a raw window handle has no safe constructor")]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake, Waker};

    use byard_core::SurfaceId;
    use byard_core::window::{WindowEntry, Windows};
    use raw_window_handle::{HandleError, HasDisplayHandle, HasWindowHandle};

    use super::*;

    struct WakeCounter(AtomicBool);

    impl Wake for WakeCounter {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    fn waker() -> Waker {
        Waker::from(Arc::new(WakeCounter(AtomicBool::new(false))))
    }

    struct NoHandle;

    impl HasWindowHandle for NoHandle {
        fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
            Err(HandleError::NotSupported)
        }
    }

    impl HasDisplayHandle for NoHandle {
        fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, HandleError> {
            Err(HandleError::NotSupported)
        }
    }

    /// A window whose raw handles are placeholders, to prove the context
    /// forwards what the backend makes without touching it.
    struct RawWindow;

    impl HasWindowHandle for RawWindow {
        fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
            let raw = raw_window_handle::RawWindowHandle::Wayland(
                raw_window_handle::WaylandWindowHandle::new(
                    std::ptr::NonNull::<std::ffi::c_void>::dangling(),
                ),
            );
            // SAFETY: a dangling placeholder the test never dereferences; it
            // only checks which variant the context forwards.
            Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
        }
    }

    impl HasDisplayHandle for RawWindow {
        fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, HandleError> {
            let raw = raw_window_handle::RawDisplayHandle::Wayland(
                raw_window_handle::WaylandDisplayHandle::new(
                    std::ptr::NonNull::<std::ffi::c_void>::dangling(),
                ),
            );
            // SAFETY: as above.
            Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(raw) })
        }
    }

    fn main_surface(windows: &Windows<'_>) -> u32 {
        windows
            .get("main")
            .map_or(0, |window| window.surface().index())
    }

    #[test]
    fn a_context_forwards_the_raw_handles_of_its_window() {
        let source = RawWindow;
        let context = byard_core::window::WindowContext::new(&source, SurfaceId::MAIN, 1.5);
        assert!(matches!(
            context.window_handle().map(|handle| handle.as_raw()),
            Ok(raw_window_handle::RawWindowHandle::Wayland(_))
        ));
        assert!(matches!(
            context.display_handle().map(|handle| handle.as_raw()),
            Ok(raw_window_handle::RawDisplayHandle::Wayland(_))
        ));
    }

    #[test]
    fn a_job_runs_with_the_windows_and_replies_on_the_future() {
        let dispatcher = Dispatcher::make(|| {});
        let mut reply = with_dispatcher(Some(Arc::clone(&dispatcher)), main_surface);
        assert!(matches!(
            Pin::new(&mut reply).poll(&mut Context::from_waker(&waker())),
            Poll::Pending
        ));

        let source = NoHandle;
        let windows = Windows::new(vec![WindowEntry::new(
            "main",
            SurfaceId::MAIN,
            1.0,
            &source,
        )]);
        let jobs = dispatcher.drain();
        assert_eq!(jobs.len(), 1);
        for job in jobs {
            job(&windows);
        }
        assert!(matches!(
            Pin::new(&mut reply).poll(&mut Context::from_waker(&waker())),
            Poll::Ready(Ok(0))
        ));
    }

    #[test]
    fn a_call_with_no_host_answers_closed() {
        let mut reply = with_dispatcher(None, |_: &Windows<'_>| 1_u32);
        assert!(matches!(
            Pin::new(&mut reply).poll(&mut Context::from_waker(&waker())),
            Poll::Ready(Err(MainThreadClosed))
        ));
    }

    #[test]
    fn a_queued_job_dropped_on_shutdown_answers_closed() {
        let dispatcher = Dispatcher::make(|| {});
        let mut reply = with_dispatcher(Some(Arc::clone(&dispatcher)), |_: &Windows<'_>| 1_u32);
        let woken = Arc::new(WakeCounter(AtomicBool::new(false)));
        let wake_handle = Waker::from(Arc::clone(&woken));
        assert!(matches!(
            Pin::new(&mut reply).poll(&mut Context::from_waker(&wake_handle)),
            Poll::Pending
        ));

        drop(dispatcher);
        assert!(woken.0.load(Ordering::Relaxed));
        assert!(matches!(
            Pin::new(&mut reply).poll(&mut Context::from_waker(&wake_handle)),
            Poll::Ready(Err(MainThreadClosed))
        ));
    }

    #[test]
    fn posting_wakes_and_each_drain_takes_the_jobs_once() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_wake = Arc::clone(&calls);
        let dispatcher = Dispatcher::make(move || {
            calls_for_wake.fetch_add(1, Ordering::Relaxed);
        });
        let ran = Arc::new(AtomicUsize::new(0));
        let ran_for_job = Arc::clone(&ran);
        dispatcher.post(Box::new(move |_: &Windows<'_>| {
            ran_for_job.fetch_add(1, Ordering::Relaxed);
        }));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let source = NoHandle;
        let windows = Windows::new(vec![WindowEntry::new(
            "main",
            SurfaceId::MAIN,
            1.0,
            &source,
        )]);
        for job in dispatcher.drain() {
            job(&windows);
        }
        assert_eq!(ran.load(Ordering::Relaxed), 1);
        assert!(dispatcher.drain().is_empty());
    }
}
