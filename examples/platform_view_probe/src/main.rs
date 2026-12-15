//! See `src/lib.rs` for what the picture shows.
//!
//! ```text
//! cargo run -p platform-view-probe
//! ```
//!
//! On a Wayland or X11 session the probe is a real OS surface. Elsewhere, or
//! with `BYARD_PLATFORM_VIEW=texture`, the element keeps Byard's placeholder and
//! the app still runs.

fn main() -> Result<(), byard::ByardError> {
    platform_view_probe::app().run()
}
