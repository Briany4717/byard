//! The X11 platform-view host (RFC-0069 §3, §9).
//!
//! Two child windows per platform view: the outer is the visible part of the
//! element and clips what it holds, the inner is the element's whole rect,
//! offset inside it, and is what the platform view fills. A child is clipped
//! to its parent by the server, so the outer does the job a layer mask does on
//! macOS without ever resizing the embedded view.
//!
//! X11 has no atomic commit: the two window moves of one placement are
//! separate requests, so the server may show one of them a frame before the
//! other. That is the one thing this host cannot make exact, and the guide
//! says so (RFC-0069 §3).
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use byard_core::render::{HostKind, HostParent, Placement};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WindowHandle, XlibDisplayHandle, XlibWindowHandle,
};
use x11_dl::xlib::{Display, Xlib};

use super::plan;

/// The loaded Xlib, shared by the backend and every host it made.
pub(super) struct Library {
    xlib: Xlib,
}

impl Library {
    /// Loads Xlib, or `None` where the system has no X11.
    pub(super) fn open() -> Option<Self> {
        Xlib::open().ok().map(|xlib| Self { xlib })
    }
}

/// Makes the clip and view windows of a platform view under `parent`.
pub(super) fn make_host(
    library: &Rc<Library>,
    window: &Window,
    scale: Rc<Cell<f64>>,
) -> Option<HostView> {
    let display = window.display.as_ptr().cast::<Display>();
    // SAFETY: the display is the one the window was made on, kept alive by
    // the window for as long as the host is told about it (RFC-0069 §1).
    unsafe {
        let xlib = &library.xlib;
        let outer = (xlib.XCreateSimpleWindow)(display, window.id, 0, 0, 1, 1, 0, 0, 0);
        if outer == 0 {
            return None;
        }
        let inner = (xlib.XCreateSimpleWindow)(display, outer, 0, 0, 1, 1, 0, 0, 0);
        if inner == 0 {
            (xlib.XDestroyWindow)(display, outer);
            return None;
        }
        // The inner stays mapped: unmapping the outer hides both, and
        // mapping it again shows the pair as they were.
        (xlib.XMapWindow)(display, inner);
        (xlib.XFlush)(display);
        Some(HostView {
            library: Rc::clone(library),
            display,
            outer,
            inner,
            scale,
            last: RefCell::new(None),
        })
    }
}

/// One X11 window a host lives in, from the raw handle.
#[derive(Clone, Copy)]
pub(super) struct Window {
    /// The Xlib display pointer the window belongs to.
    pub display: NonNull<c_void>,
    /// Its X window id.
    pub id: x11_dl::xlib::Window,
    /// The screen number, for the display handle.
    pub screen: i32,
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = XlibWindowHandle::new(self.id);
        // SAFETY: the X window is alive while the window it names is, which is
        // the contract of the context that hands it over (RFC-0069 §1).
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Xlib(raw)) })
    }
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = XlibDisplayHandle::new(Some(self.display), self.screen);
        // SAFETY: the display is owned by the window this handle came from
        // and outlives the call.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Xlib(raw)) })
    }
}

/// The clip and view windows of one platform view.
pub(in crate::views) struct HostView {
    library: Rc<Library>,
    display: *mut Display,
    outer: x11_dl::xlib::Window,
    inner: x11_dl::xlib::Window,
    /// The scale, updated when the window is attached again.
    scale: Rc<Cell<f64>>,
    /// The placement last applied, to send only what changed.
    last: RefCell<Option<plan::X11>>,
}

impl HostView {
    /// Moves the pair to `placement`: the clip window on the visible part,
    /// the view window at the element's whole rect inside it.
    pub(super) fn place(&self, placement: &Placement) {
        let frame = plan::x11(placement, self.scale.get());
        if self.last.borrow().as_ref() == Some(&frame) {
            return;
        }
        let xlib = &self.library.xlib;
        // SAFETY: the display is alive for the host's life, and both windows
        // were made on it; the calls are the ordinary geometry requests.
        unsafe {
            let display = self.display;
            (xlib.XMoveResizeWindow)(
                display,
                self.outer,
                frame.outer.x,
                frame.outer.y,
                frame.outer.width,
                frame.outer.height,
            );
            (xlib.XMoveResizeWindow)(
                display,
                self.inner,
                frame.inner.x,
                frame.inner.y,
                frame.inner.width,
                frame.inner.height,
            );
            if frame.shown {
                (xlib.XMapWindow)(display, self.outer);
            } else {
                (xlib.XUnmapWindow)(display, self.outer);
            }
            (xlib.XFlush)(display);
        }
        *self.last.borrow_mut() = Some(frame);
    }

