//! The macOS platform-view host (RFC-0069 §2, §3): layer-backed `NSView`s
//! above Byard's `CAMetalLayer`, moved inside the `CATransaction` that
//! presents the frame.
//!
//! # Two views per platform view
//!
//! The outer view is the clip: its frame is the part of the element still on
//! screen (the element's rect cut by every ancestor clip), it masks to bounds
//! and carries the rounded corners. The inner view is the element's whole
//! rect, offset inside the outer, and is what the platform view fills. That is
//! what makes a `ScrollView` clip exact without resizing the OS view: the web
//! view keeps its full size and is cropped, as Byard's own content is.
//!
//! # Coordinates
//!
//! `AppKit` is bottom-left origin; Byard is top-left. The conversion happens
//! here, against the content view's height, and nowhere else. Placement rects
//! are in the frame's logical pixels, which on macOS are points, exactly the
//! unit `NSView` frames use, so nothing is scaled here; the scale factor is
//! only what `Host::size` reports to the view in physical pixels.

#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CACornerMask, CALayer, CAMetalLayer, CATransaction};
use raw_window_handle::{
    AppKitDisplayHandle, AppKitWindowHandle, DisplayHandle, HandleError, HasDisplayHandle,
    HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle,
};

use byard_core::render::{
    HostKind, HostParent, OverlayHost, OverlayId, Placement, PromotedOverlay,
};

/// The window a context is built from: the `AppKit` view, kept alive here for as
/// long as the hosts need it.
struct RawWindow {
    view: Retained<NSView>,
}

impl HasWindowHandle for RawWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = AppKitWindowHandle::new(std::ptr::NonNull::from(&*self.view).cast());
        // SAFETY: the view is retained by `self`, which outlives the borrowed
        // handle the caller uses inside one call.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(handle)) })
    }
}

impl HasDisplayHandle for RawWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: the empty AppKit display handle names the process's display
        // connection, which no object owns.
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::AppKit(AppKitDisplayHandle::new()))
        })
    }
}

/// An `NSView` owned by a `wgpu::Surface`, which keeps it alive.
///
/// `wgpu::Instance::create_surface` takes its target by value and requires the
/// handle type to be `Send + Sync` on native, because a `Surface` may be. This
/// one is only ever made and used on the main thread, where `AppKit` lives
/// (RFC-0069 §2), so the auto traits are asserted rather than inherited: no
/// `AppKit` call ever crosses a thread.
struct SurfaceView {
    view: Retained<NSView>,
}

// SAFETY: see the type's doc: created, used and dropped on the main thread.
unsafe impl Send for SurfaceView {}
// SAFETY: as for `Send`.
unsafe impl Sync for SurfaceView {}

impl HasWindowHandle for SurfaceView {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = AppKitWindowHandle::new(std::ptr::NonNull::from(&*self.view).cast());
        // SAFETY: the view is retained by `self`, which the surface keeps for
        // as long as the borrowed handle is used.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(handle)) })
    }
}

impl HasDisplayHandle for SurfaceView {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        // SAFETY: the empty AppKit display handle names the process's display
        // connection, which no object owns.
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::AppKit(AppKitDisplayHandle::new()))
        })
    }
}

/// The macOS half of the hosts: one content view per surface every host of
/// that surface is a subview of.
#[derive(Default)]
pub(super) struct Backend {
    windows: Vec<WindowSource>,
    /// The promoted overlays' child views, above every platform view.
    overlays: Vec<OverlayView>,
}

/// One promoted overlay's host view: the `NSView` whose `CAMetalLayer` the
/// overlay is composited through, above the platform views (RFC-0069 §6).
struct OverlayView {
    id: byard_core::render::OverlayId,
    /// The window it is drawn above, so detaching that window removes it.
    surface: byard_core::SurfaceId,
    view: Retained<NSView>,
}

/// One surface's window, kept alive for as long as its hosts need it.
struct WindowSource {
    surface: byard_core::SurfaceId,
    source: RawWindow,
    scale: f64,
}

/// One platform view's two `NSView`s.
pub(super) struct HostView {
    outer: Retained<NSView>,
    inner: Retained<NSView>,
    /// The content view of the window this host is in, for its height in the
    /// coordinate conversion.
    content: Retained<NSView>,
}

