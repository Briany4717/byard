//! Plan. See `lib.rs` for what it is made of.
//!
//! Run it from the repository root:
//!
//! ```text
//! cargo run -p plan
//! ```
//!
//! Or draw it to a PNG without a window:
//!
//! ```text
//! cargo run -p plan -- --shot plan.png
//! ```
//!
//! `--dev` follows the app's own files, so an edit to `main.byd` applies to
//! the open window.

fn main() -> Result<(), byard::ByardError> {
    let app = plan::app();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--shot") {
        let out = args.get(i + 1).map_or("plan.png", String::as_str);
        // Makes the sofa 10 cm wider, so its width prints as fresh ink.
        let plan = byard::Shot::after(400).tap(1154.0, 172.0).wait(200);
        return app.shot(out, &plan);
    }
    app.hot_reload(args.iter().any(|a| a == "--dev")).run()
}
