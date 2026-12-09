//! The platform-view host on platforms that do not have one yet.
//!
//! Windows gets a `DirectComposition` host in its own issue (RFC-0069 §3). Until
//! then a platform view creates nothing here: the Rust half is never called,
//! and the byld element still lays out and draws its placeholder, so a program
//! using one runs rather than stopping on a host that cannot embed it.

#![allow(clippy::unused_self)]

use byard_core::render::{HostKind, HostParent, Placement};

/// No window to host anything in.
#[derive(Default)]
pub(super) struct Backend;

/// No OS view was ever made, so this is never constructed.
pub(super) struct HostView;

impl HostView {
    pub(super) fn place(&self, _placement: &Placement, _scale: f64) {}

    /// Nothing was placed in a platform transaction, so nothing is left to
    /// apply after the present.
    pub(super) fn after_present(&self) {}

    pub(super) fn parent(&self) -> HostParent {
        HostParent::new(std::ptr::NonNull::dangling(), HostKind::Layer)
    }

    pub(super) fn remove(&self) {}
}

impl Backend {
    pub(super) fn attach(&mut self, _window: &byard_core::WindowContext<'_>) {}

    pub(super) fn detach(&mut self, _window: &byard_core::WindowContext<'_>) {}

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

    pub(super) fn commit_surface(&self, _surface: byard_core::SurfaceId) {}
}
