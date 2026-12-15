//! A platform view you can see: an OS surface Byard places but never draws
//! (RFC-0069 §3, §9).
//!
//! Run it from the repository root:
//!
//! ```text
//! cargo run -p platform-view-probe
//! ```
//!
//! The view in `probe` fills its host with a solid colour, rings it with a
//! one physical pixel border, and repaints on every resize. The program in
//! `src/main.byd` places it in the situations RFC-0069 has to get right: plain,
//! scrolling and clipping, under a `NavStack` transition, beside a button whose
//! width animates, and on a layer-shell `Panel`.

#![allow(
    unsafe_code,
    reason = "a platform view is the one place a program talks to Wayland and Xlib directly"
)]

mod probe;

#[cfg(test)]
mod tests;

use byard::App;

/// The example app, read from this directory.
#[must_use]
pub fn app() -> App {
    App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Platform view probe")
        .size(1100, 780)
        .platform_view::<probe::Probe>()
}