    /// X11 has no transaction to finish: the moves were sent.
    #[allow(
        clippy::unused_self,
        reason = "the shared host code calls after_present on every host; X11 has nothing to do"
    )]
    pub(super) fn after_present(&self) {}

    pub(super) fn parent(&self) -> HostParent {
        let ptr = self.inner as *mut c_void;
        HostParent::new(
            NonNull::new(ptr).unwrap_or(NonNull::dangling()),
            HostKind::ChildWindow,
        )
    }

    pub(super) fn remove(&self) {
        let xlib = &self.library.xlib;
        // SAFETY: both windows were made on this display and are destroyed
        // once, when the host goes; the display outlives the host.
        unsafe {
            (xlib.XDestroyWindow)(self.display, self.inner);
            (xlib.XDestroyWindow)(self.display, self.outer);
            (xlib.XFlush)(self.display);
        }
    }
}

impl HostView {
    /// Gives the view window keyboard focus (RFC-0069 §7), when it is on
    /// screen: X refuses focus to a window that is not viewable, and Xlib's
    /// default answer to that error is to end the process.
    pub(super) fn focus(&self) {
        if self.last.borrow().is_some_and(|frame| frame.shown) {
            focus_viewable(&self.library, self.display, self.inner);
        }
    }
}

/// Gives keyboard focus back to Byard's own window (RFC-0069 §7), when it is
/// viewable, for the reason [`HostView::focus`] gives.
pub(super) fn focus_window(library: &Library, window: &Window) {
    focus_viewable(library, window.display.as_ptr().cast(), window.id);
}

/// `XSetInputFocus` on `window`, only when the server says it is viewable.
fn focus_viewable(library: &Library, display: *mut Display, window: x11_dl::xlib::Window) {
    let xlib = &library.xlib;
    let mut attributes = std::mem::MaybeUninit::<x11_dl::xlib::XWindowAttributes>::zeroed();
    // SAFETY: the display is alive and the window was made on it; X fills
    // the whole attributes struct when it succeeds, and focus is only asked
    // for once it said the window is viewable.
    unsafe {
        let viewable = (xlib.XGetWindowAttributes)(display, window, attributes.as_mut_ptr()) != 0
            && attributes.assume_init().map_state == x11_dl::xlib::IsViewable;
        if viewable {
            (xlib.XSetInputFocus)(
                display,
                window,
                x11_dl::xlib::RevertToParent,
                x11_dl::xlib::CurrentTime,
            );
            (xlib.XFlush)(display);
        }
    }
}

/// The child window of one promoted overlay (RFC-0069 §6): above the
/// platform views' windows, with a wgpu surface of its own that the engine
/// draws the overlay into.
pub(super) struct Overlay {
    library: Rc<Library>,
    window: Window,
}

/// Makes a promoted overlay's child window under `parent`, mapped and on top
/// of its siblings.
pub(super) fn make_overlay(library: &Rc<Library>, parent: &Window) -> Option<Overlay> {
    let display = parent.display.as_ptr().cast::<Display>();
    let xlib = &library.xlib;
    // SAFETY: the display is the one the parent was made on and outlives the
    // overlay, which the backend removes before it forgets the window.
    let id = unsafe {
        let id = (xlib.XCreateSimpleWindow)(display, parent.id, 0, 0, 1, 1, 0, 0, 0);
        if id == 0 {
            return None;
        }
        (xlib.XMapWindow)(display, id);
        (xlib.XFlush)(display);
        id
    };
    Some(Overlay {
        library: Rc::clone(library),
        window: Window { id, ..*parent },
    })
}

