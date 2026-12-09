//! The native window a view is drawn in (RFC-0069 §1).
//!
//! A view that draws in the window, and the controller that wants to place
//! something in it, needs the platform's own handle: an `NSView` on macOS, an
//! `HWND` on Windows, a `wl_surface` or an X11 window. [`WindowContext`] is
//! that handle, together with the surface it belongs to and the scale it is
//! drawn at.
//!
//! The handle is reached through [`raw_window_handle`]'s
//! [`HasWindowHandle`] and
//! [`HasDisplayHandle`], so a library
//! written against those traits (wgpu, a web view, a video layer, a printer)
//! takes it without knowing Byard.
//!
//! # The safety contract
//!
//! A [`WindowContext`] borrows the window it names. It exists only for the
//! duration of a call the main thread makes, and the handle it returns is
//! valid only inside that call:
//!
//! - The context is `!Send` and `!Sync`. It cannot be moved to another thread,
//!   which is what keeps `AppKit`, Win32 and the Wayland connection on the
//!   thread that owns them.
//! - It borrows from the call (`&WindowContext<'_>`), so a view cannot store
//!   it past the call that received it.
//! - A [`WindowView`] hears [`window_destroyed`](WindowView::window_destroyed)
//!   before the platform window is dropped, so its handle cannot dangle: the
//!   call that tells it still has a live window behind the context.
//! - Every accessor that reaches the platform checks the thread it was made
//!   on. A context used from another thread (only possible through unsafe
//!   code) answers [`HandleError::Unavailable`]
//!   rather than handing out a pointer.
//!
//! No `unsafe` is needed to implement or use this module: the raw handles are
//! made by the platform backend, where the existing `unsafe` lives, and a
//! borrowed handle is only ever forwarded.

use std::marker::PhantomData;
use std::thread::ThreadId;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};

use crate::SurfaceId;

/// A window that can give the raw handles a platform library takes.
///
/// Implemented for everything that already implements
/// [`HasWindowHandle`] and
/// [`HasDisplayHandle`], which is what
/// `winit`'s windows and Byard's Wayland surfaces do. The trait exists so a
/// [`WindowContext`] can borrow one of either without naming the concrete
/// backend in this crate.
pub trait WindowHandleSource: HasWindowHandle + HasDisplayHandle {}

impl<T: HasWindowHandle + HasDisplayHandle + ?Sized> WindowHandleSource for T {}

/// The window a surface is drawn in, as the main thread sees it (RFC-0069 §1).
///
/// A view receives it during the call that mounts it, or a controller asks for
/// one with [`byard::on_main`](https://docs.rs/byard/latest/byard/fn.on_main.html),
/// and uses it only inside that call. See the [module documentation](self) for
/// the full safety contract.
///
/// ```compile_fail
/// fn needs_send<T: Send>() {}
/// needs_send::<byard_core::window::WindowContext<'static>>();
/// ```
///
/// ```compile_fail
/// fn needs_sync<T: Sync>() {}
/// needs_sync::<byard_core::window::WindowContext<'static>>();
/// ```
pub struct WindowContext<'a> {
    source: &'a dyn WindowHandleSource,
    surface: SurfaceId,
    scale_factor: f64,
    owner: ThreadId,
    /// A raw pointer makes the context `!Send` and `!Sync` even if a future
    /// source happens to be both. The type is never dereferenced.
    not_shared: PhantomData<*const ()>,
}

impl<'a> WindowContext<'a> {
    /// The context of `source`, drawn as `surface` at `scale_factor`.
    ///
    /// Called by a platform host on its main thread. The context records that
    /// thread and refuses to hand out a handle from any other.
    #[must_use]
    pub fn new(source: &'a dyn WindowHandleSource, surface: SurfaceId, scale_factor: f64) -> Self {
        Self::new_on(source, surface, scale_factor, std::thread::current().id())
    }

    /// The context of `source` whose main thread is `owner`.
    ///
    /// A host that runs its event loop on a named thread (instead of the one
    /// that constructs the context) uses this; everyone else uses
    /// [`new`](Self::new). It exists so the thread check is exercisable: a
    /// context built on the wrong thread answers
    /// [`HandleError::Unavailable`] instead of a pointer.
    #[must_use]
    pub fn new_on(
        source: &'a dyn WindowHandleSource,
        surface: SurfaceId,
        scale_factor: f64,
        owner: ThreadId,
    ) -> Self {
        Self {
            source,
            surface,
            scale_factor,
            owner,
            not_shared: PhantomData,
        }
    }

    /// The surface this window draws.
    #[must_use]
    pub fn surface(&self) -> SurfaceId {
        self.surface
    }