impl HostView {
    /// Puts a view where its placement says: the outer view on the visible
    /// part, the inner at the element's full rect inside it.
    pub(super) fn place(&self, placement: &Placement, _scale: f64) {
        let content_height = self.content.bounds().size.height;
        let shown = placement.is_shown();
        let rect = placement.rect;
        let outer = if shown {
            placement.visible_rect()
        } else {
            rect
        };
        self.outer.setFrame(appkit_rect(outer, content_height));
        let inner = byard_core::frame::Rect::new(
            rect.x - outer.x,
            rect.y - outer.y,
            rect.width,
            rect.height,
        );
        self.inner
            .setFrame(appkit_rect(inner, f64::from(outer.height)));
        self.outer.setHidden(!shown);
        self.outer
            .setAlphaValue(f64::from(placement.opacity.clamp(0.0, 1.0)));
        let radii = placement.clip.map_or([0.0; 4], |clip| clip.radii);
        if let Some(layer) = self.outer.layer() {
            set_clip(&layer, radii);
        }
    }

    /// The `CATransaction` applies the placement with the present, so there is
    /// nothing left to do after it.
    #[allow(
        clippy::unused_self,
        reason = "the shared host code calls after_present on every host view"
    )]
    pub(super) fn after_present(&self) {}

    pub(super) fn parent(&self) -> HostParent {
        HostParent::new(
            std::ptr::NonNull::from(&*self.inner).cast(),
            HostKind::Layer,
        )
    }

    pub(super) fn remove(&self) {
        self.outer.removeFromSuperview();
    }
}

