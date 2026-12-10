//! Web Shell, a browser whose chrome is Byard and whose page is a platform
//! view.
//!
//! The app is the project in this directory: `byard.toml` declares the page
//! element for the tools that cannot link Rust, and [`webview`] is its Rust
//! half, registered by [`app`].

pub mod webview;

/// The app, as `cargo run -p web-shell` starts it.
#[must_use]
pub fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Web Shell")
        .size(1100, 760)
        .platform_view::<webview::WebView>()
}
