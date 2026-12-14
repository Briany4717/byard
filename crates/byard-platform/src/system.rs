//! The platform bridge behind `System`'s native panels (RFC-0073 §5).
//!
//! The bridge is made once before the program starts and handed to the host
//! with [`PlatformHost::on_system_bridge`](byard_core::PlatformHost::on_system_bridge).
//! Hosts hold it as a [`BridgeFactory`] function pointer so an app that never
//! enabled `byard`'s `system` feature reaches none of `rfd`.

use std::sync::Arc;

use byard_core::bridge::BoxFuture;
use byard_core::cap::system::{PanelKind, PanelOptions, SystemBridge, SystemError};

/// What makes the bridge: [`bridge`] is the one a window host is given with
/// `with_system_bridge`. The host calls it through this pointer, so a program
/// whose app never asked for a bridge reaches none of the code behind it.
pub(crate) type BridgeFactory = fn() -> Arc<dyn SystemBridge>;

/// Native open, save and folder panels backed by `byard-core/dialogs`.
struct PanelBridge;

impl SystemBridge for PanelBridge {
    fn panel(
        &self,
        kind: PanelKind,
        opts: PanelOptions,
    ) -> BoxFuture<'static, Result<Vec<String>, SystemError>> {
        Box::pin(byard_core::cap::system::native_panel(kind, opts))
    }
}

/// The `System` bridge for native panels.
pub(crate) fn bridge() -> Arc<dyn SystemBridge> {
    Arc::new(PanelBridge)
}