impl Overlay {
    /// Puts the window on the overlay's rect and raises it above its
    /// siblings: the platform views' windows, and the overlays placed before
    /// it this frame, so the frame's order is the stacking order.
    pub(super) fn place(&self, rect: byard_core::frame::Rect, scale: f64) {
        let whole = plan::overlay(rect, scale);
        let xlib = &self.library.xlib;
        let display = self.window.display.as_ptr().cast::<Display>();
        // SAFETY: the window was made on this display, which is alive for the
        // overlay's life; these are the ordinary geometry and stacking calls.
        unsafe {
            (xlib.XMoveResizeWindow)(
                display,
                self.window.id,
                whole.x,
                whole.y,
                whole.width,
                whole.height,
            );
            (xlib.XRaiseWindow)(display, self.window.id);
            (xlib.XFlush)(display);
        }
    }

    /// The window wgpu makes the overlay's surface for.
    pub(super) fn window(&self) -> Window {
        self.window
    }

    pub(super) fn remove(&self) {
        let display = self.window.display.as_ptr().cast::<Display>();
        // SAFETY: the window is destroyed once, when the overlay goes, on the
        // display it was made on.
        unsafe {
            (self.library.xlib.XDestroyWindow)(display, self.window.id);
            (self.library.xlib.XFlush)(display);
        }
    }
}

#[cfg(test)]
impl HostView {
    /// What the X server says the pair is: the outer and inner geometry and
    /// whether the outer is mapped. Only a test with a real server calls it.
    /// The view window, which is what takes focus.
    pub(super) fn inner(&self) -> x11_dl::xlib::Window {
        self.inner
    }

    /// The clip window, which is the one stacked among its siblings.
    pub(super) fn outer(&self) -> x11_dl::xlib::Window {
        self.outer
    }

    pub(super) fn geometry(&self) -> (plan::Whole, plan::Whole, bool) {
        let geometry = |window| {
            let mut root = 0;
            let mut x = 0;
            let mut y = 0;
            let mut width = 0;
            let mut height = 0;
            let mut border = 0;
            let mut depth = 0;
            // SAFETY: the display is alive and the window was made on it; the
            // out parameters are the types XGetGeometry takes.
            unsafe {
                (self.library.xlib.XGetGeometry)(
                    self.display,
                    window,
                    &raw mut root,
                    &raw mut x,
                    &raw mut y,
                    &raw mut width,
                    &raw mut height,
                    &raw mut border,
                    &raw mut depth,
                );
            }
            plan::Whole {
                x,
                y,
                width,
                height,
            }
        };
        let outer = geometry(self.outer);
        let inner = geometry(self.inner);
        let mut attributes = std::mem::MaybeUninit::<x11_dl::xlib::XWindowAttributes>::zeroed();
        // SAFETY: the display and window are alive, and X fills the whole
        // attributes struct when it succeeds.
        let mapped = unsafe {
            (self.library.xlib.XGetWindowAttributes)(
                self.display,
                self.outer,
                attributes.as_mut_ptr(),
            ) != 0
                && attributes.assume_init().map_state == x11_dl::xlib::IsViewable
        };
        (outer, inner, mapped)
    }
}

/// A mapped top-level window on a real X server, for the tests that need a
/// window to host views in, destroyed with its display when dropped.
#[cfg(test)]
pub(super) struct TestWindow {
    xlib: Xlib,
    display: *mut Display,
    pub(super) window: Window,
}