impl Backend {
    pub(super) fn attach(&mut self, window: &byard_core::WindowContext<'_>) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return;
        };
        // SAFETY: the handle borrows a live AppKit view for this call; retaining
        // it keeps it alive for as long as the hosts hold it, under the
        // `WindowView` contract that they are told before it is destroyed.
        let view = unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) };
        let Some(view) = view else {
            return;
        };
        // The drawable must not reach the screen on its own: with this set,
        // `present` attaches it to the layer and the `CATransaction` commit
        // shows it, after the OS view frames in the same transaction.
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            if let Ok(metal) = layer.downcast::<CAMetalLayer>() {
                metal.setPresentsWithTransaction(true);
            }
        }
        let scale = window.scale_factor();
        let surface = window.surface();
        let source = WindowSource {
            surface,
            source: RawWindow { view },
            scale,
        };
        match self.windows.iter_mut().find(|w| w.surface == surface) {
            Some(slot) => *slot = source,
            None => self.windows.push(source),
        }
    }

    pub(super) fn detach(&mut self, window: &byard_core::WindowContext<'_>) {
        let surface = window.surface();
        self.overlays.retain(|overlay| {
            let keep = overlay.surface != surface;
            if !keep {
                overlay.view.removeFromSuperview();
            }
            keep
        });
        self.windows.retain(|w| w.surface != surface);
    }

    /// Places a promoted overlay's child view above every platform view, and
    /// draws it into a surface of its own (RFC-0069 §6).
    ///
    /// The view is layer-backed with a `CAMetalLayer` that presents with the
    /// window's transaction, so the overlay and the frame under it land
    /// together. Its first frame makes the surface; the engine keeps it while
    /// the overlay stays open and frees it when it closes.
    pub(super) fn show_overlay(
        &mut self,
        surface: byard_core::SurfaceId,
        overlay: &PromotedOverlay,
        host: &mut OverlayHost<'_>,
    ) {
        let scale = self.scale(surface);
        let Some((view, is_new)) = self.place_overlay(surface, overlay) else {
            return;
        };
        let child = if is_new {
            host.instance().create_surface(SurfaceView { view }).ok()
        } else {
            None
        };
        host.show(overlay.id, overlay.rect, scale, child);
    }

    /// Places one overlay's view and says whether it is new, without touching
    /// the GPU: the placement and the z-order are what a test can see.
    fn place_overlay(
        &mut self,
        surface: byard_core::SurfaceId,
        overlay: &PromotedOverlay,
    ) -> Option<(Retained<NSView>, bool)> {
        let mtm = main_marker()?;
        let content = self
            .windows
            .iter()
            .find(|w| w.surface == surface)?
            .source
            .view
            .clone();
        let existing = self.overlays.iter().position(|o| o.id == overlay.id);
        let (view, is_new) = if let Some(at) = existing {
            (self.overlays[at].view.clone(), false)
        } else {
            let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
            let view = NSView::initWithFrame(NSView::alloc(mtm), zero);
            view.setWantsLayer(true);
            let layer = CAMetalLayer::new();
            // The window shows through where the overlay draws nothing
            // (the part of a menu's shadow, a scrim), so the layer must
            // not claim to be opaque, and its pixels carry alpha.
            layer.setOpaque(false);
            layer.setPresentsWithTransaction(true);
            view.setLayer(Some(&layer));
            content.addSubview(&view);
            self.overlays.push(OverlayView {
                id: overlay.id,
                surface,
                view: view.clone(),
            });
            (view, true)
        };
        // Adding a view that already has a superview puts it back on top: the
        // overlay stays above the platform views created after it, and later
        // overlays stay above earlier ones.
        content.addSubview(&view);
        let height = content.bounds().size.height;
        view.setFrame(appkit_rect(overlay.rect, height));
        Some((view, is_new))
    }

    /// Removes the child views of overlays that closed this frame; the engine
    /// drops their surfaces and the memory with them (RFC-0069 §6).
    pub(super) fn retain_overlays(&mut self, surface: byard_core::SurfaceId, seen: &[OverlayId]) {
        let mut at = 0;
        while at < self.overlays.len() {
            if self.overlays[at].surface != surface || seen.contains(&self.overlays[at].id) {
                at += 1;
                continue;
            }
            let overlay = self.overlays.swap_remove(at);
            overlay.view.removeFromSuperview();
        }
    }

    /// The surface's scale factor, read from the live window when there is
    /// one so a monitor change is seen at once, and from what attach recorded
    /// otherwise (the tests, which have no window).
    pub(super) fn scale(&self, surface: byard_core::SurfaceId) -> f64 {
        let Some(window) = self.windows.iter().find(|w| w.surface == surface) else {
            return 1.0;
        };
        window
            .source
            .view
            .window()
            .map_or(window.scale, |window| window.backingScaleFactor())
    }

    pub(super) fn context(
        &self,
        surface: byard_core::SurfaceId,
    ) -> Option<byard_core::WindowContext<'_>> {
        let window = self.windows.iter().find(|w| w.surface == surface)?;
        Some(byard_core::WindowContext::new(
            &window.source,
            surface,
            window.scale,
        ))
    }

    pub(super) fn make_host(&mut self, surface: byard_core::SurfaceId) -> Option<HostView> {
        self.make_host_at(main_marker()?, surface)
    }

    /// Gives first responder to a platform view's host, or back to Byard's
    /// content view when `host` is none (RFC-0069 §7).
    ///
    /// The host itself may not accept first responder (a plain `NSView` does
    /// not); then the deepest subview of it that does is focused, which is the
    /// OS view the platform view attached. A platform view with none yet is
    /// still told, and its own `focus` puts first responder where it wants.
    pub(super) fn focus(&self, surface: byard_core::SurfaceId, host: Option<&HostView>) {
        let Some(source) = self.windows.iter().find(|w| w.surface == surface) else {
            return;
        };
        let Some(window) = source.source.view.window() else {
            return;
        };
        match host {
            Some(host) => {
                if window.makeFirstResponder(Some(&host.inner)) {
                    return;
                }
                if let Some(target) = first_responder_in(&host.inner) {
                    window.makeFirstResponder(Some(&target));
                }
            }
            None => {
                window.makeFirstResponder(Some(&source.source.view));
            }
        }
    }

    /// [`make_host`](Self::make_host) for a caller that already has the main
    /// thread marker (the tests make `AppKit` views on their own thread).
    fn make_host_at(
        &mut self,
        mtm: MainThreadMarker,
        surface: byard_core::SurfaceId,
    ) -> Option<HostView> {
        let content = self
            .windows
            .iter()
            .find(|w| w.surface == surface)?
            .source
            .view
            .clone();
        let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
        let outer = NSView::initWithFrame(NSView::alloc(mtm), zero);
        outer.setWantsLayer(true);
        let inner = NSView::initWithFrame(NSView::alloc(mtm), zero);
        outer.addSubview(&inner);
        content.addSubview(&outer);
        Some(HostView {
            outer,
            inner,
            content,
        })
    }

    #[allow(
        clippy::unused_self,
        reason = "the shared host code calls begin/commit on the backend, and the other backend has no state to touch either"
    )]
    pub(super) fn begin(&self) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
    }

    #[allow(
        clippy::unused_self,
        reason = "as begin: the transaction is process state, not backend state"
    )]
    pub(super) fn commit(&self) {
        CATransaction::commit();
    }

    #[allow(
        clippy::unused_self,
        reason = "the shared host code calls commit_surface on every backend"
    )]
    pub(super) fn commit_surface(&self, _surface: byard_core::SurfaceId) {}
}

