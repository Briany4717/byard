//! A single-use activation token from the most recent input press.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

type Receive = Box<dyn FnOnce() -> Option<String> + Send>;
static WAITING: Mutex<Option<(Instant, Receive)>> = Mutex::new(None);
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Ask the shell host for tokens when it receives input.
pub fn enable() {
    ENABLED.store(true, Ordering::Release);
}

/// Whether the host has a consumer for tokens.
#[must_use]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

/// Replace any unused press. The callback runs on a blocking worker.
pub fn press(receive: impl FnOnce() -> Option<String> + Send + 'static) {
    if let Ok(mut slot) = WAITING.lock() {
        *slot = Some((Instant::now(), Box::new(receive)));
    }
}

/// Take a fresh token at most once. Call only on a blocking worker.
#[must_use]
pub fn take() -> Option<String> {
    let (when, receive) = WAITING.lock().ok()?.take()?;
    if when.elapsed() > Duration::from_secs(2) {
        return None;
    }
    receive()
}
