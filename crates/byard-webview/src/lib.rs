//! A Byard platform view for web content, backed by WPE `WebKit` on Linux.

mod engine;
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod wpe;

use byard::render::{Host, PhysicalSize, PlatformView, PlatformViewError};
#[cfg(not(target_os = "linux"))]
use engine::Platform;
use engine::{Engine, PageCommand, PageInit};
#[cfg(target_os = "linux")]
use wpe::Platform;

/// A web page that Byard lays out and composites.
///
/// Register it with `App::platform_view::<WebView>()` and give it a `url`.
/// Set `zoom` to a positive scale (default `1.0`), and `error_page` to
/// `false` when the app draws its own page for a failed load instead of
/// `WebKit`'s (default `true`). The page emits `title`,
/// `progress`, `navigated`, `open_tab`, `context`, `found`, `favicon`,
/// `download_started`, `download_progress`, `download_finished`,
/// `download_failed`, `load_failed`, and `security`.
///
/// Commands include `back()`, `forward()`, `reload()`, `stop()`, `copy()`,
/// `paste()`, `select_all()`, `find(text, backwards)`, `find_clear()`,
/// `download(url)`, which downloads through the page's session and reports
/// it like any other download, and `cancel_download(id)`. Handle `open_tab(url)` by mounting a new `WebView`
/// with `url` so it adopts the related opener view.
///
/// On Linux, the first mount opens WPE `WebKit` 2.54 at runtime. If WPE or
/// GPU dma-buf import is unavailable, the page area draws a placeholder.
#[byard::platform_view(name = "WebView")]
pub struct WebView {
    #[prop]
    url: String,
    #[prop]
    zoom: f64,
    #[prop]
    error_page: bool,
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    open_tab: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    context: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    found: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    favicon: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    download_started: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    download_progress: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    download_finished: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    download_failed: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    load_failed: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    security: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    title: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    progress: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    navigated: (),
    visible: bool,
    engine: Platform,
    page: Option<<Platform as Engine>::Page>,
}

impl Default for WebView {
    fn default() -> Self {
        Self {
            url: String::new(),
            zoom: 1.0,
            error_page: true,
            open_tab: (),
            context: (),
            found: (),
            favicon: (),
            download_started: (),
            download_progress: (),
            download_finished: (),
            download_failed: (),
            load_failed: (),
            security: (),
            title: (),
            progress: (),
            navigated: (),
            visible: false,
            engine: Platform,
            page: None,
        }
    }
}

#[byard::commands]
impl PlatformView for WebView {
    fn uses_external_texture() -> bool {
        true
    }

    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        self.page = Some(self.engine.create(host, PageInit { url: &self.url })?);
        self.send(PageCommand::Zoom(self.zoom));
        self.send(PageCommand::ErrorPage(self.error_page));
        Ok(())
    }

    fn resized(&mut self, size: PhysicalSize, host: &mut Host<'_>) {
        if let Some(page) = &mut self.page {
            self.engine.resize(page, size, host.scale());
        }
    }

    fn visibility(&mut self, visible: bool, _host: &mut Host<'_>) {
        self.visible = visible;
        if let Some(page) = &mut self.page {
            self.engine.set_awake(page, visible);
        }
    }

    fn prop_changed(&mut self, name: &str, _host: &mut Host<'_>) {
        if name == "zoom" {
            self.send(PageCommand::Zoom(self.zoom));
        }
        if name == "error_page" {
            self.send(PageCommand::ErrorPage(self.error_page));
        }
        if name == "url"
            && let Some(page) = &mut self.page
        {
            self.engine.load(page, &self.url);
        }
    }

    fn destroy(&mut self, _host: &mut Host<'_>) {
        self.page = None;
    }

    #[command]
    fn back(&mut self) {
        self.send(PageCommand::Back);
    }

    #[command]
    fn forward(&mut self) {
        self.send(PageCommand::Forward);
    }

    #[command]
    fn reload(&mut self) {
        self.send(PageCommand::Reload);
    }

    #[command]
    fn copy(&mut self) {
        self.send(PageCommand::Copy);
    }
    #[command]
    fn paste(&mut self) {
        self.send(PageCommand::Paste);
    }
    #[command]
    #[byard(rename = "select_all")]
    fn select_all(&mut self) {
        self.send(PageCommand::SelectAll);
    }
    #[command]
    fn find(&mut self, text: String, backwards: bool) {
        self.send(PageCommand::Find(text, backwards));
    }
    #[command]
    #[byard(rename = "find_clear")]
    fn find_clear(&mut self) {
        self.send(PageCommand::FindClear);
    }
    #[command]
    fn download(&mut self, url: String) {
        self.send(PageCommand::Download(url));
    }
    #[command]
    #[byard(rename = "cancel_download")]
    fn cancel_download(&mut self, id: i64) {
        self.send(PageCommand::CancelDownload(id));
    }
    #[command]
    fn stop(&mut self) {
        self.send(PageCommand::Stop);
    }
}

impl WebView {
    fn send(&mut self, command: PageCommand) {
        if let Some(page) = &mut self.page {
            self.engine.command(page, command);
        }
    }
}
