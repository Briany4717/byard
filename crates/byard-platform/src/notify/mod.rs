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

/// One piece of work for the event loop's thread, which is the only thread
/// `AppKit` may be called on.
pub(crate) struct MainTask(Box<dyn FnOnce() + Send>);

impl MainTask {
    /// Wraps `task`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn new(task: impl FnOnce() + Send + 'static) -> Self {
        Self(Box::new(task))
    }

    /// Runs it, on the thread it was sent to.
    pub(crate) fn run(self) {
        (self.0)();
    }
}

impl std::fmt::Debug for MainTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MainTask")
    }
}

/// Sends a [`MainTask`] to the event loop's thread.
pub(crate) type MainScheduler = Arc<dyn Fn(MainTask) + Send + Sync>;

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
pub(crate) type BridgeFactory = fn(&str, ClickSink, MainScheduler) -> Arc<dyn SystemBridge>;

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
/// application to the OS, `on_click` receiving the id of a notification the
/// user clicked and `on_main` running work on the event loop's thread where
/// the platform requires it.
pub(crate) fn bridge(
    app_id: &str,
    on_click: ClickSink,
    on_main: MainScheduler,
) -> Arc<dyn SystemBridge> {
    Arc::new(WithPanels(platform_bridge(app_id, on_click, on_main)))
}

/// The bridge for this platform, `app_id` naming the application to the OS,
/// `on_click` receiving the id of a notification the user clicked and
/// `on_main` running work on the event loop's thread where the platform
/// requires it.
#[cfg_attr(not(target_os = "macos"), allow(clippy::needless_pass_by_value))]
fn platform_bridge(
    app_id: &str,
    on_click: ClickSink,
    on_main: MainScheduler,
) -> Arc<dyn SystemBridge> {
    #[cfg(target_os = "macos")]
    {
        let _ = app_id;
        macos::install_click(on_click);
        macos::bridge(on_main)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = on_main;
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
        let _ = on_main;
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
        let _ = (app_id, on_click, on_main);
        unsupported::bridge()
    }
}
