//! The clocks the engine reads (RFC-0082 §3).
//!
//! `std::time::Instant::now` and `SystemTime::now` panic on
//! `wasm32-unknown-unknown`, which has no system to ask. A page has
//! `performance.now()` and `Date`, which `web-time` reads behind the same
//! types. Everything in the engine and the interpreter that needs the time
//! names it here; on native targets these *are* the `std` types, so a host
//! that hands over a `std::time::Instant` is unaffected.

pub use std::time::Duration;

#[cfg(not(target_family = "wasm"))]
pub use std::time::{Instant, SystemTime, UNIX_EPOCH};
#[cfg(target_family = "wasm")]
pub use web_time::{Instant, SystemTime, UNIX_EPOCH};
