//! The platform bridge behind `System`'s notifications, dock or taskbar
//! badges and progress indicators (RFC-0073 §5).
//!
//! Each platform's module implements [`SystemBridge`] with the OS's own
//! facility, and hands a click back through the event loop's proxy as
//! [`UserEvent::NotificationClicked`](crate::UserEvent::NotificationClicked):
//!
//! - macOS: `UNUserNotificationCenter`, the dock tile's badge and a progress
//!   view drawn into its icon.
//! - Windows: toast notifications with the bundle's application id, the
//!   taskbar overlay icon and its progress indicator.
//! - Linux: the XDG Notification portal over D-Bus; a dock or taskbar badge has
//!   no equivalent and answers `unsupported`.
//!
//! The bridge is made once, when the event loop is, and handed to the host
//! with [`PlatformHost::on_system_bridge`](byard_core::PlatformHost::on_system_bridge)
//! before the program starts. Nothing here polls: a notification click is a
//! callback the OS makes, and the D-Bus reader waits on its socket.

use std::sync::Arc;

use byard_core::bridge::BoxFuture;
use byard_core::cap::system::{Notification, PanelKind, PanelOptions, SystemBridge, SystemError};

/// Where a notification click goes: the winit host posts it to its event loop,
/// the shell backend into its calloop loop.
pub(crate) type ClickSink = Arc<dyn Fn(String) + Send + Sync>;

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
)))]
mod unsupported;
#[cfg(target_os = "windows")]
mod windows;

/// Remembers the first window, which the taskbar badge and progress belong to
/// (Windows; the dock is the app's on macOS and there is no badge elsewhere).
pub(crate) fn set_main_window(window: &winit::window::Window) {
    #[cfg(target_os = "windows")]
    windows::set_window(window);
    #[cfg(not(target_os = "windows"))]
    let _ = window;
}

/// What makes the bridge: [`bridge`] is the one a window host is given with
/// `with_system_bridge`. The host calls it through this pointer, so a program
/// whose app never asked for a bridge reaches none of the code behind it.
pub(crate) type BridgeFactory = fn(&str, ClickSink) -> Arc<dyn SystemBridge>;

/// The platform's bridge, with the native panels added: they are the same on
/// every platform (the `dialogs` feature of `byard-core`), so they are not
/// repeated in each backend.
struct WithPanels(Arc<dyn SystemBridge>);

impl SystemBridge for WithPanels {
    fn notify(&self, notification: Notification) -> BoxFuture<'static, Result<(), SystemError>> {
        self.0.notify(notification)
    }

    fn set_badge(&self, text: Option<String>) -> BoxFuture<'static, Result<(), SystemError>> {
        self.0.set_badge(text)
    }

    fn set_progress(&self, fraction: Option<f64>) -> BoxFuture<'static, Result<(), SystemError>> {
        self.0.set_progress(fraction)
    }

    fn panel(
        &self,
        kind: PanelKind,
        opts: PanelOptions,
    ) -> BoxFuture<'static, Result<Vec<String>, SystemError>> {
        Box::pin(byard_core::cap::system::native_panel(kind, opts))
    }
}

/// The `System` bridge for this platform and the panels, `app_id` naming the
/// application to the OS and `on_click` receiving the id of a notification the
/// user clicked. Work that must run on the event loop's thread goes through
/// [`on_main`](crate::on_main), the queue every host drains.
pub(crate) fn bridge(app_id: &str, on_click: ClickSink) -> Arc<dyn SystemBridge> {
    Arc::new(WithPanels(platform_bridge(app_id, on_click)))
}

/// The bridge for this platform, `app_id` naming the application to the OS and
/// `on_click` receiving the id of a notification the user clicked.
fn platform_bridge(app_id: &str, on_click: ClickSink) -> Arc<dyn SystemBridge> {
    #[cfg(target_os = "macos")]
    {
        let _ = app_id;
        macos::install_click(on_click);
        macos::bridge()
    }
    #[cfg(target_os = "windows")]
    {
        windows::bridge(app_id, on_click)
    }
    #[cfg(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        linux::bridge(app_id, on_click)
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        let _ = (app_id, on_click);
        unsupported::bridge()
    }
}