#[cfg(test)]
impl TestWindow {
    /// A `width` by `height` override-redirect window, mapped so it can take
    /// focus, or `None` without an X server.
    pub(super) fn open(width: u32, height: u32) -> Option<Self> {
        std::env::var_os("DISPLAY")?;
        let xlib = Xlib::open().ok()?;
        // SAFETY: a display opened here and closed on drop, and the ordinary
        // X calls on a window made on it.
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            let handle = NonNull::new(display.cast::<c_void>())?;
            let screen = (xlib.XDefaultScreen)(display);
            let root = (xlib.XDefaultRootWindow)(display);
            let id = (xlib.XCreateSimpleWindow)(display, root, 0, 0, width, height, 0, 0, 0);
            let mut attrs: x11_dl::xlib::XSetWindowAttributes = std::mem::zeroed();
            attrs.override_redirect = 1;
            (xlib.XChangeWindowAttributes)(
                display,
                id,
                x11_dl::xlib::CWOverrideRedirect,
                &raw mut attrs,
            );
            (xlib.XMapWindow)(display, id);
            (xlib.XSync)(display, 0);
            Some(Self {
                xlib,
                display,
                window: Window {
                    display: handle,
                    id,
                    screen,
                },
            })
        }
    }

    /// The window's children, bottom of the stack first.
    pub(super) fn children(&self) -> Vec<x11_dl::xlib::Window> {
        let mut root = 0;
        let mut parent = 0;
        let mut children = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: the window is alive on this display; the list X returns is
        // copied out and freed with XFree.
        unsafe {
            (self.xlib.XSync)(self.display, 0);
            if (self.xlib.XQueryTree)(
                self.display,
                self.window.id,
                &raw mut root,
                &raw mut parent,
                &raw mut children,
                &raw mut count,
            ) == 0
                || children.is_null()
            {
                return Vec::new();
            }
            let list = std::slice::from_raw_parts(children, count as usize).to_vec();
            (self.xlib.XFree)(children.cast());
            list
        }
    }

    /// The geometry of one of the window's children.
    pub(super) fn geometry(&self, window: x11_dl::xlib::Window) -> plan::Whole {
        let mut root = 0;
        let (mut x, mut y, mut width, mut height, mut border, mut depth) = (0, 0, 0, 0, 0, 0);
        // SAFETY: a live window of this display; the out parameters are the
        // types XGetGeometry takes.
        unsafe {
            (self.xlib.XSync)(self.display, 0);
            (self.xlib.XGetGeometry)(
                self.display,
                window,
                &raw mut root,
                &raw mut x,
                &raw mut y,
                &raw mut width,
                &raw mut height,
                &raw mut border,
                &raw mut depth,
            );
        }
        plan::Whole {
            x,
            y,
            width,
            height,
        }
    }

    /// The window that has keyboard focus.
    pub(super) fn focused(&self) -> x11_dl::xlib::Window {
        let mut focus = 0;
        let mut revert = 0;
        // SAFETY: the display is alive; the out parameters are the types
        // XGetInputFocus takes.
        unsafe {
            (self.xlib.XSync)(self.display, 0);
            (self.xlib.XGetInputFocus)(self.display, &raw mut focus, &raw mut revert);
        }
        focus
    }
}

