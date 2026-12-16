//! Plan, a floor plan you can furnish.
//!
//! All of it is `byld` (`src/main.byd`): the walls, the doors, the furniture
//! you drag about, the measurements that follow it, undo, and saving through
//! the `Store` capability. The Rust half only opens the window.

/// The app.
#[must_use]
pub fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Plan")
        .size(1200, 760)
}