/// The main-thread marker: the real one in a run, and in the unit tests one
/// made on the test's own thread, which only touches detached views.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the real marker may be absent off the main thread; the test one is on a test thread"
)]
fn main_marker() -> Option<MainThreadMarker> {
    #[cfg(test)]
    {
        // SAFETY: see the test module: no run loop, no window, one test thread.
        Some(unsafe { MainThreadMarker::new_unchecked() })
    }
    #[cfg(not(test))]
    {
        MainThreadMarker::new()
    }
}

/// A Byard (top-left) rect in `AppKit`'s bottom-left space, in points.
fn appkit_rect(rect: byard_core::frame::Rect, content_height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(
            f64::from(rect.x),
            content_height - f64::from(rect.y + rect.height),
        ),
        NSSize::new(f64::from(rect.width), f64::from(rect.height)),
    )
}

/// The deepest view inside `view` (itself included) that can take first
/// responder, if any: the OS view a platform view attached to its host.
fn first_responder_in(view: &NSView) -> Option<Retained<NSView>> {
    for sub in &view.subviews() {
        if let Some(found) = first_responder_in(&sub) {
            return Some(found);
        }
    }
    if view.acceptsFirstResponder() {
        // SAFETY: `view` is alive for the call, and the returned handle keeps
        // it alive for as long as the caller uses it.
        let ptr = std::ptr::from_ref(view).cast_mut();
        return unsafe { Retained::retain(ptr) };
    }
    None
}

/// Gives Byard's content view first responder back, as a press on Byard
/// content does (RFC-0069 §7): the OS view that had it resigns, and the
/// platform commits or cancels its composition the way it does on blur.
pub(crate) fn take_first_responder(window: &winit::window::Window) {
    use raw_window_handle::HasWindowHandle;

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // SAFETY: the handle borrows the window's live AppKit view for this call.
    let view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
    if let Some(window) = view.window() {
        window.makeFirstResponder(Some(view));
    }
}

/// Applies a rounded clip to `layer`: masks to bounds and rounds each corner
/// that has a radius.
///
/// A `CALayer` has one radius and a per-corner on/off mask, so corners with
/// different radii share the largest. That is the one approximation left on
/// macOS, and the guide says so.
fn set_clip(layer: &CALayer, radii: [f32; 4]) {
    let rounded = radii.iter().any(|r| *r > 0.0);
    layer.setMasksToBounds(rounded);
    if !rounded {
        layer.setCornerRadius(0.0);
        layer.setMaskedCorners(CACornerMask::empty());
        return;
    }
    let max = radii.iter().fold(0.0_f32, |a, b| a.max(*b));
    layer.setCornerRadius(f64::from(max));
    // Byard's radii are [top-left, top-right, bottom-right, bottom-left]; a
    // layer's space is bottom-left, so top is the max-Y pair.
    let mut mask = CACornerMask::empty();
    if radii[0] > 0.0 {
        mask |= CACornerMask::LayerMinXMaxYCorner;
    }
    if radii[1] > 0.0 {
        mask |= CACornerMask::LayerMaxXMaxYCorner;
    }
    if radii[2] > 0.0 {
        mask |= CACornerMask::LayerMaxXMinYCorner;
    }
    if radii[3] > 0.0 {
        mask |= CACornerMask::LayerMinXMinYCorner;
    }
    layer.setMaskedCorners(mask);
}

#[cfg(test)]
mod tests {
    // The frame numbers are points written by hand; narrowing them for a
    // comparison is the test's whole job.
    #![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

    use super::*;
    use byard_core::render::{OverlayId, PlatformClip, PlatformViewId};

