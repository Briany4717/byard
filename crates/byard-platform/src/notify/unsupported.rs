//! The bridge on a platform with no notification center to reach: every
//! method answers `unsupported`, saying which platform (RFC-0073 §5).

use std::sync::Arc;

use byard_core::bridge::BoxFuture;
use byard_core::cap::system::{Notification, SystemBridge, SystemError};

struct NoBridge;

/// The `unsupported` answer, naming the platform.
fn unsupported(what: &str) -> SystemError {
    SystemError::unsupported(format!(
        "{what} is not supported on {}",
        std::env::consts::OS
    ))
}

impl SystemBridge for NoBridge {
    fn notify(&self, _notification: Notification) -> BoxFuture<'static, Result<(), SystemError>> {
        Box::pin(async { Err(unsupported("notifications")) })
    }

    fn set_badge(&self, _text: Option<String>) -> BoxFuture<'static, Result<(), SystemError>> {
        Box::pin(async { Err(unsupported("a dock or taskbar badge")) })
    }

    fn set_progress(&self, _fraction: Option<f64>) -> BoxFuture<'static, Result<(), SystemError>> {
        Box::pin(async { Err(unsupported("a dock or taskbar progress indicator")) })
    }
}

/// The bridge for this platform.
pub(crate) fn bridge() -> Arc<dyn SystemBridge> {
    Arc::new(NoBridge)
}
