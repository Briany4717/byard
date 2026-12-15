//! Web Shell, a browser whose chrome is Byard and whose page is a platform
//! view.
//!
//! The manifest declares the page element for the tools. The app registers
//! its WPE `WebKit` implementation from `byard-webview`.

/// The app, as `cargo run -p web-shell` starts it.
#[must_use]
pub fn app() -> byard::App {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Web Shell")
        .size(1100, 760)
        .platform_view::<byard_webview::WebView>()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shell_registers_web_navigation() {
        let _app = super::app();
        let info = byard_core::render::platform::info("WebView").expect("WebView is registered");
        let props: Vec<_> = info
            .props
            .iter()
            .map(|prop| (prop.name, prop.layout))
            .collect();
        assert_eq!(
            props,
            [("url", false), ("zoom", false), ("error_page", false)]
        );
        assert_eq!(
            info.events,
            [
                "open_tab",
                "context",
                "found",
                "favicon",
                "download_started",
                "download_progress",
                "download_finished",
                "download_failed",
                "load_failed",
                "security",
                "title",
                "progress",
                "navigated"
            ]
        );
        let commands: Vec<_> = info.commands.iter().map(|command| command.name).collect();
        assert_eq!(
            commands,
            [
                "back",
                "forward",
                "reload",
                "copy",
                "paste",
                "select_all",
                "find",
                "find_clear",
                "download",
                "cancel_download",
                "stop"
            ]
        );
    }
}
