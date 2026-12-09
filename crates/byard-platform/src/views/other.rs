//! The platform-view host on platforms that do not have one yet.
//!
//! Linux gets a `wl_subsurface` host in #598 and Windows a `DirectComposition`
//! one in its own issue (RFC-0069 §3, §9). Until then a platform view creates
//! nothing here: the Rust half is never called, and the byld element still
//! lays out and draws its placeholder, so a program using one runs rather than
//! stopping on a host that cannot embed it.

// The stubs keep the signatures of the real backend, so the host code above
// compiles unchanged everywhere; some take `self` only for that.
#![allow(clippy::unused_self)]

use byard_core::render::{HostKind, HostParent, Placement};

/// No window to host anything in.
#[derive(Default)]
pub(super) struct Backend;

/// No OS view was ever made, so this is never constructed.
pub(super) struct HostView;

impl HostView {
    pub(super) fn place(&self, _placement: &Placement, _scale: f64) {}

    pub(super) fn parent(&self) -> HostParent {
        HostParent::new(std::ptr::NonNull::dangling(), HostKind::Layer)
    }

    pub(super) fn remove(&self) {}
}

impl Backend {
    pub(super) fn attach(&mut self, _window: &byard_core::WindowContext<'_>) {}

    pub(super) fn detach(&mut self) {}

    pub(super) fn scale(&self, _surface: byard_core::SurfaceId) -> f64 {
        1.0
    }

    pub(super) fn context(
        &self,
        _surface: byard_core::SurfaceId,
    ) -> Option<byard_core::WindowContext<'_>> {
        None
    }

    pub(super) fn make_host(&mut self, _surface: byard_core::SurfaceId) -> Option<HostView> {
        None
    }

    pub(super) fn begin(&self) {}

    pub(super) fn commit(&self) {}
}
