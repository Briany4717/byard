//! Runs Refraction Shell, a desktop shell whose apps are made of the shell.
//!
//! From the repository root, in a Wayland session:
//!
//! ```text
//! cargo run --release -p refraction-shell
//! ```
//!
//! Everything it shows is in the `.byd` files beside this one. Rust adds the
//! desktop's services and the page, which byld cannot draw.
//!
//! `--dev` follows those files while it runs.

fn main() -> Result<(), byard::ByardError> {
    let follows = std::env::args().any(|arg| arg == "--dev");
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Refraction Shell")
        .app_id("dev.byard.refraction-shell")
        .with(byard_desktop::services())
        .platform_view::<byard_webview::WebView>()
        .hot_reload(follows)
        .run()
}
