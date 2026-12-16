//! Pulse. See `lib.rs` for what it is made of.
//!
//! Run it from the repository root:
//!
//! ```text
//! cargo run -p pulse
//! ```
//!
//! Or draw it to a PNG without a window:
//!
//! ```text
//! cargo run -p pulse -- --shot pulse.png
//! ```
//!
//! `--dev` follows the app's own files, so an edit to `main.byd` applies to
//! the open window.

fn main() -> Result<(), byard::ByardError> {
    let app = pulse::app();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--shot") {
        let out = args.get(i + 1).map_or("pulse.png", String::as_str);
        // Taken while the title and the tempo are still fresh ink.
        let plan = byard::Shot::after(600);
        return app.shot(out, &plan);
    }
    app.hot_reload(args.iter().any(|a| a == "--dev")).run()
}
