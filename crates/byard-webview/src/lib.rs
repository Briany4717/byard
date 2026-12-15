//! A Byard platform view for web content, backed by WPE `WebKit` on Linux.

mod engine;
mod memory;
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod wpe;

pub use memory::pss_of_tree;

use byard::render::{Host, PhysicalSize, PlatformView, PlatformViewError};
#[cfg(not(target_os = "linux"))]
use engine::Platform;
use engine::{Engine, PageCommand, PageInit};
#[cfg(target_os = "linux")]
use wpe::Platform;

/// A web page that Byard lays out and composites.
///
/// Register it with `App::platform_view::<WebView>()` and give it a `url`.
/// The page emits `title`, `progress` and `navigated`. It accepts the
/// `back()`, `forward()`, `reload()` and `stop()` commands.
///
/// On Linux, the first mount opens WPE `WebKit` 2.54 at runtime. If WPE or
/// GPU dma-buf import is unavailable, the page area draws a placeholder.
#[byard::platform_view(name = "WebView")]
pub struct WebView {
    #[prop]
    url: String,
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    title: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    progress: (),
    #[event]
    #[expect(dead_code, reason = "declares the event for the platform view catalog")]
    navigated: (),
    engine: Platform,
    page: Option<<Platform as Engine>::Page>,
}

impl Default for WebView {
    fn default() -> Self {
        Self {
            url: String::new(),
            title: (),
            progress: (),
            navigated: (),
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
        Ok(())
    }

    fn resized(&mut self, size: PhysicalSize, host: &mut Host<'_>) {
        if let Some(page) = &mut self.page {
            self.engine.resize(page, size, host.scale());
        }
    }

    fn visibility(&mut self, visible: bool, _host: &mut Host<'_>) {
        if let Some(page) = &mut self.page {
            self.engine.set_awake(page, visible);
        }
    }

    fn prop_changed(&mut self, name: &str, _host: &mut Host<'_>) {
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