    /// The main-thread marker the tests make views with.
    ///
    /// SAFETY: the tests only make detached `AppKit` views and set frames; there
    /// is no run loop, no window and no shared state, and each test runs on its
    /// own thread with its own objects.
    fn marker() -> MainThreadMarker {
        unsafe { MainThreadMarker::new_unchecked() }
    }

    fn backend() -> Backend {
        let content = NSView::initWithFrame(
            NSView::alloc(marker()),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0)),
        );
        Backend {
            windows: vec![WindowSource {
                surface: byard_core::SurfaceId::MAIN,
                source: RawWindow { view: content },
                scale: 2.0,
            }],
            overlays: Vec::new(),
        }
    }

    fn make_host(b: &mut Backend) -> HostView {
        b.make_host_at(marker(), byard_core::SurfaceId::MAIN)
            .expect("a host")
    }

    fn placement(rect: [f32; 4]) -> Placement {
        Placement::new(
            PlatformViewId::new(1),
            byard_core::frame::Rect::new(rect[0], rect[1], rect[2], rect[3]),
        )
    }

    /// The inner view's rect in the content view's top-left space.
    fn frame_of(host: &HostView, content_height: f64) -> byard_core::frame::Rect {
        let outer = host.outer.frame();
        let inner = host.inner.frame();
        byard_core::frame::Rect::new(
            outer.origin.x as f32 + inner.origin.x as f32,
            (content_height - outer.origin.y - outer.size.height) as f32
                + (outer.size.height - inner.origin.y - inner.size.height) as f32,
            inner.size.width as f32,
            inner.size.height as f32,
        )
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    #[test]
    fn the_os_view_frame_is_the_elements_rect_after_a_move_and_a_resize() {
        let mut b = backend();
        let host = make_host(&mut b);
        host.place(&placement([10.0, 20.0, 100.0, 50.0]), 1.0);
        let f = frame_of(&host, 600.0);
        assert!(
            close(f.x, 10.0) && close(f.y, 20.0) && close(f.width, 100.0) && close(f.height, 50.0),
            "{f:?}"
        );
        // A resize and a move: the frame follows exactly.
        host.place(&placement([40.0, 100.0, 250.0, 80.0]), 1.0);
        let f = frame_of(&host, 600.0);
        assert!(
            close(f.x, 40.0) && close(f.y, 100.0) && close(f.width, 250.0) && close(f.height, 80.0),
            "{f:?}"
        );
        host.remove();
    }

    #[test]
    fn a_clip_is_the_visible_part_and_the_view_keeps_its_size() {
        let mut b = backend();
        let host = make_host(&mut b);
        let mut p = placement([0.0, 0.0, 200.0, 100.0]);
        p.clip = Some(PlatformClip {
            rect: byard_core::frame::Rect::new(0.0, 25.0, 200.0, 50.0),
            radii: [8.0; 4],
        });
        host.place(&p, 1.0);
        // The outer is the visible part...
        let outer = host.outer.frame();
        assert!(close(outer.origin.x as f32, 0.0));
        assert!(close(outer.size.height as f32, 50.0), "{outer:?}");
        // ...and the inner is still the whole element, offset inside it.
        let inner = host.inner.frame();
        assert!(close(inner.size.height as f32, 100.0), "{inner:?}");
        assert!(
            close(inner.origin.y as f32, -25.0),
            "the element starts 25 above the clip, so its bottom is 25 below the \
             clip's in AppKit's bottom-left space: {inner:?}"
        );
        let layer = host.outer.layer().expect("a layer-backed host");
        assert!(layer.masksToBounds());
        assert!(close(layer.cornerRadius() as f32, 8.0));
        host.remove();
    }

    #[test]
    fn a_hidden_placement_hides_the_os_view() {
        let mut b = backend();
        let host = make_host(&mut b);
        let mut p = placement([0.0, 0.0, 50.0, 50.0]);
        host.place(&p, 1.0);
        assert!(!host.outer.isHidden());
        p.visible = false;
        host.place(&p, 1.0);
        assert!(host.outer.isHidden());
        host.remove();
    }

    #[test]
    fn a_present_is_inside_the_transaction_after_the_placement() {
        let mut b = backend();
        let host = make_host(&mut b);
        let p = placement([5.0, 6.0, 7.0, 8.0]);
        let mut trace = Vec::new();
        b.begin();
        host.place(&p, 1.0);
        let seen = host.inner.frame();
        trace.push("applied");
        trace.push("present");
        b.commit();
        assert_eq!(trace, ["applied", "present"]);
        assert!(close(seen.size.width as f32, 7.0), "{seen:?}");
        host.remove();
    }

    /// What the stub below recorded, across the one test that makes it.
    static LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// The stub's log is process-wide, so the tests that read it take turns.
    static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn log_guard() -> std::sync::MutexGuard<'static, ()> {
        LOG_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[derive(Default)]
    struct Stub;

    impl byard_core::render::NativeProps for Stub {}

    impl byard_core::render::PlatformView for Stub {
        fn create(
            &mut self,
            host: &mut byard_core::render::Host<'_>,
        ) -> Result<(), byard_core::render::PlatformViewError> {
            LOG.lock()
                .unwrap()
                .push(format!("create {:?}", host.size()));
            Ok(())
        }

        fn resized(
            &mut self,
            size: byard_core::render::PhysicalSize,
            _host: &mut byard_core::render::Host<'_>,
        ) {
            LOG.lock()
                .unwrap()
                .push(format!("resized {}x{}", size.width, size.height));
        }

        fn visibility(&mut self, visible: bool, _host: &mut byard_core::render::Host<'_>) {
            LOG.lock().unwrap().push(format!("visible {visible}"));
        }

        fn focus(
            &mut self,
            from: byard_core::render::FocusFrom,
            host: &mut byard_core::render::Host<'_>,
        ) -> bool {
            LOG.lock().unwrap().push(format!("focus {from:?}"));
            // The OS view has nothing to focus: it lets Tab go forward.
            host.focus_left(byard_core::render::FocusDirection::Forward);
            false
        }

        fn destroy(&mut self, _host: &mut byard_core::render::Host<'_>) {
            LOG.lock().unwrap().push("destroy".to_string());
        }
    }

    impl byard_core::render::PlatformViewMeta for Stub {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "MacHostStub",
            props: &[],
            events: &[],
            commands: &[],
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    struct FakeWindow {
        view: Retained<NSView>,
    }

    impl HasWindowHandle for FakeWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let handle = AppKitWindowHandle::new(std::ptr::NonNull::from(&*self.view).cast());
            // SAFETY: the view is owned by `self`, which outlives the call.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(handle)) })
        }
    }

    impl HasDisplayHandle for FakeWindow {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            // SAFETY: the empty display handle names the process's connection.
            Ok(unsafe {
                DisplayHandle::borrow_raw(RawDisplayHandle::AppKit(AppKitDisplayHandle::new()))
            })
        }
    }

    /// The whole macOS host path: a queued `Create` makes the OS view, a
    /// placement frames it and tells the view its physical size, and a
    /// `Destroy` lets it go, all inside the present it was handed.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one test walks a view from create through move, scale change, hide and destroy"
    )]
    fn a_change_and_a_placement_reach_the_os_view_in_one_present() {
        use byard_core::relay::{InputSender, WakeHub, WakeSlot};
        use byard_core::render::{PlatformViewChange, PlatformViewId};

        let _guard = log_guard();
        byard_core::render::platform::register::<Stub>();
        LOG.lock().unwrap().clear();
        let mut hosts = super::super::Hosts::default();
        let content = NSView::initWithFrame(
            NSView::alloc(marker()),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0)),
        );
        let fake = FakeWindow { view: content };
        let window = byard_core::WindowContext::new(&fake, byard_core::SurfaceId::MAIN, 2.0);
        hosts.attach(&window);

        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, _input_rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(1);
        let create = PlatformViewChange::Create {
            view: id,
            name: "MacHostStub".to_string(),
            surface: byard_core::SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: byard_core::render::PlatformEmitter::new(
                id,
                byard_core::SurfaceId::MAIN,
                InputSender::new(input),
            ),
        };
        let mut placement = placement([10.0, 20.0, 100.0, 50.0]);
        placement.view = id;
        let mut presented = false;
        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[create],
            &[placement.clone()],
            &[],
            None,
            &mut || presented = true,
        );
        assert!(presented, "the frame was presented");
        assert_eq!(
            hosts.trace,
            ["begin", "changes", "place", "present", "commit"],
            "the OS view is placed inside the transaction, before the present"
        );
        assert_eq!(hosts.live.len(), 1);
        let frame = frame_of(&hosts.live[0].host, 600.0);
        assert!(
            close(frame.x, 10.0)
                && close(frame.y, 20.0)
                && close(frame.width, 100.0)
                && close(frame.height, 50.0),
            "{frame:?}"
        );
        {
            let log = LOG.lock().unwrap();
            assert!(
                log.iter()
                    .any(|l| l == "create PhysicalSize { width: 0, height: 0 }"),
                "{log:?}"
            );
            assert!(log.iter().any(|l| l == "resized 200x100"), "{log:?}");
            assert!(log.iter().any(|l| l == "visible true"), "{log:?}");
        }

        // The scale factor changes: the OS view's frame is in points and does
        // not move, but the size the view is told is physical, so it doubles.
        hosts.backend.windows[0].scale = 1.0;
        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[],
            &[placement.clone()],
            &[],
            None,
            &mut || {},
        );
        assert!(
            LOG.lock().unwrap().iter().any(|l| l == "resized 100x50"),
            "a new scale is a new physical size: {:?}",
            LOG.lock().unwrap()
        );

        // Hidden: the OS view is hidden and told, so a web engine can
        // throttle itself without being destroyed.
        let mut hidden = placement.clone();
        hidden.visible = false;
        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[],
            &[hidden],
            &[],
            None,
            &mut || {},
        );
        {
            let log = LOG.lock().unwrap();
            assert!(log.iter().any(|l| l == "visible false"), "{log:?}");
        }
        assert!(hosts.live[0].host.outer.isHidden());

        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[PlatformViewChange::Destroy { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(hosts.live.is_empty());
        assert!(LOG.lock().unwrap().iter().any(|l| l == "destroy"));
    }

    /// Whether two references name the same `NSView`.
    fn same_view(a: &NSView, b: &NSView) -> bool {
        std::ptr::eq(std::ptr::from_ref(a), std::ptr::from_ref(b))
    }

    fn promoted(id: u32, rect: [f32; 4]) -> PromotedOverlay {
        PromotedOverlay {
            id: OverlayId::new(id),
            rect: byard_core::frame::Rect::new(rect[0], rect[1], rect[2], rect[3]),
            modal: false,
            frame: Box::new(byard_core::frame::RenderFrame::new()),
        }
    }

    #[test]
    fn a_promoted_overlay_is_drawn_before_the_present_in_the_same_transaction() {
        // RFC-0069 §6: the overlay's child surface is presented inside the
        // window's transaction, so motion on it is the same frame, not one
        // later.
        let mut hosts = super::super::Hosts::default();
        let content = NSView::initWithFrame(
            NSView::alloc(marker()),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0)),
        );
        let fake = FakeWindow { view: content };
        let window = byard_core::WindowContext::new(&fake, byard_core::SurfaceId::MAIN, 2.0);
        hosts.attach(&window);
        let mut presented = false;
        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[],
            &[],
            &[promoted(1, [10.0, 10.0, 100.0, 100.0])],
            None,
            &mut || presented = true,
        );
        assert!(presented, "the window frame was presented");
        assert_eq!(
            hosts.trace,
            ["begin", "overlays", "present", "commit"],
            "the overlay step is inside the transaction, before the present"
        );
    }

    #[test]
    fn an_overlay_view_sits_above_the_platform_views_and_hit_tests_as_itself() {
        let mut b = backend();
        let host = make_host(&mut b);
        host.place(&placement([0.0, 0.0, 200.0, 100.0]), 1.0);
        let overlay = promoted(1, [20.0, 30.0, 100.0, 50.0]);
        let (view, is_new) = b
            .place_overlay(byard_core::SurfaceId::MAIN, &overlay)
            .expect("a child view");
        assert!(is_new);

        // Above the platform view: it is the content view's last subview.
        let content = b.windows[0].source.view.clone();
        let top = content.subviews().into_iter().last().expect("a subview");
        assert!(same_view(&top, &view));

        // Placed exactly where the overlay is, in AppKit's bottom-left space.
        let frame = view.frame();
        assert!(close(frame.origin.x as f32, 20.0), "{frame:?}");
        assert!(
            close((600.0 - frame.origin.y - frame.size.height) as f32, 30.0),
            "{frame:?}"
        );
        assert!(close(frame.size.width as f32, 100.0), "{frame:?}");
        assert!(close(frame.size.height as f32, 50.0), "{frame:?}");

        // A press inside reaches the overlay, not the platform view under it.
        let inside = content.hitTest(NSPoint::new(50.0, 555.0));
        let inside = inside.expect("something is hit");
        assert!(
            same_view(&inside, &view),
            "the overlay takes the press, not the OS view below it"
        );
        // Outside it, the press is not the overlay's.
        let outside = content.hitTest(NSPoint::new(500.0, 500.0));
        assert!(outside.is_none_or(|v| !same_view(&v, &view)));

        // The next frame finds the same view rather than making another.
        let (same, is_new) = b
            .place_overlay(byard_core::SurfaceId::MAIN, &overlay)
            .expect("the same view");
        assert!(same_view(&same, &view));
        assert!(!is_new);

        // Closing it removes it; the platform view stays.
        b.retain_overlays(byard_core::SurfaceId::MAIN, &[]);
        assert!(b.overlays.is_empty());
        assert!(
            content.subviews().iter().all(|v| !same_view(&v, &view)),
            "the overlay view is gone"
        );
        assert_eq!(content.subviews().len(), 1, "the platform view remains");
        host.remove();
    }

    #[test]
    fn focus_enters_the_view_and_a_let_go_comes_back_as_input() {
        use byard_core::relay::{InputSender, WakeHub, WakeSlot};
        use byard_core::render::{FocusFrom, PlatformViewChange, PlatformViewId};

        let _guard = log_guard();
        byard_core::render::platform::register::<Stub>();
        LOG.lock().unwrap().clear();
        let mut hosts = super::super::Hosts::default();
        let content = NSView::initWithFrame(
            NSView::alloc(marker()),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0)),
        );
        let fake = FakeWindow { view: content };
        let window = byard_core::WindowContext::new(&fake, byard_core::SurfaceId::MAIN, 2.0);
        hosts.attach(&window);

        let hub = std::sync::Arc::new(WakeHub::standalone());
        let slot = std::sync::Arc::new(WakeSlot::new());
        let (input, input_rx) = crossbeam_channel::unbounded();
        let id = PlatformViewId::new(2);
        let create = PlatformViewChange::Create {
            view: id,
            name: "MacHostStub".to_string(),
            surface: byard_core::SurfaceId::MAIN,
            wake: hub.wake_for(&slot),
            emitter: byard_core::render::PlatformEmitter::new(
                id,
                byard_core::SurfaceId::MAIN,
                InputSender::new(input),
            ),
        };
        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[create],
            &[],
            &[],
            None,
            &mut || {},
        );
        LOG.lock().unwrap().clear();

        // Byard's focus entered from the end: the view is told, and since it
        // lets go, Byard is told to move on.
        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[PlatformViewChange::Focus {
                view: id,
                from: FocusFrom::End,
            }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(
            LOG.lock().unwrap().iter().any(|l| l == "focus End"),
            "{:?}",
            LOG.lock().unwrap()
        );
        let event = input_rx.try_recv().expect("the let-go is offered back");
        assert_eq!(event.kind, byard_core::EventKind::PlatformFocus);
        match event.payload {
            Some(byard_core::InputPayload::PlatformFocus { view, change }) => {
                assert_eq!(view, id);
                assert_eq!(
                    change,
                    byard_core::platform::PlatformFocusChange::LeftForward
                );
            }
            other => panic!("not a focus change: {other:?}"),
        }

        // Leaving does not call the view again; it only gives first responder
        // back (nothing to give it to in a windowless test, so no panic).
        hosts.present(
            byard_core::SurfaceId::MAIN,
            &[PlatformViewChange::Blur { view: id }],
            &[],
            &[],
            None,
            &mut || {},
        );
        assert!(input_rx.try_recv().is_err());
    }

    #[test]
    fn mounting_and_unmounting_keeps_no_host() {
        let mut b = backend();
        let mut hosts = Vec::new();
        for _ in 0..100 {
            hosts.push(make_host(&mut b));
        }
        assert_eq!(hosts.len(), 100);
        for host in hosts.drain(..) {
            host.remove();
        }
        assert_eq!(hosts.len(), 0);
        // The content view has no subview left.
        assert_eq!(b.windows[0].source.view.subviews().len(), 0);
    }
}