    /// The OS scale factor the surface is drawn at.
    #[must_use]
    pub fn scale_factor(&self) -> f64 {
        self.scale_factor
    }

    /// Whether the context is being used on the thread it was made for.
    ///
    /// The type is `!Send`, so this is true for every context reached through
    /// safe code; it is the checked answer for a context someone moved with
    /// `unsafe`.
    #[must_use]
    pub fn is_on_owner_thread(&self) -> bool {
        std::thread::current().id() == self.owner
    }

    /// The window handle a platform library takes.
    ///
    /// Valid for as long as this context is borrowed, and only on its owner
    /// thread. On any other thread this answers
    /// [`HandleError::Unavailable`].
    ///
    /// # Errors
    ///
    /// [`HandleError::Unavailable`] on the wrong thread, or whatever the
    /// backend answers when it has no handle of a kind
    /// `raw-window-handle` can represent.
    pub fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.check_thread()?;
        self.source.window_handle()
    }

    /// The display handle a platform library takes.
    ///
    /// Valid for as long as this context is borrowed, and only on its owner
    /// thread. On any other thread this answers
    /// [`HandleError::Unavailable`].
    ///
    /// # Errors
    ///
    /// [`HandleError::Unavailable`] on the wrong thread, or whatever the
    /// backend answers when it has no handle of a kind
    /// `raw-window-handle` can represent.
    pub fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        self.check_thread()?;
        self.source.display_handle()
    }

    fn check_thread(&self) -> Result<(), HandleError> {
        if self.is_on_owner_thread() {
            Ok(())
        } else {
            Err(HandleError::Unavailable)
        }
    }
}

impl HasWindowHandle for WindowContext<'_> {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        WindowContext::window_handle(self)
    }
}

impl HasDisplayHandle for WindowContext<'_> {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        WindowContext::display_handle(self)
    }
}

/// One window a main-thread closure can ask for, by name (RFC-0069 §1).
///
/// A host builds these from the windows it has open and hands them to
/// `byard::on_main`'s closure. `name` is the element's `as` name, or the
/// window's title when it has none. `source` must outlive the entry.
pub struct WindowEntry<'a> {
    /// The `as` name the program gave the window, or its title.
    pub name: &'a str,
    /// The surface the window draws.
    pub surface: SurfaceId,
    /// The OS scale factor the window is drawn at.
    pub scale_factor: f64,
    /// The platform window itself.
    pub source: &'a dyn WindowHandleSource,
}

impl<'a> WindowEntry<'a> {
    /// An entry for `source`, named `name`.
    #[must_use]
    pub fn new(
        name: &'a str,
        surface: SurfaceId,
        scale_factor: f64,
        source: &'a dyn WindowHandleSource,
    ) -> Self {
        Self {
            name,
            surface,
            scale_factor,
            source,
        }
    }
}

/// The windows open when a main-thread closure runs (RFC-0069 §1).
///
/// Built by the platform host for one call and dropped after it, so every
/// [`WindowContext`] it hands out borrows a live window. [`get`](Self::get)
/// looks one up by its `as` name; `"main"` always finds
/// [`SurfaceId::MAIN`](crate::SurfaceId::MAIN), which is what the implicit
/// window of a program with no `Window` is called.
#[derive(Default)]
pub struct Windows<'a> {
    entries: Vec<WindowEntry<'a>>,
}

impl<'a> Windows<'a> {
    /// The windows these entries describe, in the order the host lists them.
    #[must_use]
    pub fn new(entries: Vec<WindowEntry<'a>>) -> Self {
        Self { entries }
    }

    /// The window called `name`, or the main window when `name` is `"main"`.
    ///
    /// `"main"` always means [`SurfaceId::MAIN`](crate::SurfaceId::MAIN), even
    /// when another window is named `main`; a program's implicit window is
    /// found by that name whatever its title is.
    ///
    /// The context borrows the host's window for as long as it is used; it is
    /// not kept by [`get`](Self::get).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<WindowContext<'_>> {
        let entry = if name == "main" {
            self.entries
                .iter()
                .find(|entry| entry.surface.is_main())
                .or_else(|| self.entries.iter().find(|entry| entry.name == name))?
        } else {
            self.entries.iter().find(|entry| entry.name == name)?
        };
        Some(WindowContext::new(
            entry.source,
            entry.surface,
            entry.scale_factor,
        ))
    }

    /// Every window, in the order the host lists them.
    pub fn iter(&self) -> impl Iterator<Item = WindowContext<'_>> + '_ {
        self.entries
            .iter()
            .map(|entry| WindowContext::new(entry.source, entry.surface, entry.scale_factor))
    }

    /// How many windows are open.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no window is open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A view the main thread tells about the window it is in (RFC-0069 §1).
