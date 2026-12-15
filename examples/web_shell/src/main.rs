//! Runs Web Shell. See `lib.rs` for what it is made of.
//!
//! From the repository root:
//!
//! ```text
//! cargo run -p web-shell
//! ```
//!
//! `--shot page.png` draws the shell headless instead, with the platform view
//! a placeholder, which is how the tests see it.

fn main() -> Result<(), byard::ByardError> {
    let app = web_shell::app();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(out) = args
        .iter()
        .position(|a| a == "--shot")
        .and_then(|i| args.get(i + 1))
    {
        return app.shot(out, &byard::Shot::after(0));
    }
    app.run()
}
