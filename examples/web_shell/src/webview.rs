//! The page half of Web Shell: a platform view.
//!
//! Byard lays the element out and places the OS view it makes; the engine
//! inside that view is the platform's own (`WKWebView` on macOS, `WebView2` on
//! Windows, `WPE WebKit` on Linux). This crate links no engine, so the view keeps
//! the state a shell reads and leaves the inside of `host.parent()` to one.
//!
//! What it does show is the shape of a real one: props arrive only when they
//! change, the host tells it its size, and a view that unmounts is destroyed
//! (which is what a sleeping tab does).

use std::sync::atomic::{AtomicUsize, Ordering};

use byard::render::{Host, PhysicalSize, PlatformView, PlatformViewError};

/// How many page hosts are alive in this process. A sleeping tab is one fewer,
/// which is what its test watches.
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// How many page hosts are alive in this process.
#[must_use]
pub fn live_pages() -> usize {
    LIVE.load(Ordering::Relaxed)
}

/// The page element: an OS view Byard places.
///
/// Declared in `byard.toml` under `[platform_views.WebView]`, used from byld
/// like any element, and registered with `App::platform_view`.
#[byard::platform_view(name = "WebView")]
#[derive(Default)]
pub struct WebView {
    /// What the page shows.
    #[prop]
    url: String,
    /// The page's title, as the chrome shows it.
    #[prop]
    title: String,
    /// How far the page has loaded, from 0 to 1.
    #[prop]
    progress: f32,
    /// The host's size, once it has one.
    size: Option<PhysicalSize>,
    /// Whether the host exists, so dropping the view releases exactly one.
    hosted: bool,
}

impl PlatformView for WebView {
    fn create(&mut self, host: &mut Host<'_>) -> Result<(), PlatformViewError> {
        self.size = Some(host.size());
        self.hosted = true;
        LIVE.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn resized(&mut self, size: PhysicalSize, _host: &mut Host<'_>) {
        self.size = Some(size);
    }

    fn prop_changed(&mut self, name: &str, _host: &mut Host<'_>) {
        // A linked engine navigates on `url`, renames its document on `title`
        // and draws its bar on `progress`. Without one there is nothing to
        // tell, and the props are still kept for the shell's state.
        if name == "url" {
            self.progress = 0.1;
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        if self.hosted {
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WebView, live_pages};
    use byard::render::PlatformViewMeta;

    #[test]
    fn the_catalog_entry_is_the_element_the_manifest_declares() {
        let info = WebView::INFO;
        assert_eq!(info.name, "WebView");
        let props: Vec<(&str, bool)> = info.props.iter().map(|p| (p.name, p.layout)).collect();
        assert_eq!(
            props,
            [("url", false), ("title", false), ("progress", false)]
        );
    }

    #[test]
    fn nothing_is_hosted_before_an_element_mounts() {
        assert_eq!(live_pages(), 0);
    }
}