///
/// A view that needs the native window implements this to receive its
/// [`WindowContext`] when its window is made and to hear that the window is
/// going before the platform window is dropped. The context is borrowed for
/// the call and cannot be stored: tie a platform object to the window here and
/// let it go in [`window_destroyed`](Self::window_destroyed), while the handle
/// is still valid.
///
/// It is called on the main thread, for every surface the host opens: a
/// program of several windows and panels calls it once per surface, and the
/// context's [`surface`](WindowContext::surface) says which.
///
/// Both methods have defaults, so a view that only draws has nothing to write.
pub trait WindowView {
    /// The view's window exists: attach whatever needs its native handle.
    fn window_attached(&mut self, _window: &WindowContext<'_>) {}

    /// The view's window is about to go: detach whatever holds its native
    /// handle, before the handle stops being valid.
    fn window_destroyed(&mut self, _window: &WindowContext<'_>) {}

    /// The view's surface was occluded or revealed by the windowing system.
    fn window_occluded(&mut self, _surface: SurfaceId, _occluded: bool) {}
}

/// The views a host tells about its windows (RFC-0069 §1).
///
/// A host with no views keeps an empty list and builds no
/// [`WindowContext`]. It is not `Send`: views live on the main thread.
#[derive(Default)]
pub struct WindowViews {
    views: Vec<Box<dyn WindowView>>,
}

impl WindowViews {
    /// No views, which is every program that uses none.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a view to tell.
    pub fn add(&mut self, view: impl WindowView + 'static) {
        self.views.push(Box::new(view));
    }

    /// Whether there is nothing to tell.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.views.is_empty()
    }

    /// Tells every view its window exists.
    pub fn attached(&mut self, window: &WindowContext<'_>) {
        for view in &mut self.views {
            view.window_attached(window);
        }
    }

    /// Tells every view its window is going, while `window` is still valid.
    pub fn destroyed(&mut self, window: &WindowContext<'_>) {
        for view in &mut self.views {
            view.window_destroyed(window);
        }
    }

    /// Tells every view that `surface` was occluded or revealed.
    pub fn occluded(&mut self, surface: SurfaceId, occluded: bool) {
        for view in &mut self.views {
            view.window_occluded(surface, occluded);
        }
    }
}
#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::thread::ThreadId;

    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
    };

    use super::*;

    /// A window that is not real: it records that its handle was asked for and
    /// answers the way a backend with no usable handle does. That is enough to
    /// tell "the context forwarded the call" from "the context refused".
    struct FakeWindow {
        alive: Arc<AtomicBool>,
        window_calls: Arc<AtomicU32>,
        display_calls: Arc<AtomicU32>,
    }

    impl HasWindowHandle for FakeWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            self.window_calls.fetch_add(1, Ordering::Relaxed);
            Err(HandleError::NotSupported)
        }
    }

    impl HasDisplayHandle for FakeWindow {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            self.display_calls.fetch_add(1, Ordering::Relaxed);
            Err(HandleError::NotSupported)
        }
    }

    impl Drop for FakeWindow {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Relaxed);
        }
    }

    fn fake_window() -> FakeWindow {
        FakeWindow {
            alive: Arc::new(AtomicBool::new(true)),
            window_calls: Arc::new(AtomicU32::new(0)),
            display_calls: Arc::new(AtomicU32::new(0)),
        }
    }

    struct View {
        alive: Arc<AtomicBool>,
        attached: Arc<AtomicU32>,
        destroyed: Arc<AtomicU32>,
    }

    impl WindowView for View {
        fn window_attached(&mut self, window: &WindowContext<'_>) {
            assert!(self.alive.load(Ordering::Relaxed));
            assert!(window.is_on_owner_thread());
            assert_eq!(window.surface(), SurfaceId::MAIN);
            self.attached.fetch_add(1, Ordering::Relaxed);
        }

        fn window_destroyed(&mut self, window: &WindowContext<'_>) {
            // The window is still here: the host tells every view before it
            // drops the platform window, so a handle taken now is still valid.
            assert!(self.alive.load(Ordering::Relaxed));
            assert!(window.is_on_owner_thread());
            assert!(matches!(
                window.window_handle(),
                Err(HandleError::NotSupported)
            ));
            self.destroyed.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_context_forwards_the_handles_and_checks_the_thread() {
        let window = fake_window();
        let context = WindowContext::new(&window, SurfaceId::MAIN, 2.0);
        assert_eq!(context.surface(), SurfaceId::MAIN);
        assert!((context.scale_factor() - 2.0).abs() < f64::EPSILON);
        assert!(context.is_on_owner_thread());

        // Reached the backend (which says it has no handle), rather than the
        // context refusing.
        assert!(matches!(
            context.window_handle(),
            Err(HandleError::NotSupported)
        ));
        assert!(matches!(
            context.display_handle(),
            Err(HandleError::NotSupported)
        ));
        assert_eq!(window.window_calls.load(Ordering::Relaxed), 1);
        assert_eq!(window.display_calls.load(Ordering::Relaxed), 1);

        // The trait forms forward to the same checked methods.
        assert!(matches!(
            HasWindowHandle::window_handle(&context),
            Err(HandleError::NotSupported)
        ));
        assert!(matches!(
            HasDisplayHandle::display_handle(&context),
            Err(HandleError::NotSupported)
        ));
        assert_eq!(window.window_calls.load(Ordering::Relaxed), 2);
        assert_eq!(window.display_calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_view_hears_its_window_go_while_the_window_is_still_alive() {
        let window = fake_window();
        let attached = Arc::new(AtomicU32::new(0));
        let destroyed = Arc::new(AtomicU32::new(0));
        let mut views = WindowViews::new();
        views.add(View {
            alive: Arc::clone(&window.alive),
            attached: Arc::clone(&attached),
            destroyed: Arc::clone(&destroyed),
        });

        {
            let context = WindowContext::new(&window, SurfaceId::MAIN, 1.0);
            views.attached(&context);
        }
        {
            let context = WindowContext::new(&window, SurfaceId::MAIN, 1.0);
            views.destroyed(&context);
        }
        // Only now does the window go, and its drop is what says it is gone.
        drop(window);
        assert_eq!(attached.load(Ordering::Relaxed), 1);
        assert_eq!(destroyed.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_context_on_the_wrong_thread_answers_unavailable() {
        let window = fake_window();
        let owner: ThreadId = std::thread::current().id();
        let source = Arc::new(window);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let context = WindowContext::new_on(&*source, SurfaceId::MAIN, 1.0, owner);
                assert!(!context.is_on_owner_thread());
                assert!(matches!(
                    context.window_handle(),
                    Err(HandleError::Unavailable)
                ));
                assert!(matches!(
                    context.display_handle(),
                    Err(HandleError::Unavailable)
                ));
                // The backend was never asked.
                assert_eq!(source.window_calls.load(Ordering::Relaxed), 0);
                assert_eq!(source.display_calls.load(Ordering::Relaxed), 0);
            });
        });
    }

    #[test]
    fn windows_are_found_by_name() {
        let main = fake_window();
        let settings = fake_window();
        let windows = Windows::new(vec![
            WindowEntry::new("main", SurfaceId::MAIN, 1.0, &main),
            WindowEntry::new("settings", SurfaceId::new(1), 2.0, &settings),
        ]);
        assert_eq!(windows.len(), 2);
        assert!(!windows.is_empty());
        assert_eq!(
            windows.get("main").map(|w| w.surface()),
            Some(SurfaceId::MAIN)
        );
        assert_eq!(
            windows.get("settings").map(|w| w.surface()),
            Some(SurfaceId::new(1))
        );
        assert_eq!(windows.get("main").map(|w| w.scale_factor()), Some(1.0));
        assert_eq!(windows.get("settings").map(|w| w.scale_factor()), Some(2.0));
        assert!(windows.get("nothing").is_none());
        assert_eq!(windows.iter().count(), 2);
    }

    #[test]
    fn main_names_the_implicit_window_whatever_its_title_is() {
        let source = fake_window();
        let windows = Windows::new(vec![WindowEntry::new(
            "Aura Weather",
            SurfaceId::MAIN,
            1.0,
            &source,
        )]);
        assert_eq!(
            windows.get("main").map(|w| w.surface()),
            Some(SurfaceId::MAIN)
        );
        assert!(windows.get("Aura Weather").is_some());
    }

    #[test]
    fn main_is_the_main_surface_even_when_another_window_is_named_main() {
        let primary = fake_window();
        let other = fake_window();
        let windows = Windows::new(vec![
            WindowEntry::new("settings", SurfaceId::MAIN, 1.0, &primary),
            WindowEntry::new("main", SurfaceId::new(1), 1.0, &other),
        ]);
        assert_eq!(
            windows.get("main").map(|w| w.surface()),
            Some(SurfaceId::MAIN)
        );
        assert_eq!(
            windows.get("settings").map(|w| w.surface()),
            Some(SurfaceId::MAIN)
        );
    }

    #[test]
    fn an_empty_list_has_no_window() {
        let windows = Windows::default();
        assert!(windows.is_empty());
        assert_eq!(windows.len(), 0);
        assert!(windows.get("main").is_none());
        assert_eq!(windows.iter().count(), 0);
    }
}
