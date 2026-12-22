//! Where work that waits runs: a controller call, a timer, an image being
//! read (RFC-0001 §5.1, RFC-0082 §2).
//!
//! On native targets this is Tokio: [`Pool`] is a multi-thread runtime and
//! [`Handle`], [`JoinHandle`] and [`AbortHandle`] are Tokio's own types, so
//! there is nothing between the engine and the runtime.
//!
//! A page has one thread and an event loop that belongs to the browser. There
//! the same names are a few small types over `spawn_local` and `setTimeout`
//! (`task/web.rs`), with the two promises the engine leans on kept: aborting a
//! task drops its future, and a timer that is dropped wakes nothing.
//!
//! Code above this module does not ask which of the two it runs on.

#[cfg(target_family = "wasm")]
mod web;

#[cfg(not(target_family = "wasm"))]
pub use tokio::{
    runtime::Handle,
    task::{AbortHandle, JoinHandle, yield_now},
};
#[cfg(target_family = "wasm")]
pub use web::{AbortHandle, Handle, JoinHandle, Pool, background, yield_now};

#[cfg(all(feature = "runtime-io", not(target_family = "wasm")))]
pub use tokio::time::{sleep, timeout};
#[cfg(all(feature = "runtime-io", target_family = "wasm"))]
pub use web::{Every, sleep, timeout};

/// Runs `work`, which computes and does not wait, where it holds up no frame:
/// on a thread of its own, or, in a page, between two frames.
#[cfg(not(target_family = "wasm"))]
pub fn background(work: impl FnOnce() + Send + 'static) {
    std::thread::spawn(work);
}

/// The threads work that waits runs on. One per [`Relay`](crate::relay::Relay).
#[cfg(not(target_family = "wasm"))]
#[derive(Debug)]
pub struct Pool(tokio::runtime::Runtime);

#[cfg(not(target_family = "wasm"))]
impl Pool {
    /// Starts the pool.
    ///
    /// # Errors
    ///
    /// [`ByardError::RuntimeCreation`](crate::ByardError::RuntimeCreation) if
    /// the OS refuses to start its threads.
    pub fn new() -> Result<Self, crate::ByardError> {
        // RFC-0029 O1: the `runtime-io` feature turns on Tokio's `net` and
        // `time` drivers, which is what a socket or a `tokio::time::sleep`
        // needs to exist at all (without them either panics with "no reactor
        // running"). It is default-on because every capability RFC-0029 adds
        // depends on it; a headless or embedded build that wants none of them
        // drops the feature and gets the original compute-only runtime back,
        // with no `net`/`time` code compiled in.
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.thread_name("byard-io-worker");
        #[cfg(feature = "runtime-io")]
        builder.enable_all();
        builder
            .build()
            .map(Self)
            .map_err(|e| crate::ByardError::RuntimeCreation(e.to_string()))
    }

    /// A handle that spawns onto the pool from any thread.
    #[must_use]
    pub fn handle(&self) -> &Handle {
        self.0.handle()
    }
}

/// A tick at a steady interval, the first one a whole interval from now.
///
/// A stalled runtime must not produce a burst. Tokio's default is `Burst`,
/// which delivers every tick the stall swallowed as fast as it can once
/// things recover: a laptop closed for an hour with `every 5min` running would
/// wake to twelve back-to-back refreshes, which for a polling timer means
/// twelve back-to-back requests. `Skip` resumes at the steady cadence, which
/// is what "every five minutes" means.
#[cfg(all(feature = "runtime-io", not(target_family = "wasm")))]
#[derive(Debug)]
pub struct Every(tokio::time::Interval);

#[cfg(all(feature = "runtime-io", not(target_family = "wasm")))]
impl Every {
    /// Ticks every `period`, which is not zero. Called inside the pool.
    #[must_use]
    pub fn new(period: std::time::Duration) -> Self {
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        Self(ticks)
    }

    /// Waits for the next tick.
    pub async fn tick(&mut self) {
        self.0.tick().await;
    }
}