#[cfg(test)]
impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: the window and display were made by `open` and are
        // destroyed once, here.
        unsafe {
            (self.xlib.XDestroyWindow)(self.display, self.window.id);
            (self.xlib.XCloseDisplay)(self.display);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct X11HostStub;

    impl byard_core::render::NativeProps for X11HostStub {}

    impl byard_core::render::PlatformView for X11HostStub {
        fn create(
            &mut self,
            _host: &mut byard_core::render::Host<'_>,
        ) -> Result<(), byard_core::render::PlatformViewError> {
            Ok(())
        }
    }

    impl byard_core::render::PlatformViewMeta for X11HostStub {
        const INFO: byard_core::render::PlatformViewInfo = byard_core::render::PlatformViewInfo {
            name: "X11HostStub",
            props: &[],
            events: &[],
            commands: &[],
        };

        fn create() -> Box<dyn byard_core::render::PlatformView> {
            Box::new(Self)
        }
    }

    /// The X11 host on a real server (the Xwayland of a headless session):
    /// the clip window takes the visible rect, the view window keeps the
    /// element's size and moves inside it, and a hide unmaps the pair. Without
    /// a display it does nothing, since no test can invent an X server.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one path through the whole host: create, clip, hide, destroy"
    )]
    fn an_x11_pair_follows_a_placement_on_a_real_server() {
        use byard_core::SurfaceId;
        use byard_core::frame::Rect;
        use byard_core::relay::{InputSender, WakeHub, WakeSlot};
        use byard_core::render::{PlatformEmitter, PlatformViewChange, PlatformViewId};
        use byard_core::window::WindowContext;

        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let xlib = Xlib::open().expect("Xlib");
        // SAFETY: a display opened here, closed at the end of the test, and
        // the ordinary X calls in between.
        unsafe {
            let display = (xlib.XOpenDisplay)(std::ptr::null());
            if display.is_null() {
                return;
            }
            let screen = (xlib.XDefaultScreen)(display);
            let root = (xlib.XDefaultRootWindow)(display);
            let parent = (xlib.XCreateSimpleWindow)(display, root, 0, 0, 400, 300, 0, 0, 0);
            let mut attrs: x11_dl::xlib::XSetWindowAttributes = std::mem::zeroed();
            attrs.override_redirect = 1;
            (xlib.XChangeWindowAttributes)(
                display,
                parent,
                x11_dl::xlib::CWOverrideRedirect,
                &raw mut attrs,
            );
            (xlib.XMapWindow)(display, parent);
            (xlib.XFlush)(display);

            let source = Window {
                display: std::ptr::NonNull::new(display.cast::<std::ffi::c_void>())
                    .expect("an X display"),
                id: parent,
                screen,
            };
            let window = WindowContext::new(&source, SurfaceId::MAIN, 2.0);
            let _guard = super::super::tests::test_guard();
            byard_core::render::platform::register::<X11HostStub>();
            let mut hosts = crate::views::Hosts::default();
            hosts.attach(&window);

            let hub = std::sync::Arc::new(WakeHub::standalone());
            let slot = std::sync::Arc::new(WakeSlot::new());
            let (input, _input_rx) = crossbeam_channel::unbounded();
            let id = PlatformViewId::new(2);
            let create = PlatformViewChange::Create {
                view: id,
                name: "X11HostStub".to_string(),
                surface: SurfaceId::MAIN,
                wake: hub.wake_for(&slot),
                emitter: PlatformEmitter::new(id, SurfaceId::MAIN, InputSender::new(input)),
            };
            let mut placement =
                byard_core::render::Placement::new(id, Rect::new(10.0, 20.0, 100.0, 50.0));
            hosts.present(
                SurfaceId::MAIN,
                &[create],
                &[placement.clone()],
                &[],
                None,
                &mut || {},
            );
            assert_eq!(hosts.live.len(), 1);
            {
                let host = hosts.live[0].host.as_x11().expect("an X11 host");
                let (outer, inner, mapped) = host.geometry();
                // Scale 2: the element is (20, 40, 200, 100) physical.
                assert_eq!(
                    outer,
                    plan::Whole {
                        x: 20,
                        y: 40,
                        width: 200,
                        height: 100
                    }
                );
                assert_eq!(
                    inner,
                    plan::Whole {
                        x: 0,
                        y: 0,
                        width: 200,
                        height: 100
                    }
                );
                assert!(mapped);
            }

            // A scroll clip: the clip window is the visible strip, the view
            // window is still the whole element, moved up inside it.
            placement.clip = Some(byard_core::render::PlatformClip::rectangular(Rect::new(
                0.0, 30.0, 200.0, 20.0,
            )));
            hosts.present(
                SurfaceId::MAIN,
                &[],
                &[placement.clone()],
                &[],
                None,
                &mut || {},
            );
            {
                let host = hosts.live[0].host.as_x11().expect("an X11 host");
                let (outer, inner, _) = host.geometry();
                assert_eq!(
                    outer,
                    plan::Whole {
                        x: 20,
                        y: 60,
                        width: 200,
                        height: 40
                    }
                );
                assert_eq!(
                    inner,
                    plan::Whole {
                        x: 0,
                        y: -20,
                        width: 200,
                        height: 100
                    }
                );
            }

            // Hidden: the clip window is unmapped, the pair kept.
            placement.visible = false;
            hosts.present(SurfaceId::MAIN, &[], &[placement], &[], None, &mut || {});
            {
                let host = hosts.live[0].host.as_x11().expect("an X11 host");
                assert!(!host.geometry().2, "a hidden host is unmapped");
            }

            hosts.present(
                SurfaceId::MAIN,
                &[PlatformViewChange::Destroy { view: id }],
                &[],
                &[],
                None,
                &mut || {},
            );
            assert!(hosts.live.is_empty());
            hosts.detach(&window);
            (xlib.XDestroyWindow)(display, parent);
            (xlib.XCloseDisplay)(display);
        }
    }
}
