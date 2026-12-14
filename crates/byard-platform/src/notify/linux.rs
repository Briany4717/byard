//! Notifications on Linux through the XDG Notification portal (RFC-0073 §5).
//!
//! The portal is reached over the session D-Bus by the client in `byard-core`
//! (the `System` capability's own platform half, beside its `xdg-open`
//! fallback). A click comes back on the D-Bus reader task and goes to the
//! host's sink.
//!
//! A dock or taskbar badge and a progress indicator have no equivalent on the
//! free desktop, so those methods answer `unsupported`; the RFC documents it.

use std::sync::Arc;

use byard_core::cap::system::SystemBridge;

use super::ClickSink;

/// The portal-backed bridge, `app_id` naming the app to the portal.
pub(crate) fn bridge(app_id: &str, on_click: ClickSink) -> Arc<dyn SystemBridge> {
    byard_core::cap::system::linux_notify_bridge(app_id.to_string(), on_click)
}

#[cfg(test)]
mod tests {
    use super::*;
    use byard_core::cap::system::SystemErrorKind;

    #[test]
    fn badge_and_progress_are_unsupported_on_linux() {
        let b = bridge("com.example.test", Arc::new(|_| {}));
        pollster::block_on(async {
            let badge_err = b.set_badge(Some("3".to_string())).await.unwrap_err();
            assert_eq!(badge_err.kind, SystemErrorKind::Unsupported);

            let progress_err = b.set_progress(Some(0.5)).await.unwrap_err();
            assert_eq!(progress_err.kind, SystemErrorKind::Unsupported);
        });
    }
}
